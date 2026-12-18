//! Host-local, content-addressed vision attachments. The stored asset is the
//! same bounded image the composer shows and the model receives, never a
//! 100 MB payload in the RPC envelope or application document.

use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use keel_proto::{Attachment, MAX_ATTACHMENT_SOURCE_BYTES, MAX_ATTACHMENT_VISION_BYTES};
use sha2::{Digest, Sha256};

/// Independent cap for Design Bank ingestion, not the composer source limit.
pub const MAX_BYTES: u64 = 20 * 1024 * 1024;
const MAX_SIDE: u32 = 32_768;
const MAX_PIXELS: u64 = 64_000_000;
const MAX_DECODE: u64 = 256 * 1024 * 1024;
const VISION_EDGE: u32 = 2048;

pub fn dir(profile: &Path) -> PathBuf {
    profile.join("attachments")
}
pub fn path(profile: &Path, id: &str) -> Option<PathBuf> {
    Attachment::valid_id(id).then(|| dir(profile).join(id))
}

pub(super) fn resolve(
    profile: &Path,
    images: &[Attachment],
) -> Result<Vec<keel_harness::AttachmentFile>, String> {
    if images.len() > keel_proto::MAX_ATTACHMENTS_PER_MESSAGE {
        return Err("Too many images. Attach at most 10 per message.".to_string());
    }
    images.iter().map(|a| {
        let path = path(profile, &a.id)
            .filter(|p| p.is_file())
            .ok_or_else(|| format!("Image not available on this device: {}. Attach it again.", a.name))?;
        Ok(keel_harness::AttachmentFile {
            path,
            mime: a.mime.clone(),
            name: a.name.clone(),
        })
    }).collect()
}

pub fn sniff_mime(head: &[u8]) -> Option<&'static str> {
    match image::guess_format(head).ok()? {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AttachError {
    #[error("Cannot read this image.")]
    Unreadable,
    #[error("This image is larger than 100 MB.")]
    TooLarge,
    #[error("This file is not a supported image.")]
    NotAnImage,
    #[error("This image could not be decoded.")]
    Invalid,
    #[error("This image is too large to safely decode. Export a smaller version and try again.")]
    Dimensions,
    #[error("Cannot store this image.")]
    Store,
}

/// PNG, JPEG, GIF, WebP, BMP or TIFF. Decode using a single bounded immutable
/// snapshot: a growing file, an incorrect extension, or a corrupt thumbnail
/// must never turn a successful paste into a missing image on the next turn.
fn prepare(source: &Path) -> Result<(Vec<u8>, &'static str), AttachError> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(source).map_err(|_| AttachError::Unreadable)?;
    let meta = file.metadata().map_err(|_| AttachError::Unreadable)?;
    if !meta.is_file() {
        return Err(AttachError::Unreadable);
    }
    if meta.len() > MAX_ATTACHMENT_SOURCE_BYTES {
        return Err(AttachError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_ATTACHMENT_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| AttachError::Unreadable)?;
    if bytes.len() as u64 > MAX_ATTACHMENT_SOURCE_BYTES {
        return Err(AttachError::TooLarge);
    }
    let format = image::guess_format(&bytes).map_err(|_| AttachError::NotAnImage)?;
    if !matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::WebP
            | ImageFormat::Gif
            | ImageFormat::Bmp
            | ImageFormat::Tiff
    ) {
        return Err(AttachError::NotAnImage);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE);
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(decode_error)?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > MAX_PIXELS
        || decoder.total_bytes() > MAX_DECODE
    {
        return Err(AttachError::Dimensions);
    }
    let orientation = decoder.orientation().map_err(decode_error)?;
    let mut decoded = DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    // The vision path always produces a still. A compact ordinary PNG/JPEG
    // needs no extra encoding and retains original sharpness/colour profile.
    let compact = bytes.len() as u64 <= MAX_ATTACHMENT_VISION_BYTES && w.max(h) <= VISION_EDGE;
    if compact && (format == ImageFormat::Jpeg || (format == ImageFormat::Png && !is_apng(&bytes)))
    {
        return Ok((
            bytes,
            if format == ImageFormat::Png {
                "image/png"
            } else {
                "image/jpeg"
            },
        ));
    }
    drop(bytes);
    // Resize before orientation so a rotated source never allocates a second
    // full-resolution image. thumbnail() retains the whole frame, no cropping.
    if w.max(h) > VISION_EDGE {
        decoded = decoded.thumbnail(VISION_EDGE, VISION_EDGE);
    }
    decoded.apply_orientation(orientation);
    let has_alpha =
        decoded.color().has_alpha() && decoded.to_rgba8().pixels().any(|p| p.0[3] < 255);
    // PNG keeps alpha (and is often smaller for screenshots). Use JPEG for
    // opaque photos that would miss the budget. Never truncate encoded bytes.
    let mut img = if has_alpha {
        DynamicImage::ImageRgba8(decoded.into_rgba8())
    } else {
        DynamicImage::ImageRgb8(decoded.into_rgb8())
    };
    loop {
        let mut png = Vec::new();
        if !matches!(format, ImageFormat::Jpeg) || has_alpha {
            img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
                .map_err(|_| AttachError::Invalid)?;
            if png.len() as u64 <= MAX_ATTACHMENT_VISION_BYTES {
                return Ok((png, "image/png"));
            }
        }
        if !has_alpha {
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 87)
                .encode_image(&img)
                .map_err(|_| AttachError::Invalid)?;
            if jpeg.len() as u64 <= MAX_ATTACHMENT_VISION_BYTES {
                return Ok((jpeg, "image/jpeg"));
            }
        }
        let edge = (img.width().max(img.height()) * 3 / 4).max(1);
        img = img.thumbnail(edge, edge);
    }
}

fn decode_error(err: image::ImageError) -> AttachError {
    if matches!(err, image::ImageError::Limits(_)) {
        AttachError::Dimensions
    } else {
        AttachError::Invalid
    }
}

// acTL precedes the first IDAT in a valid animated PNG. Only scan chunk
// headers, not arbitrary byte matches inside user pixels.
fn is_apng(bytes: &[u8]) -> bool {
    let mut tail = bytes.get(8..).unwrap_or_default();
    while let Some(header) = tail.get(..8) {
        match &header[4..8] {
            b"acTL" => return true,
            b"IDAT" | b"IEND" => break,
            _ => {}
        }
        let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let Some(next) = len.checked_add(12).and_then(|n| tail.get(n..)) else {
            break;
        };
        tail = next;
    }
    false
}

/// Names refer to original user files; MIME and id always describe the
/// pixels actually attached. Original files are never modified.
pub fn attach_file(
    profile: &Path,
    source: &Path,
    name: Option<&str>,
) -> Result<Attachment, AttachError> {
    let (bytes, mime) = prepare(source)?;
    let id = format!("{:x}", Sha256::digest(&bytes));
    let dir = dir(profile);
    fs::create_dir_all(&dir).map_err(|_| AttachError::Store)?;
    let target = dir.join(&id);
    if !target.is_file() {
        let tmp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&tmp, &target)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
            return Err(AttachError::Store);
        }
    }
    Ok(Attachment {
        id,
        name: name
            .map(str::to_owned)
            .or_else(|| source.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "image".into()),
        mime: mime.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom};
    struct Root(PathBuf);
    impl Root {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("keel-image-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // A valid Windows 24bpp BMP (including a legal gap before its pixel
    // array). The marker is in the pixels, not the path, name or metadata.
    fn bmp(file: &Path, bytes: u32, width: u32, height: u32) {
        let stride = (width * 3 + 3) & !3;
        let offset = bytes - stride * height;
        let mut f = fs::File::create(file).unwrap();
        f.write_all(b"BM").unwrap();
        for v in [bytes, 0, offset, 40, width, height] {
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        f.write_all(&[1, 0, 24, 0]).unwrap();
        f.write_all(&[0; 24]).unwrap();
        f.set_len(bytes.into()).unwrap();
        f.seek(SeekFrom::Start(offset.into())).unwrap();
        for _ in 0..height {
            let mut row = vec![0; stride as usize];
            for p in row[..(width * 3) as usize].chunks_exact_mut(3) {
                p.copy_from_slice(&[0xA9, 0x51, 0x26]);
            }
            f.write_all(&row).unwrap();
        }
    }

    #[test]
    fn exact_source_limit_reaches_vision_pixels_and_one_byte_over_is_refused() {
        let root = Root::new();
        let source = root.0.join("asset.unknown");
        let profile = root.0.join("profile");
        bmp(&source, MAX_ATTACHMENT_SOURCE_BYTES as u32, 128, 32);
        let a = attach_file(&profile, &source, None).unwrap();
        assert!(Attachment::valid_id(&a.id));
        assert_eq!(a.mime, "image/png");
        let stored = fs::read(path(&profile, &a.id).unwrap()).unwrap();
        assert!((stored.len() as u64) <= MAX_ATTACHMENT_VISION_BYTES);
        let image = image::load_from_memory(&stored).unwrap().into_rgb8();
        assert_eq!(image.dimensions(), (128, 32));
        assert_eq!(image.get_pixel(45, 12).0, [0x26, 0x51, 0xA9]);
        fs::OpenOptions::new()
            .write(true)
            .open(&source)
            .unwrap()
            .set_len(MAX_ATTACHMENT_SOURCE_BYTES + 1)
            .unwrap();
        assert_eq!(
            attach_file(&profile, &source, None),
            Err(AttachError::TooLarge)
        );
    }
    #[test]
    fn preserves_small_png_and_stores_actual_encoding_regardless_of_name() {
        let r = Root::new();
        let s = r.0.join("photo.bin");
        let img = image::RgbaImage::from_pixel(50, 4, image::Rgba([8, 9, 10, 111]));
        img.save_with_format(&s, ImageFormat::Png).unwrap();
        let a = attach_file(&r.0, &s, Some("keel")).unwrap();
        assert_eq!(a.name, "keel");
        assert_eq!(a.mime, "image/png");
        assert_eq!(
            fs::read(path(&r.0, &a.id).unwrap()).unwrap(),
            fs::read(&s).unwrap()
        );
        assert_eq!(a.id, attach_file(&r.0, &s, None).unwrap().id);
        for f in [
            ImageFormat::Bmp,
            ImageFormat::Tiff,
            ImageFormat::Gif,
            ImageFormat::WebP,
            ImageFormat::Jpeg,
        ] {
            image::RgbImage::from_pixel(3, 2, image::Rgb([29, 108, 196]))
                .save_with_format(&s, f)
                .unwrap();
            let asset = attach_file(&r.0, &s, None).unwrap();
            let b = fs::read(path(&r.0, &asset.id).unwrap()).unwrap();
            assert_eq!(sniff_mime(&b), Some(asset.mime.as_str()));
            assert!(image::load_from_memory(&b).is_ok());
        }
    }
    #[test]
    fn oversized_dimensions_invalid_headers_and_unsupported_files_are_actionable_errors() {
        let r = Root::new();
        let s = r.0.join("source");
        fs::write(&s, b"not an image").unwrap();
        assert_eq!(attach_file(&r.0, &s, None), Err(AttachError::NotAnImage));
        fs::write(&s, b"\x89PNG\r\n\x1a\n").unwrap();
        assert_eq!(attach_file(&r.0, &s, None), Err(AttachError::Invalid));
        bmp(&s, 256, 4, 4);
        let mut f = fs::OpenOptions::new().write(true).open(&s).unwrap();
        f.seek(SeekFrom::Start(18)).unwrap();
        f.write_all(&40000u32.to_le_bytes()).unwrap();
        assert!(attach_file(&r.0, &s, None).is_err());
        assert!(path(&r.0, "../../invalid").is_none());
    }
}

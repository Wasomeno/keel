use super::{PageImage, PageSize};
use objc2::{
    class, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyObject, Bool},
};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_foundation::{NSDictionary, NSRect, NSSize, NSURL};
use std::{path::Path, sync::Arc};

#[link(name = "PDFKit", kind = "framework")]
unsafe extern "C" {}

const CROP_BOX: isize = 1;
const PAGE_ERROR: &str = "This page couldn’t be rendered.";

fn open(path: &Path) -> Result<Retained<AnyObject>, String> {
    if !path.is_file() {
        return Err("The PDF file is missing.".into());
    }
    let url = NSURL::from_file_path(path).ok_or("Invalid PDF path.")?;
    // SAFETY: The linked framework registers PDFDocument. These selectors match
    // the PDFDocument interface in the macOS SDK.
    unsafe {
        let doc: Allocated<AnyObject> = msg_send![class!(PDFDocument), alloc];
        let doc: Option<Retained<AnyObject>> = msg_send![doc, initWithURL: &*url];
        let doc = doc.ok_or("The file is missing or isn’t a readable PDF.")?;
        let locked: Bool = msg_send![&*doc, isLocked];
        if locked.as_bool() {
            return Err("This PDF is password protected.".into());
        }
        Ok(doc)
    }
}

fn page_at(doc: &AnyObject, index: usize) -> Option<Retained<AnyObject>> {
    // SAFETY: doc is a PDFDocument from open(), and callers bound the zero-based index.
    unsafe { msg_send![doc, pageAtIndex: index] }
}

fn page_count(doc: &AnyObject) -> usize {
    // SAFETY: doc is a PDFDocument from open().
    unsafe { msg_send![doc, pageCount] }
}

fn page_size(page: &AnyObject) -> Option<PageSize> {
    // SAFETY: page is a PDFPage from page_at(). The crop box is a valid display box.
    let (bounds, rotation): (NSRect, isize) = unsafe {
        (
            msg_send![page, boundsForBox: CROP_BOX],
            msg_send![page, rotation],
        )
    };
    let (mut w, mut h) = (bounds.size.width as f32, bounds.size.height as f32);
    if rotation.rem_euclid(180) == 90 {
        (w, h) = (h, w);
    }
    (w.is_finite() && h.is_finite() && w >= 1. && h >= 1.).then_some((w, h))
}

pub(super) fn page_sizes(path: &Path) -> Result<Vec<PageSize>, String> {
    autoreleasepool(|_| {
        let doc = open(path)?;
        let count = page_count(&doc);
        if count == 0 {
            return Err("This PDF doesn’t contain any pages.".into());
        }
        Ok((0..count)
            .map(|index| {
                page_at(&doc, index)
                    .as_deref()
                    .and_then(page_size)
                    // Keep a place for any unreadable page so navigation stays intact.
                    .unwrap_or((612., 792.))
            })
            .collect())
    })
}

pub(super) fn rasterize(path: &Path, index: usize, extent: u32) -> PageImage {
    autoreleasepool(|_| {
        let doc = open(path)?;
        // The file may have been replaced since the viewer read its page sizes.
        if index >= page_count(&doc) {
            return Err(PAGE_ERROR.into());
        }
        let page = page_at(&doc, index).ok_or(PAGE_ERROR)?;
        let (w, h) = page_size(&page).ok_or(PAGE_ERROR)?;
        let scale = f64::from(extent) / f64::from(w.max(h));
        let target = NSSize::new(
            (f64::from(w) * scale).round().max(1.),
            (f64::from(h) * scale).round().max(1.),
        );
        // SAFETY: page is a PDFPage, the selector returns an NSImage on macOS,
        // and the bitmap properties dictionary is empty.
        let png = unsafe {
            let image: Option<Retained<NSImage>> =
                msg_send![&*page, thumbnailOfSize: target, forBox: CROP_BOX];
            let tiff = image
                .and_then(|img| img.TIFFRepresentation())
                .ok_or(PAGE_ERROR)?;
            let bitmap = NSBitmapImageRep::imageRepWithData(&tiff).ok_or(PAGE_ERROR)?;
            bitmap
                .representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &NSDictionary::new(),
                )
                .ok_or(PAGE_ERROR)?
        };
        // SAFETY: png is immutable NSData retained for the duration of decoding.
        let mut rgba = image::load_from_memory_with_format(
            unsafe { png.as_bytes_unchecked() },
            image::ImageFormat::Png,
        )
        .map_err(|_| PAGE_ERROR)?
        .into_rgba8();
        // GPUI images use BGRA.
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        Ok(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(
            rgba,
        )])))
    })
}

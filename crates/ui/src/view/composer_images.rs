//! Composer image intake. Only lightweight pasteboard types are inspected on the
//! UI thread; bytes, disk I/O and format conversion stay on a bounded worker.
use super::{KeelWindow, MAX_IMAGES, PendingImage};
use gpui::{AppContext, Context};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicBool, Ordering},
};

static PREP: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| tokio::sync::Semaphore::new(1));
const LIMIT: u64 = keel_proto::MAX_ATTACHMENT_SOURCE_BYTES;

pub(super) struct Job {
    owner: Option<String>,
    cancel: Arc<AtomicBool>,
    queued_at: std::time::Instant,
    preview: Option<Arc<gpui::RenderImage>>,
}

#[derive(Clone)]
pub(super) struct ReadyImageTile {
    pub id: uuid::Uuid,
    pub queued_at: std::time::Instant,
    pub sharp: Option<Arc<gpui::RenderImage>>,
    pub reveal: Option<ImageTileReveal>,
}

#[derive(Clone)]
pub(super) struct ImageTileReveal {
    pub started: std::time::Instant,
    pub preview: Option<Arc<gpui::RenderImage>>,
}

pub(super) const IMAGE_TILE_REVEAL: std::time::Duration = crate::motion::BASE;

impl Job {
    fn new(owner: Option<String>) -> Self {
        Self {
            owner,
            cancel: Arc::new(AtomicBool::new(false)),
            queued_at: std::time::Instant::now(),
            preview: None,
        }
    }
}
enum Source {
    File(PathBuf),
    #[cfg(not(target_os = "macos"))]
    Bytes(gpui::Image),
    #[cfg(target_os = "macos")]
    Mac {
        board: String,
        generation: isize,
        item: usize,
        kind: &'static str,
        ext: &'static str,
    },
}

struct Staged {
    path: PathBuf,
    // Only files we created. Never delete a Finder/drop/picker original.
    temporary: bool,
}
impl Drop for Staged {
    fn drop(&mut self) {
        if self.temporary {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
fn tmp(dir: &Path, ext: &str) -> Result<(Staged, std::fs::File), String> {
    std::fs::create_dir_all(dir).map_err(|_| "Couldn't prepare the clipboard folder.")?;
    let path = dir.join(format!("keel-paste-{}.{}", uuid::Uuid::new_v4(), ext));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts
        .open(&path)
        .map_err(|_| "Couldn't save the clipboard image.")?;
    Ok((
        Staged {
            path,
            temporary: true,
        },
        f,
    ))
}
fn check_size(size: u64) -> Result<(), String> {
    if size > LIMIT {
        Err("Each image must be 100 MB or smaller.".into())
    } else if size == 0 {
        Err("The image is empty.".into())
    } else {
        Ok(())
    }
}
const TYPES: &[(&str, &str)] = &[
    ("public.png", "png"),
    ("public.jpeg", "jpg"),
    ("org.webmproject.webp", "webp"),
    ("com.compuserve.gif", "gif"),
    ("public.heic", "heic"),
    ("public.heif", "heif"),
    ("public.avif", "avif"),
    ("public.tiff", "tiff"),
    ("com.microsoft.bmp", "bmp"),
    ("com.microsoft.ico", "ico"),
    ("public.pbm", "pnm"),
    ("public.svg-image", "svg"),
];

fn accepts_path(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    TYPES.iter().any(|(_, e)| *e == ext)
        || matches!(
            ext.as_str(),
            "jpeg" | "tif" | "jpe" | "jfif" | "ppm" | "pbm" | "pgm" | "icns"
        )
}
#[cfg(target_os = "macos")]
fn mac_sources(board: Option<&str>) -> Vec<Source> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;
    let pb = board
        .map(|n| NSPasteboard::pasteboardWithName(&NSString::from_str(n)))
        .unwrap_or_else(NSPasteboard::generalPasteboard);
    let generation = pb.changeCount();
    let Some(items) = pb.pasteboardItems() else {
        return vec![];
    };
    let mut out = Vec::new();
    for ix in 0..items.count() {
        let item = items.objectAtIndex(ix);
        let types = item.types();
        // A copied file may also advertise its Finder icon or a string path.
        // An actual image representation wins over plain text on browser Copy Image.
        let file_url = NSString::from_str("public.file-url");
        if types.containsObject(&file_url) {
            if let Some(v) = item.stringForType(&file_url)
                && let Ok(url) = url::Url::parse(&v.to_string())
                && let Ok(path) = url.to_file_path()
                && accepts_path(&path)
            {
                out.push(Source::File(path));
            }
            continue;
        }
        if let Some(&(kind, ext)) = TYPES
            .iter()
            .find(|(k, _)| types.containsObject(&NSString::from_str(k)))
        {
            out.push(Source::Mac {
                board: pb.name().to_string(),
                generation,
                item: ix,
                kind,
                ext,
            });
        }
    }
    out
}
#[cfg(target_os = "macos")]
fn mac_stage(
    board: &str,
    generation: isize,
    ix: usize,
    kind: &str,
    ext: &str,
    dir: &Path,
) -> Result<Staged, String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;
    use std::io::Write;
    objc2::rc::autoreleasepool(|_| {
        let pb = NSPasteboard::pasteboardWithName(&NSString::from_str(board));
        let changed = "The clipboard changed. Copy the image and paste again.";
        if pb.changeCount() != generation {
            return Err(changed.into());
        }
        let items = pb.pasteboardItems().ok_or(changed)?;
        if ix >= items.count() {
            return Err(changed.into());
        }
        let item = items.objectAtIndex(ix);
        let data = item
            .dataForType(&NSString::from_str(kind))
            .ok_or("Couldn't read the copied image.")?;
        if pb.changeCount() != generation {
            return Err(changed.into());
        }
        check_size(data.length() as u64)?;
        let (s, mut f) = tmp(dir, ext)?;
        // Copy bytes from this retained, immutable NSData only while it is alive.
        f.write_all(unsafe { data.as_bytes_unchecked() })
            .map_err(|_| "Couldn't save the clipboard image.")?;
        Ok(s)
    })
}

#[cfg(target_os = "macos")]
fn run_codec(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, String> {
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Couldn't start the macOS image reader.")?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .map_err(|_| "Couldn't finish reading this image.".into());
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(
                    "Preparing this image timed out. Export it as PNG or JPEG and try again."
                        .into(),
                );
            }
        }
    }
}
#[cfg(target_os = "macos")]
fn native_dimensions_ok(meta: &str) -> bool {
    let val = |field: &str| {
        meta.lines()
            .map(str::trim)
            .find_map(|l| l.strip_prefix(field))
            .map(str::trim)
    };
    // Only raster codecs. A file's extension is not proof of what ImageIO found.
    if !val("format:").is_some_and(|f| {
        matches!(
            f,
            "heic"
                | "heif"
                | "heics"
                | "avif"
                | "ico"
                | "icns"
                | "pbm"
                | "ppm"
                | "pnm"
                | "pgm"
                | "jpeg"
                | "png"
                | "bmp"
                | "gif"
                | "webp"
                | "tiff"
        )
    }) {
        return false;
    }
    let w = val("pixelWidth:")
        .and_then(|x| x.parse::<u32>().ok())
        .unwrap_or_default();
    let h = val("pixelHeight:")
        .and_then(|x| x.parse::<u32>().ok())
        .unwrap_or_default();
    w > 0 && h > 0 && w <= 32768 && h <= 32768 && u64::from(w) * u64::from(h) <= 64_000_000
}
fn prepare(source: Source, dir: &Path) -> Result<(Staged, String), String> {
    let (file, name) = match source {
        Source::File(path) => {
            let meta = std::fs::metadata(&path).map_err(|_| "Couldn't read the image file.")?;
            if !meta.is_file() {
                return Err("Choose an image file, not a folder.".into());
            }
            check_size(meta.len())?;
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            (
                Staged {
                    path,
                    temporary: false,
                },
                name,
            )
        }
        #[cfg(target_os = "macos")]
        Source::Mac {
            board,
            generation,
            item,
            kind,
            ext,
        } => (
            mac_stage(&board, generation, item, kind, ext, dir)?,
            format!("Clipboard image.{ext}"),
        ),
        #[cfg(not(target_os = "macos"))]
        Source::Bytes(image) => {
            use std::io::Write;
            check_size(image.bytes.len() as u64)?;
            let ext = image.format.extension();
            let (s, mut f) = tmp(dir, ext)?;
            f.write_all(&image.bytes)
                .map_err(|_| "Couldn't save the clipboard image.")?;
            (s, format!("Clipboard image.{ext}"))
        }
    };
    // The host handles PNG/JPEG/GIF/WebP/BMP/TIFF with its bounded decoder.
    #[cfg(target_os = "macos")]
    {
        let ext = file
            .path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        if ext == "svg" {
            return Err(
                "SVG isn't supported as a vision attachment. Export it as PNG and paste again."
                    .into(),
            );
        }
        if matches!(
            ext.as_str(),
            "heic" | "heif" | "avif" | "ico" | "icns" | "pnm" | "pbm" | "ppm" | "pgm"
        ) {
            // Pin bytes before invoking the OS codec. Never parse an unchecked
            // file that grew or was replaced after its metadata check.
            use std::io::Read;
            let (snapshot, mut dst) = tmp(dir, &ext)?;
            let f = std::fs::File::open(&file.path).map_err(|_| "Couldn't read the image.")?;
            let len = std::io::copy(&mut f.take(LIMIT + 1), &mut dst)
                .map_err(|_| "Couldn't prepare the image.")?;
            check_size(len)?;
            drop(dst);
            let properties = run_codec(
                std::process::Command::new("/usr/bin/sips")
                    .args(["-g", "format", "-g", "pixelWidth", "-g", "pixelHeight"])
                    .arg(&snapshot.path),
                std::time::Duration::from_secs(8),
            )?;
            if !properties.status.success()
                || !native_dimensions_ok(&String::from_utf8_lossy(&properties.stdout))
            {
                return Err("This image is unreadable or too large to decode safely. Export a smaller PNG or JPEG.".into());
            }
            let (out, handle) = tmp(dir, "png")?;
            drop(handle);
            let result = run_codec(
                std::process::Command::new("/usr/bin/sips")
                    .args(["-Z", "2048", "-s", "format", "png"])
                    .arg(&snapshot.path)
                    .arg("--out")
                    .arg(&out.path),
                std::time::Duration::from_secs(30),
            )?;
            if !result.status.success() {
                return Err(
                    "macOS couldn't read this image. Export it as PNG or JPEG and try again."
                        .into(),
                );
            }
            return Ok((out, name));
        }
    }
    Ok((file, name))
}

/// Optional early thumbnail. Large files and heavyweight codecs retain a
/// neutral tile while the host prepares the canonical preview exactly once.
fn small_preview(path: &Path) -> Option<Arc<gpui::RenderImage>> {
    decode_tile(path, 2 * 1024 * 1024, 4096, 2_000_000).map(|image| blurred_square(&image))
}

fn ready_thumbnail(path: &Path) -> Option<Arc<gpui::RenderImage>> {
    // Do not touch the original again. The host has already capped and
    // normalized this path to a <=2048 px still PNG/JPEG.
    decode_tile(
        path,
        keel_proto::MAX_ATTACHMENT_VISION_BYTES,
        2048,
        2048 * 2048,
    )
    .map(|image| image_square(&image, false))
}

fn decode_tile(
    path: &Path,
    max_bytes: u64,
    max_side: u32,
    max_pixels: u64,
) -> Option<image::DynamicImage> {
    use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
    use std::io::{Cursor, Read};

    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_height = Some(max_side);
    limits.max_image_width = Some(max_side);
    // The final canonical PNG can retain 16-bit RGBA. Still bound decoded
    // storage to the 2K square before resizing to thumbnail pixels.
    let max_decoded = max_pixels * 8;
    limits.max_alloc = Some(max_decoded);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > max_pixels
        || decoder.total_bytes() > max_decoded
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    Some(image)
}

fn blurred_square(image: &image::DynamicImage) -> Arc<gpui::RenderImage> {
    image_square(image, true)
}

fn image_square(image: &image::DynamicImage, blur: bool) -> Arc<gpui::RenderImage> {
    // Render at 2× logical resolution. Blur only the resized square, never
    // the original; GPUI expects BGRA for an in-memory frame.
    let square = image.resize_to_fill(112, 112, image::imageops::FilterType::Triangle);
    let mut rgba = if blur { square.blur(8.) } else { square }.into_rgba8();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Arc::new(gpui::RenderImage::new(vec![image::Frame::new(rgba)]))
}

impl KeelWindow {
    pub(super) fn preparing_image_tiles(
        &self,
    ) -> Vec<(
        uuid::Uuid,
        std::time::Instant,
        Option<Arc<gpui::RenderImage>>,
    )> {
        let mut jobs: Vec<_> = self
            .image_jobs
            .iter()
            .filter(|(_, job)| job.owner == self.draft_owner())
            .collect();
        jobs.sort_unstable_by_key(|(id, job)| (job.queued_at, **id));
        jobs.into_iter()
            .map(|(id, job)| (*id, job.queued_at, job.preview.clone()))
            .collect()
    }

    pub(super) fn cancel_image_job(&mut self, id: uuid::Uuid, cx: &mut Context<Self>) {
        if self
            .image_jobs
            .get(&id)
            .is_some_and(|job| job.owner == self.draft_owner())
        {
            if let Some(job) = self.image_jobs.remove(&id) {
                job.cancel.store(true, Ordering::Release);
            }
            self.refresh_attaching();
            cx.notify();
        }
    }

    pub(super) fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.attach_sources(paths.into_iter().map(Source::File).collect(), cx);
    }
    pub(super) fn paste_images(&mut self, cx: &mut Context<Self>) -> bool {
        #[cfg(target_os = "macos")]
        let sources = mac_sources(None);
        #[cfg(not(target_os = "macos"))]
        let sources = {
            let Some(item) = cx.read_from_clipboard() else {
                return false;
            };
            let mut out = vec![];
            for entry in item.entries {
                match entry {
                    gpui::ClipboardEntry::Image(i) => out.push(Source::Bytes(i)),
                    gpui::ClipboardEntry::ExternalPaths(e) => out.extend(
                        e.paths()
                            .iter()
                            .filter(|p| accepts_path(p))
                            .cloned()
                            .map(Source::File),
                    ),
                    _ => {}
                }
            }
            out
        };
        if sources.is_empty() {
            return false;
        }
        self.attach_sources(sources, cx);
        true
    }
    pub(super) fn refresh_attaching(&mut self) {
        self.attaching = self
            .image_jobs
            .values()
            .filter(|j| j.owner == self.draft_owner())
            .count();
    }
    pub(super) fn restore_images(&mut self, owner: Option<String>, images: Vec<PendingImage>) {
        if images.is_empty() {
            return;
        }
        let ready = if owner == self.draft_owner() {
            &mut self.pending_images
        } else {
            self.image_drafts.entry(owner).or_default()
        };
        for image in images {
            if !ready.iter().any(|p| p.attachment.id == image.attachment.id) {
                ready.push(image)
            }
        }
        ready.sort_unstable_by_key(|image| (image.visual.queued_at, image.visual.id));
    }
    pub(super) fn cancel_image_prep(&mut self, cx: &mut Context<Self>) {
        let owner = self.draft_owner();
        self.image_jobs.retain(|_, job| {
            if job.owner == owner {
                job.cancel.store(true, Ordering::Release);
                false
            } else {
                true
            }
        });
        self.refresh_attaching();
        cx.notify();
    }
    fn attach_sources(&mut self, mut sources: Vec<Source>, cx: &mut Context<Self>) {
        if sources.is_empty() {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.report(
                "Cannot attach",
                "Reconnect to Keel and paste the image again.",
            );
            cx.notify();
            return;
        };
        let room = MAX_IMAGES.saturating_sub(self.pending_images.len() + self.attaching);
        if sources.len() > room {
            sources.truncate(room);
            self.report(
                "Cannot attach all images",
                format!("A message can contain up to {MAX_IMAGES} images."),
            );
        }
        if !sources.is_empty() && self.pending_images.is_empty() && self.attaching == 0 {
            self.images_row_gen += 1;
            self.images_leaving.clear();
        }
        for source in sources {
            let id = uuid::Uuid::new_v4();
            let owner = self.draft_owner();
            let job = Job::new(owner.clone());
            let queued_at = job.queued_at;
            let cancel = job.cancel.clone();
            self.image_jobs.insert(id, job);
            let client = client.clone();
            let temp = self.state.data_dir.join("tmp").join("composer-images");
            cx.spawn(async move |this, cx| {
                let result: Result<PendingImage, String> = async {
                    let _permit = PREP
                        .acquire()
                        .await
                        .map_err(|_| "Couldn't prepare the image.")?;
                    if cancel.load(Ordering::Acquire) {
                        return Err("Canceled".into());
                    }
                    let worker_cancel = cancel.clone();
                    let (staged, name, preview) = cx
                        .background_executor()
                        .spawn(async move {
                            let (staged, name) = prepare(source, &temp)?;
                            let preview = (!worker_cancel.load(Ordering::Acquire))
                                .then(|| small_preview(&staged.path))
                                .flatten();
                            Ok::<_, String>((staged, name, preview))
                        })
                        .await?;
                    if cancel.load(Ordering::Acquire) {
                        return Err("Canceled".into());
                    }
                    if let Some(preview) = preview {
                        let _ = this.update(cx, |this, cx| {
                            if let Some(job) = this.image_jobs.get_mut(&id) {
                                job.preview = Some(preview);
                                cx.notify();
                            }
                        });
                    }
                    let response = client
                        .call(
                            "attach_file",
                            serde_json::json!({"path":staged.path,"name":name}),
                        )
                        .await?;
                    let path = response
                        .get("path")
                        .and_then(|v| v.as_str())
                        .map(PathBuf::from)
                        .ok_or("Couldn't locate the stored image. Restart Keel and try again.")?;
                    let attachment = serde_json::from_value::<keel_proto::Attachment>(response)
                        .map_err(|e| e.to_string())?;
                    if !keel_proto::Attachment::valid_id(&attachment.id) {
                        return Err("The host returned an invalid image.".into());
                    }
                    if cancel.load(Ordering::Acquire) {
                        return Err("Canceled".into());
                    }
                    let sharp = cx
                        .background_executor()
                        .spawn({
                            let path = path.clone();
                            async move { ready_thumbnail(&path) }
                        })
                        .await;
                    Ok(PendingImage {
                        attachment,
                        path,
                        visual: ReadyImageTile {
                            id,
                            queued_at,
                            sharp,
                            reveal: None,
                        },
                    })
                }
                .await;
                let _ = this.update(cx, |this, cx| {
                    let Some(job) = this.image_jobs.remove(&id) else {
                        return;
                    };
                    this.refresh_attaching();
                    match result {
                        Ok(mut img) => {
                            if owner == this.draft_owner()
                                && this.current_chat == this.state.active_tab
                                && !this.reduced()
                                && img.visual.sharp.is_some()
                            {
                                img.visual.reveal = Some(ImageTileReveal {
                                    started: std::time::Instant::now(),
                                    preview: job.preview,
                                });
                            }
                            this.restore_images(owner, vec![img]);
                        }
                        Err(e) => this.report("Couldn't attach image", e),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        self.refresh_attaching();
        cx.notify();
    }
    #[cfg(debug_assertions)]
    pub(super) fn audit_paste(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        if arg == "paste" {
            return self.paste_images(cx).to_string();
        }
        #[cfg(target_os = "macos")]
        if let Some(board) = arg
            .strip_prefix("paste ")
            .filter(|b| b.starts_with("org.keel.qa.") && b.len() < 180)
        {
            let sources = mac_sources(Some(board));
            let count = sources.len();
            self.attach_sources(sources, cx);
            return format!("accepted representations: {count}");
        }
        let fixture_id = uuid::Uuid::nil();
        if arg == "loader clear" {
            self.cancel_image_job(fixture_id, cx);
            return "ok".into();
        }
        if matches!(arg, "loader preview" | "loader fallback") {
            if self.attaching > 0 && !self.image_jobs.contains_key(&fixture_id) {
                return "busy: an actual image is being prepared".into();
            }
            if self
                .image_jobs
                .get(&fixture_id)
                .is_some_and(|job| job.owner != self.draft_owner())
            {
                return "busy: the fixture belongs to another draft".into();
            }
            let mut job = Job::new(self.draft_owner());
            if arg.ends_with("preview") {
                let colors = [[181, 130, 99], [50, 83, 75], [51, 70, 87], [218, 190, 136]];
                let bitmap = image::RgbImage::from_fn(112, 112, |x, y| {
                    image::Rgb(colors[usize::from(x > 53) + 2 * usize::from(y > 71)])
                });
                job.preview = Some(blurred_square(&bitmap.into()));
            }
            if self.pending_images.is_empty() && self.attaching == 0 {
                self.images_row_gen += 1;
                self.images_leaving.clear();
            }
            self.image_jobs.insert(fixture_id, job);
            self.refresh_attaching();
            cx.notify();
            return "ok".into();
        }
        if arg == "status" {
            return serde_json::json!({"chat":self.current_chat,"preparing":self.attaching,
            "blurred_previews":self.preparing_image_tiles().iter().filter(|(_, _, preview)| preview.is_some()).count(),
            "ready":self.pending_images.iter().map(|p|serde_json::json!({"id":p.attachment.id,"mime":p.attachment.mime,"bytes":std::fs::metadata(&p.path).ok().map(|m|m.len()),"tile":p.visual.id,
                "handoff_ms":p.visual.reveal.as_ref().map(|r|r.started.elapsed().as_millis())})).collect::<Vec<_>>()
        }).to_string();
        }
        if let Some(id) = arg
            .strip_prefix("remove ")
            .filter(|id| keel_proto::Attachment::valid_id(id))
        {
            self.remove_image(id, cx);
            return "ok".into();
        }
        if arg == "cancel" {
            self.cancel_image_prep(cx);
            return "ok".into();
        }
        "usage: audit_paste status|paste [org.keel.qa.NAME]|cancel|remove ID|loader preview|loader fallback|loader clear".into()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn imageio_size_and_actual_format_gate() {
        assert!(native_dimensions_ok(
            "  format: heic\n  pixelWidth: 8000\n  pixelHeight: 8000"
        ));
        for metadata in [
            "format: svg\npixelWidth: 16\npixelHeight: 16",
            "format: heic\npixelWidth: 8100\npixelHeight: 8000",
            "format: heic\npixelWidth: 0\npixelHeight: 50",
            "format: avif\npixelWidth: 40000\npixelHeight: 2",
        ] {
            assert!(!native_dimensions_ok(metadata));
        }
    }
    #[test]
    fn source_boundary_and_paths() {
        assert!(check_size(100_000_000).is_ok());
        assert!(check_size(100_000_001).is_err());
        assert!(check_size(0).is_err());
        for p in ["copy.PNG", "photo.heic", "scan.tiff", "sample.webp"] {
            assert!(accepts_path(Path::new(p)));
        }
        assert!(!accepts_path(Path::new("notes.txt")));
    }
}

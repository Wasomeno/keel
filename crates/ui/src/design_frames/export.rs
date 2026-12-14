//! Image export jobs produce explicit results without mutating the design document.
mod raster;
pub(super) use raster::preview;

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, Context, ImageFormat, PathPromptOptions, PlatformTextSystem, TextSystem, prelude::*,
};

use super::model::Kind;
use super::viewport::Rect;
use super::{DesignEditor, Id};

pub(super) struct ExportFonts {
    text: Arc<TextSystem>,
    platform: Arc<dyn PlatformTextSystem>,
}

impl ExportFonts {
    pub(super) fn from_app(cx: &App) -> Result<Self, String> {
        let platform = cx
            .try_global::<crate::FrameFontBackend>()
            .ok_or("Native Design Frames fonts are unavailable in this app context.")?
            .0
            .clone();
        Ok(Self {
            text: cx.text_system().clone(),
            platform,
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Format {
    #[default]
    Png,
    Jpeg,
}

impl Format {
    fn native(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
        }
    }

    fn accepts_extension(self, extension: &str) -> bool {
        match self {
            Self::Png => extension.eq_ignore_ascii_case("png"),
            Self::Jpeg => {
                extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
            }
        }
    }
}

pub(super) fn frame_export_dimensions(rect: Rect, scale: u32) -> Result<(u32, u32), String> {
    raster::dimensions(rect, scale)
}

#[derive(Default)]
pub(super) struct ExportState {
    busy: bool,
    feedback: Option<ExportFeedback>,
    last_folder: Option<PathBuf>,
}

impl ExportState {
    pub(super) fn busy(&self) -> bool {
        self.busy
    }

    pub(super) fn feedback(&self) -> Option<&ExportFeedback> {
        self.feedback.as_ref()
    }
}

pub(super) struct ExportFeedback {
    pub(super) message: String,
    pub(super) warning: bool,
    pub(super) reveal: Option<PathBuf>,
}

impl ExportFeedback {
    fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            warning: true,
            reveal: None,
        }
    }

    fn clipboard(format: Format, scale: u32) -> Self {
        Self {
            message: format!("{} copied to clipboard at {scale}×.", format.label()),
            warning: false,
            reveal: None,
        }
    }

    fn files(files: FileExport, format: Format, scale: u32) -> Self {
        let warning = files.error.is_some();
        let message = if let Some(error) = files.error {
            format!("Saved {} of {} files. {error}", files.saved, files.total)
        } else if files.saved == 1 {
            let name = files
                .last_file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            format!("Saved {name}.")
        } else {
            format!(
                "Exported {} {} files at {scale}×.",
                files.saved,
                format.label()
            )
        };
        Self {
            message,
            warning,
            reveal: Some(files.last_file),
        }
    }
}

impl DesignEditor {
    pub(super) fn selected_frames(&self) -> impl Iterator<Item = Id> + '_ {
        // Keyboard export can run before the scene cache is rebuilt. Use the
        // backing document so availability doesn't depend on a rendered frame.
        self.document.nodes.iter().filter_map(|node| {
            (node.kind == Kind::Frame
                && (self.selected == Some(node.id) || self.selected_extra.contains(&node.id))
                && !self.document.layer_hidden(node.id))
            .then_some(node.id)
        })
    }

    pub(super) fn start_frame_clipboard_export(
        &mut self,
        format: Format,
        scale: u32,
        cx: &mut Context<Self>,
    ) -> bool {
        self.start_export(true, format, scale, cx)
    }

    pub(super) fn start_frame_file_export(
        &mut self,
        format: Format,
        scale: u32,
        cx: &mut Context<Self>,
    ) -> bool {
        self.start_export(false, format, scale, cx)
    }

    fn start_export(
        &mut self,
        copy: bool,
        format: Format,
        scale: u32,
        cx: &mut Context<Self>,
    ) -> bool {
        let selected: HashSet<_> = self.selected_frames().collect();
        if selected.is_empty() || (copy && selected.len() != 1) {
            return false;
        }
        if self.export_state.busy {
            return true;
        }
        // Snapshot before opening the dialog, not when the user returns.
        let document = self.document.clone();
        let images = self.images.clone();
        let fonts = match ExportFonts::from_app(cx) {
            Ok(fonts) => fonts,
            Err(error) => {
                self.export_state.feedback = Some(ExportFeedback::error(error));
                cx.notify();
                return true;
            }
        };
        let single = !copy && selected.len() == 1;
        let save_picker = single.then(|| {
            let frame = selected
                .iter()
                .next()
                .and_then(|&id| document.node(id))
                .unwrap();
            let default_dir = self
                .export_state
                .last_folder
                .clone()
                .unwrap_or_else(default_export_folder);
            let filename = suggested_filename(&frame.name, scale, format);
            cx.prompt_for_new_path(&default_dir, Some(&filename))
        });
        let folder_picker = (!copy && !single).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("Export here".into()),
            })
        });
        self.export_state.busy = true;
        self.export_state.feedback = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let destination = if let Some(picker) = save_picker {
                match picker.await {
                    Ok(Ok(Some(path))) => normalized_save_path(path, format)
                        .map(SaveDestination::Exact)
                        .map(Some),
                    Ok(Ok(None)) => Ok(None),
                    _ => Err("Could not open the save dialog.".into()),
                }
            } else if let Some(picker) = folder_picker {
                match picker.await {
                    Ok(Ok(paths)) => Ok(paths
                        .and_then(|paths| paths.into_iter().next())
                        .map(SaveDestination::Folder)),
                    _ => Err("Could not choose a folder.".into()),
                }
            } else {
                Ok(None)
            };
            let destination = match destination {
                Ok(path) if copy || path.is_some() => path,
                cancelled_or_failed => {
                    let _ = this.update(cx, |this, cx| {
                        this.export_state.busy = false;
                        this.export_state.feedback =
                            cancelled_or_failed.err().map(ExportFeedback::error);
                        cx.notify();
                    });
                    return;
                }
            };

            let result = cx
                .background_spawn(async move {
                    raster::export(
                        &document,
                        &selected,
                        &images,
                        fonts,
                        scale,
                        format,
                        destination.as_ref(),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.export_state.busy = false;
                this.export_state.feedback = Some(match result {
                    Ok(Output::Clipboard(image)) => {
                        cx.write_to_clipboard(image.into());
                        ExportFeedback::clipboard(format, scale)
                    }
                    Ok(Output::Files(files)) => {
                        this.export_state.last_folder =
                            files.last_file.parent().map(Path::to_path_buf);
                        ExportFeedback::files(files, format, scale)
                    }
                    Err(error) => ExportFeedback::error(error),
                });
                cx.notify();
            });
        })
        .detach();
        true
    }
}

enum Output {
    Clipboard(gpui::Image),
    Files(FileExport),
}

struct FileExport {
    saved: usize,
    total: usize,
    last_file: PathBuf,
    error: Option<String>,
}

enum SaveDestination {
    Exact(PathBuf),
    Folder(PathBuf),
}

impl SaveDestination {
    fn write(
        &self,
        name: &str,
        scale: u32,
        format: Format,
        bytes: &[u8],
    ) -> Result<PathBuf, String> {
        match self {
            Self::Exact(path) => save_exact(path, bytes),
            Self::Folder(folder) => save_unique(folder, name, scale, format, bytes),
        }
    }
}

fn default_export_folder() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if let Some(home) = home {
        let downloads = home.join("Downloads");
        if downloads.is_dir() { downloads } else { home }
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    }
}

fn normalized_save_path(mut path: PathBuf, format: Format) -> Result<PathBuf, String> {
    if path.file_name().is_none() {
        return Err("Choose a file name to save the export.".into());
    }
    if let Some(extension) = path.extension().filter(|ext| !ext.is_empty()) {
        if !extension
            .to_str()
            .is_some_and(|ext| format.accepts_extension(ext))
        {
            return Err(format!(
                "Use the .{} extension for a {} image.",
                format.native().extension(),
                format.label()
            ));
        }
    } else {
        path.set_extension(format.native().extension());
    }
    Ok(path)
}

fn suggested_filename(name: &str, scale: u32, format: Format) -> String {
    let stem = file_stem(name);
    let suffix = if scale == 2 { "@2x" } else { "" };
    format!("{stem}{suffix}.{}", format.native().extension())
}

fn file_stem(name: &str) -> String {
    let mut stem = String::new();
    for ch in name.trim_matches([' ', '.']).chars() {
        if stem.len() + ch.len_utf8() > 120 {
            break;
        }
        stem.push(if ch.is_control() || "/\\:*?\"<>|".contains(ch) {
            '_'
        } else {
            ch
        });
    }
    if stem.is_empty() {
        "Frame".into()
    } else {
        stem
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Atomically claim the name; never overwrite or follow an existing symlink.
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    if let Err(error) = file.write_all(bytes).and_then(|_| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

fn save_exact(path: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    write_new(path, bytes).map_err(|error| {
        if error.kind() == ErrorKind::AlreadyExists {
            "That file already exists. Choose a different name; nothing was overwritten.".into()
        } else {
            error.to_string()
        }
    })?;
    Ok(path.to_owned())
}

fn save_unique(
    folder: &Path,
    name: &str,
    scale: u32,
    format: Format,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let stem = file_stem(name);
    let suffix = if scale == 2 { "@2x" } else { "" };
    let ext = format.native().extension();
    for i in 1..=10_000 {
        let counter = if i == 1 {
            String::new()
        } else {
            format!(" ({i})")
        };
        let path = folder.join(format!("{stem}{counter}{suffix}.{ext}"));
        match write_new(&path, bytes) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Too many files with this name. Choose a different folder.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_filenames_cannot_escape_or_replace_existing_files() {
        let dir = std::env::temp_dir().join(format!("keel-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let one = save_unique(&dir, "../Desktop", 2, Format::Jpeg, b"original").unwrap();
        let two = save_unique(&dir, "../Desktop", 2, Format::Jpeg, b"copy").unwrap();
        assert_eq!(one.parent(), Some(dir.as_path()));
        assert_eq!(two.file_name().unwrap(), "_Desktop (2)@2x.jpg");
        assert_eq!(std::fs::read(&one).unwrap(), b"original");
        assert_eq!(std::fs::read(&two).unwrap(), b"copy");
        assert_eq!(file_stem("..."), "Frame");
        assert!(file_stem(&"海".repeat(250)).len() <= 120);
        std::fs::remove_file(one).unwrap();
        std::fs::remove_file(two).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn save_extensions_track_the_actual_image_format() {
        assert_eq!(
            normalized_save_path("Frame".into(), Format::Png).unwrap(),
            PathBuf::from("Frame.png")
        );
        assert_eq!(
            normalized_save_path("Frame.".into(), Format::Jpeg).unwrap(),
            PathBuf::from("Frame.jpg")
        );
        assert_eq!(
            normalized_save_path("Frame.JPEG".into(), Format::Jpeg).unwrap(),
            PathBuf::from("Frame.JPEG")
        );
        assert!(normalized_save_path("Frame.jpg".into(), Format::Png).is_err());
        assert!(normalized_save_path("/".into(), Format::Png).is_err());
        assert_eq!(
            suggested_filename("Mobile / dark", 2, Format::Png),
            "Mobile _ dark@2x.png"
        );
    }

    #[test]
    fn explicit_save_never_replaces_an_existing_file() {
        let dir = std::env::temp_dir().join(format!("keel-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("Artboard.png");
        assert_eq!(save_exact(&path, b"original").unwrap(), path);
        assert!(
            save_exact(&path, b"new")
                .unwrap_err()
                .contains("already exists")
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn export_feedback_distinguishes_copy_full_and_partial_saves() {
        let path = PathBuf::from("Exports/Board@2x.png");
        let copy = ExportFeedback::clipboard(Format::Png, 2);
        assert_eq!(copy.message, "PNG copied to clipboard at 2×.");
        assert!(!copy.warning && copy.reveal.is_none());

        let single = ExportFeedback::files(
            FileExport {
                saved: 1,
                total: 1,
                last_file: path.clone(),
                error: None,
            },
            Format::Png,
            2,
        );
        assert_eq!(single.message, "Saved Board@2x.png.");
        assert!(!single.warning);
        assert_eq!(single.reveal.as_deref(), Some(path.as_path()));

        let batch = ExportFeedback::files(
            FileExport {
                saved: 4,
                total: 4,
                last_file: path.clone(),
                error: None,
            },
            Format::Png,
            2,
        );
        assert_eq!(batch.message, "Exported 4 PNG files at 2×.");

        let partial = ExportFeedback::files(
            FileExport {
                saved: 1,
                total: 3,
                last_file: path.clone(),
                error: Some("Permission denied.".into()),
            },
            Format::Png,
            2,
        );
        assert_eq!(partial.message, "Saved 1 of 3 files. Permission denied.");
        assert!(partial.warning);
        assert_eq!(partial.reveal, Some(path));
    }
}

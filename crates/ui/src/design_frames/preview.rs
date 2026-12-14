//! Read-only snapshot job for the agent. Rasterization never sees the window or
//! camera zoom, and never writes an export file, clipboard item or board.
use gpui::Context;
use keel_proto::design_frames::PreviewArgs;
use serde_json::Value;

use super::{DesignEditor, export};

pub(crate) type PreviewJob = Box<dyn FnOnce() -> Result<Value, String> + Send>;

impl DesignEditor {
    pub(crate) fn preview_job(
        &self,
        args: PreviewArgs,
        cx: &Context<Self>,
    ) -> Result<PreviewJob, String> {
        args.validate()?;
        if self.unreadable {
            return Err("The saved design board could not be loaded.".into());
        }
        let document = self.before_drag.as_ref().unwrap_or(&self.document);
        let node = document
            .node(args.frame_id)
            .filter(|n| n.kind == super::model::Kind::Frame && n.parent.is_none() && !n.hidden)
            .ok_or("That visible frame could not be found.")?;
        debug_assert_eq!(node.id, args.frame_id);
        let snapshot = document.clone();
        let images = self.images.clone();
        let folder = self.preview_image_folder()?;
        let fonts = export::ExportFonts::from_app(cx)?;
        Ok(Box::new(move || {
            export::preview(&snapshot, args, &images, &folder, fonts)
        }))
    }
}

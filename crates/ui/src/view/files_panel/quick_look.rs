use super::*;
use std::path::{Path, PathBuf};

/// A file's identity for refresh checks: the pane can hold a presentation
/// or document open while the agent rewrites the file underneath it.
#[derive(Clone, Copy, Debug)]
pub(super) struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

impl PartialEq for FileStamp {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.modified == other.modified
    }
}

impl Eq for FileStamp {}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

fn missing_message(path: &Path) -> &'static str {
    if crate::files::is_document(path) {
        "The document is missing."
    } else {
        "The PowerPoint file is missing."
    }
}

fn matches_id(preview_id: Option<u64>, id: u64) -> bool {
    preview_id == Some(id)
}

fn stamp_changed(current: Option<FileStamp>, path: &Path) -> bool {
    file_stamp(path) != current
}

#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
mod pager;
#[cfg(target_os = "macos")]
mod slides;

#[cfg(target_os = "macos")]
use pager::Pager;

pub(super) struct Preview {
    id: u64,
    path: String,
    source: Load<PathBuf>,
    stamp: Option<FileStamp>,
    task: Option<gpui::Task<()>>,
    #[cfg(target_os = "macos")]
    native: Option<Result<Rc<native::PreviewView>, String>>,
    #[cfg(target_os = "macos")]
    pager: Option<Pager>,
    #[cfg(target_os = "macos")]
    slide_error: Option<String>,
}

static NEXT_PREVIEW_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn preview_id() -> u64 {
    NEXT_PREVIEW_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Preview {
    #[cfg(target_os = "macos")]
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    fn refresh_needed(&self) -> bool {
        let Load::Ready(source) = &self.source else {
            return false;
        };
        stamp_changed(self.stamp, source)
    }

    pub(super) fn state_json(&self) -> serde_json::Value {
        let (state, error) = match &self.source {
            Load::Loading => ("loading", None),
            Load::Ready(_) => ("ready", None),
            Load::Failed(error) => ("failed", Some(error.as_str())),
        };
        #[cfg(target_os = "macos")]
        let (state, error) = match self.slide_error.as_deref() {
            Some(error) => ("failed", Some(error)),
            None => (state, error),
        };
        let mut json = serde_json::json!({
            "path": self.path.as_str(),
            "state": state,
            "error": error,
            "document": crate::files::is_document(Path::new(&self.path)),
            "powerpoint": crate::files::is_powerpoint(Path::new(&self.path)),
            "bytes": self.stamp.map(|stamp| stamp.len),
        });
        #[cfg(target_os = "macos")]
        if let Some(native) = &self.native {
            json["native"] = match native {
                Ok(native) => native.debug_state(),
                Err(error) => serde_json::json!(error),
            };
        }
        json
    }

    pub(super) fn slide_state(&self) -> Option<serde_json::Value> {
        #[cfg(target_os = "macos")]
        return self.pager.as_ref().map(Pager::state_json);
        #[cfg(not(target_os = "macos"))]
        None
    }

    pub(super) fn release(self, cx: &mut Context<KeelWindow>) {
        #[cfg(target_os = "macos")]
        if let Some(pager) = self.pager {
            pager.release(cx);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = cx;
    }
}

impl KeelWindow {
    /// Resolve a document or deck to a local path and build its
    /// preview. `keep_existing` keeps the current preview visible while a
    /// refresh loads, so a changed file does not flash back to a skeleton.
    fn quick_look_resolve(&mut self, path: &str, keep_existing: bool, cx: &mut Context<Self>) {
        let path = path.to_owned();
        let chat = self.files.chat.clone();
        let client = self.client.clone();
        let id = preview_id();
        let missing = missing_message(Path::new(&path));
        let refresh_existing = keep_existing
            && self
                .files
                .viewer
                .quick_look
                .as_ref()
                .is_some_and(|preview| {
                    preview.path.as_str() == path.as_str()
                        && matches!(&preview.source, Load::Ready(_))
                });
        let preview_path = path.clone();
        #[cfg(target_os = "macos")]
        let data_dir = self.state.data_dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let source = if Path::new(&path).is_absolute() {
                Ok(PathBuf::from(&path))
            } else if let (Some(client), Some(chat)) = (client, chat) {
                client
                    .call(
                        "chat_file_info",
                        serde_json::json!({ "chat_id": chat, "path": path }),
                    )
                    .await
                    .and_then(|value| {
                        value["path"]
                            .as_str()
                            .map(PathBuf::from)
                            .ok_or_else(|| "File location unavailable.".into())
                    })
            } else {
                Err("File location unavailable.".into())
            };
            let (source, stamp) = match source {
                Ok(source) => {
                    cx.background_spawn(async move {
                        if source.is_absolute() && source.is_file() {
                            let stamp = file_stamp(&source);
                            (Load::Ready(source), stamp)
                        } else {
                            (Load::Failed(missing.into()), None)
                        }
                    })
                    .await
                }
                Err(error) => (Load::Failed(error), None),
            };
            #[cfg(target_os = "macos")]
            let (pager, slide_error) = if let Load::Ready(source) = &source
                && crate::files::is_powerpoint(Path::new(&path))
            {
                match Pager::open(source.clone(), data_dir, cx).await {
                    Ok(pager) => (Some(pager), None),
                    Err(error) => (None, Some(error)),
                }
            } else {
                (None, None)
            };
            #[cfg(target_os = "macos")]
            let paginated = if let Load::Ready(source) = &source
                && Path::new(&path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
            {
                let source = source.clone();
                cx.background_spawn(async move { pdf::Document::from_docx(&source) })
                    .await
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                if !matches_id(
                    this.files
                        .viewer
                        .quick_look
                        .as_ref()
                        .map(|preview| preview.id),
                    id,
                ) {
                    #[cfg(target_os = "macos")]
                    if let Some(pager) = pager {
                        pager.release(cx);
                    }
                    return;
                }
                #[cfg(target_os = "macos")]
                if paginated.is_some()
                    || this
                        .files
                        .viewer
                        .pdf
                        .as_ref()
                        .is_some_and(pdf::Preview::is_docx)
                {
                    this.files.viewer.clear_pdf(cx);
                    this.files.viewer.pdf =
                        paginated.map(|doc| pdf::Preview::paginated(&path, doc));
                }
                let preview = this.files.viewer.quick_look.as_mut().unwrap();
                preview.source = source;
                preview.stamp = stamp;
                #[cfg(target_os = "macos")]
                {
                    preview.native = None;
                    if let Some(old) = preview.pager.take() {
                        old.release(cx);
                    }
                    preview.pager = pager;
                    preview.slide_error = slide_error;
                }
                preview.task = None;
                cx.notify();
            });
        });
        if refresh_existing {
            let Some(preview) = self.files.viewer.quick_look.as_mut() else {
                return;
            };
            preview.id = id;
            preview.task = Some(task);
            return;
        }
        let preview = Preview {
            id,
            path: preview_path,
            source: Load::Loading,
            stamp: None,
            task: Some(task),
            #[cfg(target_os = "macos")]
            native: None,
            #[cfg(target_os = "macos")]
            pager: None,
            #[cfg(target_os = "macos")]
            slide_error: None,
        };
        self.files.viewer.clear_quick_look(cx);
        self.files.viewer.quick_look = Some(preview);
    }

    /// After a files refresh: reopen the selected document or deck only when
    /// its length or modification time moved. A refresh elsewhere in the pane
    /// must not reset the preview.
    pub(super) fn files_refresh_quick_look(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.files.viewer.quick_look.as_ref() else {
            return;
        };
        if self.files.selected.as_deref() != Some(preview.path.as_str())
            || !preview.refresh_needed()
        {
            return;
        }
        let path = preview.path.clone();
        self.quick_look_resolve(&path, true, cx);
    }

    /// The pane's Refresh button: reload the selected preview even when its
    /// metadata did not move, but keep the current view up until the new one
    /// lands.
    pub(super) fn files_force_refresh_quick_look(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.files.viewer.quick_look.as_ref() else {
            return;
        };
        if self.files.selected.as_deref() != Some(preview.path.as_str()) {
            return;
        }
        let path = preview.path.clone();
        self.quick_look_resolve(&path, true, cx);
    }

    pub(super) fn quick_look_open_button(&self, path: &str, t: Tokens) -> Option<AnyElement> {
        let preview = self.files.viewer.quick_look.as_ref()?;
        if preview.path != path {
            return None;
        }
        let Load::Ready(source) = &preview.source else {
            return None;
        };
        let source = source.clone();
        let button = icon_button("files-open-presentation-external", Icon::External, t)
            .tooltip(move |_, cx| {
                cx.new(|_| super::super::dotify_ui::Tip::new("Open in default app", t))
                    .into()
            })
            .tooltip_show_delay(super::super::tooltip::delay())
            .on_click(move |_, _, cx| cx.open_with_system(&source));
        Some(
            crate::motion::appear(
                button,
                ("quick-look-open", super::hash_key(&preview.path, false)),
                crate::motion::FAST,
                0.,
                self.reduced(),
            )
            .into_any_element(),
        )
    }

    pub(in crate::view) fn sync_quick_look_visibility(&self, width: f32) {
        #[cfg(target_os = "macos")]
        if let Some(preview) = &self.files.viewer.quick_look
            && let Some(Ok(native)) = &preview.native
            && (!self.quick_look_can_show()
                || self.files.selected.as_deref() != Some(preview.path.as_str())
                || (width < STACK_BELOW && self.files.viewer.reveal.is_some()))
        {
            native.hide();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = width;
    }

    #[cfg(target_os = "macos")]
    fn quick_look_can_show(&self) -> bool {
        // AppKit subviews sit above the GPUI scene, including its modal scrims.
        self.quick_look_tab_ready()
            && self.settings_leaving.is_none()
            && self.lightbox.is_none()
            && self.bubble_menu.is_none()
            && !self.show_chat_menu
            && self.delete_confirm_leaving.is_none()
            && self.delete_space_leaving.is_none()
            && !self.project_modal_open
            && self.project_modal_leaving.is_none()
            && self.confirming_delete_projects.is_none()
            && self.delete_projects_confirm_leaving.is_none()
            && !self.bots.customize_open
            && self.bots.customize_leaving.is_none()
            && self.bots.info_bot.is_none()
            && self.bots.info_leaving.is_none()
            && self.bots.confirming_delete.is_none()
            && self.bots.delete_leaving.is_none()
            && self.automations.draft.is_none()
            && self.automations.memory_draft.is_none()
            && !self.updates.confirm
            && self.updates.confirm_leaving.is_none()
    }

    pub(super) fn render_quick_look(
        &mut self,
        path: &str,
        width: f32,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self
            .files
            .viewer
            .quick_look
            .as_ref()
            .is_none_or(|preview| preview.path != path)
        {
            self.quick_look_resolve(path, false, cx);
        }
        if self
            .files
            .viewer
            .pdf
            .as_ref()
            .is_some_and(pdf::Preview::is_docx)
        {
            return self.render_pdf_view(path, width, t, window, cx);
        }
        let document = crate::files::is_document(Path::new(path));
        let failed_title = if document {
            "Can’t preview this document"
        } else {
            "Can’t preview this presentation"
        };
        #[cfg(target_os = "macos")]
        let show_native = self.quick_look_can_show();
        let reduced = self.reduced();
        let preview = self.files.viewer.quick_look.as_mut().unwrap();
        match &preview.source {
            Load::Loading => preview_skeleton(!document, t, reduced),
            Load::Failed(error) => empty_state(Icon::Alert, failed_title, error.clone(), t),
            #[cfg(target_os = "macos")]
            Load::Ready(source) => {
                if crate::files::is_powerpoint(Path::new(path)) {
                    return match &mut preview.pager {
                        Some(pager) => pager.render(t, reduced, window, cx),
                        None => empty_state_with_action(
                            Icon::Alert,
                            failed_title,
                            preview
                                .slide_error
                                .clone()
                                .unwrap_or_else(|| "Refresh the preview to try again.".into()),
                            t,
                            Some(open_external_button(source.clone(), t)),
                        ),
                    };
                }
                if !show_native {
                    return div().flex_1().into_any_element();
                }
                let source_path = source.clone();
                if preview.native.is_none() {
                    // Quick Look reports the page size only after its display
                    // bundle loads. Nudge a few frames so the fit-to-panel
                    // scale lands without waiting for the user to move.
                    cx.spawn(async move |this, cx| {
                        for delay in [180, 420, 900] {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(delay))
                                .await;
                            if this.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                let native = preview
                    .native
                    .get_or_insert_with(|| native::PreviewView::new(source, window).map(Rc::new));
                match native {
                    Ok(view) => {
                        let loading = view.loading();
                        let view = Rc::downgrade(view);
                        div()
                            .relative()
                            .flex_1()
                            .when(loading, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .flex_col()
                                        .child(preview_skeleton(false, t, reduced)),
                                )
                            })
                            .min_h_0()
                            // Leave the drawer's drag handle accessible to GPUI.
                            .pl(zpx(6.))
                            .child(
                                gpui::canvas(
                                    |_, _, _| (),
                                    move |bounds, _, window, _| {
                                        if let Some(view) = view.upgrade() {
                                            view.place(bounds, window, loading);
                                        }
                                    },
                                )
                                .size_full(),
                            )
                            .into_any_element()
                    }
                    Err(error) => empty_state_with_action(
                        Icon::Alert,
                        failed_title,
                        error.clone(),
                        t,
                        Some(open_external_button(source_path, t)),
                    ),
                }
            }
            #[cfg(not(target_os = "macos"))]
            Load::Ready(source) => {
                let _ = window;
                empty_state_with_action(
                    Icon::File,
                    if document {
                        "Document"
                    } else {
                        "PowerPoint presentation"
                    },
                    if document {
                        "Use Open in default app to view this document."
                    } else {
                        "Use Open in default app to view this presentation."
                    },
                    t,
                    Some(open_external_button(source.clone(), t)),
                )
            }
        }
    }
}

/// Preserve the preview's footprint while the renderer prepares its first frame.
pub(super) fn preview_skeleton(slide: bool, t: Tokens, reduced: bool) -> AnyElement {
    let sheet = div()
        .w_full()
        .max_w(zpx(if slide { 1080. } else { 480. }))
        .max_h_full()
        .aspect_ratio(if slide { 16. / 9. } else { 0.74 })
        .rounded(zpx(6.))
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.surface))
        .child(sheet_lines(slide, t));
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .bg(c(t.window))
        .when(slide, |d| d.px_2().pb(zpx(46.)))
        .when(!slide, |d| d.p_4())
        .child(crate::motion::shimmer(
            sheet,
            "document-preview-loading",
            0.,
            c(t.text).opacity(0.055),
            reduced,
        ))
        .into_any_element()
}

/// All lines share one sweep. Relative positions keep the page legible in
/// both the narrow drawer and the expanded viewer, including at reduced motion.
pub(super) fn sheet_lines(slide: bool, t: Tokens) -> gpui::Div {
    use gpui::relative;
    let line = |top: f32, width: f32, height: f32, ink: f32| {
        div()
            .absolute()
            .left(relative(0.09))
            .top(relative(top))
            .w(relative(width))
            .h(relative(height))
            .min_h(px(3.))
            .rounded(zpx(3.))
            .bg(c(t.text).opacity(ink))
    };
    let sheet = div().relative().size_full().overflow_hidden();
    if slide {
        return sheet
            .child(line(0.16, 0.18, 0.034, 0.12))
            .child(line(0.30, 0.68, 0.077, 0.21))
            .child(line(0.41, 0.48, 0.077, 0.21))
            .child(line(0.62, 0.74, 0.037, 0.13))
            .child(line(0.70, 0.56, 0.037, 0.13))
            .child(line(0.85, 0.17, 0.026, 0.10));
    }
    let mut sheet = sheet
        .child(line(0.08, 0.61, 0.036, 0.22))
        .child(line(0.14, 0.29, 0.017, 0.12));
    for (start, widths) in [
        (0.23, &[0.78, 0.82, 0.75, 0.80, 0.45][..]),
        (0.49, &[0.82, 0.73, 0.79, 0.56][..]),
        (0.71, &[0.74, 0.80, 0.77, 0.41][..]),
    ] {
        for (i, width) in widths.iter().enumerate() {
            sheet = sheet.child(line(start + i as f32 * 0.041, *width, 0.016, 0.13));
        }
    }
    sheet
}

fn open_external_button(source: PathBuf, t: Tokens) -> AnyElement {
    super::text_button("quick-look-open-external", "Open in default app", t)
        .on_click(move |_, _, cx| cx.open_with_system(&source))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_doc(label: &str) -> (PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("keel-quick-look-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Report.DOCX");
        std::fs::write(&path, b"first").unwrap();
        (dir, path)
    }

    #[test]
    fn refresh_reopens_only_after_the_file_moves() {
        let (dir, path) = temp_doc("refresh");
        let stamp = file_stamp(&path);
        assert!(!stamp_changed(stamp, &path));

        std::fs::write(&path, b"second and longer").unwrap();
        assert!(stamp_changed(stamp, &path));

        std::fs::remove_file(&path).unwrap();
        assert!(stamp_changed(stamp, &path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_async_results_are_ignored() {
        assert!(matches_id(Some(7), 7));
        assert!(!matches_id(Some(7), 8));
        assert!(!matches_id(None, 7));
    }
}

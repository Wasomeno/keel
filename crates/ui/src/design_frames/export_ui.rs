//! Clipboard and file export are separate actions. Only the file sheet owns
//! persistent-in-this-editor format and scale preferences.
use crate::style::{KeelStyled, zpx};
use crate::view::tooltip::TooltipExt;
use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, Bounds, ClickEvent, Context, Div, FocusHandle, FontWeight, KeyDownEvent,
    MouseDownEvent, Pixels, Role, Stateful, Window, div, prelude::*,
};
use gpui_base::Popup;
use keel_theme::Tokens;

use super::export::{Format, frame_export_dimensions};
use super::inspector::{hint, segment, segments};
use super::{DesignEditor, EditorHint, Rect, button};
use crate::{icons::Icon, keys::Dismiss, style::c};

const COPY_SCALE: u32 = 2;
const SHEET_WIDTH: f32 = 188.;
#[cfg(target_os = "macos")]
const COPY_HINT: &str = "Copy an image at 2× • ⇧⌘C on the canvas";
#[cfg(not(target_os = "macos"))]
const COPY_HINT: &str = "Copy an image at 2× • Ctrl+Shift+C on the canvas";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sheet {
    Clipboard,
    File,
}

#[derive(Default)]
struct SheetMotion {
    generation: u64,
    opening: Option<u64>,
}

impl SheetMotion {
    fn open(&mut self, pointer: bool, reduced: bool) {
        self.generation = self.generation.wrapping_add(1);
        self.opening = (pointer && !reduced).then_some(self.generation);
    }

    fn cut(&mut self) {
        self.opening = None;
    }
}

pub(super) struct ExportUiState {
    file_format: Format,
    file_scale: u32,
    sheet: Option<Sheet>,
    motion: SheetMotion,
    copy_trigger: FocusHandle,
    jpeg_item: FocusHandle,
    file_trigger: FocusHandle,
    format_item: FocusHandle,
}

impl ExportUiState {
    pub(super) fn new(cx: &mut Context<DesignEditor>) -> Self {
        Self {
            file_format: Format::Png,
            file_scale: 1,
            sheet: None,
            motion: SheetMotion::default(),
            copy_trigger: cx.focus_handle(),
            jpeg_item: cx.focus_handle(),
            file_trigger: cx.focus_handle(),
            format_item: cx.focus_handle(),
        }
    }

    pub(super) fn close(&mut self) -> bool {
        self.cut_motion();
        self.sheet.take().is_some()
    }

    pub(super) fn cut_motion(&mut self) {
        self.motion.cut();
    }

    fn trigger(&self, sheet: Sheet) -> &FocusHandle {
        match sheet {
            Sheet::Clipboard => &self.copy_trigger,
            Sheet::File => &self.file_trigger,
        }
    }
}

enum ExportSelection {
    Single { name: String, rect: Rect },
    Batch(usize),
}

impl ExportSelection {
    fn from_editor(editor: &DesignEditor) -> Option<Self> {
        let mut selected = editor.selected_frames();
        let first = selected.next()?;
        let count = selected.count() + 1;
        if count > 1 {
            return Some(Self::Batch(count));
        }
        let node = editor.document.node(first)?;
        let r = editor
            .scene
            .as_ref()?
            .nodes
            .iter()
            .find(|node| node.id == first)?
            .rect;
        Some(Self::Single {
            name: node.name.clone(),
            rect: r,
        })
    }

    fn button_label(&self) -> String {
        match self {
            Self::Single { .. } => "Export…".into(),
            Self::Batch(count) => format!("Export {count} frames…"),
        }
    }

    fn dimensions(&self, scale: u32) -> Result<String, String> {
        match self {
            Self::Single { rect, .. } => {
                frame_export_dimensions(*rect, scale).map(|(w, h)| format!("{w} × {h} px"))
            }
            Self::Batch(count) => Ok(format!("{count} separate files")),
        }
    }
}

impl DesignEditor {
    pub(super) fn export_footer(&self, t: Tokens, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let selection = ExportSelection::from_editor(self)?;
        let enabled = !self.export_state.busy();
        let row = div()
            .flex()
            .items_center()
            .gap(crate::style::Space::Xs.px())
            .when(matches!(selection, ExportSelection::Single { .. }), |d| {
                d.child(self.copy_image_button(enabled, t, cx))
            })
            .child(self.export_file_button(&selection, enabled, t, cx));
        let feedback = self.export_state.feedback();
        Some(
            div()
                .id("inspector-export")
                .role(Role::Group)
                .aria_label("Frame export")
                .flex_none()
                .flex()
                .flex_col()
                .gap(crate::style::Space::Xs.px())
                .px(crate::style::Space::Md.px())
                .py(crate::style::Space::Md.px())
                .border_t_1()
                .border_color(c(t.border))
                .child(row)
                .when(!enabled, |d| {
                    d.child(
                        div()
                            .id("export-progress")
                            .role(Role::Status)
                            .child(hint("Preparing image…", t)),
                    )
                })
                .when_some(feedback, |d, feedback| {
                    let message = feedback.message.clone();
                    d.child(
                        div()
                            .id("export-feedback")
                            .role(if feedback.warning {
                                Role::Alert
                            } else {
                                Role::Status
                            })
                            .min_w_0()
                            .text_size(zpx(crate::style::CAPTION.size))
                            .line_clamp(3)
                            .text_color(c(if feedback.warning {
                                t.warning
                            } else {
                                t.text_muted
                            }))
                            .child(message),
                    )
                    .when_some(feedback.reveal.clone(), |d, path| {
                        d.child(
                            action(
                                "reveal-export",
                                if cfg!(target_os = "macos") {
                                    "Show in Finder"
                                } else {
                                    "Show in Folder"
                                },
                                enabled,
                                t,
                            )
                            .px(crate::style::Space::Xs.px())
                            .h(zpx(21.))
                            .self_start()
                            .text_color(c(t.text_muted))
                            .on_click(move |_, _, cx| cx.reveal_path(&path)),
                        )
                    })
                }),
        )
    }

    fn copy_image_button(&self, enabled: bool, t: Tokens, cx: &mut Context<Self>) -> Popup {
        let expanded = self.export_ui.sheet == Some(Sheet::Clipboard);
        let direct = action("copy-frame-image", "Copy as PNG", enabled, t)
            .px(crate::style::Space::Xs.px())
            .rounded_r(zpx(0.))
            .aria_description("Copy the selected frame as a PNG image at 2×, not editable layers.")
            .aria_keyshortcuts(if cfg!(target_os = "macos") {
                "Shift+Meta+C"
            } else {
                "Ctrl+Shift+C"
            })
            .keel_tooltip(move |_, cx| cx.new(|_| EditorHint::new(COPY_HINT, t)).into())
            .when(enabled, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    this.export_ui.close();
                    this.start_frame_clipboard_export(Format::Png, COPY_SCALE, cx);
                    cx.notify();
                }))
            });
        let drop = action("copy-frame-options", "", enabled, t)
            .w(zpx(21.))
            .px(zpx(0.))
            .rounded_l(zpx(0.))
            .border_l_1()
            .border_color(c(t.border))
            .aria_label("Other clipboard formats")
            .aria_expanded(expanded)
            .when(expanded, |b| b.bg(c(t.selected)))
            .child(
                Icon::ChevronDown
                    .sized(crate::icons::IconSize::Xs)
                    .text_color(c(t.text_muted)),
            )
            .when(enabled, |b| {
                b.track_focus(&self.export_ui.copy_trigger)
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.toggle_export_sheet(Sheet::Clipboard, !event.is_keyboard(), window, cx)
                    }))
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                        if e.keystroke.key == "down"
                            && this.export_ui.sheet != Some(Sheet::Clipboard)
                        {
                            this.toggle_export_sheet(Sheet::Clipboard, false, window, cx);
                            stop_key(window, cx);
                        }
                        this.export_escape(e, window, cx);
                    }))
            });
        let split = div()
            .flex()
            .rounded(zpx(6.))
            .border_1()
            .border_color(c(t.border))
            .child(direct)
            .child(drop);
        let anchor = Rc::new(Cell::new(None));
        let measure = anchor.clone();
        Popup::new("clipboard-format-popup", split)
            .flex_none()
            .anchor(Anchor::BottomLeft)
            .offset(zpx(5.))
            .on_position(move |_, trigger| measure.set(Some(trigger)))
            .when(expanded, |popup| {
                let menu = sheet_surface(
                    "clipboard-format-menu",
                    "Clipboard format",
                    Role::Menu,
                    Sheet::Clipboard,
                    anchor,
                    t,
                    cx,
                )
                .w(zpx(156.))
                .p(crate::style::Space::Xs.px())
                .child(
                    action("copy-frame-jpeg", "Copy as JPEG", enabled, t)
                        .role(Role::MenuItem)
                        .w_full()
                        .justify_start()
                        .track_focus(&self.export_ui.jpeg_item)
                        .aria_description("Copy an image at 2× with a white background.")
                        .child(div().flex_1())
                        .child(hint("2×", t))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_export_sheet(window, cx, true);
                            this.start_frame_clipboard_export(Format::Jpeg, COPY_SCALE, cx);
                        })),
                );
                popup.content(self.export_popup_enter("clipboard-format", menu))
            })
    }

    fn export_file_button(
        &self,
        selection: &ExportSelection,
        enabled: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Popup {
        let expanded = self.export_ui.sheet == Some(Sheet::File);
        let label = selection.button_label();
        let trigger = action("export-frames", label, enabled, t)
            .h(zpx(27.))
            .w_full()
            .px(crate::style::Space::Xs.px())
            .aria_expanded(expanded)
            .aria_description("Choose settings for image files.")
            .bg(c(t.selected))
            .when(enabled, |b| {
                b.track_focus(&self.export_ui.file_trigger)
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.toggle_export_sheet(Sheet::File, !event.is_keyboard(), window, cx)
                    }))
                    .on_key_down(cx.listener(Self::export_escape))
            });
        let anchor = Rc::new(Cell::new(None));
        let measure = anchor.clone();
        Popup::new("frame-file-popup", trigger)
            .flex_1()
            .min_w_0()
            .anchor(Anchor::BottomRight)
            .offset(zpx(5.))
            .on_position(move |_, trigger| measure.set(Some(trigger)))
            .when(expanded, |popup| {
                let sheet = self.file_export_sheet(selection, anchor, t, cx);
                popup.content(self.export_popup_enter("frame-file-options", sheet))
            })
    }

    fn file_export_sheet(
        &self,
        selection: &ExportSelection,
        anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let ui = &self.export_ui;
        let dimensions = selection.dimensions(ui.file_scale);
        let save = dimensions.is_ok() && !self.export_state.busy();
        let title = match selection {
            ExportSelection::Single { name, .. } => name.clone(),
            ExportSelection::Batch(count) => format!("Export {count} frames"),
        };
        let (copy, warning) = match dimensions {
            Ok(copy) => (copy, false),
            Err(_) => ("Too large at this scale".into(), true),
        };
        sheet_surface(
            "frame-file-options",
            "Export image files",
            Role::Dialog,
            Sheet::File,
            anchor,
            t,
            cx,
        )
        .w(zpx(SHEET_WIDTH))
        .p(crate::style::Space::Md.px())
        .gap(crate::style::Space::Md.px())
        .child(
            div()
                .text_size(zpx(crate::style::SMALL.size))
                .font_weight(FontWeight::SEMIBOLD)
                .min_w_0()
                .truncate()
                .child(title),
        )
        .child(option_row(
            "Format",
            segments(t).flex_1().children(
                [
                    ("frame-png", Format::Png, "Preserves transparency"),
                    ("frame-jpeg", Format::Jpeg, "White background"),
                ]
                .into_iter()
                .map(|(id, f, description)| {
                    let selected = f == ui.file_format;
                    segment(id, f.label(), description, selected, t)
                        .when(selected, |b| b.track_focus(&ui.format_item))
                        .tab_index(0)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.export_ui.file_format = f;
                            this.export_ui.format_item.focus(window, cx);
                            cx.notify();
                        }))
                }),
            ),
            t,
        ))
        .child(option_row(
            "Scale",
            segments(t).flex_1().children(
                [
                    ("frame-scale-1", "1×", "Original size", 1),
                    ("frame-scale-2", "2×", "Double size", 2),
                ]
                .into_iter()
                .map(|(id, label, description, scale)| {
                    segment(id, label, description, scale == ui.file_scale, t)
                        .tab_index(0)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.export_ui.file_scale = scale;
                            cx.notify();
                        }))
                }),
            ),
            t,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(crate::style::Space::Xs.px())
                .pt(crate::style::Space::Xs.px())
                .border_t_1()
                .border_color(c(t.border))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(zpx(10.))
                        .text_color(c(if warning { t.warning } else { t.text_muted }))
                        .child(copy),
                )
                .child(
                    action("save-frame-files", "Save…", save, t)
                        .px(crate::style::Space::Xs.px())
                        .bg(c(t.input))
                        .font_weight(FontWeight::MEDIUM)
                        .aria_description("Pick a destination using the system file browser.")
                        .when(save, |b| {
                            b.on_click(cx.listener(|this, _, window, cx| {
                                let format = this.export_ui.file_format;
                                let scale = this.export_ui.file_scale;
                                this.close_export_sheet(window, cx, true);
                                this.start_frame_file_export(format, scale, cx);
                            }))
                        }),
                ),
        )
    }

    fn export_popup_enter(&self, id: &str, surface: Stateful<Div>) -> AnyElement {
        if let Some(generation) = self.export_ui.motion.opening {
            // Both footer popups open upward. Keep geometry and viewport snapping
            // in GPUI Popup, and animate only its already-anchored content.
            crate::motion::popover(
                surface,
                &format!("{id}-{generation}"),
                true,
                None,
                self.reduced_motion(),
            )
        } else {
            surface.into_any_element()
        }
    }

    fn toggle_export_sheet(
        &mut self,
        sheet: Sheet,
        pointer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.export_ui.sheet == Some(sheet) {
            self.close_export_sheet(window, cx, true);
            return;
        }
        self.menu = None;
        let reduced = self.reduced_motion();
        self.export_ui.motion.open(pointer, reduced);
        self.export_ui.sheet = Some(sheet);
        match sheet {
            Sheet::Clipboard => &self.export_ui.jpeg_item,
            Sheet::File => &self.export_ui.format_item,
        }
        .focus(window, cx);
        cx.notify();
    }

    fn close_export_sheet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        restore_focus: bool,
    ) {
        if let Some(sheet) = self.export_ui.sheet.take() {
            // Cut on dismissal. Retaining Copy/Save controls could retain
            // keyboard focus or display another selection's export settings.
            self.export_ui.cut_motion();
            if restore_focus {
                self.export_ui.trigger(sheet).focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn dismiss_export_sheet(
        &mut self,
        _: &Dismiss,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.export_ui.sheet.is_some() {
            self.close_export_sheet(window, cx, true);
            stop_key(window, cx);
        } else {
            cx.propagate();
        }
    }

    fn export_escape(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.export_ui.sheet.is_some() {
            self.close_export_sheet(window, cx, true);
            stop_key(window, cx);
        }
    }
}

fn stop_key(window: &mut Window, cx: &mut Context<DesignEditor>) {
    window.prevent_default();
    cx.stop_propagation();
}

fn action(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    enabled: bool,
    t: Tokens,
) -> Stateful<Div> {
    button(id, label, enabled, t)
        .accessibility_id(id)
        .justify_center()
        .text_size(zpx(crate::style::CAPTION.size))
        .when(enabled, |b| {
            b.tab_index(0)
                .focus(|b| b.border_1().border_color(c(t.focus)))
        })
}

fn option_row(name: &'static str, control: Div, t: Tokens) -> Div {
    div()
        .flex()
        .items_center()
        .gap(crate::style::Space::Xs.px())
        .child(div().w(zpx(38.)).flex_none().child(hint(name, t)))
        .child(control)
}

fn sheet_surface(
    id: &'static str,
    label: &'static str,
    role: Role,
    sheet: Sheet,
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    t: Tokens,
    cx: &mut Context<DesignEditor>,
) -> Stateful<Div> {
    div()
        .id(id)
        .accessibility_id(id)
        .aria_label(label)
        .role(role)
        .tab_group()
        .floating_surface(t)
        .flex()
        .flex_col()
        .on_action(cx.listener(DesignEditor::dismiss_export_sheet))
        .on_key_down(cx.listener(DesignEditor::export_escape))
        .on_mouse_down_out(
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                if this.export_ui.sheet == Some(sheet)
                    && !anchor
                        .get()
                        .is_some_and(|trigger| trigger.contains(&event.position))
                {
                    this.close_export_sheet(window, cx, false);
                }
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_sheet_motion_only_enters_from_pointer_without_reduced_motion() {
        let mut state = SheetMotion::default();
        state.open(true, false);
        let first = state.opening.expect("pointer entrance");
        state.cut();
        assert_eq!(state.opening, None);
        state.open(false, false);
        assert_eq!(state.opening, None);
        state.open(true, true);
        assert_eq!(state.opening, None);
        state.open(true, false);
        assert_ne!(
            state.opening,
            Some(first),
            "reopening needs a fresh animation"
        );
        assert!(state.opening.is_some());
    }

    #[test]
    fn file_options_announce_same_rounded_dimensions_as_exporter() {
        let sample = ExportSelection::Single {
            name: "Desktop".into(),
            rect: Rect::new(17., -25., 1440.25, 960.),
        };
        assert_eq!(sample.button_label(), "Export…");
        assert_eq!(sample.dimensions(1).unwrap(), "1441 × 960 px");
        assert_eq!(sample.dimensions(2).unwrap(), "2881 × 1920 px");
        let batch = ExportSelection::Batch(5);
        assert_eq!(batch.button_label(), "Export 5 frames…");
        assert_eq!(batch.dimensions(2).unwrap(), "5 separate files");
        assert_eq!(COPY_SCALE, 2);
    }
}

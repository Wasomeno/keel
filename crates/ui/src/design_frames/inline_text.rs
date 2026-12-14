//! Native, transient text editing on the canvas. Only committing the draft
//! changes the document (including a Text-tool placement).
use super::*;
use gpui::{AnyElement, App, AvailableSpace, ContentMask, Focusable, point, rgb, size};
use gpui_base::input::{Escape, InputAccessibility, InputEditorStyle, TextareaState};

#[derive(Clone, Copy)]
enum Target {
    Existing(Id),
    New { parent: Option<Id>, rect: DocRect },
}

#[derive(Clone, Copy)]
struct TextPlacement {
    rect: Rect,
    clip: Option<Rect>,
    font_size: f32,
    weight: appearance::TextWeight,
    color: u32,
}

impl TextPlacement {
    fn from_node(node: &model::Node, resolved: &model::Resolved) -> Option<Self> {
        if node.kind != Kind::Text || resolved.hidden || resolved.locked {
            return None;
        }
        let placement = Self {
            rect: vp_rect(resolved.rect),
            clip: resolved.clip.map(vp_rect),
            font_size: node.font_size,
            weight: node.appearance.text_weight,
            color: node.fill,
        };
        placement.visible_world()?;
        Some(placement)
    }

    fn visible_world(self) -> Option<Rect> {
        self.clip
            .map_or(Some(self.rect), |clip| self.rect.intersect(clip))
    }

    fn reveal(self, camera: &mut Camera, viewport: Point) {
        let Some(world) = self.visible_world() else {
            return;
        };
        let screen = camera.screen_rect(world);
        let onscreen = screen.intersect(Rect::new(0., 0., viewport.x, viewport.y));
        let readable = self.font_size * camera.zoom >= 9. && screen.w >= 24.;
        if readable && onscreen.is_some() {
            return;
        }
        let mut fitted = *camera;
        fitted.fit(world, viewport);
        // Reveal tiny text without zooming an entire artboard unnecessarily.
        let zoom = fitted
            .zoom
            .min((13. / self.font_size).max(42. / world.w).max(camera.zoom));
        if onscreen.is_none() || zoom > camera.zoom {
            let center = Point::new(world.x + world.w * 0.5, world.y + world.h * 0.5);
            camera.zoom = zoom;
            camera.pan = Point::new(
                viewport.x * 0.5 - center.x * zoom,
                viewport.y * 0.5 - center.y * zoom,
            );
        }
    }

    fn screen(self, camera: Camera, canvas: Rect) -> (Rect, Option<Rect>, f32) {
        let mut edit = camera.screen_rect(self.rect);
        // Preserve the authored width/anchor for wrapping and caret coordinates;
        // only the content mask changes when an ancestor clips the editor.
        let font_size = (self.font_size * camera.zoom).clamp(9., 512.);
        edit.h = edit.h.max(font_size * 1.25);
        let world_mask = self.clip.map(|clip| camera.screen_rect(clip));
        let visible = edit
            .intersect(canvas)
            .and_then(|rect| world_mask.map_or(Some(rect), |mask| rect.intersect(mask)));
        (edit, visible, font_size)
    }
}

pub(super) struct InlineText {
    target: Target,
    input: Entity<TextareaState>,
    placement: TextPlacement,
    hit: Rc<Cell<Option<Bounds<Pixels>>>>,
    _events: Subscription,
}

impl InlineText {
    pub(super) fn existing_id(&self) -> Option<Id> {
        match self.target {
            Target::Existing(id) => Some(id),
            Target::New { .. } => None,
        }
    }

    pub(super) fn contains(&self, point: gpui::Point<Pixels>) -> bool {
        self.hit.get().is_some_and(|bounds| bounds.contains(&point))
    }
}

pub(super) struct InlineOverlay {
    input: Entity<TextareaState>,
    placement: TextPlacement,
    hit: Rc<Cell<Option<Bounds<Pixels>>>>,
    owner: gpui::WeakEntity<DesignEditor>,
    tokens: Tokens,
}

pub(super) struct InlineOverlayPaint {
    element: AnyElement,
    mask: Bounds<Pixels>,
    editor: Bounds<Pixels>,
    outline: gpui::Hsla,
}

impl InlineOverlay {
    pub(super) fn prepaint(
        self,
        canvas: Bounds<Pixels>,
        camera: Camera,
        window: &mut Window,
        cx: &mut App,
    ) -> InlineOverlayPaint {
        let (editor, visible, font_size) = self.placement.screen(
            camera,
            Rect::new(0., 0., canvas.size.width.into(), canvas.size.height.into()),
        );
        let bounds_in_window = |r: Rect| {
            Bounds::new(
                canvas.origin + point(px(r.x), px(r.y)),
                size(px(r.w), px(r.h)),
            )
        };
        let editor = bounds_in_window(editor);
        let visible = visible.map(bounds_in_window);
        self.hit.set(visible);
        // Keep the input mounted and focused even if the camera scrolls it off
        // screen. Its paint and pointer hit should disappear, not its draft.
        let mask = visible.unwrap_or_else(|| Bounds::new(canvas.origin, size(px(0.), px(0.))));
        let cancel = self.owner.clone();
        let input_id = self.input.entity_id();
        // Use the artwork's ink (and type weight). Give it a contrasting
        // temporary editing surface without adding any fill to the document.
        let ink: gpui::Hsla = rgb(self.placement.color).into();
        let backdrop = if ink.l < 0.5 {
            rgb(0xfafafa)
        } else {
            rgb(0x202125)
        };
        let mut element = div()
            .id(("design-inline-text", input_id))
            .w(editor.size.width)
            .h(editor.size.height)
            .overflow_hidden()
            .bg(backdrop)
            .text_color(ink)
            .font_family(crate::style::SANS)
            .font_weight(match self.placement.weight {
                appearance::TextWeight::Regular => FontWeight::NORMAL,
                appearance::TextWeight::Semibold => FontWeight::SEMIBOLD,
                appearance::TextWeight::Bold => FontWeight::BOLD,
            })
            .text_size(px(font_size))
            .line_height(px(font_size * 1.25))
            .capture_action(move |_: &Escape, window, cx| {
                let canceled = cancel
                    .update(cx, |this, cx| {
                        if this.is_inline_input(input_id) {
                            this.finish_inline_text(false, true, Some(window), cx);
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if canceled {
                    cx.stop_propagation();
                }
            })
            .child(self.input)
            .into_any_element();
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
            element.prepaint_as_root(
                editor.origin,
                size(
                    AvailableSpace::Definite(editor.size.width),
                    AvailableSpace::Definite(editor.size.height),
                ),
                window,
                cx,
            );
        });
        InlineOverlayPaint {
            element,
            mask,
            editor,
            outline: c(self.tokens.info),
        }
    }
}

impl InlineOverlayPaint {
    pub(super) fn paint(mut self, window: &mut Window, cx: &mut App) {
        window.with_content_mask(Some(ContentMask { bounds: self.mask }), |window| {
            self.element.paint(window, cx);
            window.paint_quad(gpui::outline(
                self.editor,
                self.outline,
                gpui::BorderStyle::Solid,
            ));
        });
    }
}

impl DesignEditor {
    pub(crate) fn inline_text_focused(&self, window: &Window, cx: &App) -> bool {
        self.inline_text
            .as_ref()
            .is_some_and(|edit| edit.input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(super) fn inline_overlay(&self, cx: &Context<Self>) -> Option<InlineOverlay> {
        let edit = self.inline_text.as_ref()?;
        Some(InlineOverlay {
            input: edit.input.clone(),
            placement: edit.placement,
            hit: edit.hit.clone(),
            owner: cx.weak_entity(),
            tokens: self.tokens,
        })
    }

    fn is_inline_input(&self, id: gpui::EntityId) -> bool {
        self.inline_text
            .as_ref()
            .is_some_and(|edit| edit.input.entity_id() == id)
    }

    pub(super) fn start_inline_text(
        &mut self,
        id: Id,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.inline_text.as_ref().and_then(InlineText::existing_id) == Some(id) {
            return true;
        }
        self.finish_inline_text(true, false, Some(window), cx);
        let Some(node) = self.document.node(id) else {
            return false;
        };
        if node.kind != Kind::Text {
            return false;
        }
        let Some(placement) = self
            .document
            .resolve()
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| TextPlacement::from_node(node, r))
        else {
            return false;
        };
        let text = node.text.clone();
        self.select(Some(id), window, cx);
        self.open_inline_text(Target::Existing(id), placement, text, window, cx);
        true
    }

    pub(super) fn draw_inline_text(
        &mut self,
        parent: Option<Id>,
        rect: DocRect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_inline_text(true, false, Some(window), cx);
        // Resolve the proposed box with the actual layout engine, including
        // stack placement and ancestor clips, without inserting a live layer.
        let mut preview = self.document.clone();
        let id = preview.add(Kind::Text, parent, rect);
        let placement = preview.node(id).and_then(|node| {
            preview
                .resolve()
                .iter()
                .find(|r| r.id == id)
                .and_then(|r| TextPlacement::from_node(node, r))
        });
        if let Some(placement) = placement {
            self.open_inline_text(
                Target::New { parent, rect },
                placement,
                String::new(),
                window,
                cx,
            );
        } else {
            self.error = Some("Draw the text where it is visible inside the frame.".into());
            cx.notify();
        }
    }

    fn open_inline_text(
        &mut self,
        target: Target,
        placement: TextPlacement,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(canvas) = self.canvas_bounds.get() {
            let mut camera = self.camera.get();
            placement.reveal(
                &mut camera,
                Point::new(canvas.size.width.into(), canvas.size.height.into()),
            );
            self.camera.set(camera);
            self.fit_next.set(None);
        }
        self.menu = None;
        self.space_pan = false;
        let ink: gpui::Hsla = rgb(placement.color).into();
        let highlight = c(self.tokens.info);
        let input = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx)
                .default_value(text)
                .placeholder("Type here")
                .submit_on_enter(true)
                .soft_wrap(true);
            input.set_editor_style(InputEditorStyle {
                foreground: ink,
                muted_foreground: ink.opacity(0.60),
                caret: ink,
                selection: highlight.opacity(0.38),
                ..Default::default()
            });
            input.set_accessibility(
                InputAccessibility::new(Some(gpui::Role::TextInput))
                    .with_label(Some("Canvas text".into())),
            );
            input
        });
        let events = cx.subscribe_in(&input, window, |this, source, event, window, cx| {
            if !this.is_inline_input(source.entity_id()) {
                return;
            }
            match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    this.finish_inline_text(true, true, Some(window), cx);
                }
                InputEvent::Blur => this.finish_inline_text(true, false, Some(window), cx),
                _ => {}
            }
        });
        self.inline_text = Some(InlineText {
            target,
            input: input.clone(),
            placement,
            hit: Rc::new(Cell::new(None)),
            _events: events,
        });
        self.scene = None;
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn finish_inline_text(
        &mut self,
        commit: bool,
        restore_focus: bool,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.inline_text.take() else {
            return;
        };
        self.scene = None;
        if commit {
            let text = edit.input.read(cx).value().to_string();
            let before = self.document.clone();
            let mut new_selection = None;
            match edit.target {
                Target::Existing(id)
                    if !self.document.layer_hidden(id) && !self.document.layer_locked(id) =>
                {
                    if let Some(node) = self.document.node_mut(id).filter(|n| n.kind == Kind::Text)
                    {
                        node.text = text;
                    }
                }
                Target::New { parent, rect }
                    if !text.is_empty()
                        && parent.is_none_or(|id| {
                            self.document
                                .node(id)
                                .is_some_and(|n| n.kind == Kind::Frame)
                                && !self.document.layer_hidden(id)
                                && !self.document.layer_locked(id)
                        }) =>
                {
                    let id = self.document.add(Kind::Text, parent, rect);
                    if let Some(node) = self.document.node_mut(id) {
                        node.text = text;
                        new_selection = Some(id);
                    }
                }
                _ => {}
            }
            if let Some(id) = new_selection {
                if let Some(window) = window.as_deref_mut() {
                    self.select(Some(id), window, cx);
                } else {
                    self.selected = Some(id);
                    self.selected_extra.clear();
                    if let Some(frame) = self.top_frame_for(id) {
                        self.focused_frame = Some(frame);
                    }
                }
            }
            if let Some(window) = window.as_deref_mut() {
                self.finish_edit(before, window, cx);
            } else if before != self.document {
                self.history.record(before);
                self.persist();
            }
        }
        if restore_focus && let Some(window) = window {
            self.focus(window, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(clip: Option<Rect>) -> TextPlacement {
        TextPlacement {
            rect: Rect::new(10., 10., 200., 30.),
            clip,
            font_size: 18.,
            weight: appearance::TextWeight::Regular,
            color: 0,
        }
    }

    #[test]
    fn clipped_editor_preserves_layout_width_and_origin() {
        let camera = Camera {
            zoom: 1.,
            pan: Point::new(-15., 5.),
        };
        let p = placement(Some(Rect::new(30., 15., 60., 45.)));
        let (editor, visible, font) = p.screen(camera, Rect::new(0., 0., 350., 180.));
        assert_eq!(editor, Rect::new(-5., 15., 200., 30.));
        assert_eq!(visible, Some(Rect::new(15., 20., 60., 25.)));
        assert_eq!(font, 18.);
    }

    #[test]
    fn scrolling_off_canvas_hides_overlay_without_discarding_layout() {
        let camera = Camera {
            zoom: 1.,
            pan: Point::new(-300., 0.),
        };
        let (editor, visible, _) = placement(None).screen(camera, Rect::new(0., 0., 350., 180.));
        assert_eq!(editor.w, 200.);
        assert!(visible.is_none());
    }

    #[test]
    fn tiny_text_is_brought_into_view_without_overshooting_readable_size() {
        let mut camera = Camera {
            zoom: 0.14,
            pan: Point::new(0., 0.),
        };
        let p = placement(None);
        p.reveal(&mut camera, Point::new(350., 180.));
        let (_, visible, font) = p.screen(camera, Rect::new(0., 0., 350., 180.));
        assert!(visible.is_some());
        assert!((font - 13.).abs() < 0.01);
    }
}

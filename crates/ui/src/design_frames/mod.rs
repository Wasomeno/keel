//! Local, editable native design boards. The camera and selection are view state,
//! while the design document is portable JSON and does not depend on GPUI.
mod agent;
mod appearance;
mod arrange;
mod canvas_tools;
mod constraints;
mod export;
mod export_ui;
mod inline_text;
mod inspector;
mod layer_edit;
mod layers;
mod model;
mod preview;
mod viewport;

use crate::hover_fade::HoverFadeExt;
use crate::view::tooltip::TooltipExt;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AppContext, Bounds, ClickEvent, Context, DispatchPhase, Entity, FocusHandle, FontWeight,
    HitboxBehavior, HitboxId, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Render, RenderImage, ScrollDelta, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use gpui_base::input::{Input, InputEvent, InputState};
use keel_theme::Tokens;

use crate::icons::Icon;
use crate::style::{KeelStyled, c, zpx};
pub(crate) use agent::{
    DesignAgentRequest, DesignFrameTag, FRAME_CHAT_NOT_VISIBLE, frame_chat_visible,
    with_visible_frame_chat,
};
use appearance::{Appearance, ImageFit, Stroke};
use canvas_tools::{CanvasTool, marquee_rect, past_drag_threshold};
use model::{Document, History, Id, Kind, Layout, Rect as DocRect, Sizing};
pub(crate) use preview::PreviewJob;
use viewport::{Camera, Guide, Handle, MoveSnap, Point, Rect, RenderKind, RenderNode};

// Editor chrome follows application zoom; board/camera/measurement coordinates
// are separate and remain in their own units.
const TOOLBAR_H: f32 = 36.;
const STATUS_BAR_H: f32 = 33.;
const FRAME_PICKER_MAX_W: f32 = 190.;
const ZOOM_READOUT_W: f32 = 35.;
const DRAWER_H: f32 = 224.;
const MENU_ROW_H: f32 = 27.;
const COMPACT_CONTROL_RADIUS: f32 = 5.;

const DOC_FILE: &str = "board.json";
const PADDING_INPUT: usize = 5;
const GAP_INPUT: usize = 6;
const SIDE_INPUTS: [usize; 4] = [7, 8, 9, 10];
const SIZE_LIMIT_INPUTS: [usize; 4] = [11, 12, 13, 14];
const FONT_SIZE_INPUT: usize = 15;
const OPACITY_INPUT: usize = 16;
const RADIUS_INPUT: usize = 17;
const STROKE_WIDTH_INPUT: usize = 18;
const STROKE_COLOR_INPUT: usize = 19;
const FOCAL_X_INPUT: usize = 20;
const FOCAL_Y_INPUT: usize = 21;
const INSPECTOR_INPUT_COUNT: usize = 22;
const SAMPLE_IMAGE: &str = "sample-hero";
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_IMAGE_AREA: u64 = 4096 * 4096;

// Below this width, Layers and Properties are drawers inside the editor.
const WIDE_PANEL: f32 = 820.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drawer {
    Layers,
    Properties,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolMenu {
    Insert,
    Frames,
}

#[derive(Clone, Copy)]
enum Fit {
    Auto,
    Board,
    Layer(Id),
    Selection,
    Region(Rect),
}

#[derive(Clone, Copy)]
enum Drag {
    Pan {
        last: Point,
        button: MouseButton,
    },
    Draw {
        tool: CanvasTool,
        start: Point,
        current: Point,
        square: bool,
        centered: bool,
    },
    Marquee {
        start: Point,
        current: Point,
        additive: bool,
    },
    GroupResize {
        at: Point,
        original: Rect,
        handle: Handle,
        changed: bool,
    },
    Node {
        id: Id,
        at: Point,
        original: Rect,
        resize: Option<Handle>,
        changed: bool,
        copy: Option<Id>,
    },
}

/// Geometry captured once per move, in world units. Guides never target the
/// moving subtree, its hidden portions, or unrelated nested layers.
struct SnapBoard {
    frames: Vec<(Id, Rect, bool)>,
    targets: HashMap<Option<Id>, Vec<Rect>>,
}

impl SnapBoard {
    fn new(document: &Document, moving: Id) -> Self {
        let by_id: HashMap<_, _> = document.nodes.iter().map(|node| (node.id, node)).collect();
        let mut frames = Vec::new();
        let mut targets: HashMap<Option<Id>, Vec<Rect>> = HashMap::new();
        // Resolve walks depth-first; descendants of the moving layer follow it
        // until the next node at the same or a shallower depth.
        let mut skip_depth = None;
        for r in document.resolve() {
            if r.id == moving {
                skip_depth = Some(r.depth);
                continue;
            }
            if let Some(depth) = skip_depth {
                if r.depth > depth {
                    continue;
                }
                skip_depth = None;
            }
            if r.hidden {
                continue;
            }
            let Some(node) = by_id.get(&r.id) else {
                continue;
            };
            let visible = match r.clip {
                Some(mask) => r.rect.intersect(mask),
                None => Some(r.rect),
            };
            let Some(visible) = visible else {
                continue;
            };
            let rect = vp_rect(visible);
            targets.entry(node.parent).or_default().push(rect);
            if node.kind == Kind::Frame && !r.locked {
                let free = node.layout == Layout::Free;
                frames.push((node.id, rect, free));
                if free {
                    // A frame's own edges and center are also alignment targets
                    // for its free-positioned children.
                    targets.entry(Some(node.id)).or_default().push(rect);
                }
            }
        }
        Self { frames, targets }
    }

    fn destination(&self, p: Point) -> Option<(Id, bool)> {
        self.frames
            .iter()
            .rev()
            .find_map(|(id, rect, free)| rect.contains(p).then_some((*id, *free)))
    }

    fn snap(&self, proposed: Rect, pointer: Point, camera: Camera, canvas: Rect) -> MoveSnap {
        let world = camera.screen_to_world(pointer);
        let parent = match self.destination(world) {
            Some((id, true)) => Some(id),
            Some((_, false)) => {
                return MoveSnap {
                    rect: proposed,
                    guides: [None; 2],
                };
            }
            None => None,
        };
        let candidates = self
            .targets
            .get(&parent)
            .map(Vec::as_slice)
            .unwrap_or_default();
        viewport::snap_move(proposed, candidates, camera, canvas)
    }
}

/// World-space artwork and the Layers catalog only change on a document
/// mutation or when an image arrives. Camera and pointer redraws reuse both.
struct Scene {
    nodes: Rc<[RenderNode]>,
    layers: Rc<layers::LayerCatalog>,
}

pub(crate) enum DesignEditorEvent {
    ReferenceNodes {
        nodes: Vec<DesignFrameTag>,
        focus_composer: bool,
    },
    SelectionChanged,
}

impl gpui::EventEmitter<DesignEditorEvent> for DesignEditor {}

pub(crate) struct DesignEditor {
    board_store: Option<BoardStore>,
    last_persisted: Option<Document>,
    wide: bool,
    tokens: Tokens,
    dark: bool,
    drawer: Option<Drawer>,
    menu: Option<ToolMenu>,
    tool_menu_exit: Option<(ToolMenu, u64)>,
    tool_menu_gen: u64,
    tool_menu_keyboard: bool,
    reduced_motion: bool,
    tool_menu_bounds: Rc<Cell<[Option<Bounds<Pixels>>; 3]>>,
    tool: CanvasTool,
    space_pan: bool,
    focused_frame: Option<Id>,
    document: Document,
    history: History,
    camera: Rc<Cell<Camera>>,
    canvas_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    canvas_hitbox: Rc<Cell<Option<HitboxId>>>,
    fit_next: Rc<Cell<Option<Fit>>>,
    selected: Option<Id>,
    selected_extra: BTreeSet<Id>,
    chat_highlight: Option<Id>,
    context_menu: Option<(gpui::Point<Pixels>, Id)>,
    context_menu_gen: u64,
    inline_text: Option<inline_text::InlineText>,
    layers_search: Entity<InputState>,
    layers_scroll: gpui::UniformListScrollHandle,
    collapsed_layers: BTreeSet<Id>,
    drag: Option<Drag>,
    before_drag: Option<Document>,
    snap_board: Option<SnapBoard>,
    snap_guides: [Option<Guide>; 2],
    images: HashMap<String, Arc<RenderImage>>,
    images_loading: BTreeSet<String>,
    scene: Option<Scene>,
    inputs: [Entity<InputState>; INSPECTOR_INPUT_COUNT],
    inspector_baseline: RefCell<[String; INSPECTOR_INPUT_COUNT]>,
    show_size_limits: bool,
    export_state: export::ExportState,
    export_ui: export_ui::ExportUiState,
    _input_subs: Vec<Subscription>,
    focus: FocusHandle,
    saved: bool,
    unreadable: bool,
    error: Option<String>,
}

impl DesignEditor {
    pub(crate) fn new_for_chat(
        data_dir: &Path,
        chat_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let board_store = BoardStore::for_chat(data_dir, chat_id);
        let loaded = board_store
            .as_ref()
            .ok_or_else(|| "A valid chat is required for a design board.".to_string())
            .and_then(BoardStore::load);
        let (last_persisted, error) = match loaded {
            Ok(document) => (document, None),
            Err(error) => (
                None,
                Some(format!("Could not load this chat's design board: {error}")),
            ),
        };
        let document = last_persisted.clone().unwrap_or_default();
        let saved = last_persisted.is_some();
        let unreadable = error.is_some();
        let inputs = [
            "Layer name",
            "Width",
            "Height",
            "Text",
            "Hex color",
            "Padding",
            "Gap",
            "Top padding",
            "Right padding",
            "Bottom padding",
            "Left padding",
            "No minimum",
            "No maximum",
            "No minimum",
            "No maximum",
            "Font size",
            "Opacity %",
            "Corner radius",
            "Stroke width",
            "Stroke color",
            "Horizontal crop %",
            "Vertical crop %",
        ]
        .map(|label| cx.new(|cx| InputState::new(window, cx).placeholder(label)));
        let mut subs: Vec<Subscription> =
            inputs
                .iter()
                .map(|input| {
                    cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                        match event {
                            InputEvent::PressEnter { .. } => this.apply_inspector(window, cx),
                            InputEvent::Change => cx.notify(),
                            _ => {}
                        }
                    })
                })
                .collect();
        let layers_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search layers"));
        subs.push(
            cx.subscribe(&layers_search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );
        let focus = cx.focus_handle();
        subs.push(cx.on_focus_out(&focus, window, |this, _, window, cx| {
            this.release_canvas_focus(window, cx);
        }));
        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.finish_inline_text(true, false, Some(window), cx);
                this.release_canvas_focus(window, cx);
            }
        }));
        let mut editor = Self {
            board_store,
            last_persisted,
            wide: false,
            tokens: Tokens::light(),
            dark: false,
            drawer: None,
            menu: None,
            tool_menu_exit: None,
            tool_menu_gen: 0,
            tool_menu_keyboard: false,
            reduced_motion: false,
            tool_menu_bounds: Rc::default(),
            tool: CanvasTool::default(),
            space_pan: false,
            focused_frame: None,
            document,
            history: History::default(),
            camera: Rc::new(Cell::new(Camera::default())),
            canvas_bounds: Rc::new(Cell::new(None)),
            canvas_hitbox: Rc::new(Cell::new(None)),
            fit_next: Rc::new(Cell::new(Some(Fit::Auto))),
            selected: None,
            selected_extra: BTreeSet::new(),
            chat_highlight: None,
            context_menu: None,
            context_menu_gen: 0,
            inline_text: None,
            layers_search,
            layers_scroll: gpui::UniformListScrollHandle::default(),
            collapsed_layers: BTreeSet::new(),
            drag: None,
            before_drag: None,
            snap_board: None,
            snap_guides: [None; 2],
            images: HashMap::new(),
            images_loading: BTreeSet::new(),
            scene: None,
            inputs,
            inspector_baseline: RefCell::default(),
            show_size_limits: false,
            export_state: export::ExportState::default(),
            export_ui: export_ui::ExportUiState::new(cx),
            _input_subs: subs,
            focus,
            saved,
            unreadable,
            error,
        };
        editor.load_images(cx);
        editor
    }

    pub(crate) fn set_chat_highlight(&mut self, id: Option<Id>, cx: &mut Context<Self>) {
        if self.chat_highlight != id {
            self.chat_highlight = id;
            cx.notify();
        }
    }

    pub(crate) fn reference_selection(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self
            .board_store
            .as_ref()
            .map(|store| store.chat_id.clone())
        else {
            return;
        };
        let nodes = self.selected_composer_nodes(&owner);
        if !nodes.is_empty() {
            cx.emit(DesignEditorEvent::ReferenceNodes {
                nodes,
                focus_composer: true,
            });
        }
    }

    pub(super) fn reference_single_node(&mut self, id: Id, cx: &mut Context<Self>) {
        let Some(owner) = self
            .board_store
            .as_ref()
            .map(|store| store.chat_id.clone())
        else {
            return;
        };
        if let Some(node) = self.composer_node(&owner, id) {
            cx.emit(DesignEditorEvent::ReferenceNodes {
                nodes: vec![node],
                focus_composer: true,
            });
        }
    }

    pub(super) fn open_context_menu(
        &mut self,
        position: gpui::Point<Pixels>,
        node_id: Id,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.export_ui.close();
        self.context_menu_gen = self.context_menu_gen.wrapping_add(1);
        self.context_menu = Some((position, node_id));
        cx.notify();
    }

    fn open_canvas_context_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.screen_at(event.position) else {
            return;
        };
        let camera = self.camera.get();
        // Allow right-clicking locked visible layers so users can reference them read-only.
        let resolved: Vec<_> = self
            .document
            .resolve()
            .into_iter()
            .filter(|n| !n.hidden)
            .collect();
        let hit = viewport::hit_test(
            &self.render_nodes(&resolved, &self.node_index()),
            camera,
            at,
        );
        if let Some(id) = hit {
            if !self.selection_ids().contains(&id) {
                self.select(Some(id), window, cx);
            }
            self.open_context_menu(event.position, id, cx);
            self.focus(window, cx);
            cx.stop_propagation();
        } else if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn render_context_menu(&self, t: Tokens, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (position, node_id) = self.context_menu?;
        let node = self.document.node(node_id)?;
        let inherited_lock = node.parent.is_some_and(|p| self.document.layer_locked(p));
        let multi = self.selected_extra.len() > 0 && self.selection_ids().contains(&node_id);
        let ref_label = if multi {
            format!("Reference {} layers in chat", self.selected_extra.len() + 1)
        } else {
            "Reference in chat".into()
        };
        let ref_shortcut = if cfg!(target_os = "macos") {
            "⌘L"
        } else {
            "Ctrl+L"
        };
        let hidden = node.hidden;
        let locked = node.locked;
        let sheet = div()
            .id("design-context-menu")
            .w(zpx(228.))
            .occlude()
            .p_1()
            .floating_surface(t)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.context_menu.take().is_some() {
                    cx.notify();
                }
            }))
            .child(
                menu_option(
                    "ctx-reference-in-chat",
                    ref_label,
                    ref_shortcut,
                    Icon::ArrowUpRight,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.context_menu = None;
                    if multi {
                        this.reference_selection(cx);
                    } else {
                        this.reference_single_node(node_id, cx);
                    }
                    cx.notify();
                })),
            )
            .child(div().my_1().h(px(1.)).bg(c(t.border)))
            .child(
                menu_option("ctx-fit-in-view", "Fit in view", "⇧2", Icon::Expand, t)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        this.fit(Fit::Layer(node_id), cx);
                    })),
            )
            .when(!locked && !inherited_lock, |d| {
                d.child(
                    menu_option("ctx-duplicate", "Duplicate", "⌘D", Icon::Copy, t).on_click(
                        cx.listener(move |this, _, w, cx| {
                            this.context_menu = None;
                            this.duplicate(w, cx);
                        }),
                    ),
                )
            })
            .when(!inherited_lock, |d| {
                d.child(
                    menu_option(
                        "ctx-toggle-lock",
                        if locked { "Unlock layer" } else { "Lock layer" },
                        "",
                        if locked {
                            Icon::LayerUnlock
                        } else {
                            Icon::LayerLock
                        },
                        t,
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.context_menu = None;
                        this.toggle_layer_flag(node_id, true, w, cx);
                    })),
                )
            })
            .child(
                menu_option(
                    "ctx-toggle-visibility",
                    if hidden { "Show layer" } else { "Hide layer" },
                    "",
                    if hidden { Icon::Eye } else { Icon::EyeOff },
                    t,
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.context_menu = None;
                    this.toggle_layer_flag(node_id, false, w, cx);
                })),
            );
        let sheet = crate::motion::popover(
            sheet,
            &format!("design-context-menu-{}", self.context_menu_gen),
            false,
            None,
            self.reduced_motion,
        );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(position)
                    .snap_to_window_with_margin(zpx(8.))
                    .child(sheet),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub(crate) fn matches_panel(&self, width: f32, tokens: Tokens, dark: bool) -> bool {
        self.wide == (width >= WIDE_PANEL) && self.tokens == tokens && self.dark == dark
    }

    // Shared live measurement: this is the drawing area only, excluding
    // the toolbar, footer, layers, properties, and any compact drawer.
    pub(crate) fn canvas_anchor(&self) -> Rc<Cell<Option<Bounds<Pixels>>>> {
        self.canvas_bounds.clone()
    }

    pub(crate) fn configure_panel(
        &mut self,
        width: f32,
        tokens: Tokens,
        dark: bool,
        cx: &mut Context<Self>,
    ) {
        let wide = width >= WIDE_PANEL;
        if wide != self.wide {
            self.export_ui.close();
            if self.drag.is_none() && !matches!(self.fit_next.get(), Some(Fit::Layer(_))) {
                self.fit_next.set(Some(Fit::Auto));
            }
        }
        self.wide = wide;
        self.tokens = tokens;
        self.dark = dark;
        cx.notify();
    }

    pub(crate) fn end_interaction(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.finish_inline_text(true, false, window.as_deref_mut(), cx);
        let closed_menu = self.menu.take().is_some() | self.export_ui.close();
        let released_space = std::mem::take(&mut self.space_pan);
        self.snap_board = None;
        self.snap_guides = [None; 2];
        if self.drag.take().is_none() {
            if closed_menu || released_space {
                cx.notify();
            }
            return;
        }
        if let Some(before) = self.before_drag.take() {
            self.document = before;
            self.scene = None;
        }
        if let Some(window) = window {
            window.release_pointer();
        }
        cx.notify();
    }

    fn release_canvas_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.space_pan || self.drag.is_some() {
            self.end_interaction(Some(window), cx);
        }
    }

    fn activate_canvas_tool(
        &mut self,
        tool: CanvasTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tool = tool;
        self.menu = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn toggle_drawer(&mut self, drawer: Drawer, cx: &mut Context<Self>) {
        self.export_ui.close();
        self.menu = None;
        self.drawer = (self.drawer != Some(drawer)).then_some(drawer);
        cx.notify();
    }

    pub(crate) fn reduced_motion(&self) -> bool {
        self.reduced_motion
    }

    pub(crate) fn set_reduced_motion(&mut self, reduced: bool, cx: &mut Context<Self>) {
        if self.reduced_motion != reduced {
            self.reduced_motion = reduced;
            if reduced {
                self.tool_menu_exit = None;
                self.tool_menu_keyboard = true;
                self.export_ui.cut_motion();
            }
            cx.notify();
        }
    }

    fn dismiss_tool_menu(&mut self, pointer: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return; };
        if pointer && !self.reduced_motion {
            self.tool_menu_gen = self.tool_menu_gen.wrapping_add(1);
            let generation = self.tool_menu_gen;
            self.tool_menu_exit = Some((menu, generation));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(crate::motion::POPOVER_OUT).await;
                let _ = this.update(cx, |this, cx| {
                    if this.tool_menu_exit == Some((menu, generation)) {
                        this.tool_menu_exit = None;
                        cx.notify();
                    }
                });
            }).detach();
        } else {
            self.tool_menu_exit = None;
        }
        cx.notify();
    }

    fn toggle_menu(
        &mut self,
        menu: ToolMenu,
        keyboard: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.export_ui.close();
        if self.menu == Some(menu) {
            self.dismiss_tool_menu(!keyboard, cx);
        } else {
            self.tool_menu_gen = self.tool_menu_gen.wrapping_add(1);
            self.tool_menu_keyboard = keyboard;
            self.tool_menu_exit = None;
            self.menu = Some(menu);
        }
        self.focus(w, cx);
        cx.notify();
    }

    fn top_frame_for(&self, id: Id) -> Option<Id> {
        let mut node = self.document.node(id)?;
        while let Some(parent) = node.parent {
            node = self.document.node(parent)?;
        }
        (node.kind == Kind::Frame).then_some(node.id)
    }

    fn board_frame(&self) -> Option<Id> {
        self.focused_frame
            .filter(|&id| self.top_frame_for(id) == Some(id))
            .or_else(|| {
                self.document
                    .nodes
                    .iter()
                    .find(|n| n.kind == Kind::Frame && n.parent.is_none())
                    .map(|n| n.id)
            })
    }

    fn fit(&mut self, fit: Fit, cx: &mut Context<Self>) {
        self.menu = None;
        self.fit_next.set(Some(fit));
        cx.notify();
    }

    fn zoom_center(&mut self, factor: f32, cx: &mut Context<Self>) {
        let Some(b) = self.canvas_bounds.get() else {
            return;
        };
        let mut camera = self.camera.get();
        camera.zoom_at(factor, vp_point(b.size.width / 2., b.size.height / 2.));
        self.camera.set(camera);
        self.menu = None;
        cx.notify();
    }

    fn load_images(&mut self, cx: &mut Context<Self>) {
        let Ok(folder) = self.preview_image_folder() else {
            return;
        };
        let keys: std::collections::BTreeSet<_> = self
            .document
            .nodes
            .iter()
            .filter(|node| {
                node.kind == Kind::Image
                    && (node.image == SAMPLE_IMAGE || valid_image_key(&node.image))
                    && !self.images.contains_key(&node.image)
                    && !self.images_loading.contains(&node.image)
            })
            .map(|node| node.image.clone())
            .collect();
        if keys.is_empty() {
            return;
        }
        self.images_loading.extend(keys.iter().cloned());
        let request = keys.clone();
        let work = cx.background_executor().spawn(async move {
            keys.into_iter()
                .filter_map(|key| {
                    let decoded = if key == SAMPLE_IMAGE {
                        image::load_from_memory(crate::icons::HERO_BYTES)
                            .ok()
                            .map(|img| img.thumbnail(900, 500).into_rgba8())
                    } else {
                        decode_board_image(&folder, &key).ok()
                    };
                    decoded.map(|rgba| (key, render_image(rgba)))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let decoded = work.await;
            let _ = this.update(cx, |this, cx| {
                for key in request {
                    this.images_loading.remove(&key);
                }
                if !decoded.is_empty() {
                    this.images.extend(decoded);
                    this.scene = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A missing images directory is normal for a blank board.
    fn preview_image_folder(&self) -> Result<PathBuf, String> {
        self.board_store
            .as_ref()
            .ok_or("This chat's Design Frames storage is unavailable.")?
            .image_folder(false)
    }

    /// After settling a gesture, keep genuinely unsaved work in memory if
    /// storage failed. An empty new board or a failed load is not an edit.
    pub(crate) fn has_unsaved_changes(&self) -> bool {
        !self.saved
            && !self.unreadable
            && self.last_persisted.as_ref().map_or_else(
                || self.document != Document::default(),
                |saved| saved != &self.document,
            )
    }

    fn persist(&mut self) {
        if self.unreadable {
            return;
        }
        let result = self
            .board_store
            .as_ref()
            .ok_or_else(|| "This chat's Design Frames storage is unavailable.".to_string())
            .and_then(|store| store.save(&self.document, self.last_persisted.as_ref()));
        match result {
            Ok(()) => {
                self.last_persisted = Some(self.document.clone());
                self.saved = true;
                self.error = None;
            }
            Err(e) => {
                self.saved = false;
                self.error = Some(format!("Board not saved: {e}"));
            }
        }
    }

    fn finish_edit(&mut self, before: Document, window: &mut Window, cx: &mut Context<Self>) {
        if before != self.document {
            self.scene = None;
            self.history.record(before);
            self.persist();
            cx.emit(DesignEditorEvent::SelectionChanged);
        }
        self.refresh_inspector(window, cx);
        cx.notify();
    }

    fn select(&mut self, id: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        self.export_ui.close();
        self.context_menu = None;
        self.selected = id;
        self.selected_extra.clear();
        if let Some(frame) = id.and_then(|id| self.top_frame_for(id)) {
            self.focused_frame = Some(frame);
        }
        self.refresh_inspector(window, cx);
        cx.emit(DesignEditorEvent::SelectionChanged);
        cx.notify();
    }

    fn refresh_inspector(&self, window: &mut Window, cx: &mut Context<Self>) {
        let values = self
            .selected
            .and_then(|id| {
                let node = self.document.node(id)?;
                let rect = self.document.world_rect(id).unwrap_or(node.rect);
                Some([
                    node.name.clone(),
                    format!("{:.0}", rect.w),
                    format!("{:.0}", rect.h),
                    node.text.clone(),
                    format!("#{:06X}", node.fill & 0xffffff),
                    node.padding.to_string(),
                    node.gap.to_string(),
                    node.effective_padding().top.to_string(),
                    node.effective_padding().right.to_string(),
                    node.effective_padding().bottom.to_string(),
                    node.effective_padding().left.to_string(),
                    node.min_width.map(|v| v.to_string()).unwrap_or_default(),
                    node.max_width.map(|v| v.to_string()).unwrap_or_default(),
                    node.min_height.map(|v| v.to_string()).unwrap_or_default(),
                    node.max_height.map(|v| v.to_string()).unwrap_or_default(),
                    node.font_size.to_string(),
                    (node.appearance.opacity * 100.).to_string(),
                    node.appearance.radius.to_string(),
                    node.appearance
                        .stroke
                        .map_or(0., |stroke| stroke.width)
                        .to_string(),
                    format!(
                        "#{:06X}",
                        node.appearance
                            .stroke
                            .map_or(0x1e1d1b, |stroke| stroke.color)
                    ),
                    (node.appearance.focal_x * 100.).to_string(),
                    (node.appearance.focal_y * 100.).to_string(),
                ])
            })
            .unwrap_or_default();
        for (input, value) in self.inputs.iter().zip(&values) {
            input.update(cx, |input, cx| {
                if input.value().as_ref() != value {
                    input.set_value(value.clone(), window, cx);
                }
            });
        }
        *self.inspector_baseline.borrow_mut() = values;
    }

    fn inspector_has_pending_edits(&self, cx: &Context<Self>) -> bool {
        let baseline = self.inspector_baseline.borrow();
        self.inputs
            .iter()
            .zip(baseline.iter())
            .any(|(input, original)| input.read(cx).value().as_ref() != original.as_str())
    }

    fn parse_appearance_fields(
        node: &model::Node,
        values: &[String; INSPECTOR_INPUT_COUNT],
    ) -> Result<(Appearance, f32), &'static str> {
        let mut style = node.appearance;
        style.opacity = appearance::parse_percent(&values[OPACITY_INPUT], style.opacity)
            .ok_or("Opacity must be between 0 and 100%.")?;
        let mut size = node.font_size;
        if node.kind == Kind::Text {
            size = values[FONT_SIZE_INPUT]
                .trim()
                .parse()
                .ok()
                .filter(|size: &f32| (1. ..=1_000_000.).contains(size))
                .ok_or("Font size must be a positive number of at least 1.")?;
        } else {
            let read_number = |index: usize, label| {
                values[index]
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|value| (0. ..=appearance::MAX_DECORATION).contains(value))
                    .ok_or(label)
            };
            style.radius =
                read_number(RADIUS_INPUT, "Corner radius must be a nonnegative number.")?;
            let width = read_number(
                STROKE_WIDTH_INPUT,
                "Stroke width must be a nonnegative number.",
            )?;
            style.stroke = if width == 0. {
                None
            } else {
                let hex = values[STROKE_COLOR_INPUT].trim().trim_start_matches('#');
                let color = u32::from_str_radix(hex, 16)
                    .ok()
                    .filter(|_| hex.len() == 6)
                    .ok_or("Enter a six-digit stroke color or set stroke width to 0.")?;
                Some(Stroke { width, color })
            };
            if node.kind == Kind::Image && style.image_fit == ImageFit::Cover {
                style.focal_x = appearance::parse_percent(&values[FOCAL_X_INPUT], style.focal_x)
                    .ok_or("Horizontal crop position must be between 0 and 100%.")?;
                style.focal_y = appearance::parse_percent(&values[FOCAL_Y_INPUT], style.focal_y)
                    .ok_or("Vertical crop position must be between 0 and 100%.")?;
            }
        }
        Ok((style, size))
    }

    fn apply_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        if self.document.layer_locked(id) {
            return;
        }
        let Some(mut rect) = self.document.world_rect(id) else {
            return;
        };
        let values = self
            .inputs
            .each_ref()
            .map(|input| input.read(cx).value().to_string());
        let Some(node) = self.document.node(id) else {
            return;
        };
        let (appearance, font_size) = match Self::parse_appearance_fields(node, &values) {
            Ok(values) => values,
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
                return;
            }
        };
        let [name, width, height, text, fill, padding, gap, ..] = &values;
        let limits = SIZE_LIMIT_INPUTS.map(|index| parse_size_limit(&values[index]));
        let [Ok(min_width), Ok(max_width), Ok(min_height), Ok(max_height)] = limits else {
            self.error = Some(
                "Size limits must be positive numbers. Leave a field blank for no limit.".into(),
            );
            cx.notify();
            return;
        };
        if min_width.zip(max_width).is_some_and(|(min, max)| min > max)
            || min_height
                .zip(max_height)
                .is_some_and(|(min, max)| min > max)
        {
            self.error = Some("A minimum size cannot exceed its maximum.".into());
            cx.notify();
            return;
        }
        let (Ok(w), Ok(h), Ok(color)) = (
            width.trim().parse::<f32>(),
            height.trim().parse::<f32>(),
            u32::from_str_radix(fill.trim().trim_start_matches('#'), 16),
        ) else {
            self.error = Some("Enter a width, height, and a six-digit hex color.".into());
            cx.notify();
            return;
        };
        // A resolved Hug size can exceed the editable size limit. Don't
        // require changing it to correct the spacing that produced it.
        let edited_w = width.trim() != format!("{:.0}", rect.w);
        let edited_h = height.trim() != format!("{:.0}", rect.h);
        if !w.is_finite()
            || !h.is_finite()
            || (edited_w && !(1. ..=16384.).contains(&w))
            || (edited_h && !(1. ..=16384.).contains(&h))
            || fill.trim().trim_start_matches('#').len() != 6
            || name.trim().is_empty()
            || name.len() > 160
            || text.len() > 4096
        {
            self.error =
                Some("Use a name, a size from 1 to 16,384, and a six-digit hex color.".into());
            cx.notify();
            return;
        }
        let spacing = if let Some(node) = self.document.node(id)
            && node.kind == Kind::Frame
            && node.layout != Layout::Free
        {
            let Some(gap) = parse_spacing(gap) else {
                self.error = Some("Gap must be a number from 0 to 1,000,000.".into());
                cx.notify();
                return;
            };
            if node.padding_sides.is_some() {
                let [Some(top), Some(right), Some(bottom), Some(left)] =
                    SIDE_INPUTS.map(|index| parse_spacing(&values[index]))
                else {
                    self.error =
                        Some("Padding must be a number from 0 to 1,000,000 on each side.".into());
                    cx.notify();
                    return;
                };
                Some((
                    node.padding,
                    Some(model::Insets {
                        top,
                        right,
                        bottom,
                        left,
                    }),
                    gap,
                ))
            } else {
                let Some(padding) = parse_spacing(padding) else {
                    self.error = Some("Padding must be a number from 0 to 1,000,000.".into());
                    cx.notify();
                    return;
                };
                Some((padding, None, gap))
            }
        } else {
            None
        };
        let before = self.document.clone();
        let change_w = edited_w && (rect.w - w).abs() >= 0.5;
        let change_h = edited_h && (rect.h - h).abs() >= 0.5;
        // Apply explicitly changed dimensions before reflowing a Hug axis.
        if change_w || change_h {
            if change_w {
                rect.w = w;
            }
            if change_h {
                rect.h = h;
            }
            self.document.set_world_rect(id, rect);
        }
        if let Some(node) = self.document.node_mut(id) {
            node.name = name.trim().into();
            node.fill = color;
            node.appearance = appearance;
            node.font_size = font_size;
            if node.kind == Kind::Text {
                node.text.clone_from(text);
            }
            node.min_width = min_width;
            node.max_width = max_width;
            node.min_height = min_height;
            node.max_height = max_height;
            if let Some((padding, sides, gap)) = spacing {
                node.padding = padding;
                node.padding_sides = sides;
                node.gap = gap;
            }
        }
        if !self.unreadable {
            self.error = None;
        }
        self.finish_edit(before, window, cx);
    }

    fn patch_node(
        &mut self,
        edit: impl FnOnce(&mut model::Node),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.document.clone();
        let Some(id) = self.selected.filter(|&id| !self.document.layer_locked(id)) else {
            return;
        };
        let Some(node) = self.document.node_mut(id) else {
            return;
        };
        edit(node);
        self.finish_edit(before, window, cx);
    }

    fn insertion_rect(&self, parent: Option<Id>, w: f32, h: f32) -> DocRect {
        if parent.is_some() {
            return DocRect::new(28., 28., w, h);
        }
        let camera = self.camera.get();
        let dims = self
            .canvas_bounds
            .get()
            .map(|b| vp_point(b.size.width, b.size.height))
            .unwrap_or(Point { x: 400., y: 300. });
        let center = camera.screen_to_world(Point {
            x: dims.x * 0.5,
            y: dims.y * 0.5,
        });
        DocRect::new(center.x - w * 0.5, center.y - h * 0.5, w, h)
    }

    fn insert(
        &mut self,
        kind: Kind,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Id> {
        let before = self.document.clone();
        let parent = if kind == Kind::Frame {
            None
        } else {
            self.selected
                .and_then(|id| self.document.node(id))
                .and_then(|n| {
                    if n.kind == Kind::Frame {
                        Some(n.id)
                    } else {
                        n.parent
                    }
                })
        };
        if parent.is_some_and(|p| self.document.layer_locked(p)) {
            self.error = Some("Unlock the destination frame before inserting a layer.".into());
            cx.notify();
            return None;
        }
        let rect = if kind == Kind::Frame {
            self.document
                .nodes
                .iter()
                .filter(|n| n.kind == Kind::Frame && n.parent.is_none())
                .max_by(|a, b| (a.rect.x + a.rect.w).total_cmp(&(b.rect.x + b.rect.w)))
                .map_or_else(
                    || self.insertion_rect(None, w, h),
                    |n| DocRect::new(n.rect.x + n.rect.w + 96., n.rect.y, w, h),
                )
        } else {
            self.insertion_rect(parent, w, h)
        };
        self.menu = None;
        let id = self.document.add(kind, parent, rect);
        if self.document.node(id).is_none() {
            self.error = Some("This board cannot accept another layer.".into());
            cx.notify();
            return None;
        }
        self.select(Some(id), window, cx);
        if kind == Kind::Frame {
            self.focused_frame = Some(id);
            self.fit_next.set(Some(Fit::Layer(id)));
        }
        self.focus(window, cx);
        self.finish_edit(before, window, cx);
        Some(id)
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The focused textarea owns normal keys, native editing actions and IME.
        if self.inline_text.is_some() {
            return;
        }
        let key = &event.keystroke;
        // A drag preview is not a durable edit; don't interleave shortcuts.
        if self.drag.is_some() && key.key != "escape" {
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        if self.handle_layer_key(event, window, cx) {
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        let command = key.modifiers.platform || key.modifiers.control;
        let plain = !command && !key.modifiers.alt && !key.modifiers.function;
        let handled = match key.key.as_str() {
            "space" if plain => {
                if !self.space_pan {
                    self.space_pan = true;
                    cx.notify();
                }
                true
            }
            "!" | "1" if plain && (key.modifiers.shift || key.key == "!") => {
                self.fit(Fit::Board, cx);
                true
            }
            "@" | "2" if plain && (key.modifiers.shift || key.key == "@") => {
                if self.selected.is_some() {
                    self.fit(Fit::Selection, cx);
                }
                true
            }
            ")" | "0" if plain && (key.modifiers.shift || key.key == ")") => {
                self.zoom_center(1. / self.camera.get().zoom, cx);
                true
            }
            key_name
                if plain && !key.modifiers.shift && CanvasTool::for_key(key_name).is_some() =>
            {
                self.activate_canvas_tool(CanvasTool::for_key(key_name).unwrap(), window, cx);
                true
            }
            "z" if command => {
                self.change_history(key.modifiers.shift, window, cx);
                true
            }
            "s" if command => {
                self.persist();
                cx.notify();
                true
            }
            "d" if command => {
                self.duplicate(window, cx);
                true
            }
            "backspace" | "delete" if !command => {
                self.delete(window, cx);
                true
            }
            "escape" if self.drag.is_some() => {
                if matches!(self.drag, Some(Drag::Draw { .. })) {
                    self.tool = CanvasTool::Move;
                }
                self.end_interaction(Some(window), cx);
                true
            }
            "escape"
                if self.context_menu.take().is_some()
                    || self.menu.take().is_some()
                    || self.drawer.take().is_some() =>
            {
                cx.notify();
                true
            }
            "escape" if self.tool != CanvasTool::Move => {
                self.activate_canvas_tool(CanvasTool::Move, window, cx);
                true
            }
            "escape" => {
                self.select(None, window, cx);
                true
            }
            "0" if !command => {
                self.fit(Fit::Board, cx);
                true
            }
            "plus" | "+" | "=" if !command => {
                self.zoom_center(1.2, cx);
                true
            }
            "minus" | "-" if !command => {
                self.zoom_center(1. / 1.2, cx);
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
            window.prevent_default();
        }
    }

    fn handle_canvas_key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "space" && std::mem::take(&mut self.space_pan) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn change_history(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            return;
        }
        if if redo {
            self.history.redo(&mut self.document)
        } else {
            self.history.undo(&mut self.document)
        } {
            self.scene = None;
            self.selected = self.selected.filter(|&id| self.document.node(id).is_some());
            self.selected_extra
                .retain(|&id| self.document.node(id).is_some());
            if self.selected.is_none() {
                self.selected = self.selected_extra.pop_first();
            }
            self.persist();
            self.refresh_inspector(window, cx);
            cx.notify();
        }
    }

    fn duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selection_ids();
        if ids.is_empty() {
            return;
        }
        let before = self.document.clone();
        let copies: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| {
                let mut parent = before.node(*id).and_then(|node| node.parent);
                while let Some(ancestor) = parent {
                    if ids.contains(&ancestor) {
                        return false;
                    }
                    parent = before.node(ancestor).and_then(|node| node.parent);
                }
                true
            })
            .filter_map(|id| self.document.duplicate(id))
            .collect();
        if !copies.is_empty() {
            self.set_selection(copies, window, cx);
            self.finish_edit(before, window, cx);
        }
    }

    fn reorder(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.filter(|&id| !self.document.layer_locked(id)) else {
            return;
        };
        let before = self.document.clone();
        if self.document.move_layer(id, forward) {
            self.finish_edit(before, window, cx);
        }
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<_> = self
            .selection_ids()
            .into_iter()
            .filter(|&id| !self.document.layer_locked(id))
            .collect();
        if ids.is_empty() {
            return;
        }
        let before = self.document.clone();
        for id in ids {
            self.document.remove(id);
        }
        self.select(None, window, cx);
        self.finish_edit(before, window, cx);
    }

    fn screen_at(&self, p: gpui::Point<Pixels>) -> Option<Point> {
        let b = self.canvas_bounds.get()?;
        Some(vp_point(p.x - b.origin.x, p.y - b.origin.y))
    }

    fn canvas_leaf_at(&self, camera: Camera, at: Point) -> Option<Id> {
        let resolved: Vec<_> = self
            .document
            .resolve()
            .into_iter()
            .filter(|n| !n.locked && !n.hidden)
            .collect();
        viewport::hit_test(
            &self.render_nodes(&resolved, &self.node_index()),
            camera,
            at,
        )
    }

    fn start_drag(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .inline_text
            .as_ref()
            .is_some_and(|edit| edit.contains(event.position))
        {
            return;
        }
        self.finish_inline_text(true, false, Some(window), cx);
        if self.drag.is_some() {
            return;
        }
        if self.menu.take().is_some() || self.context_menu.take().is_some() {
            self.focus(window, cx);
            cx.notify();
            return;
        }
        let Some(at) = self.screen_at(event.position) else {
            return;
        };
        window.focus(&self.focus, cx);
        self.snap_board = None;
        self.snap_guides = [None; 2];
        if event.button == MouseButton::Middle || self.space_pan || self.tool == CanvasTool::Hand {
            self.drag = Some(Drag::Pan {
                last: at,
                button: event.button,
            });
        } else if self.tool.drawing().is_some() {
            self.drag = Some(Drag::Draw {
                tool: self.tool,
                start: at,
                current: at,
                square: event.modifiers.shift,
                centered: event.modifiers.alt,
            });
        } else {
            let camera = self.camera.get();
            let double_hit = (event.click_count >= 2 && !event.modifiers.shift)
                .then(|| self.canvas_leaf_at(camera, at));
            if let Some(Some(id)) = double_hit
                && self.start_inline_text(id, window, cx)
            {
                return;
            }
            let group = self.group_selection_bounds().and_then(|original| {
                viewport::hit_handle(original, camera, at).map(|handle| (original, handle))
            });
            let resize = self
                .selected
                .filter(|&id| {
                    self.selected_extra.is_empty()
                        && !self.document.layer_locked(id)
                        && !self.document.layer_hidden(id)
                })
                .and_then(|id| self.document.world_rect(id).map(|rect| (id, vp_rect(rect))))
                .and_then(|(id, rect)| {
                    viewport::hit_handle(rect, camera, at).map(|handle| (id, rect, handle))
                });
            if let Some((original, handle)) = group {
                self.before_drag = Some(self.document.clone());
                self.drag = Some(Drag::GroupResize {
                    at,
                    original,
                    handle,
                    changed: false,
                });
            } else if let Some((id, original, handle)) = resize {
                self.before_drag = Some(self.document.clone());
                self.drag = Some(Drag::Node {
                    id,
                    at,
                    original,
                    resize: Some(handle),
                    changed: false,
                    copy: None,
                });
            } else {
                let hit = double_hit.unwrap_or_else(|| self.canvas_leaf_at(camera, at));
                if hit.is_none() {
                    self.drag = Some(Drag::Marquee {
                        start: at,
                        current: at,
                        additive: event.modifiers.shift,
                    });
                } else if let Some(id) = self.select_canvas_hit(
                    hit,
                    event.modifiers.platform,
                    event.modifiers.shift,
                    event.click_count,
                    window,
                    cx,
                ) && let Some(rect) = self.document.world_rect(id)
                {
                    self.snap_board = Some(SnapBoard::new(&self.document, id));
                    self.before_drag = Some(self.document.clone());
                    self.drag = Some(Drag::Node {
                        id,
                        at,
                        original: vp_rect(rect),
                        resize: None,
                        changed: false,
                        copy: None,
                    });
                }
            }
        }
        if self.drag.is_some()
            && let Some(hitbox) = self.canvas_hitbox.get()
        {
            window.capture_pointer(hitbox);
        }
        cx.notify();
    }

    fn move_snap(
        &self,
        moving: Id,
        original: Rect,
        start: Point,
        now: Point,
        bypass: bool,
    ) -> MoveSnap {
        let camera = self.camera.get();
        let proposed = Rect {
            x: original.x + (now.x - start.x) / camera.zoom,
            y: original.y + (now.y - start.y) / camera.zoom,
            ..original
        };
        let world = camera.screen_to_world(now);
        if let Some((parent, false)) = self
            .snap_board
            .as_ref()
            .and_then(|board| board.destination(world))
            && let Some((_, guide)) = layer_edit::stack_drop(&self.document, parent, moving, world)
        {
            let guides = if guide.axis == viewport::GuideAxis::X {
                [Some(guide), None]
            } else {
                [None, Some(guide)]
            };
            return MoveSnap {
                rect: proposed,
                guides,
            };
        }
        if !bypass && let (Some(board), Some(bounds)) = (&self.snap_board, self.canvas_bounds.get())
        {
            let canvas = Rect::new(0., 0., bounds.size.width.into(), bounds.size.height.into());
            return board.snap(proposed, now, camera, canvas);
        }
        MoveSnap {
            rect: proposed,
            guides: [None; 2],
        }
    }

    fn move_drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(now) = self.screen_at(event.position) else {
            return;
        };
        let mut camera = self.camera.get();
        if matches!(
            self.drag,
            Some(Drag::GroupResize { .. } | Drag::Node { .. })
        ) {
            self.scene = None;
        }
        match self.drag {
            Some(Drag::Pan { last, button }) => {
                camera.pan_by(Point {
                    x: now.x - last.x,
                    y: now.y - last.y,
                });
                self.camera.set(camera);
                self.drag = Some(Drag::Pan { last: now, button });
            }
            Some(Drag::Draw { tool, start, .. }) => {
                self.drag = Some(Drag::Draw {
                    tool,
                    start,
                    current: now,
                    square: event.modifiers.shift,
                    centered: event.modifiers.alt,
                });
            }
            Some(Drag::Marquee {
                start, additive, ..
            }) => {
                self.drag = Some(Drag::Marquee {
                    start,
                    current: now,
                    additive,
                });
            }
            Some(Drag::GroupResize {
                at,
                original,
                handle,
                changed,
            }) => {
                if !changed && !past_drag_threshold(at, now) {
                    return;
                }
                let delta = Point::new((now.x - at.x) / camera.zoom, (now.y - at.y) / camera.zoom);
                self.resize_group_from_baseline(
                    original,
                    handle,
                    delta,
                    event.modifiers.shift,
                    event.modifiers.alt,
                );
                self.drag = Some(Drag::GroupResize {
                    at,
                    original,
                    handle,
                    changed: true,
                });
            }
            Some(Drag::Node {
                id,
                at,
                original,
                resize,
                changed,
                mut copy,
            }) => {
                let dx = now.x - at.x;
                let dy = now.y - at.y;
                if !changed && !past_drag_threshold(at, now) {
                    return;
                }
                if !changed && resize.is_none() && event.modifiers.alt {
                    copy = self.document.duplicate(id);
                    if let Some(copy) = copy {
                        let mut board = SnapBoard::new(&self.document, copy);
                        // Preserve the source as a snap target, but never allow
                        // duplicating a frame into its original subtree.
                        board.frames.retain(|(candidate, _, _)| {
                            let mut next = Some(*candidate);
                            while let Some(layer) = next {
                                if layer == id {
                                    return false;
                                }
                                next = self.document.node(layer).and_then(|n| n.parent);
                            }
                            true
                        });
                        self.snap_board = Some(board);
                    }
                }
                let moving = copy.unwrap_or(id);
                let delta = Point {
                    x: dx / camera.zoom,
                    y: dy / camera.zoom,
                };
                if resize.is_none()
                    && copy.is_none()
                    && let Some((before, ids)) = self.before_drag.as_ref().and_then(|before| {
                        self.free_drag_group(before, moving)
                            .map(|ids| (before.clone(), ids))
                    })
                {
                    self.translate_group(&before, &ids, delta);
                    self.snap_guides = [None; 2];
                    self.drag = Some(Drag::Node {
                        id,
                        at,
                        original,
                        resize,
                        changed: true,
                        copy,
                    });
                    window.refresh();
                    cx.notify();
                    return;
                }
                let rect = if let Some(handle) = resize {
                    let ratio = event.modifiers.shift;
                    let center = event.modifiers.alt;
                    let proposed = handle.resize_modified(original, delta, ratio, center);
                    if let Some(n) = self.document.node(moving) {
                        let (w, h) = if ratio {
                            let min = (n.min_width.unwrap_or(1.) / original.w)
                                .max(n.min_height.unwrap_or(1.) / original.h);
                            let max = (n.max_width.unwrap_or(f32::INFINITY) / original.w)
                                .min(n.max_height.unwrap_or(f32::INFINITY) / original.h);
                            if min <= max {
                                let scale = (proposed.w / original.w).clamp(min, max);
                                (original.w * scale, original.h * scale)
                            } else {
                                (
                                    n.width_with_limits(proposed.w),
                                    n.height_with_limits(proposed.h),
                                )
                            }
                        } else {
                            (
                                n.width_with_limits(proposed.w),
                                n.height_with_limits(proposed.h),
                            )
                        };
                        use Handle::*;
                        let dx = proposed.w - w;
                        let dy = proposed.h - h;
                        Rect::new(
                            proposed.x
                                + if center || (ratio && matches!(handle, N | S)) {
                                    dx * 0.5
                                } else if matches!(handle, Nw | W | Sw) {
                                    dx
                                } else {
                                    0.
                                },
                            proposed.y
                                + if center || (ratio && matches!(handle, E | W)) {
                                    dy * 0.5
                                } else if matches!(handle, Nw | N | Ne) {
                                    dy
                                } else {
                                    0.
                                },
                            w,
                            h,
                        )
                    } else {
                        proposed
                    }
                } else {
                    if !changed && self.document.node(moving).and_then(|n| n.parent).is_some() {
                        // The dragged node is temporarily placed above frames so clipping
                        // cannot hide it when crossing between parents.
                        self.document.reparent(moving, None);
                    }
                    let snap = self.move_snap(moving, original, at, now, event.modifiers.control);
                    self.snap_guides = snap.guides;
                    snap.rect
                };
                self.document.set_world_rect(moving, doc_rect(rect));
                self.drag = Some(Drag::Node {
                    id,
                    at,
                    original,
                    resize,
                    changed: true,
                    copy,
                });
            }
            None => return,
        }
        window.refresh();
        cx.notify();
    }

    fn finish_drag(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else {
            return;
        };
        let button = if let Drag::Pan { button, .. } = drag {
            button
        } else {
            MouseButton::Left
        };
        if event.button != button {
            return;
        }
        self.drag = None;
        window.release_pointer();
        self.snap_guides = [None; 2];
        match drag {
            Drag::GroupResize { changed, .. } => {
                if let Some(before) = self.before_drag.take()
                    && changed
                {
                    self.finish_edit(before, window, cx);
                } else {
                    cx.notify();
                }
                return;
            }
            Drag::Draw {
                tool,
                start,
                current,
                ..
            } => {
                let end = self.screen_at(event.position).unwrap_or(current);
                let camera = self.camera.get();
                let rect = tool.draw_rect(
                    camera,
                    start,
                    end,
                    event.modifiers.shift,
                    event.modifiers.alt,
                );
                self.commit_draw(tool, camera.screen_to_world(start), rect, window, cx);
                return;
            }
            Drag::Marquee {
                start,
                current,
                additive,
            } => {
                let end = self.screen_at(event.position).unwrap_or(current);
                if past_drag_threshold(start, end) {
                    self.select_marquee(
                        marquee_rect(self.camera.get(), start, end),
                        additive,
                        window,
                        cx,
                    );
                } else if !additive {
                    self.select(None, window, cx);
                }
                cx.notify();
                return;
            }
            _ => {}
        }
        if let Drag::Node {
            id,
            at: start,
            original,
            resize,
            changed: true,
            copy,
        } = drag
            && let Some(before) = self.before_drag.take()
        {
            if resize.is_none() {
                let stack_index = self.screen_at(event.position).and_then(|at| {
                    let world = self.camera.get().screen_to_world(at);
                    let (parent, free) = self.snap_board.as_ref()?.destination(world)?;
                    if free {
                        return None;
                    }
                    layer_edit::stack_drop(&self.document, parent, copy.unwrap_or(id), world)
                        .map(|(index, _)| index)
                });
                // Rebuild the durable move from the pre-gesture state. The transient
                // root placement must not change sibling order or sizing modes.
                self.document = before.clone();
                self.scene = None;
                let id = if copy.is_some() {
                    let Some(copy) = self.document.duplicate(id) else {
                        self.snap_board = None;
                        cx.notify();
                        return;
                    };
                    self.select(Some(copy), window, cx);
                    copy
                } else {
                    id
                };
                if let Some(at) = self.screen_at(event.position) {
                    let p = self.camera.get().screen_to_world(at);
                    if copy.is_none()
                        && let Some(ids) = self.free_drag_group(&before, id)
                    {
                        let zoom = self.camera.get().zoom;
                        self.translate_group(
                            &before,
                            &ids,
                            Point::new((at.x - start.x) / zoom, (at.y - start.y) / zoom),
                        );
                        self.finish_edit(before, window, cx);
                        self.snap_board = None;
                        return;
                    }
                    let rect = self
                        .move_snap(id, original, start, at, event.modifiers.control)
                        .rect;
                    let old_parent = self.document.node(id).and_then(|n| n.parent);
                    let parent = self
                        .snap_board
                        .as_ref()
                        .and_then(|board| board.destination(p).map(|(id, _)| id));
                    if let Some(index) = stack_index {
                        self.document.place_at(id, parent, index);
                    } else {
                        if parent != old_parent {
                            self.document.reparent(id, parent);
                        }
                        if let Some(resolved) = self.document.world_rect(id) {
                            self.document.set_world_rect(
                                id,
                                DocRect::new(rect.x, rect.y, resolved.w, resolved.h),
                            );
                        }
                    }
                }
            }
            self.finish_edit(before, window, cx);
        } else {
            self.before_drag = None;
            cx.notify();
        }
        self.snap_board = None;
    }

    fn commit_draw(
        &mut self,
        tool: CanvasTool,
        anchor: Point,
        rect: Rect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = tool.drawing() else { return };
        let parent = self.document.resolve().into_iter().rev().find(|resolved| {
            if resolved.locked || resolved.hidden {
                return false;
            }
            if !self
                .document
                .node(resolved.id)
                .is_some_and(|node| node.kind == Kind::Frame)
            {
                return false;
            }
            let visible = resolved
                .clip
                .map_or(Some(resolved.rect), |clip| resolved.rect.intersect(clip));
            visible.is_some_and(|bounds| {
                bounds.contains(anchor.x, anchor.y)
                    && (kind != Kind::Frame
                        || (rect.x >= bounds.x
                            && rect.y >= bounds.y
                            && rect.x + rect.w <= bounds.x + bounds.w
                            && rect.y + rect.h <= bounds.y + bounds.h))
            })
        });
        let (parent_id, x, y) = parent.map_or((None, rect.x, rect.y), |node| {
            (Some(node.id), rect.x - node.rect.x, rect.y - node.rect.y)
        });
        self.tool = CanvasTool::Move;
        let local = DocRect::new(x, y, rect.w, rect.h);
        if kind == Kind::Text {
            self.draw_inline_text(parent_id, local, window, cx);
            return;
        }
        let before = self.document.clone();
        let id = self.document.add(kind, parent_id, local);
        if self.document.node(id).is_none() {
            self.error = Some("This board cannot accept another layer.".into());
            cx.notify();
            return;
        }
        self.select(Some(id), window, cx);
        self.finish_edit(before, window, cx);
    }

    fn choose_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.board_store.clone().filter(|_| !self.unreadable) else {
            self.error = Some("This chat's Design Frames storage is unavailable.".into());
            cx.notify();
            return;
        };
        if self
            .selected
            .is_some_and(|id| self.document.layer_locked(id))
        {
            self.error = Some("Unlock the destination layer before inserting an image.".into());
            cx.notify();
            return;
        }
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a PNG, JPEG, WebP, or ICO image".into()),
        });
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = executor
                .spawn(async move {
                    let folder = store.image_folder(true)?;
                    import_image(&folder, &path)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((key, image, width, height)) => {
                        let before = this.document.clone();
                        let parent = this
                            .selected
                            .and_then(|id| this.document.node(id))
                            .and_then(|n| {
                                if n.kind == Kind::Frame {
                                    Some(n.id)
                                } else {
                                    n.parent
                                }
                            });
                        if parent.is_some_and(|p| this.document.layer_locked(p)) {
                            this.error = Some(
                                "Unlock the destination frame before inserting an image.".into(),
                            );
                            cx.notify();
                            return;
                        }
                        let scale = (320. / width.max(height) as f32).min(1.);
                        let rect = this.insertion_rect(
                            parent,
                            (width as f32 * scale).max(1.),
                            (height as f32 * scale).max(1.),
                        );
                        let id = this.document.add(Kind::Image, parent, rect);
                        if let Some(node) = this.document.node_mut(id) {
                            node.image = key.clone();
                            node.name = "Image".into();
                            this.images.insert(key, image);
                            this.select(Some(id), window, cx);
                            this.finish_edit(before, window, cx);
                        }
                    }
                    Err(e) => this.error = Some(format!("Image not imported: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_nodes(
        &self,
        resolved: &[model::Resolved],
        by_id: &HashMap<Id, &model::Node>,
    ) -> Vec<RenderNode> {
        let editing = self
            .inline_text
            .as_ref()
            .and_then(inline_text::InlineText::existing_id);
        resolved
            .iter()
            .filter_map(|r| {
                if r.hidden {
                    return None;
                }
                let node = by_id.get(&r.id)?;
                let kind = match node.kind {
                    Kind::Frame => RenderKind::Frame {
                        label: if r.depth == 0 {
                            node.name.clone()
                        } else {
                            String::new()
                        },
                    },
                    Kind::Rect => RenderKind::Rect,
                    Kind::Text => RenderKind::Text {
                        text: if editing == Some(r.id) {
                            String::new()
                        } else {
                            node.text.clone()
                        },
                        font_size: node.font_size,
                    },
                    Kind::Image => RenderKind::Image {
                        image: self.images.get(&node.image).cloned(),
                    },
                };
                Some(RenderNode {
                    id: r.id,
                    rect: vp_rect(r.rect),
                    clip: r.clip.map(vp_rect),
                    fill: node.fill,
                    appearance: node.appearance,
                    depth: r.depth,
                    clip_children: node.kind == Kind::Frame && node.clip,
                    kind,
                })
            })
            .collect()
    }

    fn node_index(&self) -> HashMap<Id, &model::Node> {
        self.document
            .nodes
            .iter()
            .map(|node| (node.id, node))
            .collect()
    }

    fn canvas(&self, nodes: Rc<[RenderNode]>, cx: &mut Context<Self>) -> impl IntoElement {
        let camera = self.camera.clone();
        let current_bounds = self.canvas_bounds.clone();
        let hit = self.canvas_hitbox.clone();
        let fit = self.fit_next.clone();
        let drag = self.drag;
        let mut extra_selected = self.selected_extra.clone();
        let selected = match drag {
            Some(Drag::Node {
                copy: Some(copy), ..
            }) => Some(copy),
            _ => self.selected.filter(|&id| {
                if self.document.layer_locked(id) {
                    extra_selected.insert(id);
                    false
                } else {
                    true
                }
            }),
        };
        let group = self.group_selection_bounds_from_scene(&nodes);
        let panning = matches!(drag, Some(Drag::Pan { .. }));
        let hand_cursor = self.space_pan || self.tool == CanvasTool::Hand;
        let drawing = self.tool.drawing();
        let frame = self.board_frame();
        let compact = !self.wide;
        let tokens = self.tokens;
        let highlighted = self.chat_highlight;
        let guides = self.snap_guides;
        let overlay = self.inline_overlay(cx);
        let outside_inline = overlay.as_ref().map(|_| {
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left
                    && this
                        .inline_text
                        .as_ref()
                        .is_some_and(|edit| !edit.contains(event.position))
                {
                    this.finish_inline_text(true, false, Some(window), cx);
                }
            })
        });
        let fit_nodes = nodes.clone();
        let fit_extras = extra_selected.clone();
        let move_callback = cx.listener(|this, event: &MouseMoveEvent, window, cx| {
            if this.drag.is_none() && this.selected.is_some() && event.modifiers.alt {
                window.refresh();
            }
            this.move_drag(event, window, cx);
        });
        let up_callback = cx
            .listener(|this, event: &MouseUpEvent, window, cx| this.finish_drag(event, window, cx));
        let canvas = gpui::canvas(
            move |bounds, window, cx| {
                current_bounds.set(Some(bounds));
                let region = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                hit.set(Some(region.id));
                let mut state = camera.get();
                if let Some(request) = fit.take() {
                    let item = match request {
                        Fit::Auto if compact => frame,
                        Fit::Layer(id) => Some(id),
                        _ => None,
                    };
                    let selection = matches!(request, Fit::Selection)
                        .then(|| {
                            fit_nodes
                                .iter()
                                .filter(|n| selected == Some(n.id) || fit_extras.contains(&n.id))
                                .map(|n| n.rect)
                                .reduce(|a, b| {
                                    let x = a.x.min(b.x);
                                    let y = a.y.min(b.y);
                                    Rect::new(
                                        x,
                                        y,
                                        (a.x + a.w).max(b.x + b.w) - x,
                                        (a.y + a.h).max(b.y + b.h) - y,
                                    )
                                })
                        })
                        .flatten();
                    let region = match request {
                        Fit::Region(rect) => Some(rect),
                        _ => None,
                    };
                    if let Some(world) = region
                        .or(selection)
                        .or_else(|| {
                            item.and_then(|id| {
                                fit_nodes.iter().find(|n| n.id == id).map(|n| n.rect)
                            })
                        })
                        .or_else(|| board_extent(&fit_nodes))
                    {
                        state.fit(world, vp_point(bounds.size.width, bounds.size.height));
                        if compact && (item.is_some() || selection.is_some()) {
                            let top = state.screen_rect(world).y;
                            if top > 54. {
                                state.pan_by(Point {
                                    x: 0.,
                                    y: 54. - top,
                                });
                            }
                        }
                        camera.set(state);
                        window.request_animation_frame();
                    }
                }
                let overlay = overlay.map(|edit| edit.prepaint(bounds, state, window, cx));
                (state, overlay)
            },
            move |bounds, (state, overlay), window, cx| {
                viewport::paint(
                    bounds,
                    state,
                    &nodes,
                    selected,
                    &extra_selected,
                    highlighted,
                    group,
                    tokens,
                    window,
                    cx,
                );
                match drag {
                    Some(Drag::Draw {
                        tool,
                        start,
                        current,
                        square,
                        centered,
                    }) if past_drag_threshold(start, current) => {
                        viewport::paint_gesture_outline(
                            bounds,
                            state,
                            tool.draw_rect(state, start, current, square, centered),
                            false,
                            tokens,
                            window,
                            cx,
                        );
                    }
                    Some(Drag::Marquee { start, current, .. })
                        if past_drag_threshold(start, current) =>
                    {
                        viewport::paint_gesture_outline(
                            bounds,
                            state,
                            marquee_rect(state, start, current),
                            true,
                            tokens,
                            window,
                            cx,
                        );
                    }
                    _ => {}
                }
                viewport::paint_guides(bounds, state, &guides, tokens, window);
                let pointer = window.mouse_position();
                if overlay.is_none()
                    && drag.is_none()
                    && window.modifiers().alt
                    && bounds.contains(&pointer)
                {
                    let pointer =
                        vp_point(pointer.x - bounds.origin.x, pointer.y - bounds.origin.y);
                    viewport::paint_measurement(
                        bounds, state, &nodes, selected, pointer, tokens, window, cx,
                    );
                }
                if let Some(overlay) = overlay {
                    overlay.paint(window, cx);
                }
                if let Some(outside_inline) = outside_inline {
                    window.on_mouse_event(move |event, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            outside_inline(event, window, cx);
                        }
                    });
                }
                window.on_mouse_event(move |event, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        move_callback(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        up_callback(event, window, cx);
                    }
                });
            },
        )
        .size_full();
        div()
            .id("design-canvas")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .when(panning, |d| d.cursor_grabbing())
            .when(hand_cursor && !panning, |d| d.cursor_grab())
            .when(
                !panning && !hand_cursor && drawing.is_some_and(|kind| kind != Kind::Text),
                |d| d.cursor_crosshair(),
            )
            .when(
                !panning && !hand_cursor && drawing == Some(Kind::Text),
                |d| d.cursor_text(),
            )
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::handle_key))
            .on_key_up(cx.listener(Self::handle_canvas_key_up))
            .on_modifiers_changed(cx.listener(
                |this, _: &gpui::ModifiersChangedEvent, window, _| {
                    if this.selected.is_some() {
                        window.refresh();
                    }
                },
            ))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::start_drag))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::start_drag))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_canvas_context_menu))
            .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, _, cx| {
                if this.drag.is_some()
                    || this
                        .inline_text
                        .as_ref()
                        .is_some_and(|edit| edit.contains(event.position))
                {
                    return;
                }
                let Some(at) = this.screen_at(event.position) else {
                    return;
                };
                let delta = match event.delta {
                    ScrollDelta::Pixels(p) => vp_point(p.x, p.y),
                    ScrollDelta::Lines(l) => Point {
                        x: 20. * l.x,
                        y: 20. * l.y,
                    },
                };
                let mut camera = this.camera.get();
                if event.modifiers.platform || event.modifiers.control {
                    camera.zoom_at((-delta.y * 0.01).exp(), at);
                } else {
                    camera.pan_by(delta);
                }
                this.camera.set(camera);
                cx.stop_propagation();
                cx.notify();
            }))
            .on_pinch(cx.listener(|this, event: &gpui::PinchEvent, _, cx| {
                if this.drag.is_some() {
                    return;
                }
                if let Some(at) = this.screen_at(event.position) {
                    let mut camera = this.camera.get();
                    camera.zoom_at(1. + event.delta, at);
                    this.camera.set(camera);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(canvas)
    }

    fn toolbar(&self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self
            .board_frame()
            .and_then(|id| self.document.node(id))
            .map(|node| node.name.clone())
            .unwrap_or_else(|| "Frames".into());
        let status = if self.unreadable {
            "Save unavailable"
        } else if self.saved {
            "Saved locally · Click to save again"
        } else {
            "Save board"
        };
        div()
            .h(zpx(TOOLBAR_H))
            .flex_none()
            .px(crate::style::Space::Md.px())
            .flex()
            .items_center()
            .gap(crate::style::Space::Xs.px())
            .border_b_1()
            .border_color(c(t.border))
            .bg(c(t.sidebar))
            .child(
                button(
                    "insert-tools",
                    if self.tool == CanvasTool::Move {
                        "+ Insert"
                    } else {
                        self.tool.name()
                    },
                    true,
                    t,
                )
                .relative()
                .child(self.measure_menu_bounds(1))
                .aria_label("Select a canvas tool or insert a design layer")
                .when(self.menu == Some(ToolMenu::Insert), |b| b.bg(c(t.selected)))
                .on_click(cx.listener(|this, event: &ClickEvent, w, cx| this.toggle_menu(ToolMenu::Insert, event.is_keyboard(), w, cx))),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(crate::icons::IconSize::Sm.px())
                    .mx(crate::style::Space::Xs.px())
                    .bg(c(t.border)),
            )
            .child(
                div().min_w_0().flex_1().child(
                    div()
                        .id("frame-picker")
                        .flex()
                        .min_w_0()
                        .w_full()
                        .max_w(zpx(FRAME_PICKER_MAX_W))
                        .h(zpx(crate::style::CONTROL_H))
                        .px(crate::style::Space::Md.px())
                        .items_center()
                        .gap(crate::style::Space::Xs.px())
                        .rounded(zpx(COMPACT_CONTROL_RADIUS))
                        .relative()
                        .hover_fade_when(self.menu != Some(ToolMenu::Frames), c(t.hover), None)
                        .child(self.measure_menu_bounds(2))
                        .aria_label("Switch or fit a frame")
                        .role(gpui::Role::Button)
                        .cursor_pointer()
                        .focusable()
                        .when(self.menu == Some(ToolMenu::Frames), |b| b.bg(c(t.selected)))
                        .child(Icon::LayoutTemplate.el(crate::style::zpx(13.)).text_color(c(t.text_muted)))
                        .child(div().min_w_0().flex_1().truncate().child(frame))
                        .child(Icon::ChevronDown.el(crate::style::zpx(11.)).text_color(c(t.text_muted)))
                        .on_click(
                            cx.listener(|this, event: &ClickEvent, w, cx| this.toggle_menu(ToolMenu::Frames, event.is_keyboard(), w, cx)),
                        ),
                ),
            )
            .child(
                tool_icon("undo", Icon::Reset, "Undo", self.history.can_undo(), t)
                    .on_click(cx.listener(|this, _, w, cx| this.change_history(false, w, cx))),
            )
            .child(
                tool_icon("redo", Icon::Reload, "Redo", self.history.can_redo(), t)
                    .on_click(cx.listener(|this, _, w, cx| this.change_history(true, w, cx))),
            )
            .child(
                tool_icon(
                    "save",
                    if self.saved { Icon::Check } else { Icon::File },
                    status,
                    !self.unreadable,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.persist();
                    cx.notify();
                })),
            )
    }

    fn measure_menu_bounds(&self, slot: usize) -> impl IntoElement {
        let measure = self.tool_menu_bounds.clone();
        gpui::canvas(
            move |bounds, window, _| {
                let mut all = measure.get();
                if all[slot] != Some(bounds) {
                    all[slot] = Some(bounds);
                    measure.set(all);
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    fn tool_menu(&self, menu: ToolMenu, t: Tokens, leaving: Option<u64>, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let slot = if menu == ToolMenu::Insert { 1 } else { 2 };
        let bounds = self.tool_menu_bounds.clone();
        let all = bounds.get();
        let panel = all[0]?;
        let trigger = all[slot]?;
        let gutter = zpx(8.);
        let menu_width = zpx(220.).min(panel.size.width - 2. * gutter);
        if menu_width <= gpui::px(0.) {
            return None;
        }
        let min_x = panel.left() + gutter;
        let max_x = (panel.right() - gutter - menu_width).max(min_x);
        let menu_x = trigger.left().clamp(min_x, max_x);
        let menu_y = trigger.bottom() + zpx(4.);
        let menu_height = zpx(285.).min(panel.bottom() - menu_y - gutter);
        if menu_height <= gpui::px(0.) {
            return None;
        }
        let sheet = div()
            .id("design-tool-menu")
            .w(menu_width)
            .max_h(menu_height)
            .overflow_y_scroll()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .when(leaving.is_none(), |menu| menu.occlude())
            .p_1()
            .floating_surface(t)
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if leaving.is_none()
                    && this.menu == Some(menu)
                    && !bounds.get()[slot].is_some_and(|trigger| trigger.contains(&event.position))
                {
                    this.dismiss_tool_menu(true, cx);
                }
            }))
            .when(leaving.is_some(), |el| {
                el.capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
            });
        let sheet = match menu {
            ToolMenu::Insert => {
                sheet
                    .child(menu_heading("Tools", t))
                    .children(CanvasTool::ALL.into_iter().map(|tool| {
                        let icon = match tool {
                            CanvasTool::Move => Icon::PointerClick,
                            CanvasTool::Frame => Icon::LayoutTemplate,
                            CanvasTool::Rectangle => Icon::Rectangle,
                            CanvasTool::Text => Icon::ScanText,
                            CanvasTool::Hand => Icon::Mouse,
                        };
                        menu_option(
                            SharedString::from(format!("canvas-tool-{}", tool.key())),
                            tool.name(),
                            tool.key(),
                            icon,
                            t,
                        )
                        .when(self.tool == tool, |row| row.bg(c(t.selected)))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.activate_canvas_tool(tool, window, cx);
                            },
                        ))
                    }))
                    .child(menu_heading("Frame presets", t))
                    .child(
                        menu_option("desktop-frame", "Desktop", "1440 × 900", Icon::Monitor, t)
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.insert(Kind::Frame, 1440., 900., w, cx);
                            })),
                    )
                    .child(
                        menu_option(
                            "mobile-frame",
                            "Mobile",
                            "390 × 844",
                            Icon::LayoutTemplate,
                            t,
                        )
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.insert(Kind::Frame, 390., 844., w, cx);
                        })),
                    )
                    .child(menu_heading("Quick insert", t))
                    .child(
                        menu_option("rectangle", "Rectangle", "", Icon::Rectangle, t).on_click(
                            cx.listener(|this, _, w, cx| {
                                this.insert(Kind::Rect, 144., 96., w, cx);
                            }),
                        ),
                    )
                    .child(menu_option("text", "Text", "", Icon::ScanText, t).on_click(
                        cx.listener(|this, _, w, cx| {
                            this.insert(Kind::Text, 180., 30., w, cx);
                        }),
                    ))
                    .child(menu_option("image", "Image…", "", Icon::Image, t).on_click(
                        cx.listener(|this, _, w, cx| {
                            this.menu = None;
                            this.choose_image(w, cx);
                            cx.notify();
                        }),
                    ))
            }
            ToolMenu::Frames => sheet
                .child(menu_heading("Go to frame", t))
                .children(
                    self.document
                        .nodes
                        .iter()
                        .filter(|n| n.kind == Kind::Frame && n.parent.is_none())
                        .map(|n| {
                            let id = n.id;
                            menu_option(
                                ("go-to-frame", id as usize),
                                n.name.clone(),
                                format!("{:.0} × {:.0}", n.rect.w, n.rect.h),
                                Icon::LayoutTemplate,
                                t,
                            )
                            .when(self.board_frame() == Some(id), |b| b.bg(c(t.selected)))
                            .on_click(cx.listener(
                                move |this, _, w, cx| {
                                    this.select(Some(id), w, cx);
                                    this.fit(Fit::Layer(id), cx);
                                },
                            ))
                        }),
                )
                .child(menu_heading("Zoom", t))
                .child(
                    menu_option("fit-all-frames", "Fit all frames", "⇧1", Icon::Expand, t)
                        .on_click(cx.listener(|this, _, _, cx| this.fit(Fit::Board, cx))),
                )
                .when_some(self.selected, |d, id| {
                    d.child(
                        menu_option(
                            "fit-current-selection",
                            "Fit selection",
                            "⇧2",
                            Icon::PointerClick,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.fit(Fit::Layer(id), cx))),
                    )
                })
                .child(
                    menu_option("zoom-actual-size", "Actual size", "⇧0", Icon::Monitor, t)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom_center(1. / this.camera.get().zoom, cx)
                        })),
                ),
        };
        let sheet = crate::motion::popover(
            sheet,
            &format!("design-tool-menu-{}", self.tool_menu_gen),
            false,
            leaving,
            self.reduced_motion || (self.tool_menu_keyboard && leaving.is_none()),
        );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(gpui::point(menu_x, menu_y))
                    .snap_to_window_with_margin(gutter)
                    .child(sheet),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn apply_clicked(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_inspector(window, cx);
    }
}

impl Render for DesignEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens;
        if self.scene.is_none() {
            let resolved = self.document.resolve();
            let by_id = self.node_index();
            self.scene = Some(Scene {
                nodes: self.render_nodes(&resolved, &by_id).into(),
                layers: Rc::new(layers::LayerCatalog::new(&resolved, &by_id)),
            });
        }
        let scene = self.scene.as_ref().expect("scene prepared above");
        let nodes = scene.nodes.clone();
        let catalog = scene.layers.clone();
        let zoom = format!("{:.0}%", self.camera.get().zoom * 100.);
        let drawer = if self.wide { None } else { self.drawer };
        let body = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .when(self.wide, |d| d.child(self.layers(catalog.clone(), t, cx)))
            .child(self.canvas(nodes, cx))
            .when(self.wide, |d| d.child(self.inspector(t, cx)));
        let bottom = div()
            .min_h(zpx(STATUS_BAR_H))
            .flex_none()
            .px_2()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .border_t_1()
            .border_color(c(t.border))
            .bg(c(t.sidebar))
            .text_color(c(t.text_muted))
            .when(self.wide, |d| {
                d.child("Space-drag to pan · Pinch to zoom · ⇧1 fit all")
            })
            .when(!self.wide, |d| {
                d.child(
                    drawer_button("show-layers", "Layers", drawer == Some(Drawer::Layers), t)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.toggle_drawer(Drawer::Layers, cx)),
                        ),
                )
                .child(
                    drawer_button(
                        "show-properties",
                        "Properties",
                        drawer == Some(Drawer::Properties),
                        t,
                    )
                    .on_click(
                        cx.listener(|this, _, _, cx| this.toggle_drawer(Drawer::Properties, cx)),
                    ),
                )
            })
            .child(div().flex_1())
            .child(
                tool_icon("zoom-out", Icon::Minus, "Zoom out", true, t)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_center(1. / 1.2, cx))),
            )
            .child(div().w(zpx(ZOOM_READOUT_W)).text_center().child(zoom))
            .child(
                tool_icon("zoom-in", Icon::Plus, "Zoom in", true, t)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_center(1.2, cx))),
            )
            .child(
                tool_icon(
                    "fit-frames",
                    Icon::Expand,
                    "Fit selection or board",
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.fit(
                        if this.selected.is_some() {
                            Fit::Selection
                        } else {
                            Fit::Auto
                        },
                        cx,
                    )
                })),
            );
        div()
            .id("docked-design-frames")
            .key_context(crate::keys::DESIGN_FRAMES)
            .on_action(cx.listener(Self::dismiss_export_sheet))
            .on_action(cx.listener(|this, _: &crate::keys::ReferenceDesignSelection, _, cx| {
                this.reference_selection(cx);
            }))
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .text_size(zpx(crate::style::SMALL.size))
            .text_color(c(t.text))
            .bg(c(t.window))
            .child(self.toolbar(t, cx))
            .when_some(self.error.clone(), |d, error| {
                d.child(
                    div()
                        .px_3()
                        .py_1()
                        .flex_none()
                        .text_color(c(t.warning))
                        .child(error),
                )
            })
            .child(body)
            .when_some(drawer, |d, drawer| {
                d.child(
                    div()
                        .id("design-drawer")
                        .w_full()
                        .h(zpx(DRAWER_H))
                        .max_h(gpui::relative(0.49))
                        .flex_none()
                        .min_h_0()
                        .overflow_hidden()
                        .border_t_1()
                        .border_color(c(t.border))
                        .child(match drawer {
                            Drawer::Layers => {
                                self.layers(catalog.clone(), t, cx).into_any_element()
                            }
                            Drawer::Properties => self.inspector(t, cx).into_any_element(),
                        }),
                )
            })
            .child(bottom)
            .child(self.measure_menu_bounds(0))
            .children(if let Some(menu) = self.menu {
                self.tool_menu(menu, t, None, cx)
            } else if let Some((menu, generation)) = self.tool_menu_exit {
                self.tool_menu(menu, t, Some(generation), cx)
            } else {
                None
            })
            .children(self.render_context_menu(t, cx))
    }
}

use crate::view::Tip as EditorHint;

fn tool_icon(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    enabled: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(zpx(crate::style::CONTROL_H))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(COMPACT_CONTROL_RADIUS))
        .aria_label(label)
        .text_color(c(if enabled { t.text_muted } else { t.text_faint }))
        .when(enabled, |d| {
            d.role(gpui::Role::Button)
                .focusable()
                .cursor_pointer()
                .hover(|b| b.text_color(c(t.text)))
                .hover_fade(c(t.hover), Some(c(t.selected)))
        })
        .keel_tooltip(move |_, cx| cx.new(|_| EditorHint::new(label, t)).into())
        .child(icon.sized(crate::icons::IconSize::Sm))
}

fn menu_heading(label: &'static str, t: Tokens) -> gpui::Div {
    div()
        .px_2()
        .pt_1()
        .pb_1()
        .text_size(crate::style::zpx(10.))
        .text_color(c(t.text_muted))
        .child(label)
}

fn menu_option(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    icon: Icon,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    div()
        .id(id)
        .w_full()
        .min_w_0()
        .h(zpx(MENU_ROW_H))
        .px(crate::style::Space::Md.px())
        .flex()
        .items_center()
        .gap_2()
        .rounded(zpx(COMPACT_CONTROL_RADIUS))
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .focusable()
        .cursor_pointer()
        .hover_fade(c(t.hover), Some(c(t.selected)))
        .child(icon.el(crate::style::zpx(13.)).text_color(c(t.text_muted)))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            div()
                .flex_none()
                .text_size(crate::style::zpx(10.))
                .text_color(c(t.text_faint))
                .child(detail.into()),
        )
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(crate::style::zpx(crate::style::CONTROL_H))
        .px(crate::style::Space::Md.px())
        .flex()
        .items_center()
        .rounded(crate::style::r_md())
        .whitespace_nowrap()
        .when(enabled, |d| {
            d.focusable()
                .role(gpui::Role::Button)
                .cursor_pointer()
                .hover_fade(c(t.hover), Some(c(t.selected)))
        })
        .when(!enabled, |d| d.text_color(c(t.text_faint)))
        .child(label.into())
}

fn drawer_button(
    id: &'static str,
    label: &'static str,
    open: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    button(id, label, true, t)
        .aria_label(label)
        .aria_expanded(open)
        // The current macOS AccessKit bridge exposes value but not expanded.
        .when(cfg!(target_os = "macos"), |b| {
            b.aria_value(if open { "Expanded" } else { "Collapsed" })
        })
        .tab_stop(true)
        .focus_visible(move |style| {
            style.shadow(vec![gpui::BoxShadow {
                color: c(t.focus),
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: zpx(1.),
                inset: true,
            }])
        })
        .when(open, |b| b.bg(c(t.selected)))
}

fn section_title(title: &'static str, t: Tokens) -> gpui::Div {
    div()
        .px(crate::style::Space::Lg.px())
        .h(crate::style::zpx(34.))
        .flex()
        .items_center()
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(t.text_muted))
        .child(title)
}

fn parse_spacing(input: &str) -> Option<f32> {
    input
        .trim()
        .parse()
        .ok()
        .filter(|&value| model::is_valid_spacing(value))
}

fn parse_size_limit(input: &str) -> Result<Option<f32>, ()> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    input
        .parse::<f32>()
        .ok()
        .filter(|&value| model::is_valid_size_limit(value))
        .map(Some)
        .ok_or(())
}

#[cfg(test)]
mod inspector_spacing_tests {
    use super::*;

    #[test]
    fn spacing_input_matches_document_validation() {
        for (input, expected) in [("0", 0.), (" 6.5 ", 6.5), ("1000000", 1_000_000.)] {
            let spacing = parse_spacing(input).unwrap();
            assert_eq!(spacing, expected);
            let mut doc = Document::sample();
            let frame = &mut doc.nodes[0];
            frame.padding = spacing;
            frame.gap = spacing;
            assert_eq!(Document::from_json(&doc.to_json().unwrap()).unwrap(), doc);
        }
        for input in ["", "-1", "1000000.1", "NaN", "inf", "1e1000", "two"] {
            assert!(parse_spacing(input).is_none(), "{input}");
        }
    }
}

fn field(label: &'static str, input: &Entity<InputState>, t: Tokens) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(crate::style::Space::Xs.px())
        .child(div().text_color(c(t.text_muted)).child(label))
        .child(
            div()
                .px(crate::style::Space::Md.px())
                .min_h(zpx(crate::style::CONTROL_H))
                .flex()
                .items_center()
                .rounded(zpx(COMPACT_CONTROL_RADIUS))
                .border_1()
                .border_color(c(t.border))
                .bg(c(t.input))
                .child(Input::new(input)),
        )
}

fn vp_point(x: Pixels, y: Pixels) -> Point {
    Point {
        x: f32::from(x),
        y: f32::from(y),
    }
}
fn vp_rect(rect: DocRect) -> Rect {
    Rect {
        x: rect.x,
        y: rect.y,
        w: rect.w,
        h: rect.h,
    }
}
fn doc_rect(rect: Rect) -> DocRect {
    DocRect::new(rect.x, rect.y, rect.w, rect.h)
}

fn board_extent(nodes: &[RenderNode]) -> Option<Rect> {
    nodes
        .iter()
        .filter(|n| n.clip.is_none())
        .map(|n| n.rect)
        .reduce(|a, b| {
            let x = a.x.min(b.x);
            let y = a.y.min(b.y);
            Rect {
                x,
                y,
                w: (a.x + a.w).max(b.x + b.w) - x,
                h: (a.y + a.h).max(b.y + b.h) - y,
            }
        })
}

/// The shared board from older builds is an archive, not a chat fallback.
pub(crate) fn shared_board_path(data_dir: &Path) -> PathBuf {
    data_dir.join("design-frames").join(DOC_FILE)
}

pub(crate) fn shared_board_exists(data_dir: &Path) -> bool {
    std::fs::symlink_metadata(shared_board_path(data_dir)).is_ok_and(|meta| meta.is_file())
}

#[derive(Clone, Debug)]
struct BoardStore {
    chat_id: String,
    root: PathBuf,
    folder: PathBuf,
}

impl BoardStore {
    fn for_chat(data_dir: &Path, chat_id: &str) -> Option<Self> {
        if chat_id.is_empty() || chat_id.len() > 96 || chat_id.chars().any(char::is_control) {
            return None;
        }
        // Encode the exact bytes rather than stripping characters or folding
        // case. Distinct chat IDs must not alias on a case-insensitive Mac.
        let hex = b"0123456789abcdef";
        let key: String = chat_id
            .bytes()
            .flat_map(|byte| {
                [
                    char::from(hex[(byte >> 4) as usize]),
                    char::from(hex[(byte & 15) as usize]),
                ]
            })
            .collect();
        let root = data_dir.join("design-frames");
        let folder = root.join("chats").join(key);
        Some(Self {
            chat_id: chat_id.to_owned(),
            root,
            folder,
        })
    }

    fn directories(&self, create: bool) -> Result<bool, String> {
        if create {
            if let Some(data_dir) = self.root.parent() {
                std::fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
            }
        }
        if !checked_board_dir(&self.root, create)?
            || !checked_board_dir(&self.root.join("chats"), create)?
        {
            return Ok(false);
        }
        checked_board_dir(&self.folder, create)
    }

    fn load(&self) -> Result<Option<Document>, String> {
        if !self.directories(false)? {
            return Ok(None);
        }
        let path = self.folder.join(DOC_FILE);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err("The chat board is not a regular file.".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        }
        let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        Document::from_json(&text).map(Some)
    }

    fn save(&self, document: &Document, expected: Option<&Document>) -> Result<(), String> {
        let json = document.to_json()?;
        // All editor windows compare their original snapshot with the current
        // file before replacing it. Local application writes are serialized on
        // the UI thread. A missing known board must not be silently recreated.
        if !self
            .load()
            .is_ok_and(|current| current.as_ref() == expected)
        {
            return Err(
                "This chat's board changed outside this editor. Your edits did not overwrite it."
                    .into(),
            );
        }
        self.directories(true)?;
        write_board(&self.folder, &json)
    }

    fn image_folder(&self, create: bool) -> Result<PathBuf, String> {
        let folder = self.folder.join("images");
        if self.directories(create)? {
            checked_board_dir(&folder, create)?;
        }
        Ok(folder)
    }
}

fn checked_board_dir(path: &Path, create: bool) -> Result<bool, String> {
    if create {
        match std::fs::create_dir(path) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err("A chat board storage folder is not a regular directory.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !create => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

fn write_board(folder: &Path, json: &str) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let temp = folder.join(format!(".board-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, folder.join(DOC_FILE))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|e| e.to_string())
}

#[cfg(test)]
mod chat_storage_tests {
    use super::*;
    use std::fs;

    struct TempProfile(PathBuf);

    impl TempProfile {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("keel-chat-board-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn new_chats_are_blank_and_never_copy_or_replace_the_shared_archive() {
        let profile = TempProfile::new();
        let first = BoardStore::for_chat(&profile.0, "Design-A").unwrap();
        let second = BoardStore::for_chat(&profile.0, "design-a").unwrap();
        let literal = BoardStore::for_chat(&profile.0, "../Design-A").unwrap();
        assert_ne!(first.folder, second.folder);
        assert_ne!(first.folder, literal.folder);
        assert_eq!(first.folder.parent(), literal.folder.parent());
        assert!(BoardStore::for_chat(&profile.0, "").is_none());
        assert!(BoardStore::for_chat(&profile.0, "\n").is_none());

        let archive = shared_board_path(&profile.0);
        let legacy = Document::sample().to_json().unwrap();
        write_board(archive.parent().unwrap(), &legacy).unwrap();
        let archive_asset = archive.parent().unwrap().join("images");
        fs::create_dir(&archive_asset).unwrap();
        fs::write(archive_asset.join("archive.png"), b"original image").unwrap();
        assert!(shared_board_exists(&profile.0));
        assert!(first.load().unwrap().is_none() && second.load().unwrap().is_none());
        assert!(!first.folder.exists() && !second.folder.exists());

        let current = Document::default();
        first.save(&current, None).unwrap();
        assert_eq!(first.load().unwrap(), Some(current));
        assert!(second.load().unwrap().is_none());
        assert_eq!(fs::read_to_string(archive).unwrap(), legacy);
        assert_eq!(
            fs::read(archive_asset.join("archive.png")).unwrap(),
            b"original image"
        );
    }

    #[test]
    fn images_are_scoped_and_not_created_on_reads() {
        let profile = TempProfile::new();
        let first = BoardStore::for_chat(&profile.0, "first chat").unwrap();
        let other = BoardStore::for_chat(&profile.0, "other chat").unwrap();
        let same_key = "4ac79a47-920d-479d-8e31-c52b0b32d820.png";
        let first_path = first.image_folder(true).unwrap().join(same_key);
        fs::write(&first_path, b"first").unwrap();
        let other_path = other.image_folder(false).unwrap().join(same_key);
        assert!(!other_path.parent().unwrap().exists());
        assert!(!other_path.exists());
        fs::write(other.image_folder(true).unwrap().join(same_key), b"other").unwrap();
        assert_eq!(fs::read(&first_path).unwrap(), b"first");
        assert_eq!(fs::read(&other_path).unwrap(), b"other");
    }

    #[test]
    fn stale_or_damaged_board_is_not_replaced_in_either_editor() {
        let profile = TempProfile::new();
        let first = BoardStore::for_chat(&profile.0, "one chat").unwrap();
        let second = BoardStore::for_chat(&profile.0, "one chat").unwrap();
        let blank = Document::default();
        let sample = Document::sample();
        assert!(first.load().unwrap().is_none() && second.load().unwrap().is_none());
        first.save(&blank, None).unwrap();
        assert!(second.save(&sample, None).is_err());

        let old = second.load().unwrap().unwrap();
        first.save(&sample, Some(&blank)).unwrap();
        assert!(second.save(&old, Some(&old)).is_err());
        assert_eq!(first.load().unwrap(), Some(sample.clone()));

        let file = first.folder.join(DOC_FILE);
        fs::write(&file, b"temporarily corrupt").unwrap();
        assert!(first.save(&blank, Some(&sample)).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"temporarily corrupt");
        fs::remove_file(&file).unwrap();
        assert!(first.save(&blank, Some(&sample)).is_err());
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn board_and_asset_directories_cannot_alias_another_chat_via_symlinks() {
        use std::os::unix::fs::symlink;

        let profile = TempProfile::new();
        let first = BoardStore::for_chat(&profile.0, "first").unwrap();
        let other = BoardStore::for_chat(&profile.0, "other").unwrap();
        let sample = Document::sample();
        first.save(&sample, None).unwrap();
        symlink(&first.folder, &other.folder).unwrap();
        assert!(other.load().is_err());
        assert!(other.save(&Document::default(), None).is_err());
        fs::remove_file(&other.folder).unwrap();
        fs::create_dir(&other.folder).unwrap();
        let first_images = first.image_folder(true).unwrap();
        symlink(&first_images, other.folder.join("images")).unwrap();
        assert!(other.image_folder(false).is_err());
        assert!(other.image_folder(true).is_err());
    }
}

fn valid_image_key(key: &str) -> bool {
    key.strip_suffix(".png")
        .is_some_and(|name| uuid::Uuid::parse_str(name).is_ok())
}

fn decode_board_image(folder: &Path, key: &str) -> Result<image::RgbaImage, String> {
    if !valid_image_key(key) {
        return Err("Invalid chat board image reference.".into());
    }
    let path = folder.join(key);
    if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
        return Err("The image is missing from this chat's design board.".into());
    }
    decode_image(&path)
}

fn decode_image(path: &Path) -> Result<image::RgbaImage, String> {
    let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES {
        return Err("Choose an image under 20 MiB.".into());
    }
    let make_reader =
        || -> Result<image::ImageReader<std::io::BufReader<std::fs::File>>, String> {
            image::ImageReader::open(path)
                .and_then(|r| r.with_guessed_format())
                .map_err(|e| e.to_string())
        };
    let (w, h) = make_reader()?
        .into_dimensions()
        .map_err(|e| e.to_string())?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_IMAGE_AREA {
        return Err("Choose an image with at most 16 megapixels.".into());
    }
    make_reader()?
        .decode()
        .map(|img| img.into_rgba8())
        .map_err(|e| e.to_string())
}

fn render_image(mut pixels: image::RgbaImage) -> Arc<RenderImage> {
    for p in pixels.pixels_mut() {
        p.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
}

fn import_image(
    folder: &Path,
    path: &Path,
) -> Result<(String, Arc<RenderImage>, u32, u32), String> {
    let mut image = decode_image(path)?;
    let max_side = image.width().max(image.height());
    if max_side > 1600 {
        let k = 1600. / max_side as f32;
        image = image::imageops::resize(
            &image,
            ((image.width() as f32 * k) as u32).max(1),
            ((image.height() as f32 * k) as u32).max(1),
            image::imageops::FilterType::Triangle,
        );
    }
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let key = format!("{}.png", uuid::Uuid::new_v4());
    image.save(folder.join(&key)).map_err(|e| e.to_string())?;
    let (w, h) = image.dimensions();
    Ok((key, render_image(image), w, h))
}

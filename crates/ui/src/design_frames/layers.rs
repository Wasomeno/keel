use crate::view::tooltip::TooltipExt;
use crate::hover_fade::HoverFadeExt;
use super::*;
use crate::style::zpx;
use gpui::{App, Role, Stateful, WeakEntity, uniform_list};

struct LayerRow {
    id: Id,
    parent: Option<Id>,
    name: SharedString,
    search_name: String,
    kind: Kind,
    depth: usize,
    hidden: bool,
    locked: bool,
    own_hidden: bool,
    own_locked: bool,
    inherited_lock: bool,
    has_children: bool,
}

pub(super) struct LayerCatalog {
    rows: Vec<LayerRow>,
    index: HashMap<Id, usize>,
}

impl LayerCatalog {
    pub(super) fn new(resolved: &[model::Resolved], nodes: &HashMap<Id, &model::Node>) -> Self {
        let parents: BTreeSet<_> = nodes.values().filter_map(|n| n.parent).collect();
        let locked: BTreeSet<_> = resolved.iter().filter(|r| r.locked).map(|r| r.id).collect();
        let rows: Vec<_> = resolved
            .iter()
            .filter_map(|r| {
                let n = nodes.get(&r.id)?;
                Some(LayerRow {
                    id: r.id,
                    parent: n.parent,
                    name: n.name.clone().into(),
                    search_name: n.name.to_lowercase(),
                    kind: n.kind,
                    depth: r.depth,
                    hidden: r.hidden,
                    locked: r.locked,
                    own_hidden: n.hidden,
                    own_locked: n.locked,
                    inherited_lock: n.parent.is_some_and(|p| locked.contains(&p)),
                    has_children: parents.contains(&r.id),
                })
            })
            .collect();
        let index = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id, i))
            .collect();
        Self { rows, index }
    }

    fn visible(&self, collapsed: &BTreeSet<Id>, query: &str) -> Vec<usize> {
        if query.is_empty() {
            let mut closed = None;
            return self
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, row)| {
                    if let Some(depth) = closed {
                        if row.depth > depth {
                            return None;
                        }
                        closed = None;
                    }
                    if collapsed.contains(&row.id) {
                        closed = Some(row.depth);
                    }
                    Some(i)
                })
                .collect();
        }
        let mut matches = vec![false; self.rows.len()];
        // Input is read once. The catalog stores folded names and parent links.
        for (i, row) in self.rows.iter().enumerate() {
            if !row.search_name.contains(query) {
                continue;
            }
            let mut next = Some(i);
            while let Some(i) = next {
                if matches[i] {
                    break;
                }
                matches[i] = true;
                next = self.rows[i]
                    .parent
                    .and_then(|id| self.index.get(&id).copied());
            }
        }
        matches
            .into_iter()
            .enumerate()
            .filter_map(|(i, show)| show.then_some(i))
            .collect()
    }
}

impl DesignEditor {
    pub(super) fn layers(
        &self,
        catalog: Rc<LayerCatalog>,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let query = self.layers_search.read(cx).value().trim().to_lowercase();
        let search = !query.is_empty();
        let visible = catalog.visible(&self.collapsed_layers, &query);
        let empty = visible.is_empty();
        let owner = cx.entity().downgrade();
        let collapsed = self.collapsed_layers.clone();
        let selected = self.selected;
        let extras = self.selected_extra.clone();
        let count = visible.len();
        let list = uniform_list("virtual-layer-rows", count, move |range, _, _| {
            range
                .map(|i| {
                    let row = &catalog.rows[visible[i]];
                    layer_row(
                        row,
                        search,
                        &collapsed,
                        selected == Some(row.id) || extras.contains(&row.id),
                        t,
                        &owner,
                    )
                })
                .collect::<Vec<_>>()
        })
        .flex_1()
        .min_h_0()
        .w_full()
        .track_scroll(&self.layers_scroll);
        div()
            .when(self.wide, |d| d.w(zpx(204.)))
            .when(!self.wide, |d| d.w_full())
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(t.sidebar))
            .when(self.wide, |d| d.border_r_1().border_color(c(t.border)))
            .child(section_title("Layers", t))
            .child(
                div()
                    .mx(crate::style::Space::Md.px())
                    .mb(crate::style::Space::Md.px())
                    .px(crate::style::Space::Md.px())
                    .h(zpx(28.))
                    .flex()
                    .items_center()
                    .gap(crate::style::Space::Xs.px())
                    .rounded(zpx(5.))
                    .border_1()
                    .border_color(c(t.border))
                    .bg(c(t.input))
                    .child(Icon::Search.sized(crate::icons::IconSize::Xs).text_color(c(t.text_muted)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.layers_search)),
                    )
                    .when(search, |d| {
                        d.child(
                            row_action(
                                ("clear-layer-search", 0),
                                Icon::Close,
                                "Clear layer search",
                                true,
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.layers_search
                                    .update(cx, |input, cx| input.set_value("", w, cx));
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(
                div()
                    .id("layer-list")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px(crate::style::Space::Md.px())
                    .pb(crate::style::Space::Md.px())
                    .when(empty, |d| {
                        d.child(div().p(crate::style::Space::Md.px()).text_color(c(t.text_muted)).child(if search {
                            "No matching layers."
                        } else {
                            "Add a frame to begin."
                        }))
                    })
                    .when(!empty, |d| d.child(list)),
            )
    }

    pub(super) fn toggle_layer_flag(&mut self, id: Id, lock: bool, w: &mut Window, cx: &mut Context<Self>) {
        let before = self.document.clone();
        let Some(node) = self.document.node_mut(id) else {
            return;
        };
        if lock {
            node.locked = !node.locked;
        } else {
            node.hidden = !node.hidden;
        }
        self.finish_edit(before, w, cx);
        cx.emit(DesignEditorEvent::SelectionChanged);
        self.focus(w, cx);
    }
}

fn row_action(
    id: (&'static str, usize),
    icon: Icon,
    label: &'static str,
    enabled: bool,
    active: bool,
    t: Tokens,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .size(zpx(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(zpx(4.))
        .when(enabled, |b| {
            b.focusable().cursor_pointer().hover_fade(c(t.surface), None)
        })
        .keel_tooltip(move |_, cx| cx.new(|_| EditorHint::new(label, t)).into())
        .child(
            icon.sized(crate::icons::IconSize::Xs)
                .text_color(c(if active { t.text_muted } else { t.text_faint })),
        )
}

fn row_listener<E: 'static>(
    owner: &WeakEntity<DesignEditor>,
    f: impl Fn(&mut DesignEditor, &E, &mut Window, &mut Context<DesignEditor>) + 'static,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    let owner = owner.clone();
    move |e, w, cx| {
        let _ = owner.update(cx, |view, cx| f(view, e, w, cx));
    }
}

fn layer_row(
    row: &LayerRow,
    search: bool,
    collapsed: &BTreeSet<Id>,
    selected: bool,
    t: Tokens,
    owner: &WeakEntity<DesignEditor>,
) -> Stateful<gpui::Div> {
    let id = row.id;
    let glyph = match row.kind {
        Kind::Frame => Icon::LayoutTemplate,
        Kind::Rect => Icon::Rectangle,
        Kind::Text => Icon::FileText,
        Kind::Image => Icon::Image,
    };
    let inherited_lock = row.inherited_lock;
    let parent = row.has_children;
    let open = search || !collapsed.contains(&id);
    let color = if selected {
        t.accent
    } else if row.hidden {
        t.text_faint
    } else {
        t.text_muted
    };
    let group = SharedString::from(format!("layer-row-{id}"));
    div()
        .id(("design-layer", id as usize))
        .group(group.clone())
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .focusable()
        .role(Role::Button)
        .aria_label(row.name.clone())
        .flex()
        .items_center()
        .gap(crate::style::Space::Xs.px())
        .h(zpx(28.))
        .pl(zpx(2. + 8. * row.depth.min(7) as f32))
        .pr(zpx(2.))
        .rounded(zpx(5.))
        .cursor_pointer()
        .when(selected, |d| d.bg(c(t.selected)))
        .hover_fade(c(t.hover), None)
        .child(div().flex_none().w(zpx(15.)).when(parent, |d| {
            d.child(
                div()
                    .id(("layer-disclosure", id as usize))
                    .role(Role::Button)
                    .aria_expanded(open)
                    .aria_label(if open {
                        "Collapse children"
                    } else {
                        "Expand children"
                    })
                    .size(zpx(15.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(zpx(3.))
                    .text_color(c(t.text_muted))
                    .text_size(zpx(crate::style::CAPTION.size))
                    .when(!search, |b| {
                        b.focusable().cursor_pointer().hover_fade(c(t.surface), None)
                    })
                    .child(if open {
                        Icon::ChevronDown.sized(crate::icons::IconSize::Xs)
                    } else {
                        Icon::ChevronDown.sized(crate::icons::IconSize::Xs).with_transformation(
                            gpui::Transformation::rotate(gpui::radians(-std::f32::consts::FRAC_PI_2)),
                        )
                    })
                    .when(!search, |b| {
                        b.on_click(row_listener(owner, move |this, _, _, cx| {
                            if !this.collapsed_layers.insert(id) {
                                this.collapsed_layers.remove(&id);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }))
                    }),
            )
        }))
        .child(glyph.sized(crate::icons::IconSize::Xs).text_color(c(color)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(row.hidden, |d| d.text_color(c(t.text_faint)))
                .child(row.name.clone()),
        )
        .child(
            row_action(
                ("layer-reference", id as usize),
                Icon::ArrowUpRight,
                "Reference in chat",
                !row.hidden,
                selected,
                t,
            )
            .when(!selected, |d| {
                d.opacity(0.)
                    .group_hover(group, |s| s.opacity(1.))
                    .focus_visible(|s| s.opacity(1.))
            })
            .when(!row.hidden, |d| {
                d.hover(|s| s.text_color(c(t.info))).on_click(row_listener(
                    owner,
                    move |this, _, _, cx| {
                        this.reference_single_node(id, cx);
                        cx.stop_propagation();
                    },
                ))
            }),
        )
        .child(
            row_action(
                ("layer-visibility", id as usize),
                if row.hidden { Icon::EyeOff } else { Icon::Eye },
                if row.own_hidden {
                    "Show layer"
                } else {
                    "Hide layer"
                },
                true,
                row.hidden,
                t,
            )
            .on_mouse_down(
            MouseButton::Right,
            row_listener(owner, move |this, event: &MouseDownEvent, w, cx| {
                if !this.selection_ids().contains(&id) {
                    this.select(Some(id), w, cx);
                }
                this.open_context_menu(event.position, id, cx);
                cx.stop_propagation();
            }),
        )
        .on_click(row_listener(owner, move |this, _, w, cx| {
                this.toggle_layer_flag(id, false, w, cx);
                cx.stop_propagation();
            })),
        )
        .child(
            row_action(
                ("layer-lock", id as usize),
                if row.locked {
                    Icon::LayerLock
                } else {
                    Icon::LayerUnlock
                },
                if inherited_lock {
                    "Locked by parent frame"
                } else if row.own_locked {
                    "Unlock layer"
                } else {
                    "Lock layer"
                },
                !inherited_lock,
                row.locked,
                t,
            )
            .when(!inherited_lock, |d| {
                d.on_click(row_listener(owner, move |this, _, w, cx| {
                    this.toggle_layer_flag(id, true, w, cx);
                    cx.stop_propagation();
                }))
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            row_listener(owner, move |this, event: &MouseDownEvent, w, cx| {
                if !this.selection_ids().contains(&id) {
                    this.select(Some(id), w, cx);
                }
                this.open_context_menu(event.position, id, cx);
                cx.stop_propagation();
            }),
        )
        .on_click(row_listener(
            owner,
            move |this, event: &ClickEvent, w, cx| {
                if event.modifiers().shift {
                    this.toggle_selection(id, w, cx);
                } else {
                    this.select(Some(id), w, cx);
                }
                this.focus(w, cx);
            },
        ))
        .on_key_down(row_listener(
            owner,
            move |this, event: &KeyDownEvent, w, cx| {
                let key = &event.keystroke;
                let m = key.modifiers;
                if matches!(key.key.as_str(), "space" | "enter")
                    && !m.platform
                    && !m.control
                    && !m.alt
                    && !m.shift
                {
                    this.select(Some(id), w, cx);
                    this.focus(w, cx);
                    w.prevent_default();
                    cx.stop_propagation();
                } else if key.key != "tab" {
                    this.handle_key(event, w, cx);
                }
            },
        ))
}

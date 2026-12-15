//! Inspector presentation. All edits use the editor's existing transaction,
//! validation, persistence, and focus paths.

mod dropdown;

use crate::hover_fade::HoverFadeExt;
use crate::view::tooltip::TooltipExt;
use crate::style::zpx;
use dropdown::Dropdown;

use gpui::{Context, Div, FontWeight, IntoElement, Role, Stateful, Toggled, div, prelude::*};
use keel_theme::Tokens;

use crate::{icons::Icon, style::c};

use super::appearance::{Appearance, ImageFit, TextAlignment, TextWeight};
use super::constraints::AxisConstraint;
use super::model::{CrossAlign, Kind, Layout, Node, Sizing};
use super::{
    DesignEditor, EditorHint, FOCAL_X_INPUT, FOCAL_Y_INPUT, FONT_SIZE_INPUT, GAP_INPUT,
    OPACITY_INPUT, PADDING_INPUT, RADIUS_INPUT, SIDE_INPUTS, SIZE_LIMIT_INPUTS, STROKE_COLOR_INPUT,
    STROKE_WIDTH_INPUT, button, field,
};

impl DesignEditor {
    pub(super) fn inspector(&self, t: Tokens, cx: &mut Context<Self>) -> impl IntoElement {
        let single = self.selected_extra.is_empty();
        let selected = self.selected.and_then(|id| self.document.node(id));
        let panel = div()
            .id("design-inspector")
            .accessibility_id("design-inspector")
            .role(Role::Pane)
            .aria_label("Properties")
            .when(self.wide, |d| d.w(zpx(205.)))
            .when(!self.wide, |d| d.w_full())
            .min_h_0()
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c(t.sidebar))
            .when(self.wide, |d| d.border_l_1().border_color(c(t.border)))
            .child(header(
                single.then_some(selected).flatten().map(|n| n.kind),
                t,
            ));

        let Some(n) = selected.filter(|_| single) else {
            let title = if single {
                "No layer selected".to_string()
            } else {
                format!("{} layers selected", self.selected_extra.len() + 1)
            };
            let guidance = if single {
                "Select a layer on the canvas or in Layers."
            } else {
                "Select a single layer to edit its properties."
            };
            return panel
                .child(
                    div()
                        .id("design-multi-properties")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .px(crate::style::Space::Lg.px())
                                .py(crate::style::Space::Lg.px())
                                .flex()
                                .flex_col()
                                .gap(crate::style::Space::Xs.px())
                                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                                .when(single, |d| d.child(hint(guidance, t))),
                        )
                        .when(!single, |d| d.child(self.arrangement_controls(t, cx))),
                )
                .children(self.export_footer(t, cx));
        };

        if self.document.layer_locked(n.id) {
            return panel
                .child(
                    div()
                        .id("design-locked-properties")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .px(crate::style::Space::Lg.px())
                                .py(crate::style::Space::Lg.px())
                                .flex()
                                .flex_col()
                                .gap(crate::style::Space::Xs.px())
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child("Layer is locked"),
                                )
                                .child(hint("Unlock it in Layers to edit its properties.", t)),
                        ),
                )
                .children(self.export_footer(t, cx));
        }

        let is_frame = n.kind == Kind::Frame;
        let parent = n.parent.and_then(|id| self.document.node(id));
        let auto_parent = parent.is_some_and(|parent| parent.layout != Layout::Free);

        // Keep the submit action visible even when the compact drawer scrolls.
        panel
            .child(
                div()
                    .id("design-inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        section("inspector-layer", "Layer", false, t)
                            .child(field("Name", &self.inputs[0], t))
                            .when(n.kind == Kind::Text, |d| {
                                d.child(field("Text", &self.inputs[3], t))
                            }),
                    )
                    .child(
                        section("inspector-geometry", "Geometry", true, t).child(
                            div()
                                .flex()
                                .gap(crate::style::Space::Md.px())
                                .child(field("Width", &self.inputs[1], t))
                                .child(field("Height", &self.inputs[2], t)),
                        ),
                    )
                    .child(
                        section("inspector-appearance", "Appearance", true, t)
                            .child(self.visual_appearance(n, t, cx)),
                    )
                    .when(is_frame, |d| d.child(self.frame_layout(n, t, cx)))
                    .when(is_frame || auto_parent, |d| {
                        d.child(self.layer_sizing(n, auto_parent, t, cx))
                    })
                    .when_some(
                        parent.filter(|parent| parent.layout == Layout::Free),
                        |d, parent| d.child(self.constraints_section(n, parent, t, cx)),
                    )
                    .child(self.size_limits(n, t, cx))
                    .child(self.arrange(n, auto_parent, t, cx))
                    .child(self.layer_actions(t, cx)),
            )
            .when(self.inspector_has_pending_edits(cx), |panel| {
                panel.child(
                    div()
                        .flex_none()
                        .px(crate::style::Space::Lg.px())
                        .py(crate::style::Space::Md.px())
                        .border_t_1()
                        .border_color(c(t.border))
                        .child(
                            div()
                                .id("apply-inspector")
                                .accessibility_id("apply-inspector")
                                .role(Role::Button)
                                .focusable()
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .rounded(zpx(5.))
                                .aria_label("Apply properties")
                                .aria_description(
                                    "Apply the entered values. Press Enter in a field to apply.",
                                )
                                .w_full()
                                .h(zpx(28.))
                                .justify_center()
                                .font_weight(FontWeight::MEDIUM)
                                .bg(c(t.accent))
                                .text_color(c(t.text_on_accent))
                                .hover_fade(c(t.accent_hover), None)
                                .child("Apply properties")
                                .focus(|b| b.border_1().border_color(c(t.focus)))
                                .on_click(cx.listener(Self::apply_clicked)),
                        ),
                )
            })
            .children(self.export_footer(t, cx))
    }

    fn visual_appearance(&self, node: &Node, t: Tokens, cx: &mut Context<Self>) -> Div {
        let style = node.appearance;
        let is_text = node.kind == Kind::Text;
        div()
            .flex()
            .flex_col()
            .gap(crate::style::Space::Md.px())
            .child(self.appearance_field(node, t, cx))
            .child(
                div()
                    .flex()
                    .gap(crate::style::Space::Md.px())
                    .child(field(
                        if is_text {
                            "Font size"
                        } else {
                            "Corner radius"
                        },
                        &self.inputs[if is_text {
                            FONT_SIZE_INPUT
                        } else {
                            RADIUS_INPUT
                        }],
                        t,
                    ))
                    .child(field("Opacity %", &self.inputs[OPACITY_INPUT], t)),
            )
            .when(is_text, |d| {
                let weight = [
                    ("appearance-regular", TextWeight::Regular),
                    ("appearance-semibold", TextWeight::Semibold),
                    ("appearance-bold", TextWeight::Bold),
                ].map(|(id, mode)| (id, mode.label(), "Text font weight", mode));
                let alignment = [
                    ("appearance-align-left", TextAlignment::Left),
                    ("appearance-align-center", TextAlignment::Center),
                    ("appearance-align-right", TextAlignment::Right),
                ].map(|(id, mode)| (id, mode.label(), "Horizontal text alignment", mode));
                d.child(Dropdown::new(
                    "appearance-weight", "Weight", node.id, style.text_weight, &weight, t, cx,
                    |this, weight, _, cx| {
                        this.set_visual_mode(|appearance| appearance.text_weight = weight, cx);
                    },
                ))
                .child(Dropdown::new(
                    "appearance-alignment", "Alignment", node.id, style.text_align, &alignment, t, cx,
                    |this, align, _, cx| {
                        this.set_visual_mode(|appearance| appearance.text_align = align, cx);
                    },
                ))
            })
            .when(!is_text, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(crate::style::Space::Md.px())
                        .child(field("Stroke width", &self.inputs[STROKE_WIDTH_INPUT], t))
                        .child(field("Stroke color", &self.inputs[STROKE_COLOR_INPUT], t)),
                )
                .child(hint("Set width to 0 for no stroke.", t))
            })
            .when(node.kind == Kind::Image, |d| {
                d.child(hint("Image fit", t))
                    .child(
                        segments(t).children(
                            ["appearance-image-cover", "appearance-image-contain"]
                                .into_iter()
                                .zip(ImageFit::ALL)
                                .map(|(id, mode)| {
                                    let description = if mode == ImageFit::Cover {
                                        "Fill the layer and crop the excess"
                                    } else {
                                        "Show the whole image within the layer"
                                    };
                                    segment(
                                        id,
                                        mode.label(),
                                        description,
                                        style.image_fit == mode,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.set_visual_mode(
                                                |appearance| appearance.image_fit = mode,
                                                cx,
                                            );
                                        },
                                    ))
                                }),
                        ),
                    )
                    .when(style.image_fit == ImageFit::Cover, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(crate::style::Space::Md.px())
                                .child(field("Crop X %", &self.inputs[FOCAL_X_INPUT], t))
                                .child(field("Crop Y %", &self.inputs[FOCAL_Y_INPUT], t)),
                        )
                        .child(hint("50% centers the crop.", t))
                    })
            })
    }

    // Appearance choices apply immediately, without dropping pending text
    // edits in the numeric fields beside them.
    fn set_visual_mode(&mut self, edit: impl FnOnce(&mut Appearance), cx: &mut Context<Self>) {
        let Some(id) = self.selected.filter(|&id| !self.document.layer_locked(id)) else {
            return;
        };
        let before = self.document.clone();
        if let Some(node) = self.document.node_mut(id) {
            edit(&mut node.appearance);
        }
        if self.document != before {
            self.scene = None;
            self.history.record(before);
            self.persist();
            cx.notify();
        }
    }

    fn appearance_field(&self, n: &Node, t: Tokens, cx: &mut Context<Self>) -> Div {
        let value = self.inputs[4].read(cx).value();
        let hex = value.trim().trim_start_matches('#');
        let color = if hex.len() == 6 {
            u32::from_str_radix(hex, 16).unwrap_or(n.fill)
        } else {
            n.fill
        };
        div()
            .flex()
            .items_end()
            .gap(crate::style::Space::Md.px())
            .child(
                div()
                    .size(zpx(26.))
                    .flex_none()
                    .rounded(zpx(5.))
                    .border_1()
                    .border_color(c(t.border))
                    .bg(c(((color & 0xffffff) << 8) | 0xff)),
            )
            .child(field(
                if n.kind == Kind::Text {
                    "Text color"
                } else {
                    "Fill"
                },
                &self.inputs[4],
                t,
            ))
    }

    fn frame_layout(&self, n: &Node, t: Tokens, cx: &mut Context<Self>) -> Stateful<Div> {
        let layout_hint = match n.layout {
            Layout::Free => "Position children independently.",
            Layout::Horizontal => "Arrange children left to right.",
            Layout::Vertical => "Arrange children top to bottom.",
        };
        section("inspector-layout", "Layout", true, t)
            .child(
                segments(t).children(
                    [
                        (
                            "frame-layout-Free",
                            "Free",
                            Layout::Free,
                            "Place children independently",
                        ),
                        (
                            "frame-layout-Row",
                            "Row",
                            Layout::Horizontal,
                            "Arrange children left to right",
                        ),
                        (
                            "frame-layout-Column",
                            "Column",
                            Layout::Vertical,
                            "Arrange children top to bottom",
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, layout, description)| {
                        segment(id, label, description, n.layout == layout, t).on_click(
                            cx.listener(move |this, _, w, cx| {
                                this.set_selected_layout(layout, w, cx)
                            }),
                        )
                    }),
                ),
            )
            .child(hint(layout_hint, t))
            .when(n.layout != Layout::Free, |d| {
                d.child(self.stack_controls(n, t, cx))
            })
            .child(
                button("frame-clip", "Clip contents", true, t)
                    .accessibility_id("frame-clip")
                    .aria_label("Clip contents")
                    .aria_description("Hide parts of child layers outside the frame.")
                    .role(Role::Switch)
                    .aria_toggled(on(n.clip))
                    .justify_between()
                    .w_full()
                    .px(crate::style::Space::Md.px())
                    .bg(c(t.input))
                    .focus(|b| b.border_1().border_color(c(t.focus)))
                    .child(
                        div()
                            .px(crate::style::Space::Xs.px())
                            .rounded(zpx(4.))
                            .text_size(zpx(10.))
                            .text_color(c(if n.clip { t.text } else { t.text_muted }))
                            .when(n.clip, |d| d.bg(c(t.selected)))
                            .child(if n.clip { "On" } else { "Off" }),
                    )
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.patch_node(|node| node.clip = !node.clip, w, cx);
                    })),
            )
    }

    fn stack_controls(&self, n: &Node, t: Tokens, cx: &mut Context<Self>) -> Div {
        let individual = n.padding_sides.is_some();
        let modes = [
            (
                "padding-uniform",
                "Uniform",
                "Use top padding on all sides",
                false,
            ),
            (
                "padding-individual",
                "Per side",
                "Set each side independently",
                true,
            ),
        ];
        let align = [
            (
                "cross-start",
                "Start",
                "Align children to the start of the cross axis",
                CrossAlign::Start,
            ),
            (
                "cross-center",
                "Center",
                "Center children along the cross axis",
                CrossAlign::Center,
            ),
            (
                "cross-end",
                "End",
                "Align children to the end of the cross axis",
                CrossAlign::End,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap(crate::style::Space::Md.px())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(crate::style::Space::Xs.px())
                    .child(hint("Padding", t))
                    .child(segments(t).children(modes.into_iter().map(
                        |(id, title, description, sides)| {
                            segment(id, title, description, individual == sides, t).on_click(
                                cx.listener(move |this, _, w, cx| {
                                    this.patch_node(
                                        |node| {
                                            if sides {
                                                if node.padding_sides.is_none() {
                                                    node.padding_sides =
                                                        Some(node.effective_padding());
                                                }
                                            } else if let Some(previous) = node.padding_sides.take()
                                            {
                                                node.padding = previous.top;
                                            }
                                        },
                                        w,
                                        cx,
                                    )
                                }),
                            )
                        },
                    )))
                    .when(individual, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(crate::style::Space::Md.px())
                                .child(field("Top", &self.inputs[SIDE_INPUTS[0]], t))
                                .child(field("Bottom", &self.inputs[SIDE_INPUTS[2]], t)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(crate::style::Space::Md.px())
                                .child(field("Left", &self.inputs[SIDE_INPUTS[3]], t))
                                .child(field("Right", &self.inputs[SIDE_INPUTS[1]], t)),
                        )
                        .child(field("Gap", &self.inputs[GAP_INPUT], t))
                    })
                    .when(!individual, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(crate::style::Space::Md.px())
                                .child(field("All sides", &self.inputs[PADDING_INPUT], t))
                                .child(field("Gap", &self.inputs[GAP_INPUT], t)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(crate::style::Space::Xs.px())
                    .child(hint(
                        if n.layout == Layout::Horizontal {
                            "Vertical alignment"
                        } else {
                            "Horizontal alignment"
                        },
                        t,
                    ))
                    .child(segments(t).children(align.into_iter().map(
                        |(id, title, description, value)| {
                            segment(id, title, description, n.cross_align == value, t).on_click(
                                cx.listener(move |this, _, w, cx| {
                                    this.patch_node(|node| node.cross_align = value, w, cx)
                                }),
                            )
                        },
                    ))),
            )
    }

    fn constraints_section(
        &self,
        node: &Node,
        parent: &Node,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        section("inspector-constraints", "Constraints", true, t)
            .child(hint("How this layer follows its frame.", t))
            .children([true, false].into_iter().map(|horizontal| {
                let (heading, available, current, labels) = if horizontal {
                    (
                        "Horizontal",
                        parent.width != Sizing::Hug,
                        node.constraints.horizontal,
                        [
                            ("constraint-left", "Left"),
                            ("constraint-horizontal-center", "Center"),
                            ("constraint-right", "Right"),
                            ("constraint-horizontal-stretch", "Both"),
                            ("constraint-horizontal-scale", "Scale"),
                        ],
                    )
                } else {
                    (
                        "Vertical",
                        parent.height != Sizing::Hug,
                        node.constraints.vertical,
                        [
                            ("constraint-top", "Top"),
                            ("constraint-vertical-center", "Center"),
                            ("constraint-bottom", "Bottom"),
                            ("constraint-vertical-stretch", "Both"),
                            ("constraint-vertical-scale", "Scale"),
                        ],
                    )
                };
                let options = [
                    (AxisConstraint::Start, "Pin the leading edge"),
                    (
                        AxisConstraint::Center,
                        "Maintain the offset from the frame center",
                    ),
                    (AxisConstraint::End, "Pin the trailing edge"),
                    (AxisConstraint::Stretch, "Pin both edges and stretch"),
                    (
                        AxisConstraint::Scale,
                        "Scale position and size with the frame",
                    ),
                ];
                if available {
                    let choices: Vec<_> = labels.into_iter().zip(options)
                        .map(|((id, label), (mode, description))| (id, label, description, mode))
                        .collect();
                    Dropdown::new(
                        if horizontal { "constraint-horizontal" } else { "constraint-vertical" },
                        heading, node.id, current, &choices, t, cx,
                        move |this, mode, window, cx| {
                            let Some(id) = this.selected else { return };
                            let before = this.document.clone();
                            if this.document.set_axis_constraint(id, horizontal, mode) {
                                this.finish_edit(before, window, cx);
                            }
                        },
                    ).into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap(crate::style::Space::Xs.px())
                        .child(hint(heading, t))
                        .child(hint("Not used on a Hug-sized axis.", t))
                        .into_any_element()
                }
            }))
    }

    fn size_limits(&self, n: &Node, t: Tokens, cx: &mut Context<Self>) -> Stateful<Div> {
        let limits_set = [n.min_width, n.max_width, n.min_height, n.max_height]
            .into_iter()
            .any(|value| value.is_some());
        let expanded = self.show_size_limits;
        div()
            .id("inspector-size-limits")
            .border_t_1()
            .border_color(c(t.border))
            .px(crate::style::Space::Lg.px())
            .py(crate::style::Space::Md.px())
            .flex()
            .flex_col()
            .gap(crate::style::Space::Xs.px())
            .child(
                button("size-limits-toggle", "Size limits", true, t)
                    .aria_description("Show minimum and maximum width and height.")
                    .aria_expanded(expanded)
                    .justify_between()
                    .w_full()
                    .child(hint(
                        if expanded {
                            "Hide"
                        } else if limits_set {
                            "Set · Show"
                        } else {
                            "Show"
                        },
                        t,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_size_limits = !this.show_size_limits;
                        cx.notify();
                    })),
            )
            .when(expanded, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(crate::style::Space::Md.px())
                        .child(field("Min width", &self.inputs[SIZE_LIMIT_INPUTS[0]], t))
                        .child(field("Max width", &self.inputs[SIZE_LIMIT_INPUTS[1]], t)),
                )
                .child(
                    div()
                        .flex()
                        .gap(crate::style::Space::Md.px())
                        .child(field("Min height", &self.inputs[SIZE_LIMIT_INPUTS[2]], t))
                        .child(field("Max height", &self.inputs[SIZE_LIMIT_INPUTS[3]], t)),
                )
            })
    }

    fn layer_sizing(
        &self,
        n: &Node,
        auto_parent: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        section("inspector-sizing", "Sizing", true, t).children(
            [
                (
                    true,
                    "Width",
                    n.width,
                    ["width-mode-Fixed", "width-mode-Hug", "width-mode-Fill"],
                ),
                (
                    false,
                    "Height",
                    n.height,
                    ["height-mode-Fixed", "height-mode-Hug", "height-mode-Fill"],
                ),
            ]
            .into_iter()
            .map(|(horizontal, label, current, ids)| {
                div()
                    .flex()
                    .items_center()
                    .gap(crate::style::Space::Md.px())
                    .child(
                        div()
                            .w(zpx(36.))
                            .flex_none()
                            .text_size(zpx(crate::style::CAPTION.size))
                            .text_color(c(t.text_muted))
                            .child(label),
                    )
                    .child(
                        segments(t).flex_1().min_w_0().children(
                            [
                                (
                                    "Fixed",
                                    Sizing::Fixed,
                                    "Keep this dimension at its set size",
                                ),
                                ("Hug", Sizing::Hug, "Fit this dimension to its content"),
                                (
                                    "Fill",
                                    Sizing::Fill,
                                    "Use the available space in the parent",
                                ),
                            ]
                            .into_iter()
                            .zip(ids)
                            .filter(|((_, mode, _), _)| *mode != Sizing::Fill || auto_parent)
                            .map(|((text, mode, description), id)| {
                                segment(id, text, description, current == mode, t).on_click(
                                    cx.listener(move |this, _, w, cx| {
                                        this.patch_node(
                                            |node| {
                                                if horizontal {
                                                    node.width = mode;
                                                } else {
                                                    node.height = mode;
                                                }
                                            },
                                            w,
                                            cx,
                                        )
                                    }),
                                )
                            }),
                        ),
                    )
            }),
        )
    }

    fn arrange(
        &self,
        n: &Node,
        auto_parent: bool,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut siblings = self.document.nodes.iter().filter(|s| s.parent == n.parent);
        let earlier = siblings.by_ref().take_while(|s| s.id != n.id).count() > 0;
        let later = siblings.next().is_some();

        section("inspector-arrange", "Arrange", true, t)
            .child(hint(
                if auto_parent {
                    "Change this layer’s order in the layout."
                } else {
                    "Change what appears in front."
                },
                t,
            ))
            .children(
                [
                    (
                        "layer-backward",
                        "Send backward",
                        Icon::ArrowDown,
                        false,
                        earlier,
                        "⌘[",
                        "Ctrl+[",
                    ),
                    (
                        "layer-forward",
                        "Bring forward",
                        Icon::Send,
                        true,
                        later,
                        "⌘]",
                        "Ctrl+]",
                    ),
                ]
                .into_iter()
                .map(|(id, label, icon, forward, enabled, mac, other)| {
                    let shortcut = platform_label(mac, other);
                    let description = if forward {
                        "Move one step toward the front of its siblings."
                    } else {
                        "Move one step behind its siblings."
                    };
                    action_row(id, label, icon, Some(shortcut), enabled, t)
                        .aria_description(description)
                        .when(enabled, |d| {
                            d.aria_keyshortcuts(platform_label(
                                if forward { "Meta+]" } else { "Meta+[" },
                                other,
                            ))
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.reorder(forward, w, cx)),
                            )
                        })
                }),
            )
    }

    fn layer_actions(&self, t: Tokens, cx: &mut Context<Self>) -> Stateful<Div> {
        section("inspector-actions", "Actions", true, t)
            .child(
                action_row(
                    "duplicate",
                    "Duplicate",
                    Icon::Copy,
                    Some(platform_label("⌘D", "Ctrl+D")),
                    true,
                    t,
                )
                .aria_keyshortcuts(platform_label("Meta+D", "Ctrl+D"))
                .on_click(cx.listener(|this, _, w, cx| this.duplicate(w, cx))),
            )
            .child(
                action_row("delete", "Delete layer", Icon::Trash, None, true, t)
                    .text_color(c(t.danger))
                    .aria_description("Remove the selected layer and any children.")
                    .on_click(cx.listener(|this, _, w, cx| this.delete(w, cx))),
            )
    }
}

fn header(kind: Option<Kind>, t: Tokens) -> Div {
    div()
        .h(zpx(36.))
        .flex_none()
        .px(crate::style::Space::Lg.px())
        .flex()
        .items_center()
        .justify_between()
        .gap(crate::style::Space::Md.px())
        .border_b_1()
        .border_color(c(t.border))
        .child(
            div()
                .id("design-inspector-heading")
                .role(Role::Heading)
                .font_weight(FontWeight::MEDIUM)
                .child("Properties"),
        )
        .when_some(kind, |d, kind| {
            let name = match kind {
                Kind::Frame => "Frame",
                Kind::Rect => "Rectangle",
                Kind::Text => "Text",
                Kind::Image => "Image",
            };
            d.child(
                div()
                    .px(crate::style::Space::Md.px())
                    .py(crate::style::Space::Xxs.px())
                    .rounded(zpx(4.))
                    .bg(c(t.surface))
                    .text_size(zpx(10.))
                    .text_color(c(t.text_muted))
                    .child(name),
            )
        })
}

pub(super) fn section(
    id: &'static str,
    title: &'static str,
    divided: bool,
    t: Tokens,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Group)
        .aria_label(title)
        .px(crate::style::Space::Lg.px())
        .py(crate::style::Space::Md.px())
        .when(divided, |d| d.border_t_1().border_color(c(t.border)))
        .flex()
        .flex_col()
        .gap(crate::style::Space::Xs.px())
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_size(zpx(crate::style::CAPTION.size))
                .text_color(c(t.text))
                .child(title),
        )
}

pub(super) fn hint(text: &'static str, t: Tokens) -> Div {
    div()
        .text_size(zpx(crate::style::CAPTION.size))
        .text_color(c(t.text_muted))
        .child(text)
}

pub(super) fn segments(t: Tokens) -> Div {
    div()
        .flex()
        .gap(crate::style::Space::Xs.px())
        .p(zpx(2.))
        .rounded(zpx(5.))
        .border_1()
        .border_color(c(t.border))
        .bg(c(t.input))
}

pub(super) fn segment(
    id: &'static str,
    label: &'static str,
    description: &'static str,
    selected: bool,
    t: Tokens,
) -> Stateful<Div> {
    button(id, label, true, t)
        .accessibility_id(id)
        .aria_toggled(on(selected))
        .aria_description(description)
        .flex_1()
        .min_w_0()
        .h(zpx(22.))
        .px(crate::style::Space::Xs.px())
        .justify_center()
        .rounded(zpx(4.))
        .text_size(zpx(crate::style::CAPTION.size))
        .when(!selected, |d| d.text_color(c(t.text_muted)))
        .when(selected, |d| {
            d.bg(c(t.selected))
                .text_color(c(t.text))
                .font_weight(FontWeight::MEDIUM)
        })
        .focus(|d| d.border_1().border_color(c(t.focus)))
        .keel_tooltip(move |_, cx| cx.new(|_| EditorHint::new(description, t)).into())
}

fn action_row(
    id: &'static str,
    label: &'static str,
    icon: Icon,
    shortcut: Option<&'static str>,
    enabled: bool,
    t: Tokens,
) -> Stateful<Div> {
    div()
        .id(id)
        .accessibility_id(id)
        .aria_label(label)
        .w_full()
        .h(zpx(25.))
        .px(crate::style::Space::Md.px())
        .flex_none()
        .flex()
        .items_center()
        .gap(crate::style::Space::Md.px())
        .rounded(zpx(5.))
        .when(enabled, |d| {
            d.role(Role::Button)
                .focusable()
                .cursor_pointer()
                .hover_fade(c(t.hover), None)
                .active(|b| b.bg(c(t.selected)))
                .focus(|b| b.border_1().border_color(c(t.focus)))
        })
        .when(!enabled, |d| d.text_color(c(t.text_faint)))
        .child(icon.sized(crate::icons::IconSize::Xs))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .when_some(shortcut, |d, shortcut| {
            d.child(
                div()
                    .flex_none()
                    .text_size(zpx(10.))
                    .text_color(c(if enabled { t.text_muted } else { t.text_faint }))
                    .child(shortcut),
            )
        })
}

fn platform_label(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

fn on(value: bool) -> Toggled {
    if value { Toggled::True } else { Toggled::False }
}

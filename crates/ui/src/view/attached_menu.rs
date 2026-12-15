//! Measured, non-modal popup placement for field menus. Callers own menu
//! interaction, focus, and lifetime; this host only sizes and places the view.

use std::{cell::Cell, rc::Rc, time::Instant};

use gpui::{AnyElement, AvailableSpace, IntoElement, prelude::*};

use crate::style::zpx;

type PickerBounds = gpui::Bounds<gpui::Pixels>;

#[derive(Clone, Default)]
pub(super) struct PickerAnchor(Rc<Cell<Option<PickerBounds>>>);

impl PickerAnchor {
    /// Insert once inside a relative wrapper that is exactly the trigger's size.
    /// With no hit testing or layout footprint, the deferred menu can read the
    /// current frame's bounds even inside a scrolling or moving parent.
    pub(super) fn measure(&self) -> impl IntoElement + use<> {
        let bounds = self.0.clone();
        gpui::canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
            .absolute()
            .inset_0()
    }

    pub(super) fn outside_trigger(&self, point: gpui::Point<gpui::Pixels>) -> bool {
        self.0.get().is_some_and(|bounds| !bounds.contains(&point))
    }
}

struct PickerRoom {
    trigger: PickerBounds,
    left: gpui::Pixels,
    width: gpui::Pixels,
    above: gpui::Pixels,
    below: gpui::Pixels,
    gap: gpui::Pixels,
}

impl PickerRoom {
    fn new(
        trigger: PickerBounds,
        viewport: gpui::Size<gpui::Pixels>,
        inset: gpui::Pixels,
        gap: gpui::Pixels,
        preferred_width: Option<gpui::Pixels>,
    ) -> Option<Self> {
        let zero = gpui::px(0.);
        let size = gpui::size(viewport.width - 2. * inset, viewport.height - 2. * inset);
        if size.width <= zero || size.height <= zero || trigger.size.width <= zero {
            return None;
        }
        let safe = gpui::Bounds::new(gpui::point(inset, inset), size);
        if !safe.intersects(&trigger) {
            return None;
        }
        let width = preferred_width
            .unwrap_or(trigger.size.width)
            .min(size.width);
        if width <= zero {
            return None;
        }
        let above = (trigger.top() - gap - safe.top()).max(zero);
        let below = (safe.bottom() - gap - trigger.bottom()).max(zero);
        if above.max(below) <= zero {
            return None;
        }
        Some(Self {
            trigger,
            left: trigger.left().clamp(safe.left(), safe.right() - width),
            width,
            above,
            below,
            gap,
        })
    }

    fn max_height(&self, limit: gpui::Pixels) -> gpui::Pixels {
        self.above.max(self.below).min(limit)
    }

    fn attachment(&self, height: gpui::Pixels) -> (gpui::Anchor, gpui::Point<gpui::Pixels>) {
        if height > self.below && self.above > self.below {
            (
                gpui::Anchor::BottomLeft,
                gpui::point(self.left, self.trigger.top() - self.gap),
            )
        } else {
            (
                gpui::Anchor::TopLeft,
                gpui::point(self.left, self.trigger.bottom() + self.gap),
            )
        }
    }
}

/// Keep one ordinary scrollable panel beside its measured field, without
/// covering the trigger if available height is limited. `width: None` matches
/// the field; a supplied width keeps the panel's own preferred size.
pub(super) fn measured_menu(
    anchor: PickerAnchor,
    panel: gpui::Stateful<gpui::Div>,
    width: Option<gpui::Pixels>,
    max_height: gpui::Pixels,
    since: Option<Instant>,
    leaving: bool,
    layer: usize,
) -> AnyElement {
    let placed = gpui::canvas(
        move |_, window, cx| {
            let inset = zpx(8.) + window.client_inset().unwrap_or(gpui::px(0.));
            let room = PickerRoom::new(
                anchor.0.get()?,
                window.viewport_size(),
                inset,
                zpx(6.),
                width,
            )?;
            let (opacity, down_motion) = match since {
                Some(since) => {
                    let elapsed = since.elapsed();
                    let duration = if leaving {
                        crate::motion::POPOVER_OUT
                    } else {
                        crate::motion::POPOVER_IN
                    };
                    if elapsed < duration {
                        window.request_animation_frame();
                    }
                    crate::motion::popover_at_ms(elapsed.as_secs_f32() * 1000., false, leaving)
                }
                None => (1., 0.),
            };
            // Measure the actual scrollable surface once at its resolved width.
            // Capping to the larger side first means the measured height can
            // decide whether the normal below position still fits.
            let limit = room.max_height(max_height);
            if limit <= gpui::px(0.) {
                return None;
            }
            let mut menu = panel
                .w(room.width)
                .min_h_0()
                .max_h(limit)
                .opacity(opacity)
                .into_any_element();
            let measured = menu.layout_as_root(
                gpui::size(
                    AvailableSpace::Definite(room.width),
                    AvailableSpace::MaxContent,
                ),
                window,
                cx,
            );
            // Extremely short viewports can be smaller than even the
            // surface padding/border. Do not slide that panel over its field.
            if measured.height <= gpui::px(0.) || measured.height > limit {
                return None;
            }
            let (corner, mut at) = room.attachment(measured.height);
            // The shared motion always travels toward the trigger. Use the
            // same physical side for exit and enter, including upward flips.
            at.y += zpx(if corner == gpui::Anchor::BottomLeft {
                -down_motion
            } else {
                down_motion
            });
            let measured_menu = gpui::canvas(
                move |b, window, cx| {
                    menu.prepaint_at(b.origin, window, cx);
                    menu
                },
                |_, mut menu, window, cx| menu.paint(window, cx),
            )
            .w(measured.width)
            .h(measured.height);
            let mut layer = gpui::anchored()
                .anchor(corner)
                .position(at)
                .snap_to_window_with_margin(zpx(8.))
                .child(measured_menu)
                .into_any_element();
            layer.layout_as_root(AvailableSpace::min_size(), window, cx);
            layer.prepaint_at(gpui::point(gpui::px(0.), gpui::px(0.)), window, cx);
            Some(layer)
        },
        |_, layer, window, cx| {
            if let Some(mut layer) = layer {
                layer.paint(window, cx);
            }
        },
    )
    .absolute()
    .w_0()
    .h_0();
    gpui::deferred(placed)
        .with_priority(layer)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{PickerAnchor, PickerRoom};
    use gpui::{Anchor, Bounds, point, px, size};

    fn field(x: f32, y: f32, w: f32, h: f32) -> super::PickerBounds {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn picker_defaults_below_and_keeps_the_exact_field_width_left_edge_and_gap() {
        let trigger = field(190., 60., 128., 34.);
        let room =
            PickerRoom::new(trigger, size(px(640.), px(420.)), px(8.), px(6.), None).unwrap();
        assert_eq!(room.width, px(128.));
        // Prefer below even for a tall field with room on both sides.
        assert_eq!(
            room.attachment(px(100.)),
            (Anchor::TopLeft, point(px(190.), px(100.)))
        );
    }

    #[test]
    fn picker_flips_above_for_its_measured_height_near_the_lower_edge() {
        let trigger = field(490., 330., 128., 34.);
        let room =
            PickerRoom::new(trigger, size(px(640.), px(420.)), px(8.), px(6.), None).unwrap();
        assert_eq!(
            room.attachment(px(40.)),
            (Anchor::TopLeft, point(px(490.), px(370.)))
        );
        let (anchor, at) = room.attachment(px(160.));
        assert_eq!(
            (anchor, at),
            (Anchor::BottomLeft, point(px(490.), px(324.)))
        );
        let panel = Bounds::from_anchor_and_size(anchor, at, size(room.width, px(160.)));
        assert_eq!(panel.bottom() + px(6.), trigger.top());
        assert!(panel.top() >= px(8.));
    }

    #[test]
    fn picker_caps_a_tall_list_to_the_larger_side_and_clamps_narrow_width() {
        let trigger = field(-22., 74., 320., 34.);
        let room =
            PickerRoom::new(trigger, size(px(204.), px(204.)), px(12.), px(6.), None).unwrap();
        assert_eq!(room.width, px(180.));
        assert_eq!(room.max_height(px(220.)), px(78.));
        let (anchor, at) = room.attachment(room.max_height(px(220.)));
        assert_eq!((anchor, at), (Anchor::TopLeft, point(px(12.), px(114.))));
        let panel =
            Bounds::from_anchor_and_size(anchor, at, size(room.width, room.max_height(px(220.))));
        assert_eq!(panel.right(), px(192.));
        assert_eq!(panel.bottom(), px(192.));
        assert!(
            PickerRoom::new(
                field(10., 300., 100., 34.),
                size(px(204.), px(204.)),
                px(12.),
                px(6.),
                None,
            )
            .is_none()
        );
    }

    #[test]
    fn pointer_dismissal_requires_a_fresh_anchor_and_does_not_consume_the_trigger() {
        let measured = PickerAnchor::default();
        assert!(!measured.outside_trigger(point(px(2.), px(2.))));
        measured.0.set(Some(field(200., 150., 120., 34.)));
        assert!(!measured.outside_trigger(point(px(210.), px(163.))));
        assert!(measured.outside_trigger(point(px(199.), px(163.))));
    }

    #[test]
    fn sound_menu_uses_its_own_width_and_flips_wholly_above_at_observed_viewport() {
        let trigger = field(688., 574., 144., 26.);
        let room = PickerRoom::new(
            trigger,
            size(px(1100.), px(720.)),
            px(8.),
            px(6.),
            Some(px(180.)),
        )
        .unwrap();
        let height = room.max_height(px(200.));
        assert_eq!(height, px(200.));
        let (side, at) = room.attachment(height);
        assert_eq!((side, at), (Anchor::BottomLeft, point(px(688.), px(568.))));
        let panel = Bounds::from_anchor_and_size(side, at, size(room.width, height));
        assert_eq!(panel.size.width, px(180.));
        assert_eq!(panel.bottom() + px(6.), trigger.top());
        assert!(panel.top() >= px(8.));
        assert!(!panel.intersects(&trigger));
    }

    #[test]
    fn sound_menu_prefers_below_and_scrolls_without_covering_in_short_viewports() {
        let trigger = field(100., 120., 130., 26.);
        let tall = PickerRoom::new(
            trigger,
            size(px(420.), px(410.)),
            px(8.),
            px(6.),
            Some(px(180.)),
        )
        .unwrap();
        assert_eq!(
            tall.attachment(tall.max_height(px(200.))),
            (Anchor::TopLeft, point(px(100.), px(152.)))
        );
        let short = PickerRoom::new(
            trigger,
            size(px(420.), px(210.)),
            px(8.),
            px(6.),
            Some(px(180.)),
        )
        .unwrap();
        let height = short.max_height(px(200.));
        assert_eq!(height, px(106.));
        let (side, at) = short.attachment(height);
        let panel = Bounds::from_anchor_and_size(side, at, size(short.width, height));
        assert_eq!(side, Anchor::BottomLeft);
        assert_eq!(panel.top(), px(8.));
        assert_eq!(panel.bottom() + px(6.), trigger.top());
        assert!(!panel.intersects(&trigger));
    }
}

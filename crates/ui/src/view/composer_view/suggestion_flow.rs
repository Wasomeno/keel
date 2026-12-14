//! Native wrapping with an atomic shortcut after the recommendation.

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, Pixels, Point, SharedString, Size, Style, TextAlign,
    TextRun, Window, WrappedLine, auto, div, font, point, prelude::*, px, relative, size,
};

use crate::style::{CAPTION, READING, SANS, zpx};

const BADGE_GAP: f32 = 6.;
pub(super) const BADGE_PADDING: f32 = 6.;

pub(super) struct SuggestionBadge {
    pub width: Pixels,
    pub height: Pixels,
    pub child: AnyElement,
}

impl SuggestionBadge {
    pub fn measure(label: &str, window: &Window) -> Pixels {
        window
            .text_system()
            .shape_line(
                label.to_owned().into(),
                zpx(CAPTION.size),
                &[text_run(label.len(), gpui::black())],
                None,
            )
            .width
            .ceil()
            + 2. * zpx(BADGE_PADDING)
    }
}

#[derive(Clone)]
struct SuggestionText {
    text: SharedString,
    color: Hsla,
    badge_width: Option<Pixels>,
}

pub(super) struct SuggestionFlow {
    text: SuggestionText,
    input: AnyElement,
    badge: Option<SuggestionBadge>,
}

impl SuggestionFlow {
    pub fn new(
        text: String,
        color: Hsla,
        input: impl IntoElement,
        badge: Option<SuggestionBadge>,
    ) -> Self {
        Self {
            text: SuggestionText {
                text: text.trim_end().to_owned().into(),
                color,
                badge_width: badge.as_ref().map(|b| b.width),
            },
            input: div().size_full().child(input).into_any_element(),
            badge,
        }
    }
}

fn text_run(len: usize, color: Hsla) -> TextRun {
    TextRun {
        len,
        font: font(SANS),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

pub(super) struct SuggestionLayout {
    lines: Vec<WrappedLine>,
    size: Size<Pixels>,
    line_height: Pixels,
    badge: Option<Point<Pixels>>,
}

impl SuggestionText {
    fn layout(&self, width: Option<Pixels>, window: &Window) -> SuggestionLayout {
        let line_height = zpx(READING.line);
        let lines: Vec<_> = window
            .text_system()
            .shape_text(
                self.text.clone(),
                zpx(READING.size),
                &[text_run(self.text.len(), self.color)],
                width.map(|w| w.max(px(1.))),
                None,
            )
            .unwrap_or_default()
            .into_iter()
            .collect();
        let mut height = px(0.);
        let mut natural_width = px(0.);
        let mut end = Point::default();
        for line in &lines {
            let line_size = line.size(line_height);
            let wrap_x = line.wrap_boundaries.last().map_or(px(0.), |boundary| {
                line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix]
                    .position
                    .x
            });
            // The last physical line may be shorter than the wrapped block.
            end = point(
                (line.unwrapped_layout.width - wrap_x).max(px(0.)),
                height + line_size.height - line_height,
            );
            natural_width = natural_width.max(line_size.width);
            height += line_size.height;
        }
        let badge = self.badge_width.map(|badge_width| {
            let origin = badge_origin(end, width, badge_width, zpx(BADGE_GAP), line_height);
            natural_width = natural_width.max(origin.x + badge_width);
            height = height.max(origin.y + line_height);
            origin
        });
        SuggestionLayout {
            lines,
            size: size(width.unwrap_or(natural_width), height.max(line_height)),
            line_height,
            badge,
        }
    }
}

fn badge_origin(
    end: Point<Pixels>,
    width: Option<Pixels>,
    badge: Pixels,
    gap: Pixels,
    line_height: Pixels,
) -> Point<Pixels> {
    let x = end.x + if end.x > px(0.) { gap } else { px(0.) };
    if end.x > px(0.) && width.is_some_and(|width| x + badge > width) {
        point(px(0.), end.y + line_height)
    } else {
        point(x, end.y)
    }
}

impl IntoElement for SuggestionFlow {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for SuggestionFlow {
    type RequestLayoutState = ();
    type PrepaintState = SuggestionLayout;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let text = self.text.clone();
        let style = Style {
            size: size(relative(1.).into(), auto()),
            ..Style::default()
        };
        (
            window.request_measured_layout(style, move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    AvailableSpace::MinContent => Some(px(1.)),
                    AvailableSpace::MaxContent => None,
                });
                text.layout(width, window).size
            }),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> SuggestionLayout {
        let layout = self.text.layout(Some(bounds.size.width), window);
        // Keep the real empty textarea over the ghost. The shortcut comes
        // last so its own hit target is above the input.
        self.input.prepaint_as_root(
            bounds.origin,
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::Definite(bounds.size.height),
            ),
            window,
            cx,
        );
        if let (Some(badge), Some(mut origin)) = (&mut self.badge, layout.badge) {
            origin.y += (layout.line_height - badge.height) / 2.;
            badge.child.prepaint_as_root(
                bounds.origin + origin,
                size(
                    AvailableSpace::Definite(badge.width.min(bounds.size.width)),
                    AvailableSpace::Definite(badge.height),
                ),
                window,
                cx,
            );
        }
        layout
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        layout: &mut SuggestionLayout,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut origin = bounds.origin;
        for line in &layout.lines {
            let _ = line.paint(
                origin,
                layout.line_height,
                TextAlign::Left,
                Some(bounds),
                window,
                cx,
            );
            origin.y += line.size(layout.line_height).height;
        }
        self.input.paint(window, cx);
        if let Some(badge) = &mut self.badge {
            badge.child.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_follows_the_last_wrapped_line_when_there_is_room() {
        assert_eq!(
            badge_origin(
                point(px(67.), px(44.)),
                Some(px(120.)),
                px(47.),
                px(6.),
                px(22.)
            ),
            point(px(73.), px(44.)),
        );
    }

    #[test]
    fn the_whole_configurable_badge_wraps_if_it_does_not_fit() {
        assert_eq!(
            badge_origin(
                point(px(67.), px(44.)),
                Some(px(120.)),
                px(48.),
                px(6.),
                px(22.)
            ),
            point(px(0.), px(66.)),
        );
        assert_eq!(
            badge_origin(
                point(px(0.), px(0.)),
                Some(px(40.)),
                px(70.),
                px(6.),
                px(22.)
            ),
            point(px(0.), px(0.)),
            "a wide badge on an empty line does not add a blank row",
        );
    }
}

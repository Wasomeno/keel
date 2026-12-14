//! Canvas tools and gesture geometry. Only a completed gesture changes the document.
use super::model::Kind;
use super::viewport::{Camera, Point, Rect};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CanvasTool {
    #[default]
    Move,
    Frame,
    Rectangle,
    Text,
    Hand,
}

impl CanvasTool {
    pub(super) const ALL: [Self; 5] = [
        Self::Move,
        Self::Frame,
        Self::Rectangle,
        Self::Text,
        Self::Hand,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Move => "Move",
            Self::Frame => "Frame",
            Self::Rectangle => "Rectangle",
            Self::Text => "Text",
            Self::Hand => "Hand",
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Move => "V",
            Self::Frame => "F",
            Self::Rectangle => "R",
            Self::Text => "T",
            Self::Hand => "H",
        }
    }

    pub(super) fn for_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|tool| tool.key().eq_ignore_ascii_case(key))
    }

    pub(super) fn drawing(self) -> Option<Kind> {
        match self {
            Self::Frame => Some(Kind::Frame),
            Self::Rectangle => Some(Kind::Rect),
            Self::Text => Some(Kind::Text),
            Self::Move | Self::Hand => None,
        }
    }

    pub(super) fn draw_rect(
        self,
        camera: Camera,
        start: Point,
        end: Point,
        square: bool,
        centered: bool,
    ) -> Rect {
        let origin = camera.screen_to_world(start);
        if !past_drag_threshold(start, end) {
            let (w, h) = match self {
                Self::Frame => (320., 240.),
                Self::Rectangle => (100., 100.),
                Self::Text => (180., 30.),
                Self::Move | Self::Hand => (1., 1.),
            };
            return Rect::new(origin.x, origin.y, w, h);
        }
        let end = camera.screen_to_world(end);
        let (mut dx, mut dy) = (end.x - origin.x, end.y - origin.y);
        if square && self != Self::Text {
            let side = dx.abs().max(dy.abs());
            dx = side.copysign(dx);
            dy = side.copysign(dy);
        }
        if centered && self != Self::Text {
            let (w, h) = ((2. * dx.abs()).max(1.), (2. * dy.abs()).max(1.));
            Rect::new(origin.x - w / 2., origin.y - h / 2., w, h)
        } else {
            Rect::new(
                origin.x.min(origin.x + dx),
                origin.y.min(origin.y + dy),
                dx.abs().max(1.),
                // A horizontal drag in the Text tool still creates a legible line.
                dy.abs().max(if self == Self::Text { 30. } else { 1. }),
            )
        }
    }
}

pub(super) fn past_drag_threshold(start: Point, end: Point) -> bool {
    (start.x - end.x).abs().max((start.y - end.y).abs()) >= 3.
}

pub(super) fn marquee_rect(camera: Camera, start: Point, end: Point) -> Rect {
    let a = camera.screen_to_world(start);
    let b = camera.screen_to_world(end);
    Rect::new(
        a.x.min(b.x),
        a.y.min(b.y),
        (a.x - b.x).abs().max(1.),
        (a.y - b.y).abs().max(1.),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_reverses_direction_in_world_coordinates() {
        let camera = Camera {
            zoom: 2.,
            pan: Point::new(10., 20.),
        };
        assert_eq!(
            CanvasTool::Frame.draw_rect(
                camera,
                Point::new(50., 80.),
                Point::new(30., 40.),
                false,
                false
            ),
            Rect::new(10., 10., 10., 20.),
        );
    }

    #[test]
    fn square_and_center_modifiers_compose() {
        assert_eq!(
            CanvasTool::Rectangle.draw_rect(
                Camera::default(),
                Point::new(40., 40.),
                Point::new(50., 20.),
                true,
                true
            ),
            Rect::new(20., 20., 40., 40.),
        );
    }

    #[test]
    fn clicking_in_text_mode_creates_one_line_at_the_clicked_point() {
        assert_eq!(
            CanvasTool::Text.draw_rect(
                Camera::default(),
                Point::new(98., 76.),
                Point::new(99., 75.),
                false,
                false
            ),
            Rect::new(98., 76., 180., 30.),
        );
    }
}

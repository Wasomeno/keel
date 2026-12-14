//! Parent-relative constraints for free layout. The layer's authored local
//! geometry stays at its reference parent size; rendering is a projection,
//! not a series of document edits while the parent is resized.

use serde::{Deserialize, Serialize};

const MAX_GEOMETRY: f64 = 100_000_000.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisConstraint {
    /// Keep the leading edge at the same distance from the parent's start.
    #[default]
    Start,
    /// Keep the trailing edge at the same distance from the parent's end.
    End,
    /// Keep the same offset from the parent's center.
    Center,
    /// Follow both edges, growing and shrinking the child's size.
    Stretch,
    /// Keep position and size as proportions of the parent.
    Scale,
}

impl AxisConstraint {
    pub const ALL: [Self; 5] = [
        Self::Start,
        Self::End,
        Self::Center,
        Self::Stretch,
        Self::Scale,
    ];

    pub const fn label(self, horizontal: bool) -> &'static str {
        match (self, horizontal) {
            (Self::Start, true) => "Left",
            (Self::Start, false) => "Top",
            (Self::End, true) => "Right",
            (Self::End, false) => "Bottom",
            (Self::Stretch, true) => "Left and right",
            (Self::Stretch, false) => "Top and bottom",
            (Self::Center, _) => "Center",
            (Self::Scale, _) => "Scale",
        }
    }

    pub const fn changes_size(self) -> bool {
        matches!(self, Self::Stretch | Self::Scale)
    }

    fn reference(self, live_parent_size: f32) -> Option<f32> {
        (self != Self::Start && valid_extent(live_parent_size)).then_some(live_parent_size)
    }

    fn resolve(
        self,
        origin: f32,
        size: f32,
        parent_size: f32,
        reference: Option<f32>,
    ) -> (f32, f32) {
        let origin = if origin.is_finite() { origin } else { 0. };
        let size = if size.is_finite() && size > 0. {
            size
        } else {
            1.
        };
        let Some(reference) = reference.filter(|reference| valid_extent(*reference)) else {
            return (origin, size);
        };
        if self == Self::Start || parent_size == reference || !valid_extent(parent_size) {
            // In particular, old/default documents never reflow just by loading.
            return (origin, size);
        }
        let parent_size = f64::from(parent_size);
        let reference = f64::from(reference);
        let origin = f64::from(origin);
        let size = f64::from(size);
        let delta = parent_size - reference;
        let ratio = parent_size / reference;
        let (origin, projected_size) = match self {
            Self::Start => (origin, size),
            Self::End => (origin + delta, size),
            Self::Center => (origin + delta * 0.5, size),
            Self::Stretch => (origin, size + delta),
            Self::Scale => (origin * ratio, size * ratio),
        };
        // Use f64 intermediates even with unusually small imported references.
        // Never turn a collapsed stretch into an inverted rectangle.
        let size = if self.changes_size() {
            projected_size.clamp(size.min(1.), MAX_GEOMETRY)
        } else {
            size
        };
        (
            origin.clamp(-MAX_GEOMETRY, MAX_GEOMETRY) as f32,
            size as f32,
        )
    }
}

/// References are optional to allow old documents and unanchored axes.
/// A missing reference resolves to the authored geometry until that axis is
/// deliberately anchored. Start constraints do not need a reference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Constraints {
    pub horizontal: AxisConstraint,
    pub vertical: AxisConstraint,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_height: Option<f32>,
}

impl Constraints {
    pub fn resolve_x(self, origin: f32, size: f32, parent_width: f32) -> (f32, f32) {
        self.horizontal
            .resolve(origin, size, parent_width, self.reference_width)
    }

    pub fn resolve_y(self, origin: f32, size: f32, parent_height: f32) -> (f32, f32) {
        self.vertical
            .resolve(origin, size, parent_height, self.reference_height)
    }

    /// Pair this with authoring the child's current local x/width.
    pub fn rebase_x(&mut self, live_parent_width: f32) {
        self.reference_width = self.horizontal.reference(live_parent_width);
    }

    /// Pair this with authoring the child's current local y/height.
    pub fn rebase_y(&mut self, live_parent_height: f32) {
        self.reference_height = self.vertical.reference(live_parent_height);
    }

    pub fn valid(self) -> bool {
        self.reference_width.is_none_or(valid_extent)
            && self.reference_height.is_none_or(valid_extent)
    }
}

fn valid_extent(size: f32) -> bool {
    size.is_finite() && size > 0. && f64::from(size) <= MAX_GEOMETRY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_or_default_constraints_leave_authored_geometry_alone() {
        let empty: Constraints = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, Constraints::default());
        assert_eq!(empty.resolve_x(-22., 0.5, 800.), (-22., 0.5));
        let old: Constraints = serde_json::from_str(r#"{"horizontal":"end"}"#).unwrap();
        assert_eq!(old.resolve_x(25., 50., 500.), (25., 50.));
    }

    #[test]
    fn all_modes_project_from_the_reference_parent() {
        for (mode, expected) in [
            (AxisConstraint::Start, (20., 40.)),
            (AxisConstraint::End, (120., 40.)),
            (AxisConstraint::Center, (70., 40.)),
            (AxisConstraint::Stretch, (20., 140.)),
            (AxisConstraint::Scale, (30., 60.)),
        ] {
            let mut c = Constraints {
                horizontal: mode,
                ..Constraints::default()
            };
            c.rebase_x(200.);
            assert_eq!(c.resolve_x(20., 40., 300.), expected);
            assert_eq!(c.resolve_x(20., 40., 200.), (20., 40.));
            assert_eq!(c.resolve_y(20., 40., 300.), (20., 40.));
        }
    }

    #[test]
    fn shrinking_through_the_minimum_and_growing_back_does_not_drift() {
        let mut c = Constraints {
            horizontal: AxisConstraint::Stretch,
            ..Constraints::default()
        };
        c.rebase_x(200.);
        let authored = (10., 20.);
        for _ in 0..20 {
            assert_eq!(c.resolve_x(authored.0, authored.1, 40.), (10., 1.));
            assert_eq!(c.resolve_x(authored.0, authored.1, 200.), authored);
            assert_eq!(c.resolve_x(authored.0, authored.1, 400.), (10., 220.));
        }
    }

    #[test]
    fn rebasing_a_moved_layer_keeps_its_new_margin() {
        let mut c = Constraints {
            vertical: AxisConstraint::End,
            ..Constraints::default()
        };
        c.rebase_y(200.);
        assert_eq!(c.resolve_y(30., 40., 250.), (80., 40.));
        c.rebase_y(250.);
        assert_eq!(c.resolve_y(70., 40., 250.), (70., 40.));
        assert_eq!(c.resolve_y(70., 40., 275.), (95., 40.));
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Constraints>(&json).unwrap(), c);
    }

    #[test]
    fn invalid_references_are_rejected_and_subnormal_scale_stays_finite() {
        let mut c = Constraints {
            horizontal: AxisConstraint::Scale,
            reference_width: Some(f32::NAN),
            ..Constraints::default()
        };
        assert!(!c.valid());
        assert_eq!(c.resolve_x(-20., 40., 500.), (-20., 40.));
        c.rebase_x(f32::from_bits(1));
        assert!(c.valid());
        assert_eq!(
            c.resolve_x(-20., 40., 100_000_000.),
            (-100_000_000., 100_000_000.)
        );
        c.rebase_x(f32::INFINITY);
        assert!(c.valid());
        assert_eq!(c.reference_width, None);
    }
}

#[cfg(test)]
mod document_tests {
    use super::super::model::{Document, Kind, Layout, Rect};
    use super::*;

    #[test]
    fn a_resized_frame_stretches_its_header_and_pins_its_button() {
        let mut doc = Document::default();
        let frame = doc.add(Kind::Frame, None, Rect::new(20., 40., 300., 160.));
        let header = doc.add(Kind::Rect, Some(frame), Rect::new(16., 12., 268., 40.));
        let button = doc.add(Kind::Rect, Some(frame), Rect::new(220., 100., 64., 28.));
        assert!(doc.set_axis_constraint(header, true, AxisConstraint::Stretch));
        assert!(doc.set_axis_constraint(button, true, AxisConstraint::End));
        let original = doc.clone();
        doc.set_world_rect(frame, Rect::new(20., 40., 230., 160.));
        assert_eq!(doc.world_rect(header), Some(Rect::new(36., 52., 198., 40.)));
        assert_eq!(
            doc.world_rect(button),
            Some(Rect::new(170., 140., 64., 28.))
        );
        doc.set_world_rect(frame, Rect::new(20., 40., 300., 160.));
        assert_eq!(doc, original);
    }

    #[test]
    fn resize_then_move_rebases_stretch_and_keeps_current_width() {
        let mut doc = Document::default();
        let parent = doc.add(Kind::Frame, None, Rect::new(10., 10., 200., 200.));
        let child = doc.add(Kind::Rect, Some(parent), Rect::new(20., 25., 100., 50.));
        doc.set_axis_constraint(child, true, AxisConstraint::Stretch);
        doc.set_world_rect(parent, Rect::new(10., 10., 260., 200.));
        doc.set_world_rect(child, Rect::new(40., 35., 160., 50.));
        assert_eq!(doc.world_rect(child).unwrap().w, 160.);
        doc.set_world_rect(parent, Rect::new(10., 10., 300., 200.));
        assert_eq!(doc.world_rect(child), Some(Rect::new(40., 35., 200., 50.)));
    }

    #[test]
    fn switch_to_stack_and_back_rebases_child_without_a_jump() {
        let mut doc = Document::default();
        let parent = doc.add(Kind::Frame, None, Rect::new(0., 0., 200., 180.));
        let child = doc.add(Kind::Rect, Some(parent), Rect::new(40., 30., 110., 20.));
        assert!(doc.set_axis_constraint(child, true, AxisConstraint::End));
        doc.set_world_rect(parent, Rect::new(0., 0., 300., 180.));
        doc.set_layout(parent, Layout::Vertical);
        let stacked = doc.world_rect(child).unwrap();
        doc.set_layout(parent, Layout::Free);
        assert_eq!(doc.world_rect(child), Some(stacked));
        doc.set_world_rect(parent, Rect::new(0., 0., 330., 180.));
        assert_eq!(doc.world_rect(child).unwrap().x, stacked.x + 30.);
    }

    #[test]
    fn constrained_child_respects_maximum_and_preserves_editable_clipboard_geometry() {
        let mut doc = Document::default();
        let source = doc.add(Kind::Frame, None, Rect::new(0., 0., 200., 180.));
        let destination = doc.add(Kind::Frame, None, Rect::new(500., 0., 400., 180.));
        let child = doc.add(Kind::Rect, Some(source), Rect::new(20., 30., 110., 20.));
        doc.node_mut(child).unwrap().max_width = Some(140.);
        doc.set_axis_constraint(child, true, AxisConstraint::Stretch);
        doc.set_world_rect(source, Rect::new(0., 0., 300., 180.));
        assert_eq!(doc.world_rect(child).unwrap().w, 140.);
        let json = doc.export_layers(&[child]).unwrap();
        let pasted = doc
            .paste_layers(&json, Some(destination), Some((540., 40.)))
            .unwrap()[0];
        assert_eq!(
            doc.world_rect(pasted),
            Some(Rect::new(540., 40., 140., 20.))
        );
        doc.set_world_rect(destination, Rect::new(500., 0., 380., 180.));
        assert_eq!(doc.world_rect(pasted).unwrap().w, 120.);
    }
}

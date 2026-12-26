//! A design-space camera and a small display list. Logical screen positions are relative
//! to the canvas, never the window, and never include the monitor's scale factor.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::{
    App, Bounds, BoxShadow, ContentMask, FontWeight, Hsla, InteractiveElement, Pixels, RenderImage,
    Styled, TextAlign, TextRun, TransformationMatrix, TruncateFrom, Window, fill, outline, point,
    px, quad, rgb, size, transparent_black,
};
use keel_theme::Tokens;

use crate::icons::Icon;
use crate::style::{SANS, c};

use super::appearance::{Appearance, ImageFit, TextAlignment, TextWeight};

const LABEL_HEIGHT: f32 = 18.;
const LABEL_GAP: f32 = 5.;
const LABEL_INSET: f32 = 5.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, p: Point) -> bool {
        self.w > 0.
            && self.h > 0.
            && p.x >= self.x
            && p.y >= self.y
            && p.x < self.x + self.w
            && p.y < self.y + self.h
    }

    fn outset(self, amount: f32) -> Self {
        Self::new(
            self.x - amount,
            self.y - amount,
            self.w + 2. * amount,
            self.h + 2. * amount,
        )
    }

    pub fn intersect(self, b: Self) -> Option<Self> {
        let x = self.x.max(b.x);
        let y = self.y.max(b.y);
        let w = (self.x + self.w).min(b.x + b.w) - x;
        let h = (self.y + self.h).min(b.y + b.h) - y;
        (w > 0. && h > 0.).then_some(Self::new(x, y, w, h))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub pan: Point,
    pub zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            pan: Point::default(),
            zoom: 1.,
        }
    }
}

impl Camera {
    pub const MIN_ZOOM: f32 = 0.01;
    pub const MAX_ZOOM: f32 = 16.;

    pub fn world_to_screen(self, p: Point) -> Point {
        Point::new(p.x * self.zoom + self.pan.x, p.y * self.zoom + self.pan.y)
    }

    pub fn screen_to_world(self, p: Point) -> Point {
        Point::new(
            (p.x - self.pan.x) / self.zoom,
            (p.y - self.pan.y) / self.zoom,
        )
    }

    pub fn screen_rect(self, r: Rect) -> Rect {
        let p = self.world_to_screen(Point::new(r.x, r.y));
        Rect::new(p.x, p.y, r.w * self.zoom, r.h * self.zoom)
    }

    pub fn pan_by(&mut self, delta: Point) {
        self.pan.x += delta.x;
        self.pan.y += delta.y;
    }

    pub fn zoom_at(&mut self, factor: f32, at: Point) {
        if factor <= 0. || !factor.is_finite() {
            return;
        }
        let zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        if self.zoom != zoom {
            let p = self.screen_to_world(at);
            self.zoom = zoom;
            self.pan = Point::new(at.x - p.x * zoom, at.y - p.y * zoom);
        }
    }

    /// Center the design in a viewport of the given width and height, with room for labels.
    pub fn fit(&mut self, world: Rect, viewport: Point) {
        if world.w <= 0. || world.h <= 0. || viewport.x <= 0. || viewport.y <= 0. {
            return;
        }
        let pad = 48_f32.min(0.18 * viewport.x.min(viewport.y));
        self.zoom = ((viewport.x - 2. * pad) / world.w)
            .min((viewport.y - 2. * pad) / world.h)
            .clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        self.pan = Point::new(
            viewport.x * 0.5 - (world.x + world.w * 0.5) * self.zoom,
            viewport.y * 0.5 - (world.y + world.h * 0.5) * self.zoom,
        );
    }
}

#[derive(Clone, Debug)]
pub struct RenderNode {
    pub id: u64,
    /// Resolved world-space bounds and intersection of clipping ancestors.
    pub rect: Rect,
    /// None means unrestricted. A zero-area clip means completely hidden.
    pub clip: Option<Rect>,
    /// 0xRRGGBB. Text uses this as ink rather than background.
    pub fill: u32,
    pub appearance: Appearance,
    pub depth: usize,
    pub clip_children: bool,
    pub kind: RenderKind,
}

#[derive(Clone, Debug)]
pub enum RenderKind {
    /// An empty label suppresses the title and artboard shadow on nested frames.
    Frame {
        label: String,
    },
    Rect,
    Text {
        text: String,
        font_size: f32,
    },
    Image {
        image: Option<Arc<RenderImage>>,
    },
}

impl RenderNode {
    fn label_bounds(&self, camera: Camera) -> Option<Rect> {
        let RenderKind::Frame { label } = &self.kind else {
            return None;
        };
        let r = camera.screen_rect(self.rect);
        if label.trim().is_empty() || r.w < 24. {
            return None;
        }
        // Titles are editor chrome: keep their hit area independent of the
        // design zoom, without contributing to the fit-to-view extent.
        let text_width: f32 = label
            .chars()
            .take(32)
            .map(|c| if c.is_ascii() { 7.5 } else { 12. })
            .sum();
        let width = (text_width + 2. * LABEL_INSET).min(220.).min(r.w);
        Some(Rect::new(
            r.x - LABEL_INSET,
            r.y - LABEL_HEIGHT - LABEL_GAP,
            width,
            LABEL_HEIGHT,
        ))
    }
}

/// Search back-to-front in exactly the order the canvas paints, respecting ancestor clips.
pub fn hit_test(nodes: &[RenderNode], camera: Camera, at: Point) -> Option<u64> {
    let world = camera.screen_to_world(at);
    nodes
        .iter()
        .rev()
        .find(|n| {
            n.clip.is_none_or(|clip| clip.contains(world))
                && (n.rect.contains(world)
                    || n.label_bounds(camera).is_some_and(|r| r.contains(at)))
        })
        .map(|n| n.id)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Handle {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

impl Handle {
    const ALL: [Self; 8] = [
        Self::Nw,
        Self::Ne,
        Self::Se,
        Self::Sw,
        Self::N,
        Self::E,
        Self::S,
        Self::W,
    ];

    fn anchor(self, r: Rect) -> Option<Point> {
        use Handle::*;
        // Hide redundant midpoints when they would obscure the corners.
        if (r.w < 28. && matches!(self, N | S)) || (r.h < 28. && matches!(self, W | E)) {
            return None;
        }
        let x = match self {
            Nw | W | Sw => 0.,
            N | S => 0.5,
            _ => 1.,
        };
        let y = match self {
            Nw | N | Ne => 0.,
            W | E => 0.5,
            _ => 1.,
        };
        Some(Point::new(r.x + x * r.w, r.y + y * r.h))
    }

    /// Compute from the original rectangle and total world-space movement, not the
    /// previous preview. Crossing the opposite edge cannot move the fixed anchor.
    pub fn resize(self, start: Rect, delta: Point) -> Rect {
        use Handle::*;
        let mut r = start;
        if matches!(self, Nw | W | Sw) {
            r.w = (start.w - delta.x).max(1.);
            r.x = start.x + start.w - r.w;
        } else if matches!(self, Ne | E | Se) {
            r.w = (start.w + delta.x).max(1.);
        }
        if matches!(self, Nw | N | Ne) {
            r.h = (start.h - delta.y).max(1.);
            r.y = start.y + start.h - r.h;
        } else if matches!(self, Sw | S | Se) {
            r.h = (start.h + delta.y).max(1.);
        }
        r
    }
    /// Modifier-aware resizing from the original world rectangle. Locking a
    /// side handle's aspect ratio expands the perpendicular axis around center.
    pub fn resize_modified(self, start: Rect, delta: Point, ratio: bool, center: bool) -> Rect {
        use Handle::*;
        if !ratio && !center {
            return self.resize(start, delta);
        }
        let x_axis = match self {
            Nw | W | Sw => -1.,
            Ne | E | Se => 1.,
            _ => 0.,
        };
        let y_axis = match self {
            Nw | N | Ne => -1.,
            Sw | S | Se => 1.,
            _ => 0.,
        };
        let multiplier = if center { 2. } else { 1. };
        let (mut w, mut h) = (
            (start.w + x_axis * delta.x * multiplier).max(1.),
            (start.h + y_axis * delta.y * multiplier).max(1.),
        );
        if ratio {
            let sx = w / start.w;
            let sy = h / start.h;
            let zoom = if x_axis != 0. && (y_axis == 0. || (sx - 1.).abs() >= (sy - 1.).abs()) {
                sx
            } else {
                sy
            }
            .max(1. / start.w.min(start.h));
            w = start.w * zoom;
            h = start.h * zoom;
        }
        let origin = |at, old, new, axis| {
            if center || axis == 0. {
                at + (old - new) / 2.
            } else if axis < 0. {
                at + old - new
            } else {
                at
            }
        };
        Rect::new(
            origin(start.x, start.w, w, x_axis),
            origin(start.y, start.h, h, y_axis),
            w,
            h,
        )
    }
}

pub fn hit_handle(rect: Rect, camera: Camera, at: Point) -> Option<Handle> {
    let r = camera.screen_rect(rect);
    Handle::ALL
        .into_iter()
        .filter_map(|h| {
            let p = h.anchor(r)?;
            let dx = (p.x - at.x).abs();
            let dy = (p.y - at.y).abs();
            (dx <= 6. && dy <= 6.).then_some((h, dx * dx + dy * dy))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(h, _)| h)
}

const SNAP_THRESHOLD: f32 = 5.;
const SNAP_PROXIMITY: f32 = 64.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuideAxis {
    /// A shared x coordinate (a vertical line).
    X,
    /// A shared y coordinate (a horizontal line).
    Y,
}

impl GuideAxis {
    const ALL: [Self; 2] = [Self::X, Self::Y];

    fn along(self, r: Rect) -> (f32, f32) {
        match self {
            Self::X => (r.x, r.w),
            Self::Y => (r.y, r.h),
        }
    }

    fn across(self, r: Rect) -> (f32, f32) {
        match self {
            Self::X => (r.y, r.h),
            Self::Y => (r.x, r.w),
        }
    }

    fn camera_offset(self, camera: Camera) -> f32 {
        match self {
            Self::X => camera.pan.x,
            Self::Y => camera.pan.y,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub axis: GuideAxis,
    /// Aligned coordinate in design units along the guide's axis.
    pub at: f32,
    /// Span in design units on the perpendicular axis.
    pub start: f32,
    pub end: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoveSnap {
    pub rect: Rect,
    /// At most one guide per axis, X then Y.
    pub guides: [Option<Guide>; 2],
}

#[derive(Clone, Copy)]
struct SnapMatch {
    delta: f32,
    gap: f32,
    rank: u8,
    at: f32,
    start: f32,
    end: f32,
}

impl SnapMatch {
    fn sorts_before(self, other: Self) -> bool {
        self.delta
            .abs()
            .total_cmp(&other.delta.abs())
            .then(self.gap.total_cmp(&other.gap))
            .then(self.rank.cmp(&other.rank))
            .then(self.at.total_cmp(&other.at))
            .then(self.start.total_cmp(&other.start))
            .then(self.end.total_cmp(&other.end))
            .then(self.delta.total_cmp(&other.delta))
            .is_lt()
    }
}

fn finite_rect(r: Rect) -> bool {
    r.w > 0.
        && r.h > 0.
        && [r.x, r.y, r.w, r.h, r.x + r.w, r.y + r.h]
            .into_iter()
            .all(f32::is_finite)
}

/// Resolve edge and center alignments for a move without feeding a previously
/// snapped result back into the next pointer event. The caller supplies only
/// eligible stationary siblings. Rectangles are in world units except for
/// the viewport, which is in canvas-local screen pixels.
pub fn snap_move(proposed: Rect, candidates: &[Rect], camera: Camera, viewport: Rect) -> MoveSnap {
    let unchanged = MoveSnap {
        rect: proposed,
        guides: [None; 2],
    };
    if !finite_rect(proposed)
        || !finite_rect(viewport)
        || !camera.zoom.is_finite()
        || camera.zoom <= 0.
        || !camera.pan.x.is_finite()
        || !camera.pan.y.is_finite()
    {
        return unchanged;
    }
    let Some(mover_visible) = viewport.intersect(camera.screen_rect(proposed)) else {
        return unchanged;
    };
    let mut matches: [Option<SnapMatch>; 2] = [None; 2];
    for candidate in candidates.iter().copied().filter(|r| finite_rect(*r)) {
        let Some(target_visible) = viewport.intersect(camera.screen_rect(candidate)) else {
            continue;
        };
        for (i, axis) in GuideAxis::ALL.into_iter().enumerate() {
            let (m_min, m_len) = axis.across(mover_visible);
            let (t_min, t_len) = axis.across(target_visible);
            let gap = (m_min - t_min - t_len).max(t_min - m_min - m_len).max(0.);
            if gap > SNAP_PROXIMITY {
                continue;
            }
            let (m, ml) = axis.along(proposed);
            let (t, tl) = axis.along(candidate);
            let (view_at, view_len) = axis.along(viewport);
            let (start, len) = axis.across(candidate);
            let moving = [m, m + ml * 0.5, m + ml];
            let target = [t, t + tl * 0.5, t + tl];
            // Corresponding edges, centers, then opposite edges (abutment).
            // A center never competes with a target edge.
            for (from, to, rank) in [(0, 0, 0), (2, 2, 0), (1, 1, 1), (0, 2, 2), (2, 0, 2)] {
                let at = target[to];
                let at_px = at * camera.zoom + axis.camera_offset(camera);
                if at_px < view_at || at_px > view_at + view_len {
                    continue;
                }
                let delta = at - moving[from];
                if delta.abs() * camera.zoom > SNAP_THRESHOLD {
                    continue;
                }
                let found = SnapMatch {
                    delta,
                    gap,
                    rank,
                    at,
                    start,
                    end: start + len,
                };
                if matches[i].is_none_or(|old| found.sorts_before(old)) {
                    matches[i] = Some(found);
                }
            }
        }
    }
    let mut rect = proposed;
    rect.x += matches[0].map_or(0., |m| m.delta);
    rect.y += matches[1].map_or(0., |m| m.delta);
    let guides = std::array::from_fn(|i| {
        let m = matches[i]?;
        let axis = GuideAxis::ALL[i];
        let (start, len) = axis.across(rect);
        Some(Guide {
            axis,
            at: m.at,
            start: m.start.min(start),
            end: m.end.max(start + len),
        })
    });
    MoveSnap { rect, guides }
}

/// Draw interaction-only alignment chrome above the design and selection.
/// The one-device-pixel marker does not change thickness with canvas zoom.
pub fn paint_guides(
    bounds: Bounds<Pixels>,
    camera: Camera,
    guides: &[Option<Guide>; 2],
    tokens: Tokens,
    window: &mut Window,
) {
    if guides.iter().all(Option::is_none) {
        return;
    }
    let color = c(tokens.danger).opacity(0.86);
    let hairline = px(1. / window.scale_factor());
    let overhang = px(5.);
    let cap = px(3.);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for guide in guides.iter().flatten() {
            match guide.axis {
                GuideAxis::X => {
                    let x = window.pixel_snap(
                        bounds.left() + px(camera.world_to_screen(Point::new(guide.at, 0.)).x),
                    );
                    let y0 = window.pixel_snap(
                        bounds.top() + px(camera.world_to_screen(Point::new(0., guide.start)).y)
                            - overhang,
                    );
                    let y1 = window.pixel_snap(
                        bounds.top()
                            + px(camera.world_to_screen(Point::new(0., guide.end)).y)
                            + overhang,
                    );
                    window.paint_quad(fill(
                        Bounds::new(point(x, y0), size(hairline, y1 - y0 + hairline)),
                        color,
                    ));
                    for y in [y0, y1] {
                        window.paint_quad(fill(
                            Bounds::new(point(x - cap, y), size(cap * 2. + hairline, hairline)),
                            color,
                        ));
                    }
                }
                GuideAxis::Y => {
                    let y = window.pixel_snap(
                        bounds.top() + px(camera.world_to_screen(Point::new(0., guide.at)).y),
                    );
                    let x0 = window.pixel_snap(
                        bounds.left() + px(camera.world_to_screen(Point::new(guide.start, 0.)).x)
                            - overhang,
                    );
                    let x1 = window.pixel_snap(
                        bounds.left()
                            + px(camera.world_to_screen(Point::new(guide.end, 0.)).x)
                            + overhang,
                    );
                    window.paint_quad(fill(
                        Bounds::new(point(x0, y), size(x1 - x0 + hairline, hairline)),
                        color,
                    ));
                    for x in [x0, x1] {
                        window.paint_quad(fill(
                            Bounds::new(point(x, y - cap), size(hairline, cap * 2. + hairline)),
                            color,
                        ));
                    }
                }
            }
        }
    });
}

fn bounds_at(origin: gpui::Point<Pixels>, r: Rect) -> Bounds<Pixels> {
    Bounds::new(origin + point(px(r.x), px(r.y)), size(px(r.w), px(r.h)))
}

pub(super) fn image_fit_rect(
    frame: Rect,
    source_w: f32,
    source_h: f32,
    ap: Appearance,
) -> Option<Rect> {
    if !finite_rect(frame)
        || !source_w.is_finite()
        || !source_h.is_finite()
        || source_w <= 0.
        || source_h <= 0.
    {
        return None;
    }
    let sx = frame.w / source_w;
    let sy = frame.h / source_h;
    let (w, h, fx, fy) = match ap.image_fit {
        ImageFit::Cover => {
            let scale = sx.max(sy);
            (
                (source_w * scale).max(frame.w),
                (source_h * scale).max(frame.h),
                ap.focal_x,
                ap.focal_y,
            )
        }
        ImageFit::Contain => {
            let scale = sx.min(sy);
            (
                (source_w * scale).min(frame.w),
                (source_h * scale).min(frame.h),
                0.5,
                0.5,
            )
        }
    };
    Some(Rect::new(
        frame.x + (frame.w - w) * fx.clamp(0., 1.),
        frame.y + (frame.h - h) * fy.clamp(0., 1.),
        w,
        h,
    ))
}

// Interleaved half-step lines fade directly with zoom. At a grid octave
// boundary, the lines that remain double density rather than flash.
fn grid_step_and_fade(zoom: f32) -> (f32, f32) {
    let level = (24. / zoom).log2();
    let octave = level.floor();
    let minor_step = zoom * 2_f32.powf(octave);
    (minor_step * 2., 1. - (level - octave))
}

fn grid(bounds: Bounds<Pixels>, camera: Camera, t: Tokens, window: &mut Window) {
    let (step, fine_alpha) = grid_step_and_fade(camera.zoom);
    let weight = c(t.border).opacity(0.65);
    // Snap the leading edge before adding a single device-pixel hairline.
    let hairline = px(1. / window.scale_factor());
    for (offset, color) in [(0., weight), (step * 0.5, weight.opacity(fine_alpha))] {
        if offset > 0. && fine_alpha <= 0.01 {
            continue;
        }
        let mut x = px((camera.pan.x + offset).rem_euclid(step)) + bounds.left();
        while x < bounds.right() {
            let origin = point(window.pixel_snap(x), bounds.top());
            window.paint_quad(fill(
                Bounds::new(origin, size(hairline, bounds.size.height)),
                color,
            ));
            x += px(step);
        }
        let mut y = px((camera.pan.y + offset).rem_euclid(step)) + bounds.top();
        while y < bounds.bottom() {
            let origin = point(bounds.left(), window.pixel_snap(y));
            window.paint_quad(fill(
                Bounds::new(origin, size(bounds.size.width, hairline)),
                color,
            ));
            y += px(step);
        }
    }
}

/// Use GPUI's public paint scope so opacity applies to glyphs and native
/// image sprites, without baking copies of source bitmaps.
fn with_visual_scope(
    rect: Bounds<Pixels>,
    opacity: f32,
    clip_radius: Option<Pixels>,
    window: &mut Window,
    cx: &mut App,
    draw: impl FnOnce(&mut Window, &mut App),
) {
    if opacity <= 0. {
        return;
    }
    if opacity >= 1. && clip_radius.is_none() {
        draw(window, cx);
        return;
    }
    let mut scope = gpui::div().opacity(opacity);
    if let Some(radius) = clip_radius {
        scope = scope.rounded(radius).overflow_hidden();
    }
    // This scope only paints geometry. It registers no hitbox or listeners.
    scope
        .interactivity()
        .paint(None, None, rect, None, window, cx, |_, window, cx| {
            draw(window, cx)
        });
}

struct CanvasArt<'a> {
    origin: gpui::Point<Pixels>,
    viewport: Rect,
    camera: Camera,
    selected: Option<u64>,
    extras: &'a BTreeSet<u64>,
    tokens: Tokens,
}

impl CanvasArt<'_> {
    fn paint_nodes(&self, nodes: &[RenderNode], limit: usize, window: &mut Window, cx: &mut App) {
        let mut i = 0;
        while let Some(node) = nodes.get(i) {
            let r = self.camera.screen_rect(node.rect);
            self.paint_node(node, r, window, cx);

            // Paint styled frames around their contiguous depth-first subtree.
            // Ordinary frames require no extra scope, preserving the flat fast path.
            let radius = self.radius(node, r);
            let clip_radius = (node.clip_children && radius > Pixels::ZERO).then_some(radius);
            let subtree_clipped = (node.clip_children && r.intersect(self.viewport).is_none())
                || node.clip.is_some_and(|clip| {
                    self.camera
                        .screen_rect(clip)
                        .intersect(self.viewport)
                        .is_none()
                });
            if !subtree_clipped
                && (limit == 0 || (node.appearance.opacity == 1. && clip_radius.is_none()))
            {
                i += 1;
                continue;
            }
            let subtree_len = nodes[i + 1..]
                .iter()
                .take_while(|child| child.depth > node.depth)
                .count();
            let next = i + 1 + subtree_len;
            if !subtree_clipped && subtree_len > 0 {
                let bounds = bounds_at(self.origin, r);
                with_visual_scope(
                    bounds,
                    node.appearance.opacity,
                    clip_radius,
                    window,
                    cx,
                    |window, cx| {
                        self.paint_nodes(&nodes[i + 1..next], limit - 1, window, cx);
                    },
                );
            }
            i = next;
        }
    }

    fn radius(&self, node: &RenderNode, r: Rect) -> Pixels {
        px((node.appearance.radius * self.camera.zoom)
            .min(r.w.min(r.h) * 0.5)
            .max(0.))
    }

    fn paint_node(&self, node: &RenderNode, r: Rect, window: &mut Window, cx: &mut App) {
        let at = |r| bounds_at(self.origin, r);
        let Some(clip) = node.clip.map_or(Some(self.viewport), |clip| {
            self.viewport.intersect(self.camera.screen_rect(clip))
        }) else {
            return;
        };
        let label = node
            .label_bounds(self.camera)
            .and_then(|title| title.intersect(clip).map(|_| title));
        let visible = r.intersect(clip).is_some();
        if !visible && label.is_none() {
            return;
        }
        window.with_content_mask(Some(ContentMask { bounds: at(clip) }), |window| {
            if let (RenderKind::Frame { label: name }, Some(title)) = (&node.kind, label) {
                let selected = self.selected == Some(node.id) || self.extras.contains(&node.id);
                draw_frame_label(at(title), name, selected, self.tokens, window, cx);
            }
            if !visible {
                return;
            }
            let rect = at(r);
            let radius = self.radius(node, r);
            let color: Hsla = rgb(node.fill).into();
            let draw = |window: &mut Window, cx: &mut App| {
                let stroke =
                    node.appearance
                        .stroke
                        .map_or((px(0.), transparent_black()), |stroke| {
                            (
                                px((stroke.width * self.camera.zoom).min(r.w.min(r.h) * 0.5)),
                                rgb(stroke.color).into(),
                            )
                        });
                match &node.kind {
                    RenderKind::Frame { label } => {
                        if !label.is_empty() {
                            let shadow = BoxShadow::new(px(0.), px(2.), c(self.tokens.shadow))
                                .blur_radius(px(7.));
                            window.paint_drop_shadows(rect, radius.into(), &[shadow]);
                        }
                        window.paint_quad(quad(
                            rect,
                            radius,
                            color,
                            stroke.0,
                            stroke.1,
                            Default::default(),
                        ));
                    }
                    RenderKind::Rect => {
                        window.paint_quad(quad(
                            rect,
                            radius,
                            color,
                            stroke.0,
                            stroke.1,
                            Default::default(),
                        ));
                    }
                    RenderKind::Text { text, font_size } => {
                        draw_text(
                            rect,
                            text,
                            *font_size * self.camera.zoom,
                            color,
                            node.appearance,
                            window,
                            cx,
                        );
                    }
                    RenderKind::Image { image } => {
                        // Leave radius on the frame's clip, not on the inset
                        // image sprite after a Contain fit.
                        window.paint_quad(fill(rect, color).corner_radii(radius));
                        if let Some(image) = image {
                            let natural = image.size(0);
                            if let Some(fitted) = image_fit_rect(
                                r,
                                natural.width.0 as f32,
                                natural.height.0 as f32,
                                node.appearance,
                            ) {
                                let _ = window.paint_image(
                                    rect,
                                    at(fitted),
                                    Default::default(),
                                    image.clone(),
                                    0,
                                    false,
                                );
                            }
                        } else if r.w.min(r.h) >= 16. {
                            let side = px(r.w.min(r.h).min(28.) - 4.);
                            let icon = Bounds::new(
                                rect.center() - point(side / 2., side / 2.),
                                size(side, side),
                            );
                            let _ = window.paint_svg(
                                icon,
                                Icon::Image.path().into(),
                                None,
                                TransformationMatrix::unit(),
                                c(self.tokens.text_muted),
                                cx,
                            );
                        }
                        if stroke.0 > Pixels::ZERO {
                            window.paint_quad(quad(
                                rect,
                                radius,
                                transparent_black(),
                                stroke.0,
                                stroke.1,
                                Default::default(),
                            ));
                        }
                    }
                }
            };
            let clip_radius = (radius > Pixels::ZERO
                && matches!(node.kind, RenderKind::Image { .. }))
            .then_some(radius);
            with_visual_scope(rect, node.appearance.opacity, clip_radius, window, cx, draw);
        });
    }
}

/// Draw in viewport-local logical pixels. Transforms and clipping use the same
/// rectangles as hit testing; editor handles are a separate screen-space overlay.
pub fn paint(
    bounds: Bounds<Pixels>,
    camera: Camera,
    nodes: &[RenderNode],
    selected: Option<u64>,
    extras: &BTreeSet<u64>,
    highlighted: Option<u64>,
    group: Option<Rect>,
    t: Tokens,
    window: &mut Window,
    cx: &mut App,
) {
    let viewport = Rect::new(0., 0., bounds.size.width.into(), bounds.size.height.into());
    if viewport.w <= 0.
        || viewport.h <= 0.
        || !(Camera::MIN_ZOOM..=Camera::MAX_ZOOM).contains(&camera.zoom)
        || !camera.pan.x.is_finite()
        || !camera.pan.y.is_finite()
    {
        return;
    }
    let at = |r| bounds_at(bounds.origin, r);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(fill(bounds, c(t.sidebar)));
        grid(bounds, camera, t, window);

        CanvasArt {
            origin: bounds.origin,
            viewport,
            camera,
            selected,
            extras,
            tokens: t,
        }
        .paint_nodes(nodes, 64, window, cx);
        let multiple = !extras.is_empty();
        for node in nodes
            .iter()
            .filter(|n| Some(n.id) == selected || extras.contains(&n.id))
        {
            let r = camera.screen_rect(node.rect);
            if r.outset(6.).intersect(viewport).is_none() {
                continue;
            }
            paint_selection_outline(at(r), t, window);
            if !multiple {
                paint_selection_handles(r, bounds.origin, t, window);
            }
        }
        if let Some(group) = group.map(|r| camera.screen_rect(r))
            && group.outset(6.).intersect(viewport).is_some()
        {
            window.paint_quad(outline(
                at(group.outset(2.)),
                c(t.info),
                gpui::BorderStyle::Dashed,
            ));
            paint_selection_handles(group, bounds.origin, t, window);
        }
        if let Some(highlight_id) = highlighted
            && let Some(node) = nodes.iter().find(|n| n.id == highlight_id)
        {
            let r = camera.screen_rect(node.rect);
            if r.outset(10.).intersect(viewport).is_some() {
                paint_spotlight(at(r), t, window);
            }
        }
    });
}

fn paint_spotlight(rect: Bounds<Pixels>, t: Tokens, window: &mut Window) {
    let accent = c(t.info);
    let halo = px(4.);
    let outer = Bounds::new(
        rect.origin - point(halo, halo),
        size(rect.size.width + halo * 2., rect.size.height + halo * 2.),
    );
    window.paint_quad(quad(
        outer,
        px(4.),
        transparent_black(),
        px(2.),
        accent.opacity(0.28),
        Default::default(),
    ));
    window.paint_quad(quad(
        rect,
        px(1.),
        accent.opacity(0.08),
        px(1.5),
        accent,
        Default::default(),
    ));
}

fn paint_selection_outline(rect: Bounds<Pixels>, t: Tokens, window: &mut Window) {
    // Separate the accent from both light and dark artwork, not only the canvas.
    let halo = px(0.75);
    let outside = Bounds::new(
        rect.origin - point(halo, halo),
        size(rect.size.width + halo * 2., rect.size.height + halo * 2.),
    );
    window.paint_quad(quad(
        outside,
        px(0.),
        transparent_black(),
        px(1. / window.scale_factor()),
        c(t.window).opacity(0.85),
        Default::default(),
    ));
    window.paint_quad(outline(rect, c(t.info), Default::default()));
}

fn paint_selection_handles(
    rect: Rect,
    origin: gpui::Point<Pixels>,
    t: Tokens,
    window: &mut Window,
) {
    for handle in Handle::ALL {
        if let Some(p) = handle.anchor(rect) {
            let bounds = bounds_at(origin, Rect::new(p.x - 3.5, p.y - 3.5, 7., 7.));
            window.paint_quad(quad(
                bounds,
                px(1.),
                c(t.window),
                px(1.),
                c(t.info),
                Default::default(),
            ));
        }
    }
}

/// Display a transform preview without adding a persistent layer.
pub(super) fn paint_gesture_outline(
    bounds: Bounds<Pixels>,
    camera: Camera,
    world: Rect,
    marquee: bool,
    t: Tokens,
    window: &mut Window,
    cx: &mut App,
) {
    let local = camera.screen_rect(world);
    let viewport = Rect::new(0., 0., bounds.size.width.into(), bounds.size.height.into());
    if local.intersect(viewport).is_none() {
        return;
    }
    let rect = bounds_at(bounds.origin, local);
    let accent = c(t.info);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(quad(
            rect,
            px(0.),
            accent.opacity(if marquee { 0.12 } else { 0.18 }),
            px(1.),
            accent,
            Default::default(),
        ));
        if !marquee {
            let label = format!("{:.0} × {:.0}", world.w, world.h);
            let width = px(label.chars().count() as f32 * 7.5 + 10.);
            let y = if rect.bottom() + px(25.) <= bounds.bottom() {
                rect.bottom() + px(5.)
            } else {
                rect.top() - px(23.)
            };
            let x = rect
                .left()
                .clamp(bounds.left(), (bounds.right() - width).max(bounds.left()));
            let box_bounds = Bounds::new(point(x, y), size(width, px(18.)));
            window.paint_quad(fill(box_bounds, c(t.floating)).corner_radii(px(4.)));
            draw_frame_label(box_bounds, &label, true, t, window, cx);
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MeasureAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MeasureLine {
    axis: MeasureAxis,
    start: f32,
    end: f32,
    across: f32,
}

impl MeasureLine {
    fn new(axis: MeasureAxis, start: f32, end: f32, across: f32) -> Option<Self> {
        (end - start >= 0.05).then_some(Self {
            axis,
            start,
            end,
            across,
        })
    }
}

fn visible_layer(node: &RenderNode) -> Option<Rect> {
    node.clip.map_or_else(
        || finite_rect(node.rect).then_some(node.rect),
        |clip| node.rect.intersect(clip),
    )
}

fn contains_rect(outer: Rect, inner: Rect) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && outer.x + outer.w >= inner.x + inner.w
        && outer.y + outer.h >= inner.y + inner.h
}

// Use an overlapping span when possible. For diagonal gaps, use one
// facing edge from each layer so the two rulers form a single elbow.
fn measure_across(a0: f32, a1: f32, b0: f32, b1: f32, cursor: f32, prefer_a: bool) -> f32 {
    let near = a0.max(b0);
    let far = a1.min(b1);
    if near <= far {
        cursor.clamp(near, far)
    } else if a1 < b0 {
        if prefer_a { a1 } else { b0 }
    } else if prefer_a {
        a0
    } else {
        b1
    }
}

fn layer_distances(a: Rect, b: Rect, cursor: Point) -> [Option<MeasureLine>; 4] {
    use MeasureAxis::{Horizontal, Vertical};
    if let Some((outer, inner)) = contains_rect(a, b)
        .then_some((a, b))
        .or_else(|| contains_rect(b, a).then_some((b, a)))
    {
        let mid_x = inner.x + inner.w / 2.;
        let mid_y = inner.y + inner.h / 2.;
        return [
            MeasureLine::new(Horizontal, outer.x, inner.x, mid_y),
            MeasureLine::new(Horizontal, inner.x + inner.w, outer.x + outer.w, mid_y),
            MeasureLine::new(Vertical, outer.y, inner.y, mid_x),
            MeasureLine::new(Vertical, inner.y + inner.h, outer.y + outer.h, mid_x),
        ];
    }
    let ax = a.x + a.w;
    let ay = a.y + a.h;
    let bx = b.x + b.w;
    let by = b.y + b.h;
    let horizontal = if ax <= b.x || bx <= a.x {
        MeasureLine::new(
            Horizontal,
            if ax <= b.x { ax } else { bx },
            a.x.max(b.x),
            measure_across(a.y, ay, b.y, by, cursor.y, true),
        )
    } else {
        None
    };
    let vertical = if ay <= b.y || by <= a.y {
        MeasureLine::new(
            Vertical,
            if ay <= b.y { ay } else { by },
            a.y.max(b.y),
            measure_across(a.x, ax, b.x, bx, cursor.x, false),
        )
    } else {
        None
    };
    [horizontal, vertical, None, None]
}

/// Option-hover inspection only. Measure to ancestor-clipped layer edges
/// in design units: the viewport gates visibility, not the numerical gaps.
pub(super) fn paint_measurement(
    bounds: Bounds<Pixels>,
    camera: Camera,
    nodes: &[RenderNode],
    selected: Option<u64>,
    pointer: Point,
    t: Tokens,
    window: &mut Window,
    cx: &mut App,
) {
    let viewport = Rect::new(0., 0., bounds.size.width.into(), bounds.size.height.into());
    if !viewport.contains(pointer) || !camera.zoom.is_finite() || camera.zoom <= 0. {
        return;
    }
    let Some(id) = selected else { return };
    let Some(a) = nodes.iter().find(|n| n.id == id).and_then(visible_layer) else {
        return;
    };
    if camera.screen_rect(a).intersect(viewport).is_none() {
        return;
    }
    let cursor = camera.screen_to_world(pointer);
    let Some((target, b)) = nodes
        .iter()
        .rev()
        .filter_map(|n| visible_layer(n).map(|r| (n.id, r)))
        .find(|(_, r)| r.contains(cursor))
    else {
        return;
    };
    if target == id {
        return;
    }

    let lines = layer_distances(a, b, cursor);
    if lines.iter().all(Option::is_none) {
        return;
    }
    let accent = c(t.danger);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        window.paint_quad(outline(
            bounds_at(bounds.origin, camera.screen_rect(b)),
            accent.opacity(0.72),
            Default::default(),
        ));
        let mut labels = [None; 4];
        for (i, line) in lines.into_iter().flatten().enumerate() {
            labels[i] = paint_measure_line(bounds, camera, line, &labels[..i], t, window, cx);
        }
    });
}

fn paint_measure_line(
    bounds: Bounds<Pixels>,
    camera: Camera,
    line: MeasureLine,
    labels: &[Option<Bounds<Pixels>>],
    t: Tokens,
    window: &mut Window,
    cx: &mut App,
) -> Option<Bounds<Pixels>> {
    let horizontal = line.axis == MeasureAxis::Horizontal;
    let origin = bounds.origin;
    let (start, end, across, near, far, cross_near, cross_far) = if horizontal {
        (
            origin.x + px(camera.pan.x + line.start * camera.zoom),
            origin.x + px(camera.pan.x + line.end * camera.zoom),
            origin.y + px(camera.pan.y + line.across * camera.zoom),
            bounds.left(),
            bounds.right(),
            bounds.top(),
            bounds.bottom(),
        )
    } else {
        (
            origin.y + px(camera.pan.y + line.start * camera.zoom),
            origin.y + px(camera.pan.y + line.end * camera.zoom),
            origin.x + px(camera.pan.x + line.across * camera.zoom),
            bounds.top(),
            bounds.bottom(),
            bounds.left(),
            bounds.right(),
        )
    };
    let clipped_start = start.max(near);
    let clipped_end = end.min(far);
    if clipped_end <= clipped_start || across < cross_near || across > cross_far {
        return None;
    }
    let hairline = px(1. / window.scale_factor());
    let ink = c(t.danger);
    let rule = |from, cross, len| {
        if horizontal {
            Bounds::new(point(from, cross), size(len, hairline))
        } else {
            Bounds::new(point(cross, from), size(hairline, len))
        }
    };
    let from = window.pixel_snap(clipped_start);
    let to = window.pixel_snap(clipped_end);
    let cross = window.pixel_snap(across);
    window.paint_quad(fill(rule(from, cross, (to - from).max(hairline)), ink));
    for at in [start, end] {
        if at >= near && at <= far {
            let at = window.pixel_snap(at);
            let cap = if horizontal {
                Bounds::new(point(at, cross - px(3.)), size(hairline, px(6.)))
            } else {
                Bounds::new(point(cross - px(3.), at), size(px(6.), hairline))
            };
            window.paint_quad(fill(cap, ink));
        }
    }

    let gap = ((line.end - line.start) * 10.).round() / 10.;
    let text = if gap.fract() == 0. {
        format!("{gap:.0}")
    } else {
        format!("{gap:.1}")
    };
    let mut font = gpui::font(SANS);
    font.weight = FontWeight::SEMIBOLD;
    let run = TextRun {
        len: text.len(),
        font,
        color: c(t.text),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(text.into(), px(11.), &[run], None);
    let w = shaped.width() + px(10.);
    let h = px(17.);
    if w > bounds.size.width || h > bounds.size.height {
        return None;
    }
    let mid = (clipped_start + clipped_end) / 2.;
    let placements = if horizontal {
        [
            point(mid - w / 2., cross - h - px(4.)),
            point(mid - w / 2., cross + px(4.)),
        ]
    } else {
        [
            point(cross + px(4.), mid - h / 2.),
            point(cross - w - px(4.), mid - h / 2.),
        ]
    };
    let label = placements
        .into_iter()
        .map(|p| {
            Bounds::new(
                point(
                    p.x.clamp(bounds.left(), bounds.right() - w),
                    p.y.clamp(bounds.top(), bounds.bottom() - h),
                ),
                size(w, h),
            )
        })
        .find(|b| {
            labels
                .iter()
                .flatten()
                .all(|existing| !b.intersects(existing))
        })?;
    window.paint_quad(quad(
        label,
        px(4.),
        c(t.floating),
        hairline,
        ink.opacity(0.65),
        Default::default(),
    ));
    let _ = shaped.paint(
        label.origin + point(px(5.), px(1.)),
        px(15.),
        TextAlign::Left,
        None,
        window,
        cx,
    );
    Some(label)
}

fn draw_frame_label(
    bounds: Bounds<Pixels>,
    text: &str,
    selected: bool,
    t: Tokens,
    window: &mut Window,
    cx: &mut App,
) {
    let label: gpui::SharedString = text.split_whitespace().collect::<Vec<_>>().join(" ").into();
    let mut font = gpui::font(SANS);
    font.weight = FontWeight::MEDIUM;
    let font_size = px(12.);
    let color = c(if selected { t.info } else { t.text_muted });
    let runs = [TextRun {
        len: label.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }];
    let inset = px(LABEL_INSET);
    let (label, runs) = window
        .text_system()
        .line_wrapper(font, font_size)
        .truncate_line(
            label,
            bounds.size.width - inset * 2.,
            "…",
            &runs,
            TruncateFrom::End,
        );
    let line = window
        .text_system()
        .shape_line(label, font_size, &runs, None);
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        if selected {
            let chip = Bounds::new(
                bounds.origin,
                size(
                    (line.width() + inset * 2.).min(bounds.size.width),
                    bounds.size.height,
                ),
            );
            window.paint_quad(fill(chip, c(t.info).opacity(0.13)).corner_radii(px(4.)));
        }
        let at = bounds.origin + point(inset, px(1.));
        let _ = line.paint(at, px(16.), TextAlign::Left, None, window, cx);
    });
}

fn draw_text(
    bounds: Bounds<Pixels>,
    text: &str,
    font_size: f32,
    color: Hsla,
    ap: Appearance,
    window: &mut Window,
    cx: &mut App,
) {
    if text.is_empty() || font_size < 1. || !font_size.is_finite() {
        return;
    }
    // Below readable zoom, preserve the text's rough visual weight without
    // shaping or queuing sub-pixel glyphs for every copied card.
    if font_size < 4. {
        let length = text
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(128)
            .count();
        let width = px(length as f32 * font_size * 0.53).min(bounds.size.width);
        let height = px(font_size * 0.42).min(bounds.size.height);
        if width >= px(2.) && height > Pixels::ZERO {
            let offset = match ap.text_align {
                TextAlignment::Left => Pixels::ZERO,
                TextAlignment::Center => (bounds.size.width - width) / 2.,
                TextAlignment::Right => bounds.size.width - width,
            };
            window.paint_quad(fill(
                Bounds::new(
                    bounds.origin + point(offset, px(font_size * 0.3)),
                    size(width, height),
                ),
                color.opacity(0.48),
            ));
        }
        return;
    }
    let mut font = gpui::font(SANS);
    font.weight = match ap.text_weight {
        TextWeight::Regular => FontWeight::NORMAL,
        TextWeight::Semibold => FontWeight::SEMIBOLD,
        TextWeight::Bold => FontWeight::BOLD,
    };
    let align = match ap.text_align {
        TextAlignment::Left => TextAlign::Left,
        TextAlignment::Center => TextAlign::Center,
        TextAlignment::Right => TextAlign::Right,
    };
    let run = TextRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line_height = px(font_size * 1.25);
    let max_lines = (f32::from(bounds.size.height) / f32::from(line_height)).ceil() as usize;
    let Ok(lines) = window.text_system().shape_text(
        text.to_owned().into(),
        px(font_size),
        &[run],
        Some(bounds.size.width),
        Some(max_lines.max(1)),
    ) else {
        return;
    };
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        let mut cursor = bounds.origin;
        for line in lines {
            let _ = line.paint(cursor, line_height, align, Some(bounds), window, cx);
            cursor.y += line.size(line_height).height;
            if cursor.y >= bounds.bottom() {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Point, b: Point) {
        assert!(
            (a.x - b.x).abs() < 0.001 && (a.y - b.y).abs() < 0.001,
            "{a:?} != {b:?}"
        );
    }

    #[test]
    fn zoom_remains_anchored_even_when_clamped() {
        let mut camera = Camera::default();
        camera.pan_by(Point::new(81.5, -212.75));
        let cursor = Point::new(426., 310.);
        let anchor = camera.screen_to_world(cursor);
        for factor in [0.25, 4., 4., 500., 0.00001, 3.75] {
            camera.zoom_at(factor, cursor);
            close(camera.world_to_screen(anchor), cursor);
            let p = Point::new(-121.5, 300.25);
            // Round-tripping at very small zoom can lose a fraction of one screen pixel.
            let screen = camera.world_to_screen(p);
            close(
                camera.world_to_screen(camera.screen_to_world(screen)),
                screen,
            );
        }
    }

    #[test]
    fn measure_uses_clipped_layer_edges() {
        let clipped = RenderNode {
            id: 1,
            rect: Rect::new(0., 0., 100., 100.),
            clip: Some(Rect::new(0., 0., 40., 80.)),
            fill: 0xffffff,
            appearance: Appearance::default(),
            depth: 0,
            clip_children: false,
            kind: RenderKind::Rect,
        };
        let secondary = Rect::new(60., 10., 20., 20.);
        let lines = layer_distances(
            visible_layer(&clipped).unwrap(),
            secondary,
            Point::new(65., 15.),
        );
        assert_eq!(
            lines,
            [
                MeasureLine::new(MeasureAxis::Horizontal, 40., 60., 15.),
                None,
                None,
                None
            ]
        );
    }

    #[test]
    fn contained_measurements_show_each_nonzero_inset() {
        let lines = layer_distances(
            Rect::new(0., 0., 100., 80.),
            Rect::new(10., 0., 30., 25.),
            Point::new(20., 12.),
        );
        assert_eq!(
            lines,
            [
                MeasureLine::new(MeasureAxis::Horizontal, 0., 10., 12.5),
                MeasureLine::new(MeasureAxis::Horizontal, 40., 100., 12.5),
                None,
                MeasureLine::new(MeasureAxis::Vertical, 25., 80., 25.),
            ]
        );
    }

    #[test]
    fn diagonal_measurements_share_one_elbow() {
        let lines = layer_distances(
            Rect::new(5., 7., 15., 13.),
            Rect::new(40., 35., 12., 14.),
            Point::new(44., 43.),
        );
        assert_eq!(
            lines,
            [
                MeasureLine::new(MeasureAxis::Horizontal, 20., 40., 20.),
                MeasureLine::new(MeasureAxis::Vertical, 20., 35., 40.),
                None,
                None,
            ]
        );
    }

    #[test]
    fn grid_hands_off_continuously_at_the_zoom_boundary() {
        let (before, before_alpha) = grid_step_and_fade(0.7499);
        let (after, after_alpha) = grid_step_and_fade(0.7501);
        assert!((before * 0.5 - after).abs() < 0.01);
        assert!(before_alpha > 0.999);
        assert!(after_alpha < 0.001);
    }

    #[test]
    fn cover_uses_full_frame_geometry_not_the_ancestor_clip() {
        let frame = Rect::new(12., 30., 252., 112.);
        let clip = Rect::new(40., 70., 100., 60.);
        let fitted = image_fit_rect(frame, 90., 50., Appearance::default()).unwrap();
        assert!((fitted.w - 252.).abs() < 0.001 && (fitted.h - 140.).abs() < 0.001);
        assert!((fitted.y - 16.).abs() < 0.001);
        assert_eq!(
            fitted.intersect(frame).and_then(|r| r.intersect(clip)),
            Some(clip)
        );
        assert_ne!(
            image_fit_rect(clip, 90., 50., Appearance::default()),
            Some(fitted)
        );
    }

    #[test]
    fn snap_threshold_is_five_screen_pixels_at_any_zoom() {
        let viewport = Rect::new(0., 0., 800., 800.);
        let candidate = Rect::new(30., 20., 60., 20.);
        for zoom in [0.25, 1., 4.] {
            let camera = Camera {
                zoom,
                pan: Point::new(35., 18.),
            };
            let ok = Rect::new(90. + 4.9 / zoom, 50., 18., 12.);
            let too_far = Rect::new(90. + 5.1 / zoom, 50., 18., 12.);
            let close = snap_move(ok, &[candidate], camera, viewport);
            let distant = snap_move(too_far, &[candidate], camera, viewport);
            assert!((close.rect.x - 90.).abs() < 0.001);
            assert_eq!(close.guides[0].unwrap().at, 90.);
            assert_eq!(distant.rect.x, too_far.x);
            assert!(distant.guides[0].is_none());
        }
    }

    #[test]
    fn snap_can_align_both_axes_and_uses_the_final_position_for_spans() {
        let viewport = Rect::new(0., 0., 800., 800.);
        let target = Rect::new(100., 90., 20., 20.);
        let proposed = Rect::new(78., 69., 20., 20.);
        let snapped = snap_move(proposed, &[target], Camera::default(), viewport);
        assert_eq!(snapped.rect, Rect::new(80., 70., 20., 20.));
        assert_eq!(
            snapped.guides,
            [
                Some(Guide {
                    axis: GuideAxis::X,
                    at: 100.,
                    start: 70.,
                    end: 110.
                }),
                Some(Guide {
                    axis: GuideAxis::Y,
                    at: 90.,
                    start: 80.,
                    end: 120.
                }),
            ]
        );
    }

    #[test]
    fn snap_selects_nearest_visible_match_with_stable_ties() {
        let viewport = Rect::new(0., 0., 400., 400.);
        let camera = Camera::default();
        let moved = Rect::new(100., 120., 20., 20.);
        let left = Rect::new(98., 85., 20., 20.);
        let tie = Rect::new(102., 85., 20., 20.);
        let nearest = Rect::new(101., 85., 20., 20.);
        assert_eq!(
            snap_move(moved, &[left, tie, nearest], camera, viewport)
                .rect
                .x,
            101.
        );
        let a = snap_move(moved, &[left, tie], camera, viewport);
        let b = snap_move(moved, &[tie, left], camera, viewport);
        assert_eq!(a, b);
        assert_eq!(a.rect.x, 98.);
        assert_eq!(a.guides[0].unwrap().at, 98.);
    }

    #[test]
    fn snap_centers_without_moving_an_already_aligned_axis() {
        let viewport = Rect::new(0., 0., 400., 400.);
        let proposed = Rect::new(103., 100., 20., 20.);
        let candidate = Rect::new(90., 100., 40., 20.);
        let snap = snap_move(proposed, &[candidate], Camera::default(), viewport);
        assert_eq!(snap.rect, Rect::new(100., 100., 20., 20.));
        assert_eq!(snap.guides[0].unwrap().at, 110.);
        assert_eq!(snap.guides[1].unwrap().at, 100.);
    }

    #[test]
    fn snap_ignores_distant_items_and_offscreen_edges() {
        let viewport = Rect::new(0., 0., 400., 400.);
        let proposed = Rect::new(2., 120., 20., 20.);
        let distant = Rect::new(3., 255., 20., 20.);
        let hidden = Rect::new(-19., 80., 18., 20.);
        let partially_visible = Rect::new(-2., 80., 80., 20.);
        let snap = snap_move(
            proposed,
            &[distant, hidden, partially_visible],
            Camera::default(),
            viewport,
        );
        assert_eq!(
            snap,
            MoveSnap {
                rect: proposed,
                guides: [None; 2]
            }
        );
    }

    #[test]
    fn aspect_locked_resize_keeps_corner_anchor_or_center() {
        let start = Rect::new(10., 20., 100., 50.);
        let corner = Handle::Se.resize_modified(start, Point::new(20., 0.), true, false);
        close(Point::new(corner.x, corner.y), Point::new(10., 20.));
        close(Point::new(corner.w, corner.h), Point::new(120., 60.));
        let center = Handle::W.resize_modified(start, Point::new(-15., 0.), true, true);
        assert!((center.w / center.h - 2.).abs() < 0.001);
        close(
            Point::new(center.x + center.w / 2., center.y + center.h / 2.),
            Point::new(60., 45.),
        );
    }

    #[test]
    fn image_contain_letterboxes_and_cover_repositions_focal_point() {
        let frame = Rect::new(10., 20., 100., 100.);
        let mut ap = Appearance {
            image_fit: ImageFit::Contain,
            ..Appearance::default()
        };
        assert_eq!(
            image_fit_rect(frame, 200., 100., ap),
            Some(Rect::new(10., 45., 100., 50.))
        );
        ap.image_fit = ImageFit::Cover;
        ap.focal_x = 0.;
        assert_eq!(
            image_fit_rect(frame, 200., 100., ap),
            Some(Rect::new(10., 20., 200., 100.))
        );
        ap.focal_x = 1.;
        assert_eq!(
            image_fit_rect(frame, 200., 100., ap),
            Some(Rect::new(-90., 20., 200., 100.))
        );
    }

    #[test]
    fn fit_includes_negative_world_origins() {
        let mut camera = Camera::default();
        let design = Rect::new(-300., -20., 1500., 700.);
        camera.fit(design, Point::new(900., 600.));
        close(
            camera.world_to_screen(Point::new(450., 330.)),
            Point::new(450., 300.),
        );
        let r = camera.screen_rect(design);
        assert!(r.x >= 47.99 && r.y >= 47.99);
    }

    #[test]
    fn hit_order_and_clipping_follow_paint() {
        let mut nodes = [
            RenderNode {
                id: 1,
                rect: Rect::new(20., 20., 100., 100.),
                clip: None,
                fill: 0xffffff,
                appearance: Appearance::default(),
                depth: 0,
                clip_children: false,
                kind: RenderKind::Frame {
                    label: "Frame".into(),
                },
            },
            RenderNode {
                id: 2,
                rect: Rect::new(80., 30., 80., 60.),
                clip: Some(Rect::new(20., 20., 100., 100.)),
                fill: 0x103050,
                appearance: Appearance::default(),
                depth: 0,
                clip_children: false,
                kind: RenderKind::Rect,
            },
        ];
        let camera = Camera {
            zoom: 2.,
            pan: Point::new(10., 12.),
        };
        assert_eq!(hit_test(&nodes, camera, Point::new(210., 112.)), Some(2));
        assert_eq!(hit_test(&nodes, camera, Point::new(270., 112.)), None);
        assert_eq!(hit_test(&nodes, camera, Point::new(55., 36.)), Some(1));
        nodes[1].clip = Some(Rect::default());
        assert_eq!(hit_test(&nodes, camera, Point::new(210., 112.)), Some(1));
        nodes[1].clip = None;
        assert_eq!(hit_test(&nodes, camera, Point::new(270., 112.)), Some(2));
    }

    #[test]
    fn handle_targets_stay_the_same_screen_size() {
        let rect = Rect::new(20., 30., 300., 200.);
        for zoom in [0.25, 1., 4.] {
            let camera = Camera {
                zoom,
                pan: Point::new(70., 11.),
            };
            let r = camera.screen_rect(rect);
            let p = Point::new(r.x + r.w, r.y + r.h);
            assert_eq!(
                hit_handle(rect, camera, Point::new(p.x + 5., p.y)),
                Some(Handle::Se)
            );
            assert_eq!(hit_handle(rect, camera, Point::new(p.x + 7., p.y)), None);
        }
    }

    #[test]
    fn resizing_preserves_opposite_anchor() {
        let start = Rect::new(-50., 10., 100., 100.);
        assert_eq!(
            Handle::Nw.resize(start, Point::new(20., 125.)),
            Rect::new(-30., 109., 80., 1.)
        );
        assert_eq!(
            Handle::E.resize(start, Point::new(-14., 32.)),
            Rect::new(-50., 10., 86., 100.)
        );
    }
}

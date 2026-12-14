//! Editable design documents. All positions here are in design units, never
//! screen pixels. The camera, selection, hover and edit history are not saved.
use super::appearance::Appearance;
use super::constraints::{AxisConstraint, Constraints};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

pub type Id = u64;
const VERSION: u32 = 1;
const HISTORY_LIMIT: usize = 64;
const CLIPBOARD_FORMAT: &str = "keel.design-frames.layers";
const MAX_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;
const MAX_CLIPBOARD_LAYERS: usize = 4096;

pub(super) fn is_valid_spacing(value: f32) -> bool {
    (0. ..=1_000_000.).contains(&value)
}

pub(super) fn is_valid_size_limit(value: f32) -> bool {
    (1. ..=100_000_000.).contains(&value)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let w = (self.x + self.w).min(other.x + other.w) - x;
        let h = (self.y + self.h).min(other.y + other.h) - y;
        (w > 0. && h > 0.).then(|| Self::new(x, y, w, h))
    }

    fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let w = (self.x + self.w).max(other.x + other.w) - x;
        let h = (self.y + self.h).max(other.y + other.h) - y;
        Self::new(x, y, w, h)
    }

    fn valid(self) -> bool {
        [self.x, self.y, self.w, self.h]
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 1e8)
            && self.w > 0.
            && self.h > 0.
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Frame,
    Rect,
    Text,
    Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Free,
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sizing {
    Fixed,
    Hug,
    Fill,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Insets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Insets {
    pub fn uniform(value: f32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    fn valid(self) -> bool {
        [self.top, self.right, self.bottom, self.left]
            .into_iter()
            .all(is_valid_spacing)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossAlign {
    #[default]
    Start,
    Center,
    End,
}

impl CrossAlign {
    fn is_start(&self) -> bool {
        *self == Self::Start
    }

    fn offset(self, slack: f32) -> f32 {
        match self {
            Self::Start => 0.,
            Self::Center => slack * 0.5,
            Self::End => slack,
        }
    }
}

fn constraints_are_default(value: &Constraints) -> bool {
    *value == Constraints::default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: Id,
    pub parent: Option<Id>,
    pub kind: Kind,
    pub name: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    /// Local to parent. Stacks derive child positions; never persist the results.
    pub rect: Rect,
    /// 0xRRGGBB; for text this is the foreground color.
    pub fill: u32,
    pub clip: bool,
    pub layout: Layout,
    pub padding: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub padding_sides: Option<Insets>,
    pub gap: f32,
    #[serde(default, skip_serializing_if = "CrossAlign::is_start")]
    pub cross_align: CrossAlign,
    pub width: Sizing,
    pub height: Sizing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<f32>,
    #[serde(default, skip_serializing_if = "constraints_are_default")]
    pub constraints: Constraints,
    pub text: String,
    pub font_size: f32,
    #[serde(default, skip_serializing_if = "Appearance::is_default")]
    pub appearance: Appearance,
    pub image: String,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

impl Node {
    pub fn effective_padding(&self) -> Insets {
        self.padding_sides
            .unwrap_or_else(|| Insets::uniform(self.padding))
    }

    pub(super) fn width_with_limits(&self, size: f32) -> f32 {
        self.size_with_limits(true, size)
    }

    pub(super) fn height_with_limits(&self, size: f32) -> f32 {
        self.size_with_limits(false, size)
    }

    fn size_with_limits(&self, horizontal: bool, size: f32) -> f32 {
        let (min, max) = self.axis_limits(horizontal);
        let min = min.unwrap_or(0.);
        let max = max.unwrap_or(f32::INFINITY).max(min);
        size.max(min).min(max)
    }

    fn axis_limits(&self, horizontal: bool) -> (Option<f32>, Option<f32>) {
        let (min, max) = if horizontal {
            (self.min_width, self.max_width)
        } else {
            (self.min_height, self.max_height)
        };
        // Loading and the inspector reject invalid limits. This also keeps
        // layout total if a caller is editing the public node fields.
        (
            min.filter(|&v| is_valid_size_limit(v)),
            max.filter(|&v| is_valid_size_limit(v)),
        )
    }

    fn limits_are_valid(&self) -> bool {
        [
            self.min_width,
            self.max_width,
            self.min_height,
            self.max_height,
        ]
        .into_iter()
        .flatten()
        .all(is_valid_size_limit)
            && self
                .min_width
                .zip(self.max_width)
                .is_none_or(|(min, max)| min <= max)
            && self
                .min_height
                .zip(self.max_height)
                .is_none_or(|(min, max)| min <= max)
    }

    // A change of parent materializes the current visible geometry before
    // projecting future sizes against the destination's own reference frame.
    fn rebase_constraints(&mut self, world: Rect, parent: Rect) {
        if self.constraints.horizontal != AxisConstraint::Start {
            if self.constraints.horizontal.changes_size() && self.width == Sizing::Fixed {
                self.rect.w = world.w;
            }
            self.constraints.rebase_x(parent.w);
        }
        if self.constraints.vertical != AxisConstraint::Start {
            if self.constraints.vertical.changes_size() && self.height == Sizing::Fixed {
                self.rect.h = world.h;
            }
            self.constraints.rebase_y(parent.h);
        }
    }

    fn freeze_fill_size(&mut self, world: Rect) {
        if self.width == Sizing::Fill {
            self.width = Sizing::Fixed;
            self.rect.w = world.w;
        }
        if self.height == Sizing::Fill {
            self.height = Sizing::Fixed;
            self.rect.h = world.h;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resolved {
    pub id: Id,
    pub rect: Rect,
    /// Intersection of clipping ancestors. None means unbounded; a zero
    /// rect means no part is visible. The node's clip applies to its children.
    pub clip: Option<Rect>,
    pub depth: usize,
    /// Effective states inherited down the tree.
    pub hidden: bool,
    pub locked: bool,
}

impl Resolved {
    pub fn contains(self, x: f32, y: f32) -> bool {
        !self.hidden
            && !self.locked
            && self.rect.contains(x, y)
            && self.clip.is_none_or(|clip| clip.contains(x, y))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    version: u32,
    next_id: Id,
    /// Relative order of siblings in this list determines paint and stack order.
    pub nodes: Vec<Node>,
}

#[derive(Serialize, Deserialize)]
struct LayerClipboard {
    format: String,
    document: Document,
}

impl LayerClipboard {
    fn parse(json: &str) -> Result<Self, String> {
        if json.len() > MAX_CLIPBOARD_BYTES {
            return Err("The clipboard exceeds the design layer size limit.".into());
        }
        let payload: Self = serde_json::from_str(json)
            .map_err(|_| "The clipboard does not contain Keel design layers.")?;
        payload.validate()?;
        Ok(payload)
    }

    fn validate(&self) -> Result<(), String> {
        if self.format != CLIPBOARD_FORMAT {
            return Err("The clipboard does not contain Keel design layers.".into());
        }
        if self.document.nodes.is_empty() || self.document.nodes.len() > MAX_CLIPBOARD_LAYERS {
            return Err("The clipboard must contain 1 to 4,096 design layers.".into());
        }
        self.document.validate()?;
        if self.document.nodes.iter().any(|node| {
            node.kind == Kind::Image
                && !node.image.is_empty()
                && node.image != "sample-hero"
                && !node
                    .image
                    .strip_suffix(".png")
                    .is_some_and(|stem| uuid::Uuid::parse_str(stem).is_ok())
        }) {
            return Err("The clipboard contains an unsupported image reference.".into());
        }
        Ok(())
    }
}

fn clipped_rect(rect: Rect, clip: Option<Rect>) -> Option<Rect> {
    clip.map_or(Some(rect), |mask| rect.intersect(mask))
}

fn visible_rect(node: Resolved) -> Option<Rect> {
    if node.hidden {
        None
    } else {
        clipped_rect(node.rect, node.clip)
    }
}

fn covers(outer: Rect, inner: Rect) -> bool {
    const EPSILON: f32 = 0.01;
    outer.x <= inner.x + EPSILON
        && outer.y <= inner.y + EPSILON
        && outer.x + outer.w + EPSILON >= inner.x + inner.w
        && outer.y + outer.h + EPSILON >= inner.y + inner.h
}

/// One shared fill level for the main axis. Each item's lower and upper
/// bounds clamp that level independently. The sweep solves the monotone
/// sum of all clamped shares, including mixed min/max saturation; excess
/// space stays unused and insufficient space overflows at the minimums.
fn fill_share(
    nodes: &[Node],
    kids: &[usize],
    placed: &[Resolved],
    horizontal: bool,
    mut available: f32,
) -> f32 {
    let is_fill = |i: usize| {
        if horizontal {
            nodes[i].width == Sizing::Fill
        } else {
            nodes[i].height == Sizing::Fill
        }
    };
    let mut fills = 0;
    let mut has_limits = false;
    for &i in kids {
        if is_fill(i) {
            fills += 1;
            let (min, max) = nodes[i].axis_limits(horizontal);
            has_limits |= min.is_some() || max.is_some();
        } else {
            available -= if horizontal {
                placed[i].rect.w
            } else {
                placed[i].rect.h
            };
        }
    }
    if fills == 0 {
        return 0.;
    }
    if !has_limits {
        return (available / fills as f32).max(1.);
    }

    let mut remaining = f64::from(available);
    let mut breaks = Vec::with_capacity(fills * 2);
    for &i in kids.iter().filter(|&&i| is_fill(i)) {
        let (min, max) = nodes[i].axis_limits(horizontal);
        let min = min.unwrap_or(1.);
        remaining -= f64::from(min);
        // When min == max, the item contributes a constant but never opens.
        if max.is_none_or(|max| max > min) {
            breaks.push((min, 1i32));
            if let Some(max) = max {
                breaks.push((max, -1));
            }
        }
    }
    if remaining <= 0. {
        return 0.;
    }
    breaks.sort_unstable_by(|(a, _), (b, _)| a.total_cmp(b));
    let (mut previous, mut open) = (0f64, 0i32);
    for (at, delta) in breaks {
        let level = f64::from(at);
        let volume = (level - previous) * f64::from(open);
        if open > 0 && remaining <= volume {
            return (previous + remaining / f64::from(open)) as f32;
        }
        remaining -= volume;
        previous = level;
        open += delta;
    }
    if open > 0 {
        (previous + remaining / f64::from(open)) as f32
    } else {
        previous as f32
    }
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: VERSION,
            next_id: 1,
            nodes: Vec::new(),
        }
    }
}

impl Document {
    pub(super) fn can_allocate_layer(&self) -> bool {
        self.next_id < i64::MAX as Id
    }

    pub fn node(&self, id: Id) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn node_mut(&mut self, id: Id) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|node| node.id == id)
    }

    pub fn add(&mut self, kind: Kind, parent: Option<Id>, rect: Rect) -> Id {
        let id = self.next_id;
        self.next_id += 1;
        let (name, fill) = match kind {
            Kind::Frame => ("Frame", 0xffffff),
            Kind::Rect => ("Rectangle", 0x6478fc),
            Kind::Text => ("Text", 0x202332),
            Kind::Image => ("Image", 0xdde3fa),
        };
        let parent = parent.filter(|&p| self.node(p).is_some_and(|n| n.kind == Kind::Frame));
        self.nodes.push(Node {
            id,
            parent,
            kind,
            name: format!("{name} {id}"),
            hidden: false,
            locked: false,
            rect: Rect::new(rect.x, rect.y, rect.w.max(1.), rect.h.max(1.)),
            fill,
            clip: kind == Kind::Frame,
            layout: Layout::Free,
            padding: 16.,
            padding_sides: None,
            gap: 12.,
            cross_align: CrossAlign::Start,
            width: Sizing::Fixed,
            height: Sizing::Fixed,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            constraints: Constraints::default(),
            text: if kind == Kind::Text {
                "Text".into()
            } else {
                String::new()
            },
            font_size: 20.,
            appearance: Appearance::default(),
            image: String::new(),
        });
        id
    }

    /// Canonical top-to-bottom paint traversal without depending on the order
    /// in which parents and children were created. No recursive stack limit.
    fn tree(&self) -> (Vec<usize>, HashMap<Id, Vec<usize>>) {
        let mut children = HashMap::<Id, Vec<usize>>::new();
        let mut stack = Vec::new();
        for (i, node) in self.nodes.iter().enumerate() {
            match node.parent {
                Some(parent) => children.entry(parent).or_default().push(i),
                None => stack.push(i),
            }
        }
        stack.reverse();
        let mut order = Vec::with_capacity(self.nodes.len());
        while let Some(i) = stack.pop() {
            order.push(i);
            if let Some(indices) = children.get(&self.nodes[i].id) {
                stack.extend(indices.iter().rev().copied());
            }
        }
        (order, children)
    }

    /// Measure children before parents, then arrange parents before children.
    /// Fill within a hugging axis contributes its bounded authored size during
    /// measurement, breaking the dependency cycle without iterative layout.
    pub fn resolve(&self) -> Vec<Resolved> {
        let (order, children) = self.tree();
        let mut placed: Vec<_> = self
            .nodes
            .iter()
            .map(|n| Resolved {
                id: n.id,
                rect: Rect {
                    w: n.width_with_limits(n.rect.w),
                    h: n.height_with_limits(n.rect.h),
                    ..n.rect
                },
                clip: None,
                depth: 0,
                hidden: n.hidden,
                locked: n.locked,
            })
            .collect();
        for &i in order.iter().rev() {
            let n = &self.nodes[i];
            if n.width != Sizing::Hug && n.height != Sizing::Hug {
                continue;
            }
            let (w, h) = if let Some(kids) = children.get(&n.id) {
                let visible = kids.iter().copied().filter(|&j| !self.nodes[j].hidden);
                let gaps = n.gap * visible.clone().count().saturating_sub(1) as f32;
                let (mut w, mut h) = (0f32, 0f32);
                for j in visible {
                    let r = placed[j].rect;
                    match n.layout {
                        Layout::Horizontal => {
                            w += r.w;
                            h = h.max(r.h);
                        }
                        Layout::Vertical => {
                            w = w.max(r.w);
                            h += r.h;
                        }
                        Layout::Free => {
                            w = w.max(r.x + r.w);
                            h = h.max(r.y + r.h);
                        }
                    }
                }
                let p = n.effective_padding();
                let x = p.left + p.right;
                let y = p.top + p.bottom;
                match n.layout {
                    Layout::Horizontal => (w + x + gaps, h + y),
                    Layout::Vertical => (w + x, h + y + gaps),
                    // Free children's leading positions are already authored.
                    Layout::Free => (w + p.right, h + p.bottom),
                }
            } else if n.kind == Kind::Text {
                // Intrinsic fallback for unshaped text. Explicit line breaks
                // count; fixed-size boxes do not depend on these estimates.
                let lines = n.text.split('\n');
                let count = lines.clone().count();
                let chars = lines.map(|s| s.chars().count()).max().unwrap_or(0);
                (
                    chars as f32 * n.font_size * 0.6,
                    count as f32 * n.font_size * 1.3,
                )
            } else {
                (n.rect.w, n.rect.h)
            };
            if n.width == Sizing::Hug {
                placed[i].rect.w = n.width_with_limits(w.max(1.));
            }
            if n.height == Sizing::Hug {
                placed[i].rect.h = n.height_with_limits(h.max(1.));
            }
        }
        for &i in &order {
            let parent = &self.nodes[i];
            let Some(kids) = children.get(&parent.id) else {
                continue;
            };
            let Resolved {
                rect,
                clip,
                depth,
                hidden,
                locked,
                ..
            } = placed[i];
            let clip = if parent.clip {
                Some(clip.map_or(rect, |c| c.intersect(rect).unwrap_or_default()))
            } else {
                clip
            };
            let padding = parent.effective_padding();
            let inner_w = rect.w - (padding.left + padding.right);
            let inner_h = rect.h - (padding.top + padding.bottom);
            let horizontal = parent.layout == Layout::Horizontal;
            let mut cursor = if horizontal {
                padding.left
            } else {
                padding.top
            };
            let share = if parent.layout == Layout::Free {
                0.
            } else {
                let (outer, insets) = if horizontal {
                    (rect.w, padding.left + padding.right)
                } else {
                    (rect.h, padding.top + padding.bottom)
                };
                let visible: Vec<_> = kids
                    .iter()
                    .copied()
                    .filter(|&j| !self.nodes[j].hidden)
                    .collect();
                let gaps = parent.gap * visible.len().saturating_sub(1) as f32;
                fill_share(
                    &self.nodes,
                    &visible,
                    &placed,
                    horizontal,
                    outer - (insets + gaps),
                )
            };
            for &j in kids {
                let child = &self.nodes[j];
                let mut r = placed[j].rect;
                match parent.layout {
                    Layout::Free => {
                        if parent.width != Sizing::Hug {
                            let resize = child.width == Sizing::Fixed
                                && child.constraints.horizontal.changes_size();
                            let (x, width) = child.constraints.resolve_x(
                                r.x,
                                if resize { child.rect.w } else { r.w },
                                rect.w,
                            );
                            r.x = x;
                            if resize {
                                r.w = child.width_with_limits(width);
                            }
                        }
                        if parent.height != Sizing::Hug {
                            let resize = child.height == Sizing::Fixed
                                && child.constraints.vertical.changes_size();
                            let (y, height) = child.constraints.resolve_y(
                                r.y,
                                if resize { child.rect.h } else { r.h },
                                rect.h,
                            );
                            r.y = y;
                            if resize {
                                r.h = child.height_with_limits(height);
                            }
                        }
                        if child.width == Sizing::Fill {
                            r.w = child.width_with_limits((rect.w - padding.right - r.x).max(1.));
                        }
                        if child.height == Sizing::Fill {
                            r.h = child.height_with_limits((rect.h - padding.bottom - r.y).max(1.));
                        }
                    }
                    Layout::Horizontal => {
                        if child.width == Sizing::Fill {
                            r.w = child.width_with_limits(share.max(1.));
                        }
                        if child.height == Sizing::Fill {
                            r.h = child.height_with_limits(inner_h.max(1.));
                        }
                        r.x = cursor;
                        r.y = padding.top + parent.cross_align.offset(inner_h.max(0.) - r.h);
                        if !child.hidden {
                            cursor += r.w + parent.gap;
                        }
                    }
                    Layout::Vertical => {
                        if child.width == Sizing::Fill {
                            r.w = child.width_with_limits(inner_w.max(1.));
                        }
                        if child.height == Sizing::Fill {
                            r.h = child.height_with_limits(share.max(1.));
                        }
                        r.x = padding.left + parent.cross_align.offset(inner_w.max(0.) - r.w);
                        r.y = cursor;
                        if !child.hidden {
                            cursor += r.h + parent.gap;
                        }
                    }
                }
                r.x += rect.x;
                r.y += rect.y;
                placed[j] = Resolved {
                    id: child.id,
                    rect: r,
                    clip,
                    depth: depth + 1,
                    hidden: hidden || child.hidden,
                    locked: locked || child.locked,
                };
            }
        }
        order.into_iter().map(|i| placed[i]).collect()
    }

    /// Direct or inherited lock. Layer-list toggle actions may still unlock
    /// a layer, but edits and canvas grabs respect an enclosing frame's lock.
    pub fn layer_locked(&self, id: Id) -> bool {
        let mut next = Some(id);
        while let Some(layer) = next {
            let Some(node) = self.node(layer) else { break };
            if node.locked {
                return true;
            }
            next = node.parent;
        }
        false
    }

    pub fn layer_hidden(&self, id: Id) -> bool {
        let mut next = Some(id);
        while let Some(layer) = next {
            let Some(node) = self.node(layer) else { break };
            if node.hidden {
                return true;
            }
            next = node.parent;
        }
        false
    }

    pub fn world_rect(&self, id: Id) -> Option<Rect> {
        self.resolve()
            .into_iter()
            .find(|n| n.id == id)
            .map(|n| n.rect)
    }

    #[cfg(test)]
    pub fn hit_test(&self, x: f32, y: f32) -> Option<Id> {
        self.resolve()
            .into_iter()
            .rev()
            .find(|n| n.contains(x, y))
            .map(|n| n.id)
    }

    /// Manually resizing a dimension fixes just that axis. Moving a
    /// container does not change the sizing modes of it or its children.
    pub fn set_world_rect(&mut self, id: Id, rect: Rect) -> bool {
        if !rect.valid() {
            return false;
        }
        let placed = self.resolve();
        let Some(old) = placed.iter().find(|n| n.id == id) else {
            return false;
        };
        let parent_id = self.node(id).and_then(|node| node.parent);
        let free_parent = parent_id
            .and_then(|parent| self.node(parent))
            .is_some_and(|node| node.layout == Layout::Free);
        let parent = parent_id
            .and_then(|p| placed.iter().find(|n| n.id == p))
            .map(|n| n.rect)
            .unwrap_or_default();
        let Some(node) = self.node_mut(id) else {
            return false;
        };
        if free_parent
            && node.constraints.horizontal != AxisConstraint::Start
            && (old.rect.x != rect.x || old.rect.w != rect.w)
        {
            node.rect.x = rect.x - parent.x;
            if node.width == Sizing::Fixed {
                node.rect.w = rect.w;
            }
            node.constraints.rebase_x(parent.w);
        }
        if free_parent
            && node.constraints.vertical != AxisConstraint::Start
            && (old.rect.y != rect.y || old.rect.h != rect.h)
        {
            node.rect.y = rect.y - parent.y;
            if node.height == Sizing::Fixed {
                node.rect.h = rect.h;
            }
            node.constraints.rebase_y(parent.h);
        }
        if old.rect.x != rect.x {
            node.rect.x = rect.x - parent.x;
        }
        if old.rect.y != rect.y {
            node.rect.y = rect.y - parent.y;
        }
        if old.rect.w != rect.w {
            node.rect.w = rect.w;
            node.width = Sizing::Fixed;
        }
        if old.rect.h != rect.h {
            node.rect.h = rect.h;
            node.height = Sizing::Fixed;
        }
        old.rect != rect
    }

    /// Set a constraint without jumping the selected layer. A size-changing
    /// constraint replaces Hug/Fill on that axis; a Hug parent has no
    /// independent dimension to anchor to.
    pub fn set_axis_constraint(&mut self, id: Id, horizontal: bool, mode: AxisConstraint) -> bool {
        let Some(node) = self.node(id) else {
            return false;
        };
        let Some(parent) = node.parent.and_then(|id| self.node(id)) else {
            return false;
        };
        if parent.layout != Layout::Free
            || (horizontal && (node.constraints.horizontal == mode || parent.width == Sizing::Hug))
            || (!horizontal && (node.constraints.vertical == mode || parent.height == Sizing::Hug))
        {
            return false;
        }
        let parent_id = parent.id;
        let placed = self.resolved_by_id();
        let (Some(world), Some(parent)) = (placed.get(&id), placed.get(&parent_id)) else {
            return false;
        };
        let node = self.node_mut(id).unwrap();
        if horizontal {
            node.rect.x = world.x - parent.x;
            if mode.changes_size() || node.width == Sizing::Fixed {
                node.rect.w = world.w;
                node.width = Sizing::Fixed;
            }
            node.constraints.horizontal = mode;
            node.constraints.rebase_x(parent.w);
        } else {
            node.rect.y = world.y - parent.y;
            if mode.changes_size() || node.height == Sizing::Fixed {
                node.rect.h = world.h;
                node.height = Sizing::Fixed;
            }
            node.constraints.vertical = mode;
            node.constraints.rebase_y(parent.h);
        }
        true
    }

    pub fn can_reparent(&self, id: Id, parent: Option<Id>) -> bool {
        let Some(node) = self.node(id) else {
            return false;
        };
        if parent == node.parent {
            return false;
        }
        let mut cursor = parent;
        while let Some(p) = cursor {
            let Some(candidate) = self.node(p) else {
                return false;
            };
            if p == id || candidate.kind != Kind::Frame {
                return false;
            }
            cursor = candidate.parent;
        }
        true
    }

    /// Drop at the front of the new parent's paint order.
    pub fn reparent(&mut self, id: Id, parent: Option<Id>) -> bool {
        if !self.can_reparent(id, parent) {
            return false;
        }
        self.place_at(id, parent, usize::MAX)
    }

    /// Insert at a sibling index counted *after* removing the moving layer.
    /// An index beyond the final sibling appends. Unlike reparent, this can
    /// move an item within the same parent (e.g. reorder a stack by drag).
    pub fn place_at(&mut self, id: Id, parent: Option<Id>, index: usize) -> bool {
        let Some(from) = self.nodes.iter().position(|node| node.id == id) else {
            return false;
        };
        let source_parent = self.nodes[from].parent;
        let changing_parent = source_parent != parent;
        let mut old_world = None;
        if changing_parent {
            if !self.can_reparent(id, parent) {
                return false;
            }
            old_world = self.world_rect(id);
            if old_world.is_none() {
                return false;
            }
        } else {
            let siblings = self.nodes.iter().filter(|node| node.parent == parent);
            let old_index = siblings.clone().take_while(|node| node.id != id).count();
            if old_index == index.min(siblings.count().saturating_sub(1)) {
                return false;
            }
        }
        let destination_is_free = parent
            .and_then(|p| self.node(p))
            .is_none_or(|node| node.layout == Layout::Free);
        let mut node = self.nodes.remove(from);
        node.parent = parent;
        if let Some(world) = old_world {
            // Removing a child can reflow the stack that contains its new parent.
            let origin = parent.and_then(|p| self.world_rect(p)).unwrap_or_default();
            node.rect.x = world.x - origin.x;
            node.rect.y = world.y - origin.y;
            if destination_is_free {
                node.freeze_fill_size(world);
            }
            node.rebase_constraints(world, origin);
        }
        let insert = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.parent == parent)
            .nth(index)
            .map_or(self.nodes.len(), |(offset, _)| offset);
        self.nodes.insert(insert, node);
        true
    }

    /// Change a frame's flow. Removing a stack keeps direct children's
    /// resolved positions/sizes rather than exposing stale authored offsets.
    pub fn set_layout(&mut self, id: Id, layout: Layout) -> bool {
        let Some(frame) = self.node(id) else {
            return false;
        };
        if frame.kind != Kind::Frame || frame.layout == layout {
            return false;
        }
        let freeze = layout == Layout::Free;
        let placed = freeze.then(|| self.resolved_by_id());
        let frame = self.node_mut(id).unwrap();
        frame.layout = layout;
        if let Some(placed) = placed
            && let Some(origin) = placed.get(&id).copied()
        {
            if frame.width == Sizing::Hug {
                frame.width = Sizing::Fixed;
                frame.rect.w = origin.w;
            }
            if frame.height == Sizing::Hug {
                frame.height = Sizing::Fixed;
                frame.rect.h = origin.h;
            }
            for node in self.nodes.iter_mut().filter(|node| node.parent == Some(id)) {
                if let Some(world) = placed.get(&node.id).copied() {
                    node.rect.x = world.x - origin.x;
                    node.rect.y = world.y - origin.y;
                    node.freeze_fill_size(world);
                    node.rebase_constraints(world, origin);
                }
            }
        }
        true
    }

    /// Walk in paint order and drop selected descendants of a selected ancestor.
    fn selection_roots(&self, ids: &[Id]) -> Option<Vec<Id>> {
        let selected: HashSet<_> = ids.iter().copied().collect();
        let mut seen = 0;
        let mut roots = Vec::with_capacity(selected.len());
        let mut covered_depth = None;
        for item in self.resolve() {
            if covered_depth.is_some_and(|d| item.depth <= d) {
                covered_depth = None;
            }
            if selected.contains(&item.id) {
                seen += 1;
                if covered_depth.is_none() {
                    roots.push(item.id);
                    covered_depth = Some(item.depth);
                }
            }
        }
        (!roots.is_empty() && seen == selected.len()).then_some(roots)
    }

    fn resolved_by_id(&self) -> HashMap<Id, Rect> {
        self.resolve()
            .into_iter()
            .map(|item| (item.id, item.rect))
            .collect()
    }

    /// Wrap sibling layers, keeping the selected layers' order and placing
    /// the new frame where the first selected sibling was. A free wrapper
    /// keeps the children's world placement when its parent is also free.
    pub fn wrap_in_frame(&mut self, ids: &[Id], layout: Layout) -> Option<Id> {
        let roots = self.selection_roots(ids)?;
        let first = self.nodes.iter().position(|node| node.id == roots[0])?;
        let parent = self.nodes[first].parent;
        if roots
            .iter()
            .any(|&id| self.node(id).is_none_or(|node| node.parent != parent))
            || self.next_id >= i64::MAX as Id
        {
            return None;
        }
        let placed = self.resolved_by_id();
        let bounds = roots.iter().map(|id| placed[id]).reduce(Rect::union)?;
        let origin = parent.map_or(Rect::default(), |id| placed[&id]);
        let local = Rect::new(bounds.x - origin.x, bounds.y - origin.y, bounds.w, bounds.h);
        if !local.valid() {
            return None;
        }
        let frame_id = self.add(Kind::Frame, parent, local);
        let mut frame = self.nodes.pop().unwrap();
        frame.clip = false;
        frame.layout = layout;
        if layout != Layout::Free {
            frame.width = Sizing::Hug;
            frame.height = Sizing::Hug;
        }
        for id in roots {
            let node = self.node_mut(id).unwrap();
            let world = placed[&id];
            node.parent = Some(frame_id);
            node.rect.x = world.x - bounds.x;
            node.rect.y = world.y - bounds.y;
            node.freeze_fill_size(world);
            node.rebase_constraints(world, bounds);
        }
        self.nodes.insert(first, frame);
        Some(frame_id)
    }

    /// Move one position within the same parent, never across a frame boundary.
    pub fn move_layer(&mut self, id: Id, forward: bool) -> bool {
        let Some(i) = self.nodes.iter().position(|n| n.id == id) else {
            return false;
        };
        let is_sibling = |&j: &usize| self.nodes[j].parent == self.nodes[i].parent;
        let other = if forward {
            (i + 1..self.nodes.len()).find(is_sibling)
        } else {
            (0..i).rev().find(is_sibling)
        };
        if let Some(j) = other {
            self.nodes.swap(i, j);
            true
        } else {
            false
        }
    }

    fn subtree(&self, id: Id) -> Vec<usize> {
        self.subtrees(HashSet::from([id]))
    }

    /// Filter the traversal, not the flat storage: descendants need not be
    /// adjacent in storage, or even stored after their parent.
    fn subtrees(&self, mut seen: HashSet<Id>) -> Vec<usize> {
        let (order, children) = self.tree();
        let mut result = vec![];
        for i in order {
            let current = self.nodes[i].id;
            if !seen.contains(&current) {
                continue;
            }
            result.push(i);
            if let Some(kids) = children.get(&current) {
                seen.extend(kids.iter().map(|&j| self.nodes[j].id));
            }
        }
        result
    }

    pub fn remove(&mut self, id: Id) -> bool {
        let removed: HashSet<_> = self
            .subtree(id)
            .into_iter()
            .map(|i| self.nodes[i].id)
            .collect();
        self.nodes.retain(|node| !removed.contains(&node.id));
        !removed.is_empty()
    }

    pub fn duplicate(&mut self, id: Id) -> Option<Id> {
        let indices = self.subtree(id);
        if indices.is_empty() {
            return None;
        }
        let origin = self.node(id).and_then(|n| n.parent);
        let positioned = self
            .node(id)
            .is_some_and(|node| node.constraints != Constraints::default())
            .then(|| self.resolved_by_id());
        let mut ids = HashMap::new();
        for i in indices {
            let mut copy = self.nodes[i].clone();
            ids.insert(copy.id, self.next_id);
            if copy.id == id {
                copy.name.push_str(" copy");
                if let Some(placed) = &positioned
                    && let Some(&world) = placed.get(&id)
                {
                    let parent = origin
                        .and_then(|p| placed.get(&p).copied())
                        .unwrap_or_default();
                    copy.rect.x = world.x - parent.x;
                    copy.rect.y = world.y - parent.y;
                    copy.rebase_constraints(world, parent);
                }
                copy.rect.x += 24.;
                copy.rect.y += 24.;
            } else {
                copy.parent = copy.parent.map(|p| ids[&p]);
            }
            copy.id = self.next_id;
            self.next_id += 1;
            self.nodes.push(copy);
        }
        Some(ids[&id])
    }

    /// Serialize only the requested editable subtrees, with their roots in
    /// world coordinates. Asset keys are references into this chat's image store,
    /// not file paths or embedded image bytes.
    pub fn export_layers(&self, ids: &[Id]) -> Result<String, String> {
        let roots = self
            .selection_roots(ids)
            .ok_or("Select one or more layers to copy.")?;
        let root_set: HashSet<_> = roots.iter().copied().collect();
        let placed = self.resolved_by_id();
        let indices: HashSet<_> = self.subtrees(root_set.clone()).into_iter().collect();
        let nodes = self
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(index, node)| {
                if !indices.contains(&index) {
                    return None;
                }
                let mut copy = node.clone();
                if root_set.contains(&node.id) {
                    let world = placed[&node.id];
                    copy.parent = None;
                    copy.rect = world;
                    copy.freeze_fill_size(world);
                    copy.rebase_constraints(world, Rect::default());
                }
                Some(copy)
            })
            .collect();
        let payload = LayerClipboard {
            format: CLIPBOARD_FORMAT.into(),
            document: Document {
                version: VERSION,
                next_id: self.next_id,
                nodes,
            },
        };
        payload.validate()?;
        let text = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        if text.len() > MAX_CLIPBOARD_BYTES {
            return Err("The selected layers exceed the clipboard size limit.".into());
        }
        Ok(text)
    }

    /// Interactive paste chooses a visible placement without changing clipping
    /// or nesting an artboard inside the very frame just copied.
    #[cfg(test)]
    pub(super) fn paste_visible_layers(
        &mut self,
        json: &str,
        selected: Option<Id>,
        into_selected: bool,
        view_center: Option<(f32, f32)>,
    ) -> Result<(Vec<Id>, Option<Rect>), String> {
        self.paste_visible_layers_with_images(json, selected, into_selected, view_center, |_| true)
    }

    pub(super) fn paste_visible_layers_with_images(
        &mut self,
        json: &str,
        selected: Option<Id>,
        into_selected: bool,
        view_center: Option<(f32, f32)>,
        mut has_image: impl FnMut(&str) -> bool,
    ) -> Result<(Vec<Id>, Option<Rect>), String> {
        let payload = LayerClipboard::parse(json)?;
        if payload.document.nodes.iter().any(|node| {
            node.kind == Kind::Image && !node.image.is_empty() && !has_image(&node.image)
        }) {
            return Err("The copied layers use an image that is missing from this chat. Copy the layers without it, then import the image into this chat.".into());
        }
        let roots: Vec<_> = payload
            .document
            .nodes
            .iter()
            .filter(|n| n.parent.is_none())
            .collect();
        let carries_frame = roots.iter().any(|n| n.kind == Kind::Frame);
        let original = roots
            .iter()
            .map(|n| n.rect)
            .reduce(Rect::union)
            .ok_or("The clipboard contains no design layers.")?;
        let footprint = payload
            .document
            .resolve()
            .into_iter()
            .filter_map(visible_rect)
            .reduce(Rect::union);
        let visual = footprint.unwrap_or(original);
        let selected = selected.and_then(|id| self.node(id));
        let parent = if into_selected {
            let Some(frame) = selected.filter(|node| node.kind == Kind::Frame) else {
                return Err("Select a destination frame to paste inside it.".into());
            };
            if self.layer_locked(frame.id) {
                return Err("Unlock the destination frame before pasting inside it.".into());
            }
            Some(frame.id)
        } else {
            selected
                .and_then(|node| {
                    if node.kind == Kind::Frame && !carries_frame {
                        Some(node.id)
                    } else {
                        node.parent
                    }
                })
                .filter(|&id| !self.layer_locked(id))
        };

        if let Some(parent) = parent {
            let region = self
                .resolve()
                .into_iter()
                .find(|r| r.id == parent)
                .and_then(visible_rect);
            if let Some(region) = region {
                // Align the visible footprint, not just the root rectangle.
                // Unclipped children are allowed to extend beyond their frame.
                let pad_x = ((region.w - visual.w).max(0.) * 0.5).min(24.);
                let pad_y = ((region.h - visual.h).max(0.) * 0.5).min(24.);
                let at = (
                    region.x + pad_x - (visual.x - original.x),
                    region.y + pad_y - (visual.y - original.y),
                );
                let mut trial = self.clone();
                let ids = trial.paste_clipboard(&payload, Some(parent), Some(at))?;
                let (bounds, clipped) = trial.paste_footprint(&ids);
                if !clipped && (bounds.is_some() || footprint.is_none()) {
                    *self = trial;
                    return Ok((ids, bounds));
                }
            }
            if into_selected {
                return Err("Pasting here would clip the design. Enlarge the destination or turn off clipping, then try again.".into());
            }
        }

        let next_to_board = carries_frame
            .then(|| {
                self.resolve()
                    .into_iter()
                    .filter_map(visible_rect)
                    .reduce(Rect::union)
            })
            .flatten();
        let (left, top) = if let Some(board) = next_to_board {
            let mut cursor = selected;
            while let Some(container) = cursor
                .and_then(|node| node.parent)
                .and_then(|id| self.node(id))
            {
                cursor = Some(container);
            }
            let y = cursor
                .and_then(|root| self.world_rect(root.id))
                .map_or(board.y, |r| r.y);
            (board.x + board.w + 48., y)
        } else if let Some((x, y)) = view_center {
            (x - visual.w * 0.5, y - visual.h * 0.5)
        } else {
            (visual.x + 24., visual.y + 24.)
        };
        let at = (
            left - (visual.x - original.x),
            top - (visual.y - original.y),
        );
        let ids = self.paste_clipboard(&payload, None, Some(at))?;
        let (bounds, _) = self.paste_footprint(&ids);
        Ok((ids, bounds))
    }

    /// Compare the resolved subtree against its own masks. Intentional
    /// internal clipping is retained; only additional destination masks count
    /// as clipping the paste.
    fn paste_footprint(&self, roots: &[Id]) -> (Option<Rect>, bool) {
        let roots: HashSet<_> = roots.iter().copied().collect();
        let by_id: HashMap<_, _> = self.nodes.iter().map(|node| (node.id, node)).collect();
        let mut own_clips = HashMap::<Id, Option<Rect>>::new();
        let mut bounds: Option<Rect> = None;
        let mut externally_clipped = false;
        for item in self.resolve() {
            if item.hidden {
                continue;
            }
            let Some(node) = by_id.get(&item.id) else {
                continue;
            };
            let own_clip = if roots.contains(&item.id) {
                None
            } else if let Some(mask) = node.parent.and_then(|id| own_clips.get(&id)) {
                *mask
            } else {
                continue;
            };
            let own_visible = clipped_rect(item.rect, own_clip);
            let actual = visible_rect(item);
            if let Some(visible) = actual {
                bounds = Some(bounds.map_or(visible, |b| b.union(visible)));
            }
            externally_clipped |= own_visible
                .is_some_and(|expected| actual.is_none_or(|actual| !covers(actual, expected)));
            let child_clip = if node.clip {
                Some(clipped_rect(item.rect, own_clip).unwrap_or_default())
            } else {
                own_clip
            };
            own_clips.insert(item.id, child_clip);
        }
        (bounds, externally_clipped)
    }

    /// Paste editable subtrees as new IDs. In free placement, at is the
    /// desired world-space origin of the entire selection; when omitted the
    /// payload is offset from its original position. A stack determines
    /// placement by its own flow. Errors leave the destination unchanged.
    #[cfg(test)]
    pub fn paste_layers(
        &mut self,
        json: &str,
        parent: Option<Id>,
        at: Option<(f32, f32)>,
    ) -> Result<Vec<Id>, String> {
        self.paste_clipboard(&LayerClipboard::parse(json)?, parent, at)
    }

    fn paste_clipboard(
        &mut self,
        payload: &LayerClipboard,
        parent: Option<Id>,
        at: Option<(f32, f32)>,
    ) -> Result<Vec<Id>, String> {
        let origin = if let Some(id) = parent {
            if self.node(id).is_none_or(|node| node.kind != Kind::Frame) {
                return Err("Paste requires an existing destination frame.".into());
            }
            self.world_rect(id)
                .ok_or("The destination frame has no layout.")?
        } else {
            Rect::default()
        };
        let nodes = &payload.document.nodes;
        let bounds = nodes
            .iter()
            .filter(|n| n.parent.is_none())
            .map(|n| n.rect)
            .reduce(Rect::union)
            .ok_or("The clipboard contains no design layers.")?;
        let (x, y) = at.unwrap_or((bounds.x + 24., bounds.y + 24.));
        let dx = (x - bounds.x) - origin.x;
        let dy = (y - bounds.y) - origin.y;
        let next = self
            .next_id
            .checked_add(nodes.len() as Id)
            .filter(|&id| id <= i64::MAX as Id)
            .ok_or("This design is out of layer IDs.")?;
        let ids: HashMap<_, _> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, self.next_id + i as Id))
            .collect();
        let mut pasted = Vec::new();
        let mut additions = Vec::with_capacity(nodes.len());
        for mut node in nodes.iter().cloned() {
            node.id = ids[&node.id];
            if let Some(old_parent) = node.parent {
                node.parent = Some(ids[&old_parent]);
            } else {
                node.parent = parent;
                node.rect.x += dx;
                node.rect.y += dy;
                node.rebase_constraints(node.rect, origin);
                if !node.rect.valid() {
                    return Err("The layers cannot be pasted at this position.".into());
                }
                pasted.push(node.id);
            }
            additions.push(node);
        }
        self.nodes.extend(additions);
        self.next_id = next;
        Ok(pasted)
    }

    /// Validate before loading or replacing a saved document. A reachable
    /// tree must contain every node exactly once, regardless of flat order.
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.version != VERSION {
            return Err(format!(
                "Unsupported design document version: {}",
                self.version
            ));
        }
        if self.next_id == 0 || self.next_id > i64::MAX as u64 {
            return Err("Invalid next layer ID".into());
        }
        let mut types = HashMap::new();
        for node in &self.nodes {
            if node.id == 0 || node.id >= self.next_id || types.insert(node.id, node.kind).is_some()
            {
                return Err("Invalid or duplicate layer ID".into());
            }
            if !node.rect.valid()
                || node.fill > 0xFFFFFF
                || !is_valid_spacing(node.padding)
                || node.padding_sides.is_some_and(|padding| !padding.valid())
                || !node.limits_are_valid()
                || !node.constraints.valid()
                || !is_valid_spacing(node.gap)
                || !(0. ..=1_000_000.).contains(&node.font_size)
                || node.font_size <= 0.
                || !node.appearance.valid()
            {
                return Err(format!("Invalid layer geometry or style: {}", node.id));
            }
        }
        if self.nodes.iter().any(|n| {
            n.parent
                .is_some_and(|p| types.get(&p) != Some(&Kind::Frame))
        }) {
            return Err("Layer parent is missing or not a frame".into());
        }
        if self.tree().0.len() != self.nodes.len() {
            return Err("Cyclic design layer tree".into());
        }
        Ok(())
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        let doc: Self = serde_json::from_str(json).map_err(|e| e.to_string())?;
        doc.validate()?;
        Ok(doc)
    }

    pub fn to_json(&self) -> Result<String, String> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }

    /// Two editable examples rather than one scaled-down bitmap. Resize an
    /// outer frame and the card, cover and text boxes follow its inner width.
    #[cfg(test)]
    pub fn sample() -> Self {
        let mut doc = Self::default();
        for (name, bounds, mobile) in [
            ("Desktop", Rect::new(0., 0., 1440., 960.), false),
            ("Mobile", Rect::new(1540., 0., 390., 844.), true),
        ] {
            let frame = doc.add(Kind::Frame, None, bounds);
            let layer = doc.node_mut(frame).unwrap();
            layer.name = name.into();
            layer.layout = Layout::Vertical;
            layer.padding = if mobile { 20. } else { 56. };
            layer.gap = if mobile { 26. } else { 32. };
            layer.fill = 0xf2f2ee;
            let w = bounds.w - 2. * layer.padding;
            let header = doc.add(Kind::Text, Some(frame), Rect::new(0., 0., w, 44.));
            let layer = doc.node_mut(header).unwrap();
            layer.text = "Fieldwork".into();
            layer.name = "Masthead".into();
            layer.font_size = if mobile { 25. } else { 32. };
            layer.fill = 0x1e3029;
            layer.width = Sizing::Fill;

            let card = doc.add(Kind::Frame, Some(frame), Rect::new(0., 80., w, 640.));
            let layer = doc.node_mut(card).unwrap();
            layer.name = "Feature card".into();
            layer.layout = Layout::Vertical;
            layer.width = Sizing::Fill;
            layer.height = Sizing::Hug;
            layer.padding = if mobile { 16. } else { 28. };
            layer.gap = if mobile { 12. } else { 18. };
            let inner = w - 2. * layer.padding;
            let cover = doc.add(
                Kind::Image,
                Some(card),
                Rect::new(0., 0., inner, if mobile { 320. } else { 480. }),
            );
            let image = doc.node_mut(cover).unwrap();
            image.name = "Cover".into();
            image.image = "sample-hero".into();
            image.fill = 0xdce6de;
            image.width = Sizing::Fill;
            for (name, text, size, fill) in [
                (
                    "Issue",
                    "01   /   FIELD NOTES",
                    if mobile { 12. } else { 17. },
                    0xa65338,
                ),
                (
                    "Title",
                    "The quiet hour",
                    if mobile { 30. } else { 52. },
                    0x1e3029,
                ),
                (
                    "Caption",
                    "A study in light, color and place.",
                    if mobile { 15. } else { 22. },
                    0x69746d,
                ),
            ] {
                let id = doc.add(Kind::Text, Some(card), Rect::new(0., 0., inner, size * 1.4));
                let label = doc.node_mut(id).unwrap();
                label.name = name.into();
                label.text = text.into();
                label.width = Sizing::Fill;
                label.font_size = size;
                label.fill = fill;
            }
            let rule = doc.add(Kind::Rect, Some(frame), Rect::new(0., 780., w, 2.));
            let line = doc.node_mut(rule).unwrap();
            line.name = "Divider".into();
            line.fill = 0xb6c0b9;
            line.width = Sizing::Fill;
        }
        doc
    }
}

/// The editor records the *pre-gesture* state once on completion, so
/// hundreds of pointer events remain one reversible action.
#[derive(Default)]
pub struct History {
    past: VecDeque<Document>,
    future: Vec<Document>,
}

impl History {
    pub fn record(&mut self, before: Document) {
        if self.past.len() >= HISTORY_LIMIT {
            self.past.pop_front();
        }
        self.past.push_back(before);
        self.future.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(mut previous) = self.past.pop_back() else {
            return false;
        };
        // Chat references outlive undo; never assign a previously used ID
        // to a different layer when an edit branches away from redo.
        previous.next_id = previous.next_id.max(doc.next_id);
        self.future.push(std::mem::replace(doc, previous));
        true
    }

    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(mut next) = self.future.pop() else {
            return false;
        };
        next.next_id = next.next_id.max(doc.next_id);
        self.past.push_back(std::mem::replace(doc, next));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_is_inherited_but_does_not_change_positions() {
        let mut doc = Document::default();
        let outer = doc.add(Kind::Frame, None, Rect::new(10., 20., 100., 100.));
        let inner = doc.add(Kind::Frame, Some(outer), Rect::new(80., 0., 80., 80.));
        let leaf = doc.add(Kind::Rect, Some(inner), Rect::new(-5., 10., 50., 30.));
        let r = doc.resolve()[2];
        assert_eq!(r.depth, 2);
        assert_eq!(r.rect, Rect::new(85., 30., 50., 30.));
        assert_eq!(r.clip, Some(Rect::new(90., 20., 20., 80.)));
        assert_eq!(doc.hit_test(88., 40.), Some(outer));
        assert_eq!(doc.hit_test(90., 40.), Some(leaf));
        assert_eq!(doc.hit_test(110., 40.), None);
        doc.node_mut(outer).unwrap().clip = false;
        assert_eq!(doc.hit_test(114., 40.), Some(leaf));
        assert_eq!(doc.world_rect(leaf), Some(r.rect));
        doc.node_mut(outer).unwrap().clip = true;
        doc.node_mut(inner).unwrap().rect.x = 130.;
        assert_eq!(doc.resolve()[2].clip, Some(Rect::default()));
        assert_eq!(doc.hit_test(145., 40.), None);
    }

    #[test]
    fn reparent_free_frame_preserves_subtree_and_rejects_cycles() {
        let mut doc = Document::default();
        let a = doc.add(Kind::Frame, None, Rect::new(80., 85., 40., 40.));
        let child = doc.add(Kind::Frame, Some(a), Rect::new(5., 3., 18., 20.));
        let leaf = doc.add(Kind::Text, Some(child), Rect::new(5., 2., 10., 12.));
        let dest = doc.add(Kind::Frame, None, Rect::new(40., 30., 200., 200.));
        let position = doc.world_rect(leaf);
        assert!(!doc.reparent(a, Some(child)));
        assert!(!doc.reparent(child, Some(child)));
        assert!(!doc.reparent(a, Some(leaf)));
        assert!(!doc.reparent(a, Some(9000)));
        assert!(doc.reparent(child, Some(dest)));
        assert_eq!(doc.node(child).unwrap().rect, Rect::new(45., 58., 18., 20.));
        assert_eq!(doc.world_rect(leaf), position);
        assert!(doc.reparent(child, None));
        assert_eq!(doc.world_rect(leaf), position);
    }

    #[test]
    fn row_shares_space_after_padding_gap_and_fixed_children() {
        let mut doc = Document::default();
        let row = doc.add(Kind::Frame, None, Rect::new(5., 10., 300., 100.));
        let n = doc.node_mut(row).unwrap();
        n.layout = Layout::Horizontal;
        n.padding = 10.;
        n.gap = 5.;
        doc.add(Kind::Rect, Some(row), Rect::new(0., 0., 50., 40.));
        for _ in 0..2 {
            let id = doc.add(Kind::Rect, Some(row), Rect::new(0., 0., 60., 30.));
            let child = doc.node_mut(id).unwrap();
            child.width = Sizing::Fill;
            child.height = Sizing::Fill;
        }
        let placed = doc.resolve();
        assert_eq!(placed[2].rect, Rect::new(70., 20., 110., 80.));
        assert_eq!(placed[3].rect, Rect::new(185., 20., 110., 80.));
        assert!(doc.set_world_rect(row, Rect::new(5., 10., 400., 140.)));
        assert_eq!(doc.resolve()[3].rect, Rect::new(235., 20., 160., 120.));
        let a = placed[2].id;
        let old = doc.world_rect(a);
        assert!(doc.reparent(a, None));
        assert_eq!(doc.world_rect(a), old);
        assert_eq!(doc.node(a).unwrap().width, Sizing::Fixed);
        assert_eq!(doc.world_rect(placed[3].id).unwrap().w, 325.);
    }

    #[test]
    fn card_hugs_contents_and_tracks_mobile_frame_width() {
        let mut doc = Document::sample();
        let mobile = doc.nodes.iter().find(|n| n.name == "Mobile").unwrap().id;
        let card = doc
            .nodes
            .iter()
            .find(|n| n.parent == Some(mobile) && n.kind == Kind::Frame)
            .unwrap()
            .id;
        let cover = doc
            .nodes
            .iter()
            .find(|n| n.parent == Some(card) && n.kind == Kind::Image)
            .unwrap()
            .id;
        let before = doc.world_rect(card).unwrap();
        let mut viewport = doc.world_rect(mobile).unwrap();
        viewport.w = 430.;
        doc.set_world_rect(mobile, viewport);
        assert_eq!(doc.world_rect(card).unwrap().w, before.w + 40.);
        assert_eq!(doc.world_rect(cover).unwrap().w, 358.);
        doc.node_mut(cover).unwrap().rect.h += 20.;
        assert!((doc.world_rect(card).unwrap().h - before.h - 20.).abs() < 0.001);
    }

    #[test]
    fn duplicate_reorder_delete_and_undo_preserve_ids() {
        let mut doc = Document::default();
        let frame = doc.add(Kind::Frame, None, Rect::new(0., 0., 100., 100.));
        let child = doc.add(Kind::Image, Some(frame), Rect::new(20., 20., 60., 60.));
        let other = doc.duplicate(frame).unwrap();
        let copy = doc.hit_test(50., 50.).unwrap();
        assert_ne!(child, copy);
        assert_eq!(doc.node(copy).unwrap().parent, Some(other));
        assert!(doc.move_layer(frame, true));
        assert_eq!(doc.hit_test(50., 50.), Some(child));
        let mut history = History::default();
        let snapshot = doc.clone();
        doc.remove(frame);
        doc.set_world_rect(other, Rect::new(200., 0., 100., 100.));
        assert_eq!(doc.nodes.len(), 2);
        assert!(doc.node(child).is_none());
        history.record(snapshot.clone());
        let after = doc.clone();
        assert!(history.undo(&mut doc));
        assert_eq!(doc, snapshot);
        assert!(!history.can_undo());
        assert!(history.redo(&mut doc));
        assert_eq!(doc, after);
        assert!(history.undo(&mut doc));
        history.record(doc.clone());
        doc.remove(other);
        assert!(!history.can_redo());
        assert!(doc.node(child).is_some());
    }

    #[test]
    fn indexed_drop_reorders_in_place_or_inserts_into_new_stack() {
        let mut doc = Document::default();
        let a = doc.add(Kind::Frame, None, Rect::new(10., 10., 320., 160.));
        let b = doc.add(Kind::Frame, None, Rect::new(370., 10., 320., 160.));
        doc.set_layout(a, Layout::Horizontal);
        doc.set_layout(b, Layout::Horizontal);
        let make =
            |doc: &mut Document, p| doc.add(Kind::Rect, Some(p), Rect::new(0., 0., 40., 40.));
        let first = make(&mut doc, a);
        let second = make(&mut doc, a);
        let last = make(&mut doc, a);
        let other = make(&mut doc, b);
        assert!(doc.place_at(first, Some(a), 2));
        assert_eq!(doc.world_rect(first).unwrap().x, 130.);
        assert_eq!(doc.world_rect(second).unwrap().x, 26.);
        assert!(!doc.place_at(first, Some(a), usize::MAX));
        assert!(doc.place_at(last, Some(b), 0));
        assert_eq!(doc.node(last).unwrap().parent, Some(b));
        assert_eq!(doc.world_rect(last).unwrap().x, 386.);
        assert_eq!(doc.world_rect(other).unwrap().x, 438.);
        assert!(doc.move_layer(last, true));
        assert_eq!(doc.world_rect(last).unwrap().x, 438.);
        assert!(!doc.place_at(b, Some(last), 0));
    }

    #[test]
    fn turning_a_stack_free_keeps_visible_geometry() {
        let mut doc = Document::default();
        let frame = doc.add(Kind::Frame, None, Rect::new(15., 25., 150., 48.));
        doc.set_layout(frame, Layout::Vertical);
        doc.node_mut(frame).unwrap().height = Sizing::Hug;
        let first = doc.add(Kind::Rect, Some(frame), Rect::new(90., 60., 50., 30.));
        let second = doc.add(Kind::Rect, Some(frame), Rect::new(90., 80., 55., 40.));
        doc.node_mut(first).unwrap().width = Sizing::Fill;
        let before = doc.resolved_by_id();
        assert!(doc.set_layout(frame, Layout::Free));
        assert_eq!(doc.resolved_by_id(), before);
        assert_eq!(doc.node(frame).unwrap().height, Sizing::Fixed);
        assert_eq!(doc.node(first).unwrap().width, Sizing::Fixed);
        assert_eq!(doc.node(second).unwrap().rect.y, 58.);
        assert!(!doc.set_layout(first, Layout::Vertical));
    }

    #[test]
    fn wrap_siblings_preserves_free_geometry_and_relative_order() {
        let mut doc = Document::default();
        let parent = doc.add(Kind::Frame, None, Rect::new(10., 20., 200., 200.));
        let a = doc.add(Kind::Rect, Some(parent), Rect::new(15., 12., 25., 20.));
        let outside = doc.add(Kind::Rect, Some(parent), Rect::new(20., 22., 30., 30.));
        let b = doc.add(Kind::Rect, Some(parent), Rect::new(55., 5., 15., 50.));
        let before = doc.resolved_by_id();
        let wrap = doc.wrap_in_frame(&[b, a, a], Layout::Free).unwrap();
        assert_eq!(doc.node(wrap).unwrap().parent, Some(parent));
        let ids: Vec<_> = doc.resolve().into_iter().map(|node| node.id).collect();
        assert_eq!(ids, [parent, wrap, a, b, outside]);
        assert_eq!(doc.world_rect(a).unwrap(), before[&a]);
        assert_eq!(doc.world_rect(b).unwrap(), before[&b]);
        let unchanged = doc.clone();
        assert!(doc.wrap_in_frame(&[a, outside], Layout::Vertical).is_none());
        assert_eq!(doc, unchanged);
        assert!(doc.to_json().is_ok());
    }

    #[test]
    fn clipboard_rekeys_subtrees_orders_roots_and_keeps_asset_references() {
        let mut doc = Document::default();
        let frame = doc.add(Kind::Frame, None, Rect::new(20., 30., 100., 120.));
        let image = doc.add(Kind::Image, Some(frame), Rect::new(10., 12., 60., 80.));
        doc.node_mut(image).unwrap().image = "sample-hero".into();
        let sibling = doc.add(Kind::Text, None, Rect::new(150., 55., 30., 40.));
        let dest = doc.add(Kind::Frame, None, Rect::new(250., 40., 300., 300.));
        let json = doc.export_layers(&[sibling, image, frame]).unwrap();
        let roots = doc
            .paste_layers(&json, Some(dest), Some((270., 60.)))
            .unwrap();
        assert_eq!(roots.len(), 2);
        assert!(roots.iter().all(|id| *id > dest));
        assert_eq!(doc.node(roots[0]).unwrap().kind, Kind::Frame);
        assert_eq!(doc.node(roots[1]).unwrap().kind, Kind::Text);
        assert_eq!(
            doc.world_rect(roots[0]).unwrap(),
            Rect::new(270., 60., 100., 120.)
        );
        assert_eq!(
            doc.world_rect(roots[1]).unwrap(),
            Rect::new(400., 85., 30., 40.)
        );
        let uploaded = doc
            .nodes
            .iter()
            .find(|node| node.parent == Some(roots[0]))
            .unwrap();
        assert_ne!(uploaded.id, image);
        assert_eq!(uploaded.image, "sample-hero");
        assert_eq!(
            doc.world_rect(uploaded.id).unwrap(),
            Rect::new(280., 72., 60., 80.)
        );
        assert!(doc.to_json().is_ok());

        let before = doc.clone();
        assert!(doc.paste_layers(&json, Some(sibling), None).is_err());
        assert!(
            doc.paste_layers(&json, None, Some((f32::INFINITY, 0.)))
                .is_err()
        );
        assert!(doc.paste_layers("plain text", None, None).is_err());
        let unsafe_reference = json.replace("sample-hero", "../../../file.png");
        assert!(doc.paste_layers(&unsafe_reference, None, None).is_err());
        assert_eq!(doc, before);
    }

    #[test]
    fn clipboard_requires_image_assets_to_exist_in_the_destination_chat() {
        let mut source = Document::default();
        let root = source.add(Kind::Frame, None, Rect::new(0., 0., 500., 400.));
        let picture = source.add(Kind::Image, Some(root), Rect::new(10., 10., 100., 100.));
        let key = "4ac79a47-920d-479d-8e31-c52b0b32d820.png";
        source.node_mut(picture).unwrap().image = key.into();

        let json = source.export_layers(&[root]).unwrap();
        let mut destination = Document::default();
        assert!(
            destination
                .paste_visible_layers_with_images(&json, None, false, None, |_| false)
                .is_err()
        );
        assert_eq!(destination, Document::default());
        assert!(
            destination
                .paste_visible_layers_with_images(&json, None, false, None, |candidate| candidate
                    == key)
                .is_ok()
        );
        assert_eq!(destination.nodes.last().unwrap().image, key);
    }

    #[test]
    fn ordinary_paste_copies_a_whole_artboard_beside_the_board() {
        let mut doc = Document::sample();
        let source = doc.nodes[0].id;
        let last_edge = doc
            .resolve()
            .into_iter()
            .filter_map(visible_rect)
            .map(|r| r.x + r.w)
            .fold(f32::NEG_INFINITY, f32::max);
        let json = doc.export_layers(&[source]).unwrap();
        let original = doc.world_rect(source).unwrap();
        let nested: Vec<_> = doc
            .subtree(source)
            .into_iter()
            .map(|i| doc.nodes[i].clone())
            .collect();
        let (ids, footprint) = doc
            .paste_visible_layers(&json, Some(source), false, Some((10., 10.)))
            .unwrap();
        let copy = ids[0];
        assert_eq!(doc.node(copy).unwrap().parent, None);
        let visible = footprint.unwrap();
        assert!(visible.x > last_edge);
        assert_eq!(visible.w, original.w);
        assert_eq!(visible.h, original.h);
        let pasted = doc.subtree(copy);
        assert_eq!(nested.len(), pasted.len());
        for (before, index) in nested.iter().zip(pasted) {
            let after = &doc.nodes[index];
            assert_ne!(before.id, after.id);
            assert_eq!(
                (&before.name, before.kind, &before.image),
                (&after.name, after.kind, &after.image)
            );
            assert_eq!(before.hidden, after.hidden);
        }
    }

    #[test]
    fn explicit_paste_preserves_off_frame_art_or_rejects_external_clipping() {
        let mut doc = Document::default();
        let source = doc.add(Kind::Frame, None, Rect::new(0., 0., 120., 90.));
        doc.node_mut(source).unwrap().clip = false;
        let art = doc.add(Kind::Image, Some(source), Rect::new(-20., -8., 100., 60.));
        doc.node_mut(art).unwrap().image = "sample-hero".into();
        let target = doc.add(Kind::Frame, None, Rect::new(200., 0., 300., 240.));
        let small = doc.add(Kind::Frame, None, Rect::new(600., 0., 122., 100.));
        let json = doc.export_layers(&[source]).unwrap();
        let before = doc.clone();
        let err = doc
            .paste_visible_layers(&json, Some(small), true, None)
            .unwrap_err();
        assert!(err.contains("clip"), "{err}");
        assert_eq!(doc, before);
        doc.node_mut(target).unwrap().locked = true;
        let err = doc
            .paste_visible_layers(&json, Some(target), true, None)
            .unwrap_err();
        assert!(err.contains("Unlock"), "{err}");
        doc.node_mut(target).unwrap().locked = false;

        let (ids, footprint) = doc
            .paste_visible_layers(&json, Some(target), true, None)
            .unwrap();
        let copy = ids[0];
        assert_eq!(doc.node(copy).unwrap().parent, Some(target));
        let visible = footprint.unwrap();
        assert_eq!(visible, Rect::new(224., 24., 140., 98.));
        let pasted = doc.nodes.iter().find(|n| n.parent == Some(copy)).unwrap();
        assert_eq!(pasted.image, "sample-hero");
        assert_eq!(doc.world_rect(pasted.id).unwrap().x, visible.x);
    }

    #[test]
    fn overflowing_stack_paste_falls_back_unless_user_explicitly_chooses_it() {
        let mut doc = Document::default();
        let stack = doc.add(Kind::Frame, None, Rect::new(0., 0., 120., 60.));
        doc.set_layout(stack, Layout::Vertical);
        let child = doc.add(Kind::Frame, Some(stack), Rect::new(0., 0., 80., 36.));
        let json = doc.export_layers(&[child]).unwrap();
        let before = doc.clone();
        assert!(
            doc.paste_visible_layers(&json, Some(stack), true, None)
                .is_err()
        );
        assert_eq!(doc, before);
        let (ids, bounds) = doc
            .paste_visible_layers(&json, Some(child), false, None)
            .unwrap();
        assert_eq!(doc.node(ids[0]).unwrap().parent, None);
        assert_eq!(bounds.unwrap().h, 36.);
    }

    #[test]
    fn hidden_clipboard_layers_stay_hidden_without_a_reveal_target() {
        let mut doc = Document::default();
        let leaf = doc.add(Kind::Rect, None, Rect::new(0., 0., 40., 40.));
        doc.node_mut(leaf).unwrap().hidden = true;
        let json = doc.export_layers(&[leaf]).unwrap();
        let (ids, bounds) = doc
            .paste_visible_layers(&json, Some(leaf), false, None)
            .unwrap();
        assert!(doc.node(ids[0]).unwrap().hidden);
        assert!(bounds.is_none());
    }

    #[test]
    fn bounded_fill_redistributes_and_preserves_minimum_on_overflow() {
        let mut doc = Document::default();
        let row = doc.add(Kind::Frame, None, Rect::new(0., 0., 110., 90.));
        doc.set_layout(row, Layout::Horizontal);
        let n = doc.node_mut(row).unwrap();
        n.padding = 0.;
        n.gap = 0.;
        let a = doc.add(Kind::Rect, Some(row), Rect::new(0., 0., 30., 20.));
        let b = doc.add(Kind::Rect, Some(row), Rect::new(0., 0., 30., 20.));
        let n = doc.node_mut(a).unwrap();
        n.width = Sizing::Fill;
        n.min_width = Some(80.);
        let n = doc.node_mut(b).unwrap();
        n.width = Sizing::Fill;
        n.max_width = Some(20.);
        assert_eq!(doc.world_rect(a).unwrap().w, 90.);
        assert_eq!(doc.world_rect(b).unwrap().x, 90.);
        assert_eq!(doc.world_rect(b).unwrap().w, 20.);

        doc.set_world_rect(row, Rect::new(0., 0., 60., 90.));
        assert_eq!(doc.world_rect(a).unwrap().w, 80.);
        assert_eq!(doc.world_rect(b).unwrap().w, 1.);
        assert_eq!(doc.hit_test(79., 5.), None); // min size may overflow but stays clipped
        doc.node_mut(a).unwrap().max_width = Some(90.);
        doc.set_world_rect(row, Rect::new(0., 0., 200., 90.));
        assert_eq!(doc.world_rect(a).unwrap().w, 90.);
        assert_eq!(doc.world_rect(b).unwrap().w, 20.);
    }

    #[test]
    fn asymmetric_padding_and_alignment_apply_to_fixed_and_fill_children() {
        let mut doc = Document::default();
        let row = doc.add(Kind::Frame, None, Rect::new(10., 20., 200., 100.));
        doc.set_layout(row, Layout::Horizontal);
        let n = doc.node_mut(row).unwrap();
        n.padding_sides = Some(Insets {
            top: 12.,
            right: 30.,
            bottom: 18.,
            left: 6.,
        });
        n.cross_align = CrossAlign::Center;
        n.gap = 7.;
        let fixed = doc.add(Kind::Rect, Some(row), Rect::new(0., 0., 70., 10.));
        let fill = doc.add(Kind::Rect, Some(row), Rect::new(0., 0., 40., 9.));
        let n = doc.node_mut(fixed).unwrap();
        n.max_width = Some(35.);
        n.min_height = Some(30.);
        let n = doc.node_mut(fill).unwrap();
        n.height = Sizing::Fill;
        n.max_height = Some(40.);
        assert_eq!(doc.world_rect(fixed), Some(Rect::new(16., 52., 35., 30.)));
        assert_eq!(doc.world_rect(fill), Some(Rect::new(58., 47., 40., 40.)));
        doc.node_mut(row).unwrap().cross_align = CrossAlign::End;
        assert_eq!(doc.world_rect(fixed).unwrap().y, 72.);
        assert_eq!(doc.world_rect(fill).unwrap().y, 62.);
    }

    #[test]
    fn hug_measurement_uses_bounded_child_sizes_and_obeys_its_own_limits() {
        let mut doc = Document::default();
        let col = doc.add(Kind::Frame, None, Rect::new(25., 15., 90., 40.));
        doc.set_layout(col, Layout::Vertical);
        let n = doc.node_mut(col).unwrap();
        n.width = Sizing::Hug;
        n.height = Sizing::Hug;
        n.padding_sides = Some(Insets {
            top: 3.,
            right: 7.,
            bottom: 5.,
            left: 11.,
        });
        n.gap = 4.;
        let first = doc.add(Kind::Text, Some(col), Rect::new(0., 0., 100., 25.));
        let n = doc.node_mut(first).unwrap();
        n.max_width = Some(45.);
        n.height = Sizing::Hug;
        n.min_height = Some(30.);
        let second = doc.add(Kind::Rect, Some(col), Rect::new(0., 0., 30., 60.));
        let n = doc.node_mut(second).unwrap();
        n.width = Sizing::Fill;
        n.max_width = Some(28.);
        n.height = Sizing::Fill;
        n.min_height = Some(40.);
        n.max_height = Some(80.);
        assert_eq!(doc.world_rect(col), Some(Rect::new(25., 15., 63., 102.)));
        assert_eq!(doc.world_rect(second), Some(Rect::new(36., 52., 28., 60.)));
        let n = doc.node_mut(col).unwrap();
        n.min_width = Some(80.);
        n.max_height = Some(70.);
        n.cross_align = CrossAlign::End;
        assert_eq!(doc.world_rect(col), Some(Rect::new(25., 15., 80., 70.)));
        assert_eq!(doc.world_rect(first), Some(Rect::new(53., 18., 45., 30.)));
        assert_eq!(doc.world_rect(second), Some(Rect::new(70., 52., 28., 40.)));
    }

    #[test]
    fn version_one_layout_options_roundtrip_with_legacy_defaults_omitted() {
        let mut doc = Document::sample();
        let id = doc.nodes[0].id;
        let legacy = doc.to_json().unwrap();
        for field in [
            "padding_sides",
            "cross_align",
            "constraints",
            "min_width",
            "max_width",
            "min_height",
            "max_height",
        ] {
            assert!(
                !legacy.contains(field),
                "unexpected new field in default JSON: {field}"
            );
        }
        let before = Document::from_json(&legacy).unwrap();
        assert_eq!(before, doc);
        assert_eq!(
            before.node(id).unwrap().effective_padding(),
            Insets::uniform(56.)
        );
        let n = doc.node_mut(id).unwrap();
        n.padding_sides = Some(Insets {
            top: 15.,
            right: 5.,
            bottom: 12.,
            left: 42.,
        });
        n.cross_align = CrossAlign::Center;
        n.min_width = Some(100.);
        n.max_height = Some(800.);
        assert_eq!(Document::from_json(&doc.to_json().unwrap()).unwrap(), doc);
        let clipboard = doc.export_layers(&[id]).unwrap();
        let mut paste = Document::default();
        let pasted = paste.paste_layers(&clipboard, None, None).unwrap()[0];
        let n = paste.node(pasted).unwrap();
        assert_eq!(n.effective_padding().left, 42.);
        assert_eq!(n.cross_align, CrossAlign::Center);
        assert_eq!(n.min_width, Some(100.));
        assert_eq!(n.max_height, Some(800.));

        let mut history = History::default();
        history.record(before);
        assert!(history.undo(&mut doc));
        assert_eq!(doc.to_json().unwrap(), legacy);
    }

    #[test]
    fn rejects_disordered_limits_and_invalid_padding() {
        let mut doc = Document::sample();
        doc.nodes[0].min_width = Some(300.);
        doc.nodes[0].max_width = Some(299.);
        assert!(doc.to_json().is_err());
        doc.nodes[0].max_width = Some(300.);
        assert!(doc.to_json().is_ok());
        doc.nodes[0].min_height = Some(0.);
        assert!(doc.to_json().is_err());
        doc.nodes[0].min_height = None;
        doc.nodes[0].padding_sides = Some(Insets::uniform(-1.));
        assert!(doc.to_json().is_err());
        doc.nodes[0].padding_sides = Some(Insets::uniform(f32::INFINITY));
        assert!(doc.to_json().is_err());
    }

    #[test]
    fn json_roundtrips_and_invalid_documents_are_not_loaded() {
        let doc = Document::sample();
        let json = doc.to_json().unwrap();
        assert_eq!(Document::from_json(&json).unwrap(), doc);
        for corrupt in [
            ("version", serde_json::json!(2)),
            ("next_id", serde_json::json!(1)),
        ] {
            let mut value = serde_json::to_value(&doc).unwrap();
            value[corrupt.0] = corrupt.1;
            assert!(Document::from_json(&value.to_string()).is_err());
        }
        let mut bad = doc.clone();
        bad.nodes[0].parent = Some(bad.nodes[0].id);
        assert!(Document::from_json(&serde_json::to_string(&bad).unwrap()).is_err());
        let mut bad = doc.clone();
        bad.nodes[1].id = bad.nodes[0].id;
        assert!(Document::from_json(&serde_json::to_string(&bad).unwrap()).is_err());
        let mut bad = doc;
        bad.nodes[0].rect.x = f32::NAN;
        assert!(bad.to_json().is_err());
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;

    #[test]
    fn hide_reflows_a_stack_and_inherits_through_descendants() {
        let mut doc = Document::default();
        let stack = doc.add(Kind::Frame, None, Rect::new(0., 0., 240., 200.));
        doc.node_mut(stack).unwrap().layout = Layout::Horizontal;
        let hidden = doc.add(Kind::Frame, Some(stack), Rect::new(0., 0., 60., 60.));
        let descendant = doc.add(Kind::Rect, Some(hidden), Rect::new(0., 0., 18., 18.));
        let sibling = doc.add(Kind::Rect, Some(stack), Rect::new(0., 0., 50., 50.));
        assert_eq!(doc.world_rect(sibling).unwrap().x, 88.);
        doc.node_mut(hidden).unwrap().hidden = true;
        let resolved = doc.resolve();
        assert!(resolved.iter().find(|n| n.id == descendant).unwrap().hidden);
        assert_eq!(doc.world_rect(sibling).unwrap().x, 16.);
        doc.node_mut(hidden).unwrap().hidden = false;
        assert_eq!(doc.world_rect(sibling).unwrap().x, 88.);
    }

    #[test]
    fn inherited_lock_does_not_hide_or_reflow_and_round_trips() {
        let mut doc = Document::default();
        let parent = doc.add(Kind::Frame, None, Rect::new(0., 0., 200., 200.));
        let child = doc.add(Kind::Rect, Some(parent), Rect::new(20., 20., 40., 60.));
        let old = doc.world_rect(child);
        doc.node_mut(parent).unwrap().locked = true;
        assert!(doc.layer_locked(child) && !doc.layer_hidden(child));
        assert_eq!(doc.world_rect(child), old);
        let json = doc.to_json().unwrap();
        assert_eq!(json.matches("\"locked\":").count(), 1);
        assert!(!json.contains("\"hidden\":"));
        let loaded = Document::from_json(&json).unwrap();
        assert!(loaded.layer_locked(child));
        assert_eq!(loaded.world_rect(child), old);
    }
}

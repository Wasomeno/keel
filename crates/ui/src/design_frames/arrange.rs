//! Multi-layer arrangement. UI transactions use the same history/persistence
//! boundary as other edits, and the geometry is independent of GPUI.

use crate::view::tooltip::TooltipExt;
use crate::style::zpx;
use gpui::{Context, IntoElement, Role, div, prelude::*};
use keel_theme::Tokens;

use crate::style::c;

use super::{DesignEditor, EditorHint, button};
use geometry::{Action, Arrangement};

impl DesignEditor {
    pub(super) fn arrangement_controls(
        &self,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let controls = div()
            .id("multi-arrange")
            .role(Role::Group)
            .aria_label("Arrange selection")
            .px(crate::style::Space::Lg.px())
            .pb(crate::style::Space::Md.px())
            .flex()
            .flex_col()
            .gap(crate::style::Space::Xs.px());
        let ids = self.selection_ids();
        if let Err(reason) = Arrangement::scope(&self.document, &ids) {
            return controls.child(
                div()
                    .text_size(zpx(crate::style::CAPTION.size))
                    .text_color(c(t.text_muted))
                    .child(reason),
            );
        }
        controls
            .child(
                div()
                    .text_color(c(t.text_muted))
                    .text_size(zpx(crate::style::CAPTION.size))
                    .child("Align"),
            )
            .children(
                [
                    [
                        (
                            "selection-align-left",
                            "Left",
                            "Align left edges",
                            Action::Left,
                        ),
                        (
                            "selection-align-center-x",
                            "Center",
                            "Align horizontal centers",
                            Action::CenterX,
                        ),
                        (
                            "selection-align-right",
                            "Right",
                            "Align right edges",
                            Action::Right,
                        ),
                    ],
                    [
                        ("selection-align-top", "Top", "Align top edges", Action::Top),
                        (
                            "selection-align-center-y",
                            "Middle",
                            "Align vertical centers",
                            Action::CenterY,
                        ),
                        (
                            "selection-align-bottom",
                            "Bottom",
                            "Align bottom edges",
                            Action::Bottom,
                        ),
                    ],
                ]
                .into_iter()
                .map(|row| {
                    div().flex().gap(crate::style::Space::Xs.px()).children(row.into_iter().map(
                        |(id, label, tooltip, action)| {
                            arrange_button(id, label, tooltip, true, t).on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.arrange_selection(action, window, cx);
                                },
                            ))
                        },
                    ))
                }),
            )
            .child(
                div()
                    .pt(crate::style::Space::Xs.px())
                    .text_color(c(t.text_muted))
                    .text_size(zpx(crate::style::CAPTION.size))
                    .child("Space evenly"),
            )
            .child(
                div().flex().gap(crate::style::Space::Xs.px()).children(
                    [
                        (
                            "selection-distribute-x",
                            "Horizontal",
                            "Distribute horizontal gaps",
                            Action::DistributeX,
                        ),
                        (
                            "selection-distribute-y",
                            "Vertical",
                            "Distribute vertical gaps",
                            Action::DistributeY,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, tooltip, action)| {
                        let enabled = ids.len() >= 3;
                        arrange_button(id, label, tooltip, enabled, t).when(enabled, |b| {
                            b.on_click(cx.listener(move |this, _, window, cx| {
                                this.arrange_selection(action, window, cx);
                            }))
                        })
                    }),
                ),
            )
            .child(
                arrange_button(
                    "selection-tidy",
                    "Tidy up",
                    "Even up a grid, or space an irregular selection along its wider axis",
                    ids.len() >= 3,
                    t,
                )
                .when(ids.len() >= 3, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.arrange_selection(Action::Tidy, window, cx);
                    }))
                }),
            )
    }

    fn arrange_selection(
        &mut self,
        action: Action,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.is_some() {
            return;
        }
        let ids = self.selection_ids();
        let plan = Arrangement::collect(&self.document, &ids).and_then(|a| a.plan(action));
        match plan {
            Ok(plan) if !plan.is_empty() => {
                let before = self.document.clone();
                plan.apply(&mut self.document);
                self.finish_edit(before, window, cx);
                // Cmd/Ctrl+Z stays scoped to Design Frames immediately after
                // a Properties button rather than going to the chat composer.
                self.focus(window, cx);
            }
            Err(reason) => {
                self.error = Some(reason.into());
                cx.notify();
            }
            _ => (),
        }
    }
}

fn arrange_button(
    id: &'static str,
    label: &'static str,
    tooltip: &'static str,
    enabled: bool,
    t: Tokens,
) -> gpui::Stateful<gpui::Div> {
    button(id, label, enabled, t)
        .accessibility_id(id)
        .aria_label(tooltip)
        .flex_1()
        .min_w_0()
        .justify_center()
        .px(crate::style::Space::Xs.px())
        .bg(c(t.input))
        .text_size(zpx(crate::style::CAPTION.size))
        .when(enabled, |b| {
            b.focus(|b| b.border_1().border_color(c(t.focus)))
                .keel_tooltip(move |_, cx| cx.new(|_| EditorHint::new(tooltip, t)).into())
        })
}

mod geometry {
    use std::collections::{HashMap, HashSet};

    use super::super::{
        constraints::AxisConstraint,
        model::{Document, Id, Layout, Rect, Sizing},
    };

    const MIN_SPAN: f32 = 0.001;
    const MAX_LOCAL_COORDINATE: f32 = 100_000_000.;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub(super) enum Action {
        Left,
        CenterX,
        Right,
        Top,
        CenterY,
        Bottom,
        DistributeX,
        DistributeY,
        Tidy,
    }

    #[derive(Clone, Copy)]
    struct Item {
        id: Id,
        rect: Rect,
    }

    pub(super) struct Arrangement {
        items: Vec<Item>,
        parent: Option<Rect>,
    }

    struct Move {
        id: Id,
        x: Option<f32>,
        y: Option<f32>,
        size: (f32, f32),
    }

    pub(super) struct Plan {
        moves: Vec<Move>,
        parent: Option<Rect>,
    }

    impl Arrangement {
        pub(super) fn scope(doc: &Document, ids: &[Id]) -> Result<Option<Id>, &'static str> {
            if ids.len() < 2 {
                return Err("Select at least two layers to arrange them.");
            }
            let ids: HashSet<_> = ids.iter().copied().collect();
            if ids.len() < 2 {
                return Err("Select at least two layers to arrange them.");
            }
            let mut selected = doc.nodes.iter().filter(|node| ids.contains(&node.id));
            let parent = selected
                .next()
                .ok_or("There are no layers to arrange.")?
                .parent;
            if selected.any(|node| node.parent != parent) {
                return Err("Select layers with the same parent to arrange them.");
            }
            if let Some(parent) = parent {
                if doc
                    .node(parent)
                    .is_none_or(|node| node.layout != Layout::Free)
                {
                    return Err("Row and column layouts arrange their own children.");
                }
                if doc.layer_hidden(parent) || doc.layer_locked(parent) {
                    return Err("Show and unlock the parent frame to arrange its layers.");
                }
            }
            let mut found = 0;
            for node in doc.nodes.iter().filter(|n| ids.contains(&n.id)) {
                found += 1;
                if node.hidden || node.locked {
                    return Err("Show and unlock the selected layers to arrange them.");
                }
                if parent.is_some() && (node.width == Sizing::Fill || node.height == Sizing::Fill) {
                    return Err(
                        "Switch Fill dimensions to Fixed or Hug before arranging these layers.",
                    );
                }
            }
            if found != ids.len() {
                return Err("One of the selected layers no longer exists.");
            }
            Ok(parent)
        }

        pub(super) fn collect(doc: &Document, ids: &[Id]) -> Result<Self, &'static str> {
            let parent_id = Self::scope(doc, ids)?;
            let ids: HashSet<_> = ids.iter().copied().collect();
            let mut parent = None;
            let mut items = Vec::with_capacity(ids.len());
            for placed in doc.resolve() {
                if Some(placed.id) == parent_id {
                    parent = Some(placed.rect);
                }
                if ids.contains(&placed.id) {
                    items.push(Item {
                        id: placed.id,
                        rect: placed.rect,
                    });
                }
            }
            if items.len() != ids.len() || parent_id.is_some() != parent.is_some() {
                return Err("Could not resolve the selected layers.");
            }
            Ok(Self { items, parent })
        }

        pub(super) fn plan(self, action: Action) -> Result<Plan, &'static str> {
            let mut result = self.items.clone();
            let bounds = extent(&result);
            match action {
                Action::Left | Action::CenterX | Action::Right => {
                    for item in &mut result {
                        item.rect.x = match action {
                            Action::Left => bounds.x,
                            Action::CenterX => bounds.x + (bounds.w - item.rect.w) * 0.5,
                            _ => bounds.x + bounds.w - item.rect.w,
                        };
                    }
                }
                Action::Top | Action::CenterY | Action::Bottom => {
                    for item in &mut result {
                        item.rect.y = match action {
                            Action::Top => bounds.y,
                            Action::CenterY => bounds.y + (bounds.h - item.rect.h) * 0.5,
                            _ => bounds.y + bounds.h - item.rect.h,
                        };
                    }
                }
                Action::DistributeX | Action::DistributeY | Action::Tidy => {
                    if result.len() < 3 {
                        return Err("Select at least three layers to space them evenly.");
                    }
                    match action {
                        Action::Tidy => tidy(&mut result, bounds),
                        _ => distribute(&mut result, action == Action::DistributeX, true)?,
                    }
                }
            }
            let origin = self.parent.unwrap_or_default();
            let mut moves = Vec::new();
            for (before, after) in self.items.into_iter().zip(result) {
                let x = position_edit(before.rect.x, after.rect.x, origin.x)?;
                let y = position_edit(before.rect.y, after.rect.y, origin.y)?;
                if x.is_some() || y.is_some() {
                    moves.push(Move {
                        id: before.id,
                        x,
                        y,
                        size: (before.rect.w, before.rect.h),
                    });
                }
            }
            Ok(Plan {
                moves,
                parent: self.parent,
            })
        }
    }

    impl Plan {
        pub(super) fn is_empty(&self) -> bool {
            self.moves.is_empty()
        }

        /// Use the original layout for every sibling in the transaction.
        /// Mirror a position-only set_world_rect edit, including constraint
        /// rebasing, without resolving between siblings or changing sizes.
        pub(super) fn apply(self, doc: &mut Document) {
            let moves: HashMap<_, _> = self.moves.into_iter().map(|m| (m.id, m)).collect();
            for node in doc.nodes.iter_mut() {
                let Some(m) = moves.get(&node.id) else {
                    continue;
                };
                if let Some(x) = m.x {
                    node.rect.x = x;
                    if let Some(parent) = self.parent
                        && node.constraints.horizontal != AxisConstraint::Start
                    {
                        node.constraints.rebase_x(parent.w);
                        if node.width == Sizing::Fixed {
                            node.rect.w = m.size.0;
                        }
                    }
                }
                if let Some(y) = m.y {
                    node.rect.y = y;
                    if let Some(parent) = self.parent
                        && node.constraints.vertical != AxisConstraint::Start
                    {
                        node.constraints.rebase_y(parent.h);
                        if node.height == Sizing::Fixed {
                            node.rect.h = m.size.1;
                        }
                    }
                }
            }
        }
    }

    fn position_edit(old: f32, new: f32, origin: f32) -> Result<Option<f32>, &'static str> {
        if (new - old).abs() <= MIN_SPAN {
            return Ok(None);
        }
        let local = new - origin;
        if !local.is_finite() || local.abs() > MAX_LOCAL_COORDINATE {
            Err("This arrangement would move layers outside the design coordinate limit.")
        } else {
            Ok(Some(local))
        }
    }

    fn extent(items: &[Item]) -> Rect {
        let x = items.iter().map(|n| n.rect.x).fold(f32::INFINITY, f32::min);
        let y = items.iter().map(|n| n.rect.y).fold(f32::INFINITY, f32::min);
        let right = items
            .iter()
            .map(|n| n.rect.x + n.rect.w)
            .fold(f32::NEG_INFINITY, f32::max);
        let bottom = items
            .iter()
            .map(|n| n.rect.y + n.rect.h)
            .fold(f32::NEG_INFINITY, f32::max);
        Rect::new(x, y, right - x, bottom - y)
    }

    fn axis(rect: Rect, horizontal: bool) -> (f32, f32) {
        if horizontal {
            (rect.x, rect.w)
        } else {
            (rect.y, rect.h)
        }
    }

    fn set_position(rect: &mut Rect, horizontal: bool, start: f32) {
        if horizontal {
            rect.x = start
        } else {
            rect.y = start
        }
    }

    /// Distribute pins both exterior layers, including with mixed widths.
    /// A signed gap is valid for overlaps only if the resulting order is
    /// still monotone. Tidy may grow the span instead to resolve overlap.
    fn distribute(
        items: &mut [Item],
        horizontal: bool,
        pin_exterior: bool,
    ) -> Result<(), &'static str> {
        let (start, span) = axis(extent(items), horizontal);
        let mut order: Vec<_> = (0..items.len()).collect();
        order.sort_by(|&a, &b| {
            let pos = |i: usize| axis(items[i].rect, horizontal).0;
            pos(a)
                .total_cmp(&pos(b))
                .then_with(|| items[a].id.cmp(&items[b].id))
        });
        if pin_exterior {
            let last = *order
                .iter()
                .max_by(|&&a, &&b| {
                    let edge = |i: usize| {
                        let (leading, size) = axis(items[i].rect, horizontal);
                        f64::from(leading) + f64::from(size)
                    };
                    edge(a).total_cmp(&edge(b))
                })
                .unwrap();
            let offset = order.iter().position(|&i| i == last).unwrap();
            if offset == 0 {
                return Err(
                    "One layer spans the selection. Move its outer layers apart or use Tidy up.",
                );
            }
            order.remove(offset);
            order.push(last);
        }
        let sizes = order.iter().map(|&i| axis(items[i].rect, horizontal).1);
        let gap = track_gap(sizes.clone(), span);
        // If a negative gap would either reverse leading edges or move a
        // trailing edge beyond the next layer, the fixed span cannot be
        // distributed without changing what the exterior layers are.
        if pin_exterior && sizes.clone().any(|size| f64::from(size) + gap < -0.001) {
            return Err("These layers overlap too much to distribute in place. Try Tidy up.");
        }
        let gap = if pin_exterior { gap } else { gap.max(0.) };
        let count = order.len();
        for (offset, (&i, origin)) in order
            .iter()
            .zip(track_starts_with_gap(sizes, start, gap))
            .enumerate()
        {
            if !pin_exterior || (offset > 0 && offset + 1 < count) {
                set_position(&mut items[i].rect, horizontal, origin);
            }
        }
        Ok(())
    }

    fn track_gap(sizes: impl Iterator<Item = f32> + Clone, span: f32) -> f64 {
        let count = sizes.clone().count();
        if count < 2 {
            return 0.;
        }
        let total = sizes.map(f64::from).sum::<f64>();
        (f64::from(span) - total) / (count - 1) as f64
    }

    fn track_starts(sizes: impl Iterator<Item = f32> + Clone, bounds: (f32, f32)) -> Vec<f32> {
        let gap = track_gap(sizes.clone(), bounds.1).max(0.);
        track_starts_with_gap(sizes, bounds.0, gap)
    }

    fn track_starts_with_gap(sizes: impl Iterator<Item = f32>, start: f32, gap: f64) -> Vec<f32> {
        let mut next = f64::from(start);
        sizes
            .map(|size| {
                let start = next;
                next += f64::from(size) + gap;
                start as f32
            })
            .collect()
    }

    fn tidy(items: &mut [Item], bounds: Rect) {
        if let Some(grid) = detect_grid(items) {
            let x = track_starts(grid.col_sizes.iter().copied(), (bounds.x, bounds.w));
            let y = track_starts(grid.row_sizes.iter().copied(), (bounds.y, bounds.h));
            for (i, col, row) in grid.cells {
                items[i].rect.x = x[col];
                items[i].rect.y = y[row];
            }
        } else {
            // Only move the dominant axis for irregular selections: never
            // merge separate rows into one line.
            let x = center_spread(items, true);
            let y = center_spread(items, false);
            let _ = distribute(items, x >= y, false);
        }
    }

    fn center_spread(items: &[Item], horizontal: bool) -> f32 {
        let values = items.iter().map(|n| {
            let (start, size) = axis(n.rect, horizontal);
            start + size * 0.5
        });
        values.clone().fold(f32::NEG_INFINITY, f32::max) - values.fold(f32::INFINITY, f32::min)
    }

    struct Grid {
        col_sizes: Vec<f32>,
        row_sizes: Vec<f32>,
        cells: Vec<(usize, usize, usize)>,
    }

    fn overlap(a: (f32, f32), b: (f32, f32)) -> f32 {
        ((a.0 + a.1).min(b.0 + b.1) - a.0.max(b.0)).max(0.) / a.1.min(b.1)
    }

    /// Recognize rows from coincident vertical bands. A reference row with
    /// the most items supplies columns; every other item must match exactly
    /// one column without reusing it. Ragged rows keep intentional holes.
    fn detect_grid(items: &[Item]) -> Option<Grid> {
        let mut order: Vec<_> = (0..items.len()).collect();
        order.sort_by(|&a, &b| {
            let y = |i: usize| items[i].rect.y + items[i].rect.h * 0.5;
            y(a).total_cmp(&y(b))
                .then_with(|| items[a].id.cmp(&items[b].id))
        });
        let mut rows: Vec<Vec<usize>> = Vec::new();
        for i in order {
            let y = axis(items[i].rect, false);
            if let Some(row) = rows.last_mut()
                && overlap(axis(items[row[0]].rect, false), y) >= 0.5
            {
                row.push(i);
            } else {
                rows.push(vec![i]);
            }
        }
        if rows.len() < 2 || rows.iter().filter(|row| row.len() >= 2).count() < 2 {
            return None;
        }
        for row in &mut rows {
            row.sort_by(|&a, &b| items[a].rect.x.total_cmp(&items[b].rect.x));
        }
        let reference = rows.iter().max_by_key(|row| row.len())?;
        let columns: Vec<_> = reference
            .iter()
            .map(|&i| axis(items[i].rect, true))
            .collect();
        let mut grid = Grid {
            col_sizes: vec![0.; columns.len()],
            row_sizes: vec![0.; rows.len()],
            cells: Vec::with_capacity(items.len()),
        };
        for (y, row) in rows.into_iter().enumerate() {
            let mut last = None;
            for i in row {
                let rect = items[i].rect;
                let mut options = columns
                    .iter()
                    .enumerate()
                    .filter(|(_, col)| overlap(**col, axis(rect, true)) >= 0.5);
                let (x, _) = options.next()?;
                if options.next().is_some() || last.is_some_and(|last| x <= last) {
                    return None;
                }
                last = Some(x);
                grid.col_sizes[x] = grid.col_sizes[x].max(rect.w);
                grid.row_sizes[y] = grid.row_sizes[y].max(rect.h);
                grid.cells.push((i, x, y));
            }
        }
        Some(grid)
    }

    #[cfg(test)]
    mod tests {
        use super::super::super::model::{History, Kind};
        use super::*;

        fn add_layout(rects: &[Rect]) -> (Document, Vec<Id>) {
            let mut doc = Document::default();
            let ids = rects
                .iter()
                .map(|&r| doc.add(Kind::Rect, None, r))
                .collect();
            (doc, ids)
        }

        fn apply(doc: &mut Document, ids: &[Id], action: Action) {
            Arrangement::collect(doc, ids)
                .unwrap()
                .plan(action)
                .unwrap()
                .apply(doc);
        }

        #[test]
        fn all_six_alignments_use_the_selection_extent_without_resizing() {
            let originals = [
                Rect::new(20., 40., 30., 26.),
                Rect::new(116., 80., 50., 30.),
                Rect::new(200., 60., 20., 50.),
            ];
            for (action, target, axis_x) in [
                (Action::Left, 20., true),
                (Action::CenterX, 120., true),
                (Action::Right, 220., true),
                (Action::Top, 40., false),
                (Action::CenterY, 75., false),
                (Action::Bottom, 110., false),
            ] {
                let (mut doc, ids) = add_layout(&originals);
                apply(&mut doc, &ids, action);
                for (&id, before) in ids.iter().zip(originals) {
                    let after = doc.world_rect(id).unwrap();
                    assert_eq!((after.w, after.h), (before.w, before.h));
                    let (start, size) = axis(after, axis_x);
                    let metric = match action {
                        Action::CenterX | Action::CenterY => start + size * 0.5,
                        Action::Right | Action::Bottom => start + size,
                        _ => start,
                    };
                    assert_eq!(metric, target);
                    assert_eq!(axis(after, !axis_x), axis(before, !axis_x));
                }
            }
        }

        #[test]
        fn distribution_pins_both_exterior_layers_and_equalizes_mixed_edges() {
            for horizontal in [true, false] {
                let mut rects: Vec<_> = [(5., 20.), (31., 23.), (81., 75.), (168., 29.)]
                    .into_iter()
                    .map(|(start, size)| {
                        if horizontal {
                            Rect::new(start, 3., size, 20.)
                        } else {
                            Rect::new(3., start, 20., size)
                        }
                    })
                    .collect();
                let (mut doc, ids) = add_layout(&rects);
                let action = if horizontal {
                    Action::DistributeX
                } else {
                    Action::DistributeY
                };
                apply(&mut doc, &ids, action);
                assert_eq!(doc.world_rect(ids[0]).unwrap(), rects[0]);
                assert_eq!(doc.world_rect(ids[3]).unwrap(), rects[3]);
                for (rect, id) in rects.iter_mut().zip(ids) {
                    *rect = doc.world_rect(id).unwrap();
                }
                let gaps: Vec<_> = rects
                    .windows(2)
                    .map(|pair| {
                        let (a, size) = axis(pair[0], horizontal);
                        axis(pair[1], horizontal).0 - (a + size)
                    })
                    .collect();
                assert!((gaps[0] - gaps[1]).abs() < 0.001);
                assert!((gaps[1] - gaps[2]).abs() < 0.001);
            }
        }

        #[test]
        fn tidy_grid_preserves_rows_and_columns() {
            let (mut doc, ids) = add_layout(&[
                Rect::new(10., 10., 40., 30.),
                Rect::new(80., 14., 40., 30.),
                Rect::new(147., 12., 40., 30.),
                Rect::new(12., 103., 40., 30.),
                Rect::new(82., 100., 40., 30.),
                Rect::new(150., 105., 40., 30.),
            ]);
            apply(&mut doc, &ids, Action::Tidy);
            for (i, id) in ids.into_iter().enumerate() {
                let r = doc.world_rect(id).unwrap();
                assert_eq!(r.x, [10., 80., 150.][i % 3]);
                assert_eq!(r.y, [10., 105.][i / 3]);
            }
        }

        #[test]
        fn irregular_tidy_does_not_move_the_cross_axis() {
            let input = [
                Rect::new(0., 0., 20., 20.),
                Rect::new(41., 30., 30., 20.),
                Rect::new(140., 60., 30., 20.),
            ];
            let (mut doc, ids) = add_layout(&input);
            apply(&mut doc, &ids, Action::Tidy);
            for (&id, before) in ids.iter().zip(input) {
                assert_eq!(doc.world_rect(id).unwrap().y, before.y);
            }
            assert_eq!(doc.world_rect(ids[1]).unwrap().x, 65.);
        }

        #[test]
        fn arrangement_rebases_pinned_siblings_and_records_one_undo() {
            let mut doc = Document::default();
            let frame = doc.add(Kind::Frame, None, Rect::new(100., 0., 200., 100.));
            let a = doc.add(Kind::Rect, Some(frame), Rect::new(30., 4., 50., 20.));
            let b = doc.add(Kind::Rect, Some(frame), Rect::new(110., 4., 50., 20.));
            assert!(doc.set_axis_constraint(b, true, AxisConstraint::End));
            assert!(doc.set_world_rect(frame, Rect::new(100., 0., 240., 100.)));
            let before = doc.clone();
            apply(&mut doc, &[a, b], Action::Left);
            assert_eq!(doc.world_rect(a).unwrap().x, 130.);
            assert_eq!(doc.world_rect(b).unwrap().x, 130.);
            let mut history = History::default();
            history.record(before.clone());
            assert!(history.undo(&mut doc));
            assert_eq!(doc, before);
            assert!(!history.can_undo());
            assert!(history.redo(&mut doc));
            assert!(doc.set_world_rect(frame, Rect::new(100., 0., 280., 100.)));
            assert_eq!(doc.world_rect(b).unwrap().x, 170.);
        }

        #[test]
        fn mixed_parents_hidden_locked_and_auto_layout_reject_arrangement() {
            let mut doc = Document::default();
            let frame = doc.add(Kind::Frame, None, Rect::new(0., 0., 200., 100.));
            let a = doc.add(Kind::Rect, Some(frame), Rect::new(5., 5., 25., 30.));
            let b = doc.add(Kind::Rect, Some(frame), Rect::new(85., 5., 25., 30.));
            assert!(Arrangement::collect(&doc, &[frame, a]).is_err());
            doc.node_mut(a).unwrap().hidden = true;
            assert!(Arrangement::collect(&doc, &[a, b]).is_err());
            doc.node_mut(a).unwrap().hidden = false;
            doc.node_mut(frame).unwrap().locked = true;
            assert!(Arrangement::collect(&doc, &[a, b]).is_err());
            doc.node_mut(frame).unwrap().locked = false;
            assert!(doc.set_layout(frame, Layout::Horizontal));
            assert!(Arrangement::collect(&doc, &[a, b]).is_err());
        }
    }
}

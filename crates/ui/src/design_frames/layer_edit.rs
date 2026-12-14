use super::*;

const CLIPBOARD_PREFIX: &str = "keel-design-layers:v1\n";

fn is_copy_frame_png(key: &gpui::Keystroke, mac: bool) -> bool {
    let m = key.modifiers;
    key.key == "c" && m.shift && !m.alt && !m.function && (m.platform, m.control) == (mac, !mac)
}

impl DesignEditor {
    pub(super) fn selection_ids(&self) -> Vec<Id> {
        self.selected
            .into_iter()
            .chain(self.selected_extra.iter().copied())
            .collect()
    }

    pub(super) fn set_selection(
        &mut self,
        ids: impl IntoIterator<Item = Id>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut ids = ids
            .into_iter()
            .filter(|id| self.document.node(*id).is_some());
        let first = ids.next();
        let extra = ids.filter(|id| Some(*id) != first).collect();
        self.select(first, window, cx);
        self.selected_extra = extra;
    }

    pub(super) fn toggle_selection(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let mut ids = self.selection_ids();
        if let Some(pos) = ids.iter().position(|&selected| selected == id) {
            ids.remove(pos);
        } else {
            ids.push(id);
        }
        self.set_selection(ids, window, cx);
    }

    pub(super) fn select_canvas_hit(
        &mut self,
        hit: Option<Id>,
        deep: bool,
        extend: bool,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Id> {
        let mut path = Vec::new();
        let mut cursor = hit;
        while let Some(id) = cursor {
            path.push(id);
            cursor = self.document.node(id).and_then(|node| node.parent);
        }
        path.reverse();
        let selected_in_path = self
            .selected
            .and_then(|id| path.iter().position(|&p| p == id));
        let chosen = if deep {
            hit
        } else if click_count >= 2 {
            path.get(selected_in_path.map_or(0, |i| i + 1))
                .copied()
                .or(hit)
        } else if !extend && selected_in_path.is_some() {
            self.selected
        } else {
            path.first().copied()
        };
        if extend {
            if let Some(id) = chosen {
                self.toggle_selection(id, window, cx);
            }
            return None;
        }
        if !chosen.is_some_and(|id| self.selected == Some(id) || self.selected_extra.contains(&id))
        {
            self.select(chosen, window, cx);
        }
        chosen
    }

    pub(super) fn select_marquee(
        &mut self,
        rect: Rect,
        additive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut ids = if additive {
            self.selection_ids()
        } else {
            Vec::new()
        };
        // Scope to the current selected layer's siblings, or to root frames on an empty canvas.
        let parent = self.selected.and_then(|id| self.document.node(id)?.parent);
        for node in self.document.resolve() {
            if node.hidden || node.locked {
                continue;
            }
            if self
                .document
                .node(node.id)
                .is_none_or(|n| n.parent != parent)
            {
                continue;
            }
            let bounds = if let Some(clip) = node.clip {
                let Some(visible) = node.rect.intersect(clip) else {
                    continue;
                };
                visible
            } else {
                node.rect
            };
            if rect.intersect(vp_rect(bounds)).is_some() && !ids.contains(&node.id) {
                ids.push(node.id);
            }
        }
        self.set_selection(ids, window, cx);
    }

    pub(super) fn focus_property(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .selected
            .is_some_and(|id| self.document.layer_locked(id))
        {
            return;
        }
        if !self.wide {
            self.drawer = Some(Drawer::Properties);
        }
        self.menu = None;
        let input = self.inputs[index].clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Move a same-parent, free-positioned selection as a unit. Layout children
    /// instead use the single-layer insertion marker and reorder operation.
    pub(super) fn free_drag_group(&self, doc: &Document, id: Id) -> Option<Vec<Id>> {
        let ids = self.selection_ids();
        if ids.len() < 2
            || !ids.contains(&id)
            || ids
                .iter()
                .any(|&id| doc.layer_locked(id) || doc.layer_hidden(id))
        {
            return None;
        }
        let parent = doc.node(id)?.parent;
        if parent
            .and_then(|p| doc.node(p))
            .is_some_and(|n| n.layout != Layout::Free)
            || ids
                .iter()
                .any(|id| doc.node(*id).is_none_or(|n| n.parent != parent))
        {
            return None;
        }
        Some(ids)
    }

    pub(super) fn group_selection_bounds(&self) -> Option<Rect> {
        let ids = self.free_drag_group(&self.document, self.selected?)?;
        self.document
            .resolve()
            .into_iter()
            .filter(|node| ids.contains(&node.id))
            .map(|node| vp_rect(node.rect))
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
    }

    pub(super) fn group_selection_bounds_from_scene(&self, nodes: &[RenderNode]) -> Option<Rect> {
        let ids = self.free_drag_group(&self.document, self.selected?)?;
        let ids: BTreeSet<_> = ids.into_iter().collect();
        nodes
            .iter()
            .filter(|node| ids.contains(&node.id))
            .map(|node| node.rect)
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
    }

    pub(super) fn resize_group_from_baseline(
        &mut self,
        original: Rect,
        handle: Handle,
        delta: Point,
        ratio: bool,
        center: bool,
    ) {
        let Some(before) = self.before_drag.clone() else {
            return;
        };
        let Some(ids) = self
            .selected
            .and_then(|id| self.free_drag_group(&before, id))
        else {
            return;
        };
        let nodes: Vec<_> = before
            .resolve()
            .into_iter()
            .filter(|node| ids.contains(&node.id))
            .collect();
        let proposed = handle.resize_modified(original, delta, ratio, center);
        let (mut min_x, mut min_y, mut max_x, mut max_y) =
            (0f32, 0f32, f32::INFINITY, f32::INFINITY);
        for member in &nodes {
            let Some(n) = before.node(member.id) else {
                continue;
            };
            min_x = min_x.max(n.min_width.unwrap_or(1.) / member.rect.w);
            min_y = min_y.max(n.min_height.unwrap_or(1.) / member.rect.h);
            max_x = max_x.min(n.max_width.unwrap_or(1e8) / member.rect.w);
            max_y = max_y.min(n.max_height.unwrap_or(1e8) / member.rect.h);
        }
        let (sx, sy) = if ratio && min_x.max(min_y) <= max_x.min(max_y) {
            let s = (proposed.w / original.w).clamp(min_x.max(min_y), max_x.min(max_y));
            (s, s)
        } else {
            (
                (proposed.w / original.w).clamp(min_x.min(max_x), max_x),
                (proposed.h / original.h).clamp(min_y.min(max_y), max_y),
            )
        };
        use Handle::*;
        let dx = proposed.w - original.w * sx;
        let dy = proposed.h - original.h * sy;
        let x = proposed.x
            + if center || (ratio && matches!(handle, N | S)) {
                dx * 0.5
            } else if matches!(handle, Nw | W | Sw) {
                dx
            } else {
                0.
            };
        let y = proposed.y
            + if center || (ratio && matches!(handle, E | W)) {
                dy * 0.5
            } else if matches!(handle, Nw | N | Ne) {
                dy
            } else {
                0.
            };
        self.document = before;
        for member in nodes {
            let r = member.rect;
            self.document.set_world_rect(
                member.id,
                DocRect::new(
                    x + (r.x - original.x) * sx,
                    y + (r.y - original.y) * sy,
                    r.w * sx,
                    r.h * sy,
                ),
            );
        }
    }

    pub(super) fn translate_group(&mut self, before: &Document, ids: &[Id], delta: Point) {
        for &id in ids {
            if let Some(rect) = before.world_rect(id) {
                self.document.set_world_rect(
                    id,
                    DocRect::new(rect.x + delta.x, rect.y + delta.y, rect.w, rect.h),
                );
            }
        }
    }

    pub(super) fn set_selected_layout(
        &mut self,
        layout: Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.selected.filter(|&id| !self.document.layer_locked(id)) else {
            return;
        };
        let before = self.document.clone();
        if self.document.set_layout(id, layout) {
            self.finish_edit(before, window, cx);
        }
    }

    fn wrap_selected(&mut self, layout: Layout, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selection_ids();
        if ids.is_empty() || ids.iter().any(|&id| self.document.layer_locked(id)) {
            return;
        }
        let before = self.document.clone();
        if let Some(id) = self.document.wrap_in_frame(&ids, layout) {
            self.select(Some(id), window, cx);
            self.finish_edit(before, window, cx);
        }
    }

    fn select_nested(&mut self, parent: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        let next = if parent {
            self.document.node(id).and_then(|node| node.parent)
        } else {
            self.document
                .nodes
                .iter()
                .find(|node| node.parent == Some(id))
                .map(|node| node.id)
        };
        if let Some(next) = next {
            self.select(Some(next), window, cx);
        }
    }

    pub(super) fn copy_layers(
        &mut self,
        cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let ids = self.selection_ids();
        if ids.is_empty() {
            return false;
        }
        if cut && ids.iter().any(|&id| self.document.layer_locked(id)) {
            self.error = Some("Unlock the selected layers before cutting them.".into());
            cx.notify();
            return true;
        }
        match self.document.export_layers(&ids) {
            Ok(json) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(format!(
                    "{CLIPBOARD_PREFIX}{json}"
                )));
                if cut {
                    self.delete(window, cx);
                }
            }
            Err(error) => {
                self.error = Some(format!("Could not copy layers: {error}"));
                cx.notify();
            }
        }
        true
    }

    pub(super) fn paste_layers(
        &mut self,
        into_selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return false;
        };
        let Some(json) = text.strip_prefix(CLIPBOARD_PREFIX) else {
            return false;
        };
        let center = self.canvas_bounds.get().map(|bounds| {
            let screen = vp_point(bounds.size.width / 2., bounds.size.height / 2.);
            let world = self.camera.get().screen_to_world(screen);
            (world.x, world.y)
        });
        let before = self.document.clone();
        let image_folder = self.preview_image_folder().ok();
        match self.document.paste_visible_layers_with_images(
            json,
            self.selected,
            into_selected,
            center,
            |key| {
                key == SAMPLE_IMAGE
                    || (valid_image_key(key)
                        && image_folder.as_ref().is_some_and(|folder| {
                            std::fs::symlink_metadata(folder.join(key))
                                .is_ok_and(|meta| meta.is_file())
                        }))
            },
        ) {
            Ok((ids, visible)) => {
                self.set_selection(ids, window, cx);
                self.finish_edit(before, window, cx);
                self.load_images(cx);
                if let Some(bounds) = visible {
                    let region = vp_rect(bounds);
                    let on_screen = self.canvas_bounds.get().is_some_and(|canvas| {
                        let screen = self.camera.get().screen_rect(region);
                        let width = f32::from(canvas.size.width);
                        let height = f32::from(canvas.size.height);
                        screen.x >= 0.
                            && screen.y >= 0.
                            && screen.x + screen.w <= width
                            && screen.y + screen.h <= height
                    });
                    if !on_screen {
                        self.fit(Fit::Region(region), cx);
                    }
                }
            }
            Err(error) => {
                self.error = Some(format!("Could not paste layers: {error}"));
                cx.notify();
            }
        }
        true
    }

    pub(super) fn handle_layer_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        let m = key.modifiers;
        let command = m.platform || m.control;
        match key.key.as_str() {
            "enter" if !command && !m.alt => {
                if !m.shift
                    && self.selected_extra.is_empty()
                    && let Some(id) = self.selected
                    && self.start_inline_text(id, window, cx)
                {
                    return true;
                }
                self.select_nested(m.shift, window, cx);
            }
            "f2" if !command && !m.shift && !m.alt && self.selected.is_some() => {
                self.focus_property(0, window, cx)
            }
            "c" if is_copy_frame_png(key, cx.platform_info().is_mac()) => {
                return !event.is_held
                    && self.focus.is_focused(window)
                    && self.menu.is_none()
                    && self.start_frame_clipboard_export(super::export::Format::Png, 2, cx);
            }
            "c" if command && !m.shift && !m.alt => return self.copy_layers(false, window, cx),
            "x" if command && !m.shift && !m.alt => return self.copy_layers(true, window, cx),
            "v" if command && !m.alt => return self.paste_layers(m.shift, window, cx),
            "g" if command && m.alt && !m.shift => self.wrap_selected(Layout::Free, window, cx),
            "a" if !command && m.shift => {
                if m.alt {
                    self.set_selected_layout(Layout::Free, window, cx);
                } else if self.selected_extra.is_empty()
                    && self
                        .selected
                        .and_then(|id| self.document.node(id))
                        .is_some_and(|node| node.kind == Kind::Frame)
                {
                    if self
                        .selected
                        .and_then(|id| self.document.node(id))
                        .is_some_and(|node| node.layout == Layout::Free)
                    {
                        self.set_selected_layout(Layout::Vertical, window, cx);
                    }
                } else {
                    self.wrap_selected(Layout::Vertical, window, cx);
                }
            }
            "[" | "]" if command && !m.alt && !m.shift => self.reorder(key.key == "]", window, cx),
            "left" | "right" | "up" | "down" if !command && !m.alt => {
                self.nudge_layers(key.key.as_str(), m.shift, window, cx);
            }
            _ => return false,
        }
        true
    }

    fn nudge_layers(&mut self, key: &str, big: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selection_ids();
        let step = if big { 10. } else { 1. };
        let (dx, dy) = match key {
            "left" => (-step, 0.),
            "right" => (step, 0.),
            "up" => (0., -step),
            _ => (0., step),
        };
        let before = self.document.clone();
        for id in ids.iter().copied() {
            if before.layer_locked(id) {
                continue;
            }
            let Some(node) = before.node(id) else {
                continue;
            };
            let mut parent = node.parent;
            let mut covered = false;
            while let Some(ancestor) = parent {
                if ids.contains(&ancestor) {
                    covered = true;
                    break;
                }
                parent = before.node(ancestor).and_then(|n| n.parent);
            }
            if covered {
                continue;
            }
            match node
                .parent
                .and_then(|p| before.node(p))
                .map(|p| p.layout)
                .unwrap_or(Layout::Free)
            {
                Layout::Horizontal if dx != 0. && ids.len() == 1 => {
                    self.document.move_layer(id, dx > 0.);
                }
                Layout::Vertical if dy != 0. && ids.len() == 1 => {
                    self.document.move_layer(id, dy > 0.);
                }
                Layout::Free => {
                    if let Some(r) = before.world_rect(id) {
                        self.document
                            .set_world_rect(id, DocRect::new(r.x + dx, r.y + dy, r.w, r.h));
                    }
                }
                _ => {}
            }
        }
        self.finish_edit(before, window, cx);
    }
}

/// Return the final sibling index (excluding the dragged node) and a marker at
/// the corresponding gap. A stack owns child coordinates on both axes.
pub(super) fn stack_drop(
    document: &Document,
    parent: Id,
    moving: Id,
    pointer: Point,
) -> Option<(usize, Guide)> {
    let node = document.node(parent)?;
    let horizontal = match node.layout {
        Layout::Horizontal => true,
        Layout::Vertical => false,
        Layout::Free => return None,
    };
    let resolved = document.resolve();
    let frame = resolved.iter().find(|item| item.id == parent)?;
    let frame_bounds = frame
        .clip
        .map_or(Some(frame.rect), |clip| frame.rect.intersect(clip))?;
    let child_id: std::collections::HashSet<_> = document
        .nodes
        .iter()
        .filter(|child| child.parent == Some(parent) && child.id != moving)
        .map(|child| child.id)
        .collect();
    let children_all: Vec<_> = resolved
        .iter()
        .filter(|item| child_id.contains(&item.id))
        .collect();
    let children: Vec<_> = children_all
        .iter()
        .copied()
        .filter(|item| !item.hidden)
        .collect();
    let (cursor, leading, trailing, start, end) = if horizontal {
        (
            pointer.x,
            frame_bounds.x,
            frame_bounds.x + frame_bounds.w,
            frame_bounds.y,
            frame_bounds.y + frame_bounds.h,
        )
    } else {
        (
            pointer.y,
            frame_bounds.y,
            frame_bounds.y + frame_bounds.h,
            frame_bounds.x,
            frame_bounds.x + frame_bounds.w,
        )
    };
    let interval = |rect: DocRect| {
        if horizontal {
            (rect.x, rect.x + rect.w)
        } else {
            (rect.y, rect.y + rect.h)
        }
    };
    let index = children
        .iter()
        .position(|child| {
            let (a, b) = interval(child.rect);
            cursor < (a + b) * 0.5
        })
        .unwrap_or(children.len());
    let before = index
        .checked_sub(1)
        .and_then(|i| children.get(i))
        .map(|child| interval(child.rect).1);
    let after = children.get(index).map(|child| interval(child.rect).0);
    let at = match (before, after) {
        (Some(a), Some(b)) => (a + b) * 0.5,
        (Some(a), None) => a + node.gap * 0.5,
        (None, Some(b)) => b - node.gap * 0.5,
        (None, None) => {
            let insets = node.effective_padding();
            leading + if horizontal { insets.left } else { insets.top }
        }
    }
    .clamp(leading, trailing);
    let axis = if horizontal {
        viewport::GuideAxis::X
    } else {
        viewport::GuideAxis::Y
    };
    let insert = children
        .get(index)
        .and_then(|next| children_all.iter().position(|layer| layer.id == next.id))
        .unwrap_or(children_all.len());
    Some((
        insert,
        Guide {
            axis,
            at,
            start,
            end,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_png_chord_is_distinct_from_editable_copy_and_other_modifiers() {
        let matches = |chord, mac| is_copy_frame_png(&gpui::Keystroke::parse(chord).unwrap(), mac);
        assert!(matches("cmd-shift-c", true));
        assert!(matches("ctrl-shift-c", false));
        assert!(!matches("cmd-c", true));
        assert!(!matches("ctrl-shift-c", true));
        assert!(!matches("cmd-alt-shift-c", true));
        assert!(!matches("ctrl-cmd-shift-c", true));
        assert!(!matches("cmd-shift-v", true));
    }

    #[test]
    fn drop_index_omits_moving_sibling_and_tracks_stack_axis() {
        let mut document = Document::sample();
        let parent = document.add(Kind::Frame, None, DocRect::new(10000., 10000., 400., 400.));
        document.node_mut(parent).unwrap().layout = Layout::Vertical;
        let a = document.add(Kind::Rect, Some(parent), DocRect::new(0., 0., 40., 40.));
        let moving = document.add(Kind::Rect, Some(parent), DocRect::new(0., 0., 40., 40.));
        let b = document.add(Kind::Rect, Some(parent), DocRect::new(0., 0., 40., 40.));
        let top = document.world_rect(a).unwrap();
        let bottom = document.world_rect(b).unwrap();
        let placement = |y| stack_drop(&document, parent, moving, Point::new(10050., y)).unwrap();
        assert_eq!(placement(top.y - 1.).0, 0);
        assert_eq!(placement((top.y + bottom.y) * 0.5).0, 1);
        let (index, guide) = placement(bottom.y + bottom.h);
        assert_eq!(index, 2);
        assert_eq!(guide.axis, viewport::GuideAxis::Y);
    }
}

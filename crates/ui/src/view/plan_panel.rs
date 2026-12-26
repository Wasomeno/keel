//! Right-panel Plan Spec drawer (`RightTabKind::Plan(row_id)`).
//!
//! Renders the full virtual Plan Spec alongside the concise inline chat card:
//!   - `Preview`: aligned decisions, rendered `detail_md` (reusing the transcript
//!     Markdown renderer), detailed step list, verification/protected controls,
//!     out-of-scope, and anchored inline annotations (`+ Comment` on hover).
//!   - `Edit`: structured step/metadata editor + editable `detail_md` Markdown
//!     section (and full-height Markdown source view), keyed by stable `step.id`.
//!   - `Diff`: unified line diff against the previous revision or agent original.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, Entity, FontFeatures, FontWeight,
    IntoElement, ListAlignment, ListState, SharedString, Window, div, prelude::*, px,
};
use gpui_base::input::{InputState, TextareaState};
use keel_theme::Tokens;

use crate::hover_fade::{HoverFadeExt, reveal_on_hover};
use crate::icons::Icon;
use crate::motion::{POPOVER_IN, ease_out_strong};
use crate::plan::{
    AnnotationAnchor, AnnotationKind, ApprovalMode, CardState, DiffKind, DrawerMode, EditStep,
    Plan, PlanAnnotation, VerifyItem, diff_counts, line_diff,
};
use crate::style::{MONO, c, zpx};
use crate::transcript::TranscriptRowItem;

use super::KeelWindow;
use super::right_panel::RightTabKind;
use super::tooltip::TooltipExt;

#[derive(Default)]
pub(super) struct PlanPanelState {
    pub row_id: Option<String>,
    pub mode: DrawerMode,
    pub edit_raw_md: bool,
    pub diff_vs_edits: bool,
    pub loaded_key: Option<(String, String)>,
    pub md_cache: Option<(u64, Rc<Vec<TranscriptRowItem>>, ListState)>,
    pub title_input: Option<Entity<InputState>>,
    pub summary_input: Option<Entity<TextareaState>>,
    pub detail_md_input: Option<Entity<TextareaState>>,
    pub step_title_inputs: HashMap<String, Entity<InputState>>,
    pub step_detail_inputs: HashMap<String, Entity<TextareaState>>,
    pub step_note_inputs: HashMap<String, Entity<InputState>>,
    pub step_targets_inputs: HashMap<String, Entity<InputState>>,
    pub oos_input: Option<Entity<InputState>>,
    pub verify_target_input: Option<Entity<InputState>>,
    pub verify_check_input: Option<Entity<InputState>>,
    pub annotating: Option<(AnnotationAnchor, AnnotationKind)>,
    pub ann_input: Option<Entity<TextareaState>>,
    pub show_mode_menu: bool,
    pub mode_gen: u64,
    pub mode_at: Option<Instant>,
    pub mode_forward: bool,
    pub status_banner: Option<(String, bool)>,
    pub save_seq: u64,
}

impl PlanPanelState {
    pub fn clear_editors(&mut self) {
        self.loaded_key = None;
        self.md_cache = None;
        self.title_input = None;
        self.summary_input = None;
        self.detail_md_input = None;
        self.step_title_inputs.clear();
        self.step_detail_inputs.clear();
        self.step_note_inputs.clear();
        self.step_targets_inputs.clear();
        self.oos_input = None;
        self.verify_target_input = None;
        self.verify_check_input = None;
        self.annotating = None;
        self.ann_input = None;
        self.show_mode_menu = false;
    }
}

fn tnum<E: Styled>(el: E) -> E {
    el.font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
}

fn text_hash(row_id: &str, text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    row_id.hash(&mut h);
    text.hash(&mut h);
    h.finish()
}

fn kind_tint(kind: AnnotationKind, t: Tokens) -> gpui::Hsla {
    match kind {
        AnnotationKind::Change => c(t.warning),
        AnnotationKind::Question => c(t.info),
        AnnotationKind::Keep => c(t.success),
        AnnotationKind::Note => c(t.text_muted),
    }
}

impl KeelWindow {
    pub(super) fn open_plan_drawer(
        &mut self,
        row_id: String,
        mode: DrawerMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ensure_plan(&row_id, crate::plan::Phase::Ready) {
            return;
        }
        let prev = self.plan_panel.mode;
        self.plan_panel.row_id = Some(row_id.clone());
        self.plan_panel.mode = mode;
        self.plan_panel.mode_forward = (mode as u8) >= (prev as u8);
        self.plan_panel.mode_at = Some(Instant::now());
        self.plan_panel.mode_gen = self.plan_panel.mode_gen.wrapping_add(1);
        self.plan_panel.show_mode_menu = false;
        self.plan_panel.status_banner = None;
        self.plan_panel.edit_raw_md = false;
        if mode == DrawerMode::Edit {
            self.sync_plan_drawer_editors(&row_id, window, cx);
        }
        if mode == DrawerMode::Diff {
            let has_parent = self
                .plan_of(&row_id)
                .and_then(|p| p.parent_row_id)
                .is_some();
            self.plan_panel.diff_vs_edits = !has_parent;
        }
        self.open_right_tab(RightTabKind::Plan(row_id), window, cx);
    }

    pub(super) fn sync_plan_drawer_editors(
        &mut self,
        row_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat_key = self.current_chat.clone().unwrap_or_default();
        let Some(card) = self.plan_cards.get(row_id).cloned() else {
            return;
        };
        let same_doc = self.plan_panel.loaded_key.as_ref()
            == Some(&(chat_key.clone(), row_id.to_string()));
        if !same_doc {
            self.plan_panel.clear_editors();
            self.plan_panel.loaded_key = Some((chat_key, row_id.to_string()));
            self.plan_panel.row_id = Some(row_id.to_string());
        }

        if self.plan_panel.title_input.is_none() {
            let inp = cx.new(|cx| InputState::new(window, cx).placeholder("Plan title"));
            let val = card.title.clone();
            inp.update(cx, |s, cx| s.set_value(val, window, cx));
            self.plan_panel.title_input = Some(inp);
        }
        if self.plan_panel.summary_input.is_none() {
            let inp = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("One or two sentences summarizing what this plan achieves")
                    .auto_grow(2, 5)
            });
            let val = card.summary.clone();
            inp.update(cx, |s, cx| s.set_value(val, window, cx));
            self.plan_panel.summary_input = Some(inp);
        }
        if self.plan_panel.detail_md_input.is_none() {
            let inp = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Full Markdown specification: goals, codebase findings, architecture, edge cases, risks…")
                    .auto_grow(8, 28)
            });
            let val = card.detail_md.clone();
            inp.update(cx, |s, cx| s.set_value(val, window, cx));
            self.plan_panel.detail_md_input = Some(inp);
        }
        if self.plan_panel.oos_input.is_none() {
            self.plan_panel.oos_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder("Add excluded item…")));
        }
        if self.plan_panel.verify_target_input.is_none() {
            self.plan_panel.verify_target_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder("Target or file")));
        }
        if self.plan_panel.verify_check_input.is_none() {
            self.plan_panel.verify_check_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder("How to verify")));
        }

        let live_ids: std::collections::HashSet<&str> =
            card.steps.iter().map(|s| s.id.as_str()).collect();
        self.plan_panel
            .step_title_inputs
            .retain(|k, _| live_ids.contains(k.as_str()));
        self.plan_panel
            .step_detail_inputs
            .retain(|k, _| live_ids.contains(k.as_str()));
        self.plan_panel
            .step_note_inputs
            .retain(|k, _| live_ids.contains(k.as_str()));
        self.plan_panel
            .step_targets_inputs
            .retain(|k, _| live_ids.contains(k.as_str()));

        for step in &card.steps {
            if !self.plan_panel.step_title_inputs.contains_key(&step.id) {
                let inp = cx.new(|cx| InputState::new(window, cx).placeholder("Step title"));
                let v = step.title.clone();
                inp.update(cx, |s, cx| s.set_value(v, window, cx));
                self.plan_panel
                    .step_title_inputs
                    .insert(step.id.clone(), inp);
            }
            if !self.plan_panel.step_targets_inputs.contains_key(&step.id) {
                let inp = cx.new(|cx| {
                    InputState::new(window, cx).placeholder("Targets (comma-separated paths/cmds)")
                });
                let v = step.targets.join(", ");
                inp.update(cx, |s, cx| s.set_value(v, window, cx));
                self.plan_panel
                    .step_targets_inputs
                    .insert(step.id.clone(), inp);
            }
            if !self.plan_panel.step_detail_inputs.contains_key(&step.id) {
                let inp = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .placeholder("Rationale or acceptance criteria (optional)")
                        .auto_grow(1, 5)
                });
                let v = step.detail.clone();
                inp.update(cx, |s, cx| s.set_value(v, window, cx));
                self.plan_panel
                    .step_detail_inputs
                    .insert(step.id.clone(), inp);
            }
            if !self.plan_panel.step_note_inputs.contains_key(&step.id) {
                let inp = cx.new(|cx| InputState::new(window, cx).placeholder("Your note (optional)"));
                let v = step.note.clone();
                inp.update(cx, |s, cx| s.set_value(v, window, cx));
                self.plan_panel
                    .step_note_inputs
                    .insert(step.id.clone(), inp);
            }
        }
    }

    pub(super) fn flush_plan_drawer_editors(&mut self, row_id: &str, cx: &mut Context<Self>) {
        if self.plan_panel.row_id.as_deref() != Some(row_id) {
            return;
        }
        let title = self
            .plan_panel
            .title_input
            .as_ref()
            .map(|i| i.read(cx).value().to_string());
        let summary = self
            .plan_panel
            .summary_input
            .as_ref()
            .map(|i| i.read(cx).value().to_string());
        let detail_md = self
            .plan_panel
            .detail_md_input
            .as_ref()
            .map(|i| i.read(cx).value().to_string());

        let step_updates: Vec<(String, Option<String>, Option<String>, Option<String>, Option<String>)> =
            self.plan_cards
                .get(row_id)
                .map(|c| {
                    c.steps
                        .iter()
                        .map(|s| {
                            (
                                s.id.clone(),
                                self.plan_panel
                                    .step_title_inputs
                                    .get(&s.id)
                                    .map(|i| i.read(cx).value().to_string()),
                                self.plan_panel
                                    .step_targets_inputs
                                    .get(&s.id)
                                    .map(|i| i.read(cx).value().to_string()),
                                self.plan_panel
                                    .step_detail_inputs
                                    .get(&s.id)
                                    .map(|i| i.read(cx).value().to_string()),
                                self.plan_panel
                                    .step_note_inputs
                                    .get(&s.id)
                                    .map(|i| i.read(cx).value().to_string()),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();

        let Some(card) = self.plan_cards.get_mut(row_id) else {
            return;
        };
        if let Some(t) = title {
            let t = t.trim();
            if !t.is_empty() {
                card.title = t.to_string();
            }
        }
        if let Some(s) = summary {
            card.summary = s.trim().to_string();
        }
        if let Some(md) = detail_md {
            card.detail_md = md;
        }
        let mut empty_title = false;
        for (sid, t, targets, detail, note) in step_updates {
            if let Some(step) = card.steps.iter_mut().find(|s| s.id == sid) {
                if let Some(t) = t {
                    let trimmed = t.trim();
                    if trimmed.is_empty() {
                        empty_title = true;
                    } else {
                        step.title = trimmed.to_string();
                    }
                }
                if let Some(targets) = targets {
                    step.targets = targets
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                }
                if let Some(d) = detail {
                    step.detail = d.trim().to_string();
                }
                if let Some(n) = note {
                    step.note = n.trim().to_string();
                }
            }
        }
        card.validation_error = empty_title
            .then(|| "Step titles cannot be empty — keeping previous title.".to_string());
        card.dirty = true;
        self.persist_plan_draft(row_id, cx);
    }

    pub(super) fn persist_plan_draft(&mut self, row_id: &str, cx: &mut Context<Self>) {
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(card) = self.plan_cards.get(row_id) else {
            return;
        };
        let Ok(draft) = serde_json::to_string(&card.to_draft()) else {
            return;
        };
        let row_id = row_id.to_string();
        self.plan_panel.save_seq = self.plan_panel.save_seq.wrapping_add(1);
        let seq = self.plan_panel.save_seq;
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "plan_draft_save",
                    serde_json::json!({
                        "chat_id": chat_id,
                        "row_id": row_id,
                        "draft": draft,
                    }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.plan_panel.save_seq == seq {
                    match res {
                        Ok(_) => {
                            if let Some(card) = this.plan_cards.get_mut(&row_id) {
                                card.dirty = false;
                                card.saved_flash = card.saved_flash.wrapping_add(1);
                            }
                            this.plan_panel.status_banner =
                                Some(("Draft saved".to_string(), false));
                        }
                        Err(err) => {
                            this.plan_panel.status_banner =
                                Some((format!("Draft save failed: {err}"), true));
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn load_plan_drafts_for_chat(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let chat_id = chat_id.to_string();
        cx.spawn(async move |this, cx| {
            let Ok(resp) = client
                .call("plan_draft_list", serde_json::json!({ "chat_id": chat_id }))
                .await
            else {
                return;
            };
            let Some(map) = resp.get("drafts").and_then(|v| v.as_object()) else {
                return;
            };
            let parsed: Vec<(String, crate::plan::PlanDraft)> = map
                .iter()
                .filter_map(|(row_id, val)| {
                    let raw = val.as_str()?;
                    let draft = serde_json::from_str(raw).ok()?;
                    Some((row_id.clone(), draft))
                })
                .collect();
            if parsed.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.current_chat.as_deref() != Some(chat_id.as_str()) {
                    return;
                }
                for (row_id, draft) in parsed {
                    if let Some(card) = this.plan_cards.get_mut(&row_id) {
                        if card.phase != crate::plan::Phase::Approved {
                            card.apply_draft(draft);
                        }
                    } else if let Some(plan) = this.plan_of(&row_id) {
                        let mut card = CardState::from_plan(&plan, crate::plan::Phase::Ready);
                        card.apply_draft(draft);
                        this.plan_cards.insert(row_id, card);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn save_plan_to_workspace(&mut self, row_id: &str, cx: &mut Context<Self>) {
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(plan) = self.plan_of(row_id) else {
            return;
        };
        let state = self.plan_cards.get(row_id);
        let title = state
            .map(|s| s.title.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&plan.title)
            .to_string();
        let md = plan.to_markdown(state);
        let row_id = row_id.to_string();
        cx.spawn(async move |this, cx| {
            let res = client
                .call(
                    "plan_save_workspace",
                    serde_json::json!({
                        "chat_id": chat_id,
                        "slug": title,
                        "markdown": md,
                    }),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(val) => {
                        let rel = val
                            .get("path")
                            .and_then(|v| v.as_str())
                            .unwrap_or(".keel/plans/plan.md")
                            .to_string();
                        if let Some(card) = this.plan_cards.get_mut(&row_id) {
                            card.workspace_path = Some(rel.clone());
                        }
                        this.persist_plan_draft(&row_id, cx);
                        this.plan_panel.status_banner =
                            Some((format!("Saved to {rel}"), false));
                    }
                    Err(err) => {
                        this.plan_panel.status_banner =
                            Some((format!("Could not save: {err}"), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn copy_plan_markdown(&mut self, row_id: &str, cx: &mut Context<Self>) {
        let Some(plan) = self.plan_of(row_id) else {
            return;
        };
        let md = plan.to_markdown(self.plan_cards.get(row_id));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(md));
        self.plan_panel.status_banner = Some(("Copied Markdown to clipboard".into(), false));
        cx.notify();
    }

    fn start_annotation(
        &mut self,
        anchor: AnnotationAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inp = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Write a comment, constraint, or change request…")
                .auto_grow(2, 6)
        });
        inp.update(cx, |s, cx| s.focus(window, cx));
        self.plan_panel.annotating = Some((anchor, AnnotationKind::Change));
        self.plan_panel.ann_input = Some(inp);
        cx.notify();
    }

    fn submit_annotation(&mut self, row_id: &str, cx: &mut Context<Self>) {
        let Some((anchor, kind)) = self.plan_panel.annotating.clone() else {
            return;
        };
        let Some(inp) = self.plan_panel.ann_input.clone() else {
            return;
        };
        let body = inp.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        if let Some(card) = self.plan_cards.get_mut(row_id) {
            card.annotations.push(PlanAnnotation {
                id: format!("ann-{}", uuid::Uuid::new_v4().simple()),
                anchor,
                kind,
                body,
            });
            card.dirty = true;
        }
        self.plan_panel.annotating = None;
        self.plan_panel.ann_input = None;
        self.persist_plan_draft(row_id, cx);
        cx.notify();
    }

    pub(super) fn send_plan_annotations(
        &mut self,
        row_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chat_id) = self.current_chat.clone() else {
            return;
        };
        let Some(plan) = self.plan_of(row_id) else {
            return;
        };
        let Some(card) = self.plan_cards.get(row_id).cloned() else {
            return;
        };
        if card.annotations.is_empty() {
            self.composer.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        // Ensure Plan Mode stays ON for revisions.
        if let Some(chat) = self.state.chats.get_mut(&chat_id) {
            chat.plan_mode = true;
        }
        self.push_chat_options(cx);
        let msg = crate::plan::format_annotations_prompt(
            &card.title,
            plan.version,
            &card.annotations,
            &card.steps,
        );
        self.plan_revising_row = None;
        self.send_text(&chat_id, msg, true, None, cx);
        self.plan_panel.status_banner = Some(("Sent feedback to agent for revision".into(), false));
        cx.notify();
    }

    pub(super) fn render_plan_panel(
        &mut self,
        row_id: &str,
        width: f32,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(plan) = self.plan_of(row_id) else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .text_size(zpx(13.))
                .text_color(c(t.text_muted))
                .child("This plan is no longer in the current chat.")
                .into_any_element();
        };
        self.ensure_plan(row_id, crate::plan::Phase::Ready);
        let card = self
            .plan_cards
            .get(row_id)
            .cloned()
            .unwrap_or_else(|| CardState::from_plan(&plan, crate::plan::Phase::Ready));
        let mode = self.plan_panel.mode;
        if mode == DrawerMode::Edit {
            self.sync_plan_drawer_editors(row_id, window, cx);
        }

        let parent_plan = plan.parent_row_id.as_deref().and_then(|pid| self.plan_of(pid));
        let diff_vs_prev = parent_plan
            .as_ref()
            .map(|prev| diff_counts(&prev.to_markdown(None), &plan.to_markdown(Some(&card))));
        let diff_vs_orig = card.has_edits_vs(&plan).then(|| {
            diff_counts(&plan.to_markdown(None), &plan.to_markdown(Some(&card)))
        });
        let diff_badge = diff_vs_prev.or(diff_vs_orig);
        let rid = row_id.to_string();

        // Top toolbar: mode segmented control + Save to workspace / Copy
        let seg = |label: &'static str, target: DrawerMode, badge: Option<(usize, usize)>| {
            let active = mode == target;
            let r = rid.clone();
            div()
                .id(SharedString::from(format!("plan-drawer-tab-{label}-{rid}")))
                .h(zpx(24.))
                .px_2p5()
                .rounded(zpx(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(4.))
                .text_size(zpx(12.))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .bg(if active {
                    c(t.floating)
                } else {
                    gpui::transparent_black()
                })
                .border_1()
                .border_color(if active {
                    c(t.border)
                } else {
                    gpui::transparent_black()
                })
                .text_color(if active { c(t.text) } else { c(t.text_muted) })
                .cursor_pointer()
                .hover(|s| s.text_color(c(t.text)))
                .child(label)
                .when_some(badge.filter(|&(a, r)| a > 0 || r > 0), |d, (a, r)| {
                    d.child(
                        tnum(div().flex().flex_row().gap(zpx(2.)).text_size(zpx(10.5)))
                            .child(div().text_color(c(t.success)).child(format!("+{a}")))
                            .child(div().text_color(c(t.danger)).child(format!("-{r}"))),
                    )
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if this.plan_panel.mode == DrawerMode::Edit && target != DrawerMode::Edit {
                        this.flush_plan_drawer_editors(&r, cx);
                    }
                    let prev = this.plan_panel.mode;
                    this.plan_panel.mode = target;
                    this.plan_panel.mode_forward = (target as u8) >= (prev as u8);
                    this.plan_panel.mode_at = Some(Instant::now());
                    this.plan_panel.mode_gen = this.plan_panel.mode_gen.wrapping_add(1);
                    if target == DrawerMode::Edit {
                        this.sync_plan_drawer_editors(&r, window, cx);
                    }
                    cx.notify();
                }))
        };

        let narrow = width / crate::style::zoom() < 470.;
        let toolbar = div()
            .flex_none()
            .px_5()
            .py_2()
            .border_b_1()
            .border_color(c(t.border).opacity(0.55))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .p(zpx(2.))
                    .rounded(zpx(8.))
                    .bg(c(t.surface).opacity(0.75))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(2.))
                    .child(seg("Preview", DrawerMode::Preview, None))
                    .child(seg("Edit", DrawerMode::Edit, None))
                    .child(seg("Diff", DrawerMode::Diff, diff_badge)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .child({
                        let r = rid.clone();
                        div()
                            .id(SharedString::from(format!("plan-save-ws-{rid}")))
                            .h(zpx(26.))
                            .px_2()
                            .rounded(crate::style::r_sm())
                            .border_1()
                            .border_color(c(t.border).opacity(0.65))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(4.))
                            .text_size(zpx(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(t.text_muted))
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .hover_fade(c(t.hover), None)
                            .hover(|s| s.text_color(c(t.text)))
                            .keel_tooltip(move |_, cx| {
                                cx.new(|_| super::tooltip::Tip::new("Write to .keel/plans/ (opt-in)", t)).into()
                            })
                            .child(Icon::Folder.el(zpx(12.)))
                            .child(if card.workspace_path.is_some() {
                                if narrow { "Update" } else { "Update .md" }
                            } else if narrow {
                                "Save"
                            } else {
                                "Save to workspace"
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if this.plan_panel.mode == DrawerMode::Edit {
                                    this.flush_plan_drawer_editors(&r, cx);
                                }
                                this.save_plan_to_workspace(&r, cx);
                            }))
                    })
                    .child({
                        let r = rid.clone();
                        div()
                            .id(SharedString::from(format!("plan-copy-md-{rid}")))
                            .size(zpx(26.))
                            .rounded(crate::style::r_sm())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(c(t.text_muted))
                            .cursor_pointer()
                            .hover_fade(c(t.hover), None)
                            .hover(|s| s.text_color(c(t.text)))
                            .keel_tooltip(move |_, cx| {
                                cx.new(|_| super::tooltip::Tip::new("Copy Markdown", t)).into()
                            })
                            .child(Icon::Copy.el(zpx(13.)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if this.plan_panel.mode == DrawerMode::Edit {
                                    this.flush_plan_drawer_editors(&r, cx);
                                }
                                this.copy_plan_markdown(&r, cx);
                            }))
                    }),
            );

        let status_strip = self
            .plan_panel
            .status_banner
            .clone()
            .map(|(msg, is_err)| {
                div()
                    .flex_none()
                    .px_4()
                    .py_1p5()
                    .bg(if is_err {
                        c(t.danger).opacity(0.1)
                    } else {
                        c(t.success).opacity(0.09)
                    })
                    .border_b_1()
                    .border_color(if is_err {
                        c(t.danger).opacity(0.3)
                    } else {
                        c(t.success).opacity(0.25)
                    })
                    .text_size(zpx(11.5))
                    .text_color(if is_err { c(t.danger) } else { c(t.success) })
                    .child(msg)
            });

        let body_inner = match mode {
            DrawerMode::Preview => self.render_plan_preview_body(row_id, &plan, &card, width, t, window, cx),
            DrawerMode::Edit => self.render_plan_edit_body(row_id, &plan, &card, t, window, cx),
            DrawerMode::Diff => {
                self.render_plan_diff_body(row_id, &plan, parent_plan.as_ref(), &card, t, cx)
            }
        };

        let body = crate::motion::tab_transition(
            div()
                .id(SharedString::from(format!("plan-drawer-scroll-{row_id}")))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .when(narrow, |d| d.px_4().py_5())
                .when(!narrow, |d| d.px_8().py_6())
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .max_w(crate::style::column_content_max())
                        .mx_auto()
                        .pb_4()
                        .flex()
                        .flex_col()
                        .child(body_inner),
                ),
            SharedString::from(format!("plan-drawer-tab-anim-{}", self.plan_panel.mode_gen)),
            self.plan_panel.mode_forward,
            self.plan_panel.mode_at,
            self.reduced(),
        );

        let footer = self.render_plan_drawer_footer(row_id, &plan, &card, t, cx);

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(c(t.window))
            .child(toolbar)
            .children(status_strip)
            .child(body)
            .child(footer)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_plan_preview_body(
        &mut self,
        row_id: &str,
        plan: &Plan,
        card: &CardState,
        width: f32,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut sections: Vec<AnyElement> = Vec::new();
        let rid = row_id.to_string();

        // Title + meta + summary
        sections.push(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(zpx(8.))
                        .child(
                            div()
                                .px_1p5()
                                .py(zpx(2.))
                                .rounded(crate::style::r_sm())
                                .bg(c(t.accent).opacity(0.12))
                                .text_size(zpx(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(t.accent))
                                .child(format!("Plan v{}", plan.version)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(4.))
                                .text_size(zpx(11.5))
                                .text_color(c(t.text_muted))
                                .child(
                                    div()
                                        .size(zpx(6.))
                                        .rounded_full()
                                        .bg(match card.risk {
                                            crate::plan::RiskLevel::Low => c(t.success),
                                            crate::plan::RiskLevel::Medium => c(t.warning),
                                            crate::plan::RiskLevel::High => c(t.danger),
                                        }),
                                )
                                .child(card.risk.label()),
                        )
                        .when_some(card.workspace_path.clone(), |d, path| {
                            d.child(
                                div()
                                    .font_family(MONO)
                                    .text_size(zpx(11.))
                                    .text_color(c(t.text_faint))
                                    .child(path),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(zpx(20.))
                        .line_height(zpx(26.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(t.text))
                        .child(card.title.clone()),
                )
                .when(!card.summary.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(zpx(14.))
                            .line_height(zpx(21.))
                            .text_color(c(t.text_muted))
                            .child(card.summary.clone()),
                    )
                })
                .into_any_element(),
        );

        // Aligned decisions — flat directly on `t.window` with hairline separation.
        if !plan.decisions.is_empty() {
            sections.push(
                div()
                    .pt_5()
                    .border_t_1()
                    .border_color(c(t.border).opacity(0.5))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_size(zpx(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(t.text_muted))
                            .child("Aligned decisions"),
                    )
                    .children(plan.decisions.iter().map(|d| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(zpx(2.))
                            .text_size(zpx(13.))
                            .line_height(zpx(19.))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(t.text))
                                    .child(d.question.clone()),
                            )
                            .child(
                                div()
                                    .text_color(c(t.text_muted))
                                    .child(d.answer.clone()),
                            )
                    }))
                    .into_any_element(),
            );
        }

        // Full rendered detail_md
        if !card.detail_md.trim().is_empty() {
            let key = text_hash(row_id, &card.detail_md);
            if self
                .plan_panel
                .md_cache
                .as_ref()
                .is_none_or(|(k, _, _)| *k != key)
            {
                let born = Instant::now();
                let items: Vec<_> =
                    crate::markdown::parse_markdown_blocks("plan-md", &card.detail_md)
                        .into_iter()
                        .map(|block| {
                            let mut row = TranscriptRowItem::new("plan-md", "assistant", block);
                            row.born = born;
                            row
                        })
                        .collect();
                let list_state = ListState::new(items.len(), ListAlignment::Top, px(600.));
                self.plan_panel.md_cache = Some((key, Rc::new(items), list_state));
            }
            let dark = matches!(
                window.appearance(),
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
            );
            let syntax = keel_theme::resolve_syntax_theme(self.state.ui_settings.theme, dark);
            let content_w = (width / crate::style::zoom() - 64.)
                .max(200.)
                .min(crate::transcript::prose_max_w());
            let handle = window.window_handle();
            let weak = cx.entity().downgrade();
            let rc = Rc::new(crate::transcript::RowContext {
                tokens: t,
                syntax,
                reduced: self.reduced(),
                diagram_menu: None,
                diagram_menu_exit: None,
                diagram_menu_ix: 0,
                diagram_menu_keyboard: false,
                toggles: Rc::new(HashMap::new()),
                copied: None,
                copied_at: None,
                on_action: Rc::new(move |act, cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| match act {
                            crate::transcript::RowAction::OpenFile { path } => {
                                this.show_file(path, window, cx)
                            }
                            crate::transcript::RowAction::OpenUrl { url } => cx.open_url(&url),
                            _ => {}
                        });
                    });
                }),
                order: 0,
                choice_turn: None,
                merges: Rc::new(HashMap::new()),
                mr_fetches: Rc::new(HashMap::new()),
                armed_runs: Rc::new(std::collections::HashSet::new()),
                run_at: None,
                step_from: None,
                tool_from: Default::default(),
                muted: false,
                now: Instant::now(),
                now_ms: crate::trace_view::now_ms(),
                clock_epoch: self.clock_epoch,
                viewport_h: 600.,
                open_lines: Rc::new(HashMap::new()),
                row_heights: self.transcript.row_heights.clone(),
                prose_max_w: crate::transcript::prose_max_w().min(content_w),
                column_w: content_w,
                bubble_max_w: None,
                plan_running: false,
                plan_cards: Rc::new(HashMap::new()),
                subagent_info: Default::default(),
                bubble_menu: false,
                bot_theme: None,
                dm_gutter: None,
                bot_messages: Rc::new(HashMap::new()),
                mention_bots: Rc::new(Vec::new()),
                bot_avatars: Rc::new(HashMap::new()),
                plain_thinking: false,
                probe: None,
            });
            let (_, items, _) = self.plan_panel.md_cache.as_ref().expect("md cache");
            let items = items.clone();
            let comment_anchor = AnnotationAnchor::Section("Design & Details".into());
            let starts_with_heading = card.detail_md.trim_start().starts_with('#');
            let comment_btn = reveal_on_hover(
                "plan-add-sec-comment",
                "plan-sec-design",
                0.,
                1.,
                self.comment_button("plan-cm-sec-design", comment_anchor.clone(), t, cx),
            );
            let rendered_rows = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(zpx(4.))
                .children(items.iter().enumerate().map(|(ix, item)| {
                    let prev = ix.checked_sub(1).map(|p| &items[p]);
                    crate::transcript::render_row(ix, item, prev, &rc)
                }));
            let comment_slot: AnyElement = if starts_with_heading {
                div()
                    .absolute()
                    .top(zpx(22.))
                    .right_0()
                    .child(comment_btn)
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(zpx(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(t.text_muted))
                            .child("Details"),
                    )
                    .child(comment_btn)
                    .into_any_element()
            };
            sections.push(
                div()
                    .relative()
                    .group("plan-sec-design")
                    .pt_5()
                    .border_t_1()
                    .border_color(c(t.border).opacity(0.5))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(comment_slot)
                    .child(rendered_rows)
                    .children(self.render_anchor_annotations(
                        row_id,
                        &comment_anchor,
                        &card.annotations,
                        t,
                        cx,
                    ))
                    .into_any_element(),
            );
        }

        // Steps with inline annotations — flat hairline-separated rows directly on `t.window`.
        let step_count = card.steps.len();
        let mut step_els: Vec<AnyElement> = Vec::new();
        for (ix, step) in card.steps.iter().enumerate() {
            let anchor = AnnotationAnchor::Step(step.id.clone());
            let grp = SharedString::from(format!("plan-drawer-step-{}-{ix}", step.id));
            let cm_btn = reveal_on_hover(
                SharedString::from(format!("plan-cm-rev-{ix}")),
                grp.clone(),
                0.,
                1.,
                self.comment_button(
                    format!("plan-cm-step-{row_id}-{ix}"),
                    anchor.clone(),
                    t,
                    cx,
                ),
            );
            let is_last = ix + 1 == step_count;
            step_els.push(
                div()
                    .group(grp)
                    .py_3()
                    .when(!is_last, |d| {
                        d.border_b_1().border_color(c(t.border).opacity(0.4))
                    })
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap_3()
                            .child(
                                tnum(
                                    div()
                                        .mt(zpx(2.))
                                        .size(zpx(20.))
                                        .flex_none()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(c(t.border).opacity(0.85))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(zpx(11.))
                                        .text_color(c(t.text_muted)),
                                )
                                .child(format!("{}", ix + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(zpx(4.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_start()
                                            .justify_between()
                                            .gap(zpx(8.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(zpx(13.5))
                                                    .line_height(zpx(19.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(c(t.text))
                                                    .child(step.title.clone()),
                                            )
                                            .child(cm_btn),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(zpx(5.))
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .font_family(MONO)
                                                    .text_size(zpx(11.))
                                                    .text_color(c(t.text_faint))
                                                    .child(if step.targets.is_empty() {
                                                        step.kind.as_str().to_string()
                                                    } else {
                                                        format!("{} ·", step.kind.as_str())
                                                    }),
                                            )
                                            .children(step.targets.iter().map(|target| {
                                                let path = target.clone();
                                                let clickable = step.kind != crate::plan::Kind::Run;
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "plan-tgt-{ix}-{target}"
                                                    )))
                                                    .px_1p5()
                                                    .py(zpx(1.))
                                                    .rounded(crate::style::r_sm())
                                                    .bg(crate::style::ink(t, 0.045))
                                                    .font_family(MONO)
                                                    .text_size(zpx(11.))
                                                    .text_color(c(t.text_muted))
                                                    .when(clickable, |el| {
                                                        el.cursor_pointer()
                                                            .hover(|s| {
                                                                s.text_color(c(t.text))
                                                                    .bg(c(t.hover))
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this,
                                                                      _: &ClickEvent,
                                                                      window,
                                                                      cx| {
                                                                    this.show_file(
                                                                        path.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                    })
                                                    .child(target.clone())
                                            })),
                                    )
                                    .when(!step.detail.trim().is_empty(), |d| {
                                        d.child(
                                            div()
                                                .pt(zpx(1.))
                                                .text_size(zpx(13.))
                                                .line_height(zpx(19.))
                                                .text_color(c(t.text_muted))
                                                .child(step.detail.clone()),
                                        )
                                    })
                                    .when(!step.note.trim().is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_size(zpx(12.5))
                                                .text_color(c(t.accent))
                                                .child(format!("Note: {}", step.note.trim())),
                                        )
                                    }),
                            ),
                    )
                    .children(self.render_anchor_annotations(
                        row_id,
                        &anchor,
                        &card.annotations,
                        t,
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        sections.push(
            div()
                .pt_5()
                .border_t_1()
                .border_color(c(t.border).opacity(0.5))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .pb_1()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(6.))
                                .child(
                                    div()
                                        .text_size(zpx(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c(t.text_muted))
                                        .child("Steps"),
                                )
                                .child(
                                    tnum(
                                        div()
                                            .text_size(zpx(12.))
                                            .text_color(c(t.text_faint)),
                                    )
                                    .child(format!("{}", card.steps.len())),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("plan-jump-edit-{rid}")))
                                .text_size(zpx(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(t.accent))
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.8))
                                .child("Edit steps")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.plan_panel.mode = DrawerMode::Edit;
                                    this.plan_panel.mode_at = Some(Instant::now());
                                    this.plan_panel.mode_gen =
                                        this.plan_panel.mode_gen.wrapping_add(1);
                                    this.sync_plan_drawer_editors(&rid, window, cx);
                                    cx.notify();
                                })),
                        ),
                )
                .children(step_els)
                .into_any_element(),
        );

        // Verification & protected controls — flat checklist directly on `t.window`.
        if !card.verification.is_empty() {
            let ver_count = card.verification.len();
            sections.push(
                div()
                    .pt_5()
                    .border_t_1()
                    .border_color(c(t.border).opacity(0.5))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .pb_1()
                            .text_size(zpx(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(t.text_muted))
                            .child("Verification & protected controls"),
                    )
                    .children(card.verification.iter().enumerate().map(|(ix, v)| {
                        let is_last = ix + 1 == ver_count;
                        div()
                            .py_2p5()
                            .when(!is_last, |d| {
                                d.border_b_1().border_color(c(t.border).opacity(0.4))
                            })
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap_2p5()
                            .child(
                                (if v.protected {
                                    Icon::LayerLock
                                } else {
                                    Icon::Check
                                })
                                .el(zpx(13.))
                                .mt(zpx(2.))
                                .text_color(if v.protected {
                                    c(t.warning)
                                } else {
                                    c(t.text_faint)
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(zpx(2.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(zpx(6.))
                                            .child(
                                                div()
                                                    .text_size(zpx(13.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(c(t.text))
                                                    .child(v.target.clone()),
                                            )
                                            .when(v.protected, |d| {
                                                d.child(
                                                    div()
                                                        .px_1p5()
                                                        .rounded(crate::style::r_sm())
                                                        .bg(c(t.warning).opacity(0.12))
                                                        .text_size(zpx(10.))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(c(t.warning))
                                                        .child("Protected"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(zpx(12.5))
                                            .line_height(zpx(18.))
                                            .text_color(c(t.text_muted))
                                            .child(v.check.clone()),
                                    ),
                            )
                    }))
                    .into_any_element(),
            );
        }

        // Out of scope
        if !card.out_of_scope.is_empty() {
            sections.push(
                div()
                    .pt_5()
                    .border_t_1()
                    .border_color(c(t.border).opacity(0.5))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(zpx(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(t.text_muted))
                            .child("Out of scope"),
                    )
                    .children(card.out_of_scope.iter().map(|item| {
                        div()
                            .text_size(zpx(13.))
                            .line_height(zpx(19.))
                            .text_color(c(t.text_faint))
                            .child(format!("• {item}"))
                    }))
                    .into_any_element(),
            );
        }

        div().flex().flex_col().gap_6().children(sections).into_any_element()
    }

    fn comment_button(
        &self,
        id: impl Into<SharedString>,
        anchor: AnnotationAnchor,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id.into())
            .role(gpui::Role::Button)
            .flex_none()
            .h(zpx(22.))
            .px_1p5()
            .rounded(crate::style::r_sm())
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(4.))
            .text_size(zpx(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(t.text_faint))
            .cursor_pointer()
            .hover_fade(c(t.hover), None)
            .hover(|s| s.text_color(c(t.text)))
            .child(Icon::Comment.el(zpx(11.)))
            .child("Comment")
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.start_annotation(anchor.clone(), window, cx);
            }))
    }

    fn render_anchor_annotations(
        &self,
        row_id: &str,
        anchor: &AnnotationAnchor,
        annotations: &[PlanAnnotation],
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        for ann in annotations.iter().filter(|a| &a.anchor == anchor) {
            let tint = kind_tint(ann.kind, t);
            let rid = row_id.to_string();
            let aid = ann.id.clone();
            out.push(
                div()
                    .mt(zpx(4.))
                    .pl_3()
                    .pr_2()
                    .py_1()
                    .bg(tint.opacity(0.05))
                    .border_l_2()
                    .border_color(tint)
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(zpx(2.))
                            .child(
                                div()
                                    .text_size(zpx(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tint)
                                    .child(ann.kind.label()),
                            )
                            .child(
                                div()
                                    .text_size(zpx(12.))
                                    .text_color(c(t.text))
                                    .child(ann.body.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("plan-del-ann-{aid}")))
                            .size(zpx(20.))
                            .rounded(crate::style::r_sm())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(c(t.text_faint))
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(t.danger)).bg(c(t.hover)))
                            .child(Icon::Close.el(zpx(11.)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(card) = this.plan_cards.get_mut(&rid) {
                                    card.annotations.retain(|a| a.id != aid);
                                    card.dirty = true;
                                }
                                this.persist_plan_draft(&rid, cx);
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some((active_anchor, active_kind)) = self.plan_panel.annotating.as_ref()
            && active_anchor == anchor
        {
            let rid = row_id.to_string();
            let inp = self.plan_panel.ann_input.clone();
            out.push(
                div()
                    .mt(zpx(4.))
                    .p_2()
                    .rounded(crate::style::r_md())
                    .bg(c(t.floating))
                    .border_1()
                    .border_color(c(t.accent).opacity(0.5))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(zpx(4.))
                            .children(AnnotationKind::ALL.into_iter().map(|k| {
                                let selected = *active_kind == k;
                                let tint = kind_tint(k, t);
                                div()
                                    .id(SharedString::from(format!("plan-ann-kind-{:?}", k)))
                                    .h(zpx(20.))
                                    .px_1p5()
                                    .rounded(crate::style::r_sm())
                                    .text_size(zpx(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .bg(if selected {
                                        tint.opacity(0.16)
                                    } else {
                                        c(t.surface)
                                    })
                                    .text_color(if selected { tint } else { c(t.text_muted) })
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .child(k.label())
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some((_, kind)) =
                                            this.plan_panel.annotating.as_mut()
                                        {
                                            *kind = k;
                                        }
                                        cx.notify();
                                    }))
                            })),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded(crate::style::r_sm())
                            .bg(c(t.input))
                            .border_1()
                            .border_color(c(t.border).opacity(0.7))
                            .text_size(zpx(12.5))
                            .children(inp),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(zpx(6.))
                            .child(
                                div()
                                    .id("plan-ann-cancel")
                                    .h(zpx(24.))
                                    .px_2()
                                    .rounded(crate::style::r_sm())
                                    .flex()
                                    .items_center()
                                    .text_size(zpx(11.5))
                                    .text_color(c(t.text_muted))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(c(t.text)))
                                    .child("Cancel")
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.plan_panel.annotating = None;
                                        this.plan_panel.ann_input = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("plan-ann-save")
                                    .h(zpx(24.))
                                    .px_2p5()
                                    .rounded(crate::style::r_sm())
                                    .bg(c(t.accent))
                                    .text_color(c(t.text_on_accent))
                                    .flex()
                                    .items_center()
                                    .text_size(zpx(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .child("Add note")
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.submit_annotation(&rid, cx);
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn render_plan_edit_body(
        &self,
        row_id: &str,
        plan: &Plan,
        card: &CardState,
        t: Tokens,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rid = row_id.to_string();
        let raw_md = self.plan_panel.edit_raw_md;

        let sub_toggle = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .id("plan-edit-structured")
                            .h(zpx(24.))
                            .px_2()
                            .rounded(crate::style::r_sm())
                            .bg(if !raw_md {
                                c(t.accent).opacity(0.14)
                            } else {
                                c(t.surface)
                            })
                            .text_size(zpx(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if !raw_md {
                                c(t.accent)
                            } else {
                                c(t.text_muted)
                            })
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .child("Structured")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.plan_panel.edit_raw_md = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("plan-edit-markdown")
                            .h(zpx(24.))
                            .px_2()
                            .rounded(crate::style::r_sm())
                            .bg(if raw_md {
                                c(t.accent).opacity(0.14)
                            } else {
                                c(t.surface)
                            })
                            .text_size(zpx(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if raw_md {
                                c(t.accent)
                            } else {
                                c(t.text_muted)
                            })
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .child("Markdown details")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.plan_panel.edit_raw_md = true;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(zpx(8.))
                    .when(card.has_edits_vs(plan), |d| {
                        let r = rid.clone();
                        d.child(
                            div()
                                .id("plan-revert-orig")
                                .h(zpx(24.))
                                .px_2()
                                .rounded(crate::style::r_sm())
                                .text_size(zpx(11.5))
                                .text_color(c(t.danger))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(c(t.hover)))
                                .child("Revert")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    if let Some(orig) = this.plan_of(&r) {
                                        let mode = this
                                            .plan_cards
                                            .get(&r)
                                            .map(|c| c.mode)
                                            .unwrap_or(ApprovalMode::AutoEdit);
                                        let fresh = CardState::from_plan_with_mode(
                                            &orig,
                                            crate::plan::Phase::Ready,
                                            mode,
                                        );
                                        this.plan_cards.insert(r.clone(), fresh);
                                        this.plan_panel.clear_editors();
                                        this.sync_plan_drawer_editors(&r, window, cx);
                                        this.persist_plan_draft(&r, cx);
                                        this.plan_panel.status_banner =
                                            Some(("Reverted to original plan".into(), false));
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child({
                        let r = rid.clone();
                        div()
                            .id("plan-save-draft-btn")
                            .h(zpx(24.))
                            .px_2p5()
                            .rounded(crate::style::r_sm())
                            .bg(c(t.accent))
                            .text_color(c(t.text_on_accent))
                            .text_size(zpx(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .child("Save draft")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.flush_plan_drawer_editors(&r, cx);
                                cx.notify();
                            }))
                    }),
            );

        if raw_md {
            let md_inp = self.plan_panel.detail_md_input.clone();
            return div()
                .flex()
                .flex_col()
                .gap_3()
                .child(sub_toggle)
                .child(
                    div()
                        .text_size(zpx(11.5))
                        .text_color(c(t.text_faint))
                        .child("Full Markdown specification shown in the Preview tab."),
                )
                .child(
                    div()
                        .min_h(zpx(340.))
                        .p_3()
                        .rounded(crate::style::r_md())
                        .bg(c(t.input))
                        .border_1()
                        .border_color(c(t.border))
                        .font_family(MONO)
                        .text_size(zpx(12.5))
                        .children(md_inp),
                )
                .into_any_element();
        }

        let field = |label: &'static str, child: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(zpx(4.))
                .child(
                    div()
                        .text_size(zpx(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(t.text_muted))
                        .child(label),
                )
                .child(child)
        };

        let mut parts: Vec<AnyElement> = vec![sub_toggle.into_any_element()];
        if let Some(err) = card.validation_error.as_deref() {
            parts.push(
                div()
                    .p_2()
                    .rounded(crate::style::r_sm())
                    .bg(c(t.danger).opacity(0.1))
                    .border_1()
                    .border_color(c(t.danger).opacity(0.35))
                    .text_size(zpx(12.))
                    .text_color(c(t.danger))
                    .child(err.to_string())
                    .into_any_element(),
            );
        }

        parts.push(
            field(
                "Title",
                div()
                    .h(zpx(32.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(crate::style::r_md())
                    .bg(c(t.input))
                    .border_1()
                    .border_color(c(t.border).opacity(0.8))
                    .text_size(zpx(13.))
                    .children(self.plan_panel.title_input.clone())
                    .into_any_element(),
            )
            .into_any_element(),
        );
        parts.push(
            field(
                "Summary",
                div()
                    .p_2()
                    .rounded(crate::style::r_md())
                    .bg(c(t.input))
                    .border_1()
                    .border_color(c(t.border).opacity(0.8))
                    .text_size(zpx(12.5))
                    .children(self.plan_panel.summary_input.clone())
                    .into_any_element(),
            )
            .into_any_element(),
        );

        // Risk toggle
        let risk_rid = rid.clone();
        parts.push(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .child(
                    div()
                        .text_size(zpx(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(t.text_muted))
                        .child("Risk"),
                )
                .child(
                    div()
                        .id("plan-risk-cycle")
                        .h(zpx(24.))
                        .px_2()
                        .rounded(crate::style::r_sm())
                        .bg(c(t.surface))
                        .border_1()
                        .border_color(c(t.border))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(zpx(5.))
                        .text_size(zpx(11.5))
                        .cursor_pointer()
                        .child(
                            div()
                                .size(zpx(6.))
                                .rounded_full()
                                .bg(match card.risk {
                                    crate::plan::RiskLevel::Low => c(t.success),
                                    crate::plan::RiskLevel::Medium => c(t.warning),
                                    crate::plan::RiskLevel::High => c(t.danger),
                                }),
                        )
                        .child(card.risk.label())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(card) = this.plan_cards.get_mut(&risk_rid) {
                                card.risk = card.risk.cycle();
                                card.dirty = true;
                            }
                            this.persist_plan_draft(&risk_rid, cx);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        );

        // Structured steps list — flat hairline-separated blocks directly on `t.window`.
        let total = card.steps.len();
        let mut step_cards = Vec::new();
        for (ix, step) in card.steps.iter().enumerate() {
            let sid = step.id.clone();
            let (r_kind, r_up, r_dn, r_del) = (rid.clone(), rid.clone(), rid.clone(), rid.clone());
            let is_last = ix + 1 == total;
            step_cards.push(
                div()
                    .py_3()
                    .when(!is_last, |d| {
                        d.border_b_1().border_color(c(t.border).opacity(0.45))
                    })
                    .flex()
                    .flex_col()
                    .gap(zpx(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(zpx(6.))
                            .child(
                                tnum(
                                    div()
                                        .size(zpx(18.))
                                        .flex_none()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(c(t.border))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(zpx(10.5))
                                        .text_color(c(t.text_muted)),
                                )
                                .child(format!("{}", ix + 1)),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("pd-kind-{sid}")))
                                    .h(zpx(22.))
                                    .px_1p5()
                                    .rounded(crate::style::r_sm())
                                    .bg(c(t.surface))
                                    .border_1()
                                    .border_color(c(t.border))
                                    .text_size(zpx(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(t.text_muted))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .child(step.kind.as_str())
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.flush_plan_drawer_editors(&r_kind, cx);
                                        if let Some(card) = this.plan_cards.get_mut(&r_kind)
                                            && let Some(st) = card.steps.get_mut(ix)
                                        {
                                            st.kind = st.kind.cycle();
                                        }
                                        this.persist_plan_draft(&r_kind, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id(SharedString::from(format!("pd-up-{sid}")))
                                    .size(zpx(22.))
                                    .rounded(crate::style::r_sm())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(if ix > 0 {
                                        c(t.text_muted)
                                    } else {
                                        c(t.text_faint).opacity(0.35)
                                    })
                                    .when(ix > 0, |b| {
                                        b.cursor_pointer()
                                            .hover(|s| s.bg(c(t.hover)))
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, window, cx| {
                                                    this.flush_plan_drawer_editors(&r_up, cx);
                                                    if let Some(c) = this.plan_cards.get_mut(&r_up)
                                                        && ix > 0
                                                        && ix < c.steps.len()
                                                    {
                                                        let s = c.steps.remove(ix);
                                                        c.steps.insert(ix - 1, s);
                                                    }
                                                    this.sync_plan_drawer_editors(&r_up, window, cx);
                                                    this.persist_plan_draft(&r_up, cx);
                                                    cx.notify();
                                                },
                                            ))
                                    })
                                    .child(Icon::Send.el(zpx(12.))),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("pd-dn-{sid}")))
                                    .size(zpx(22.))
                                    .rounded(crate::style::r_sm())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(if ix + 1 < total {
                                        c(t.text_muted)
                                    } else {
                                        c(t.text_faint).opacity(0.35)
                                    })
                                    .when(ix + 1 < total, |b| {
                                        b.cursor_pointer()
                                            .hover(|s| s.bg(c(t.hover)))
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, window, cx| {
                                                    this.flush_plan_drawer_editors(&r_dn, cx);
                                                    if let Some(c) = this.plan_cards.get_mut(&r_dn)
                                                        && ix + 1 < c.steps.len()
                                                    {
                                                        let s = c.steps.remove(ix);
                                                        c.steps.insert(ix + 1, s);
                                                    }
                                                    this.sync_plan_drawer_editors(&r_dn, window, cx);
                                                    this.persist_plan_draft(&r_dn, cx);
                                                    cx.notify();
                                                },
                                            ))
                                    })
                                    .child(Icon::ArrowDown.el(zpx(12.))),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("pd-del-{sid}")))
                                    .size(zpx(22.))
                                    .rounded(crate::style::r_sm())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(c(t.text_faint))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(c(t.danger)).bg(c(t.hover)))
                                    .child(Icon::Trash.el(zpx(12.)))
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.flush_plan_drawer_editors(&r_del, cx);
                                            if let Some(c) = this.plan_cards.get_mut(&r_del)
                                                && c.steps.len() > 1
                                                && ix < c.steps.len()
                                            {
                                                c.steps.remove(ix);
                                            }
                                            this.sync_plan_drawer_editors(&r_del, window, cx);
                                            this.persist_plan_draft(&r_del, cx);
                                            cx.notify();
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .h(zpx(28.))
                            .px_2()
                            .flex()
                            .items_center()
                            .rounded(crate::style::r_sm())
                            .bg(c(t.input))
                            .text_size(zpx(12.5))
                            .children(self.plan_panel.step_title_inputs.get(&sid).cloned()),
                    )
                    .child(
                        div()
                            .h(zpx(26.))
                            .px_2()
                            .flex()
                            .items_center()
                            .rounded(crate::style::r_sm())
                            .bg(c(t.input))
                            .font_family(MONO)
                            .text_size(zpx(11.5))
                            .children(self.plan_panel.step_targets_inputs.get(&sid).cloned()),
                    )
                    .child(
                        div()
                            .p_1p5()
                            .rounded(crate::style::r_sm())
                            .bg(c(t.input))
                            .text_size(zpx(12.))
                            .children(self.plan_panel.step_detail_inputs.get(&sid).cloned()),
                    )
                    .child(
                        div()
                            .h(zpx(26.))
                            .px_2()
                            .flex()
                            .items_center()
                            .rounded(crate::style::r_sm())
                            .bg(c(t.input))
                            .text_size(zpx(12.))
                            .children(self.plan_panel.step_note_inputs.get(&sid).cloned()),
                    ),
            );
        }

        let r_add = rid.clone();
        parts.push(
            div()
                .pt_4()
                .border_t_1()
                .border_color(c(t.border).opacity(0.5))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .pb_1()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(zpx(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(t.text_muted))
                                .child(format!("Steps ({total})")),
                        )
                        .child(
                            div()
                                .id("pd-add-step")
                                .h(zpx(24.))
                                .px_2()
                                .rounded(crate::style::r_sm())
                                .bg(c(t.surface))
                                .border_1()
                                .border_color(c(t.border))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(4.))
                                .text_size(zpx(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(t.text))
                                .cursor_pointer()
                                .hover(|s| s.bg(c(t.hover)))
                                .child(Icon::Plus.el(zpx(12.)))
                                .child("Add step")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.flush_plan_drawer_editors(&r_add, cx);
                                    if let Some(c) = this.plan_cards.get_mut(&r_add) {
                                        let id =
                                            format!("s-{}", uuid::Uuid::new_v4().simple());
                                        c.steps.push(EditStep {
                                            id,
                                            title: "New step".into(),
                                            detail: String::new(),
                                            note: String::new(),
                                            kind: crate::plan::Kind::Edit,
                                            targets: Vec::new(),
                                        });
                                    }
                                    this.sync_plan_drawer_editors(&r_add, window, cx);
                                    this.persist_plan_draft(&r_add, cx);
                                    cx.notify();
                                })),
                        ),
                )
                .children(step_cards)
                .into_any_element(),
        );

        // Verification editor — flat rows directly on `t.window`.
        let r_ver = rid.clone();
        let ver_total = card.verification.len();
        parts.push(
            div()
                .pt_4()
                .border_t_1()
                .border_color(c(t.border).opacity(0.5))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(zpx(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(t.text_muted))
                        .child("Verification & protected controls"),
                )
                .children(card.verification.iter().enumerate().map(|(vx, item)| {
                    let r_lock = rid.clone();
                    let r_del = rid.clone();
                    let is_last = vx + 1 == ver_total;
                    div()
                        .py_2()
                        .when(!is_last, |d| {
                            d.border_b_1().border_color(c(t.border).opacity(0.4))
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id(SharedString::from(format!("pd-ver-lock-{vx}")))
                                .cursor_pointer()
                                .text_color(if item.protected {
                                    c(t.warning)
                                } else {
                                    c(t.text_faint)
                                })
                                .child(
                                    (if item.protected {
                                        Icon::LayerLock
                                    } else {
                                        Icon::LayerUnlock
                                    })
                                    .el(zpx(13.)),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if let Some(c) = this.plan_cards.get_mut(&r_lock)
                                        && let Some(v) = c.verification.get_mut(vx)
                                    {
                                        v.protected = !v.protected;
                                    }
                                    this.persist_plan_draft(&r_lock, cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(zpx(12.))
                                .text_color(c(t.text))
                                .child(format!("{}: {}", item.target, item.check)),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("pd-ver-del-{vx}")))
                                .cursor_pointer()
                                .text_color(c(t.text_faint))
                                .hover(|s| s.text_color(c(t.danger)))
                                .child(Icon::Close.el(zpx(12.)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if let Some(c) = this.plan_cards.get_mut(&r_del)
                                        && vx < c.verification.len()
                                    {
                                        c.verification.remove(vx);
                                    }
                                    this.persist_plan_draft(&r_del, cx);
                                    cx.notify();
                                })),
                        )
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(zpx(6.))
                        .child(
                            div()
                                .flex_1()
                                .h(zpx(28.))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(crate::style::r_sm())
                                .bg(c(t.input))
                                .text_size(zpx(12.))
                                .children(self.plan_panel.verify_target_input.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(zpx(28.))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(crate::style::r_sm())
                                .bg(c(t.input))
                                .text_size(zpx(12.))
                                .children(self.plan_panel.verify_check_input.clone()),
                        )
                        .child(
                            div()
                                .id("pd-ver-add")
                                .h(zpx(28.))
                                .px_2p5()
                                .rounded(crate::style::r_sm())
                                .bg(c(t.surface))
                                .border_1()
                                .border_color(c(t.border))
                                .flex()
                                .items_center()
                                .text_size(zpx(12.))
                                .cursor_pointer()
                                .child("Add")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    let target = this
                                        .plan_panel
                                        .verify_target_input
                                        .as_ref()
                                        .map(|i| i.read(cx).value().trim().to_string())
                                        .unwrap_or_default();
                                    let check = this
                                        .plan_panel
                                        .verify_check_input
                                        .as_ref()
                                        .map(|i| i.read(cx).value().trim().to_string())
                                        .unwrap_or_default();
                                    if !target.is_empty() && !check.is_empty() {
                                        if let Some(c) = this.plan_cards.get_mut(&r_ver) {
                                            c.verification.push(VerifyItem {
                                                target,
                                                check,
                                                protected: false,
                                            });
                                        }
                                        if let Some(i) = &this.plan_panel.verify_target_input {
                                            i.update(cx, |s, cx| s.set_value("", window, cx));
                                        }
                                        if let Some(i) = &this.plan_panel.verify_check_input {
                                            i.update(cx, |s, cx| s.set_value("", window, cx));
                                        }
                                        this.persist_plan_draft(&r_ver, cx);
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .into_any_element(),
        );

        // Out of scope editor
        let r_oos = rid.clone();
        parts.push(
            div()
                .pt_4()
                .border_t_1()
                .border_color(c(t.border).opacity(0.5))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(zpx(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(t.text_muted))
                        .child("Out of scope"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(zpx(6.))
                        .children(card.out_of_scope.iter().enumerate().map(|(ox, item)| {
                            let r_del = rid.clone();
                            div()
                                .h(zpx(24.))
                                .pl_2()
                                .pr_1p5()
                                .rounded(crate::style::r_sm())
                                .bg(c(t.surface))
                                .border_1()
                                .border_color(c(t.border).opacity(0.8))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(zpx(4.))
                                .text_size(zpx(12.))
                                .child(item.clone())
                                .child(
                                    div()
                                        .id(SharedString::from(format!("pd-oos-del-{ox}")))
                                        .cursor_pointer()
                                        .text_color(c(t.text_faint))
                                        .hover(|s| s.text_color(c(t.danger)))
                                        .child(Icon::Close.el(zpx(11.)))
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                if let Some(c) = this.plan_cards.get_mut(&r_oos_del(&r_del))
                                                    && ox < c.out_of_scope.len()
                                                {
                                                    c.out_of_scope.remove(ox);
                                                }
                                                this.persist_plan_draft(&r_del, cx);
                                                cx.notify();
                                            },
                                        )),
                                )
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(zpx(6.))
                        .child(
                            div()
                                .flex_1()
                                .h(zpx(28.))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(crate::style::r_sm())
                                .bg(c(t.input))
                                .text_size(zpx(12.))
                                .children(self.plan_panel.oos_input.clone()),
                        )
                        .child(
                            div()
                                .id("pd-oos-add")
                                .h(zpx(28.))
                                .px_2p5()
                                .rounded(crate::style::r_sm())
                                .bg(c(t.surface))
                                .border_1()
                                .border_color(c(t.border))
                                .flex()
                                .items_center()
                                .text_size(zpx(12.))
                                .cursor_pointer()
                                .child("Add")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    let val = this
                                        .plan_panel
                                        .oos_input
                                        .as_ref()
                                        .map(|i| i.read(cx).value().trim().to_string())
                                        .unwrap_or_default();
                                    if !val.is_empty() {
                                        if let Some(c) = this.plan_cards.get_mut(&r_oos) {
                                            c.out_of_scope.push(val);
                                        }
                                        if let Some(i) = &this.plan_panel.oos_input {
                                            i.update(cx, |s, cx| s.set_value("", window, cx));
                                        }
                                        this.persist_plan_draft(&r_oos, cx);
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .into_any_element(),
        );

        // Editable Markdown details preview section inline at the bottom
        parts.push(
            div()
                .pt_4()
                .border_t_1()
                .border_color(c(t.border).opacity(0.5))
                .child(field(
                    "Detailed plan specification (Markdown)",
                    div()
                        .p_2p5()
                        .rounded(crate::style::r_md())
                        .bg(c(t.input))
                        .border_1()
                        .border_color(c(t.border).opacity(0.65))
                        .font_family(MONO)
                        .text_size(zpx(12.))
                        .children(self.plan_panel.detail_md_input.clone())
                        .into_any_element(),
                ))
                .into_any_element(),
        );

        div().flex().flex_col().gap_5().children(parts).into_any_element()
    }

    fn render_plan_diff_body(
        &self,
        _row_id: &str,
        plan: &Plan,
        parent: Option<&Plan>,
        card: &CardState,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_parent = parent.is_some();
        let has_edits = card.has_edits_vs(plan);
        if !has_parent && !has_edits {
            return div()
                .py_8()
                .text_size(zpx(13.))
                .text_color(c(t.text_muted))
                .child("No changes yet. Edit the plan or request a revision to compare versions.")
                .into_any_element();
        }
        let vs_edits = if !has_parent {
            true
        } else if !has_edits {
            false
        } else {
            self.plan_panel.diff_vs_edits
        };
        let (before, after, caption) = if vs_edits {
            (
                plan.to_markdown(None),
                plan.to_markdown(Some(card)),
                "Agent original → Your edits".to_string(),
            )
        } else {
            let prev = parent.expect("has parent");
            (
                prev.to_markdown(None),
                plan.to_markdown(Some(card)),
                format!("Plan v{} → Plan v{}", prev.version, plan.version),
            )
        };
        let lines = line_diff(&before, &after);
        let (added, removed) = (
            lines.iter().filter(|l| l.kind == DiffKind::Added).count(),
            lines.iter().filter(|l| l.kind == DiffKind::Removed).count(),
        );

        let toggle = (has_parent && has_edits).then(|| {
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    div()
                        .id("plan-diff-prev")
                        .h(zpx(24.))
                        .px_2()
                        .rounded(crate::style::r_sm())
                        .bg(if !vs_edits {
                            c(t.accent).opacity(0.14)
                        } else {
                            c(t.surface)
                        })
                        .text_size(zpx(11.5))
                        .text_color(if !vs_edits {
                            c(t.accent)
                        } else {
                            c(t.text_muted)
                        })
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child("Vs previous version")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.plan_panel.diff_vs_edits = false;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("plan-diff-edits")
                        .h(zpx(24.))
                        .px_2()
                        .rounded(crate::style::r_sm())
                        .bg(if vs_edits {
                            c(t.accent).opacity(0.14)
                        } else {
                            c(t.surface)
                        })
                        .text_size(zpx(11.5))
                        .text_color(if vs_edits {
                            c(t.accent)
                        } else {
                            c(t.text_muted)
                        })
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child("Your edits")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.plan_panel.diff_vs_edits = true;
                            cx.notify();
                        })),
                )
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(toggle)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(zpx(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(t.text_muted))
                            .child(caption),
                    )
                    .child(
                        tnum(div().flex().flex_row().gap_2().text_size(zpx(11.5)))
                            .child(div().text_color(c(t.success)).child(format!("+{added}")))
                            .child(div().text_color(c(t.danger)).child(format!("-{removed}"))),
                    ),
            )
            .child(
                div()
                    .py_2()
                    .border_t_1()
                    .border_b_1()
                    .border_color(c(t.border).opacity(0.5))
                    .font_family(MONO)
                    .text_size(zpx(11.5))
                    .line_height(zpx(19.))
                    .children(lines.into_iter().map(|line| {
                        let (bg, prefix, fg) = match line.kind {
                            DiffKind::Added => (c(t.success).opacity(0.11), "+", c(t.text)),
                            DiffKind::Removed => (c(t.danger).opacity(0.11), "-", c(t.text)),
                            DiffKind::Same => (gpui::transparent_black(), " ", c(t.text_muted)),
                        };
                        div()
                            .px_2()
                            .bg(bg)
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .w(zpx(10.))
                                    .text_color(match line.kind {
                                        DiffKind::Added => c(t.success),
                                        DiffKind::Removed => c(t.danger),
                                        DiffKind::Same => c(t.text_faint),
                                    })
                                    .child(prefix),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_color(fg)
                                    .child(if line.text.is_empty() {
                                        " ".to_string()
                                    } else {
                                        line.text
                                    }),
                            )
                    })),
            )
            .into_any_element()
    }

    fn render_plan_drawer_footer(
        &self,
        row_id: &str,
        _plan: &Plan,
        card: &CardState,
        t: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rid = row_id.to_string();
        let enabled = card.phase.buttons_enabled();
        let ann_count = card.annotations.len();
        let mode = card.mode;
        let is_bypass = mode == ApprovalMode::Bypass;

        if !enabled {
            return div()
                .flex_none()
                .px_5()
                .py_2p5()
                .border_t_1()
                .border_color(c(t.border).opacity(0.55))
                .bg(c(t.window))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_size(zpx(12.5))
                .text_color(c(t.text_muted))
                .child(if card.phase == crate::plan::Phase::Approved {
                    match card.progress {
                        Some((d, tot)) if tot > 0 => format!("Approved · {d}/{tot} steps"),
                        _ => format!("Approved · {} steps", card.steps.len()),
                    }
                } else {
                    crate::plan::REJECTED.to_string()
                })
                .into_any_element();
        }

        let left_meta = (ann_count > 0 || card.dirty).then(|| {
            div()
                .flex_1()
                .min_w_0()
                .text_size(zpx(11.5))
                .text_color(c(t.text_faint))
                .truncate()
                .child(if ann_count > 0 {
                    format!(
                        "{ann_count} {} ready",
                        if ann_count == 1 {
                            "annotation"
                        } else {
                            "annotations"
                        }
                    )
                } else {
                    "Unsaved changes".to_string()
                })
        });

        let menu = self.plan_panel.show_mode_menu.then(|| {
            let r_fresh = rid.clone();
            let inner = div()
                .id("pd-mode-menu")
                .w(zpx(276.))
                .p_1()
                .rounded(crate::style::r_md())
                .bg(c(t.floating))
                .border_1()
                .border_color(c(t.border))
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::Hsla {
                        a: 0.2,
                        ..c(t.shadow)
                    },
                    offset: gpui::point(zpx(0.), zpx(-6.)),
                    blur_radius: zpx(16.),
                    spread_radius: zpx(0.),
                    inset: false,
                }])
                .flex()
                .flex_col()
                .gap(zpx(2.))
                .occlude()
                .children(ApprovalMode::ALL.into_iter().map(|opt| {
                    let active = opt == mode;
                    let r = rid.clone();
                    div()
                        .id(SharedString::from(format!("pd-opt-{:?}", opt)))
                        .px_2()
                        .py_1p5()
                        .rounded(crate::style::r_sm())
                        .when(active, |d| d.bg(c(t.hover)))
                        .hover(|s| s.bg(c(t.hover)))
                        .flex()
                        .flex_row()
                        .items_start()
                        .justify_between()
                        .gap_2()
                        .cursor_pointer()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(zpx(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if opt == ApprovalMode::Bypass {
                                            c(t.danger)
                                        } else {
                                            c(t.text)
                                        })
                                        .child(opt.label()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(zpx(10.5))
                                        .line_height(zpx(14.))
                                        .text_color(c(t.text_faint))
                                        .child(opt.detail()),
                                ),
                        )
                        .when(active, |d| {
                            d.child(
                                Icon::Check
                                    .el(zpx(12.))
                                    .flex_none()
                                    .text_color(c(t.accent)),
                            )
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(c) = this.plan_cards.get_mut(&r) {
                                c.set_mode(opt);
                            }
                            this.plan_panel.show_mode_menu = false;
                            this.persist_plan_draft(&r, cx);
                            cx.notify();
                        }))
                }))
                .child(div().my_1().h(zpx(1.)).bg(c(t.border).opacity(0.6)))
                .child(
                    div()
                        .id("pd-fresh-ctx")
                        .px_2()
                        .py_1p5()
                        .rounded(crate::style::r_sm())
                        .hover(|s| s.bg(c(t.hover)))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .child(
                            div()
                                .size(zpx(14.))
                                .flex_none()
                                .rounded(zpx(4.))
                                .border_1()
                                .border_color(if card.fresh_context {
                                    c(t.accent)
                                } else {
                                    c(t.border)
                                })
                                .bg(if card.fresh_context {
                                    c(t.accent)
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(c(t.text_on_accent))
                                .when(card.fresh_context, |d| d.child(Icon::Check.el(zpx(10.)))),
                        )
                        .child(
                            div()
                                .text_size(zpx(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(t.text))
                                .child("Run in fresh context"),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(c) = this.plan_cards.get_mut(&r_fresh) {
                                c.fresh_context = !c.fresh_context;
                            }
                            this.persist_plan_draft(&r_fresh, cx);
                            cx.notify();
                        })),
                );
            div().absolute().bottom(zpx(36.)).right_0().child(
                inner.with_animation(
                    "pd-mode-pop",
                    Animation::new(Duration::from_millis(if self.reduced() {
                        1
                    } else {
                        POPOVER_IN.as_millis() as u64
                    }))
                    .with_easing(ease_out_strong),
                    |el, p| el.opacity(p).relative().top(zpx(4. * (1. - p))),
                ),
            )
        });

        let buttons: AnyElement = if ann_count > 0 {
            let (r_send, r_app) = (rid.clone(), rid.clone());
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .child(
                    div()
                        .id("pd-approve-notes")
                        .h(zpx(30.))
                        .px_3()
                        .rounded(crate::style::r_md())
                        .bg(c(t.surface))
                        .border_1()
                        .border_color(c(t.border))
                        .flex()
                        .items_center()
                        .text_size(zpx(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(t.text))
                        .cursor_pointer()
                        .hover_fade(c(t.hover), None)
                        .child("Approve with notes")
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            if this.plan_panel.mode == DrawerMode::Edit {
                                this.flush_plan_drawer_editors(&r_app, cx);
                            }
                            this.approve_plan(&r_app, mode, window, cx);
                        })),
                )
                .child(
                    div()
                        .id("pd-send-notes")
                        .h(zpx(30.))
                        .px_3()
                        .rounded(crate::style::r_md())
                        .bg(c(t.accent))
                        .text_color(c(t.text_on_accent))
                        .flex()
                        .items_center()
                        .text_size(zpx(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.92))
                        .child(format!(
                            "Send {ann_count} {}",
                            if ann_count == 1 { "comment" } else { "comments" }
                        ))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            if this.plan_panel.mode == DrawerMode::Edit {
                                this.flush_plan_drawer_editors(&r_send, cx);
                            }
                            this.send_plan_annotations(&r_send, window, cx);
                        })),
                )
                .into_any_element()
        } else {
            let (r_rev, r_app) = (rid.clone(), rid.clone());
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(zpx(8.))
                .child(
                    div()
                        .id("pd-revise")
                        .h(zpx(30.))
                        .px_2p5()
                        .rounded(crate::style::r_md())
                        .flex()
                        .items_center()
                        .text_size(zpx(12.5))
                        .text_color(c(t.text_muted))
                        .cursor_pointer()
                        .hover(|s| s.text_color(c(t.text)).bg(c(t.hover)))
                        .child("Revise in chat")
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.plan_revising_row = Some(r_rev.clone());
                            this.composer.update(cx, |s, cx| s.focus(window, cx));
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_row()
                        .items_center()
                        .h(zpx(30.))
                        .rounded(crate::style::r_md())
                        .bg(if is_bypass { c(t.danger) } else { c(t.accent) })
                        .text_color(c(t.text_on_accent))
                        .text_size(zpx(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(
                            div()
                                .id("pd-approve-run")
                                .h_full()
                                .pl_3()
                                .pr_2p5()
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.92))
                                .child(format!("Approve & run · {}", mode.short_label()))
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    if this.plan_panel.mode == DrawerMode::Edit {
                                        this.flush_plan_drawer_editors(&r_app, cx);
                                    }
                                    this.approve_plan(&r_app, mode, window, cx);
                                })),
                        )
                        .child(
                            div()
                                .w(zpx(1.))
                                .h(zpx(14.))
                                .bg(c(t.text_on_accent))
                                .opacity(0.25),
                        )
                        .child(
                            div()
                                .id("pd-approve-caret")
                                .h_full()
                                .px_2()
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .child(Icon::ChevronDown.el(zpx(11.)))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.plan_panel.show_mode_menu =
                                        !this.plan_panel.show_mode_menu;
                                    cx.notify();
                                })),
                        )
                        .children(menu),
                )
                .into_any_element()
        };

        div()
            .flex_none()
            .px_5()
            .py_2p5()
            .border_t_1()
            .border_color(c(t.border).opacity(0.55))
            .bg(c(t.window))
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap_2()
            .children(left_meta)
            .child(buttons)
            .into_any_element()
    }
}

fn r_oos_del(rid: &str) -> String {
    rid.to_string()
}

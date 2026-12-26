//! Composer, Questions, and Pickers component for Keel.
//!
//! Controls:
//! - Send / Queue / Stop morph button:
//!   - Idle, any text: Send. Enter sends, Shift+Enter inserts newline.
//!   - Running, field non-empty or images attached: Queue a new turn.
//!   - Running, field empty: Stop. Enter interrupts.
//! - AwaitingInput: composer replaced by Question panel. Digits 1-9 pick option.
//!   Paging if multiple questions. Required questions ignore Escape. Stop interrupts.
//! - Harness, Model, and Folder pickers.
//! - Draft text is device-local per chat in `ui-settings.json`.

#[cfg(test)]
use keel_proto::QuestionOption;
use keel_proto::{QuestionKind, UserInputAnswer, UserInputQuestion};

/// Composer morph action state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryButtonAction {
    Send,
    Queue,
    Stop,
}

impl PrimaryButtonAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Send => "Send",
            Self::Queue => "Queue message",
            Self::Stop => "Stop",
        }
    }
}

/// Compute the primary button action from chat status and text input.
pub fn compute_button_action(is_running: bool, has_content: bool) -> PrimaryButtonAction {
    if !is_running {
        PrimaryButtonAction::Send
    } else if has_content {
        PrimaryButtonAction::Queue
    } else {
        PrimaryButtonAction::Stop
    }
}

/// State for the questions panel when chat status is `awaiting_input`.
#[derive(Debug, Clone)]
pub struct QuestionPanelState {
    pub question_id: String,
    pub questions: Vec<UserInputQuestion>,
    pub current_page: usize,
    pub answers: Vec<UserInputAnswer>,
    /// Focused button (permission) or row (question).
    pub focus: usize,
    /// The focus ring shows only once the keyboard has moved or used it.
    pub keyboard: bool,
    /// Multi-select: checked option indices.
    pub checked: std::collections::BTreeSet<usize>,
    /// The "Other…" field is open.
    pub other_open: bool,
    /// The arguments block is expanded past its clamp.
    pub show_all: bool,
    /// Unique per page shown, for element ids that must not carry state over.
    pub epoch: u64,
}

static PANEL_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl QuestionPanelState {
    pub fn new(question_id: String, questions: Vec<UserInputQuestion>) -> Self {
        let mut panel = Self {
            question_id,
            questions,
            current_page: 0,
            answers: Vec::new(),
            focus: 0,
            keyboard: false,
            checked: Default::default(),
            other_open: false,
            show_all: false,
            epoch: 0,
        };
        panel.reset_page();
        panel
    }

    /// Fresh per-page UI state: focus on Allow (or the first row), no ring.
    fn reset_page(&mut self) {
        self.focus = match self.current_question() {
            Some(q) if q.is_permission() => {
                crate::approval::default_focus(&crate::approval::permission_buttons(q))
            }
            _ => 0,
        };
        self.keyboard = false;
        self.checked.clear();
        self.other_open = false;
        self.show_all = false;
        self.epoch = PANEL_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Answer with the option at `ix` (an index into the question's options).
    pub fn pick(&mut self, ix: usize) -> Option<Vec<UserInputAnswer>> {
        self.select_digit(ix + 1)
    }

    /// Multi-select: check or uncheck option `ix`.
    pub fn toggle(&mut self, ix: usize) {
        if self
            .current_question()
            .is_some_and(|q| ix < q.options.len())
            && !self.checked.remove(&ix)
        {
            self.checked.insert(ix);
        }
    }

    /// Multi-select: send the checked options' ids, one per line.
    pub fn submit_checked(&mut self) -> Option<Vec<UserInputAnswer>> {
        let q = self.current_question()?;
        if self.checked.is_empty() {
            return None;
        }
        let value = self
            .checked
            .iter()
            .filter_map(|&ix| q.options.get(ix))
            .map(|o| o.id.clone())
            .collect::<Vec<_>>()
            .join("\n");
        let kind = q.kind;
        self.record_answer(value, kind)
    }

    pub fn current_question(&self) -> Option<&UserInputQuestion> {
        self.questions.get(self.current_page)
    }

    pub fn is_last_page(&self) -> bool {
        self.current_page + 1 >= self.questions.len()
    }

    /// Select an option by 1-based digit index (1-9).
    pub fn select_digit(&mut self, digit: usize) -> Option<Vec<UserInputAnswer>> {
        let q = self.current_question()?;
        let option_ix = digit.checked_sub(1)?;
        let opt = q.options.get(option_ix)?;
        self.record_answer(opt.id.clone(), q.kind)
    }

    /// Whether the current question takes free text (Input / Editor).
    pub fn needs_text(&self) -> bool {
        self.other_open
            || matches!(
                self.current_question().map(|q| q.kind),
                Some(QuestionKind::Input | QuestionKind::Editor)
            )
    }

    /// Submit free text for the current question.
    pub fn submit_text(&mut self, text: &str) -> Option<Vec<UserInputAnswer>> {
        let kind = self.current_question()?.kind;
        self.record_answer(text.to_string(), kind)
    }

    /// Escape: a required question ignores it (returns `None` and stays put);
    /// an optional one is skipped with an empty answer.
    pub fn escape(&mut self) -> Option<Vec<UserInputAnswer>> {
        let q = self.current_question()?;
        if q.required {
            return None;
        }
        let kind = q.kind;
        self.record_answer(String::new(), kind)
    }

    /// Record an answer for the current question (replacing any earlier answer
    /// for the same question when the user revisited it via tabs) and advance.
    pub fn record_answer(
        &mut self,
        value: String,
        kind: QuestionKind,
    ) -> Option<Vec<UserInputAnswer>> {
        let q_id = self.current_question()?.id.clone();
        if let Some(existing) = self.answers.iter_mut().find(|a| a.question_id == q_id) {
            existing.value = value;
            existing.kind = kind;
        } else {
            self.answers.push(UserInputAnswer {
                question_id: q_id,
                kind,
                value,
            });
        }

        if let Some(next) = (0..self.questions.len()).find(|&ix| {
            ix > self.current_page
                && !self
                    .answers
                    .iter()
                    .any(|a| a.question_id == self.questions[ix].id)
        }) {
            self.current_page = next;
            self.reset_page();
            None
        } else if self.answers.len() >= self.questions.len() {
            Some(std::mem::take(&mut self.answers))
        } else if let Some(unanswered) = (0..self.questions.len()).find(|&ix| {
            !self
                .answers
                .iter()
                .any(|a| a.question_id == self.questions[ix].id)
        }) {
            self.current_page = unanswered;
            self.reset_page();
            None
        } else {
            Some(std::mem::take(&mut self.answers))
        }
    }

    /// Jump directly to a question tab in a multi-question batch.
    pub fn jump_to_page(&mut self, page: usize) {
        if page < self.questions.len() && page != self.current_page {
            self.current_page = page;
            self.reset_page();
        }
    }

    /// Whether question `ix` already has a recorded answer.
    pub fn is_answered(&self, ix: usize) -> bool {
        let Some(q) = self.questions.get(ix) else {
            return false;
        };
        self.answers.iter().any(|a| a.question_id == q.id)
    }

    /// Whether every unanswered question is optional (enables "Skip & use defaults").
    pub fn can_skip_all(&self) -> bool {
        self.questions
            .iter()
            .filter(|q| !self.answers.iter().any(|a| a.question_id == q.id))
            .all(|q| !q.required)
            && !self.questions.iter().any(|q| q.is_permission())
    }

    /// Fill empty answers for all unanswered optional questions and finish the batch.
    pub fn skip_all_optional(&mut self) -> Option<Vec<UserInputAnswer>> {
        if !self.can_skip_all() {
            return None;
        }
        for q in &self.questions {
            if !self.answers.iter().any(|a| a.question_id == q.id) {
                self.answers.push(UserInputAnswer {
                    question_id: q.id.clone(),
                    kind: q.kind,
                    value: String::new(),
                });
            }
        }
        Some(std::mem::take(&mut self.answers))
    }
}

/// Install help is a fixed allowlist, not a URL supplied by an agent.
pub(crate) fn external_agent_setup(id: &str) -> Option<(&'static str, &'static str)> {
    match id {
        "acp_factory" => Some((
            "Factory Droid",
            "https://docs.factory.com/droid-cli/quickstart",
        )),
        "acp_antigravity" => Some((
            "Google Antigravity",
            "https://antigravity.google/docs/cli/acp/#quick-start",
        )),
        "acp_claude" => Some((
            "Claude Code",
            "https://github.com/agentclientprotocol/claude-agent-acp#standalone-executables",
        )),
        _ => None,
    }
}

/// Harness option for the harness picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessOption {
    pub id: String,
    pub display_name: String,
    pub installed: bool,
    pub external: bool,
    pub supports_plan: bool,
    pub supports_model_selection: bool,
    /// Modes this harness honours; one entry hides the permission chip.
    pub permission_modes: Vec<keel_proto::PermissionMode>,
}

impl HarnessOption {
    /// Parse the `list_harnesses` result rows.
    pub fn parse_list(rows: &[serde_json::Value]) -> Vec<Self> {
        rows.iter()
            .filter_map(|v| {
                let id = v.get("id")?.as_str()?.to_string();
                let external = external_agent_setup(&id).is_some()
                    || v["external"].as_bool().unwrap_or_default();
                Some(Self {
                    external,
                    supports_plan: !external && v["supports_plan"].as_bool().unwrap_or(true),
                    supports_model_selection: !external
                        && v["supports_model_selection"].as_bool().unwrap_or(true),
                    display_name: v
                        .get("display_name")
                        .and_then(|d| d.as_str())
                        .unwrap_or(&id)
                        .to_string(),
                    installed: v
                        .get("installed")
                        .and_then(|i| i.as_bool())
                        .unwrap_or(false),
                    permission_modes: v
                        .get("permission_modes")
                        .and_then(|m| serde_json::from_value(m.clone()).ok())
                        .unwrap_or_default(),
                    id,
                })
            })
            .collect()
    }

    /// External agents must be selected explicitly.
    pub fn default_id(list: &[Self]) -> Option<String> {
        list.iter()
            .find(|h| h.installed && !h.external)
            .map(|h| h.id.clone())
    }
}

/// One model from `list_models`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    /// Empty: this model has no effort knob.
    pub reasoning_levels: Vec<String>,
    /// Context size in tokens, when the harness reports it.
    pub context_window: Option<u64>,
    /// The group label the harness gives this model (the user's own endpoint
    /// by its name); `None`: read it from the id, as for every built-in.
    pub provider: Option<String>,
}

/// Parsed `list_models` result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelList {
    pub models: Vec<ModelOption>,
    pub default_model: Option<String>,
}

impl ModelList {
    pub fn parse(res: &serde_json::Value) -> Self {
        let models = res
            .get("models")
            .and_then(|m| m.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        let id = m.get("id")?.as_str()?.to_string();
                        let raw_name = m
                            .get("name")
                            .and_then(|n| n.as_str())
                            .map(str::trim)
                            .filter(|n| !n.is_empty())
                            .unwrap_or(&id);
                        Some(ModelOption {
                            name: crate::model_menu::format_name(raw_name),
                            reasoning_levels: m
                                .get("reasoning_levels")
                                .and_then(|r| r.as_array())
                                .map(|r| {
                                    r.iter()
                                        .filter_map(|l| l.as_str().map(String::from))
                                        .collect()
                                })
                                .unwrap_or_default(),
                            context_window: ["context_window", "contextWindow"]
                                .iter()
                                .find_map(|k| m.get(*k)?.as_u64())
                                .filter(|w| *w > 0),
                            provider: m
                                .get("provider")
                                .and_then(|p| p.as_str())
                                .map(str::trim)
                                .filter(|p| !p.is_empty())
                                .map(String::from),
                            id,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let default_model = res
            .get("default_model")
            .and_then(|d| d.as_str())
            .filter(|d| !d.is_empty())
            .map(String::from);
        Self {
            models,
            default_model,
        }
    }

    pub fn get(&self, id: &str) -> Option<&ModelOption> {
        self.models.iter().find(|m| m.id == id)
    }

    /// The model new sessions use when nothing was picked yet.
    pub fn initial_model(&self) -> String {
        self.default_model
            .clone()
            .or_else(|| self.models.first().map(|m| m.id.clone()))
            .unwrap_or_default()
    }

    /// Effort levels for `model` (empty: no knob, hide the picker).
    pub fn levels(&self, model: &str) -> &[String] {
        self.get(model)
            .map(|m| m.reasoning_levels.as_slice())
            .unwrap_or(&[])
    }

    /// Keep `effort` if `model` supports it, otherwise fall back to the
    /// harness default (empty string). A saved retired poteto lands on
    /// `high` (else the model's top level).
    pub fn coerce_effort(&self, model: &str, effort: &str) -> String {
        let effort = &keel_proto::migrate_effort(effort, self.levels(model));
        if self.levels(model).iter().any(|l| l == effort) {
            effort.to_string()
        } else {
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_agents_are_explicit_and_do_not_use_native_controls() {
        let rows = HarnessOption::parse_list(
            serde_json::json!([
                { "id": "acp_factory", "installed": true },
                {
                    "id": "acp_antigravity", "external": true, "installed": true,
                    "permission_modes": ["ask", "full_access"],
                    "supports_plan": true, "supports_model_selection": true
                },
                { "id": "acp_claude", "external": true, "installed": false },
                { "id": "keel", "installed": true }
            ])
            .as_array()
            .unwrap(),
        );
        for row in &rows[..3] {
            assert!(row.external);
            assert!(!row.supports_plan && !row.supports_model_selection);
        }
        assert_eq!(
            rows[1].permission_modes,
            [keel_proto::PermissionMode::Ask, keel_proto::PermissionMode::FullAccess]
        );
        assert!(!rows[2].installed);
        assert!(!rows[3].external);
        assert!(rows[3].supports_plan && rows[3].supports_model_selection);
        assert_eq!(HarnessOption::default_id(&rows[..3]), None);
        assert_eq!(HarnessOption::default_id(&rows).as_deref(), Some("keel"));
    }

    #[test]
    fn external_install_help_only_opens_known_official_setup_pages() {
        assert_eq!(
            external_agent_setup("acp_factory").map(|(_, url)| url),
            Some("https://docs.factory.com/droid-cli/quickstart")
        );
        assert_eq!(
            external_agent_setup("acp_antigravity").map(|(_, url)| url),
            Some("https://antigravity.google/docs/cli/acp/#quick-start")
        );
        assert_eq!(
            external_agent_setup("acp_claude").map(|(_, url)| url),
            Some("https://github.com/agentclientprotocol/claude-agent-acp#standalone-executables")
        );
        assert_eq!(external_agent_setup("acp_unknown"), None);
        assert_eq!(external_agent_setup("keel"), None);
    }

    #[test]
    fn saved_poteto_effort_coerces_to_a_real_level() {
        let list = ModelList::parse(&serde_json::json!({"models": [
            {"id": "a", "name": "A", "reasoning_levels": ["low", "medium", "high", "xhigh"]},
            {"id": "b", "name": "B", "reasoning_levels": ["off"]}
        ]}));
        assert_eq!(list.coerce_effort("a", "poteto"), "high");
        assert_eq!(list.coerce_effort("b", "poteto"), "");
        assert_eq!(list.coerce_effort("a", "medium"), "medium");
    }

    #[test]
    fn button_action_morphs_correctly() {
        assert_eq!(
            compute_button_action(false, false),
            PrimaryButtonAction::Send
        );
        assert_eq!(
            compute_button_action(false, true),
            PrimaryButtonAction::Send
        );

        // Text or attachments queue a new turn while the current one runs.
        assert_eq!(
            compute_button_action(true, true),
            PrimaryButtonAction::Queue
        );

        // Running with empty text -> Stop
        assert_eq!(
            compute_button_action(true, false),
            PrimaryButtonAction::Stop
        );
    }

    #[test]
    fn question_panel_digit_paging_and_completion() {
        let q1 = UserInputQuestion {
            id: "q1".to_string(),
            kind: QuestionKind::Select,
            prompt: "Choose option:".to_string(),
            options: vec![
                QuestionOption {
                    id: "opt_a".to_string(),
                    label: "A".to_string(),
                    role: Default::default(),
                    detail: None,
                    recommended: false,
                },
                QuestionOption {
                    id: "opt_b".to_string(),
                    label: "B".to_string(),
                    role: Default::default(),
                    detail: None,
                    recommended: false,
                },
            ],
            required: true,
            header: None,
            context: None,
            tool: None,
            multi: false,
            other: false,
        };
        let q2 = UserInputQuestion {
            id: "q2".to_string(),
            kind: QuestionKind::Confirm,
            prompt: "Confirm?".to_string(),
            options: vec![
                QuestionOption {
                    id: "yes".to_string(),
                    label: "Yes".to_string(),
                    role: Default::default(),
                    detail: None,
                    recommended: false,
                },
                QuestionOption {
                    id: "no".to_string(),
                    label: "No".to_string(),
                    role: Default::default(),
                    detail: None,
                    recommended: false,
                },
            ],
            required: false,
            header: None,
            context: None,
            tool: None,
            multi: false,
            other: false,
        };

        let mut panel = QuestionPanelState::new("batch_1".to_string(), vec![q1, q2]);
        assert_eq!(panel.current_page, 0);

        // Digit 1 selects "opt_a" on page 0
        let res = panel.select_digit(1);
        assert!(res.is_none());
        assert_eq!(panel.current_page, 1);

        // Digit 2 selects "no" on page 1, finishing the question set
        let res = panel.select_digit(2);
        assert!(res.is_some());
        let answers = res.unwrap();
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[0].value, "opt_a");
        assert_eq!(answers[1].value, "no");
    }

    fn q(id: &str, kind: QuestionKind, required: bool) -> UserInputQuestion {
        UserInputQuestion {
            id: id.into(),
            kind,
            prompt: "?".into(),
            options: vec![],
            required,
            header: None,
            context: None,
            tool: None,
            multi: false,
            other: false,
        }
    }

    #[test]
    fn text_questions_and_escape_rules() {
        let mut panel = QuestionPanelState::new(
            "b".into(),
            vec![
                q("q1", QuestionKind::Input, true),
                q("q2", QuestionKind::Editor, false),
            ],
        );
        assert!(panel.needs_text());
        // Required: Escape does nothing.
        assert!(panel.escape().is_none());
        assert_eq!(panel.current_page, 0);
        assert!(panel.submit_text("name").is_none());
        assert_eq!(panel.current_page, 1);
        // Optional: Escape skips with an empty answer and completes.
        let answers = panel.escape().unwrap();
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[0].value, "name");
        assert_eq!(answers[1].value, "");
    }

    #[test]
    fn model_list_parsing_and_effort_coercion() {
        let res = serde_json::json!({
            "models": [
                {"id": "a", "name": "Model A", "reasoning_levels": ["low", "high"]},
                {"id": "b", "name": "Model B", "reasoning_levels": []},
                {"id": "antigravity/gemini-3-8-flash", "name": "gemini-3.8-flash"},
                {"id": "minimax/MiniMax-M3.1-Flash", "name": ""}
            ],
            "default_model": "b"
        });
        let list = ModelList::parse(&res);
        assert_eq!(list.models.len(), 4);
        assert_eq!(list.models[2].name, "Gemini 3.8 Flash");
        assert_eq!(list.models[3].name, "MiniMax M3.1 Flash");
        assert_eq!(list.initial_model(), "b");
        assert_eq!(list.levels("a"), ["low".to_string(), "high".to_string()]);
        assert!(list.levels("b").is_empty());
        assert_eq!(list.coerce_effort("a", "high"), "high");
        assert_eq!(list.coerce_effort("b", "high"), "");

        let hs = HarnessOption::parse_list(&[
            serde_json::json!({"id": "mock", "display_name": "Mock", "installed": false}),
            serde_json::json!({"id": "keel", "display_name": "Keel", "installed": true}),
        ]);
        assert_eq!(HarnessOption::default_id(&hs).as_deref(), Some("keel"));
    }
}

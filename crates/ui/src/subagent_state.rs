//! Child status is evidence, not an inference from the enclosing turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChildState {
    Running,
    Waiting,
    Done,
    Failed,
    NotStarted,
    Stopped,
    Interrupted,
    Unknown,
}

impl ChildState {
    pub fn parse(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "blocked" | "awaiting_input" => Self::Waiting,
            "done" | "completed" | "succeeded" => Self::Done,
            "error" | "errored" | "failed" | "rejected" | "timed_out" => Self::Failed,
            "not_started" => Self::NotStarted,
            "cancelled" | "canceled" | "stopped" => Self::Stopped,
            "aborted" | "interrupted" => Self::Interrupted,
            _ => Self::Unknown,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Waiting => "Waiting for input",
            Self::Done => "Completed",
            Self::Failed => "Failed",
            Self::NotStarted => "Not started",
            Self::Stopped => "Stopped",
            Self::Interrupted => "Interrupted",
            Self::Unknown => "Outcome unknown",
        }
    }
    pub fn live(self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ChildCounts {
    pub running: usize,
    pub waiting: usize,
    pub done: usize,
    pub failed: usize,
    pub not_started: usize,
    pub stopped: usize,
    pub interrupted: usize,
    pub unknown: usize,
}
impl ChildCounts {
    pub fn add(&mut self, state: ChildState) {
        *match state {
            ChildState::Running => &mut self.running,
            ChildState::Waiting => &mut self.waiting,
            ChildState::Done => &mut self.done,
            ChildState::Failed => &mut self.failed,
            ChildState::NotStarted => &mut self.not_started,
            ChildState::Stopped => &mut self.stopped,
            ChildState::Interrupted => &mut self.interrupted,
            ChildState::Unknown => &mut self.unknown,
        } += 1;
    }
    pub fn total(self) -> usize {
        self.running
            + self.waiting
            + self.done
            + self.failed
            + self.not_started
            + self.stopped
            + self.interrupted
            + self.unknown
    }
    pub fn live(self) -> bool {
        self.running + self.waiting > 0
    }
    pub fn settle(&mut self) {
        self.interrupted += self.running + self.waiting;
        self.running = 0;
        self.waiting = 0;
    }
    pub fn label(self) -> String {
        if self.running == self.total() {
            return format!("Running {} subagents", self.running);
        }
        if self.done == self.total() {
            return format!("{} subagents done", self.done);
        }
        [
            (self.running, "running"),
            (self.waiting, "waiting"),
            (self.done, "done"),
            (self.failed, "failed"),
            (self.not_started, "not started"),
            (self.stopped, "stopped"),
            (self.interrupted, "interrupted"),
            (self.unknown, "unknown"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, s)| format!("{n} {s}"))
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

pub fn round_limit(summary: &str) -> bool {
    summary.trim() == "The turn reached its model-round limit."
}

pub fn child_caption(state: ChildState, stopping: bool, summary: &str) -> &'static str {
    if state.live() && stopping {
        "Stopping"
    } else if state == ChildState::Failed && round_limit(summary) {
        "Round limit reached"
    } else {
        state.label()
    }
}

pub fn child_duration(
    state: ChildState,
    start: i64,
    duration: Option<u64>,
    now: i64,
) -> Option<String> {
    let ms = if state.live() {
        if start <= 0 {
            return None;
        }
        now.saturating_sub(start).max(0) as u64
    } else {
        duration.filter(|_| state != ChildState::NotStarted)?
    };
    let secs = ms / 1000;
    Some(if secs == 0 && !state.live() {
        "<1s".into()
    } else if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    })
}

pub fn tool_count(record: &serde_json::Value) -> u32 {
    record["parts"].as_array().map_or(0, |parts| {
        parts.iter().filter(|part| part["kind"] == "tool").count() as u32
    })
}

pub fn tool_label(n: u32) -> String {
    if n == 1 {
        "1 tool call".into()
    } else {
        format!("{n} tool calls")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subagent_metadata_tracks_outcomes() {
        assert_eq!(child_duration(ChildState::Running, 0, None, 5000), None);
        assert_eq!(
            child_duration(ChildState::Waiting, 1000, None, 62000).as_deref(),
            Some("1m 01s")
        );
        assert_eq!(
            child_duration(ChildState::Done, 1000, Some(2200), 62000).as_deref(),
            Some("2s")
        );
        assert_eq!(
            child_caption(
                ChildState::Failed,
                true,
                "The turn reached its model-round limit."
            ),
            "Round limit reached"
        );
        assert_eq!(child_caption(ChildState::Done, true, ""), "Completed");
        assert_eq!(
            tool_count(&serde_json::json!({"parts":[{"kind":"tool"},{"kind":"text"}]})),
            1
        );
    }
    #[test]
    fn only_explicit_success_is_done() {
        for s in [
            "",
            "unrecognized",
            "stopped",
            "interrupted",
            "outcome_unknown",
            "blocked",
        ] {
            assert_ne!(ChildState::parse(s), ChildState::Done);
        }
        assert_eq!(ChildState::parse("done"), ChildState::Done);
        assert!(ChildState::parse("blocked").live());
    }
    #[test]
    fn refused_assignments_are_never_live_or_successful() {
        let refused = ChildState::parse("not_started");
        assert_eq!(refused, ChildState::NotStarted);
        assert_eq!(refused.label(), "Not started");
        assert!(!refused.live());
        let mut counts = ChildCounts::default();
        for raw in ["running", "done", "not_started", "not_started"] {
            counts.add(ChildState::parse(raw));
        }
        assert_eq!(counts.label(), "1 running · 1 done · 2 not started");
        counts.settle();
        assert_eq!(counts.label(), "1 done · 2 not started · 1 interrupted");
        assert_eq!(counts.total(), 4);
        assert!(!counts.live());
    }

    #[test]
    fn mixed_counts_survive_interruption() {
        let mut c = ChildCounts::default();
        for state in ["running", "done", "done", "done", "errored", "cancelled"] {
            c.add(ChildState::parse(state));
        }
        assert_eq!(c.label(), "1 running · 3 done · 1 failed · 1 stopped");
        c.settle();
        assert_eq!(c.total(), 6);
        assert!(!c.live());
        assert_eq!(c.label(), "3 done · 1 failed · 1 stopped · 1 interrupted");
        c.settle();
        assert_eq!(c.total(), 6);
    }
}

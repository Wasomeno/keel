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
            Self::Running => "running",
            Self::Waiting => "waiting for input",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::NotStarted => "not started",
            Self::Stopped => "stopped",
            Self::Interrupted => "interrupted",
            Self::Unknown => "outcome unknown",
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

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(refused.label(), "not started");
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

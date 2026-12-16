//! Live retry copy shared by both chat loaders. Never a transcript part.
use std::collections::HashSet;

const RETRY_LABEL: &str = "Retrying request";
const RETRY_VERBS: &[&str] = &[RETRY_LABEL];

#[derive(Default)]
pub(super) struct ModelRetries(HashSet<String>);

impl ModelRetries {
    pub(super) fn set(&mut self, run_id: String, active: bool) {
        if active {
            self.0.insert(run_id);
        } else {
            self.0.remove(&run_id);
        }
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn label(&self) -> Option<&'static str> {
        (!self.0.is_empty()).then_some(RETRY_LABEL)
    }

    pub(super) fn verbs(&self, normal: &'static [&'static str]) -> &'static [&'static str] {
        self.label().map_or(normal, |_| RETRY_VERBS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_stream_retry_updates_shared_loader_and_clears_only_its_run() {
        let mut retries = ModelRetries::default();
        let waiting = &["Thinking"];
        assert_eq!(retries.verbs(waiting), waiting);
        retries.set("first".into(), true);
        retries.set("first".into(), true); // Next backoff in the same run.
        assert_eq!(retries.label(), Some("Retrying request"));
        assert_eq!(retries.verbs(waiting), &["Retrying request"]);
        retries.set("second".into(), true);
        retries.set("first".into(), false);
        assert_eq!(retries.verbs(waiting), &["Retrying request"]);
        retries.set("second".into(), false);
        assert_eq!(retries.verbs(waiting), waiting);
        retries.set("new".into(), true);
        retries.clear();
        assert_eq!(retries.verbs(waiting), waiting);
    }
}

//! Debug-socket probe for the effective motion policy. Never edits the profile
//! or macOS accessibility settings; an abandoned probe expires on its own.
use super::KeelWindow;
use gpui::Context;
use serde_json::json;
use std::time::Duration;

const OVERRIDE_LEASE: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(super) struct MotionOverride {
    forced: Option<bool>,
    generation: u64,
}

impl MotionOverride {
    pub(super) fn effective(&self, saved_or_os: bool) -> bool {
        self.forced.unwrap_or(saved_or_os)
    }

    fn set(&mut self, forced: Option<bool>) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.forced = forced;
        self.generation
    }

    fn expire(&mut self, generation: u64) -> bool {
        self.generation == generation && self.forced.take().is_some()
    }
}

impl KeelWindow {
    /// `motion status|on|off|clear`; on/off temporarily apply to this Keel Debug UI.
    pub(super) fn dev_motion(&mut self, input: &str, cx: &mut Context<Self>) -> String {
        match input {
            "" | "status" => {}
            "on" | "off" => {
                let generation = self.dev_motion_override.set(Some(input == "on"));
                self.sync_effective_reduced_motion(cx);
                cx.notify();
                cx.spawn(async move |window, cx| {
                    cx.background_executor().timer(OVERRIDE_LEASE).await;
                    let _ = window.update(cx, |window, cx| {
                        if window.dev_motion_override.expire(generation) {
                            window.sync_effective_reduced_motion(cx);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            "clear" => {
                self.dev_motion_override.set(None);
                self.sync_effective_reduced_motion(cx);
                cx.notify();
            }
            _ => return "error: expected motion status|on|off|clear".into(),
        }
        json!({
            "stored": self.state.ui_settings.reduced_motion,
            "os_cached": self.os_reduced_motion,
            "testing_override": self.dev_motion_override.forced,
            "effective": self.effective_reduced_motion(),
            "gpui": cx.reduce_motion(),
            "lease_seconds": self.dev_motion_override.forced.map(|_| OVERRIDE_LEASE.as_secs()),
        })
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::MotionOverride;

    #[test]
    fn override_is_applied_only_while_active_and_clear_uses_latest_base() {
        // False/true stand for the otherwise-resolved result of persisted
        // Some(false)/Some(true) or the current OS value under persisted None.
        let mut motion = MotionOverride::default();
        for saved_or_os in [false, true] {
            assert_eq!(motion.effective(saved_or_os), saved_or_os);
            motion.set(Some(!saved_or_os));
            assert_eq!(motion.effective(saved_or_os), !saved_or_os);
            motion.set(None);
            assert_eq!(motion.effective(saved_or_os), saved_or_os);
        }
    }

    #[test]
    fn an_older_lease_never_clears_a_new_override_or_reverts_a_clear() {
        let mut motion = MotionOverride::default();
        let old = motion.set(Some(true));
        let new = motion.set(Some(false));
        assert!(!motion.expire(old));
        assert!(!motion.effective(true));
        assert!(motion.expire(new));
        assert!(motion.effective(true));
        assert!(!motion.expire(new));

        let explicit = motion.set(Some(false));
        motion.set(None);
        assert!(!motion.expire(explicit));
        assert!(motion.effective(true));
    }
}

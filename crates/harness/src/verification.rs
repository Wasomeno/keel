//! Conservative summaries of recognizable test commands in one native turn.
//! This is reported runner output, not an attestation that the code is correct.

use std::collections::{HashMap, HashSet};

use keel_proto::VerificationCounts;
use serde_json::Value;

#[derive(Clone, Copy)]
enum Runner {
    Libtest,
    Unittest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Result {
    Passed,
    Failed,
    Zero,
    NotRun,
    Unknown,
    Stale,
}

impl Runner {
    // Accept only simple shell words. Pipelines, wrappers, substitutions, and
    // redirects can hide the runner's actual exit status or edit the files.
    fn recognize(command: &str) -> Option<Self> {
        if command.contains(['\n', '\r']) {
            return None;
        }
        let args = command.split_ascii_whitespace().collect::<Vec<_>>();
        if args.iter().any(|arg| {
            matches!(*arg, "--help" | "-h" | "--version" | "--list")
                || !arg
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-./:=+".contains(&c))
        }) {
            return None;
        }
        match args.as_slice() {
            ["cargo", "test", ..] => Some(Self::Libtest),
            ["python" | "python3", "-m", "unittest", ..]
            | ["python" | "python3", "-B", "-m", "unittest", ..] => Some(Self::Unittest),
            _ => None,
        }
    }

    fn result(self, output: &str, is_error: bool, effect_unknown: bool) -> Result {
        if effect_unknown {
            return Result::Unknown;
        }
        let mut lines = output.lines();
        let first = lines.next().unwrap_or_default();
        let Some(exit) = first
            .strip_prefix("exit: ")
            .and_then(|n| n.parse::<i32>().ok())
        else {
            if is_error
                && (first.starts_with("permission denied:")
                    || first == "cancelled before execution"
                    || first.starts_with("plan mode:"))
            {
                return Result::NotRun;
            }
            return Result::Unknown;
        };
        // Don't treat a truncated collection of suites or a hook error as
        // proof that a runner passed. Match the Bash receipt and runner footer.
        if is_error != (exit != 0) || output.contains("bytes truncated ...]") {
            return Result::Unknown;
        }
        match self {
            Self::Libtest => {
                let mut saw_summary = false;
                let mut ran = false;
                let mut failed = false;
                for line in lines {
                    let Some(summary) = line.strip_prefix("test result: ") else {
                        continue;
                    };
                    let Some((status, counts)) = summary.split_once(". ") else {
                        return Result::Unknown;
                    };
                    let mut counts = counts.split("; ");
                    let row = (
                        count(counts.next(), " passed"),
                        count(counts.next(), " failed"),
                    );
                    let (Some(passes), Some(failures)) = row else {
                        return Result::Unknown;
                    };
                    if !matches!(status, "ok" | "FAILED") || (status == "FAILED") != (failures > 0)
                    {
                        return Result::Unknown;
                    }
                    saw_summary = true;
                    ran |= passes > 0;
                    failed |= failures > 0;
                }
                match (exit == 0, saw_summary, ran, failed) {
                    (true, true, true, false) => Result::Passed,
                    (true, true, false, false) => Result::Zero,
                    (false, true, _, true) => Result::Failed,
                    _ => Result::Unknown,
                }
            }
            Self::Unittest => {
                let mut totals = None;
                let mut result = Result::Unknown;
                for line in lines {
                    if let Some(n) = line
                        .strip_prefix("Ran ")
                        .and_then(|s| s.split_once(" test"))
                    {
                        totals = n.0.parse::<u32>().ok();
                    } else if let Some(total) = totals {
                        match (exit, line) {
                            (0, "OK") if total > 0 => result = Result::Passed,
                            (0, "OK" | "NO TESTS RAN") if total == 0 => result = Result::Zero,
                            (0, line) if line.starts_with("OK (skipped=") => {
                                result = match line
                                    .strip_prefix("OK (skipped=")
                                    .and_then(|s| s.strip_suffix(')'))
                                    .and_then(|n| n.parse::<u32>().ok())
                                {
                                    Some(skipped) if skipped == total => Result::Zero,
                                    Some(skipped) if skipped < total => Result::Passed,
                                    _ => Result::Unknown,
                                };
                            }
                            // Python 3.14 returns status 5 for a zero-test run.
                            (5, "NO TESTS RAN") if total == 0 => result = Result::Zero,
                            (1, line) if total > 0 && line.starts_with("FAILED (") => {
                                result = Result::Failed;
                            }
                            _ => {}
                        }
                    }
                }
                result
            }
        }
    }
}

fn count(field: Option<&str>, suffix: &str) -> Option<u32> {
    field?.strip_suffix(suffix)?.parse().ok()
}

fn workspace_write(name: &str) -> bool {
    matches!(name, "write" | "edit" | "apply_patch")
}

#[derive(Default)]
pub(crate) struct Verification {
    pending_checks: HashMap<String, (Runner, bool)>,
    pub(crate) teammate: bool,
    commands: HashMap<String, String>,
    prior_checks: HashMap<String, Vec<Result>>,
    pending_writes: HashSet<String>,
    pub(crate) observed_write: bool,
    pub(crate) counts: VerificationCounts,
}

impl Verification {
    pub(crate) fn started(&mut self, id: &str, name: &str, arguments: &Value) {
        if workspace_write(name) {
            self.pending_writes.insert(id.to_owned());
            for (_, overlapped_write) in self.pending_checks.values_mut() {
                *overlapped_write = true;
            }
        } else if name == "bash"
            && let Some(runner) = arguments
                .get("command")
                .and_then(Value::as_str)
                .and_then(Runner::recognize)
        {
            if self.teammate && let Some(command) = arguments["command"].as_str() {
                self.commands.insert(id.to_owned(), command.to_owned());
            }
            let overlapped_write = !self.pending_writes.is_empty();
            self.pending_checks
                .insert(id.to_owned(), (runner, overlapped_write));
        }
    }

    pub(crate) fn finished(
        &mut self,
        id: &str,
        name: &str,
        output: &str,
        is_error: bool,
        effect_unknown: bool,
    ) {
        if workspace_write(name) && self.pending_writes.remove(id) && (!is_error || effect_unknown)
        {
            self.observed_write = true;
            for result in self.prior_checks.values_mut().flatten() {
                if matches!(*result, Result::Passed | Result::Failed | Result::Zero) {
                    *result = Result::Stale;
                }
            }
            stale(&mut self.counts);
        }
        if name == "bash"
            && let Some((runner, overlapped_write)) = self.pending_checks.remove(id)
        {
            let result = runner.result(output, is_error, effect_unknown);
            let result = if overlapped_write
                && matches!(result, Result::Passed | Result::Failed | Result::Zero)
            {
                Result::Stale
            } else {
                result
            };
            // Only a proven pass for the exact same command resolves an
            // earlier attempt. Keep unrelated failures and partial checks.
            if let Some(command) = self.commands.remove(id) {
                let prior = self.prior_checks.entry(command).or_default();
                if result == Result::Passed {
                    for old in prior.drain(..) {
                        let count = match old {
                            Result::Passed => &mut self.counts.passed,
                            Result::Failed => &mut self.counts.failed,
                            Result::Zero => &mut self.counts.zero,
                            Result::NotRun => &mut self.counts.not_run,
                            Result::Unknown => &mut self.counts.unknown,
                            Result::Stale => &mut self.counts.stale,
                        };
                        *count = count.saturating_sub(1);
                    }
                }
                prior.push(result);
            }
            let count = match result {
                Result::Passed => &mut self.counts.passed,
                Result::Failed => &mut self.counts.failed,
                Result::Zero => &mut self.counts.zero,
                Result::NotRun => &mut self.counts.not_run,
                Result::Unknown => &mut self.counts.unknown,
                Result::Stale => &mut self.counts.stale,
            };
            *count = count.saturating_add(1);
        }
    }

    /// In a live turn, a later steered sub-run may edit after an earlier check.
    pub(crate) fn add(&mut self, later: Self) {
        if later.observed_write {
            self.observed_write = true;
            stale(&mut self.counts);
        }
        let VerificationCounts {
            passed,
            failed,
            zero,
            not_run,
            unknown,
            stale,
        } = later.counts;
        self.counts.passed = self.counts.passed.saturating_add(passed);
        self.counts.failed = self.counts.failed.saturating_add(failed);
        self.counts.zero = self.counts.zero.saturating_add(zero);
        self.counts.not_run = self.counts.not_run.saturating_add(not_run);
        self.counts.unknown = self.counts.unknown.saturating_add(unknown);
        self.counts.stale = self.counts.stale.saturating_add(stale);
    }
}

fn stale(counts: &mut VerificationCounts) {
    counts.stale = counts
        .stale
        .saturating_add(std::mem::take(&mut counts.passed))
        .saturating_add(std::mem::take(&mut counts.failed))
        .saturating_add(std::mem::take(&mut counts.zero));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn teammate_recheck_resolves_only_the_matching_command() {
        for teammate in [false, true] {
            let mut checks = Verification { teammate, ..Default::default() };
            for cmd in ["cargo test first", "cargo test second", "cargo test first"] {
                let passing = checks.counts.failed == 2;
                checks.started("test", "bash", &json!({"command":cmd}));
                let output = if passing {
                    "exit: 0\nstdout:\ntest result: ok. 1 passed; 0 failed; 4 ignored"
                } else {
                    "exit: 1\nstdout:\ntest result: FAILED. 0 passed; 1 failed; 4 ignored"
                };
                checks.finished("test", "bash", output, !passing, false);
            }
            assert_eq!(checks.counts.passed, 1);
            assert_eq!(checks.counts.failed, if teammate { 1 } else { 2 });
        }
    }

    #[test]
    fn reports_test_execution_and_never_confuses_exit_zero_with_a_pass() {
        let run = |command: &str, output, error| {
            Runner::recognize(command)
                .unwrap()
                .result(output, error, false)
        };
        assert_eq!(
            run(
                "cargo test -q",
                "exit: 0\nstdout:\ntest result: ok. 1 passed; 0 failed; 4 ignored",
                false
            ),
            Result::Passed,
        );
        assert_eq!(
            run(
                "cargo test -- unused",
                "exit: 0\nstdout:\ntest result: ok. 0 passed; 0 failed; 0 ignored; 9 filtered out",
                false
            ),
            Result::Zero,
        );
        assert_eq!(
            run(
                "cargo test",
                "exit: 101\nstdout:\ntest result: FAILED. 2 passed; 1 failed; 0 ignored",
                true
            ),
            Result::Failed,
        );
        assert_eq!(run("cargo test", "exit: 0", false), Result::Unknown);
        assert_eq!(
            run(
                "cargo test",
                "exit: 101\nstderr:\nerror: could not compile",
                true
            ),
            Result::Unknown,
        );
        assert_eq!(
            run(
                "cargo test",
                "exit: 0\n[... 1024 bytes truncated ...]\ntest result: ok. 2 passed; 0 failed",
                false
            ),
            Result::Unknown,
        );
        assert_eq!(
            run("cargo test", "permission denied: not authorized", true),
            Result::NotRun
        );
        assert_eq!(
            run(
                "python3 -B -m unittest",
                "exit: 0\nstderr:\nRan 2 tests in 0.001s\n\nOK",
                false
            ),
            Result::Passed,
        );
        assert_eq!(
            run(
                "python3 -m unittest",
                "exit: 5\nstderr:\nRan 0 tests in 0.000s\n\nNO TESTS RAN",
                true
            ),
            Result::Zero,
        );
        assert_eq!(
            run(
                "python3 -m unittest",
                "exit: 0\nstderr:\nRan 1 test in 0.001s\n\nOK (skipped=1)",
                false
            ),
            Result::Zero,
        );
        assert_eq!(
            run(
                "python -m unittest",
                "exit: 1\nstderr:\nRan 1 test in 0.001s\n\nFAILED (failures=1)",
                true
            ),
            Result::Failed,
        );
        for command in [
            "cargo test | cat",
            "cargo test || true",
            "echo cargo test",
            "cargo test -- --list",
            "npm test",
        ] {
            assert!(Runner::recognize(command).is_none(), "{command}");
        }
    }

    #[test]
    fn later_edits_and_overlapping_checks_do_not_count_as_current() {
        let output = "exit: 0\ntest result: ok. 1 passed; 0 failed";
        let args = json!({"command": "cargo test"});
        let mut counts = Verification::default();
        counts.started("first", "bash", &args);
        counts.finished("first", "bash", output, false, false);
        assert_eq!(counts.counts.passed, 1);
        counts.started("denied", "edit", &Value::Null);
        counts.finished("denied", "edit", "permission denied: no", true, false);
        assert_eq!(
            counts.counts.passed, 1,
            "a denied edit cannot supersede a settled check"
        );

        let mut later = Verification::default();
        later.started("edit", "edit", &Value::Null);
        later.started("overlap", "bash", &args);
        later.finished("overlap", "bash", output, false, false);
        later.finished("edit", "edit", "changed", false, false);
        later.started("fresh", "bash", &args);
        later.finished("fresh", "bash", output, false, false);
        counts.add(later);
        assert_eq!(counts.counts.stale, 2);
        assert_eq!(counts.counts.passed, 1);
    }
}

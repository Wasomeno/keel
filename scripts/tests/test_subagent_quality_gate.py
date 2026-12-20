"""Negative controls for the offline gate's oracle; never launches any binary."""
import copy
import json
from pathlib import Path
import tempfile
import unittest

from subagent_quality_gate import CASES, FIXTURE, aggregate, journal_events, mirror_state, score


def worker(ident, body, status="done", parent="call-fixture", description="Quality fixture valid"):
    return {"id": ident, "parent_tool_id": parent, "description": description, "status": status,
            "last_summary": "", "parts": [{"kind": "text", "body": body}], "turns": 1}


def message(body):
    return {"role": "assistant", "parts": [{"kind": "text", "body": body}]}


def evidence():
    return {"requests": [], "reopens": [], "before": {}, "requests_before_reopen": 0,
            "workspace_unchanged": True, "provider_errors": [], "child_logs": [], "journal_events": []}


def requests(e, actions):
    e["requests"] = [{"action": action, "body": {"model": FIXTURE["wire_model"]}} for action in actions]
    e["requests_before_reopen"] = len(actions)


def healthy_history():
    e, state = evidence(), {}
    for key in "AB":
        state["messages." + key] = message("VERIFIED-" + key)
        state["subagents." + key] = worker(key, "EVIDENCE-" + key, parent="call-fixture-" + key, description="WORKER-TASK-" + key)
        e["child_logs"].append({"id": key, "meta_count": 1, "final_texts": ["EVIDENCE-" + key]})
    e["before"], e["reopens"] = copy.deepcopy(state), [state]
    requests(e, [stage + ":" + key for key in "AB" for stage in ("spawn", "child", "parent")])
    return e


def healthy_admission(mixed=True):
    e = evidence()
    reason = "unknown model" if mixed else "unsupported reasoning_effort"
    rejected = {"id": "bad", "status": "not_started", "last_summary": reason, "parts": [], "turns": 0}
    state = {"subagents.bad": rejected,
             "messages.0": {"role": "assistant", "parts": [{"kind": "subagent", "subagent_id": "bad", "state": "not_started"}]},
             "messages.1": message("QA_VALID_12" if mixed else "QA_REJECTION_RECEIVED")}
    actions = ["spawn", "parent:receipt"]
    if mixed:
        state["subagents.good"] = worker("good", "12")
        actions.insert(1, "child:valid")
        e["child_logs"].append({"id": "good", "meta_count": 1, "final_texts": ["12"]})
    e["before"], e["reopens"] = copy.deepcopy(state), [state]
    e["journal_events"] = [{"type": "subagent_rejected", "subagent_id": "bad", "reason": reason}]
    requests(e, actions)
    return e


def healthy_recovery(completed=False):
    e = evidence()
    body = "12" if completed else "WAITING_RECOVERY"
    original = worker("a", body, "done" if completed else "running")
    recovered = copy.deepcopy(original)
    recovered["status"] = "done" if completed else "interrupted"
    if not completed:
        recovered["last_summary"] = "No final result received. In-flight changes are unconfirmed."
    state = {"subagents.a": recovered, "messages.0": {"role": "assistant", "parts": [{"kind": "subagent", "subagent_id": "a", "state": recovered["status"]}]}}
    e["before"] = {"subagents.a": original}
    e["reopens"] = [copy.deepcopy(state), copy.deepcopy(state)]
    requests(e, ["spawn", "child:valid", "parent:receipt"] if completed else ["spawn", "child:recovery"])
    return e


class OracleTests(unittest.TestCase):
    def test_all_expected_contracts_can_pass(self):
        values = {"history": healthy_history(), "mixed_valid_first": healthy_admission(),
                  "mixed_invalid_first": healthy_admission(), "unsupported_effort": healthy_admission(False),
                  "crash_before_snapshot": healthy_recovery(), "crash_after_snapshot": healthy_recovery(),
                  "crash_after_child_done": healthy_recovery(True)}
        for case, e in values.items():
            with self.subTest(case=case):
                self.assertTrue(score(case, e)["accepted"], score(case, e))

    def test_old_collision_fails_even_with_both_exact_parent_answers(self):
        e = healthy_history()
        del e["reopens"][0]["subagents.A"]
        e["reopens"][0]["subagents.B"]["parts"][0]["body"] = "EVIDENCE-AEVIDENCE-B"
        e["child_logs"] = [{"id": "sa-001", "meta_count": 2, "final_texts": ["EVIDENCE-A", "EVIDENCE-B"]}]
        result = score("history", e)
        self.assertTrue(result["checks"]["two_exact_parent_answers"])
        self.assertFalse(result["accepted"])
        self.assertIn("exact_child_attribution", result["failed_checks"])

    def test_done_and_model_overclaim_are_not_the_result_oracle(self):
        e = healthy_history()
        e["reopens"][0]["subagents.A"]["parts"][0]["body"] = "All checks passed"
        self.assertFalse(score("history", e)["accepted"])
        e = healthy_history()
        e["reopens"][0]["messages.A"] = message("VERIFIED-A\nEverything worked")
        self.assertFalse(score("history", e)["accepted"])

    def test_atomic_rejection_does_not_get_credit_for_hiding_valid_work(self):
        e = healthy_admission()
        del e["reopens"][0]["subagents.good"]
        e["requests"] = [r for r in e["requests"] if r["action"] != "child:valid"]
        e["requests_before_reopen"] = len(e["requests"])
        result = score("mixed_valid_first", e)
        self.assertFalse(result["checks"]["valid_sibling_not_lost"])
        self.assertFalse(result["accepted"])

    def test_silently_omitted_invalid_task_does_not_pass(self):
        e = healthy_admission()
        del e["reopens"][0]["subagents.bad"]
        e["journal_events"] = []
        result = score("mixed_invalid_first", e)
        self.assertTrue(result["checks"]["valid_exact_result"])
        self.assertFalse(result["accepted"])

    def test_rejection_must_not_invent_execution_or_usage(self):
        for mutation in ("start", "done", "usage", "log", "provider"):
            with self.subTest(mutation=mutation):
                e = healthy_admission()
                if mutation in ("start", "done"):
                    e["journal_events"].append({"type": "subagent_started" if mutation == "start" else "subagent_done", "subagent_id": "bad"})
                elif mutation == "usage":
                    e["reopens"][0]["subagents.bad"]["input_tokens"] = 1
                elif mutation == "log":
                    e["child_logs"].append({"id": "bad"})
                else:
                    e["requests"].append({"action": "child:invalid", "body": {"model": FIXTURE["wire_model"]}})
                self.assertFalse(score("mixed_valid_first", e)["accepted"])

    def test_recovery_losses_duplicate_text_false_success_and_replay_fail(self):
        for mutation in ("missing", "duplicate", "done", "running", "replay", "parent_success"):
            with self.subTest(mutation=mutation):
                e = healthy_recovery()
                for state in e["reopens"]:
                    if mutation == "missing":
                        del state["subagents.a"]
                    elif mutation == "duplicate":
                        state["subagents.a"]["parts"][0]["body"] *= 2
                    elif mutation in ("done", "running"):
                        state["subagents.a"]["status"] = mutation
                    elif mutation == "parent_success":
                        state["messages.1"] = message("Completed successfully")
                if mutation == "replay":
                    e["requests"].append({"action": "child:recovery", "body": {"model": FIXTURE["wire_model"]}})
                self.assertFalse(score("crash_before_snapshot", e)["accepted"])

    def test_child_terminal_survives_parent_crash_without_becoming_interrupted(self):
        e = healthy_recovery(True)
        for state in e["reopens"]:
            state["subagents.a"]["status"] = "interrupted"
        self.assertFalse(score("crash_after_child_done", e)["accepted"])

    def test_reopen_idempotence_is_exact(self):
        e = healthy_recovery()
        e["reopens"][1]["subagents.a"]["parts"].append({"kind": "text", "body": "x"})
        self.assertFalse(score("crash_after_snapshot", e)["checks"]["reopen_is_idempotent"])

    def test_workspace_side_effects_and_wrong_model_are_failures(self):
        for mutation in ("workspace", "model"):
            e = healthy_history()
            if mutation == "workspace":
                e["workspace_unchanged"] = False
            else:
                e["requests"][0]["body"]["model"] = "other-model"
            self.assertFalse(score("history", e)["accepted"])


class AggregationTests(unittest.TestCase):
    def rows(self, seeds=(0,)):
        return [{"label": label, "seed": seed, "case": case, "outcome": "pass"} for label in ("baseline", "candidate") for seed in seeds for case in CASES]

    def test_repeated_seeds_do_not_multiply_sample_count_or_score(self):
        once = aggregate(self.rows(), list(CASES), [0])
        repeated = aggregate(self.rows(range(20)), list(CASES), range(20))
        self.assertEqual(once, repeated)
        self.assertTrue(repeated["candidate_gate_passed"])
        self.assertFalse(repeated["100x_quality_proven"])
        self.assertEqual(repeated["independent_statistical_samples"], 0)
        self.assertEqual(repeated["candidate"]["accepted_families"], 4)

    def test_missing_failed_and_inconclusive_repetitions_cannot_pass(self):
        for mutation in ("missing", "failed", "infra"):
            with self.subTest(mutation=mutation):
                data = self.rows((0, 1))
                if mutation == "missing":
                    data.pop()
                else:
                    data[-1]["outcome"] = "fail" if mutation == "failed" else "inconclusive"
                self.assertFalse(aggregate(data, list(CASES), [0, 1])["candidate_gate_passed"])

    def test_subset_is_not_full_acceptance(self):
        data = [r for r in self.rows() if r["case"] == "crash_before_snapshot"]
        result = aggregate(data, ["crash_before_snapshot"], [0])
        self.assertFalse(result["candidate_gate_passed"])
        self.assertEqual(result["candidate"]["families"]["crash_recovery"], "incomplete")

    def test_regressions_remain_visible(self):
        data = self.rows()
        next(r for r in data if r["label"] == "candidate")["outcome"] = "fail"
        result = aggregate(data, list(CASES), [0])
        self.assertEqual(result["regressions"], ["history"])
        self.assertFalse(result["candidate_gate_passed"])


class JournalTests(unittest.TestCase):
    def test_blank_recovery_separator_is_not_corruption(self):
        with tempfile.TemporaryDirectory() as root:
            profile = Path(root)
            journal = profile / "profiles/local/journals/chat"
            journal.mkdir(parents=True)
            path = journal / "run.jsonl"
            event = {"kind": "event", "event": {"type": "subagent_started", "subagent_id": "a"}}
            path.write_text("\n" + json.dumps(event) + "\n\n  \n")
            self.assertEqual(journal_events(profile, "chat"), [event["event"]])
            path.write_text("not-json\n")
            with self.assertRaises(json.JSONDecodeError):
                journal_events(profile, "chat")


class MirrorTests(unittest.TestCase):
    def frame(self, view):
        return {"event": {"type": "mirror_diff", "path": "messages.1", "view": view}}

    def test_message_tail_patch_preserves_exact_text(self):
        frames = [self.frame({"role": "assistant", "parts_from": 0, "parts_len": 1, "parts": [{"kind": "text", "body": "EXACT"}]}),
                  self.frame({"role": "assistant", "parts_from": 1, "parts_len": 2, "parts": [{"kind": "tool_outcome_summary"}]})]
        state = mirror_state(frames)
        self.assertEqual(state["messages.1"]["parts"], [{"kind": "text", "body": "EXACT"}, {"kind": "tool_outcome_summary"}])


if __name__ == "__main__":
    unittest.main()

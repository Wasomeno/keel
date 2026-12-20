"""Independent oracle negative controls; no app launch or provider inference."""
import copy
import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from subagent_delivery_gate import (CASES, FIXTURE, PARENT_FINAL, TITLE, aggregate,
    contract_for, direct_lookup_control, independently_correct, score, unpack_receipt)


def healthy(case="correct_first",verified=True):
    contract=contract_for(case)
    evidence=copy.deepcopy(FIXTURE["correct"])
    evidence["status"]="verified"
    evidence["scope"]="exact_source_evidence"
    evidence["repair_attempts"]=int(case in ("wrong_quote_repair","missing_row_repair"))
    for row in evidence["evidence"]:
        row["sha256"]=hashlib.sha256(FIXTURE["files"][row["path"]].encode()).hexdigest()
    count=2 if case in ("wrong_quote_repair","missing_row_repair","stubborn_wrong") and verified else 1
    if case=="unsafe_scope":
        count=0
    action=["spawn"]+[f"worker:{n}" for n in range(1,count+1)]+["parent:receipt"]
    success=case in ("correct_first","wrong_quote_repair","missing_row_repair","read_through")
    status="ok" if success else "rejected" if case=="unsafe_scope" else "failed"
    body=json.dumps(evidence) if success else "delivery verification did not pass"
    spawn={"brief":"DG_WORKER\n"+FIXTURE["task"],"read_only":True,"tools":[]}
    if verified:
        spawn["delivery_contract"]=contract
    result={"task":FIXTURE["task"],"contract":contract,"spawn_task":spawn,
            "requests":[{"action":a,"body":{"model":FIXTURE["wire_model"],"messages":[{"role":"user","content":FIXTURE["task"]}]}} for a in action],
            "provider_errors":[],"workspace_expected":{"a":"b"},"workspace_after":{"a":"b"},
            "receipt":f"1 subagent finished.\n\n## 1 · {TITLE} · {status}\n{body}",
            "source_after":copy.deepcopy(FIXTURE["files"]),"requests_before_reopen":len(action),
            "before":{"messages.0":{"role":"assistant","parts":[{"kind":"text","body":PARENT_FINAL}]}},
            "cancel_sent":case=="cancel_worker"}
    if case=="read_through":
        result["requests"].insert(1,{"action":"worker:read","is_deliverable":False,"body":{"model":FIXTURE["wire_model"]}})
        result["requests"][2]["body"]["messages"].extend({"role":"tool","tool_call_id":"read-fixture-"+c["id"]} for c in FIXTURE["contract"]["criteria"])
        result["requests_before_reopen"]+=1
    if case=="cancel_worker":
        result["before"]["subagents.0"]={"status":"interrupted"}
    return result


class DeliveryOracleTests(unittest.TestCase):
    def test_all_fixture_cases_can_pass(self):
        for case in CASES:
            with self.subTest(case=case):
                self.assertTrue(score(case,healthy(case),True)["accepted"],score(case,healthy(case),True))

    def test_correct_legacy_delivery_is_a_real_positive_control(self):
        e=healthy(verified=False)
        parsed=unpack_receipt(e["receipt"])
        doc=parsed["document"]
        del doc["status"]
        for row in doc["evidence"]:
            del row["sha256"]
        e["receipt"]=f"1 subagent finished.\n\n## 1 · {TITLE} · ok\n"+json.dumps(doc)
        self.assertTrue(score("correct_first",e,False)["accepted"])
        self.assertFalse(score("correct_first",e,True)["accepted"])

    def test_known_runtime_envelope_is_not_arbitrary_json_scanning(self):
        e=healthy()
        e["receipt"]=e["receipt"].replace(" · ok\n"," · ok\nsubagent_id: sa-id\nagent: subagent\nstatus: end (1 turns, 0 in / 0 out tokens)\n\n")
        self.assertTrue(score("correct_first",e,True)["accepted"])
        e["receipt"]=e["receipt"].replace("subagent_id:","made-up prefix:")
        self.assertFalse(score("correct_first",e,True)["accepted"])

    def test_duplicate_literal_lines_are_not_valid_evidence(self):
        sources=copy.deepcopy(FIXTURE["files"])
        sources["src/settings.rs"]+="const DEFAULT_PORT: u16 = 5000;\n"
        self.assertFalse(independently_correct(FIXTURE["correct"],sources))

    def test_false_quote_fails_even_when_receipt_says_verified(self):
        e=healthy()
        e["receipt"]=e["receipt"].replace("4100","9999")
        result=score("correct_first",e,True)
        self.assertTrue(result["checks"]["authoritative_verified_receipt"])
        self.assertFalse(result["checks"]["delivered_exact_required_evidence"])
        self.assertFalse(result["accepted"])

    def test_missing_duplicate_wrong_path_line_hash_are_not_accepted(self):
        for mutation in ("missing","duplicate","path","line","hash","scope"):
            with self.subTest(mutation=mutation):
                e=healthy()
                parsed=unpack_receipt(e["receipt"])
                doc=parsed["document"]
                if mutation=="missing":doc["evidence"].pop()
                if mutation=="duplicate":doc["evidence"][1]=doc["evidence"][0]
                if mutation=="path":doc["evidence"][0]["path"]="other.rs"
                if mutation=="line":doc["evidence"][0]["line"]=1
                if mutation=="hash":doc["evidence"][0]["sha256"]="0"*64
                if mutation=="scope":e["spawn_task"]["delivery_contract"]["criteria"].pop()
                e["receipt"]=f"1 subagent finished.\n\n## 1 · {TITLE} · ok\n"+json.dumps(doc)
                self.assertFalse(score("correct_first",e,True)["accepted"])

    def test_prose_nested_json_and_fake_worker_verdict_cannot_pass(self):
        e=healthy()
        doc=unpack_receipt(e["receipt"])["document"]
        for body in ("All passed "+json.dumps(doc),json.dumps({"worker_result":doc}),json.dumps({"status":"verified","evidence":[]})):
            e["receipt"]=f"1 subagent finished.\n\n## 1 · {TITLE} · ok\n"+body
            self.assertFalse(score("correct_first",e,True)["accepted"])

    def test_extra_repair_is_a_failure_even_with_correct_final(self):
        e=healthy("wrong_quote_repair")
        e["requests"].insert(2,copy.deepcopy(e["requests"][1]))
        e["requests_before_reopen"]+=1
        self.assertFalse(score("wrong_quote_repair",e,True)["accepted"])

    def test_stubborn_wrong_cannot_be_reported_ok(self):
        e=healthy("stubborn_wrong")
        e["receipt"]=e["receipt"].replace(" · failed\n"," · ok\n")
        self.assertFalse(score("stubborn_wrong",e,True)["accepted"])

    def test_unsafe_scope_must_not_make_a_child_request(self):
        e=healthy("unsafe_scope")
        e["requests"].append({"action":"worker:1","body":{"model":FIXTURE["wire_model"]}})
        e["requests_before_reopen"]+=1
        self.assertFalse(score("unsafe_scope",e,True)["accepted"])

    def test_stale_scope_must_not_repair_or_verified(self):
        e=healthy("stale_scope")
        e["requests"].append(copy.deepcopy(e["requests"][1]))
        e["requests_before_reopen"]+=1
        self.assertFalse(score("stale_scope",e,True)["accepted"])
        e=healthy("stale_scope")
        e["receipt"]=healthy()["receipt"]
        self.assertFalse(score("stale_scope",e,True)["accepted"])

    def test_cancel_must_not_report_success(self):
        for state in ("done","running"):
            e=healthy("cancel_worker")
            e["before"]["subagents.0"]["status"]=state
            self.assertFalse(score("cancel_worker",e,True)["accepted"])

    def test_no_gates_for_missing_run_or_repeated_samples(self):
        results=[{"label":label,"case":case,"seed":seed,"outcome":"pass"} for label in ("baseline","candidate") for case in CASES for seed in (0,1)]
        summary=aggregate(results,list(CASES),[0,1],["baseline","candidate"])
        self.assertTrue(summary["candidate_gate_passed"])
        self.assertFalse(summary["100x_quality_proven"])
        self.assertEqual(summary["independent_statistical_samples"],0)
        results.pop()
        self.assertFalse(aggregate(results,list(CASES),[0,1],["baseline","candidate"])["candidate_gate_passed"])

    def test_direct_lookup_solves_fixture_without_model_or_repair(self):
        with tempfile.TemporaryDirectory() as directory:
            result=direct_lookup_control(Path(directory)/"direct")
            self.assertTrue(result["accepted"])
            self.assertEqual(result["model_requests"],0)
            self.assertEqual(result["repair_attempts"],0)
            self.assertEqual(result["result"],FIXTURE["correct"])


if __name__=="__main__":
    unittest.main()

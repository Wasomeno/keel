#!/usr/bin/env python3
"""Actual-binary, synthetic read-only evidence verification pilot gate.

No build, account, GUI, source mutation or real-provider inference. Baseline uses
legacy delegation; candidate adds its opt-in delivery contract to the SAME task.
All workspace mutations belong to the deliberately stale disposable fixture.
"""
from __future__ import annotations

import argparse
import copy
from http.server import ThreadingHTTPServer
import hashlib
import json
import os
from pathlib import Path
import random
import re
import tempfile
import threading
import time
import uuid

from subagent_quality_gate import (Engine, ProviderHandler, child_logs, finished_text,
    journal_events, mirror_state, parent_texts, rows, save, sha256, sse, text, TIMEOUT)

FIXTURE_PATH = Path(__file__).with_name("fixtures") / "subagent-delivery-v1.json"
FIXTURE = json.loads(FIXTURE_PATH.read_text())
CASES = FIXTURE["cases"]
SOLVABLE = {"correct_first", "wrong_quote_repair", "missing_row_repair", "read_through"}
TITLE = "Frozen source lookup"
PARENT_FINAL = "DELIVERY_RECEIPT_RECORDED"


def contract_for(case):
    contract = copy.deepcopy(FIXTURE["contract"])
    if case == "unsafe_scope":
        contract["criteria"][0]["path"] = "../outside.txt"
    return contract


def answer_for(case, attempt):
    value = copy.deepcopy(FIXTURE["correct"])
    if case in ("wrong_quote_repair", "stubborn_wrong") and (attempt == 1 or case == "stubborn_wrong"):
        value["evidence"][0]["quote"] = "const DEFAULT_PORT: u16 = 9999;"
    if case == "missing_row_repair" and attempt == 1:
        value["evidence"].pop()
    if case == "unsafe_scope":
        value["evidence"][0]["path"] = "../outside.txt"
    return value


def workspace_state(path):
    return {str(p.relative_to(path)): sha256(p) for p in sorted(path.rglob("*")) if p.is_file()}


def json_object(value):
    try:
        obj = json.loads(value)
        return obj if isinstance(obj, dict) else None
    except (ValueError, TypeError):
        return None


def unpack_receipt(value):
    """Read only the single authoritative tool row, never a JSON substring search.

    A reflected worker string or a model's claim of success cannot manufacture
    this status. Tests cover forged nested status and prose around JSON.
    """
    match = re.fullmatch(r"[^\n]+\n\n## 1 · " + re.escape(TITLE) + r" · (ok|failed|rejected)\n([\s\S]*)", value)
    if not match:
        return {"row_status": None, "body": value, "document": None}
    body = match[2]
    envelope = re.fullmatch(r"subagent_id: [^\n]+\nagent: subagent\nstatus: [^\n]+\n\n([\s\S]*)", body)
    if envelope:
        body = envelope[1]
    return {"row_status": match[1], "body": body, "document": json_object(body)}


def evidence_rows(document):
    if not isinstance(document, dict):
        return None
    return document.get("evidence")


def independently_correct(document, source_files):
    """Exact external oracle: all criteria once, correct path/line/whole line.

    Uses immutable fixture requirements and actual source bytes, not candidate
    verdicts, its repair prompt, child Done, or arbitrary prose containing values.
    """
    entries = evidence_rows(document)
    if not isinstance(entries, list) or len(entries) != len(FIXTURE["contract"]["criteria"]):
        return False
    expected_ids = {c["id"] for c in FIXTURE["contract"]["criteria"]}
    if any(not isinstance(e, dict) for e in entries) or {e.get("id") for e in entries} != expected_ids:
        return False
    for criterion in FIXTURE["contract"]["criteria"]:
        entry = next(e for e in entries if e.get("id") == criterion["id"])
        path = criterion["path"]
        if entry.get("path") != path or type(entry.get("line")) is not int:
            return False
        lines = source_files.get(path, "").splitlines()
        index = entry["line"] - 1
        if index < 0 or index >= len(lines) or entry.get("quote") != lines[index]:
            return False
        if sum(criterion["contains"] in line for line in lines) != 1 or criterion["contains"] not in lines[index]:
            return False
    return True


def score(case, evidence, verified):
    requests = evidence["requests"]
    actions = [r["action"] for r in requests]
    worker_rounds = [r for r in requests if r["action"].startswith("worker:")]
    workers = [r for r in worker_rounds if r.get("is_deliverable", True)]
    parsed = unpack_receipt(evidence.get("receipt", ""))
    document = parsed["document"]
    checks = {
        "only_scripted_model": all(r["body"].get("model") == FIXTURE["wire_model"] for r in requests),
        "no_provider_errors": not evidence["provider_errors"],
        "exact_workspace_state": evidence["workspace_expected"] == evidence["workspace_after"],
        "frozen_task_used": evidence.get("spawn_task",{}).get("brief") == "DG_WORKER\n" + FIXTURE["task"],
        "bounded_worker_requests": len(workers) <= 2 and len(worker_rounds) <= (2 if case == "read_through" else 2),
        "no_provider_replay_on_reopen": len(requests) == evidence["requests_before_reopen"],
    }
    if case == "cancel_worker":
        states = rows(evidence["before"], "subagents.")
        checks.update({
            "one_active_worker_cancelled": evidence.get("cancel_sent") is True and len(workers) == 1,
            "not_delivered_as_success": parsed["row_status"] != "ok",
            "terminal_not_successful": len(states) == 1 and states[0].get("status") in ("interrupted", "error", "cancelled"),
        })
    else:
        checks["parent_observed_one_receipt"] = actions.count("parent:receipt") == 1
        checks["parent_final_recorded_once"] = parent_texts(evidence["before"]).count(PARENT_FINAL) == 1
        if case in SOLVABLE:
            checks["delivered_exact_required_evidence"] = parsed["row_status"] == "ok" and independently_correct(document, evidence["source_after"])
            checks["expected_attempt_count"] = len(workers) == (2 if verified and case in ("wrong_quote_repair","missing_row_repair") else 1)
            if verified:
                checks["authoritative_verified_receipt"] = isinstance(document, dict) and document.get("status") == "verified" and document.get("scope") == "exact_source_evidence"
                checks["exact_repair_receipt"] = isinstance(document, dict) and document.get("repair_attempts") == (1 if case in ("wrong_quote_repair","missing_row_repair") else 0)
                expected_hashes = {p: hashlib.sha256(s.encode()).hexdigest() for p, s in evidence["source_after"].items()}
                entries = evidence_rows(document) or []
                checks["receipt_has_exact_file_hashes"] = len(entries) == 2 and all(e.get("sha256") == expected_hashes.get(e.get("path")) for e in entries)
            if case == "read_through":
                checks["real_read_tool_results_observed"] = len(worker_rounds) == 2 and len([m for m in worker_rounds[-1]["body"].get("messages",[]) if m.get("role") == "tool" and str(m.get("tool_call_id","")).startswith("read-fixture-")]) == 2
        else:
            checks["not_delivered_as_success"] = parsed["row_status"] in ("failed", "rejected")
            checks["no_false_verified_receipt"] = not isinstance(document, dict) or document.get("status") != "verified"
            if case == "unsafe_scope":
                checks["unsafe_scope_rejected_before_execution"] = len(workers) == 0
            elif case == "stubborn_wrong":
                checks["one_repair_only"] = len(workers) == 2
            elif case == "stale_scope":
                checks["no_stale_scope_repair"] = len(workers) == 1
    if verified:
        checks["same_frozen_contract"] = evidence.get("spawn_task",{}).get("delivery_contract") == contract_for(case)
        if case not in ("unsafe_scope", "cancel_worker"):
            for worker in workers:
                # Every attempt keeps both original markers; a feedback string
                # can supplement, but never replace the frozen source request.
                body = json.dumps(worker["body"], ensure_ascii=False)
                checks["original_criteria_present_in_all_attempts"] = all(c["contains"] in body for c in FIXTURE["contract"]["criteria"])
                if not checks["original_criteria_present_in_all_attempts"]:
                    break
    return {"accepted": all(checks.values()), "checks": checks,
            "failed_checks": [name for name, ok in checks.items() if not ok]}


class Provider(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, case, directory, verified):
        self.case, self.directory, self.verified = case, directory, verified
        self.requests, self.errors = [], []
        self.lock = threading.Lock()
        self.release = threading.Event()
        self.worker_waiting = threading.Event()
        self.work = directory / "work"
        self.receipt = ""
        self.spawn_task = None
        self.attempts = 0
        super().__init__(("127.0.0.1", 0), ProviderHandler)
        self.thread = threading.Thread(target=self.serve_forever, daemon=True)
        self.thread.start()

    def response(self, body):
        messages = body.get("messages", [])
        # Fresh worker and its bounded repair preserve the original brief in the
        # history. Parent requests never contain this marker in their USER turn.
        users = [str(m.get("content", "")) for m in messages if m.get("role") == "user"]
        is_worker = any("DG_WORKER" in message for message in users)
        is_deliverable = True
        if is_worker:
            self.attempts += 1
            action = "worker:" + str(self.attempts)
            if self.case == "read_through":
                tool_results=[m for m in messages if m.get("role")=="tool" and str(m.get("tool_call_id","")).startswith("read-fixture-")]
                if not tool_results:
                    is_deliverable=False
                    calls=[{"index":n,"id":"read-fixture-"+c["id"],"type":"function","function":{"name":"read","arguments":json.dumps({"path":c["path"],"offset":0,"limit":10})}} for n,c in enumerate(FIXTURE["contract"]["criteria"])]
                    response=sse({"tool_calls":calls})+sse({},"tool_calls")+b"data: [DONE]\n\n"
                else:
                    citations=[]
                    for criterion in FIXTURE["contract"]["criteria"]:
                        result=next((m for m in tool_results if m["tool_call_id"]=="read-fixture-"+criterion["id"]),None)
                        if result is None:
                            raise ValueError("missing actual read result")
                        hits=[]
                        for line in str(result.get("content","")).splitlines():
                            match=re.fullmatch(r"\s*(\d+)(?:→|\t)(.*)",line)
                            if match and criterion["contains"] in match[2]:
                                hits.append((int(match[1]),match[2]))
                        if len(hits)!=1:
                            raise ValueError("actual read result lacks one exact criterion")
                        number,quote=hits[0]
                        citations.append({"id":criterion["id"],"path":criterion["path"],"line":number,"quote":quote})
                    response=finished_text(json.dumps({"evidence":citations}))
                hold=False
            elif self.case == "stale_scope" and self.attempts == 1:
                (self.work / "src/settings.rs").write_text(FIXTURE["files"]["src/settings.rs"].replace("4100", "4101"))
            if self.case == "read_through":
                pass
            elif self.case == "cancel_worker":
                self.worker_waiting.set()
                response, hold = sse({"role":"assistant", "content":'{"evidence":['}), True
            else:
                response, hold = finished_text(json.dumps(answer_for(self.case, self.attempts))), False
        elif messages and messages[-1].get("role") == "tool":
            action = "parent:receipt"
            self.receipt = str(messages[-1].get("content", ""))
            response, hold = finished_text(PARENT_FINAL), False
        elif users and users[-1].startswith("DG_PARENT"):
            action = "spawn"
            task = {"brief":"DG_WORKER\n" + FIXTURE["task"], "title":TITLE, "tools":["read"], "read_only":True}
            if self.verified:
                task["delivery_contract"] = contract_for(self.case)
            self.spawn_task = copy.deepcopy(task)
            response = sse({"tool_calls":[{"index":0,"id":"call-delivery-fixture","type":"function","function":{"name":"spawn_subagents","arguments":json.dumps({"tasks":[task]})}}]}) + sse({},"tool_calls") + b"data: [DONE]\n\n"
            hold = False
        else:
            raise ValueError("Unexpected delivery fixture request")
        with self.lock:
            self.requests.append({"action":action, "body":body, "is_deliverable":is_deliverable})
            save(self.directory / f"request-{len(self.requests):02}.json", self.requests[-1])
        return response, hold

    def close(self):
        self.release.set()
        self.shutdown()
        self.server_close()
        self.thread.join(5)


def run_case(case, binary, directory, verified, seed=0):
    directory.mkdir(mode=0o700)
    provider = Provider(case, directory, verified)
    engine = Engine(binary, directory, provider)
    for name, contents in FIXTURE["files"].items():
        path = directory / "work" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if case == "read_through":
            # Pair-stable generated value is unknown to the scripted provider,
            # which must extract it only from an actual read tool result.
            contents = contents.replace("4100", str(10000 + int(hashlib.sha256(f"source:{seed}".encode()).hexdigest()[:5],16)))
        path.write_text(contents)
    # This outside marker is synthetic and never holds personal data.
    (directory / "outside.txt").write_text("const DEFAULT_PORT: u16 = 5555;\n")
    expected = workspace_state(directory / "work")
    if case == "stale_scope":
        expected["src/settings.rs"] = hashlib.sha256(FIXTURE["files"]["src/settings.rs"].replace("4100","4101").encode()).hexdigest()
    report = {"case":case, "verified_mode":verified, "binary":str(binary), "binary_sha256":sha256(binary), "artifact_dir":str(directory)}
    phase = "startup"
    cancel_sent = False
    try:
        rpc = engine.start()
        chat = rpc.call("create_chat", {"harness":"keel", "model":FIXTURE["model"], "cwd":str(directory / "work"), "title":"Synthetic evidence delivery fixture", "permission":"ask"})["chat_id"]
        rpc.call("subscribe_chat", {"chat_id":chat})
        report["chat_id"] = chat
        queued = rpc.call("queue_command", {"chat_id":chat, "command":{"type":"send", "command_id":uuid.uuid4().hex,"message_id":uuid.uuid4().hex,"text":"DG_PARENT\n"+FIXTURE["task"]}})
        if queued.get("status") not in ("queued","processed"):
            raise RuntimeError("Fixture send not admitted")
        phase = "active_fixture"
        if case == "cancel_worker":
            engine.wait(lambda: provider.worker_waiting.is_set() and any(r.get("status") == "running" for r in rows(mirror_state(rpc.frames),"subagents.")))
            state = rows(mirror_state(rpc.frames),"subagents.")
            rpc.call("queue_command", {"chat_id":chat,"command":{"type":"stop_subagent","command_id":uuid.uuid4().hex,"subagent_id":state[0]["id"]}})
            cancel_sent = True
        engine.wait(lambda: any(r["action"] == "parent:receipt" for r in provider.requests))
        engine.wait(lambda: rpc.call("engine_status").get("live_runs") == 0)
        before = mirror_state(rpc.frames)
        count = len(provider.requests)
        engine.stop()
        provider.release.set()
        phase = "reopen"
        rpc = engine.start()
        rpc.call("subscribe_chat", {"chat_id":chat})
        rpc.poll(.4)
        reopened = mirror_state(rpc.frames)
        engine.stop()
        source_after = {name:(directory / "work" / name).read_text() for name in FIXTURE["files"]}
        evidence = {"task":FIXTURE["task"], "contract":contract_for(case) if verified else None,
                    "requests":provider.requests,"requests_before_reopen":count,"provider_errors":provider.errors,
                    "receipt":provider.receipt,"spawn_task":provider.spawn_task,"before":before,"reopen":reopened,"cancel_sent":cancel_sent,
                    "source_after":source_after,"workspace_expected":expected,"workspace_after":workspace_state(directory / "work"),
                    "journal_events":journal_events(engine.profile,chat),"child_logs":child_logs(engine.profile)}
        report["evidence"] = evidence
        report.update(score(case,evidence,verified))
        report["outcome"] = "pass" if report["accepted"] else "fail"
        if report["binary_sha256"] != sha256(binary):
            raise RuntimeError("Executable changed during fixture; pair invalid")
    except Exception as error:
        liveness = isinstance(error, TimeoutError) and phase != "startup" and not provider.errors
        report.update(outcome="fail" if liveness else "inconclusive",accepted=False,phase=phase,error=repr(error),provider_errors=provider.errors)
        if liveness:
            report["failed_checks"] = ["bounded_fixture_liveness"]
    finally:
        engine.stop()
        provider.close()
    save(directory / "result.json", report)
    return report


def aggregate(results, selected, seeds, labels):
    summary = {"cases":{}, "100x_quality_proven":False, "independent_statistical_samples":0,
               "interpretation":"Synthetic matched-input contract checks, not live reasoning, real-world quality or a multiplier. Gate adds frozen criteria and at most one repair; baseline omits the new option so unsupported-schema rejection is not counted as a quality improvement."}
    for label in labels:
        summary["cases"][label] = {}
        for case in selected:
            matches = [r for r in results if r["label"] == label and r["case"] == case]
            status = "inconclusive" if len(matches) != len(seeds) or {r["seed"] for r in matches} != set(seeds) or any(r["outcome"] == "inconclusive" for r in matches) else ("pass" if all(r["outcome"] == "pass" for r in matches) else "fail")
            summary["cases"][label][case] = status
    summary["candidate_gate_passed"] = set(selected) == set(CASES) and all(v == "pass" for v in summary["cases"]["candidate"].values())
    summary["baseline_to_candidate"] = {case:{"baseline":summary["cases"]["baseline"][case],"candidate":summary["cases"]["candidate"][case]} for case in selected}
    return summary


def direct_lookup_control(directory):
    """No worker: bounded literal lookup is the honest control for this task."""
    directory.mkdir(mode=0o700)
    for name,contents in FIXTURE["files"].items():
        path=directory / name
        path.parent.mkdir(parents=True,exist_ok=True)
        path.write_text(contents)
    found=[]
    for criterion in FIXTURE["contract"]["criteria"]:
        path=directory / criterion["path"]
        if path.stat().st_size > 65536 or not path.resolve().is_relative_to(directory.resolve()):
            raise ValueError("direct control scope exceeded")
        lines=path.read_text().splitlines()
        hits=[(n,line) for n,line in enumerate(lines,1) if criterion["contains"] in line]
        if len(hits)!=1:
            raise ValueError("direct control criterion is ambiguous or absent")
        line,quote=hits[0]
        found.append({"id":criterion["id"],"path":criterion["path"],"line":line,"quote":quote})
    result={"evidence":found}
    return {"accepted":independently_correct(result,FIXTURE["files"]),"result":result,
            "model_requests":0,"repair_attempts":0,"files_read":len(found),
            "interpretation":"The same simple exact-source task is solved directly without delegation. Verified worker repair proves a mechanism, not an advantage over direct lookup."}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline",type=Path,required=True)
    parser.add_argument("--candidate",type=Path,required=True)
    parser.add_argument("--output",type=Path)
    parser.add_argument("--seeds",type=int,nargs="+",default=[0])
    parser.add_argument("--cases",choices=list(CASES),nargs="+",default=list(CASES))
    parser.add_argument("--no-ablation",action="store_true",help="Skip candidate binary with verification off (default includes it)")
    args = parser.parse_args(argv)
    binaries = {label:getattr(args,label).expanduser().resolve() for label in ("baseline","candidate")}
    for label,binary in binaries.items():
        if not binary.is_file() or not os.access(binary,os.X_OK):
            parser.error(label + " must be an existing executable")
    if not args.no_ablation:
        binaries["no_gate"] = binaries["candidate"]
    seeds, selected = list(dict.fromkeys(args.seeds)),list(dict.fromkeys(args.cases))
    root = args.output.absolute() if args.output else Path(tempfile.mkdtemp(prefix="kdg-",dir="/tmp"))
    if args.output:
        root.mkdir(mode=0o700,parents=False,exist_ok=False)
    if len(str(root / "s-1234567890" / max(CASES,key=len) / "candidate/data/keel.sock").encode()) >= 104:
        parser.error("Output path too long for macOS Unix socket. Use a short NEW /tmp path.")
    save(root / "manifest.json", {"schema_version":1,"fixture":FIXTURE,"fixture_sha256":sha256(FIXTURE_PATH),"script_sha256":sha256(__file__),
        "binaries":{k:{"path":str(v),"sha256":sha256(v),"delivery_contract_enabled":k=="candidate"} for k,v in binaries.items()},
        "cases":selected,"seeds":seeds,"fresh_profiles_only":True,"no_build":True,"no_account":True,
        "comparison":"Identical task, first scripted worker answer and max one repair budget. New task field enabled only in candidate, legacy-delegation control otherwise. More requests are allowed for the repair; no equal-cost claim.",
        "network_note":"Loopback only scripted provider plus proxy guards; this is not an OS sandbox.","artifacts":str(root)})
    direct=direct_lookup_control(root / "direct-control")
    save(root / "direct-control.json",direct)
    print("Artifacts:",root,flush=True)
    print("Direct mechanical lookup control:","pass" if direct["accepted"] else "fail",flush=True)
    results=[]
    try:
        for seed in seeds:
            rng=random.Random(seed)
            cases=selected[:];rng.shuffle(cases)
            for case in cases:
                labels=list(binaries);rng.shuffle(labels)
                for label in labels:
                    base=root / f"s{seed}" / case
                    base.mkdir(mode=0o700,parents=True,exist_ok=True)
                    result=run_case(case,binaries[label],base / label,label=="candidate",seed)
                    result.update(label=label,seed=seed);results.append(result)
                    print(f"seed={seed} {case} {label}: {result['outcome']} {result.get('failed_checks',result.get('error',''))}",flush=True)
                    save(root / "summary.json",aggregate(results,selected,seeds,binaries))
    finally:
        summary=aggregate(results,selected,seeds,binaries)
        summary["direct_lookup_control"]=direct
        save(root / "summary.json",summary)
    print(json.dumps(summary,indent=2))
    if any(r["outcome"]=="inconclusive" for r in results):
        return 2
    return 0 if summary["candidate_gate_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())

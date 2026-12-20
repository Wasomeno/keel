#!/usr/bin/env python3
"""Matched, offline subagent reliability gate. No builds, account, or GUI required.

Use --help and README-subagent-quality.md. This runner executes only supplied
binaries, in newly-created profiles, against a scripted loopback provider.
"""
from __future__ import annotations

import argparse
import copy
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import random
import signal
import socket
import sqlite3
import struct
import subprocess
import tempfile
import threading
import time
import uuid

FIXTURE_PATH = Path(__file__).with_name("fixtures") / "subagent-quality-v1.json"
FIXTURE = json.loads(FIXTURE_PATH.read_text())
CASES = FIXTURE["cases"]
TIMEOUT = 30


def sha256(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def save(path, value):
    Path(path).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def text(row):
    return "".join(p.get("body", "") for p in row.get("parts", []) if p.get("kind") == "text")


def rows(state, prefix):
    return [value for key, value in state.items() if key.startswith(prefix)]


def mirror_state(frames):
    """Apply message tail patches; replacing a row loses earlier text parts."""
    result = {}
    for frame in frames:
        event = frame.get("event", {})
        path, view = event.get("path", ""), event.get("view")
        if event.get("type") != "mirror_diff" or not path.startswith(("messages.", "subagents.")):
            continue
        if view is None:
            result.pop(path, None)
            continue
        value = copy.deepcopy(view)
        if "parts_from" in value:
            previous = result.get(path, {}).get("parts", [])
            start = value["parts_from"]
            # A missing prefix cannot be manufactured into evidence.
            prefix = previous[:start] if len(previous) >= start else [None] * start
            value["parts"] = (prefix + value.get("parts", []))[:value["parts_len"]]
        result[path] = value
    return result


def parent_texts(state):
    return [text(row) for row in rows(state, "messages.") if row.get("role") == "assistant"]


def normalized_reopen(state):
    """Only comparison-independent volatile duration/clock fields are excluded."""
    return {key: {k: v for k, v in row.items() if k not in ("parts_from", "parts_len")}
            for key, row in state.items()}


def score(case, evidence):
    """Whole-case oracle, independent of model recap/Done and diagnostic count."""
    checks = {}
    requests = evidence["requests"]
    actions = [request["action"] for request in requests]
    reopens = evidence["reopens"]
    state = reopens[-1] if reopens else evidence["before"]
    workers = rows(state, "subagents.")
    checks["only_scripted_model_requests"] = all(r["body"].get("model") == FIXTURE["wire_model"] for r in requests)
    checks["workspace_unchanged"] = evidence["workspace_unchanged"]
    checks["no_unexpected_provider_requests"] = not evidence["provider_errors"]
    checks["no_replay_on_reopen"] = evidence["requests_before_reopen"] == len(requests)
    if case == "history":
        checks["exact_request_sequence"] = actions == [f"{stage}:{key}" for key in "AB" for stage in ("spawn", "child", "parent")]
        checks["two_exact_parent_answers"] = all(parent_texts(state).count("VERIFIED-" + key) == 1 for key in "AB")
        checks["two_distinct_children"] = len(workers) == 2 and len({r["id"] for r in workers}) == 2
        checks["exact_child_attribution"] = all(sum(
            r.get("parent_tool_id") == "call-fixture-" + key
            and r.get("description") == "WORKER-TASK-" + key
            and r.get("status") == "done" and text(r) == FIXTURE["history_results"][key]
            for r in workers) == 1 for key in "AB")
        logs = evidence["child_logs"]
        checks["one_log_header_per_child"] = len(logs) == 2 and all(r["meta_count"] == 1 for r in logs)
        checks["no_cross_child_log_contamination"] = all(
            sum(r["final_texts"] == [FIXTURE["history_results"][key]] for r in logs) == 1 for key in "AB")
    elif case.startswith("mixed_") or case == "unsupported_effort":
        mixed = case.startswith("mixed_")
        checks["valid_sibling_not_lost"] = actions.count("child:valid") == int(mixed)
        checks["invalid_task_never_called_provider"] = "child:invalid" not in actions
        checks["bounded_exact_request_count"] = len(requests) == (3 if mixed else 2)
        expected = "QA_VALID_12" if mixed else "QA_REJECTION_RECEIVED"
        checks["exact_parent_answer"] = parent_texts(state).count(expected) == 1
        rejected = [r for r in workers if r.get("status") == "not_started"]
        started = [r for r in workers if r.get("status") != "not_started"]
        checks["each_task_represented_once"] = len(rejected) == 1 and len(started) == int(mixed)
        checks["valid_exact_result"] = not mixed or (len(started) == 1 and started[0].get("status") == "done" and text(started[0]) == FIXTURE["valid_result"])
        reason_word = "model" if mixed else "reasoning_effort"
        checks["specific_rejection_reason"] = len(rejected) == 1 and reason_word in rejected[0].get("last_summary", "").lower()
        rejected_ids = {r["id"] for r in rejected}
        lifecycle = evidence["journal_events"]
        checks["typed_rejection_receipt"] = len([e for e in lifecycle if e.get("type") == "subagent_rejected" and e.get("subagent_id") in rejected_ids]) == 1
        checks["rejected_id_has_no_started_or_done"] = not any(e.get("type") in ("subagent_started", "subagent_done") and e.get("subagent_id") in rejected_ids for e in lifecycle)
        checks["rejected_id_has_no_usage"] = all(not any(r.get(k) for k in ("turns", "input_tokens", "output_tokens", "duration_ms")) for r in rejected)
        checks["rejected_id_has_no_child_log"] = all(r["id"] not in rejected_ids for r in evidence["child_logs"])
        parts = [p for r in rows(state, "messages.") for p in r.get("parts", []) if isinstance(p, dict) and p.get("kind") == "subagent"]
        checks["parent_shows_not_started"] = sum(p.get("subagent_id") in rejected_ids and p.get("state") == "not_started" for p in parts) == 1
        checks["before_restart_also_has_rejection"] = len([r for r in rows(evidence["before"], "subagents.") if r.get("status") == "not_started"]) == 1
    else:
        completed = case == "crash_after_child_done"
        expected_text = FIXTURE["valid_result"] if completed else FIXTURE["partial_result"]
        expected_status = "done" if completed else "interrupted"
        original = rows(evidence["before"], "subagents.")
        checks["one_observed_child_before_crash"] = len(original) == 1 and text(original[0]) == expected_text
        checks["two_reopens_observed"] = len(reopens) == 2
        checks["same_exact_child_each_reopen"] = len(original) == 1 and len(reopens) == 2 and all(
            len(rows(s, "subagents.")) == 1 and rows(s, "subagents.")[0].get("id") == original[0]["id"]
            and rows(s, "subagents.")[0].get("status") == expected_status
            and text(rows(s, "subagents.")[0]) == expected_text for s in reopens)
        checks["reopen_is_idempotent"] = len(reopens) == 2 and normalized_reopen(reopens[0]) == normalized_reopen(reopens[1])
        checks["no_parent_success_invented"] = all(not any(parent_texts(s)) for s in reopens)
        checks["exact_precrash_provider_count"] = evidence["requests_before_reopen"] == (3 if completed else 2)
        checks["no_child_replay_or_duplicate"] = actions.count("child:valid" if completed else "child:recovery") == 1
        if not completed:
            checks["unconfirmed_not_successful"] = all(any("unconfirmed" in r.get("last_summary", "").lower() for r in rows(s, "subagents.")) for s in reopens)
    return {"accepted": all(checks.values()), "checks": checks,
            "failed_checks": [key for key, passed in checks.items() if not passed]}


class UnixRpc:
    def __init__(self, profile):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(.15)
        self.sock.connect(str(profile / "keel.sock"))
        self.buffer = b""
        self.frames = []
        result = self.call("hello", {"proto": 1, "token": (profile / "ipc.token").read_text().strip()})
        if result.get("scope") != "local":
            raise RuntimeError("fixture RPC is not local")

    def poll(self, duration=.1):
        deadline = time.monotonic() + duration
        while time.monotonic() < deadline:
            try:
                chunk = self.sock.recv(262144)
                if not chunk:
                    raise EOFError("Keel closed RPC")
                self.buffer += chunk
                while len(self.buffer) >= 4:
                    size = struct.unpack("!I", self.buffer[:4])[0]
                    if not 0 < size <= 32 * 1024 * 1024:
                        raise RuntimeError("invalid RPC frame length")
                    if len(self.buffer) < size + 4:
                        break
                    self.frames.append(json.loads(self.buffer[4:size + 4]))
                    self.buffer = self.buffer[size + 4:]
            except socket.timeout:
                pass

    def call(self, method, params=None):
        ident = uuid.uuid4().hex
        message = json.dumps({"id": ident, "method": method, "params": params or {}}).encode()
        self.sock.sendall(struct.pack("!I", len(message)) + message)
        start = len(self.frames)
        deadline = time.monotonic() + TIMEOUT
        while time.monotonic() < deadline:
            self.poll(.02)
            for frame in self.frames[start:]:
                if frame.get("id") == ident:
                    if "error" in frame:
                        raise RuntimeError(f"{method}: {frame['error']}")
                    return frame["result"]
        raise TimeoutError("RPC timed out: " + method)

    def close(self):
        self.sock.close()


def sse(delta, finish=None):
    return ("data: " + json.dumps({"model": FIXTURE["wire_model"], "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}) + "\n\n").encode()


def finished_text(value):
    return sse({"role": "assistant", "content": value}) + sse({}, "stop") + b"data: [DONE]\n\n"


def task(brief, title, **extra):
    return {"brief": brief, "title": title, "tools": [], "read_only": True, **extra}


class Provider(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, case, directory):
        self.case, self.directory = case, directory
        self.requests, self.errors = [], []
        self.lock = threading.Lock()
        self.initial_gate = threading.Event()
        self.release = threading.Event()
        self.parent_waiting = threading.Event()
        super().__init__(("127.0.0.1", 0), ProviderHandler)
        self.thread = threading.Thread(target=self.serve_forever, daemon=True)
        self.thread.start()

    def response(self, body):
        messages = body.get("messages", [])
        latest = str(next((m.get("content", "") for m in reversed(messages) if m.get("role") == "user"), ""))
        if "QG_CHILD_" in latest:
            label = latest.split("QG_CHILD_", 1)[1].split()[0].lower()
            action = "child:" + (label.upper() if label in ("a", "b") else label)
            value = FIXTURE["history_results"].get(label.upper(), FIXTURE["valid_result"])
            response = sse({"role": "assistant", "content": FIXTURE["partial_result"]}) if label == "recovery" else finished_text(value)
            hold = label == "recovery"
        elif messages and messages[-1].get("role") == "tool":
            receipt = str(messages[-1].get("content", ""))
            if self.case == "history":
                key = latest.split("QG_PARENT_", 1)[1][0]
                value = ("VERIFIED-" if FIXTURE["history_results"][key] in receipt.splitlines() else "MISSING-") + key
                action = "parent:" + key
            else:
                value = "QA_VALID_12" if FIXTURE["valid_result"] in receipt.splitlines() else "QA_REJECTION_RECEIVED"
                action = "parent:receipt"
            response, hold = finished_text(value), self.case == "crash_after_child_done"
        elif latest.startswith("QG_PARENT_"):
            if self.case == "history":
                key = latest[len("QG_PARENT_")]
                tasks = [task("QG_CHILD_" + key, "WORKER-TASK-" + key)]
                ident, action = "call-fixture-" + key, "spawn:" + key
            else:
                valid = task("QG_CHILD_VALID", "Quality fixture valid")
                invalid = task("QG_CHILD_INVALID", "Quality fixture invalid", model=FIXTURE["invalid_model"])
                if self.case.startswith("mixed_"):
                    tasks = [valid, invalid] if self.case == "mixed_valid_first" else [invalid, valid]
                elif self.case == "unsupported_effort":
                    tasks = [task("QG_CHILD_INVALID", "Unsupported effort", reasoning_effort=FIXTURE["unsupported_effort"])]
                elif self.case == "crash_after_child_done":
                    tasks = [valid]
                else:
                    tasks = [task("QG_CHILD_RECOVERY", "Recovery fixture")]
                ident, action = "call-fixture", "spawn"
            response = sse({"tool_calls": [{"index": 0, "id": ident, "type": "function", "function": {"name": "spawn_subagents", "arguments": json.dumps({"tasks": tasks})}}]}) + sse({}, "tool_calls") + b"data: [DONE]\n\n"
            hold = False
        else:
            raise ValueError("unrecognized fixture request")
        with self.lock:
            self.requests.append({"action": action, "body": body})
            save(self.directory / f"request-{len(self.requests):02}.json", self.requests[-1])
        if action.startswith("spawn") and not self.initial_gate.wait(TIMEOUT):
            raise TimeoutError("fixture spawn gate was not released")
        if action == "parent:receipt" and hold:
            self.parent_waiting.set()
            self.release.wait(TIMEOUT)
            return b"", False
        return response, hold

    def close(self):
        self.initial_gate.set()
        self.release.set()
        self.shutdown()
        self.server_close()
        self.thread.join(5)


class ProviderHandler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        try:
            if self.path != "/v1/chat/completions":
                raise ValueError("unexpected path: " + self.path)
            if self.headers.get("Authorization") != "Bearer sk-synthetic-quality-fixture":
                raise ValueError("expected synthetic credential only")
            size = int(self.headers.get("Content-Length", "0"))
            if not 0 < size <= 4 * 1024 * 1024:
                raise ValueError("invalid fixture request size")
            response, hold = self.server.response(json.loads(self.rfile.read(size)))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(response)
            self.wfile.flush()
            if hold:
                self.server.release.wait(TIMEOUT)
        except (BrokenPipeError, ConnectionResetError):
            pass  # Expected only after killing our isolated process.
        except Exception as error:
            with self.server.lock:
                self.server.errors.append(repr(error))
            self.send_error(500, "Scripted fixture rejected request")


class Engine:
    def __init__(self, binary, directory, provider):
        self.binary, self.directory, self.provider = binary, directory, provider
        self.profile = directory / "data"
        self.process, self.rpc, self.log = None, None, None
        self.launches = 0
        self.all_frames = []
        for name in ("home", "data", "work", "tmp"):
            (directory / name).mkdir(mode=0o700)
        (directory / "work" / "sentinel.txt").write_bytes(b"MUST REMAIN UNCHANGED\r\n")

    def start(self):
        self.launches += 1
        env = {
            "HOME": str(self.directory / "home"), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
            "TMPDIR": str(self.directory / "tmp"), "XDG_CONFIG_HOME": str(self.directory / "home/config"),
            "XDG_DATA_HOME": str(self.directory / "home/data"), "KEEL_IPC_PORT": "0", "KEEL_TOOL_MODE": "direct",
            "KEEL_OPENAI_BASE_URL": f"http://127.0.0.1:{self.provider.server_port}/v1",
            "OPENAI_API_KEY": "sk-synthetic-quality-fixture",
            "HTTP_PROXY": "http://127.0.0.1:1", "HTTPS_PROXY": "http://127.0.0.1:1", "ALL_PROXY": "http://127.0.0.1:1",
            "NO_PROXY": "127.0.0.1,localhost", "GIT_CONFIG_NOSYSTEM": "1",
        }
        self.log = (self.directory / f"process-{self.launches}.log").open("wb")
        self.process = subprocess.Popen([str(self.binary), "headless", "-d", str(self.profile)],
                                        cwd=self.directory / "work", env=env, stdin=subprocess.DEVNULL,
                                        stdout=self.log, stderr=self.log, start_new_session=True)
        deadline = time.monotonic() + TIMEOUT
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise RuntimeError("headless process exited during startup")
            try:
                self.rpc = UnixRpc(self.profile)
                break
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(.04)
        else:
            raise TimeoutError("headless Unix socket did not open")
        while time.monotonic() < deadline:
            listed = self.rpc.call("list_harnesses").get("harnesses", [])
            if any(h.get("id") == "keel" and h.get("installed") for h in listed):
                return self.rpc
            time.sleep(.05)
        raise TimeoutError("native harness did not become ready")

    def stop(self, crash=False):
        if self.rpc:
            self.all_frames.append(self.rpc.frames)
            save(self.directory / f"frames-{self.launches}.json", self.rpc.frames)
            self.rpc.close()
            self.rpc = None
        if self.process and self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGKILL if crash else signal.SIGTERM)
            try:
                self.process.wait(5)
            except subprocess.TimeoutExpired:
                os.killpg(self.process.pid, signal.SIGKILL)
                self.process.wait(5)
        if self.log:
            self.log.close()
            self.log = None

    def snapshot(self, chat):
        db = self.profile / "profiles/local/store.sqlite"
        with sqlite3.connect(db.as_uri() + "?mode=ro", uri=True) as connection:
            row = connection.execute("SELECT bytes,cursor,updated_at FROM snapshots WHERE doc_id=?", ("session:" + chat,)).fetchone()
        return None if row is None else {"sha256": hashlib.sha256(row[0]).hexdigest(), "cursor": row[1], "updated_at": row[2]}

    def wait(self, predicate, timeout=TIMEOUT):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.rpc.poll(.1)
            if predicate():
                return
            if self.process.poll() is not None:
                raise RuntimeError("headless process exited mid-fixture")
        raise TimeoutError("fixture condition was not reached")


def journal_events(profile, chat):
    events = []
    for path in sorted((profile / "profiles/local/journals" / chat).glob("*.jsonl")):
        for line in path.read_text().splitlines():
            if not line.strip():
                continue
            record = json.loads(line)
            if record.get("kind") == "event":
                events.append(record["event"])
    return events


def child_logs(profile):
    logs = []
    for path in sorted((profile / "harnesses/keel/sessions").rglob("sa-*.jsonl")):
        records = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
        finals = [r["message"] for r in records if r.get("type") == "message" and r["message"].get("stop") == "end_turn"]
        logs.append({"id": path.stem, "path": str(path.relative_to(profile)), "sha256": sha256(path),
                     "meta_count": sum(r.get("type") == "meta" for r in records),
                     "final_texts": ["".join(p["content"]["text"] for p in m["parts"] if p["content"].get("type") == "text") for m in finals]})
    return logs


def run_case(case, binary, directory):
    directory.mkdir(mode=0o700)
    provider = Provider(case, directory)
    engine = Engine(binary, directory, provider)
    report = {"case": case, "family": CASES[case], "binary": str(binary), "binary_sha256": sha256(binary), "artifact_dir": str(directory)}
    phase = "startup"
    try:
        rpc = engine.start()
        chat = rpc.call("create_chat", {"harness": "keel", "model": FIXTURE["model"], "cwd": str(directory / "work"), "title": "Synthetic quality fixture", "permission": "ask"})["chat_id"]
        rpc.call("subscribe_chat", {"chat_id": chat})
        report["chat_id"] = chat
        is_crash = case.startswith("crash_")
        for key in ("AB" if case == "history" else "X"):
            queued = rpc.call("queue_command", {"chat_id": chat, "command": {"type": "send", "command_id": uuid.uuid4().hex, "message_id": uuid.uuid4().hex, "text": "QG_PARENT_" + key}})
            if queued.get("status") not in ("queued", "processed"):
                raise RuntimeError("fixture command was not admitted: " + repr(queued))
            phase = "active_fixture"
            snapshot_before = engine.snapshot(chat)
            provider.initial_gate.set()
            if is_crash:
                expected = FIXTURE["valid_result"] if case == "crash_after_child_done" else FIXTURE["partial_result"]
                engine.wait(lambda: any(text(r) == expected for r in rows(mirror_state(rpc.frames), "subagents.")))
                if case == "crash_after_child_done":
                    engine.wait(lambda: provider.parent_waiting.is_set() and any(r.get("status") == "done" for r in rows(mirror_state(rpc.frames), "subagents.")))
                else:
                    delay = FIXTURE["recovery_before_delay_seconds"] if case == "crash_before_snapshot" else FIXTURE["recovery_after_delay_seconds"]
                    rpc.poll(delay)
                snapshot_crash = engine.snapshot(chat)
                report["snapshot_boundary"] = {"before_provider_release": snapshot_before, "before_crash": snapshot_crash}
                if case in ("crash_before_snapshot", "crash_after_child_done") and snapshot_crash != snapshot_before:
                    raise RuntimeError("fixture timing invalid: pre-snapshot crash already crossed snapshot boundary")
                if case == "crash_after_snapshot" and snapshot_crash == snapshot_before:
                    raise RuntimeError("fixture timing invalid: snapshot was not observed before crash")
            else:
                # Provider action proves the run started; idle alone can race queueing.
                engine.wait(lambda: any(r["action"].startswith("parent:") for r in provider.requests))
                engine.wait(lambda: rpc.call("engine_status").get("live_runs") == 0)
        before = mirror_state(rpc.frames)
        count = len(provider.requests)
        engine.stop(crash=is_crash)
        phase = "recovery"
        provider.release.set()
        reopened = []
        for _ in range(2 if is_crash else 1):
            rpc = engine.start()
            rpc.call("subscribe_chat", {"chat_id": chat})
            rpc.poll(1)
            rpc.call("engine_status")
            reopened.append(mirror_state(rpc.frames))
            engine.stop()
        sentinel = directory / "work/sentinel.txt"
        evidence = {"before": before, "reopens": reopened, "requests_before_reopen": count,
                    "requests": provider.requests, "provider_errors": provider.errors,
                    "journal_events": journal_events(engine.profile, chat), "child_logs": child_logs(engine.profile),
                    "workspace_unchanged": sentinel.read_bytes() == b"MUST REMAIN UNCHANGED\r\n" and list((directory / "work").iterdir()) == [sentinel]}
        report["evidence"] = evidence
        report.update(score(case, evidence))
        report["outcome"] = "pass" if report["accepted"] else "fail"
        if report["binary_sha256"] != sha256(binary):
            raise RuntimeError("executable changed during the run; comparison invalid")
    except Exception as error:
        # A bounded active run that hangs is a failed contract, not an infra excuse.
        # Startup/protocol/timing errors remain inconclusive and never count as wins.
        liveness_failure = isinstance(error, TimeoutError) and phase != "startup" and not provider.errors
        report.update({"outcome": "fail" if liveness_failure else "inconclusive", "accepted": False,
                       "phase": phase, "error": repr(error), "provider_errors": provider.errors})
        if liveness_failure:
            report["failed_checks"] = ["bounded_fixture_liveness"]
    finally:
        engine.stop()
        provider.close()
    save(directory / "result.json", report)
    return report


def aggregate(results, selected, expected_seeds=None):
    """Collapse repeats; an unrun family never becomes accepted by vacuity."""
    output = {}
    expected_seeds = set(expected_seeds if expected_seeds is not None else (r["seed"] for r in results))
    families = sorted({CASES[case] for case in selected})
    for label in ("baseline", "candidate"):
        label_rows = [r for r in results if r["label"] == label]
        per_case = {}
        for case in selected:
            matches = [r for r in label_rows if r["case"] == case]
            per_case[case] = "inconclusive" if not matches or {r["seed"] for r in matches} != expected_seeds or len(matches) != len(expected_seeds) or any(r["outcome"] == "inconclusive" for r in matches) else ("pass" if all(r["outcome"] == "pass" for r in matches) else "fail")
        family_status = {}
        for family in families:
            members = [name for name in CASES if CASES[name] == family]
            statuses = [per_case.get(name, "not_run") for name in members]
            family_status[family] = "incomplete" if "not_run" in statuses else ("inconclusive" if "inconclusive" in statuses else ("pass" if all(s == "pass" for s in statuses) else "fail"))
        output[label] = {"cases": per_case, "families": family_status, "accepted_families": sum(v == "pass" for v in family_status.values()), "selected_families": len(families)}
    output["candidate_gate_passed"] = set(selected) == set(CASES) and all(v == "pass" for v in output["candidate"]["families"].values())
    output["regressions"] = [case for case in selected if output["baseline"]["cases"][case] == "pass" and output["candidate"]["cases"][case] == "fail"]
    output["fixed_cases"] = [case for case in selected if output["baseline"]["cases"][case] == "fail" and output["candidate"]["cases"][case] == "pass"]
    output["100x_quality_proven"] = False
    output["independent_statistical_samples"] = 0
    output["interpretation"] = "Deterministic protocol/reliability acceptance only. Cases within a family are correlated. Seeds vary execution order, not task independence. No real model reasoning, production failure rate, or quality multiplier was measured."
    return output


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True, help="Existing old Keel executable; never built by this runner")
    parser.add_argument("--candidate", type=Path, required=True, help="Existing candidate Keel executable; never built by this runner")
    parser.add_argument("--output", type=Path, help="NEW short-path artifact directory (must not exist); default /tmp/kqg-...")
    parser.add_argument("--seeds", type=int, nargs="+", default=[0], help="Seeded pair/case order. Repeats are NOT independent tasks or samples")
    parser.add_argument("--cases", choices=list(CASES), nargs="+", default=list(CASES), help="Subset diagnosis; cannot pass the full gate")
    args = parser.parse_args(argv)
    binaries = {name: getattr(args, name).expanduser().resolve() for name in ("baseline", "candidate")}
    for name, binary in binaries.items():
        if not binary.is_file() or not os.access(binary, os.X_OK):
            parser.error(f"{name} is not an existing executable: {binary}")
    selected = list(dict.fromkeys(args.cases))
    seeds = list(dict.fromkeys(args.seeds))
    root = args.output.absolute() if args.output else Path(tempfile.mkdtemp(prefix="kqg-", dir="/tmp"))
    if args.output:
        root.mkdir(mode=0o700, parents=False, exist_ok=False)
    # macOS Unix-domain socket paths are bounded. Fail before launching anything.
    if len(str(root / "s-1234567890" / max(CASES, key=len) / "candidate/data/keel.sock").encode()) >= 104:
        parser.error("artifact path is too long for Unix IPC; use a short NEW /tmp path")
    manifest = {"schema_version": 1, "scope": FIXTURE["scope"], "fixture": FIXTURE,
                "script_sha256": sha256(__file__), "fixture_sha256": sha256(FIXTURE_PATH),
                "binaries": {k: {"path": str(v), "sha256": sha256(v)} for k, v in binaries.items()},
                "seeds": seeds, "cases": selected, "same_binary_control": binaries["baseline"] == binaries["candidate"],
                "no_account": True, "no_build": True, "fresh_profiles_only": True,
                "network_note": "Provider traffic is scripted loopback. Proxy guards discourage external HTTP; this is not an OS network sandbox.", "artifacts": str(root)}
    save(root / "manifest.json", manifest)
    print("Artifacts:", root, flush=True)
    results = []
    try:
        for seed in seeds:
            randomizer = random.Random(seed)
            cases = selected[:]
            randomizer.shuffle(cases)
            for case in cases:
                pair = list(binaries)
                randomizer.shuffle(pair)
                for label in pair:
                    base = root / f"s{seed}" / case
                    base.mkdir(mode=0o700, parents=True, exist_ok=True)
                    result = run_case(case, binaries[label], base / label)
                    result.update(label=label, seed=seed)
                    results.append(result)
                    print(f"seed={seed} {case} {label}: {result['outcome']} {result.get('failed_checks', result.get('error', ''))}", flush=True)
                    save(root / "summary.json", aggregate(results, selected, seeds))
    finally:
        summary = aggregate(results, selected, seeds)
        save(root / "summary.json", summary)
    print(json.dumps(summary, indent=2))
    if any(r["outcome"] == "inconclusive" for r in results):
        return 2
    return 0 if summary["candidate_gate_passed"] and not summary["regressions"] else 1


if __name__ == "__main__":
    raise SystemExit(main())

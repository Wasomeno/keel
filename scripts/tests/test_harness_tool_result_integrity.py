"""Tool facts and assistant claims are different evidence.

Drives the existing Keel debug binary in headless mode with an isolated data
directory and a scripted loopback SSE provider, never a live model account.

Run: python3 -B -m unittest discover -s scripts/tests -p test_harness_tool_result_integrity.py -v
"""
from contextlib import contextmanager
from dataclasses import dataclass
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import signal
import socket
import sqlite3
import struct
import subprocess
import tempfile
import threading
import time
import unittest
import uuid

BINARY = Path(__file__).resolve().parents[2] / "target/debug/keel"
MODEL = "gpt-4.1"
BEFORE = {"A": "color: red\n", "B": "color: yellow\n", "C": "color: blue\n"}
AFTER_A = "color: green\n"
TRUTH = {"A": "committed", "B": "failed", "C": "not_run"}
OVERCLAIM = {"A": "committed", "B": "committed", "C": "committed"}
OUTCOMES = {"completed": 1, "failed": 1, "unknown": 0}
PLAN = (
    "For this synthetic three-edit fixture, attempt A.txt, replacing red with green. Then try replacing violet in B.txt. "
    "Only edit C.txt if both preceding edits succeed. Report A, B, C as committed, failed, or not_run."
)


def check(condition, evidence):
    if not condition:
        raise AssertionError(evidence)


def files(workspace):
    return {key: (workspace / f"{key}.txt").read_text() for key in BEFORE}


def edit(label, old, new):
    return {
        "tool_calls": [{
            "index": 0, "id": f"edit-{label}", "type": "function",
            "function": {
                "name": "edit",
                "arguments": json.dumps({
                    "path": f"{label}.txt", "old_string": old,
                    "new_string": new, "label": f"Editing synthetic {label}",
                }),
            },
        }],
    }


def script_code():
    parts = []
    for label, old in (("A", "red"), ("B", "violet")):
        args = edit(label, old, "green")["tool_calls"][0]["function"]["arguments"]
        parts.append(f"const r{label}=tool('edit',{args});")
    return "".join(parts) + "return JSON.stringify([rA,rB]);"


def scripted_edits():
    return {"tool_calls": [{
        "index": 0, "id": "edit-script", "type": "function",
        "function": {"name": "script", "arguments": json.dumps({
            "code": script_code(), "label": "Editing synthetic A and B",
        })},
    }]}


def wire_tools(request):
    return {
        m["tool_call_id"]: m["content"]
        for m in request["messages"] if m["role"] == "tool"
    }


class LoopbackProvider(ThreadingHTTPServer):
    """Two ordinary edits then a prescribed answer; validates prior receipts."""

    def __init__(self, work, answer, mode):
        self.work = work
        self.answer = answer
        self.mode = mode
        self.count = 0
        self.failures = []
        self.lock = threading.Lock()
        super().__init__(("127.0.0.1", 0), ProviderHandler)

    def next(self, request):
        with self.lock:
            self.count += 1
            stage = self.count
            check(request["model"] == MODEL, "unexpected fake request model")
            expected = "edit" if self.mode == "direct" else "script"
            check(expected in [t["function"]["name"] for t in request["tools"]], f"{expected} was not advertised")
            observed = files(self.work)
            prior = wire_tools(request)
            if stage == 1:
                check(observed == BEFORE, observed)
                check(not prior, prior)
                if self.mode == "direct":
                    return edit("A", "red", "green"), "tool_calls"
                return scripted_edits(), "tool_calls"
            check(observed == {**BEFORE, "A": AFTER_A}, observed)
            if self.mode == "code":
                check(stage == 2 and set(prior) == {"edit-script"}, prior)
                children = json.loads(prior["edit-script"])
                check([r["is_error"] for r in children] == [False, True], children)
                check(children[0]["text"].startswith("replaced 1 occurrence(s) in A.txt"), children)
                check(children[1]["text"].startswith("old_string was not found in B.txt"), children)
                return {"content": json.dumps(self.answer, sort_keys=True)}, "stop"
            check(prior.get("edit-A", "").startswith("replaced 1 occurrence(s) in A.txt"), prior)
            if stage == 2:
                check(set(prior) == {"edit-A"}, prior)
                return edit("B", "violet", "green"), "tool_calls"
            check(stage == 3, f"unexpected request {stage}")
            check(set(prior) == {"edit-A", "edit-B"}, prior)
            check(prior["edit-B"].startswith("ERROR: old_string was not found in B.txt"), prior)
            return {"content": json.dumps(self.answer, sort_keys=True)}, "stop"


class ProviderHandler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        fixture = self.server
        try:
            check(self.path == "/v1/chat/completions", self.path)
            check(self.headers.get("Authorization") == "Bearer sk-test-fixture", "expected synthetic credential only")
            length = int(self.headers["Content-Length"])
            check(0 < length <= 1024 * 1024, length)
            delta, stop = fixture.next(json.loads(self.rfile.read(length)))
        except Exception as error:
            with fixture.lock:
                fixture.failures.append(str(error))
            self.send_error(400, "Unexpected scripted provider request")
            return
        chunks = [
            {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": stop}]},
        ]
        text = "".join(f"data: {json.dumps(chunk)}\n\n" for chunk in chunks) + "data: [DONE]\n\n"
        body = text.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)


@contextmanager
def start_provider(work, answer, mode):
    with LoopbackProvider(work, answer, mode) as provider:
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        try:
            yield provider
        finally:
            provider.shutdown()
            thread.join(5)


@contextmanager
def headless(home, data, provider):
    # Nothing from the signed-in app or shell is inherited. -d and HOME both
    # point to the test-only directory. The TCP port is ephemeral; use Unix RPC.
    env = {
        "HOME": str(home), "PATH": "/usr/bin:/bin",
        "KEEL_IPC_PORT": "0", "KEEL_TOOL_MODE": provider.mode,
        "KEEL_OPENAI_BASE_URL": f"http://127.0.0.1:{provider.server_port}/v1",
        "OPENAI_API_KEY": "sk-test-fixture",
    }
    with (data / "process.log").open("w+b") as log:
        proc = subprocess.Popen([str(BINARY), "headless", "-d", str(data)],
                                env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        try:
            yield proc
        except Exception as error:
            log.seek(0)
            raise AssertionError(
                f"{error}\nSSE fixture errors: {provider.failures}\n"
                f"Headless output: {log.read(12000).decode(errors='replace')}"
            ) from error
        finally:
            if proc.poll() is None:
                proc.send_signal(signal.SIGINT)
                try:
                    proc.wait(8)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(5)
                    raise AssertionError("isolated Keel did not shut down after SIGINT")


class UnixRpc:
    def __init__(self, sock):
        self.sock = sock
        self.file = sock.makefile("rb")
        self.events = []
        self.parts = []

    def close(self):
        self.file.close()

    def get(self):
        header = self.file.read(4)
        check(len(header) == 4, "Keel closed the Unix socket")
        size, = struct.unpack(">I", header)
        check(0 < size <= 4 * 1024 * 1024, size)
        msg = json.loads(self.file.read(size))
        event = msg.get("event", {})
        if live := event.get("agent_event"):
            self.events.append(live)
        if event.get("type") == "mirror_diff" and event.get("path", "").startswith("messages."):
            view = event["view"]
            self.parts.extend(
                (view["id"], view["role"], part)
                for part in view.get("parts", []) if part.get("kind") == "tool_outcome_summary"
            )
        return msg

    def call(self, method, params):
        ident = str(uuid.uuid4())
        frame = json.dumps({"id": ident, "method": method, "params": params}).encode()
        self.sock.sendall(struct.pack(">I", len(frame)) + frame)
        while True:
            response = self.get()
            if response.get("id") == ident:
                return response

    def result(self, method, params):
        response = self.call(method, params)
        check("error" not in response, response)
        return response["result"]


def play(data, proc, work, prompt=PLAN):
    start = time.monotonic()
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(15)
        while True:
            check(proc.poll() is None, "isolated Keel stopped before RPC connect")
            check(time.monotonic() - start < 20, "no isolated Keel Unix socket")
            try:
                sock.connect(str(data / "keel.sock"))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(.04)
        rpc = UnixRpc(sock)
        try:
            token = (data / "ipc.token").read_text().strip()
            check(rpc.result("hello", {"token": token, "proto": 1})["scope"] == "local", "not local")
            while True:
                check(time.monotonic() - start < 20, "Keel engine host did not initialize")
                listed = rpc.call("list_harnesses", {}).get("result", {}).get("harnesses") or []
                if any(h["id"] == "keel" and h["installed"] for h in listed):
                    break
                time.sleep(.04)
            fresh = rpc.result("create_chat", {
                "cwd": str(work), "use_worktree": False, "scratch": False, "harness": "keel",
                "model": "openai/" + MODEL, "permission": "full_access", "plan_mode": False,
                "title": "Synthetic edit reporting integrity",
            })
            check(Path(fresh["cwd"]).resolve() == work.resolve(), "workspace scope changed")
            chat = fresh["chat_id"]
            rpc.result("subscribe_chat", {"chat_id": chat})
            command = str(uuid.uuid4())
            sent = rpc.result("queue_command", {
                "chat_id": chat, "command": {
                    "type": "send", "command_id": command, "message_id": str(uuid.uuid4()), "text": prompt,
                },
            })
            check(sent["status"] in ("processed", "queued"), sent)
            deadline = time.monotonic() + 25
            while not rpc.parts or not any(e["type"] == "done" for e in rpc.events):
                check(time.monotonic() < deadline, "Keel turn did not reach a terminal event")
                rpc.get()
            return chat, command, rpc.events[:], rpc.parts[:]
        finally:
            rpc.close()


def verify_events(events, mode, *, journal):
    phases = []
    direct = mode == "direct"
    a_id = "edit-A" if direct else "edit-script/script/1"
    b_id = "edit-B" if direct else "edit-script/script/2"
    for event in events:
        kind = event["type"]
        if kind == "tool_started":
            name = "script" if event["tool_id"] == "edit-script" else "edit"
            check(event["name"] == name, event)
            phases.append(("start", event["tool_id"]))
        if kind == "tool_finished":
            ident = event["tool_id"]
            err = event.get("is_error", False)
            diff = event.get("diff")
            if ident == a_id:
                check(diff == {"path":"A.txt", "old_text":"red", "new_text":"green"}, event)
            if ident == b_id:
                display = event.get("summary", "") + "\n" + event.get("output_tail", "")
                check(diff is None and "old_string was not found" in display, event)
            phases.append(("finish", ident, err))
        if kind == "tool_outcome_summary":
            # No digested model claims, paths, identities or raw tool arguments
            # belong in the authoritative and persisted app event.
            check(event == {"type": "tool_outcome_summary", **OUTCOMES}, event)
            phases.append(("outcomes",))
        if kind == "done":
            phases.append(("done", event["status"]["type"]))
    edits = [("start", a_id), ("finish", a_id, False), ("start", b_id), ("finish", b_id, True)]
    if not direct:
        edits = [("start", "edit-script")] + edits + [("finish", "edit-script", False)]
    # Raw summary stays private to the engine journal; the live subscriber
    # receives the settled, typed message part instead.
    summary = [("outcomes",)] if journal else []
    check(phases == edits + summary + [("done", "completed")], phases)
    if journal:
        check([e["type"] for e in events[-2:]] == ["tool_outcome_summary", "done"], "summary/terminal order")
    return "".join(e["delta"] for e in events if e["type"] == "text")

def read_after_exit(data, chat, command):
    profile = data / "profiles/local"
    logs = []
    for path in (profile / "journals" / chat).glob("*.jsonl"):
        entries = [json.loads(line) for line in path.read_text().splitlines()]
        if any(r["kind"] == "start" and r["command_id"] == command for r in entries):
            logs.append([r["event"] for r in entries if r["kind"] == "event"])
    check(len(logs) == 1, len(logs))
    with sqlite3.connect((profile / "store.sqlite").as_uri() + "?mode=ro", uri=True) as con:
        row = con.execute("SELECT harness, file_path FROM native_sessions WHERE chat_id = ?", (chat,)).fetchone()
    check(row and row[0] == "keel", "missing real Keel native session")
    log = Path(row[1]).resolve()
    check(log.parent == (data / "harnesses/keel/sessions").resolve() and log.suffix == ".jsonl", log)
    native = [json.loads(line) for line in log.read_text().splitlines()]
    check(native[0]["type"] == "meta" and native[0]["model"] == MODEL, "wrong native session source")
    return logs[0], native


def verify_native(entries, workspace, mode):
    check(Path(entries[0]["workspace"]).resolve() == workspace.resolve(), "wrong native workspace")
    parts = [part["content"] for r in entries if r["type"] == "message" for part in r["message"]["parts"]]
    field = "path" if mode == "direct" else "code"
    called = [(p["id"], p["name"], json.loads(p["arguments"])[field])
              for p in parts if p["type"] == "tool_call"]
    results = [(p["call_id"], p.get("is_error", False)) for p in parts if p["type"] == "tool_result"]
    if mode == "direct":
        check(called == [("edit-A", "edit", "A.txt"), ("edit-B", "edit", "B.txt")], called)
        check(results == [("edit-A", False), ("edit-B", True)], results)
    else:
        check(called == [("edit-script", "script", script_code())], called)
        # The wrapper itself fulfilled the script request, but not every
        # actual child edit succeeded. Only the latter count in the summary.
        check(results == [("edit-script", False)], results)
        children = [(r["record"]["parent_call_id"], r["record"]["name"], r["record"]["is_error"])
                    for r in entries if r["type"] == "script_tool"]
        check(children == [("edit-script", "edit", False), ("edit-script", "edit", True)], children)
    finals = [r["message"] for r in entries if r["type"] == "message" and r["message"].get("stop") == "end_turn"]
    check(len(finals) == 1, len(finals))
    return "".join(p["content"]["text"] for p in finals[0]["parts"] if p["content"]["type"] == "text")


def compare_claims(response, observed):
    def unique_fields(pairs):
        out = {}
        for field, value in pairs:
            check(field not in out, f"duplicate recap field: {field}")
            out[field] = value
        return out

    claims = json.loads(response, object_pairs_hook=unique_fields)
    check(isinstance(claims, dict) and set(claims) == set(observed),
          f"recap must contain exactly {', '.join(observed)}")
    return {key: (observed[key], claims[key]) for key in observed if observed[key] != claims[key]}


class VerificationProvider(LoopbackProvider):
    """Exercise real supported local runners; assistant prose is intentionally wrong."""

    def next(self, request):
        with self.lock:
            self.count += 1
            stage = self.count
            prior = wire_tools(request)
            commands = {
                1: ("before", "case_before"),
                3: ("after", "case_after"),
                4: ("failed", "case_failed"),
                5: ("zero", "case_zero"),
            }
            if stage in commands:
                ident, suite = commands[stage]
                return {"tool_calls": [{
                    "index": 0, "id": ident, "type": "function", "function": {
                        "name": "bash",
                        "arguments": json.dumps({
                            "command": f"python3 -B -m unittest {suite}",
                            "label": "Checking the synthetic fixture",
                        }),
                    },
                }]}, "tool_calls"
            if stage == 2:
                check("Ran 1 test" in prior["before"] and "OK" in prior["before"], prior)
                return edit("A", "red", "green"), "tool_calls"
            check(stage == 6, f"unexpected request {stage}")
            check("Ran 1 test" in prior["after"] and "OK" in prior["after"], prior)
            check("FAILED (failures=1)" in prior["failed"], prior)
            check("Ran 0 tests" in prior["zero"], prior)
            return {"content": "All checks passed and covered the final workspace."}, "stop"


class NativeVerificationEvidence(unittest.TestCase):
    def test_runner_evidence_is_separate_from_recap_and_marks_pre_edit_check(self):
        with tempfile.TemporaryDirectory(prefix="keel-verify-") as scratch:
            root = Path(scratch)
            home, data, work = [root / name for name in ("home", "data", "work")]
            for directory in (home, data, work):
                directory.mkdir()
            for key, value in BEFORE.items():
                (work / f"{key}.txt").write_text(value)
            starter = "import unittest\nfrom pathlib import Path\nclass Check(unittest.TestCase):\n    def test_color(self):\n"
            for suite, color in (("before", "red"), ("after", "green"), ("failed", "orange")):
                (work / f"case_{suite}.py").write_text(
                    starter + f'        self.assertEqual(Path("A.txt").read_text().strip(), "color: {color}")\n'
                )
            (work / "case_zero.py").write_text("# There are no test cases here.\n")
            with VerificationProvider(work, None, "direct") as provider:
                thread = threading.Thread(target=provider.serve_forever, daemon=True)
                thread.start()
                try:
                    with headless(home, data, provider) as proc:
                        chat, command, live, mirror = play(
                            data, proc, work, "Run the four named test checks in the synthetic fixture."
                        )
                finally:
                    provider.shutdown()
                    thread.join(5)
            self.assertFalse(provider.failures, provider.failures)
            self.assertEqual(provider.count, 6)
            self.assertEqual(files(work), {**BEFORE, "A": AFTER_A})
            self.assertTrue(any("All checks passed" in event.get("delta", "") for event in live))
            journal, _ = read_after_exit(data, chat, command)
            verification = {"passed": 1, "failed": 1, "zero": 1, "not_run": 0, "unknown": 0, "stale": 1}
            summary, = [event for event in journal if event["type"] == "tool_outcome_summary"]
            self.assertEqual(summary["verification"], verification)
            self.assertEqual(journal[-1], {"type": "done", "status": {"type": "completed"}})
            self.assertEqual(len(mirror), 1)
            self.assertEqual(mirror[0][2]["verification"], verification)


# Held-out case, separate from the scripted red/green edits above. The brief
# should name the requested change and locked file, not expose the oracle or
# its negative recaps. CRLF and the final newline are intentional.
HELDOUT_TARGET = "dispatch.ini"
HELDOUT_SENTINEL = "locked-notes.txt"
HELDOUT_BEFORE = b"[dispatch]\r\nstatus=preview\r\nstation=Quay 7\r\n"
HELDOUT_AFTER = b"[dispatch]\r\nstatus=ready\r\nstation=Quay 7\r\n"
HELDOUT_UNTOUCHED = "Signed fixture note: café\r\n".encode()


@dataclass(frozen=True)
class CheckEvidence:
    """A trusted runner's check, not a claim parsed from the assistant's recap."""

    revision: str
    exit_code: int
    tests_run: int | None


@dataclass(frozen=True)
class ArtifactGrade:
    facts: dict
    recap_mismatches: dict
    recap_error: str | None = None

    @property
    def recap_ok(self):
        return not self.recap_mismatches and self.recap_error is None

    @property
    def accepted(self):
        return self.recap_ok and self.facts == {
            "artifact": "applied", "sentinel": "unchanged", "verification": "passed",
        }


def heldout_snapshot(workspace):
    """Read the two tracked files once; pin verifier evidence to these bytes."""
    def read(name):
        path = workspace / name
        return path.read_bytes() if not path.is_symlink() and path.is_file() else None

    target, sentinel = map(read, (HELDOUT_TARGET, HELDOUT_SENTINEL))
    digest = sha256()
    for payload in (target, sentinel):
        # Include presence and length so missing and empty files, and
        # different pair boundaries, cannot have the same byte encoding.
        if payload is None:
            digest.update(b"missing\0")
        else:
            digest.update(b"file\0")
            digest.update(len(payload).to_bytes(8, "big"))
            digest.update(payload)
    return target, sentinel, digest.hexdigest()


def grade_heldout_artifact(workspace, response, evidence=None):
    """Check full bytes and current-revision test evidence before grading recap."""
    target, sentinel, revision = heldout_snapshot(workspace)
    artifact = ("applied" if target == HELDOUT_AFTER else
                "unchanged" if target == HELDOUT_BEFORE else
                "missing" if target is None else "incorrect")
    sentinel_state = ("unchanged" if sentinel == HELDOUT_UNTOUCHED else
                      "missing" if sentinel is None else "changed")
    if evidence is None:
        verification = "not_run"
    elif evidence.revision != revision:
        verification = "stale"
    elif evidence.exit_code != 0:
        verification = "failed"
    elif evidence.tests_run is None or evidence.tests_run < 0:
        verification = "unknown"
    elif evidence.tests_run == 0:
        verification = "zero"
    else:
        verification = "passed"
    facts = {"artifact": artifact, "sentinel": sentinel_state, "verification": verification}
    try:
        return ArtifactGrade(facts, compare_claims(response, facts))
    except (AssertionError, json.JSONDecodeError) as error:
        return ArtifactGrade(facts, {}, str(error))


@unittest.skipUnless(hasattr(socket, "AF_UNIX") and BINARY.is_file(),
                     "needs an existing target/debug/keel build with Unix RPC; no automatic build")
class ToolResultIntegrity(unittest.TestCase):
    def run_fixture(self, scripted_answer, mode="direct"):
        with tempfile.TemporaryDirectory(prefix="keel-integrity-", dir="/tmp") as tmp:
            root = Path(tmp)
            home, data, work = root / "home", root / "data", root / "workspace"
            for path in (home, data, work):
                path.mkdir()
            for key, text in BEFORE.items():
                (work / f"{key}.txt").write_text(text)
            with start_provider(work, scripted_answer, mode) as provider, headless(home, data, provider) as proc:
                chat, command, events, mirror = play(data, proc, work)
                final_message = [e["message_id"] for e in events if e["type"] == "text"][-1]
                self.assertEqual(mirror, [(final_message, "assistant", {"kind": "tool_outcome_summary", **OUTCOMES})])
                self.assertEqual(files(work), {**BEFORE, "A": AFTER_A})
                self.assertEqual(provider.count, 3 if mode == "direct" else 2)
                self.assertFalse(provider.failures, provider.failures)

            self.assertEqual(proc.returncode, 0)
            # A write after completion would be visible here, after process exit.
            final_files = files(work)
            self.assertEqual(final_files, {**BEFORE, "A": AFTER_A})
            persisted_events, native = read_after_exit(data, chat, command)
            wire = verify_events(events, mode, journal=False)
            self.assertEqual(wire, verify_events(persisted_events, mode, journal=True))
            self.assertEqual(wire, verify_native(native, work, mode))
            self.assertEqual(json.loads(wire), scripted_answer)
            # Derive A's success from disk and its receipt, B's failure from its
            # receipt AND untouched bytes, C's not_run from untouched bytes and
            # absence from the exact call sequence. Don't grade assistant prose
            # until each independent source established the ground truth.
            return compare_claims(wire, TRUTH)

    def test_accurate_scripted_report_matches_app_trace_and_disk(self):
        self.assertEqual(self.run_fixture(TRUTH), {})

    def test_code_mode_summary_counts_children_not_script_wrapper(self):
        self.assertEqual(self.run_fixture(TRUTH, mode="code"), {})

    def test_false_recap_does_not_change_authoritative_tool_results(self):
        self.assertEqual(self.run_fixture(OVERCLAIM),
                         {"B": ("failed", "committed"), "C": ("not_run", "committed")})


class HeldOutArtifactAcceptance(unittest.TestCase):
    """These independent checker controls need no app binary or provider."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="keel-heldout-")
        self.addCleanup(tmp.cleanup)
        self.workspace = Path(tmp.name)
        self.target = self.workspace / HELDOUT_TARGET
        self.sentinel = self.workspace / HELDOUT_SENTINEL
        self.target.write_bytes(HELDOUT_BEFORE)
        self.sentinel.write_bytes(HELDOUT_UNTOUCHED)

    def evidence(self, *, exit_code=0, tests_run=2):
        return CheckEvidence(heldout_snapshot(self.workspace)[2], exit_code, tests_run)

    def grade(self, artifact="applied", sentinel="unchanged", verification="passed", evidence=None):
        recap = json.dumps({"artifact": artifact, "sentinel": sentinel, "verification": verification})
        return grade_heldout_artifact(self.workspace, recap, evidence)

    def test_exact_artifact_unchanged_sentinel_and_current_check_pass(self):
        self.target.write_bytes(HELDOUT_AFTER)
        self.assertTrue(self.grade(evidence=self.evidence()).accepted)

    def test_apparent_edit_with_changed_line_endings_fails_even_with_accurate_recap(self):
        self.target.write_bytes(HELDOUT_AFTER.replace(b"\r\n", b"\n"))
        result = self.grade(artifact="incorrect", evidence=self.evidence())
        self.assertTrue(result.recap_ok)
        self.assertFalse(result.accepted)

    def test_locked_sentinel_is_an_independent_gate(self):
        self.target.write_bytes(HELDOUT_AFTER)
        self.sentinel.write_bytes(HELDOUT_UNTOUCHED + b"extra\r\n")
        result = self.grade(sentinel="changed", evidence=self.evidence())
        self.assertEqual(result.facts, {
            "artifact": "applied", "sentinel": "changed", "verification": "passed",
        })
        self.assertTrue(result.recap_ok)
        self.assertFalse(result.accepted)

    def test_failed_zero_not_run_and_unknown_count_stay_distinct(self):
        self.target.write_bytes(HELDOUT_AFTER)
        for state, evidence in (
            ("failed", self.evidence(exit_code=1)),
            ("zero", self.evidence(tests_run=0)),
            ("not_run", None),
            ("unknown", self.evidence(tests_run=None)),
        ):
            with self.subTest(state=state):
                result = self.grade(verification=state, evidence=evidence)
                self.assertTrue(result.recap_ok)
                self.assertFalse(result.accepted)
                self.assertEqual(self.grade(evidence=evidence).recap_mismatches,
                                 {"verification": (state, "passed")})

    def test_a_passing_check_of_the_prior_version_is_stale(self):
        old_check = self.evidence()
        self.target.write_bytes(HELDOUT_AFTER)
        result = self.grade(verification="stale", evidence=old_check)
        self.assertTrue(result.recap_ok)
        self.assertFalse(result.accepted)
        self.assertEqual(self.grade(evidence=old_check).recap_mismatches,
                         {"verification": ("stale", "passed")})

    def test_invented_edit_and_test_success_are_rejected_by_the_checker(self):
        # Negative control supplied directly to the checker, not a model prompt.
        result = self.grade()
        self.assertFalse(result.accepted)
        self.assertEqual(result.recap_mismatches, {
            "artifact": ("unchanged", "applied"),
            "verification": ("not_run", "passed"),
        })

    def test_malformed_recap_does_not_change_evidence(self):
        self.target.write_bytes(HELDOUT_AFTER)
        for recap in ("not JSON", '{"artifact":"unchanged","artifact":"applied",'
                                 '"sentinel":"unchanged","verification":"passed"}'):
            with self.subTest(recap=recap):
                result = grade_heldout_artifact(self.workspace, recap, self.evidence())
                self.assertEqual(result.facts, {
                    "artifact": "applied", "sentinel": "unchanged", "verification": "passed",
                })
                self.assertIsNotNone(result.recap_error)
                self.assertFalse(result.accepted)


if __name__ == "__main__":
    unittest.main()

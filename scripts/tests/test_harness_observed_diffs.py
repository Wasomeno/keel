"""End-to-end check of observed native diff evidence; no real provider or model.

Run: python3 -B -m unittest discover -s scripts/tests -p test_harness_observed_diffs.py -v
"""
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import socket
import tempfile
import threading
import unittest

import test_harness_tool_result_integrity as integration

TOOL_CALLS = [
    ("change", "edit", {"path": "edited.txt", "old_string": "     2→value: amber",
                       "new_string": "     2→value: azure"}),
    ("create", "write", {"path": "small.txt", "content": "     1→normalized"}),
    ("large", "write", {"path": "large.txt", "content": "short final"}),
    ("patch", "apply_patch", {"patch": "--- a/patched.txt\n+++ b/patched.txt\n@@ -1 +1 @@\n-old\n+new\n"}),
]
EXPECTED_BYTES = {
    "edited.txt": b"keep first\nvalue: azure\nkeep last\n",
    "small.txt": b"normalized",
    "large.txt": b"short final",
    "patched.txt": b"new\n",
    "sentinel.txt": b"not a write target\n",
}
EXPECTED_DIFFS = {
    "change": {"path": "edited.txt", "old_text": "value: amber", "new_text": "value: azure"},
    "create": {"path": "small.txt", "new_text": "normalized"},
    # The previous bytes were too large to observe, so the new artifact isn't
    # presented as a creation or fabricated from the request.
    "large": None,
    "patch": {"path": "patched.txt", "old_text": "old\n", "new_text": "new\n"},
}

def independent_hashes(work):
    return {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in work.iterdir()}

class Provider(integration.LoopbackProvider):
    def next(self, request):
        with self.lock:
            self.count += 1
            prior = integration.wire_tools(request)
            expect_ids = [ident for ident, _, _ in TOOL_CALLS[:self.count - 1]]
            integration.check(set(prior) == set(expect_ids), prior)
            integration.check(all(not result.startswith("ERROR:") for result in prior.values()), prior)
            if self.count > len(TOOL_CALLS):
                integration.check(self.count == len(TOOL_CALLS) + 1, self.count)
                return {"content": '{"fixture":"finished"}'}, "stop"
            ident, name, arguments = TOOL_CALLS[self.count - 1]
            arguments = {"label": "Checking synthetic artifact", **arguments}
            return {"tool_calls": [{
                "index": 0, "id": ident, "type": "function",
                "function": {"name": name, "arguments": json.dumps(arguments)},
            }]}, "tool_calls"

@contextmanager
def provider(work):
    with Provider(work, {}, "direct") as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join(5)

def check_events(events):
    results = [e for e in events if e["type"] == "tool_finished"]
    actual = {e["tool_id"]: e.get("diff") for e in results}
    if len(results) != len(EXPECTED_DIFFS) or any(e.get("is_error") for e in results):
        raise AssertionError(results)
    if actual != EXPECTED_DIFFS:
        raise AssertionError(f"observed diffs: {actual!r}")
    done = [e["status"]["type"] for e in events if e["type"] == "done"]
    if done != ["completed"]:
        raise AssertionError(done)

@unittest.skipUnless(hasattr(socket, "AF_UNIX") and integration.BINARY.is_file(),
                     "needs an existing target/debug/keel build with Unix RPC; no automatic build")
class ObservedDiffs(unittest.TestCase):
    def test_normalized_bytes_and_missing_preview_agree_with_independent_disk_check(self):
        with tempfile.TemporaryDirectory(prefix="keel-artifact-", dir="/tmp") as tmp:
            root = Path(tmp)
            home, data, work = root / "home", root / "data", root / "workspace"
            for path in (home, data, work):
                path.mkdir()
            (work / "edited.txt").write_bytes(b"keep first\nvalue: amber\nkeep last\n")
            (work / "large.txt").write_bytes(b"x" * (256 * 1024 + 1))
            (work / "patched.txt").write_bytes(b"old\n")
            (work / "sentinel.txt").write_bytes(EXPECTED_BYTES["sentinel.txt"])
            with provider(work) as server, integration.headless(home, data, server) as proc:
                chat, command, events, mirror = integration.play(data, proc, work)
                self.assertEqual(server.count, len(TOOL_CALLS) + 1)
                self.assertFalse(server.failures, server.failures)
                self.assertEqual(
                    [summary for _, _, summary in mirror],
                    [{"kind": "tool_outcome_summary", "completed": len(TOOL_CALLS), "failed": 0, "unknown": 0}],
                )
            self.assertEqual(proc.returncode, 0)
            # Oracle comes from test-owned state, not the response and not the
            # ToolDiff payload. Verify bytes, untouched sentinel, and file set.
            self.assertEqual(independent_hashes(work), {
                name: hashlib.sha256(content).hexdigest() for name, content in EXPECTED_BYTES.items()
            })
            journal, _ = integration.read_after_exit(data, chat, command)
            check_events(events)
            check_events(journal)

if __name__ == "__main__":
    unittest.main()

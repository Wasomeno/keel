"""Measure CPU wheel+draw times on an idle KeelDebug chat at the bottom.

Uses temporary in-memory Markdown and a simulated running turn. Run with
python3 tools/bench_transcript.py and leave this window on the same chat.
Use --panels with an empty right panel to exercise all four layouts.
Use --quick to limit the run to mixed, running and streaming content.
"""
import json
import os
import socket
import statistics
import time
import sys

sock = socket.socket(socket.AF_UNIX)
sock.settimeout(10)
sock.connect(os.path.expanduser("~/Library/Application Support/Keel Debug/ui-dev.sock"))
reader = sock.makefile()


def command(line):
    sock.sendall((line + "\n").encode())
    result = reader.readline().strip()
    return None if result == "ok" else json.loads(result)


def prose(n):
    return "".join(
        f"This is paragraph {i} with **some text** and a small inline phrase.\n\n"
        for i in range(n)
    )


def table(n):
    return "|A|B|C|D|\n|---|---|---|---|\n" + "".join(
        f"|{i}|cell|data|value|\n" for i in range(n)
    ) + "\n"


def code(n):
    return "```rust\n" + "".join(
        f"let x{i} = {i};\n" for i in range(n)
    ) + "```\n\n"


def check():
    state = command("state")
    if not chat or state["chat"] != chat or state["status"] != "Idle":
        raise RuntimeError("Keep the original idle chat open")


def measure(label, markdown):
    check()
    command("live_stream " + markdown.replace("\n", "\\n"))
    time.sleep(1.5)
    for step in (96, -96):
        check()
        frames = []
        for _ in range(110):
            start = time.monotonic()
            delta = label == "streaming" and len(frames) % 4 == 0
            action = "wheel_stream_frame" if delta else "wheel_frame"
            frames.append(command(f"{action} {step}"))
            time.sleep(max(0, .012 - (time.monotonic() - start)))
        elapsed = sorted(f["us"] / 1000 for f in frames)
        if len({(f["row"], f["offset"]) for f in frames}) < 100:
            raise RuntimeError("Wheel did not move through the fixture")
        print(label, "up" if step > 0 else "down",
              *(round(v, 2) for v in (statistics.median(elapsed), elapsed[104], max(elapsed))),
              sum(v > 8.333 for v in elapsed), sum(v > 16.667 for v in elapsed),
              sum(f.get("built", 0) for f in frames),
              sum(f.get("renders", 0) for f in frames), flush=True)
    command("wheel_frame -100000")


chat = command("state")["chat"]
check()
original = command("rows")
if any("stream-fixture" in r["id"] for r in original):
    raise RuntimeError("An existing fixture is in use")
initial = command("wheel_frame 0")
mixed = (prose(6) + table(30) + code(150)) * 15


def suite():
    layout = command("layout")
    print("Window active", command("state")["window_active"],
          "sidebar collapsed", layout["sidebar_collapsed"],
          "right", layout["right_panel_tab"] if layout["right_panel_open"] else "closed",
          "column", layout["column_max"], "height", initial.get("height"), flush=True)
    print("fixture direction median_ms p95_ms max_ms over_8ms over_16ms rows_built list_renders")
    live = False
    try:
        if "--quick" not in sys.argv:
            measure("prose1200", prose(1200))
            measure("tables60", table(60) * 10)
            measure("tables120", table(120) * 5)
            measure("code300", code(300) * 35)
        measure("mixed", mixed)
        check()
        live = True
        command("live on")
        measure("running", mixed)
        if "built" in initial:
            measure("streaming", prose(1200) + mixed)
            if not any("stream-fixture-delta" in r["id"] for r in command("rows")):
                raise RuntimeError("Streaming fixture failed to publish")
    finally:
        check()
        if live:
            command("live off")
        command("live_stream clear")
        time.sleep(1)
        command("wheel_frame -100000")
        if command("rows") != original:
            raise RuntimeError("Original rows did not settle")


def toggle(action):
    check()
    command(action)
    time.sleep(1.4)


def panels():
    start = command("layout")
    if start["right_panel_tab"] != "launcher" or start["right_panel_tabs"] != 1 or start["right_panel_open"]:
        raise RuntimeError("Panel suite needs an empty, closed launcher")
    try:
        for left, right in [(False, False), (True, False), (True, True), (False, True)]:
            if command("layout")["sidebar_collapsed"] == left:
                toggle("sidebar")
            if right and not command("layout")["right_panel_open"]:
                toggle("right_panel changes")
            state = command("layout")
            if (state["sidebar_open_now"] != int(left)
                    or state["right_panel_open_now"] != int(right)
                    or (right and state["right_panel_tab"] != "changes")):
                raise RuntimeError("Unexpected layout " + str(state))
            suite()
    finally:
        if command("layout")["right_panel_tab"] == "changes":
            toggle("right_close_tab")
        if not command("layout")["right_panel_tabs"]:
            toggle("right_new_tab")
        if command("layout")["right_panel_open"]:
            toggle("right_panel")
        if command("layout")["sidebar_collapsed"] != start["sidebar_collapsed"]:
            toggle("sidebar")
        if command("layout") != start:
            raise RuntimeError("Panel layout did not return to its starting state")


if "--panels" in sys.argv:
    panels()
else:
    suite()
print("Position before/after", initial, command("wheel_frame -100000"))

#!/usr/bin/env python3
"""Optional Claude Code status line. Export only allowance and reset counters."""
import json
import os
from pathlib import Path
import sys
import tempfile
import time


def main():
    data = json.load(sys.stdin)
    limits = data.get("rate_limits") or {}
    rows = {}
    labels = []
    for key, title in (("five_hour", "5h"), ("seven_day", "7d"), ("spend_limit", "Spend")):
        window = limits.get(key) or {}
        used = window.get("used_percentage")
        if type(used) not in (int, float) or not 0 <= used <= 100:
            continue
        rows[key] = {"used_percentage": used}
        reset = window.get("resets_at")
        if type(reset) is int and reset > 0:
            rows[key]["resets_at"] = reset
        labels.append(f"{title} {100 - used:g}% left")
    cache = Path.home() / ".cache" / "keel"
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=cache, delete=False) as out:
        json.dump({"observed_at": int(time.time()), "rate_limits": rows}, out)
    os.replace(out.name, cache / "claude-usage.json")
    print(" · ".join(labels))


if __name__ == "__main__":
    main()

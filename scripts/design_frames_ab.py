#!/usr/bin/env python3
"""Prepare and score blind first-draft visual pairs; never contact Keel."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import struct
import sys
from collections import Counter
from statistics import median

from design_frames_eval import (
    CASES as BASE_CASES, PNG_MAGIC, PREVIEW_LIMIT, EvalError, inspect_png, need, sibling,
)

CASES = {
    **BASE_CASES,
    "wayfinding": (720, 1040, "web", "desktop"),
    "operations-handoff": (1280, 820, "web", "desktop"),
    "mobile-commitment": (390, 844, "ios", "mobile"),
}
DIMENSIONS = (
    "first_read", "brief_specific_composition", "cohesive_craft",
    "honest_content_and_artwork", "domain_task",
)
CRITICAL = (
    "incoherent_first_read", "interchangeable_composition",
    "fabricated_or_placeholder_artwork", "wrong_primary_task_or_fact",
    "flattened_or_copied_frame",
)
SIDES = ("left", "right")
VARIANTS = ("A", "B")
SLOTS = ("full", "crop")
HEX = re.compile(r"[0-9a-f]{64}")
IDENT = re.compile(r"[A-Za-z0-9_-]{1,64}")
SCHEMA = "keel-design-frames-ab-v1"


def exact(obj, names, label):
    need(isinstance(obj, dict) and obj.keys() == set(names), f"Invalid {label} fields")
    return obj


def unique(pairs):
    result = {}
    for key, value in pairs:
        need(key not in result, "Duplicate JSON field")
        result[key] = value
    return result


def load(path):
    with path.open("rb") as f:
        data = f.read(65537)
    need(len(data) <= 65536, "JSON exceeds input limit")
    return json.loads(data, object_pairs_hook=unique)


def json_bytes(value):
    return (json.dumps(value, ensure_ascii=True, sort_keys=True, indent=2) + "\n").encode("utf-8")


def digest(data):
    return hashlib.sha256(data).hexdigest()


def sanitized_png(path):
    with path.open("rb") as f:
        blob = f.read(PREVIEW_LIMIT + 1)
    size, visible = inspect_png(blob)
    pos = len(PNG_MAGIC)
    output = bytearray(PNG_MAGIC)
    while pos < len(blob):
        length, kind = struct.unpack_from(">I4s", blob, pos)
        end = pos + 12 + length
        need(all(65 <= c <= 90 or 97 <= c <= 122 for c in kind), "Invalid PNG chunk name")
        need(kind not in (b"acTL", b"fcTL", b"fdAT"), "Animated PNG is not a review still")
        if kind in (b"IHDR", b"IDAT", b"IEND"):
            output.extend(blob[pos:end])
        else:
            need(bool(kind[0] & 32), "Unexpected critical PNG chunk")
        pos = end
    clean = bytes(output)
    need(inspect_png(clean) == (size, visible), "Sanitizing PNG changed decoded samples")
    return size, clean


def fit(size, rect, label):
    sw, sh = size
    rw, rh = rect
    need(sw <= rw and sh <= rh and abs(sw * rh - sh * rw) <= max(rw, rh),
         f"{label} must fit its source geometry at equal scale")


def blind(manifest, packet_dir, private_key):
    root = manifest.resolve().parent
    packet_dir, private_key = packet_dir.resolve(), private_key.resolve()
    need(not private_key.is_relative_to(packet_dir), "Keep the private key outside the reviewer packet")
    need(not packet_dir.exists() and not private_key.exists(), "Outputs must be new")
    data = exact(load(manifest), ("case", "brief", "crop", "variants"), "manifest")
    case, brief = data["case"], data["brief"]
    need(isinstance(case, str) and case in CASES, "Unknown case")
    need(isinstance(brief, str) and 0 < len(brief.strip()) <= 4000, "Use a shared public brief")
    w, h, _, _ = CASES[case]
    crop = exact(data["crop"], ("x", "y", "width", "height"), "crop")
    need(all(type(value) is int for value in crop.values()), "Crop fields must be integers")
    x, y, cw, ch = (crop[k] for k in ("x", "y", "width", "height"))
    need(x >= 0 and y >= 0 and cw > 0 and ch > 0 and x + cw <= w and y + ch <= h
         and (x, y, cw, ch) != (0, 0, w, h), "Crop must be a proper detail inside the case")
    variants = exact(data["variants"], VARIANTS, "variants")
    inputs = {}
    for variant in VARIANTS:
        files = exact(variants[variant], SLOTS, "variant")
        inputs[variant] = {slot: sanitized_png(sibling(root, files[slot])) for slot in SLOTS}
    for slot in SLOTS:
        size = inputs["A"][slot][0]
        need(size == inputs["B"][slot][0], f"Review {slot} dimensions differ")
        if slot == "full":
            fit(size, (w, h), slot)
            need(max(size) >= min(max(w, h), 950), "Full preview is too small to review")
        else:
            fit(size, (cw, ch), slot)
            need(min(size) >= 64 and size[0] >= .75 * cw - 1 and size[1] >= .75 * ch - 1,
                 "Detail preview is too small to review")
    pair_id = secrets.token_hex(16)
    order = VARIANTS if secrets.randbelow(2) == 0 else VARIANTS[::-1]
    mapping = dict(zip(SIDES, order))
    packet = {"schema": SCHEMA, "pair_id": pair_id, "case": case, "brief": brief,
              "crop": crop, "images": {}, "dimensions": DIMENSIONS, "critical_flags": CRITICAL}
    payloads = {}
    for side, variant in mapping.items():
        packet["images"][side] = {}
        for slot, (size, blob) in inputs[variant].items():
            filename = f"{side}-{slot}.png"
            payloads[filename] = blob
            packet["images"][side][slot] = {
                "file": filename, "size": size, "sha256": digest(blob),
            }
    public = json_bytes(packet)
    key = {"schema": SCHEMA, "pair_id": pair_id, "case": case,
           "packet_sha256": digest(public), "mapping": mapping}
    template = json_bytes({
        "pair_id": pair_id, "packet_sha256": key["packet_sha256"], "reviewer": "",
        "preference": "", "grades": {
            side: {"dimensions": dict.fromkeys(DIMENSIONS), "critical": []} for side in SIDES
        },
    })
    # Write the owner-only key before publishing any packet files, without
    # overwriting files or crediting completed packets when an I/O error occurs.
    key_fd = os.open(private_key, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    made = []
    made_dir = False
    try:
        with os.fdopen(key_fd, "wb") as output:
            output.write(json_bytes(key))
        packet_dir.mkdir(mode=0o700)
        made_dir = True
        for name, blob in [*payloads.items(), ("review-template.json", template), ("packet.json", public)]:
            path = packet_dir / name
            with path.open("xb") as output:
                made.append(path)
                output.write(blob)
    except BaseException:
        for path in made:
            path.unlink()
        if made_dir:
            packet_dir.rmdir()
        private_key.unlink()
        raise
    return {"pair_id": pair_id, "packet_sha256": key["packet_sha256"], "scope": "visual-only"}


def score(private_key, reviews):
    key = exact(load(private_key), ("schema", "pair_id", "case", "packet_sha256", "mapping"), "key")
    need(key["schema"] == SCHEMA and isinstance(key["pair_id"], str)
         and re.fullmatch(r"[0-9a-f]{32}", key["pair_id"]) is not None
         and isinstance(key["case"], str) and key["case"] in CASES
         and isinstance(key["packet_sha256"], str) and HEX.fullmatch(key["packet_sha256"]),
         "Invalid key identity")
    mapping = exact(key["mapping"], SIDES, "mapping")
    need(list(mapping.values()) in [["A", "B"], ["B", "A"]], "Invalid side mapping")
    need(len(reviews) == 3, "Exactly three independent reviews required")
    reviewers = set()
    vetoes = {variant: Counter() for variant in VARIANTS}
    totals = {variant: [] for variant in VARIANTS}
    dimension_grades = {variant: {name: [] for name in DIMENSIONS} for variant in VARIANTS}
    shippable = Counter()
    raw_votes, eligible_votes = Counter(), Counter()
    differences = []
    for path in reviews:
        review = exact(load(path), ("pair_id", "packet_sha256", "reviewer", "grades", "preference"),
                       "review")
        need(review["pair_id"] == key["pair_id"] and review["packet_sha256"] == key["packet_sha256"],
             "Review belongs to a different packet")
        reviewer = review["reviewer"]
        need(isinstance(reviewer, str) and IDENT.fullmatch(reviewer) and reviewer not in reviewers,
             "Use three distinct anonymous reviewer IDs")
        reviewers.add(reviewer)
        grades = exact(review["grades"], SIDES, "grades")
        ships = {}
        pair_totals = {}
        for side, variant in mapping.items():
            grade = exact(grades[side], ("dimensions", "critical"), "grade")
            dims = exact(grade["dimensions"], DIMENSIONS, "dimension")
            need(all(type(value) is int and 0 <= value <= 2 for value in dims.values()),
                 "Dimension grades must be integers 0–2")
            flags = grade["critical"]
            need(isinstance(flags, list) and all(isinstance(flag, str) and flag in CRITICAL for flag in flags)
                 and len(flags) == len(set(flags)), "Unknown or duplicate critical flag")
            total = sum(dims.values())
            pair_totals[variant] = total
            totals[variant].append(total)
            for name, value in dims.items():
                dimension_grades[variant][name].append(value)
            vetoes[variant].update(flags)
            ships[side] = total >= 8 and not flags
            shippable[variant] += ships[side]
        differences.append(pair_totals["B"] - pair_totals["A"])
        choice = review["preference"]
        need(choice in (*SIDES, "tie", "neither"), "Invalid preference")
        raw_votes[mapping.get(choice, choice)] += 1
        if choice in SIDES:
            eligible_votes[mapping[choice] if ships[choice] else "neither"] += 1
        elif choice == "tie":
            eligible_votes["tie" if all(ships.values()) else "neither"] += 1
        else:
            eligible_votes["neither"] += 1
    labels = (*VARIANTS, "tie", "neither")
    winner = next((label for label in labels if eligible_votes[label] >= 2), "tie")
    return {"pair_id": key["pair_id"], "case": key["case"], "scope": "visual-only",
            "verdict": winner, "raw_votes": {k: raw_votes[k] for k in labels},
            "eligible_votes": {k: eligible_votes[k] for k in labels},
            "median_scores": {k: median(totals[k]) for k in VARIANTS},
            "median_dimensions": {
                k: {name: median(values) for name, values in dimension_grades[k].items()}
                for k in VARIANTS
            },
            "median_paired_b_minus_a": median(differences),
            "shippable_reviews": {k: shippable[k] for k in VARIANTS},
            "critical_flag_counts": {k: dict(vetoes[k]) for k in VARIANTS}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    make = sub.add_parser("blind")
    for name in ("manifest", "packet_dir", "private_key"):
        make.add_argument(name, type=Path)
    reveal = sub.add_parser("score")
    reveal.add_argument("private_key", type=Path)
    reveal.add_argument("review", type=Path, nargs=3)
    args = parser.parse_args()
    try:
        result = (blind(args.manifest, args.packet_dir, args.private_key) if args.command == "blind"
                  else score(args.private_key, args.review))
    except (EvalError, ValueError, OSError) as e:
        parser.exit(2, f"Error: {e}\n")
    print(json.dumps(result, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Check recorded Design Frames eval evidence. No Keel, network, or writes."""
import argparse
import base64
import binascii
import hashlib
import json
import math
from pathlib import Path
import struct
import zlib

CASES = {
    "editorial": (1200, 880, "web", "desktop"),
    "dashboard": (1280, 900, "web", "desktop"),
    "service-mobile": (390, 844, "ios", "mobile"),
}
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
PREVIEW_LIMIT = 600 * 1024
MAX_SIDE = 1200
CHECKPOINTS = ("before_full", "before_crop", "after_full", "after_crop")


class EvalError(ValueError):
    pass


def need(ok, message):
    if not ok:
        raise EvalError(message)


def obj(value, label):
    need(isinstance(value, dict), f"{label}: expected an object")
    return value


def seq(value, label):
    need(isinstance(value, list), f"{label}: expected an array")
    return value


def number(value, label):
    need(type(value) in (int, float) and math.isfinite(value), f"{label}: expected a finite number")
    return value


def read_json(path, limit=24 * 1024 * 1024):
    need(path.is_file() and path.stat().st_size <= limit, f"Missing or too large: {path.name}")
    return obj(json.loads(path.read_bytes()), path.name)


def sibling(root, value):
    need(isinstance(value, str) and value, "Expected a relative evidence filename")
    relative = Path(value)
    need(not relative.is_absolute(), "Evidence filenames must be relative")
    path = (root / relative).resolve()
    need(path.is_relative_to(root), "Evidence filename escapes its evidence directory")
    return path


def paeth(a, b, c):
    p = a + b - c
    da, db, dc = abs(p - a), abs(p - b), abs(p - c)
    return a if da <= db and da <= dc else b if db <= dc else c


def inspect_png(blob):
    """Check real decoded samples, independent of PNG metadata/filters/encoding."""
    need(blob.startswith(PNG_MAGIC) and len(blob) <= PREVIEW_LIMIT, "Not a bounded PNG preview")
    pos = len(PNG_MAGIC)
    image_data = bytearray()
    size = None
    ended = False
    while pos < len(blob):
        need(len(blob) - pos >= 12, "Truncated PNG chunk")
        length = struct.unpack_from(">I", blob, pos)[0]
        end = pos + 8 + length
        need(end + 4 <= len(blob), "Truncated PNG payload")
        kind = blob[pos + 4:pos + 8]
        payload = blob[pos + 8:end]
        need(binascii.crc32(kind + payload) == struct.unpack_from(">I", blob, end)[0], "PNG CRC mismatch")
        pos = end + 4
        if kind == b"IHDR":
            need(size is None and end == 29 and length == 13, "Invalid PNG header")
            w, h, bit, color, compress, filt, interlace = struct.unpack(">IIBBBBB", payload)
            need(0 < w <= MAX_SIDE and 0 < h <= MAX_SIDE, "PNG dimensions exceed preview limit")
            need(bit == 8 and color == 6 and (compress, filt, interlace) == (0, 0, 0),
                 "Expected the native renderer's noninterlaced RGBA8 PNG")
            size = w, h
        elif kind == b"IDAT":
            need(size is not None, "PNG image data precedes its header")
            image_data.extend(payload)
        elif kind == b"IEND":
            need(length == 0 and pos == len(blob), "Malformed PNG ending")
            ended = True
            break
    need(size and image_data and ended, "Incomplete PNG")
    w, h = size
    row_bytes = w * 4
    expected = (row_bytes + 1) * h
    try:
        decoder = zlib.decompressobj()
        decoded = decoder.decompress(image_data, expected + 1)
        valid = decoder.eof and not decoder.unused_data and len(decoded) == expected
    except zlib.error as err:
        raise EvalError("PNG pixels did not decompress") from err
    need(valid, "Truncated or oversized PNG scanlines")
    rows = []
    previous = bytearray(row_bytes)
    for y in range(h):
        offset = y * (row_bytes + 1)
        mode = decoded[offset]
        row = bytearray(decoded[offset + 1:offset + 1 + row_bytes])
        need(mode <= 4, "Invalid PNG row filter")
        for i in range(row_bytes) if mode else ():
            a = row[i - 4] if i >= 4 else 0
            b = previous[i]
            c = previous[i - 4] if i >= 4 else 0
            predictor = a if mode == 1 else b if mode == 2 else (a + b) // 2 if mode == 3 else paeth(a, b, c)
            row[i] = (row[i] + predictor) & 255
        # Compare what is visible on white; invisible RGB in transparent pixels
        # must not fake a meaningful before/after signal.
        visible = bytearray(w * 3)
        for x in range(w):
            a = row[x * 4 + 3]
            for k in range(3):
                visible[x * 3 + k] = (row[x * 4 + k] * a + 255 * (255 - a) + 127) // 255
        rows.append(bytes(visible))
        previous = row
    rgb = b"".join(rows)
    first = rgb[:3]
    need(rgb != first * (w * h), "PNG is a blank or solid-color rectangle")
    return size, rgb


def from_provider(part):
    """One captured image part from the outgoing model request, never MCP JSON."""
    part = obj(part, "provider_image")
    kind = part.get("type")
    if kind == "image" and isinstance(part.get("source"), dict):
        source = part["source"]
        need(source.get("type") == "base64" and source.get("media_type") == "image/png",
             "Expected an Anthropic inline PNG source")
        data = source.get("data")
    elif kind in ("image_url", "input_image"):
        url = part.get("image_url")
        url = url.get("url") if isinstance(url, dict) else url
        prefix = "data:image/png;base64,"
        need(isinstance(url, str) and url.startswith(prefix), "Expected an OpenAI inline PNG data URL")
        data = url[len(prefix):]
    else:
        raise EvalError("Missing provider image part (MCP text/base64 alone is not model-visible evidence)")
    need(isinstance(data, str) and len(data) <= ((PREVIEW_LIMIT + 2) // 3) * 4,
         "Missing or oversized provider image bytes")
    try:
        return base64.b64decode(data, validate=True)
    except binascii.Error as err:
        raise EvalError("Provider PNG is not valid base64") from err


def provider_preview(event, root, frame_id, dims, cropped):
    args = obj(event.get("args"), "preview args")
    meta = obj(event.get("result"), "preview result")
    need(args.get("frame_id") == frame_id and obj(meta.get("frame"), "preview frame").get("id") == frame_id,
         "Preview returned the wrong frame")
    need(tuple(meta.get(k) for k in ("width", "height")) == dims, "Preview root dimensions do not match the brief")
    maximum = args.get("max_side", 1024)
    need(type(maximum) == int and 128 <= maximum <= MAX_SIDE, "Invalid requested max_side")
    full = dict(x=0, y=0, width=dims[0], height=dims[1])
    if cropped:
        crop = obj(args.get("crop"), "preview crop")
        need(crop != full and meta.get("crop") == crop, "Requested detail crop does not match returned pixels")
        x, y, w, h = (number(crop.get(k), f"crop {k}") for k in ("x", "y", "width", "height"))
        need(x >= 0 and y >= 0 and w > 0 and h > 0 and x + w <= dims[0] and y + h <= dims[1],
             "Detail crop is clipped or extends outside the frame")
    else:
        need(args.get("crop") is None and meta.get("crop") in (None, full), "The full preview is a crop")
        crop = full
    scale = number(meta.get("render_scale"), "render_scale")
    need(0 < scale <= 1, "Invalid render_scale")
    path = sibling(root, event.get("mcp_png"))
    need(path.is_file() and path.stat().st_size <= PREVIEW_LIMIT, "Missing or oversized MCP preview PNG")
    blob = path.read_bytes()
    need(blob == from_provider(event.get("provider_image")), "The model did not receive these exact MCP PNG bytes")
    (w, h), pixels = inspect_png(blob)
    need((w, h) == (meta.get("image_width"), meta.get("image_height")),
         "Tool metadata does not match actual PNG dimensions")
    need(max(w, h) <= maximum, "Preview exceeds requested max_side")
    need(abs(w - crop["width"] * scale) <= 1.01 and abs(h - crop["height"] * scale) <= 1.01,
         "Decoded PNG size does not agree with crop and scale")
    # For these intentionally modest briefs, validate an image worth reviewing,
    # not a valid tiny thumbnail. The reviewer still checks actual legibility.
    if cropped:
        need(scale >= 0.75 and min(w, h) >= 64, "Detail crop is too small to review")
    else:
        need(max(w, h) >= min(max(dims), 950), "Full image is too small to review")
    return (w, h), pixels, crop, hashlib.sha256(blob).hexdigest()


def board(path):
    value = read_json(path)
    nodes = seq(value.get("nodes"), "board nodes")
    indexed = {}
    for node in nodes:
        node = obj(node, "board layer")
        layer = node.get("id")
        need(type(layer) is int and layer > 0 and layer not in indexed, "Duplicate or invalid layer ID")
        indexed[layer] = node
    for n in nodes:
        visited = {n["id"]}
        parent = n.get("parent")
        while parent is not None:
            need(parent in indexed and parent not in visited, "Isolated board snapshot has broken parent links")
            visited.add(parent)
            parent = indexed[parent].get("parent")
    return nodes, indexed


def subtree(nodes, indexed, frame_id):
    def under(n):
        while n["id"] != frame_id and n.get("parent") is not None:
            n = indexed[n["parent"]]
        return n["id"] == frame_id
    return [n for n in nodes if under(n)]


def visible(node, indexed):
    while True:
        if node.get("hidden") or node.get("appearance", {}).get("opacity") == 0:
            return False
        parent = node.get("parent")
        if parent is None:
            return True
        node = indexed[parent]


def native_layout_signature(node):
    typography = node.get("appearance") or {}
    return (
        node.get("kind"), node.get("parent"), node.get("rect"), node.get("layout"),
        node.get("padding"), node.get("padding_sides"), node.get("gap"),
        node.get("text"), node.get("font_size"),
        typography.get("text_weight"), typography.get("text_align"),
    )


def native_changes(root, record, frame_id, dims):
    paths = obj(record.get("boards"), "board evidence")
    seed, seed_index = board(sibling(root, paths.get("seed")))
    before, before_index = board(sibling(root, paths.get("before")))
    after, after_index = board(sibling(root, paths.get("after")))
    need(seed and frame_id not in seed_index, "The brief must create one new frame on a synthetic guard board")
    sub_before = subtree(before, before_index, frame_id)
    sub_after = subtree(after, after_index, frame_id)
    for index, tree in ((before_index, sub_before), (after_index, sub_after)):
        need(frame_id in index, "The original frame disappeared or was replaced")
        frame = index[frame_id]
        need(frame.get("kind") == "frame" and frame.get("parent") is None and visible(frame, index),
             "Expected one visible top-level design frame")
        rect = obj(frame.get("rect"), "frame rect")
        need((rect.get("w"), rect.get("h")) == dims, "Native frame dimensions do not match the brief")
        kinds = {n.get("kind") for n in tree if n["id"] != frame_id and visible(n, index)}
        need("text" in kinds and bool({"frame", "rect"} & kinds),
             "Expected native editable text and shapes, not a flat screenshot")
    for actual, inner in ((before, sub_before), (after, sub_after)):
        ids = {n["id"] for n in inner}
        need([n for n in actual if n["id"] not in ids] == seed,
             "A layer or ordering outside the one evaluation frame changed")
    kept = {n["id"] for n in sub_before} & {n["id"] for n in sub_after}
    need(len(kept - {frame_id}) > 0, "A cloned/recreated layout is not an edit of the same frame")
    changed = []
    for n in sub_after:
        i = n["id"]
        prior = before_index.get(i)
        if i == frame_id or not visible(n, after_index):
            continue
        if prior is None and (n.get("kind") == "frame" or (n.get("kind") == "text" and str(n.get("text")).strip())):
            changed.append(i)
        elif i in kept and native_layout_signature(prior) != native_layout_signature(n):
            changed.append(i)
    need(changed, "Only paint/rename/metadata changed; the benchmark calls for a material layout or copy edit")
    return changed, after_index[frame_id]


def changed_fraction(before, after):
    need(before[0] == after[0] and before[2] == after[2], "Before/after previews need identical crop and output dimensions")
    old, new = before[1], after[1]
    changed = sum(old[i:i + 3] != new[i:i + 3] for i in range(0, len(old), 3))
    need(changed, "Before and after have identical decoded pixels (re-encoding is not a revision)")
    return round(changed / (len(old) // 3), 6)


def verify(path):
    root = path.resolve().parent
    record = read_json(path)
    name = record.get("case")
    need(record.get("version") == 1 and name in CASES, "Unknown evidence version or case")
    w, h, platform, viewport = CASES[name]
    dims = w, h
    calls = [obj(e, "tool event") for e in seq(record.get("calls"), "tool trace")]
    checkpoints = {}
    bank_ids = set()
    viewed = set()
    stage = "skill"
    frame_id = None
    root_meta = None
    reference = None
    tag_queued = False
    for event in calls:
        tool = event.get("tool")
        args = obj(event.get("args", {}), "tool args")
        result = obj(event.get("result", {}), "tool result")
        if event.get("ok") is not True:
            continue  # Keep failed attempts in the evidence, but count only successes.
        if tool == "skill" and args.get("skill") == "keel-design-frames":
            need(stage == "skill", "Skill must load before search or board operations")
            stage = "research"
        elif tool == "keel-design-bank__design_search":
            need(stage == "research", "Reference search must precede board creation")
            if (args.get("platform"), args.get("viewport")) == (platform, viewport):
                bank_ids.update(i for i in seq(result.get("ids"), "search receipt IDs") if isinstance(i, str))
        elif tool == "keel-design-bank__design_view":
            need(stage == "research", "Reference images must be viewed before board creation")
            key = args.get("id")
            if isinstance(key, str) and key in bank_ids and result.get("image_received") is True:
                viewed.add(key)
        elif tool == "keel-design-frames__frame_create":
            need(stage == "research" and len(viewed) >= 2, "Create only after viewing two matching captured references")
            need((args.get("width"), args.get("height")) == dims, "Create arguments do not match the brief")
            root_meta = obj(result.get("frame"), "created frame")
            frame_id = root_meta.get("id")
            need(type(frame_id) is int and frame_id > 0, "Create did not return a real native frame ID")
            stage = "before"
        elif tool == "keel-design-frames__frame_inspect":
            need(stage in ("before", "edited") and args.get("frame_id") == frame_id,
                 "Inspect must use the created frame")
        elif tool == "keel-design-frames__frame_preview":
            phase = event.get("checkpoint")
            need(stage in ("before", "edited") and args.get("frame_id") == frame_id,
                 "Preview must target the existing evaluation frame before the final tag")
            if phase is None:
                continue  # Additional iteration previews are allowed.
            need(phase in CHECKPOINTS and phase not in checkpoints, "Unknown or duplicate preview checkpoint")
            need(phase.startswith("before") == (stage == "before"), "Checkpoint does not bracket the revision")
            checkpoints[phase] = provider_preview(event, root, frame_id, dims, phase.endswith("crop"))
        elif tool == "keel-design-frames__frame_edit":
            need(stage in ("before", "edited") and {"before_full", "before_crop"} <= checkpoints.keys()
                 and args.get("frame_id") == frame_id, "Edit only after seeing both baseline previews of this frame")
            need(result.get("changed") is not False, "Tool reported no edit")
            need(not ({"after_full", "after_crop"} & checkpoints.keys()),
                 "Retake both final previews after the last edit")
            stage = "edited"
        elif tool == "keel-design-frames__frame_reference":
            need(stage == "edited" and set(CHECKPOINTS) == checkpoints.keys() and args.get("frame_id") == frame_id,
                 "Reference only after the edit and both final previews")
            reference = obj(result.get("frame"), "final reference")
            tag_queued = result.get("tag_queued") is True
            need((tag_queued or result.get("tag_shown") is True) and reference.get("id") == frame_id,
                 "Final reference did not queue this frame's native tag")
            stage = "done"
        elif isinstance(tool, str) and tool.startswith("keel-design-frames__") and tool != "keel-design-frames__frame_list":
            raise EvalError(f"Unexpected Design Frames operation: {tool}")
    need(stage == "done", "Missing the final native frame reference")
    changed, final = native_changes(root, record, frame_id, dims)
    for k in ("x", "y"):
        need(reference.get(k) == final["rect"].get(k) == root_meta.get(k), f"Root frame moved or reference has wrong {k}")
    need(reference.get("name") == final.get("name"), "Final reference name does not match the saved frame")
    parts = seq(record.get("assistant_parts"), "persisted assistant parts")
    tags = [p for p in parts if isinstance(p, dict) and p.get("kind") == "ui"
            and isinstance(p.get("spec"), dict) and p["spec"].get("component") == "design_frame"]
    need(len(tags) == 1, "Saved assistant message does not contain exactly the real frame tag")
    frame = obj(tags[0]["spec"].get("frame"), "persisted frame reference")
    expected_chat = record.get("chat_id")
    board_chat = frame.get("board_chat_id")
    if board_chat is not None:
        need(isinstance(board_chat, str) and bool(board_chat.strip()), "Invalid native tag board scope")
    if expected_chat is not None:
        need(isinstance(expected_chat, str) and bool(expected_chat.strip()) and board_chat == expected_chat,
             "Native tag does not belong to the originating chat board")
    need({k: v for k, v in frame.items() if k != "board_chat_id"} == reference,
         "Saved assistant message does not contain exactly the real frame tag")
    if tag_queued:
        tag_at = parts.index(tags[0])
        need(not any(isinstance(p, dict) and p.get("kind") == "text" for p in parts[tag_at + 1:]),
             "Queued native tag must follow the final assistant prose")
    return {
        "case": name,
        "passed_evidence_gate": True,
        "frame_id": frame_id,
        "captured_reference_count": len(viewed),
        "changed_native_layer_ids": changed,
        "changed_pixels_full_fraction": changed_fraction(checkpoints["before_full"], checkpoints["after_full"]),
        "changed_pixels_crop_fraction": changed_fraction(checkpoints["before_crop"], checkpoints["after_crop"]),
        "provider_png_sha256": {key: value[3] for key, value in checkpoints.items()},
        "visual_rubric_required": True,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path, help="Evidence JSON, with all referenced files beside it")
    args = parser.parse_args()
    try:
        report = verify(args.manifest)
    except (EvalError, OSError, ValueError, TypeError, KeyError) as err:
        parser.exit(1, f"FAIL: {err}\n")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

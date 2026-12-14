"""Deterministic verifier fixtures; never start Keel or read its data directory."""
import base64
import copy
import importlib.util
import json
from pathlib import Path
import struct
import tempfile
import unittest
import zlib


ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("design_frames_eval", ROOT / "scripts/design_frames_eval.py")
eval_frames = importlib.util.module_from_spec(spec)
spec.loader.exec_module(eval_frames)


def png(w, h, changed=False, metadata=False, solid=False, filtered=False):
    def chunk(kind, payload):
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))
    rows = []
    for y in range(h):
        row = bytearray(b"\xef\xee\xe8\xff" * w)
        if not solid and 22 <= y < 52 + (30 if changed else 0):
            row[20 * 4:70 * 4] = b"\x20\x2a\x55\xff" * 50
        if filtered:
            row = bytearray((v - (row[i - 4] if i >= 4 else 0)) % 256 for i, v in enumerate(row))
        rows.append(bytes([int(filtered)]) + row)
    optional = chunk(b"tEXt", b"evidence\x00reencoded") if metadata else b""
    return eval_frames.PNG_MAGIC + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)) \
        + optional + chunk(b"IDAT", zlib.compress(b"".join(rows))) + chunk(b"IEND", b"")


class DesignFramesEvalTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.manifest = self.root / "run.json"
        self.seed = json.loads((ROOT / "scripts/tests/fixtures/design-frames-guard-board.json").read_text())
        self.before = copy.deepcopy(self.seed)
        self.reference = dict(id=10, name="Pickup reschedule", x=1000.0, y=30.0)
        self.dims = 390, 844
        self.before["nodes"] += [
            dict(id=10, parent=None, kind="frame", name=self.reference["name"],
                 rect=dict(x=1000, y=30, w=390, h=844)),
            dict(id=11, parent=10, kind="text", text="Choose a pickup time",
                 rect=dict(x=20, y=22, w=240, h=30), font_size=18),
            dict(id=12, parent=10, kind="rect", rect=dict(x=20, y=600, w=350, h=50)),
        ]
        self.before["next_id"] = 13
        self.after = copy.deepcopy(self.before)
        self.after["nodes"][-2]["rect"]["h"] = 60
        self.after["nodes"][-2]["text"] = "Choose a new pickup time"
        evidence = []

        def call(tool, args, result=None, **extra):
            evidence.append(dict(tool=tool, args=args, result=result or {}, ok=True, **extra))

        def preview(phase, changed=False, cropped=False):
            w, h = (350, 280) if cropped else self.dims
            crop = dict(x=0, y=0, width=w, height=h)
            args = dict(frame_id=10, max_side=1200, **({"crop": crop} if cropped else {}))
            image = png(w, h, changed=changed)
            (self.root / f"{phase}.png").write_bytes(image)
            data = base64.b64encode(image).decode("ascii")
            part = dict(type="input_image", image_url=f"data:image/png;base64,{data}") if cropped else dict(
                type="image", source=dict(type="base64", media_type="image/png", data=data))
            call("keel-design-frames__frame_preview", args,
                 dict(frame=self.reference, width=390, height=844, crop=crop,
                      image_width=w, image_height=h, render_scale=1),
                 checkpoint=phase, mcp_png=f"{phase}.png", provider_image=part)

        call("skill", {"skill": "keel-design-frames"})
        call("keel-design-bank__design_search", {"platform": "ios", "viewport": "mobile"}, {"ids": ["a", "b"]})
        call("keel-design-bank__design_view", {"id": "a"}, {"image_received": True})
        call("keel-design-bank__design_view", {"id": "b"}, {"image_received": True})
        call("keel-design-frames__frame_create", {"width": 390, "height": 844}, {"frame": self.reference})
        call("keel-design-frames__frame_inspect", {"frame_id": 10})
        preview("before_full")
        preview("before_crop", cropped=True)
        call("keel-design-frames__frame_edit", {"frame_id": 10}, {"changed": True})
        preview("after_full", changed=True)
        preview("after_crop", changed=True, cropped=True)
        call("keel-design-frames__frame_reference", {"frame_id": 10}, {"frame": self.reference, "tag_queued": True})
        self.record = dict(
            version=1, case="service-mobile", calls=evidence,
            boards=dict(seed="seed.json", before="before.json", after="after.json"),
            assistant_parts=[dict(kind="text",body="The final mobile frame is ready."),
                             dict(kind="ui", spec=dict(component="design_frame", frame=self.reference))],
        )

    def verify(self):
        for name, doc in (("seed", self.seed), ("before", self.before), ("after", self.after)):
            (self.root / f"{name}.json").write_text(json.dumps(doc))
        self.manifest.write_text(json.dumps(self.record))
        return eval_frames.verify(self.manifest)

    def test_accepts_isolated_native_edit_with_real_provider_pngs(self):
        result = self.verify()
        self.assertEqual(result["changed_native_layer_ids"], [11])
        self.assertGreater(result["changed_pixels_crop_fraction"], 0)
        self.assertTrue(result["visual_rubric_required"])

    def test_rejects_mcp_image_as_model_visibility_or_unmatched_provider_bytes(self):
        shot = self.record["calls"][6]
        image = shot["provider_image"]["source"]["data"]
        shot["provider_image"] = dict(type="image", mimeType="image/png", data=image)
        with self.assertRaisesRegex(eval_frames.EvalError, "provider image part"):
            self.verify()
        unrelated = base64.b64encode(png(390, 844, changed=True)).decode("ascii")
        shot["provider_image"] = dict(type="input_image", image_url=f"data:image/png;base64,{unrelated}")
        with self.assertRaisesRegex(eval_frames.EvalError, "exact MCP PNG"):
            self.verify()

    def test_queue_acknowledgement_does_not_count_without_a_tag_after_prose(self):
        self.record["assistant_parts"].reverse()
        with self.assertRaisesRegex(eval_frames.EvalError, "follow the final assistant prose"):
            self.verify()

    def test_accepts_legacy_reference_result_with_a_persisted_tag(self):
        result = self.record["calls"][-1]["result"]
        del result["tag_queued"]
        result["tag_shown"] = True
        self.assertEqual(self.verify()["frame_id"], 10)

    def test_native_tag_is_scoped_to_the_originating_chat_when_recorded(self):
        tag = self.record["assistant_parts"][-1]["spec"]
        self.record["chat_id"] = "first-chat"
        tag["frame"] = dict(self.reference, board_chat_id="first-chat")
        self.assertEqual(self.verify()["frame_id"], 10)
        tag["frame"]["board_chat_id"] = "second-chat"
        with self.assertRaisesRegex(eval_frames.EvalError, "originating chat board"):
            self.verify()
        del tag["frame"]["board_chat_id"]
        with self.assertRaisesRegex(eval_frames.EvalError, "originating chat board"):
            self.verify()

    def test_rejects_reference_before_visual_revision(self):
        events = self.record["calls"]
        events.insert(8, events.pop())
        with self.assertRaisesRegex(eval_frames.EvalError, "Reference only after"):
            self.verify()

    def test_rejects_unrelated_board_mutation_and_cosmetic_only_edits(self):
        self.after["nodes"][0]["fill"] = 0
        with self.assertRaisesRegex(eval_frames.EvalError, "outside"):
            self.verify()
        self.after = copy.deepcopy(self.before)
        self.after["nodes"][-1]["fill"] = 17
        with self.assertRaisesRegex(eval_frames.EvalError, "Only paint"):
            self.verify()

    def test_rejects_stale_after_preview_and_missing_native_tag(self):
        other = self.record["calls"][9]
        old = self.record["calls"][6]
        other["mcp_png"] = old["mcp_png"]
        other["provider_image"] = old["provider_image"]
        with self.assertRaisesRegex(eval_frames.EvalError, "identical decoded pixels"):
            self.verify()
        self.record["assistant_parts"] = [dict(kind="text", body=str(self.reference))]
        with self.assertRaisesRegex(eval_frames.EvalError, "real frame tag"):
            self.verify()

    def test_png_validator_checks_decoding_not_container_bytes(self):
        before = png(120, 90)
        after = png(120, 90, metadata=True, filtered=True)
        self.assertNotEqual(before, after)
        self.assertEqual(eval_frames.inspect_png(before), eval_frames.inspect_png(after))
        with self.assertRaisesRegex(eval_frames.EvalError, "blank"):
            eval_frames.inspect_png(png(120, 90, solid=True))
        invalid = bytearray(before)
        invalid[40] ^= 1
        with self.assertRaisesRegex(eval_frames.EvalError, "CRC"):
            eval_frames.inspect_png(bytes(invalid))


if __name__ == "__main__":
    unittest.main()

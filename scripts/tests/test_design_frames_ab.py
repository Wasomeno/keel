"""Synthetic visual-review packets: no app, provider, or profile fixtures."""
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
import zlib


SCRIPTS = Path(__file__).resolve().parents[1]
with patch.object(sys, "path", [str(SCRIPTS), *sys.path]):
    spec = importlib.util.spec_from_file_location("design_frames_ab", SCRIPTS / "design_frames_ab.py")
    ab = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(ab)


def png(w, h, rgb, chunk_type=b"tEXt"):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    row = b"\0" + (rgb + b"\xff") * (w - 1) + b"\x00\x00\x00\xff"
    return (ab.PNG_MAGIC + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
            + chunk(chunk_type, b"creator\x00private-version")
            + chunk(b"IDAT", zlib.compress(row * h)) + chunk(b"IEND", b""))


class BlindPairTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.manifest = self.root / "input.json"
        self.packet = self.root / "packet"
        self.key = self.root / "private.json"
        self.data = {"case": "service-mobile", "brief": "Choose a pickup slot.",
                     "crop": dict(x=2, y=40, width=100, height=100),
                     "variants": {}}
        for tag, shade in (("A", b"\x10\x00\x00"), ("B", b"\x20\x00\x00")):
            self.data["variants"][tag] = {"full": f"private-{tag}-full.png",
                                          "crop": f"private-{tag}-crop.png"}
            (self.root / f"private-{tag}-full.png").write_bytes(png(390, 844, shade))
            (self.root / f"private-{tag}-crop.png").write_bytes(png(100, 100, shade))
        self.write_manifest()

    def write_manifest(self):
        self.manifest.write_text(json.dumps(self.data), encoding="utf-8")

    def prepare(self):
        with patch.object(ab.secrets, "randbelow", return_value=1):
            return ab.blind(self.manifest, self.packet, self.key)

    def make_reviews(self, preferences, vetoes=()):
        prepared = self.prepare()
        paths = []
        for idx, preference in enumerate(preferences):
            # B is left; A never receives a critical flag.
            grades = {
                side: {"dimensions": {dim: 2 if side == "left" or i < 3 else 1
                                      for i, dim in enumerate(ab.DIMENSIONS)},
                       "critical": ["wrong_primary_task_or_fact"]
                       if idx in vetoes and side == "left" else []}
                for side in ab.SIDES
            }
            path = self.root / f"review-{idx}.json"
            review = dict(pair_id=prepared["pair_id"], packet_sha256=prepared["packet_sha256"],
                          reviewer=f"judge-{idx}", preference=preference, grades=grades)
            path.write_text(json.dumps(review), encoding="utf-8")
            paths.append(path)
        return paths

    def test_packet_uses_neutral_names_and_strips_ancillary_chunks(self):
        obj = self.prepare()
        expected = {"packet.json", "review-template.json",
                    "left-full.png", "right-full.png", "left-crop.png", "right-crop.png"}
        self.assertEqual({p.name for p in self.packet.iterdir()}, expected)
        self.assertEqual(self.key.stat().st_mode & 0o777, 0o600)
        self.assertEqual(json.loads(self.key.read_bytes())["mapping"], {"left": "B", "right": "A"})
        metadata = (self.packet / "packet.json").read_bytes()
        self.assertNotIn(b"private-", metadata)
        self.assertNotIn(b"mapping", metadata)
        self.assertEqual(hashlib.sha256(metadata).hexdigest(), obj["packet_sha256"])
        template = json.loads((self.packet / "review-template.json").read_bytes())
        self.assertEqual(template["packet_sha256"], obj["packet_sha256"])
        self.assertEqual(template["pair_id"], obj["pair_id"])
        self.assertNotIn("mapping", template)
        self.assertTrue(all(value is None for value in template["grades"]["left"]["dimensions"].values()))
        clean = (self.packet / "left-full.png").read_bytes()
        self.assertNotIn(b"private-version", clean)
        self.assertEqual(ab.inspect_png(clean), ab.inspect_png((self.root / "private-B-full.png").read_bytes()))

    def test_mismatched_image_geometry_fails_before_creating_outputs(self):
        (self.root / "private-B-crop.png").write_bytes(png(99, 100, b"\x11\x00\x00"))
        with self.assertRaisesRegex(ab.EvalError, "dimensions differ"):
            self.prepare()
        self.assertFalse(self.packet.exists())
        self.assertFalse(self.key.exists())

    def test_pilot_cases_and_malformed_crop_are_checked(self):
        self.assertEqual(ab.CASES["wayfinding"][:2], (720, 1040))
        self.assertEqual(ab.CASES["operations-handoff"][:2], (1280, 820))
        self.assertEqual(ab.CASES["mobile-commitment"][:2], (390, 844))
        self.data["case"] = "mobile-commitment"
        self.data["crop"]["x"] = True
        self.write_manifest()
        with self.assertRaisesRegex(ab.EvalError, "must be integers"):
            self.prepare()
        self.data["crop"]["x"] = 2
        self.write_manifest()
        self.assertEqual(self.prepare()["scope"], "visual-only")

    def test_traversal_and_private_mapping_in_packet_fail(self):
        with self.assertRaisesRegex(ab.EvalError, "outside"):
            ab.blind(self.manifest, self.packet, self.packet / "private.json")
        self.data["variants"]["B"]["full"] = "../outside.png"
        self.write_manifest()
        with self.assertRaisesRegex(ab.EvalError, "escapes"):
            self.prepare()

    def test_animated_and_unknown_critical_pngs_fail(self):
        for chunk_type in (b"acTL", b"PLTE"):
            with self.subTest(chunk_type=chunk_type), self.assertRaises(ab.EvalError):
                (self.root / "private-A-crop.png").write_bytes(png(100, 100, b"\x13\x00\x00", chunk_type))
                self.prepare()

    def test_majority_win_and_paired_median(self):
        report = ab.score(self.key, self.make_reviews(["left", "left", "tie"]))
        self.assertEqual(report["verdict"], "B")
        self.assertEqual(report["median_scores"], {"A": 8, "B": 10})
        self.assertEqual(report["median_paired_b_minus_a"], 2)
        self.assertEqual(report["median_dimensions"]["B"]["first_read"], 2)
        self.assertEqual(report["eligible_votes"]["tie"], 1)

    def test_vetoed_votes_never_count_as_wins(self):
        report = ab.score(self.key, self.make_reviews(["left", "left", "right"], (0, 1)))
        self.assertEqual(report["verdict"], "neither")
        self.assertEqual(report["raw_votes"]["B"], 2)
        self.assertEqual(report["eligible_votes"]["B"], 0)
        self.assertEqual(report["critical_flag_counts"]["B"], {"wrong_primary_task_or_fact": 2})

    def test_tie_no_majority_keeps_all_votes(self):
        report = ab.score(self.key, self.make_reviews(["left", "right", "neither"]))
        self.assertEqual(report["verdict"], "tie")
        self.assertEqual(report["eligible_votes"], dict(A=1, B=1, tie=0, neither=1))

    def test_duplicate_reviewer_bound_packet_and_boolean_grades_fail(self):
        reviews = self.make_reviews(["left", "left", "right"])
        with self.assertRaisesRegex(ab.EvalError, "distinct"):
            ab.score(self.key, [reviews[0], reviews[0], reviews[1]])
        review = json.loads(reviews[0].read_bytes())
        good = reviews[0].read_text(encoding="utf-8")
        with self.subTest("packet"):
            review["packet_sha256"] = "0" * 64
            reviews[0].write_text(json.dumps(review), encoding="utf-8")
            with self.assertRaisesRegex(ab.EvalError, "different packet"):
                ab.score(self.key, reviews)
        with self.subTest("boolean"):
            review = json.loads(good)
            review["grades"]["left"]["dimensions"]["first_read"] = True
            reviews[0].write_text(json.dumps(review), encoding="utf-8")
            with self.assertRaisesRegex(ab.EvalError, "must be integers"):
                ab.score(self.key, reviews)


if __name__ == "__main__":
    unittest.main()

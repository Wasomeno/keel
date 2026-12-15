import json
import hashlib
import subprocess
import sys
import tempfile
import unittest
import warnings
import zipfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
INSPECTOR = ROOT / "prompts/skills/keel-docx/scripts/inspect.py"
W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
R = "http://schemas.openxmlformats.org/package/2006/relationships"
CONTENT_TYPES = b'<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>'


def xml(body, namespace=W):
    return f'<w:document xmlns:w="{namespace}">{body}</w:document>'.encode()


class DocxInspectorTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name) / "private document.docx"

    def archive(self, entries):
        with zipfile.ZipFile(self.path, "w", zipfile.ZIP_DEFLATED) as archive:
            for name, data in entries:
                archive.writestr(name, data)

    def run_inspector(self):
        return subprocess.run(
            [sys.executable, "-B", str(INSPECTOR), str(self.path)],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_reports_structures_without_disclosing_document_content(self):
        body = """
        <w:body>
          <w:p>
            <w:r><w:t>PRIVATE_BODY</w:t></w:r>
            <w:ins w:id="1"><w:r><w:t>PRIVATE_INSERTION</w:t></w:r></w:ins>
            <w:del w:id="2"><w:r><w:delText>PRIVATE_DELETION</w:delText></w:r></w:del>
            <w:moveFrom/><w:moveTo/><w:pPrChange/>
            <w:commentReference w:id="3"/><w:footnoteReference w:id="4"/>
            <w:endnoteReference w:id="5"/><w:hyperlink/>
            <w:r><w:fldChar w:fldCharType="begin"/><w:instrText>PRIVATE_FIELD</w:instrText></w:r>
            <w:fldSimple w:instr="PRIVATE_FIELD"/><w:drawing/><w:object/>
            <w:altChunk/><w:sdt/><w:txbxContent/>
          </w:p>
          <w:tbl><w:tr><w:tc><w:p><w:r><w:t>PRIVATE_CELL</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
        </w:body>
        """
        self.archive([
            ("[Content_Types].xml", CONTENT_TYPES),
            ("word/document.xml", xml(body)),
            ("word/comments.xml", f'<w:comments xmlns:w="{W}"><w:comment><w:p><w:r><w:t>PRIVATE_COMMENT</w:t></w:r></w:p></w:comment></w:comments>'.encode()),
            ("word/footnotes.xml", f'<w:footnotes xmlns:w="{W}"><w:footnote w:id="4"><w:p><w:r><w:t>PRIVATE_NOTE</w:t></w:r></w:p></w:footnote></w:footnotes>'.encode()),
            ("word/endnotes.xml", f'<w:endnotes xmlns:w="{W}"/>'.encode()),
            ("word/header1.xml", f'<w:hdr xmlns:w="{W}"><w:p/></w:hdr>'.encode()),
            ("word/footer1.xml", f'<w:ftr xmlns:w="{W}"><w:p/></w:ftr>'.encode()),
            ("word/numbering.xml", f'<w:numbering xmlns:w="{W}"/>'.encode()),
            ("word/settings.xml", f'<w:settings xmlns:w="{W}"><w:documentProtection/><w:writeProtection/></w:settings>'.encode()),
            ("word/vbaProject.bin", b"PRIVATE_MACRO"),
            ("word/embeddings/private-object.bin", b"PRIVATE_OBJECT"),
            ("_xmlsignatures/sig1.xml", b"PRIVATE_SIGNATURE"),
            ("word/_rels/document.xml.rels", f'<Relationships xmlns="{R}"><Relationship TargetMode="External" Target="https://private.example/path"/></Relationships>'.encode()),
        ])
        result = self.run_inspector()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")
        for secret in ("PRIVATE_", "private.example", "private-object", str(self.path)):
            self.assertNotIn(secret, result.stdout)
        report = json.loads(result.stdout)
        counts = report["counts"]
        for name in (
            "insertions", "deletions", "moves_from", "moves_to", "formatting_changes",
            "comments", "comment_references", "footnote_references", "endnote_references",
            "hyperlinks", "complex_fields", "simple_fields", "field_instruction_fragments",
            "drawings", "embedded_object_references", "alternative_content_chunks",
            "content_controls", "text_boxes", "tables", "external_relationships",
            "document_protection_settings", "write_protection_settings",
        ):
            self.assertEqual(counts[name], 1, name)
        self.assertEqual(counts["paragraphs"], 6)
        self.assertEqual(report["parts"], {
            "headers": 1, "footers": 1, "footnotes": True, "endnotes": True,
            "comments": True, "numbering": True, "embedded_files": 1, "macro_project": True,
            "digital_signatures": True,
        })
        self.assertIn("does not extract text", report["limitations"])

    def test_reads_strict_wordprocessing_namespace(self):
        self.path = self.path.with_suffix(".dotx")
        strict = "http://purl.oclc.org/ooxml/wordprocessingml/main"
        self.archive([
            ("[Content_Types].xml", CONTENT_TYPES),
            ("word/document.xml", xml("<w:body><w:p><w:ins/></w:p></w:body>", strict)),
        ])
        result = self.run_inspector()
        self.assertEqual(result.returncode, 0, result.stderr)
        counts = json.loads(result.stdout)["counts"]
        self.assertEqual(counts["paragraphs"], 1)
        self.assertEqual(counts["insertions"], 1)

    def test_detects_features_in_a_python_docx_document(self):
        try:
            from docx import Document
            from docx.oxml import OxmlElement
            from docx.oxml.ns import qn
        except ImportError:
            self.skipTest("python-docx is not installed in this interpreter")
        document = Document()
        document.add_heading("PRIVATE_HEADING", level=1)
        paragraph = document.add_paragraph("PRIVATE_PARAGRAPH")
        if hasattr(document, "add_comment"):
            document.add_comment(paragraph.runs[0], "PRIVATE_COMMENT", author="Tester")
        inserted = OxmlElement("w:ins")
        inserted.set(qn("w:id"), "1")
        inserted.set(qn("w:author"), "Tester")
        run = OxmlElement("w:r")
        text = OxmlElement("w:t")
        text.text = "PRIVATE_INSERTION"
        run.append(text)
        inserted.append(run)
        paragraph._p.append(inserted)
        document.add_table(rows=1, cols=1).cell(0, 0).text = "PRIVATE_TABLE"
        document.sections[0].header.paragraphs[0].text = "PRIVATE_HEADER"
        document.save(self.path)
        before = hashlib.sha256(self.path.read_bytes()).digest()
        result = self.run_inspector()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("PRIVATE_", result.stdout)
        report = json.loads(result.stdout)
        self.assertEqual(report["counts"]["insertions"], 1)
        self.assertEqual(report["counts"]["tables"], 1)
        if hasattr(document, "add_comment"):
            self.assertEqual(report["counts"]["comments"], 1)
            self.assertEqual(report["counts"]["comment_references"], 1)
        self.assertEqual(report["parts"]["headers"], 1)
        self.assertGreaterEqual(report["counts"]["paragraphs"], 4)
        self.assertEqual(hashlib.sha256(self.path.read_bytes()).digest(), before)

    def test_rejects_invalid_packages_without_echoing_content_or_path(self):
        cases = [
            [("[Content_Types].xml", CONTENT_TYPES)],
            [("[Content_Types].xml", CONTENT_TYPES), ("word/document.xml", b"<broken")],
            [("[Content_Types].xml", CONTENT_TYPES), ("word/document.xml", b'<!DOCTYPE w:document [<!ENTITY x "PRIVATE_ENTITY">]><w:document xmlns:w="urn:test">&x;</w:document>')],
            [("[Content_Types].xml", CONTENT_TYPES), ("word/document.xml", '<!DOCTYPE root [<!ENTITY x "PRIVATE_ENTITY">]><root>&x;</root>'.encode("utf-16"))],
            [("[Content_Types].xml", CONTENT_TYPES), ("word/document.xml", xml("<w:body/>")), ("../private.xml", b"")],
        ]
        for entries in cases:
            with self.subTest(entries=len(entries), body=entries[-1][0]):
                self.archive(entries)
                result = self.run_inspector()
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertIn("Cannot inspect document:", result.stderr)
                self.assertNotIn("PRIVATE_", result.stderr)
                self.assertNotIn(str(self.path), result.stderr)

        self.path.write_bytes(b"not a zip")
        result = self.run_inspector()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")

    def test_rejects_invalid_manifest_and_document_roots(self):
        cases = [
            (b"<Types", xml("<w:body/>")),
            (b'<!DOCTYPE Types [<!ENTITY private "PRIVATE_ENTITY">]><Types/>', xml("<w:body/>")),
            (b"<Types/>", xml("<w:body/>")),
            (b'<Wrong xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>', xml("<w:body/>")),
            (CONTENT_TYPES, b"<not_a_word_document/>"),
            (CONTENT_TYPES, f'<w:body xmlns:w="{W}"/>'.encode()),
            (CONTENT_TYPES, b'<w:document xmlns:w="urn:unsupported"/>'),
        ]
        for manifest, document in cases:
            with self.subTest(manifest=manifest, document=document):
                self.archive([
                    ("[Content_Types].xml", manifest),
                    ("word/document.xml", document),
                ])
                result = self.run_inspector()
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertIn("Cannot inspect document:", result.stderr)
                self.assertNotIn(str(self.path), result.stderr)
                self.assertNotIn("PRIVATE_ENTITY", result.stderr)

    def test_rejects_duplicate_package_entries(self):
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", UserWarning)
            self.archive([
                ("[Content_Types].xml", CONTENT_TYPES),
                ("word/document.xml", xml("<w:body/>")),
                ("word/document.xml", xml("<w:body/>")),
            ])
        result = self.run_inspector()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_rejects_encrypted_entries(self):
        self.archive([("[Content_Types].xml", CONTENT_TYPES), ("word/document.xml", xml("<w:body/>"))])
        data = bytearray(self.path.read_bytes())
        central = data.index(b"PK\x01\x02")
        data[central + 8] |= 1
        self.path.write_bytes(data)
        result = self.run_inspector()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("encrypted", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_rejects_oversized_xml_and_too_many_entries(self):
        base = [("[Content_Types].xml", CONTENT_TYPES), ("word/document.xml", xml("<w:body/>"))]
        size = 32 * 1024 * 1024
        exact = b"<root>" + b" " * (size - len(b"<root></root>")) + b"</root>"
        self.archive(base + [("word/large.xml", exact)])
        result = self.run_inspector()
        self.assertEqual(result.returncode, 0, result.stderr)

        self.archive(base + [("word/large.xml", b" " * (32 * 1024 * 1024 + 1))])
        result = self.run_inspector()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("size limit", result.stderr)

        manifest_start = b'<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        manifest_end = b"</Types>"
        manifest = manifest_start + b" " * (size - len(manifest_start) - len(manifest_end)) + manifest_end
        self.archive([("[Content_Types].xml", manifest), ("word/document.xml", xml("<w:body/>"))])
        result = self.run_inspector()
        self.assertEqual(result.returncode, 0, result.stderr)

        self.archive([("[Content_Types].xml", manifest + b" "), ("word/document.xml", xml("<w:body/>"))])
        result = self.run_inspector()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("size limit", result.stderr)

        self.archive(base + [(f"other/{index}", b"") for index in range(9_998)])
        result = self.run_inspector()
        self.assertEqual(result.returncode, 0, result.stderr)

        self.archive(base + [(f"other/{index}", b"") for index in range(9_999)])
        result = self.run_inspector()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("too many", result.stderr)

    def test_rejects_aggregate_xml_over_budget(self):
        document = xml("<w:body/>")
        base = [("[Content_Types].xml", CONTENT_TYPES), ("word/document.xml", document)]
        size = 32 * 1024 * 1024
        large = b"<root>" + b" " * (size - len(b"<root></root>")) + b"</root>"
        last = b"<root>" + b" " * (size - len(document) - len(CONTENT_TYPES) - len(b"<root></root>")) + b"</root>"
        self.archive(base + [(f"word/part{index}.xml", large) for index in range(3)] + [("word/part3.xml", last)])
        result = self.run_inspector()
        self.assertEqual(result.returncode, 0, result.stderr)

        self.archive(base + [(f"word/part{index}.xml", large) for index in range(4)])
        result = self.run_inspector()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("size limit", result.stderr)
        self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()

#!/usr/bin/env python3
"""Report DOCX structure without emitting document text or fetching links."""

import argparse
import json
import sys
import zipfile
import zlib
from collections import Counter
from pathlib import PurePosixPath
from xml.parsers import expat


WORD_NAMESPACES = {
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://purl.oclc.org/ooxml/wordprocessingml/main",
}
REL_NAMESPACES = {
    "http://schemas.openxmlformats.org/package/2006/relationships",
    "http://purl.oclc.org/ooxml/package/relationships",
}
CONTENT_TYPES_NAMESPACE = "http://schemas.openxmlformats.org/package/2006/content-types"
MAX_ENTRIES = 10_000
MAX_PART_BYTES = 32 * 1024 * 1024
MAX_XML_BYTES = 128 * 1024 * 1024
CHUNK_BYTES = 64 * 1024

WORD_ELEMENTS = {
    "p": "paragraphs",
    "tbl": "tables",
    "hyperlink": "hyperlinks",
    "ins": "insertions",
    "del": "deletions",
    "moveFrom": "moves_from",
    "moveTo": "moves_to",
    "rPrChange": "formatting_changes",
    "pPrChange": "formatting_changes",
    "tblPrChange": "formatting_changes",
    "trPrChange": "formatting_changes",
    "tcPrChange": "formatting_changes",
    "sectPrChange": "formatting_changes",
    "numPrChange": "formatting_changes",
    "cellIns": "cell_insertions",
    "cellDel": "cell_deletions",
    "comment": "comments",
    "commentReference": "comment_references",
    "footnoteReference": "footnote_references",
    "endnoteReference": "endnote_references",
    "fldSimple": "simple_fields",
    "instrText": "field_instruction_fragments",
    "drawing": "drawings",
    "pict": "legacy_pictures",
    "object": "embedded_object_references",
    "altChunk": "alternative_content_chunks",
    "sdt": "content_controls",
    "txbxContent": "text_boxes",
    "documentProtection": "document_protection_settings",
    "writeProtection": "write_protection_settings",
}


class InspectionError(Exception):
    pass


def _reject_dtd(*_args):
    raise InspectionError("XML document types and entity declarations are not supported")


def _scan_xml(archive, entry, counts, consumed):
    parser = expat.ParserCreate(namespace_separator="|")
    parser.StartDoctypeDeclHandler = _reject_dtd
    parser.EntityDeclHandler = _reject_dtd
    parser.ExternalEntityRefHandler = _reject_dtd
    parser.SetParamEntityParsing(expat.XML_PARAM_ENTITY_PARSING_NEVER)

    root_seen = False

    def start(name, attributes):
        nonlocal root_seen
        namespace, separator, local = name.rpartition("|")
        if not root_seen:
            root_seen = True
            if (
                entry.filename == "[Content_Types].xml"
                and (namespace != CONTENT_TYPES_NAMESPACE or local != "Types")
            ) or (
                entry.filename == "word/document.xml"
                and (namespace not in WORD_NAMESPACES or local != "document")
            ):
                raise InspectionError("the document package has an unsupported XML root")
        if not separator:
            return
        if namespace in WORD_NAMESPACES:
            if local in WORD_ELEMENTS:
                counts[WORD_ELEMENTS[local]] += 1
            elif local == "fldChar":
                if attributes.get(namespace + "|fldCharType") == "begin":
                    counts["complex_fields"] += 1
        elif namespace in REL_NAMESPACES and local == "Relationship":
            if attributes.get("TargetMode", "").lower() == "external":
                counts["external_relationships"] += 1

    parser.StartElementHandler = start
    part_bytes = 0
    try:
        with archive.open(entry) as source:
            while chunk := source.read(CHUNK_BYTES):
                part_bytes += len(chunk)
                consumed[0] += len(chunk)
                if part_bytes > MAX_PART_BYTES or consumed[0] > MAX_XML_BYTES:
                    raise InspectionError("XML content exceeds the inspection size limit")
                parser.Parse(chunk, False)
            parser.Parse(b"", True)
    except expat.ExpatError as exc:
        raise InspectionError("a document XML part is malformed") from exc


def inspect(path):
    counts = Counter({key: 0 for key in WORD_ELEMENTS.values()})
    counts.update(complex_fields=0, external_relationships=0)
    try:
        with zipfile.ZipFile(path) as archive:
            entries = archive.infolist()
            if len(entries) > MAX_ENTRIES:
                raise InspectionError("the document contains too many package entries")
            names = [entry.filename for entry in entries]
            if len(names) != len(set(names)):
                raise InspectionError("the document contains duplicate package entries")
            if any(
                name.startswith("/") or "\\" in name or ".." in PurePosixPath(name).parts
                for name in names
            ):
                raise InspectionError("the document contains unsafe package entry names")
            if "word/document.xml" not in names or "[Content_Types].xml" not in names:
                raise InspectionError("this is not a supported Word OOXML package")
            if any(entry.flag_bits & 1 for entry in entries):
                raise InspectionError("encrypted package entries are not supported")

            parts = {
                "headers": sum(name.startswith("word/header") and name.endswith(".xml") for name in names),
                "footers": sum(name.startswith("word/footer") and name.endswith(".xml") for name in names),
                "footnotes": "word/footnotes.xml" in names,
                "endnotes": "word/endnotes.xml" in names,
                "comments": "word/comments.xml" in names,
                "numbering": "word/numbering.xml" in names,
                "embedded_files": sum(
                    name.startswith("word/embeddings/") and not name.endswith("/")
                    for name in names
                ),
                "macro_project": any(name.lower().endswith("/vbaproject.bin") for name in names),
                "digital_signatures": any(name.startswith("_xmlsignatures/") for name in names),
            }
            selected = [
                entry for entry in entries
                if entry.filename == "[Content_Types].xml"
                or (entry.filename.startswith("word/") and entry.filename.endswith(".xml"))
                or entry.filename.endswith(".rels")
            ]
            if any(entry.file_size > MAX_PART_BYTES for entry in selected):
                raise InspectionError("a document XML part exceeds the inspection size limit")
            if sum(entry.file_size for entry in selected) > MAX_XML_BYTES:
                raise InspectionError("XML content exceeds the inspection size limit")
            consumed = [0]
            for entry in selected:
                _scan_xml(archive, entry, counts, consumed)
    except (OSError, zipfile.BadZipFile, EOFError, RuntimeError, NotImplementedError, zlib.error) as exc:
        raise InspectionError("the document package could not be read") from exc

    return {
        "parts": parts,
        "counts": dict(sorted(counts.items())),
        "scope": "Counts cover scanned Word XML and package relationships, not rendered pages.",
        "limitations": (
            "This inventory does not extract text, verify document validity, "
            "detect every feature, or prove that an edit preserves the document."
        ),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("document", help="local DOCX, DOTX, or DOCM file")
    args = parser.parse_args()
    try:
        report = inspect(args.document)
    except InspectionError as exc:
        print(f"Cannot inspect document: {exc}", file=sys.stderr)
        return 1
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())

---
name: keel-pptx-edit
description: Use when editing an existing PowerPoint (PPTX) deck with format-preserving updates to slides, tables, charts, or notes. Not for creating new decks.
metadata:
  author: Keel
  tags:
    - pptx
    - powerpoint
    - editing
    - documents
---

# Edit an existing presentation

## Purpose

Apply focused, format-preserving edits to an existing PowerPoint (`.pptx`) deck while keeping its theme, slide masters, layouts, fonts, transitions, animations, hidden slides, and speaker notes intact unless the request explicitly changes them.

## Prerequisites

- Local Python environment with `python-pptx` (preferred over unzipping and rewriting OOXML by hand).
- Local renderer for visual inspection: LibreOffice (`soffice`) and `pdftoppm` (Poppler) to verify changed and adjacent slides.
- All processing stays on this machine. Do not upload the deck or its extracted content to a remote service.
- Do not install a package, renderer, or font without the user's permission; if a required tool is missing, name it and ask.

## Instructions

1. **Map slides before editing.** Identify slides by their 1-based position and current title before changing anything. Confirm the mapping when the deck has hidden slides, sections, or repeated titles.
2. **Work on a copy.** Keep the source file intact and write to a new output path unless the user explicitly asks to replace the original.
3. **Make minimal, format-preserving edits.** Use a package-aware local editor such as `python-pptx`. Update the smallest shape or text run that owns the target content so surrounding styles survive. Keep tables, charts, and SmartArt as native objects whenever supported; if an object must be rebuilt or replaced, note it explicitly.
4. **Preserve deck structure.** Reuse an existing slide layout when adding a slide. When reordering slides, record the old-to-new slide numbers in your handoff so the user can trace every change. Put speaker-note updates in the notes pane, not in a body placeholder.
5. **Reopen and validate.** Reopen the saved deck to verify slide count, slide order, hidden slides, and notes. Render every changed slide—and any slide whose layout may have shifted—to PNG and inspect for text overflow, broken cropping, chart framing issues, or missing glyphs. A text dump alone does not prove a slide still looks right.
6. **Handle errors and report gaps.** If a requested edit cannot be made cleanly without corrupting an unsupported object (such as SmartArt or complex animations), stop or isolate the change, deliver the edited deck path, and flag any formatting you could not preserve or visual check you could not perform.

## Examples

Update a specific run on a target slide without stripping paragraph or run formatting, and save to a new file:

```python
from pptx import Presentation

prs = Presentation("input.pptx")
slide = prs.slides[1]  # 1-based slide 2
for shape in slide.shapes:
    if shape.has_text_frame:
        for para in shape.text_frame.paragraphs:
            for run in para.runs:
                if "Q2" in run.text:
                    run.text = run.text.replace("Q2", "Q3")

prs.save("output.pptx")
```

Render edited slides locally to inspect visual alignment:

```sh
soffice --headless --convert-to pdf --outdir /tmp/pptx-edit-check output.pptx
pdftoppm -png -r 150 /tmp/pptx-edit-check/output.pdf /tmp/pptx-edit-check/slide
```

## Limitations

- `python-pptx` cannot natively edit SmartArt diagrams, embedded macros, or complex animation timelines; modifying those parts directly risks data loss.
- Replacing `text_frame.text` instead of individual runs drops per-run bold, italic, color, and hyperlink formatting.
- Encrypted or password-protected presentations cannot be opened without first decrypting locally.

## Troubleshooting

| Error / Symptom | Likely Cause | Solution |
| --- | --- | --- |
| Text formatting disappears after an edit | Assigned to `shape.text` or `paragraph.text` instead of `run.text`. | Edit individual `run.text` segments to preserve font, size, color, and links. |
| `PackageNotFoundError` or `BadZipFile` | Source file is corrupted, encrypted, or legacy `.ppt` format. | Verify the file format locally; convert `.ppt` to `.pptx` with LibreOffice or report the unreadable file. |
| Target text is not found during replacement | Text is split across multiple XML runs or lives inside a grouped shape or table cell. | Inspect `shape.shape_type` (recurse into group shapes and table cells) and check concatenated paragraph runs. |

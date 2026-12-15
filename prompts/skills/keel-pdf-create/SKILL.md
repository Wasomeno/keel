---
name: keel-pdf-create
description: Use when the deliverable is a newly authored or exported PDF. Create a new PDF or turn authored content into a PDF when pagination, print layout, typography, or visual quality matters.
metadata:
  author: Keel
  tags:
    - pdf
    - layout
    - typography
    - export
    - print
---

# Create and review a PDF

## Purpose

Create a PDF whose layout holds up on the printed page, from authored content or a template. Judge the result by its rendered pages, not by a text dump alone.

## Prerequisites

- A way to produce the PDF: the source's own authoring tool, or a generator such as ReportLab for a document built in code.
- A renderer for page images, such as Poppler (`pdftoppm`).
- Fonts that cover the characters the document uses.

If one of these is missing, name it and ask before installing it.

## Instructions

For new designs or requested redesigns, use the shared `keel-document-design` skill when available to choose a relevant example and review the render. Check the chosen composition at the intended print size. Preserve supplied templates and skip this step for faithful conversions or focused edits.

- **Local tools.** Use local tools on this machine. Do not upload the source or the finished document to a remote service. Do not install a package, renderer, or converter without the user's permission; if a required tool is missing, name it and ask.

- **Source.** Use the supplied source or template when it can produce the requested layout. Export from its native authoring tool when that preserves formatting or links. Use a generator such as ReportLab when the document is built programmatically. For flowing content, let the layout engine wrap paragraphs and paginate tables. Use fixed placement for elements that genuinely belong at fixed coordinates.

- **Layout.** Choose the page size and margins from the brief or source template. Preserve selectable text and embed fonts with coverage for the required characters. Repeat table headers on continuation pages and keep captions with their figures. Add bookmarks, form fields, or accessibility structure when the deliverable calls for them, and verify those features in the exported file.

- **Visual check.** Render the final PDF to page images with an available local renderer, such as Poppler (`pdftoppm -png input.pdf preview`). Inspect every page for clipped content, missing glyphs, crowding, unintended blanks, broken table rows, and headings stranded at page breaks. Inspect small text and dense tables at readable scale. After a fix, render again and check any pages that may have reflowed. A text dump can confirm expected text survived export. Page images are the check for layout.

- **Delivery.** Keep intermediate images in temporary storage. Deliver the final PDF path and mention any requested property you could not verify. Include editable source when the user requests it.

## Examples

Build a short report with ReportLab, then render its pages to check the layout:

```python
from reportlab.lib.pagesizes import A4
from reportlab.lib.styles import getSampleStyleSheet
from reportlab.platypus import Paragraph, SimpleDocTemplate, Spacer

styles = getSampleStyleSheet()
doc = SimpleDocTemplate("summary.pdf", pagesize=A4, leftMargin=72, rightMargin=72, topMargin=72, bottomMargin=72)
story = [
    Paragraph("Quarterly summary", styles["Title"]),
    Spacer(1, 12),
    Paragraph("Body text wraps and paginates with the layout engine.", styles["BodyText"]),
]
doc.build(story)
```

```bash
pdftoppm -png summary.pdf preview
```

## Error handling

- If the generator or renderer fails, stop and report the exact error. Do not switch tools without saying so.
- If the export is empty or pages are missing, do not deliver it. Fix the cause and export again.
- If a character does not render, do not deliver a page with boxes or gaps. Embed a font that covers it, then render again.

## Limitations

- Page images show one renderer's output. Viewers and print drivers can differ slightly, so say so when that matters.
- Bookmarks, form fields, and accessibility tags depend on the generator. Check them in the exported file, or report that you could not.
- This skill does not cover print production details such as bleed, trim marks, or color separation.

## Troubleshooting

- **Boxes or missing characters.** Cause: the font has no glyph for that character. Solution: embed a font that covers it, then re-render the affected pages.
- **A table row split across pages.** Cause: the layout has no keep-together setting for the row. Solution: keep the row together or repeat the header, then re-render the pages that moved.
- **A heading at the bottom of a page.** Cause: the heading has no keep-with-next setting. Solution: keep it with the first line of its section, then re-render.

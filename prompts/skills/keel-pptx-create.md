---
name: keel-pptx-create
description: Use when creating a new PowerPoint (PPTX) deck with editable slides, theme, and speaker notes. Not for editing or extracting existing decks.
metadata:
  author: Keel
  tags:
    - pptx
    - powerpoint
    - presentations
    - documents
---

# Create a presentation

## Purpose

Author a new, editable PowerPoint (`.pptx`) presentation locally with consistent typography, native editable objects (text boxes, tables, charts, shapes), speaker notes, and visual verification of every rendered slide.

## Prerequisites

- Local Python environment with `python-pptx` for programmatic deck generation.
- Local renderer for visual inspection: LibreOffice (`soffice`) and `pdftoppm` (Poppler) to render slides to PNG.
- All processing stays on this machine. Do not upload the deck, its images, or extracted content to a remote service.
- Do not install a package, renderer, or font without the user's permission; if a required tool is missing, name it and ask.

## Instructions

For new designs or requested redesigns, use the shared `keel-document-design` skill when available to choose a relevant example and review the render. Translate the composition into editable slide layouts and theme settings. Preserve supplied templates and skip this step for faithful conversions or focused edits.

1. **Check tools and privacy first.** Verify which local Python libraries, fonts, and renderers are installed before starting. Keep all intermediate files in temporary storage.
2. **Establish slide geometry and theme.** Start from the supplied template, theme, or brand when one exists; otherwise choose 16:9 or 4:3 from the brief and set the slide size once. Set theme fonts and colors instead of per-run formatting so later edits stay coherent.
3. **Build editable slides from layouts.** Use slide layouts and placeholders so titles, body text, images, and captions remain editable. Use real text boxes, tables, charts, and shapes instead of flattened screenshots. Keep one idea per slide, maintain a consistent title and body hierarchy, and leave margins that hold under font fallback.
4. **Author native charts, notes, and accessibility metadata.** Put speaker notes in the notes pane. Ensure any chart that may be edited later carries embedded data rather than a pasted image. Add image alt text and meaningful chart labels when accessibility is part of the brief.
5. **Render and visually validate every slide.** Convert the generated deck to PDF and PNGs locally, then inspect every slide for text overflow, clipped shapes, missing glyphs, low contrast, misalignment, and empty placeholders. Inspect the densest slide at readable scale, fix layout defects, and render again.
6. **Handle errors and report gaps.** If a requested font, renderer, animation, or accessibility property is unavailable or fails validation, do not fabricate results—report the exact gap alongside the delivered PPTX path, including any visual check you could not verify.

## Examples

Generate a 16:9 deck with a title slide, editable content slide, and speaker notes:

```python
from pptx import Presentation
from pptx.util import Inches

prs = Presentation()
prs.slide_width = Inches(13.333)
prs.slide_height = Inches(7.5)

slide = prs.slides.add_slide(prs.slide_layouts[0])
slide.shapes.title.text = "Quarterly Review"
slide.placeholders[1].text = "Key outcomes and next milestones"
slide.notes_slide.notes_text_frame.text = "Open with Q3 highlights."

prs.save("deck.pptx")
```

Render slides locally to PNG for visual inspection:

```sh
soffice --headless --convert-to pdf --outdir /tmp/pptx-check deck.pptx
pdftoppm -png -r 150 /tmp/pptx-check/deck.pdf /tmp/pptx-check/slide
```

## Limitations

- `python-pptx` does not author complex PowerPoint animations, slide transitions, or SmartArt natively.
- Visual fidelity in LibreOffice can differ slightly from Microsoft PowerPoint when proprietary fonts are absent.
- Rendered slide images must remain local and must not be uploaded to remote services.

## Troubleshooting

| Error / Symptom | Likely Cause | Solution |
| --- | --- | --- |
| `ModuleNotFoundError: No module named 'pptx'` | `python-pptx` is not installed in the active interpreter. | Check available interpreters; if missing, name `python-pptx` and ask the user for permission before installing. |
| Text overflows or wraps awkwardly in rendered PNGs | Font fallback substituted a wider typeface than intended. | Increase text-frame margins, shorten copy, or switch to an installed font and re-render. |
| `soffice` or `pdftoppm` not found | LibreOffice or Poppler is not installed locally. | Ask permission before installing, or deliver the PPTX and explicitly report that visual rendering could not be verified. |

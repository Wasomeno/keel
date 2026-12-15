---
name: keel-pdf-edit
description: Use when the deliverable is an edited PDF. Modify an existing PDF by combining, splitting, reordering, rotating, stamping, or filling pages and forms.
metadata:
  author: Keel
  tags:
    - pdf
    - pages
    - forms
    - merge
    - stamp
---

# Edit an existing PDF

## Purpose

Change an existing PDF without losing the source. Typical work is page operations, form filling, and stamps or overlays.

## Prerequisites

- A structural editor such as `pypdf` or `qpdf` for page operations.
- A renderer such as Poppler (`pdftoppm`) to check the changed pages.
- The password for a protected source, supplied by the user.

If one of these is missing, name it and ask before installing it.

## Instructions

Use local tools on this machine. Do not upload the PDF or its extracted content to a remote service. Do not install a package, renderer, or converter without the user's permission; if a required tool is missing, name it and ask.

Map the request to 1-based physical page numbers before editing. If the PDF uses labels such as `iv` or starts its printed numbering after the cover, confirm the mapping against the rendered pages and use the user's labels in the handoff. Inspect encryption, signatures, and forms when they matter to the edit. Keep the source intact and write a new file unless the user asks to replace it. For replacement, verify the new file before moving it into place.

- **Page operations.** Use a local structural editor such as `pypdf` or `qpdf`. Build the output in the requested order and keep vector content and searchable text. Check that relevant links, bookmarks, and annotations still point where expected after page changes.
- **Forms.** Inspect the actual field names, types, and allowed values before writing. Use the form's valid checkbox or radio export states and ensure the visible appearances are updated. Reopen the result and check both the saved values and what renders. Keep fields editable by default. For a form with only printed blanks, position an overlay using rendered page coordinates and verify alignment on the target page.
- **Stamps and overlays.** Place them against the displayed page box and account for page rotation. If the user requests redaction, use a tool that removes the underlying content and verify that it is gone from text extraction and relevant objects. Covering content with a rectangle only changes its appearance.

An edit can invalidate a digital signature. If the signed status is part of the requested outcome, preserve the signed original and verify the status of the result before claiming it is signed. Use only credentials supplied for access to a protected source.

Reopen the output, verify the expected page count and order, and render the changed pages and any page where content was placed visually. Match that check to the operation, including form appearances, orientation, or the boundaries between merged documents. Give the user the edited PDF path and flag any requested property you could not verify.

## Examples

Keep pages 1 to 3 and 5, rotate the second page of the result, and write a new file:

```python
from pypdf import PdfReader, PdfWriter

reader = PdfReader("input.pdf")
writer = PdfWriter()
for index in [0, 1, 2, 4]:  # zero-based indexes for pages 1-3 and 5
    writer.add_page(reader.pages[index])
writer.pages[1].rotate(90)  # clockwise
writer.write("output.pdf")
```

List the field names and types of a form before writing to it:

```python
from pypdf import PdfReader

fields = PdfReader("form.pdf").get_fields() or {}
for name, field in fields.items():
    print(name, field.get("/FT"), field.get("/V"))
```

## Error handling

- If the source is encrypted and no password was supplied, stop and ask for it. Do not try to remove the protection.
- If a form field name does not match, list the form's actual field names and ask which one the user means.
- If the output has the wrong page count or order, rebuild it from the untouched source instead of patching it.

## Limitations

- Changes do not reflow text. Stamps and overlays sit on the existing layout, so check them on the rendered page.
- Some forms keep values in XFA data that these tools may not update. Check such forms in a PDF viewer.

## Troubleshooting

- **Password error when opening.** Cause: the file is encrypted or restricted. Solution: ask the user for the password. Do not remove the protection.
- **A field value saved but does not show.** Cause: the field's appearance was not regenerated. Solution: regenerate the appearance, then render the page to confirm.
- **Page numbers do not match the user's labels.** Cause: the printed numbering starts after the cover or uses roman numerals. Solution: map the labels to physical pages as the Instructions describe, and confirm on the rendered page.

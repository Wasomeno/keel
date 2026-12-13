# Style tokens and compositions

Starting values in points. Colors are ink, accent and paper in hex. Use local fonts with glyph coverage. The gallery's CSS is the runnable specification for each example. A style can travel across document types.

| Direction | Faces and sizes (title / heading / body) | Palette | Layout and restraint |
| --- | --- | --- | --- |
| Swiss · brief | Helvetica or Arial bold / regular 38 / 16 / 12 | 171819, B9381B, FFFFFF | Asymmetric 1:3 grid. Align labels on the left and evidence on the right. Reserve red for the decision or deadline. |
| Editorial · report | Georgia display, Arial text 38 / 16 / 12 | 153D33, A33F24, F8F5EB | Two columns under a full-width lead. Use one large figure and a compact caption. Alternate narrative and data spreads. |
| Corporate · proposal | Arial bold / regular 34 / 16 / 12 | 142D4C, 175DA8, FFFFFF | Align phases and dates to fixed columns. Use a tinted total row and horizontal rules. |
| Minimalist · invoice, résumé | Arial regular / bold 32 / 15 / 12 | 20272A, 00665A, FFFFFF | One reading column, generous section gaps, one fine rule per group. Give amounts or dates a consistent right edge. |
| Academic · paper | Times New Roman 26 / 15 / 12 | 191919, 424242, FFFFFF | Center title and byline. Use 1.4 leading, restrained rules, numbered captions and a hanging bibliography. |
| Luxury · [proposal variant](gallery.html#luxury) | Georgia regular, Arial labels 36 / 17 / 12 | 34291E, 79552E, F9F4EB | Use the proposal's same scope and fees. Widen margins to 72, replace the tinted band with a fine bronze rule and leave a full line around the fee. |
| Bold contemporary · pitch | Arial bold / regular 42 / 26 / 20 | 17233E, D6FA64, 17233E | Use light text on navy, lime for one focal value. Split the slide 5:7 between result and evidence. Use navy text on lime. |

## Shared measurements

- Print specimen grid uses US Letter 612 × 792, 48 margins, 24 gutter, 12 baseline unit. For A4 or other sizes, recompute column widths from the available area. Start with 6 between paragraphs, 18–24 before sections, 6–9 inside cells. Aim for 55–80 characters per line of continuous prose.
- Presentation grid uses 960 × 540, 48 horizontal inset and 24 gutter. Start at 18–24 body, 32–44 title and 14–16 for sources. At projection distance, simplify the exhibit if labels disappear.
- Use a 0.5–1 pt rule between table groups, left-align text and right-align numbers. Include units in the heading. Use direct labels or patterns alongside color. For ordinary text aim for at least 4.5:1 contrast against the actual background.

## Transfer to the requested medium

- **DOCX** Map roles to named paragraph, character and table styles. Set spacing in styles and right tabs for dates. Use repeatable header rows, page fields and keep-with-next for headings. Replace gallery grids with sequential headings where reading order matters.
- **PDF** Use a flowing layout for text and repeating table headers. Reserve fixed positions for stable furniture. Test selectable text, print margins and page breaks. For HTML printing enable backgrounds, honor CSS page size and disable browser headers. The gallery uses fixed specimen dimensions, so reflow longer content before export.
- **PPTX** Map colors and fonts to theme slots, recurring elements to the master and compositions to layouts. Rebuild charts with native data, labels and editable titles. For a portrait brief becoming slides, split decision, comparison and implementation into successive slides. Never paste the specimen as the slide.

## Worked corrections

| Fragile draft | Revision in the gallery | Check |
| --- | --- | --- |
| Slide titled “Pilot results” with a floating “40%” and two unlabeled bars | [Pitch](gallery.html#pitch) names the 12-minute saving, labels the 30 and 18 minute medians, and gives route counts. | Both bars begin at zero. The second measures 60% of the first. Distinguish a difference in medians from an individual guarantee. |
| Invoice with a prominent $876 subtotal and a deposit buried in the payment paragraph | [Invoice](gallery.html#invoice) subtracts $300 on its own line and emphasizes the $576 balance. | Scan for two seconds. The amount to pay and due date should be unmistakable. |
| A research table with “31 vs 37” and a claim that shade caused the change | [Paper](gallery.html#paper) specifies surface temperature, °C, sample sizes and spread, then identifies the paving material confounder. | Read the table independently. Can the reader recover the measure and groups without guessing? |

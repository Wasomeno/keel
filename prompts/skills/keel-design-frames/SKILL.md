---
name: keel-design-frames
description: Art-direct, compose, and critique editable webpages and app screens in Keel's native Design Frames. Use real visual references and rendered previews. Skip for website implementation, blank frames, or general design questions.
metadata:
  author: Keel
  tags:
    - design-frames
    - interface-design
---

# Design an editable frame

Work in this chat's native board, not HTML, browser code, or a flattened screenshot. Use the current schemas for `keel-design-frames` and `keel-design-bank` (`script_tools` in Code Mode). For a blank frame, just use `keel-design-frames__frame_create` with its name and dimensions. Respect approvals and scope. In Plan mode, inspect and recommend only; do not create, edit, or queue references.

## Choose a composition before building

1. **Decide what should lead.** Name the audience, viewport, and primary action or takeaway. Write the real content before drawing boxes. Set a visual thesis: what should this feel like, what specific detail makes it belong to this subject, and what should the eye see next? Do not invent evidence or content just to fill space.
2. **Translate actual references.** Start with the user's references. For a new design or broad redesign, use `keel-design-bank__design_search` with short task/pattern keywords, the right platform and viewport, and `scope: "bank"`. Open the images with `keel-design-bank__design_view`. Aim for two different jobs: one for how the task works, another for hierarchy, type, or density. For each, name one visible relationship and one decision it changes here. Borrow the principle, not the layout, brand, copy, or artwork. A directory lead or promotional image is not evidence of an in-app state. Broaden once if useful, then proceed without weak matches. Don't save references unless asked.
3. **Compare two genuinely different compositions** in short wireframes before the first substantive `keel-design-frames__frame_create`. Change the grid, dominant region, reading order, or density, not just the palette. For each, decide what reads first, what comes second, and where the action sits. Pick the one the brief needs. If swapping the name and colors would make it fit any product, rethink it now. This is a working comparison; don't create extra boards or show a planning essay.
4. **Set rules for the winner.** Choose alignment edges, type scale, spacing rhythm, and what earns emphasis. One memorable move may be enough: a title break, an honest chart, or a precise comparison. It does not need decoration. On an existing board use the actual ID, `keel-design-frames__frame_list` when needed, `keel-design-frames__frame_inspect`, and a baseline `keel-design-frames__frame_preview` if available. When the user references a specific component or layer (e.g. `layer #N in design frame #M` with optional crop bounds), inspect that subtree directly with `keel-design-frames__frame_inspect` passing `layer_id` and preview the provided frame-local crop before editing. Narrow edits preserve the frame's visual identity and unrelated layers; skip new reference hunting.

Vary with the job, not a recipe. An editorial surface can lead with its real title and change rhythm through measure and whitespace. A dense operation needs comparable rows and an unmistakable priority signal. A narrow service flow needs distinct current, selected, and confirmed states, with reassurance close to the commit action.

## Build the chosen native layer tree

Use purposeful names, real copy, and editable frames, rectangles, and text. Use auto layout for repeatable groups. Fit the longest actual line or row; don't hide a layout problem by shrinking all text. For new work, send one coherent tree with `keel-design-frames__frame_create`. To revise, use a scoped `keel-design-frames__frame_edit` with exact IDs from `keel-design-frames__frame_inspect`.

Use only supported controls. The basic text tools expose size, weight, alignment, and box geometry, not typeface or custom leading. Use assets the user authorized through available features; don't invent import, generation, or asset paths. If the direction needs unavailable imagery, use an honest placeholder or choose a direction that works without it. Don't fake product art with shapes or send HTML, URLs, or arbitrary paths as layer inputs. A static frame illustrates an action; it does not implement it.

## Look, critique, and revise

- View `keel-design-frames__frame_preview` for the actual ID. Inspect the full composition and crop a dense or risky region when detail matters. A frame-local `crop: {x, y, width, height}` must stay within the frame; use `max_side` for readable detail.
- **Reject and rethink a templated result.** Compare the first render with the actual references: did what made them work transfer, and does this screen now belong to its subject? If not, rethink the anchor, structure, or hierarchy in place when authorized; don't just restyle the same draft. Then check contrast, grouping, spacing, wrapping, clipping, and factual accuracy.
- Locate the biggest visible problem and fix its cause in the same frame if in scope. A spacing defect calls for fixing spacing, not enlarging a nearby label. Re-preview the whole if the composition changed and compare affected details at the same crop and scale. Don't manufacture a fix or claim an unsupported change.
- If the image is missing, try one useful retry, then check structure with `keel-design-frames__frame_inspect`. State that you could not verify the look. Metadata is not a visual review.

To share, call `keel-design-frames__frame_reference` with the actual ID. Use the exact returned `frame.name` naturally in plain final prose. Don't invent a tag or URL or put the name in backticks. Keel links the name after successful completion, or shows a compact fallback if the match isn't unique. Name the decision that matters and any verification limit.

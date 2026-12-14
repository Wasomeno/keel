---
name: keel-design-frames
description: Design, redesign, or critique editable webpages and app screens in Keel's Design Frames board. Use the Design Bank for visual references, build a native layer tree, and inspect rendered previews. Skip for ordinary website code, a blank frame request, or general design questions.
metadata:
  author: Keel
---

# Design an editable frame

Work in the native Design Frames board, not a browser, HTML, SVG export, or one flattened image. Use the current tool schemas. In Code Mode look up the `keel-design-frames` and `keel-design-bank` tools with `script_tools` as needed. An explicit request for a blank frame needs only the named frame and dimensions, not this design process. Respect the user's scope, approval settings, and Plan mode. Do not edit or replace other frames or save third-party references without the user's request.

## Form a direction

1. Identify who the screen is for, what they need to understand, and the **one primary action** it should make easy. Choose the target viewport, relevant content, and existing brand or product constraints. Write one working thesis: what should stand out first, and what will earn the next look?
2. For a new design or broad redesign, search ranked visual references with `keel-design-bank__design_search`. Use short keywords for the task or pattern, the right platform and viewport, and `scope: "bank"` for indexed captures. Choose two relevant results with different jobs: for example, one that solves information hierarchy and another that handles density or a primary action well. Open each actual screenshot with `design_view`. Do not cite a directory lead, search rank, or metadata as something you saw.
3. Note a concrete decision each viewed reference supports. Name the visual evidence and how it changes this design, such as where the CTA sits, how a baseline aligns, or why one section needs a different rhythm. Borrow the principle, not another product's copy, artwork, branding, or whole composition. Use the user's own references first if supplied. If there is no useful image, broaden the search once or proceed with the brief; say what you could not see.
4. For an existing frame, use its stable ID or identify it with `frame_list`. Use `frame_inspect` for actual layer IDs and `frame_preview` for context where possible. Preserve its content, hierarchy, viewport, and visual rules unless the user requests changes. A narrow fix normally does not need new references.

## Build the native layer tree

Plan the reading order and actual copy before drawing boxes. Use purposeful names for sections, groups, and text. Set a grid and spacing rhythm; choose type roles, fill, and contrast to match the thesis. Choose a composition that serves this brief instead of dropping it into a default hero-and-cards template. Avoid dummy statistics, fabricated social proof, and filler. Use editable frames, rectangles, and text. If the direction truly needs unavailable image authoring, use an honest placeholder or adapt the direction rather than claim an image was sourced.

For a new screen, send one coherent tree to `frame_create` and keep the returned ID. For a revision, use one scoped `frame_edit` with the existing top-level ID and exact descendant IDs. Preserve untouched layers. Use auto layout where it helps repeated items and keep intentional overlap only where it serves the content. Sizes and child coordinates are in design units. A screen's visual action is not a live webpage or a working button.

## Look, critique, and revise

- Call `frame_preview` with the actual `frame_id` for a full-frame image. For small type, clipping, or a busy section, request only a useful frame-local `crop: {x, y, width, height}`. Keep the crop inside the frame; `max_side` controls output detail. A geometry report is not a visual check.
- Look at the actual image. At overview scale, what wins first and second? Is the main action unmistakable without looking like an ad? At reading scale, check legibility and contrast, grouping, alignment and spacing, missing or clipped content, awkward wrapping, and filler. Use inspect to identify the exact layers, not to infer how the image looked.
- When the review finds a material issue and edits are in scope, make at least one substantive fix to the native frame. Re-preview the affected region at comparable scale. Compare before and after; keep what demonstrably helps. Do not add a cosmetic edit just to show activity. For critique-only or Plan mode, give concrete prioritized recommendations instead of mutating.
- If the provider returns text only, rendering fails, or an asset is unavailable, try one focused retry if it can help. Then use `frame_inspect` for structural checks and continue. Do not say you visually verified a version you could not see.

After the visual review, call `frame_reference` with the real ID of each finished frame you want to share. In the final reply, naturally mention each frame by the exact `frame.name` returned by the tool, using plain prose. For example, if the name is Pricing overview, write “I tightened the plan comparison in Pricing overview.” Do not invent a tag, URL, Markdown link, or code span for it.

Only when the turn finishes successfully does Keel turn the first unambiguous mention of each referenced name into a native link. A reference without a match, or one that is ambiguous, appears in the compact links below the reply instead. Keep the reply short: lead with the decision or revision that matters and any limit on visual verification.

---
name: svg-illustration
description: Create polished, anatomically and geometrically accurate SVG illustrations, icons, diagrams, and scenes. Use whenever the user asks to draw, design, or generate an SVG (e.g., animals, characters, objects, vehicles, logos, or scenes).
---

# SVG Illustration

Write SVGs like an illustrator, not a blind coordinate generator: plan geometry first, layer deliberately, and visually inspect the rendered output before replying.

## 1. Plan Composition & Anchor Coordinates First

Before writing any `<svg>` markup, decide on:
- **Canvas**: a clean `viewBox` (e.g., `0 0 800 600` or `0 0 640 640`) with **10–15% breathing room** on all four sides so nothing touches or clips the edge.
- **Anchor table**: compute the exact `(x, y)` coordinates of every shared joint or contact point first so separate parts physically connect:
  - *Example (character on a bicycle)*: ground line `y`, rear/front wheel hubs `(x1, y)` & `(x2, y)` + wheel radius `r`, bottom bracket `(bx, by)`, far/near pedals, saddle `(sx, sy)`, handlebar grip `(hx, hy)`, hip/knee/foot joints, shoulder/elbow/wing-or-hand grip.
  - Every limb, spoke, tube, and contact shadow must reuse those exact anchor coordinates.

## 2. Use Strict Painter's-Algorithm `<g>` Layers

Organize the SVG into named `<g id="...">` groups from back to front so depth and overlap are never accidental:

1. `background` — sky/backdrop gradient, subtle ambient shapes, ground plane.
2. `ground-shadow` — soft elliptical contact shadows anchored directly under wheels/feet.
3. `far-parts` — far-side limbs, far pedal/crank, background wheels or wings.
4. `midground-object` — main vehicle/prop frame, wheels, tires, spokes, seat, handlebars.
5. `subject-body` — torso, tail, shading/highlight clipped shapes.
6. `subject-head` — neck, head, beak/face, eyes (with tiny white specular catchlight), accessories.
7. `near-parts` — near-side leg/foot on the near pedal, near wing/arm gripping the handlebar.
8. `foreground-accents` — motion lines, dust puffs, highlights, or subtle framing details.

## 3. Vector Craft Standards

- **Palette**: pick a cohesive 4–6 color palette (one warm/cool neutral backdrop, 1–2 main subject colors, 1 signature accent, 1 dark ink tone — avoid pure `#000000` unless stylized).
- **Depth without clutter**: define `<linearGradient>` / `<radialGradient>` and `<clipPath>` in `<defs>` for soft directional lighting, belly/under-wing shading, and rim highlights.
- **Smooth curves**: prefer smooth cubic Béziers (`C` / `S`) and clean `<circle>` / `<ellipse>` primitives over jagged multi-segment polygons.
- **Consistent strokes**: use `stroke-linecap="round"` and `stroke-linejoin="round"` with a deliberate 2-tier stroke hierarchy (bolder outer contour, finer interior details like spokes, feathers, or seams).
- **Self-contained**: never depend on external URLs, external fonts, or `<script>` tags so the SVG renders identically in browsers, `resvg`, and Quick Look.

## 4. Mandatory Render → Inspect → Refine Loop

Never deliver an SVG blind. After writing the `.svg` file:

1. **Render to a temporary PNG in `/tmp`** (do not leave extra preview PNGs next to the user's `.svg` unless they asked for one):
   - If `rsvg-convert` is available: `rsvg-convert -w 1024 path/to/art.svg -o /tmp/svg-preview.png`
   - Else if `resvg` is available: `resvg -w 1024 path/to/art.svg /tmp/svg-preview.png`
   - Else on macOS: `qlmanage -t -s 1024 -o /tmp path/to/art.svg` (produces `/tmp/<filename>.svg.png`)
2. **Inspect the rendered PNG** with your image/file reading tool. Check strictly for:
   - **Connections**: do hands/wings touch grips, feet touch pedals, wheels touch the ground shadow, and frame tubes meet cleanly at hubs/joints?
   - **Silhouette & proportions**: is the subject immediately recognizable and well-proportioned?
   - **Clipping & overlap**: is anything cut off at the `viewBox` edge or drawn in the wrong z-order?
   - **Visual polish**: does the lighting, contrast, and stroke weight look intentional?
3. **Refine**: fix any coordinate, layer, or styling issues in the `.svg`, re-render, and verify once more. Remove the temporary `/tmp` preview when done. Never embed, attach, or pass the temporary PNG to the user — always present the final `.svg` file itself.

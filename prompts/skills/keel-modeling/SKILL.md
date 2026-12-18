---
name: keel-modeling
description: Create, revise, light, animate, inspect, and export 3D scenes and models in Keel's local 3D canvas with the built-in modeling MCP.
metadata:
  author: Keel
  tags:
    - 3d-modeling
    - sculta
---

# Model in Keel

Use the built-in `keel-modeling` MCP and Sculta-Pipe. The current chat owns a persistent scene. In Plan mode use only `model_inspect` and `model_preview`. For inspection or export alone, preserve the scene. Never claim an edit, preview, display or export succeeded without a successful result.

## Choose guidance

Read only the relevant files under the skill's base directory, as needed. Skip unrelated references for small edits.

| Need | Read |
| --- | --- |
| New shapes, scale, silhouette, matching an image | [Modeling fundamentals](references/modeling-fundamentals.md) |
| Manufactured parts, cuts, bevels, seams | [Hard surfaces](references/hard-surface.md) |
| Products, tools, wheels, moving assemblies | [Props and vehicles](references/props-and-vehicles.md) |
| Low-poly, playful or graphic forms | [Stylized modeling](references/stylized-modeling.md) |
| Buildings, rooms, modular environments | [Architecture](references/architecture.md) |
| Palette, finish, contrast, color syntax | [Materials and color](references/materials-and-color.md) |
| Failed operations, contacts, mesh checks or print preparation | [Geometry quality](references/geometry-quality.md) |
| Scenery, backgrounds, lighting, fog or shadows | [Environment](references/environment.md) |
| Moving parts, keyframes, animated GLB or timed previews | [Animation](references/animation.md) |
| File delivery, format choice, scope | [Export](references/export.md) |

## Build and revise

1. Establish dimensions, intended use, style and the features that make the object recognizable. Inspect an existing scene with `model_inspect` before editing. Preview it first when appearance matters. Preserve unrelated parts and the existing units.
2. Block out the major masses with `model_eval`. Use descriptive part names, explicit dimensions and strict mode. Z is up. Lengths default to meters. For a new millimeter scene, a centered plate with a through-hole looks like this.

```text
units("mm")
plate = box(60, 40, 6)
plate = plate | cut(cyl(4, 10))
```

3. Assign edits back to named parts. Primitives include `box`, `cyl`, `sphere`, `cone`, `torus`, `pipe` and `gear`. Pipe operations include `move`, `rot`, `scale`, `bevel`, `shell`, `add`, `cut` and `color`. Prefix temporary helpers with `_`. Use `del("name")` only for intended removals. Request a `model_inspect` topic for `scene`, `curves`, `deform`, `uv`, `normals` or `remesh` operations.
4. Checkpoint with `model_tx` before risky changes. Use rollback or undo to recover. Reset clears the scene. Fix rejected geometry with strict mode enabled.

## Look, correct and verify

A canvas refresh only updates the viewer. **Call `model_preview` and inspect the returned image** after blocking out a substantial build, before adding detail. Batch related edits between reviews. For a small revision go directly to final review after the edit.

- Start with `{"view":"quad","size":768}`. Compare silhouette, relative sizes and negative space against the request and any reference. Check contact with the ground, floating parts, unintended intersections and alignment. Use front, back, left, right or top when a feature is hidden.
- Correct the most visible mismatch first. Then add secondary forms, functional details and color. If a correction changes geometry or appearance, render again and check the affected area. Stop when the brief is met or a concrete limitation prevents improvement.
- Review the **latest revision** from multiple angles before delivery. A quad render covers multiple angles. Check readability at normal size in an iso view. Reuse current renders. Confirm dimensions, part names and units with `model_inspect` and check assembly contacts with `{"lint":true}`.
- If only text or a path arrives, retry once at a smaller size when useful. If images remain unavailable or the model lacks vision, check bounds, contacts and geometry numerically. Disclose that visual review was unavailable and identify what remains uncertain. Never infer appearance from a success message.

## Set the scene

For scenery or presentation requests, read the environment guide and use `model_environment` for lighting, sky, floor, shadows, fog and grid. Build physical scenery with `model_eval`. Review the result with `model_preview`. A geometry-only fallback cannot verify the environment.

## Animate on request

Use `model_animate` on named parts after verifying rest geometry. Read the animation guide first. Check different poses with `model_preview` using `time` in seconds. For a requested animated GLB use `animated: true` and `scene: true` together.

## Deliver

For a finished scene use the current iso preview's returned poster path with `keel-ui__show_model` when available. Never reuse a poster from before a correction. Use `model_export` only for requested workspace files. Set `scene: true` for the whole assembly, otherwise the default is the last modified part. Report relevant limitations.

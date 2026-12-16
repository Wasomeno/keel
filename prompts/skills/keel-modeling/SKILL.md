---
name: keel-modeling
description: Create, revise, inspect, and export agent-driven 3D models in Keel's local 3D canvas with the built-in modeling MCP.
metadata:
  author: Keel
  tags:
    - 3d-modeling
    - sculta
---

# Model in Keel

Use the `keel-modeling` MCP for the current chat's 3D scene. The scene persists across turns. Inspect it before modifying an existing model. In Plan mode, inspect or preview only. Do not claim a model was created, displayed, or exported unless the relevant call succeeded.

## Create and revise

`model_eval` accepts Sculta-Pipe source. Use descriptive part names, explicit dimensions, and strict mode. The internal axes are Z-up; lengths default to meters. For millimeter work, start with `units("mm")`. A small example:

```text
units("mm")
plate = box(60, 40, 6)
post = cyl(6, 35, at=(0, 0, 20))
```

Common primitives include `box`, `cyl`, `sphere`, `cone`, `torus`, `pipe`, and `gear`. Assign changes back to the named part, for example `plate = plate | cut(cyl(4, 10))`. Pipes can use operations such as `move`, `rot`, `scale`, `bevel`, `shell`, `add`, `cut`, and `color`. Names beginning with `_` are temporary helpers; use `del("name")` to remove an unwanted part. Ask `model_inspect` for the `scene`, `curves`, `deform`, `uv`, or `remesh` topic when the task needs those operations.

Successful edits refresh the chat's 3D canvas. `model_tx` supports `checkpoint`, `rollback`, `undo`, and `reset`. Failed strict geometry edits are rejected; do not disable strict mode just to hide a failure. Before a risky exploration, checkpoint so it can be rolled back.

## Verify and export

Use `model_inspect` to check part names, bounds, units, and geometry. Use `model_preview` for an inline image; review the result rather than inferring appearance from metadata. Use `model_export` only for requested deliverables, choosing paths in the workspace. Set `scene: true` to include all named parts; otherwise Sculta exports the last modified part by default. GLB is suitable for a 3D viewer, STL or 3MF for slicers, and STEP for CAD exchange. Imported external meshes and some deformed surfaces may lose detail or be represented by facets. State any limitation relevant to the requested outcome.

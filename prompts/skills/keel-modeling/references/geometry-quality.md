# Geometry checks and recovery

Use `model_inspect` with empty arguments for the scene summary, a `part` name for a local check, and `{"lint":true}` for contacts and warnings. The `scene` topic provides operation guidance. Use inspection alongside the latest preview.

## Triage

| Symptom | Check | Next action |
| --- | --- | --- |
| Wrong size or missing object | Units, bounds, part name, helper prefix | Correct scale or placement and check the full envelope |
| Floating support | Lowest Z versus support height, contact report | Move by the measured gap and inspect a side view |
| Intersecting parts | Which pair, intended joint, overlap depth | Add clearance, trim, or union only pieces meant to form one solid |
| Missing through-hole | Cutter axis and start/end coordinates | Extend the cutter beyond both faces and inspect along its axis |
| Rejected bevel | Edge selection, narrowest nearby feature | Reduce width or apply before the local detail |
| Jagged or inverted surface | Watertightness, boundary edges, non-manifold edges, normals | Isolate the first failing step and inspect the relevant topic |

For closed solids expect watertight geometry, zero non-manifold edges and zero boundary edges. In summaries these may appear as `WT=ok`, `NM=0` and `B=0`. A through-hole can change genus while the part stays watertight. Bounding boxes can overlap even when the actual solids clear each other. Investigate lint findings in context.

## Recover without losing work

1. Before a risky operation, call `model_tx` with `{"action":"checkpoint","tag":"before-pocket"}`. Choose a fresh tag for each checkpoint.
2. If strict evaluation rejects an edit, inspect the retained part. Split a compound edit into smaller operations. Fix the first invalid assumption.
3. For an accepted change that degraded the model, undo the last change or roll back to the intended checkpoint with its tag. Inspect the restored scene before proceeding.
4. Recheck dimensions and contacts after correction. Repeat the view that revealed the problem.

## Delivery checks

For a print, identify the intended number of solids, wall thickness, fit allowances and unsupported details. Use the user's process constraints. Report unverified tolerances. For a viewer, inspect repeated details and simplify geometry with little visible contribution. After remeshing, compare the silhouette, holes and part boundaries with the earlier revision. Preserve the original if the conversion loses required details.

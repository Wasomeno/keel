# Delivering 3D files

Export only requested files into the workspace. Keep the editable scene intact. A preview poster belongs to the chat and does not replace a requested output file.

## Choose scope and format

Inspect the final part list and bounds. Remove only temporary construction geometry you created. Check for stray cutters or duplicate copies. Use `scene: true` for a complete assembly or `part` for a named component. Omitting both selects the last modified part, which might be a small detail.

| Destination | Format | Check |
| --- | --- | --- |
| Interactive viewer | GLB | Whole assembly, orientation, color and grouping |
| Slicer | 3MF or STL | Units, closed volumes, intended number of shells |
| CAD exchange | STEP | Critical dimensions, curved faces and conversion limits |
| Rendered illustration | PNG | Chosen angle, resolution, visibility and framing |

STL carries no reliable unit metadata. State the intended import units. Do not promise an editable feature history from STEP. Imported meshes and deformed surfaces may remain faceted or lose detail. Verify appearance separately when a destination depends on materials.

## Example tool arguments

Use appropriate workspace paths for the actual task. These examples are independent.

- Complete viewer asset — `{"path":"assembly.glb","scene":true}`
- One printable component — `{"path":"mount.stl","part":"mount"}`
- Requested illustration — `{"path":"assembly.png","scene":true,"view":"iso","size":1024}`

For multiple outputs with different scopes, use separate calls. Review each result for failures and conversion warnings. Verify the resulting file exists and is nonempty when file inspection is available. For a dimension-critical handoff, check the exported bounds in a compatible reader if available. Report which checks were performed.

## Final scene

If a correction follows export, regenerate affected deliverables and refresh the iso poster. Use the path explicitly returned for `keel-ui__show_model` by the latest iso `model_preview`. Keep the card and files on the same revision. Return the requested paths, relevant units and any unresolved limitations.

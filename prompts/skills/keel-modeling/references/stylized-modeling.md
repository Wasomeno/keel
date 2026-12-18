# Stylized forms

Choose a small set of rules from the brief or reference. Specify the dominant contour, where to exaggerate proportions, which edges stay crisp, and how much contrast to use. Apply these consistently across large and small parts.

## Two treatments for the same object

For a compact tabletop radio, start with the enclosure, speaker, tuning control and carrying handle.

- **Friendly retro.** Make the speaker almost fill one side. Use broad corner radii, a thick arched handle, a single oversized dial and a warm enclosure. Keep the dial edge distinct against the face. Repeat the enclosure curvature in the handle mounts.
- **Faceted field equipment.** Use clipped corners, recessed controls and a strong rectangular frame. Give the dial visible planar facets and repeat their angles on the feet. Keep highlights on a few edges so the silhouette stays crisp.

## Control the silhouette

Work at the expected display size. In a small game prop, a strong gap under a handle may survive where a row of perforations disappears. Increase that gap before multiplying the perforations. Preserve dimensions tied to fit or use, even for exaggerated styles.

For deliberate faceting choose a segment count and compare the same angle before adding more. This example uses a coarse knob and a wider base aligned along Z.

```text
units("mm")
dial_base = cyl(19, 3, segs=12, at=(0, 0, 1.5))
dial = cyl(15, 12, segs=12, at=(0, 0, 9))
```

Inspect the outline in top view. If flat sides are part of the style, keep their spacing consistent across related pieces. If the reference has smooth contours, spend additional segments where they affect the outline most.

## Simplify selectively

Check whether the object reads without its accent color. A toy truck should still read as a truck from the cab, bed and wheels. Merge visual clutter into larger groups, keep intentional asymmetry, and preserve one recognizable detail. When the model feels generic, revisit a distinctive proportion from the reference before adding decoration.

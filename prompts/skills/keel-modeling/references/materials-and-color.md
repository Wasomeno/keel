# Materials and color

Assign a visual role to each surface. Use a dominant body color, a quieter structural color and a selective accent for a focal point or control. Follow supplied brand colors and reference images first. Keep repeated parts consistent unless their function differs.

## Apply color in Sculta-Pipe

Use a numeric RGB tuple inside the color operation. Apply it to the named result after shaping. The example places a warm button on a dark base.

```text
units("mm")
base = box(60, 40, 8, at=(0, 0, 4)) | color((0.12, 0.20, 0.24))
button = cyl(9, 5, at=(0, 0, 10.5)) | color((0.96, 0.53, 0.18))
```

Keep a list of the tuples used during the build. Reuse them on related parts. After a boolean or remesh operation, check that the intended color survived. Keep different finishes on separate named pieces when that matches the construction.

## Communicate finish

- For painted sheet metal, combine broad uninterrupted faces with narrow rounded edges that catch light. Reserve a darker value for recessed seams.
- For molded plastic, repeat a consistent edge radius and separate the shell from soft controls with a clear lightness difference.
- For rubber feet and grips, use a dark value that still reveals the contour. Give pads real thickness and show their contact with the object.
- For transparent, reflective or textured surfaces, verify the available operation and target format first. If using a flat tint as an approximation, say so. Color alone cannot establish optical or physical properties.

## Review contrast

Inspect the current iso image at small size. Can the viewer find the main control? Do adjacent dark pieces merge? If an edge disappears, check for coplanar faces and insufficient separation before increasing color contrast. Check the opposite view for accidental uncolored faces.

Compare broad color relationships with the reference under the available preview lighting. Avoid claiming an exact material match from a shaded render. When appearance is critical, check the exported asset in its destination viewer if available.

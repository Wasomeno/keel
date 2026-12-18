# Proportions and silhouette

Choose one real dimension as the anchor. For a reference photo use a visible span with both ends in roughly the same depth plane. Divide the other spans by it. A 300 mm wide appliance whose body occupies 80% of the image width and whose display occupies 20% has a display about 75 mm wide. Treat perspective and hidden depth as estimates. Preserve explicit dimensions over guesses from a picture.

## Lay out the masses

- Pick a ground plane and centerline. Record which side the user will see first. For a centered box of height H resting at Z, place its center at Z + H/2. For a cylinder, the first argument is radius.
- Set the envelope first. Account for projecting handles, wheel radii and roof overhangs before sizing the body. Keep the main body, supports and interactive parts independently editable.
- Check negative space early. The gap under a spout, the opening through a handle and the slope between seat and back often convey more identity than decoration.
- For a revision, compare named part bounds before and after. Moving a chassis may require moving its attached lights. Resizing a housing need not scale its fasteners.

## Example blockout

A small side table has a 480 mm top surface and a 24 mm slab. The pedestal spans the space between the foot and the slab. These coordinates keep the assembly centered even if the slab changes width.

```text
units("mm")
foot = cyl(155, 16, at=(0, 0, 8))
stem = cyl(30, 440, at=(0, 0, 236))
slab = box(420, 360, 24, at=(0, 0, 468))
```

Check the three Z intervals against 0–16, 16–456 and 456–480. In quad view check the centered stem and the overhang on both axes. In iso, look at the mass of the foot relative to the slab. If the brief calls for a lighter table, change the slab profile or taper the support while preserving the specified top height.

## Decide what to fix

Compare the largest mismatch in this order. First check orientation and envelope, then the ratio of major masses, then the position of landmarks, then edge treatment. If a front view matches and the iso looks squat, examine depth in a side view before increasing height. Compare the same angle again after the change.

# Manufactured surfaces

Start from how the object opens, mounts and carries load. Mark the shell, removable panels, controls and mating faces. Put seams where two components could separate. Give each edge treatment a purpose. A rolled enclosure edge can be broader than a machined lip. Preserve flat seating faces and hole dimensions.

## Build a slotted mounting plate

This example uses a pair of through-holes and a central rectangular opening. The plate is 6 mm thick. Each cutter extends 2 mm beyond both faces. The rounded vertical corners leave the mounting faces flat.

```text
units("mm")
mount = box(90, 50, 6) | bevel(vertical, 4, segs=4)
mount = mount | cut(cyl(3, 10, at=(-34, 0, 0)))
mount = mount | cut(cyl(3, 10, at=(34, 0, 0)))
mount = mount | cut(box(36, 10, 10))
```

In top view the hole centers are 68 mm apart and the nearest end margin from the hole edge is 8 mm. Check both openings in iso. Confirm the thickness with inspection. For a blind pocket, calculate the cutter's lower face from the desired floor height and extend only its upper face past the surface.

## Detail in passes

1. Establish the outer profile and largest openings. Apply the broad corner treatment while its intended edges are easy to select. Inspect after a cut that splits an edge.
2. Place vents, bosses and recesses on a common datum. For N slots of width W and gap G, the occupied width is N×W + (N−1)×G. Center that span and check the two remaining margins.
3. Leave enough material between holes and the outside wall. If a bevel consumes a thin rib, reduce the bevel locally or widen the rib within the brief. Recheck the opening against any mating part.
4. Use flush joins for a continuous surface and real separation for a removable cover. Coplanar overlapping faces can flicker. Give a raised panel thickness or cut a seat for it.

Review from a shallow-looking iso angle and an orthographic view. A bright line across a supposedly flat face warrants checking bounds and overlapping panels. If tiny fasteners collapse into noise at delivery size, simplify decorative copies and preserve any specified mounting pattern.

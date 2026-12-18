# Props and vehicles

Find the feature that explains use. On a camera this might be the projecting lens and right-hand grip. On a van it might be the relationship between the short cab, long roof and wheelbase. Spend geometry there before adding surface markings.

## Product layout

- Choose a use position. For an espresso machine, place the cup on the tray, establish the cup clearance, then locate the spout. Keep a clear path for the cup to slide out. Omit a temporary cup from the final scene unless requested.
- Give protrusions a visible attachment. Check that a handle returns to the housing at both ends and leaves a grip opening. Inspect its side view for a joint hidden in the front view.
- Derive controls from a shared baseline. Use a single prominent action and a quieter group of secondary controls. Check handles and switches against the overall scale.
- Preserve separate editable parts for removable lids, wheels and controls. A static clearance check cannot establish full movement.

## Wheel layout

Define X along the vehicle, Y across it and Z up. Wheelbase is the distance between axle centers. Track is the distance between left and right wheel centers. With radius 30 mm, width 16 mm, wheelbase 140 mm and track 100 mm, the wheel envelope is 200 × 116 × 60 mm.

```text
units("mm")
front_left = cyl(30, 16) | rot(90, 0, 0) | move(70, 50, 30)
front_right = cyl(30, 16) | rot(90, 0, 0) | move(70, -50, 30)
rear_left = cyl(30, 16) | rot(90, 0, 0) | move(-70, 50, 30)
rear_right = cyl(30, 16) | rot(90, 0, 0) | move(-70, -50, 30)
```

Rotate the cylinders around their own centers before translating them. Check that all wheel minima are Z = 0. Position the cabin, wheel arches and bumpers relative to the axle centers. Account for tire width inside the body. For a stylized toy, exaggerate the tires and adjust the arches together.

Check the side profile for stance and overhang, the top for track and wheel clearance, and the end view for symmetry. Preserve deliberate asymmetry such as a driver's seat or side-mounted exhaust.

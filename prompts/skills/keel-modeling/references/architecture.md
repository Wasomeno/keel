# Architecture and modular scenes

Establish a floor datum, a unit system and a grid from the brief. Use one scale cue such as a specified doorway, stair rise or piece of furniture. Keep floor-to-floor height distinct from clear interior height. Include slab thickness in the stack.

## Lay out a room

1. Decide whether dimensions describe clear interior space or the outer envelope. For a 4 m clear span with two 0.15 m walls, the outside span is 4.30 m. Place each wall center half its thickness outside the clear span.
2. Reserve openings and circulation before furnishings. Check door swings, window sill heights, furniture depth and headroom using the dimensions supplied. Flag missing dimensions that affect fit.
3. Choose which walls run through corners. Terminate the other walls at their inner faces to avoid duplicate volumes. Place floors and ceilings on explicit levels.
4. For a cutaway, orient the open side toward the review view. Preserve the full scene when the user asks only to inspect an interior.

## Example facade module

A 4 m wall with a centered 1 m opening, 2.1 m clear height and 2.8 m total height. This example assumes a fresh scene in default meters. The lintel spans only the opening.

```text
west_wall = box(1.5, 0.15, 2.8, at=(-1.25, 0, 1.4))
east_wall = box(1.5, 0.15, 2.8, at=(1.25, 0, 1.4))
lintel = box(1, 0.15, 0.7, at=(0, 0, 2.45))
```

Check the clear width between X = −0.5 and X = 0.5. A lintel that extends down into the opening can look correct from above. Use an elevation as well.

## Repeat and review

Build one bay and inspect its endpoints before repeating it. Derive each position from the original grid to avoid drift. For many identical elements, ask `model_inspect` for topic `scene` to check current grouping and instancing syntax. Verify one pair of adjacent modules before expanding the array.

Review from above for paths and intersections, from an elevation for floor alignment and rhythm, and from iso for roof overhangs and massing. Describe concept geometry as such. A render cannot verify structural performance or code compliance.

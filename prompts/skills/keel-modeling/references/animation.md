# Rigid animation

Inspect the scene first. Build moving components as separate named parts using simple identifiers. Check their dimensions, units and joint centers in the rest pose. Use a checkpoint before replacing motion. This tool animates rigid parts. Skinning, cloth simulation and camera paths are outside its scope.

## Author a clip

Call `model_animate` with the complete set of tracks. Each call replaces the previous clip. Reuse existing tracks from `model_inspect` when adding motion. All tracks share a duration in seconds. Each array of values gives evenly spaced keys including both endpoints. Coordinates use the scene's units and Z-up world axes. Apply tracks in order, so a rotation followed by a translation moves a spinning object.

For a fan with a single rotor centered at (0, 0, 80) and a shaft along Y, use the following arguments in a millimeter scene.

```json
{"duration":1.2,"loop":true,"tracks":[
  {"target":"rotor","property":"rotation","axis":"y","pivot":[0,0,80],"values":[0,360],"easing":"linear"}
]}
```

- Rotation is in degrees about a world-space pivot, defaulting to the origin. Use the actual hinge line for a lid. Give each piece of a rigid assembly the same rotation track and pivot. For a turntable apply the same vertical-axis rotation to every visible part.
- Translation values are offsets from rest along one axis. For a slow hover use Z values [0, 8, 0] with ease-in-out over 3 seconds. For an exploded assembly move each part away from its mounting point and check clearance.
- Use linear easing for continuous spin. Use ease-in-out for starts and stops. A seamless loop needs matching endpoint poses. Add repeated values to hold a pose. For one-shot motion set loop to false.
- Use 2–64 keys per track, up to 64 tracks and 0.05–600 seconds. To remove motion send `{"duration":1,"tracks":[]}` before deleting or renaming animated parts. Reset clears both geometry and animation.

## Review and deliver

Call `model_preview` with a numeric time from zero through duration. For the fan, compare 0 and 0.15 seconds from the front and check the hub from the side. Avoid sampling only identical poses on symmetric rotors. Check the middle and extremes of hinges for clipping. Inspect the transition across a loop boundary. Fix the pivot or timing and render again if a joint drifts. These samples cannot prove continuous collision clearance.

Untimed previews and geometry inspection use the rest pose. Use an informative timed iso poster for the model card. Playback controls live in the canvas. Reduced-motion users start paused.

For requested animated delivery call `model_export` with `{"scene":true,"animated":true,"path":"motion.glb"}`. The GLB stores the motion as a single clip. External players choose their own repeat behavior. Ordinary exports are static.

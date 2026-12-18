# Scenery, light and backgrounds

Use `model_environment` for the 3D canvas after creating a model. Each call replaces the previous setup. Inspect the current settings with `model_inspect` and carry forward overrides you want to keep. Checkpoint before a major change. The environment follows the chat and supports undo, rollback and reset.

## Choose a starting point

| Preset | Use |
| --- | --- |
| canvas | Technical review with the grid. Send only this preset to restore defaults. |
| studio | Product on a seamless neutral backdrop with a soft contact shadow |
| daylight | Clear outdoor color, grass and clouds |
| golden-hour | Warm grazing light, long shadows and a sandy ground |
| night | Cool directional light and a dark sky |
| isometric | Pastel illustration backdrop and quiet shadows. The viewer retains its orbit camera. |

For a cyclist at sunset try this complete tool argument.

```json
{"preset":"golden-hour","ground":"asphalt","sky":"clear","shadows":"soft","fog":0.08,"grid":false}
```

For a clean product render use the following settings.

```json
{"preset":"studio","background":"#B4C7DA","horizon":"#F4F6F9","sun_azimuth":-35,"sun_elevation":50,"ambient":1.6,"grid":false}
```

- Colors use six-digit hex. Set background alone for a solid color. Add horizon for a gradient. Choose clear or cloudy sky for a procedural panorama.
- Ground options are none, studio, grass, sand, asphalt and snow. These are simple surfaces. Use ground_color for a custom color. The floor sits under the lowest scene or motion bound. For modeled terrain choose none if the floor would obscure it.
- Shadows can be soft, hard or none. Set sun_color, sun_intensity (0–8), ambient (0–5), sun_elevation (5–90 degrees) and sun_azimuth (−360 to 360 degrees, from +X toward +Y). Lift ambient light when shadow detail disappears. Raise the light to shorten long shadows.
- Fog ranges from 0 to 1 and scales with scene size. Start near 0.05. Keep the subject clearly separated from the background.

## Compose and verify

Build actual roads, trees, buildings and hills as named Sculta parts. Keep the horizon and background silhouettes away from the subject's most important outline. Use fewer segments on distant props, repeat forms with deliberate variations and avoid distant outliers that shrink the subject when framing. Check where tires or feet meet the road. Inspect the moving subject at its extremes.

Use `model_preview` in iso and a second view after the environment change. Review the shadows, highlights and contrast, including at a small size. If the tool reports a geometry-only fallback, disclose that appearance was not verified. Use the latest successful iso poster for the card.

Lighting, sky, fog and the automatic floor are viewer effects. Ordinary Sculta exports contain geometry only. External GLB players need not reproduce Keel-specific scene settings. Model any physical scenery that must travel with the asset.

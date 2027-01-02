# Riverlight verification

Work is based on Horizon `833aa39ae9668407adead26a92284818d1b135c1` and Angais/Riverlight-Shaders `ce76e9cb053f30464627b318b1bc30d42e873f29`. The public fork's main branch was `f872753031b7a1c78510c65b589e35355b258628` when work began.

## Coverage

| Component | Implemented in this branch | Open before parity |
| --- | --- | --- |
| Shaders | Native WGSL, 258² four-band spectrum compute, Fresnel and refraction, mirror and screen-space tracing, precipitation, daylight and moonlight, sky lookup, volumetric clouds, LabPBR, rock relief, shadow filtering, ambient light, surface and air passes, temporal history, film and bloom | Compare matched frames. Original daylight probes, river history, caustic transport, underwater and dimension-specific rendering, material effects and temporal response still differ. |
| Materials | Pinned release conversion, original maps, textures, models, block states and metadata, plus two Horizon entries | Verify atlas allocation and in-game resolution, model variants, animated materials and resource reload. |
| Landforms | Eight-cell corner patterns and shared vertices, waterline extension, grounded stones, native 32³ light field with up to 63 fixtures | Detailed surface subdivisions, smoothed beds, snow, adaptive transitions, partial-block lamp occlusion and indirect transport require further work. |
| Grove | Trunk rings and branches, bark, canopy and leaf cards | Tree eligibility, crown structures, species, stumps, snow, long-distance transitions and edit refresh require comparison. |
| Understorey | Eighteen sprite layers, habitat selection, fitted roots and folded foliage | Check coverage, species distribution, biome gating, cliffs, distant appearance and movement. |
| Blades | Deterministic mesh candidates, density control, slope exposure, wind and wet droop | The mesh path has far fewer candidates than the original GPU renderer. Dense instancing, curved segments, distance transitions and matched shadows are unfinished. |

No profile is certified visually equivalent. The field and frame effects use Horizon's own renderer interfaces. Preserving the source controls and texture bytes does not establish the same picture.

## Acceptance

1. Capture the Java 26.1.2 reference using Java 25, NeoForge 26.1.2.73, Iris 1.11.3, Sodium 0.9.1, all four original mods and both original packs. Record exact versions and hashes. Use independently copied saves for the newer Horizon client. Inspect the saved terrain and camera anchors before admitting a pair.
2. Capture stock Horizon and this branch on the same RTX 3090, with matched render and simulation distances, FOV, camera, weather, time, animation phase and output size. Disable VSync, FPS caps, generated frames, dynamic resolution and upscaling. Confirm native resolution and pack activation.
3. Compare the near bed, reflected far bank, tree silhouettes, shore contact, shadows, material detail and wind in motion first. Reject regressions and unloaded content. Check night, indoor lamps, clouds, rain, caves, underwater views, villages, forests, grasslands, mountains and fast flight. Test edits, reload, world changes and multiplayer.
4. Only compare warmed runs after visual acceptance. Repeat each scene at 1920×1080, 2560×1440 and 3840×2160 for all four profiles, hold capture load constant, and retain raw frame times. Report average, median, 1% and 0.1% lows, stalls, CPU and GPU frame times, pass timings, RAM and VRAM. Report the stock renderer separately. The headline ratio is the geometric mean of matched Horizon/Java FPS ratios. Missing scenes or quality failures keep the target unverified.

## Reproduction

```powershell
python -B tools/riverlight/test_install.py
cargo test --locked -p horizon-shader-api --lib --test it
cargo test --locked -p horizon-client-render --lib mesher::riverlight
cargo run --locked -p horizon-shader-api --bin horizon-shader -- check riverlight/pack --json
```

Respect the local build and capture queue when running on shared hardware.

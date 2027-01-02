# Riverlight verification

Work is based on Horizon `833aa39ae9668407adead26a92284818d1b135c1` and Angais/Riverlight-Shaders `ce76e9cb053f30464627b318b1bc30d42e873f29`. The public fork's main branch was `f872753031b7a1c78510c65b589e35355b258628` when work began.

## Coverage

| Component | Implemented in this branch | Open before parity |
| --- | --- | --- |
| Shaders | 20 native stages, four wave bands, Fresnel reflection and refraction, projected caustics, screen and mirror rays, hidden bank history, precipitation, daylight and moonlight, sky lookup, clouds, LabPBR, rock relief, filtered shadows, atmospheric scattering, temporal resolve, film, sRGB dither and five-scale bloom | Compare matched frames. Daylight probes, reflected terrain coverage, underwater views, material effects and temporal response still need work. The native mirror and hidden bank do not carry the same data as Iris’s light camera. |
| Materials | Pinned release conversion, original maps, textures, models, block states and metadata, plus two Horizon entries | Verify atlas allocation and in-game resolution, model variants, animated materials and resource reload. |
| Landforms | Eight-cell corner patterns and shared vertices, waterline extension, grounded stones, native 32³ light field with up to 63 fixtures | Detailed surface subdivisions, smoothed beds, snow, adaptive transitions, partial-block lamp occlusion and indirect transport require further work. |
| Grove | Trunk rings and branches, bark, canopy and leaf cards | Tree eligibility, crown structures, species, stumps, snow, long-distance transitions and edit refresh require comparison. |
| Understorey | Eighteen sprite layers, habitat selection, fitted roots and folded foliage | Check coverage, species distribution, biome gating, cliffs, distant appearance and movement. |
| Blades | Indexed, instanced ribbons on terrain patches with density and distance controls, wind, rain, slope exposure and a separate shadow draw | Compare coverage at transitions, wind phase, shoreline reflections and shadow edges. The planar reflection pass only draws solid terrain. |

No profile is certified visually equivalent. The field and frame effects use Horizon's own renderer interfaces. Preserving the source controls and texture bytes does not establish the same picture.

## What is checked

- All 29 controls on the four original shader screens are present. Each profile writes the same 12 values as the corresponding original preset. The choice values are stored by index in Horizon.
- The shader API and installer tests cover file limits, conversion, saved choices and rejection of changed input. The shader checker also validates a separate archive round trip.
- The renderer tests exercise shared bank vertices, waterline extensions, trunk rings, roots, growth curves, block edits, pack removal, indexed blade draws and shadow draws. A separate test asks the graphics backend to build the full pack with the original textures.
- A valid pack can still exceed the cost estimates for a stage. Check the warnings on your GPU. Neither a static cost estimate nor a successful pipeline compilation measures a rendered frame.

## Acceptance

1. Capture the Java 26.1.2 reference using Java 25, NeoForge 26.1.2.73, Iris 1.11.3, Sodium 0.9.1, all four original mods and both original packs. Record exact versions and hashes. Use independently copied saves for the newer Horizon client. Inspect the saved terrain and camera anchors before admitting a pair.
2. Capture stock Horizon and this branch on the same RTX 3090, with matched render and simulation distances, FOV, camera, weather, time, animation phase and output size. Disable VSync, FPS caps, generated frames, dynamic resolution and upscaling. Confirm native resolution and pack activation.
3. Compare the near bed, reflected far bank, tree silhouettes, shore contact, shadows, material detail and wind in motion first. Reject regressions and unloaded content. Check night, indoor lamps, clouds, rain, caves, underwater views, villages, forests, grasslands, mountains and fast flight. Test edits, reload, world changes and multiplayer.
4. Only compare warmed runs after visual acceptance. Repeat each scene at 1920×1080, 2560×1440 and 3840×2160 for all four profiles, hold capture load constant, and retain raw frame times. Report average, median, 1% and 0.1% lows, stalls, CPU and GPU frame times, pass timings, RAM and VRAM. Report the stock renderer separately. The headline ratio is the geometric mean of matched Horizon/Java FPS ratios. Missing scenes or quality failures keep the target unverified.

## Reproduction

```powershell
python -B tools/riverlight/test_install.py
cargo test --locked -p horizon-shader-api --lib --test it
$env:HORIZON_GPU_TESTS_REQUIRE_ADAPTER = '1'
cargo test --locked -p horizon-client-render --lib riverlight -- --nocapture
cargo run --locked -p horizon-shader-api --bin horizon-shader -- check riverlight/pack --json
```

Use a complete checkout for the renderer test. The adapter requirement turns a missing GPU into a failure. The [Windows and Vulkan jobs](https://github.com/TheApple05/horizon/actions/workflows/riverlight.yml?query=branch%3Ariverlight) use separate runners for the game, shader tools and Mesa software Vulkan.

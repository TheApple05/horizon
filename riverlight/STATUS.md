# Riverlight verification

Work is based on Horizon `833aa39ae9668407adead26a92284818d1b135c1` and Angais/Riverlight-Shaders `ce76e9cb053f30464627b318b1bc30d42e873f29`. The public fork's main branch was `f872753031b7a1c78510c65b589e35355b258628` when work began.

## Coverage

| Component | Implemented in this branch | Open before parity |
| --- | --- | --- |
| Shaders | 21 native stages, four wave bands, Fresnel reflection and refraction, projected caustics, screen and mirror rays, hidden bank history, precipitation, daylight and moonlight, sky lookup, clouds, six directional daylight moments, two-sided foliage, wet films, LabPBR, rock relief, filtered shadows, atmospheric scattering, temporal resolve, film, sRGB dither and five-scale bloom | Compare matched frames. Indoor bounce, reflected terrain coverage, underwater views, material effects and temporal response still need work. The native mirror and hidden bank do not carry the same data as Iris’s light camera. |
| Materials | Pinned release conversion, original maps, textures, models, block states and metadata, plus two Horizon entries | Check additional hardware, model variants, animated materials and resource reload. |
| Landforms | Eight-cell corner patterns and shared vertices, waterline extension and overhang locks, 5×5 filtered bed heights, grounded stones, native 32³ light field with up to 63 fixtures | Detailed surface subdivisions, analytic bed normals and visibility, snow, adaptive transitions, partial-block lamp occlusion and indirect transport require further work. |
| Grove | Trunk rings and branches, bark, canopy and leaf cards | Tree eligibility, crown structures, species, stumps, snow, long-distance transitions and edit refresh require comparison. |
| Understorey | Eighteen sprite layers, habitat selection, fitted roots and folded foliage | Check coverage, species distribution, biome gating, cliffs, distant appearance and movement. |
| Blades | Indexed, instanced ribbons on terrain patches with density and distance controls, wind, rain, slope exposure and a separate shadow draw | Compare coverage at transitions, wind phase, shoreline reflections and shadow edges. The planar reflection pass only draws solid terrain. |

No profile is certified visually equivalent. The field and frame effects use Horizon's own renderer interfaces. Preserving the source controls and texture bytes does not establish the same picture.

## Runs on this branch

| Run | What it established |
| --- | --- |
| [Horizon self-check](https://github.com/TheApple05/horizon/actions/runs/53247187336) | All 11 jobs passed on the renderer revision below. |
| [Windows shader tools and installer](https://github.com/TheApple05/horizon/actions/runs/53246765201/job/164894525495) | 252 shader tests passed, 8 daily tests ignored and 6 installer tests passed. The packaged shader and loose files matched. |
| [Windows game and control tool](https://github.com/TheApple05/horizon/actions/runs/53246765201/job/164896531126) | The client and control tool built. All 16 Riverlight renderer tests passed. The local Windows run below used this artifact. |
| [Required Vulkan adapter on Linux](https://github.com/TheApple05/horizon/actions/runs/53246765201/job/164894525722) | 46 tests passed and 2 stock tests were ignored. Coverage includes the full pipeline, visible and occluded sky, waterline locks, shared bed vertices and remeshing after edits. The adapter runs in software. |

The Windows shader job and local pack at `862a38e275f80de0e857f1292967964d2d938f16` produced shader SHA-256 `f0cd6dfaa7ba785a7fa02fa09c1d6501176a562705192c4eced64d890c9f0bee`. The local converted material ZIP has SHA-256 `f319cffb414fa92d2016f0df0f29e82b0c8acaffe611d1371a44eedccc422899`.

### Windows river scene

The [sunrise frame](morning.png) comes directly from the Windows client at the revision above. The River preset ran offscreen on an RTX 3090 with Vulkan at native 1920×1080, eight chunks of render distance and six of simulation distance. Both block colour and LabPBR loaded 1,456 layers at 512 px. After the terrain rebuild, the copied world had 329 chunks loaded, none pending and 2,037 resident sections.

The river bend drew 185 sections in clear weather and in rain. A fixed camera produced 24 distinct frames of rippling water. The export clock was 30 frames per second and the live client was capped for the check. Neither value measures throughput.

The close views still show a sharp change in bed shading, faceted slopes and stretched bark on some branches. A thin blue seam crosses part of the distant reflection at sunrise. The [author’s river view](https://github.com/Angais/Riverlight-Shaders/blob/ce76e9cb053f30464627b318b1bc30d42e873f29/notes/images/river.jpg) shows a different landscape. A matched Java recording and uncapped timings remain outstanding.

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

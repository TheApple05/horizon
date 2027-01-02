# Local Riverlight reference driver

This source targets Minecraft Java 26.1.2, NeoForge 26.1.2.73, Iris 1.11.3, Sodium 0.9.1 and the four Riverlight 1.0.0 mods. Only use a disposable local game directory containing the original packs. It changes game rules, time, weather, creative flight and player location in that world. The driver does nothing without an explicit benchmark plan.

## Build and launch

Use the isolated [Riverlight benchmark source set](../../../mods/horizon/src/riverlight-bench). Compile its Reference.java with JDK 25 and `-proc:none`. Put the patched client, matching NeoForge universal, FML, event bus, game libraries and Iris on the compiler classpath. Package the resulting dev/horizonlab/riverlight classes and the contents of resources/ at the JAR root. Install only that JAR in the isolated game’s mods folder alongside the reference mods.

Keep the local game in normal windowed mode. A supervisor can create an isolated Windows desktop with [CreateDesktopW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-createdesktopw) and start the game on it using [STARTUPINFOW.lpDesktop](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/ns-processthreadsapi-startupinfow). Never switch desktops or minimize the window. Keep the desktop handle alive until the process exits. Confirm the expected physical GPU, framebuffer size and frame pacing from actual output before accepting timing evidence. A graphics driver can still limit presentation in the background.

Use the normal NeoForge launcher arguments and add `-Driverlight.bench=S:\path\to\fresh-run\plan.json` to the JVM options. Omit quick play. Set the expected options in the isolated game’s options.txt before launch, including the matching Minecraft data version and the intended distances.

```text
resourcePacks:["vanilla","file/RiverlightMaterials-1.0.zip"]
pauseOnLostFocus:false
onboardAccessibility:false
inactivityFpsLimit:"minimized"
enableVsync:false
maxFps:260
fov:0.0
fovEffectScale:0.0
bobView:false
```

Set config/iris.properties in the same game directory.

```properties
shaderPack=Riverlight-1.0.zip
enableShaders=true
```

## First capture

Copy [scenes.json](scenes.json) into a fresh output folder. It creates the seed 1234 overworld with commands enabled and visits the three comparison sites at 1920×1080, render distance 8 and simulation distance 6. Choose the River preset on both clients. The driver refuses to overwrite an existing save or a previous journal. It may remove window decorations to reach the requested framebuffer size. It changes the HUD and closes the game after the run.

Check the PNG files, the shader and pack names, and the final `done` event in `events.jsonl`. Wait for a clean exit. Make independent copies of the resulting world for each renderer. The newer Horizon client will report missing Java mods on opening a NeoForge save. Use a backup of this fixture only. The two games may simulate the same mobs differently even with new spawning disabled.

## Static measurements

On a fresh copy change `mode` to `open` and `seconds` to 20. Leave both clients uncapped, with VSync off, and use the same output size, scene coordinates, projection and game rules. Use the camera eye coordinates directly with Horizon’s `camera pose X Y Z YAW PITCH --fov FOV` after moving the player. Wait for all terrain to finish loading and the shader pack to activate. Hide the HUD before the image check. Save the JSON response from `bench 20 raw` separately for each scene. Use a second profiling run for pass timings.

After the chunks and camera settle, the driver captures the main framebuffer on the NeoForge post-render event. It then waits for readback and two additional stable seconds. During sampling it records consecutive pre-render frame intervals using System.nanoTime. These include client ticks, rendering, presentation waits and stalls. An individual sample has `frame_ns` and `elapsed_ns`. Compute average FPS as `1e9 * len(frame_ns) / elapsed_ns`. Report percentiles of individual frame durations in milliseconds. Discard any run with a failed event, incomplete output, unexpected frame cap, mismatched scene or missing final done event.

The driver verifies the seed, key game rules, camera, time, rain and thunder levels, resource pack selection, Iris activation, optional viewport and distance constraints, and in-game throttle state. Check the PNG independently for geometry, lighting, material and camera agreement before comparing rates. Sampling is stationary. Motion needs its own check.

API checks used the installed client and mod signatures, the [NeoForge 26.1.2.73 sources](https://maven.neoforged.net/releases/net/neoforged/neoforge/26.1.2.73/neoforge-26.1.2.73-sources.jar), [NeoForge render patch](https://github.com/neoforged/NeoForge/blob/26.1.x/patches/net/minecraft/client/Minecraft.java.patch) and [Iris](https://github.com/IrisShaders/Iris/blob/26.1/common/src/main/java/net/irisshaders/iris/Iris.java).

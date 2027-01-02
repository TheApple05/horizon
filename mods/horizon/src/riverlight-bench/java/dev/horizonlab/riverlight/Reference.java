package dev.horizonlab.riverlight;

import com.google.gson.Gson;
import com.mojang.blaze3d.platform.FramerateLimitTracker.FramerateThrottleReason;
import com.mojang.blaze3d.systems.RenderSystem;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.HashSet;
import java.util.concurrent.CompletableFuture;
import net.irisshaders.iris.Iris;
import net.irisshaders.iris.api.v0.IrisApi;
import net.minecraft.client.Minecraft;
import net.minecraft.client.Screenshot;
import net.minecraft.client.gui.screens.TitleScreen;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.LevelSettings;
import net.minecraft.world.level.WorldDataConfiguration;
import net.minecraft.world.level.gamerules.GameRules;
import net.minecraft.world.level.levelgen.WorldOptions;
import net.minecraft.world.level.levelgen.presets.WorldPresets;
import net.minecraft.world.phys.Vec3;
import net.neoforged.api.distmarker.Dist;
import net.neoforged.fml.ModList;
import net.neoforged.fml.common.Mod;
import net.neoforged.neoforge.client.event.RenderFrameEvent;
import net.neoforged.neoforge.common.NeoForge;

/** Offline reference fixture. No connection or activity without an explicit local benchmark script. */
@Mod(value = "riverlight_reference", dist = Dist.CLIENT)
public final class Reference {
    private static final Gson JSON = new Gson();
    private static final String SHADER = "Riverlight-1.0.zip";
    private static final String MATERIALS = "file/RiverlightMaterials-1.0.zip";
    private static final Set<String> MODS = Set.of("iris", "sodium", "riverlight_landforms",
        "riverlight_grove", "riverlight_understorey", "riverlight_blades");
    private enum State { TITLE, JOIN, RULES, ARRIVE, SETTLE, SNAP, READBACK, RECOVER, MEASURE, DONE }

    private static final class Plan {
        String mode = "create";
        String world = "Riverlight";
        long seed = 1234;
        double settle = 10, seconds = 0, timeout = 300;
        int width, height, distance, simulation;
        Scene[] scenes;
    }
    private static final class Scene {
        String name;
        int time = 4800;
        String weather = "clear";
        double[] eye;
        float yaw = 0, pitch = 10;
        Float fov;
        Double seconds;
    }

    private State state = State.TITLE;
    private Plan plan;
    private Path directory, journal;
    private int index;
    private Scene scene;
    private Vec3 target, eye;
    private double seconds;
    private long entered, checkAt, stableSince, frameStart, previous;
    private int lastChunks = -1, frameCount;
    private long[] intervals;
    private CompletableFuture<Void> imageWritten;
    private CompletableFuture<Boolean> rules;

    public Reference() throws IOException {
        String config = System.getProperty("riverlight.bench");
        if (config == null) return;
        Path script = Path.of(config).toAbsolutePath();
        directory = script.getParent();
        plan = JSON.fromJson(Files.readString(script), Plan.class);
        require(Set.of("create", "open").contains(plan.mode), "mode must be create or open");
        require(plan.world.matches("[A-Za-z0-9_-]{1,48}"), "invalid world name");
        require(plan.timeout > 0 && plan.settle >= 0 && plan.scenes.length > 0, "invalid plan");
        Set<String> names = new HashSet<>();
        for (Scene s : plan.scenes) {
            require(s.name.matches("[A-Za-z0-9_-]{1,64}") && names.add(s.name.toLowerCase(Locale.ROOT)),
                "invalid or duplicate scene name");
            require(!Files.exists(directory.resolve(s.name + ".png")), "use a fresh output directory");
            require(s.eye == null || s.eye.length == 3, "eye must have three coordinates");
            require(s.time >= 0 && s.time < 24000 && s.pitch >= -90 && s.pitch <= 90, "invalid time or pitch");
            require(Set.of("clear", "rain", "thunder").contains(s.weather), "invalid weather");
            require((s.seconds == null ? plan.seconds : s.seconds) >= 0, "negative duration");
        }
        journal = Files.createFile(directory.resolve("events.jsonl"));
        enter(State.TITLE);
        emit("initialized", Map.of("world", plan.world, "seed", plan.seed, "mode", plan.mode));
        NeoForge.EVENT_BUS.addListener(RenderFrameEvent.Pre.class, e -> onFrame(false));
        NeoForge.EVENT_BUS.addListener(RenderFrameEvent.Post.class, e -> onFrame(true));
    }

    private void enter(State next) {
        state = next;
        entered = System.nanoTime();
        lastChunks = -1;
        stableSince = checkAt = 0;
    }

    private void onFrame(boolean post) {
        if (state == State.DONE) return;
        long now = System.nanoTime();
        Minecraft mc = Minecraft.getInstance();
        try {
            if (post) {
                if (state == State.SNAP) screenshot(mc);
                return;
            }
            if (state != State.MEASURE && (now - entered) * 1e-9 > plan.timeout) {
                throw new IllegalStateException("timeout at " + state + ", screen=" +
                    (mc.screen == null ? "none" : mc.screen.getClass().getSimpleName()) +
                    ", chunks=" + lastChunks + ", " + (mc.level == null ? "" : diagnostics(mc)));
            }
            switch (state) {
                case TITLE -> {
                    if (mc.screen instanceof TitleScreen && mc.getOverlay() == null) begin(mc);
                }
                case JOIN -> {
                    if (inWorld(mc)) setup(mc);
                }
                case RULES -> {
                    if (inWorld(mc) && rules.isDone()) {
                        require(rules.join(), "seed or game rules do not match");
                        position(mc.player);
                    }
                }
                case ARRIVE -> {
                    if (inWorld(mc) && target.distanceToSqr(mc.player.position()) < .1) {
                        hold(mc.player);
                        enter(State.SETTLE);
                    }
                }
                case SETTLE, RECOVER -> {
                    if (!inWorld(mc)) { stableSince = 0; return; }
                    hold(mc.player);
                    if (now < checkAt) return;
                    checkAt = now + 100_000_000L;
                    int chunks = mc.level.getChunkSource().getLoadedChunksCount();
                    if (chunks != lastChunks || !ready(mc)) {
                        lastChunks = chunks;
                        stableSince = 0;
                        return;
                    }
                    if (stableSince == 0) stableSince = now;
                    double delay = state == State.SETTLE ? Math.max(1, plan.settle) : 2;
                    if ((now - stableSince) * 1e-9 < delay) return;
                    validate(mc);
                    if (state == State.SETTLE) enter(State.SNAP);
                    else {
                        frameCount = 0;
                        intervals = new long[1 << 20];
                        emit("start", diagnostics(mc));
                        enter(State.MEASURE);
                        frameStart = previous = System.nanoTime();
                    }
                }
                case READBACK -> {
                    if (!imageWritten.isDone()) return;
                    imageWritten.join();
                    emit("screenshot", Map.of("file", scene.name + ".png"));
                    if (seconds > 0) enter(State.RECOVER);
                    else advance(mc);
                }
                case MEASURE -> {
                    // Successive pre-render timestamps include presentation, client ticks and stalls.
                    // No disk I/O, image readback or array growth inside the measured interval.
                    require(frameCount < intervals.length, "frame capacity exceeded");
                    intervals[frameCount++] = now - previous;
                    previous = now;
                    require(inWorld(mc) && cameraMatches(mc) && !throttled(mc) && !Iris.isFallback(),
                        "camera, window, scene or render pipeline changed during measurement");
                    if ((now - frameStart) * 1e-9 >= seconds) {
                        validate(mc);
                        var record = diagnostics(mc);
                        record.put("elapsed_ns", now - frameStart);
                        record.put("frame_ns", Arrays.copyOf(intervals, frameCount));
                        emit("sample", record);
                        intervals = null;
                        advance(mc);
                    }
                }
                default -> {}
            }
        } catch (RuntimeException | LinkageError ex) {
            fail(mc, ex.toString());
        }
    }

    private void begin(Minecraft mc) {
        for (String mod : MODS) require(ModList.get().isLoaded(mod), "missing " + mod);
        Path save = mc.gameDirectory.toPath().resolve("saves").resolve(plan.world);
        var gpu = RenderSystem.getDevice();
        emit("title", Map.of("gpu", gpu.getRenderer(), "vendor", gpu.getVendor(),
            "backend", gpu.getBackendName(), "driver", gpu.getVersion(),
            "packs", mc.getResourcePackRepository().getSelectedIds()));
        var window = mc.getWindow();
        if (plan.width > 0 && plan.height > 0 &&
            (window.getWidth() != plan.width || window.getHeight() != plan.height)) {
            emit("resize", Map.of("width",window.getWidth(),"height",window.getHeight()));
            // The Windows work area can force a shorter decorated framebuffer at startup.
            long handle = window.handle();
            org.lwjgl.glfw.GLFW.glfwSetWindowAttrib(handle,org.lwjgl.glfw.GLFW.GLFW_DECORATED,0);
            org.lwjgl.glfw.GLFW.glfwSetWindowPos(handle,0,0);
            org.lwjgl.glfw.GLFW.glfwSetWindowSize(handle,plan.width,plan.height);
        }
        mc.options.hideGui = true;
        enter(State.JOIN);
        if ("create".equals(plan.mode)) {
            require(!Files.exists(save), "world already exists");
            var settings = new LevelSettings(plan.world, GameType.CREATIVE,
                LevelSettings.DifficultySettings.DEFAULT, true, WorldDataConfiguration.DEFAULT);
            mc.createWorldOpenFlows().createFreshLevel(plan.world, settings,
                new WorldOptions(plan.seed, true, false), WorldPresets::createNormalWorldDimensions, mc.screen);
        } else {
            require(Files.isRegularFile(save.resolve("level.dat")), "world not found");
            mc.createWorldOpenFlows().openWorld(plan.world, () -> fail(mc, "opening world cancelled"));
        }
    }

    private void setup(Minecraft mc) {
        require(mc.isSingleplayer() && mc.hasSingleplayerServer() && mc.player.isCreative(),
            "only an isolated creative single-player world is supported");
        scene = plan.scenes[index];
        seconds = scene.seconds == null ? plan.seconds : scene.seconds;
        LocalPlayer player = mc.player;
        eye = scene.eye == null ? player.getEyePosition() : new Vec3(scene.eye[0], scene.eye[1], scene.eye[2]);
        target = eye.subtract(0, player.getEyeHeight(), 0);
        var server = mc.getSingleplayerServer();
        rules = server.submit(() -> {
            if (server.overworld().getSeed() != plan.seed) return false;
            var r = server.overworld().getGameRules();
            for (var rule : java.util.List.of(GameRules.ADVANCE_TIME, GameRules.ADVANCE_WEATHER, GameRules.SPAWN_MOBS)) {
                r.set(rule, false, server);
                if (r.get(rule)) return false;
            }
            return true;
        });
        enter(State.RULES);
    }

    private void position(LocalPlayer player) {
        if (!player.getAbilities().flying) {
            player.getAbilities().flying = true;
            player.onUpdateAbilities();
        }
        player.connection.sendCommand("time set " + scene.time);
        player.connection.sendCommand("weather " + scene.weather);
        player.connection.sendCommand(String.format(Locale.ROOT, "tp @s %.8f %.8f %.8f %.4f %.4f",
            target.x, target.y, target.z, scene.yaw, scene.pitch));
        emit("positioning", Map.of("eye", coords(eye), "yaw", scene.yaw, "pitch", scene.pitch,
            "time", scene.time, "weather", scene.weather, "seconds", seconds));
        enter(State.ARRIVE);
    }

    private void hold(LocalPlayer player) {
        if (!player.getAbilities().flying) {
            player.getAbilities().flying = true;
            player.onUpdateAbilities();
        }
        player.setPos(target);
        player.setDeltaMovement(Vec3.ZERO);
        player.setYRot(scene.yaw);
        player.setXRot(scene.pitch);
        player.setOldPosAndRot();
    }

    private boolean inWorld(Minecraft mc) {
        return mc.level != null && mc.player != null && mc.screen == null
            && mc.getOverlay() == null && !mc.isPaused();
    }

    private boolean ready(Minecraft mc) {
        if (!mc.levelRenderer.hasRenderedAllSections() || !cameraMatches(mc)) return false;
        var center = mc.player.chunkPosition();
        int radius = Math.max(1, mc.options.getEffectiveRenderDistance() - 1);
        for (int x = -radius; x <= radius; ++x) {
            for (int z = -radius; z <= radius; ++z) {
                if (x * x + z * z <= radius * radius
                    && !mc.level.getChunkSource().hasChunk(center.x()+x, center.z()+z)) return false;
            }
        }
        return true;
    }

    private boolean cameraMatches(Minecraft mc) {
        var camera = mc.gameRenderer.getMainCamera();
        float expectedFov = scene.fov == null ? mc.options.fov().get().floatValue() : scene.fov;
        return camera.position().distanceToSqr(eye) <= .0001
            && Math.abs(Math.IEEEremainder(camera.yRot()-scene.yaw, 360)) <= .05
            && Math.abs(camera.xRot()-scene.pitch) <= .05
            && Math.abs(camera.getFov()-expectedFov) <= .1;
    }

    private static boolean throttled(Minecraft mc) {
        return mc.getWindow().isMinimized() || mc.getWindow().isIconified()
            || mc.getFramerateLimitTracker().getThrottleReason() != FramerateThrottleReason.NONE;
    }

    private void validate(Minecraft mc) {
        require(inWorld(mc) && cameraMatches(mc), "inactive scene or camera mismatch");
        require(SHADER.equals(Iris.getCurrentPackName()) && !Iris.isFallback()
            && IrisApi.getInstance().isShaderPackInUse(), "Riverlight shader not active");
        require(mc.getResourcePackRepository().getSelectedIds().contains(MATERIALS), "materials not active");
        require(!throttled(mc), "window minimized or framerate throttled");
        require(plan.width == 0 || mc.getWindow().getWidth() == plan.width, "width mismatch");
        require(plan.height == 0 || mc.getWindow().getHeight() == plan.height, "height mismatch");
        require(plan.distance == 0 || mc.options.getEffectiveRenderDistance() == plan.distance, "render distance");
        require(plan.simulation == 0 || mc.options.simulationDistance().get() == plan.simulation, "simulation distance");
        require(Math.floorMod(mc.level.getOverworldClockTime(), 24000L) == scene.time, "time mismatch");
        boolean clear = scene.weather.equals("clear");
        require(Math.abs(mc.level.getRainLevel(1) - (clear ? 0 : 1)) < .01, "rain mismatch");
        require(Math.abs(mc.level.getThunderLevel(1) - (scene.weather.equals("thunder") ? 1 : 0)) < .01,
            "thunder mismatch");
        if (seconds > 0) require(!mc.options.enableVsync().get()
            && mc.getFramerateLimitTracker().getFramerateLimit() >= 260, "frame cap or VSync enabled");
    }

    private void screenshot(Minecraft mc) {
        validate(mc);
        emit("capture", diagnostics(mc));
        Path output = directory.resolve(scene.name + ".png");
        imageWritten = new CompletableFuture<>();
        enter(State.READBACK);
        Screenshot.takeScreenshot(mc.getMainRenderTarget(), image -> {
            try (image) {
                require(image.getWidth() == mc.getWindow().getWidth()
                    && image.getHeight() == mc.getWindow().getHeight(), "capture dimensions mismatch");
                image.writeToFile(output);
            } catch (Exception e) {
                imageWritten.completeExceptionally(e);
                return;
            }
            imageWritten.complete(null);
        });
    }

    private void advance(Minecraft mc) {
        if (++index < plan.scenes.length) {
            setup(mc);
        } else {
            enter(State.DONE);
            emit("done", Map.of("scenes", index));
            mc.stop();
        }
    }

    private static double[] coords(Vec3 p) { return new double[]{p.x, p.y, p.z}; }

    private Map<String,Object> diagnostics(Minecraft mc) {
        var result = new LinkedHashMap<String,Object>();
        var camera = mc.gameRenderer.getMainCamera();
        result.put("eye", coords(camera.position()));
        result.put("yaw", camera.yRot());
        result.put("pitch", camera.xRot());
        result.put("fov", camera.getFov());
        result.put("width", mc.getWindow().getWidth());
        result.put("height", mc.getWindow().getHeight());
        result.put("paused", mc.isPaused());
        result.put("throttle", mc.getFramerateLimitTracker().getThrottleReason().name());
        result.put("fps_limit", mc.getFramerateLimitTracker().getFramerateLimit());
        result.put("vsync", mc.options.enableVsync().get());
        result.put("distance", mc.options.getEffectiveRenderDistance());
        result.put("simulation", mc.options.simulationDistance().get());
        result.put("chunks", mc.level.getChunkSource().getLoadedChunksCount());
        result.put("sections", mc.levelRenderer.getSectionStatistics());
        result.put("clock", mc.level.getOverworldClockTime());
        result.put("rain", mc.level.getRainLevel(1));
        result.put("thunder", mc.level.getThunderLevel(1));
        result.put("iris", Iris.getCurrentPackName());
        result.put("fallback", Iris.isFallback());
        result.put("packs", mc.getResourcePackRepository().getSelectedIds());
        return result;
    }

    private static void require(boolean value, String error) {
        if (!value) throw new IllegalStateException(error);
    }

    private void fail(Minecraft mc, String reason) {
        try {
            if (mc.level != null) emit("sceneError", diagnostics(mc));
            emit("failed", Map.of("state", state.name(), "reason", reason));
        } finally {
            enter(State.DONE);
            mc.stop();
        }
    }

    private void emit(String event, Map<String,?> fields) {
        var row = new LinkedHashMap<String,Object>();
        row.put("event",event);
        row.put("epoch_ms", System.currentTimeMillis());
        if (scene != null) row.put("scene",scene.name);
        row.putAll(fields);
        try {
            Files.writeString(journal, JSON.toJson(row) + "\n", StandardOpenOption.APPEND);
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
    }
}

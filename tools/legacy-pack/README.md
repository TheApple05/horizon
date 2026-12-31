# Forge 1.16.5 compatibility experiments

This branch targets [Skyline multiversion](https://github.com/Antsahw/Skyline/tree/fdd952940956dc9085532e599257903cab8f22f8). The host game is still 26.3. No complete Forge pack or 1.16.5 server connection is supported. Use a disposable profile. Never open an old world with this build.

The client accepts `--legacy-movement 1.16.5` to select experimental keyboard, velocity and sprint rules for the process. This flag leaves the rest of the simulation, registries, save format and network protocol unchanged. Do not use it to connect to a server that expects other movement rules.

## Inspect a pack

Build the command line tool from this folder with `cargo build --locked`. Its isolated Cargo workspace pins [Decaf](https://github.com/Solenopsisbot/decaf/tree/381e4ee66c0864bed83f07313ffaa1d3cfbb10b6/crates/horizon-native-java). The normal client never starts a JVM for these experiments.

```powershell
$tool = ".\target\debug\skyline-legacy.exe"
& $tool inspect "path\to\pack.zip"
& $tool inspect "path\to\pack.mrpack"
& $tool inspect "path\to\instance"
```

If using CARGO_TARGET_DIR, look in its debug directory. The reader accepts a root manifest for CurseForge, Modrinth, CurseForge instances or Prism. It reports declared requirements, loader and version, missing local paths where known, and SHA-256 for installed JARs and supported script types. It does not contact providers, unpack files, execute pack code or conclude that a pack is playable. Project and file IDs still require authorized resolution. Expected Modrinth hashes come from the index. A receipt for a local file alone does not prove its relationship to a remote project.

## Use the Crazy Craft Updated archive

Prism Launcher 12 accepts the official CurseForge link below. The pack must still download its dependencies through the provider. Keep the original ZIP and any installed instance unchanged.

```powershell
& $prism --import 'curseforge://install?addonId=466761&fileId=10478344'
& $tool inspect $zip
& $tool inspect $instance
& $tool export-ccu-116 $zip "$scratch\ccu.hmod"
& $tool export-core-116 $zip $instance "$scratch\core.hmod"
& $tool deferred-116 $forge $iron $chaos
```

The [regular 0.13.6 client](https://www.curseforge.com/minecraft/modpacks/crazy-craft-updated/files/10478344) has an empty version string in manifest.json. Inspection returns a null display version and retains all 336 required project and file IDs. The export verifies the archive digest before using its release label. It reads two KubeJS registry scripts as a limited declarative format. The remaining JavaScript and CraftTweaker scripts are outside this import. The local package includes the user's pack textures. Keep it private and use a fresh offline test world. Its `kubejs` namespace conflicts with other packages using that ID.

For the extra recipe, point `$instance` to the Prism instance directory containing mmc-pack.json. The second export checks the installed Forge profile, the original KubeJS recipe script and the Chaos Awakens archive. It uses the two original item models, labels and textures with an iron ingot template and translates the pack's shapeless Ultimate Core recipe. This check covers only the inputs it consumes. The ingots do not have mod-specific behavior or an acquisition path. Use both `--dev-mod <ccu.hmod> --dev-mod <core.hmod>` on a new offline test save without other mods using those namespaces. Put one Titanium Ingot and one Uranium Ingot in separate inventory crafting slots.

### Forge deferred registrations

The separate `deferred-116` check expects [Forge 36.2.35 universal](https://maven.minecraftforge.net/net/minecraftforge/forge/1.16.5-36.2.35/forge-1.16.5-36.2.35-universal.jar), [Iron Chests 11.2.21](https://www.curseforge.com/minecraft/mc-mods/iron-chests/files/3543538) and [Chaos Awakens 0.12.1.1](https://www.curseforge.com/minecraft/mc-mods/chaos-awakens/files/5693141). It verifies all three archives, checks Forge signatures and uses Decaf to run four mod registry class initializers against a small Rust implementation of deferred registration. Decaf runs the original suppliers for 11 container types and 177 sound events, including Forge's container creation helper. Rust records constructor arguments and verifies the identity of each returned object. It preserves both registry IDs and sound locations in order. Two Robo Pounder events have a location that differs from the registry name.

The eight Iron Chests tile entity suppliers depend on blocks and stay queued. All objects are local to this diagnostic. It does not attach them to a live game, execute the returned menu factories, play audio or implement a complete event bus. Only the exact pinned classes are accepted.

## Check original code

Use local, unmodified inputs. The SHA-256 checks in the Rust tool pin each executable input. The test references are separate Java programs. They must run only with trusted libraries, outside the game instance. Use JDK 17 and a clean directory. The classpath needs the 1.16.5 client and its runtime dependencies, plus ASM and ASM Commons 9.10.1 for keyboard and rotation. Use a supported Log4j version. The game JAR, mod JAR, configuration archive, dependencies and mappings are never shipped here.

- Use the official 1.16.5 client from your launcher, SHA-1 `37fd3c903861eeff3bc24b71eed48f828b5269c8`.
- Use [Chaos Awakens 1.16.5-0.12.1.1 on Modrinth](https://modrinth.com/mod/chaos-awakens/version/D8TZ4Jco). Other archives with the same label can have different bytes. This independent fixture does not establish which build Crazy Craft Updated includes.
- Use [Forge MCPConfig 1.16.5](https://maven.minecraftforge.net/de/oceanlabs/mcp/mcp_config/1.16.5/mcp_config-1.16.5.zip), SHA-1 `a81464c686be42933aacac7898f8c0d50edccf51`.

The following PowerShell 7 examples take absolute paths in `$tool`, `$bridge` (tools/java_bridge), `$client`, `$mcp`, `$chaos` and a trusted classpath in `$cp`. Write reference output as UTF-8 without a BOM.

```powershell
java -cp $cp "$bridge\Combat116Reference.java" > combat.tsv
java -cp $cp "$bridge\Rotation116Reference.java" $chaos > rotation.tsv
java -cp $cp "$bridge\Seed116Reference.java" $chaos > seeds.tsv
java -cp $cp "$bridge\Keyboard116Reference.java" $client > keyboard.tsv
& $tool link-116 $client $mcp $chaos > linkage.json
& $tool combat-116 $client combat.tsv
& $tool rotation-116 $client $mcp $chaos rotation.tsv
& $tool seed-116 $chaos seeds.tsv
& $tool crop-116 $chaos
& $tool export-soils-116 $chaos soils.hmod
```

- Combat compares both overloads in the client bytecode with the original Java results and Horizon's production `combat_rules.rs`. The Rust host supplies the clamp operation. There is no weapon or enchantment modifier in these calls.
- Rotation links a static Chaos Awakens controller method through the Forge name and full descriptor to two field-independent methods in the client. The Java reference remaps names in memory. The Rust side reads TSRG v1 and interprets a closed set of verified methods. The rest of the math class, including its table initializer, is outside this test. Unknown host calls fail.
- Seeds checks the argument-only `@ModifyVariable` hook at the head of the noise generator constructor. It compares the 64-bit return and static field before and after each call across two fresh hosts. The reference isolates the two original methods and their field in memory. This runs the callback independently of world creation. The codec, constructor weaving and terrain are outside the test.
- Keyboard feeds every direction combination to the original keyboard tick with slow movement on and off. Only its settings and key source are substituted. Compare the output to `crates/horizon-client/src/legacy_rules/keyboard_116.tsv`.
- Crops verifies the Mixin configuration, injection point, refmap, farmable tag and callback. A null override means the original placement rule still runs. The export turns this one tag-dependent decision into static extra crop supports and two farmland templates with items. It contains no original textures or Java classes. It cannot reproduce custom tick logic, runtime tag changes, growth, drying or trampling. The shared host crop tag can also affect newer plants. Never enable this experiment beside another mod using the same namespace.

## Interpret the linkage report

The static scan reads the pinned mod with [noak](https://docs.rs/noak/0.7.0/noak/reader/cpool/struct.ConstantPool.html) and checks declarations in the pinned client with Decaf. It groups constant-pool method and interface method references by owner, name and JVM descriptor, including the return type. Each result includes one referring class and the number of distinct referring classes. Multiple uses within the same class count once.

Only owners under `net/minecraft/` and `net/minecraftforge/` are counted. A match in the named class, a superclass or a single reachable interface means that a declaration exists. A constructor must belong to its named class. Multiple plausible interfaces remain ambiguous. Forge API references, unmapped owners and missing declarations need separate review. Some methods only exist after Forge patches the game.

This scan does not execute code, prove access or virtual dispatch, check field references, follow reflection, or identify all references in transformations and generated code. An unused reference can still appear. Counts describe linkage work and cannot measure playable compatibility.

For this exact fixture, expect 760 mod classes and 2,104 distinct references. Of these, 1,367 have a direct client declaration, 295 have a superclass declaration and 59 have a single interface declaration. The remainder include 294 references to Forge, 87 without a client declaration and two ambiguous interface references. This scan stops at the edge of the game archive. Inherited Java library methods such as `Enum.ordinal` can also appear as missing.

## Exercise Horizon

Run from the repository root with prepared 26.3 test resources, a new scratch cache and the exported package. The placement test fails if any required input is missing. Repeat it with the same cache in a fresh process to check a warm reload. This is an in-memory level test. It does not open a player save.

```powershell
$env:HORIZON_TEST_RESOURCES = $resources
$env:SKYLINE_SOILS_HMOD = $soils
$env:SKYLINE_TEST_CACHE = $cache
cargo test --locked -p horizon-client-lib --lib --no-default-features -- by_version legacy_rules::tests translated_soils_accept_wheat_seeds --include-ignored --test-threads=1
cargo test --locked -p horizon-client --lib --no-default-features -- legacy_movement_is_opt_in_and_version_specific
```

For a disposable client, pass `--dev-mod <absolute path to soils.hmod>`. The test uses `minecraft:wheat_seeds` over ordinary farmland, `chaosawakens:dense_farmland`, `chaosawakens:terra_preta_farmland`, dirt and stone. A successful import or a menu is insufficient evidence of gameplay.

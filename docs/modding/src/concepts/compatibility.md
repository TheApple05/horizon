# Keeping a mod working across updates

Publish one `.hmod` and keep the build you tested as its origin. When a player upgrades,
Horizon can reuse the original file even across several Minecraft releases. There is no
need to upload another copy just to change a game number.

## What to depend on

Use the `horizon-mod-api` dependency from the generated project. Prefer typed
[hooks and host calls](hooks-and-the-host.md), [Parts](parts.md), [attachments](attachments.md)
and namespaced [registry keys](registry-keys.md). Avoid relying on array positions, the order of
unrelated hooks or a private game type. When constructing an extensible record, use
`..Default::default()` if the type supports it. Keep identifiers used in saved worlds stable.

There are three separate compatibility checks.

| Contract | What the player can keep | What needs work |
| --- | --- | --- |
| Content API, currently `api = "0.2"` | A package that still passes manifest, capability and dependency checks | A new schema, missing dependency or a change that drops saved content |
| Public Rust API | The source, if every entry in its `uses.json` matches the selected SDK | A required hook changes version, an item disappears, a signature changes or a full struct literal would be missing a field |
| Wasm wire format | The original module when the signed SDK descriptions and actual imports agree | An incompatible callback, transport, layout or toolchain requires a rebuild |

For example, suppose your mod listens to a server tick. Adding a client rendering hook
doesn't touch your subscription. Changing the server tick's arguments does. A matching
content API alone says nothing about those arguments.

## What happens when the game changes

The registry can consider an earlier numbered release for a later one, including a jump
over several releases. The comparison checks direction only. A snapshot or custom game
label has no inferred upgrade path. The [registry rules](../reference/registry-index.md)
describe the two older migration exceptions.

* **Native**. The launcher checks the source pin and a nonempty list of used API items
  against the selected SDK. New packages record hook versions automatically. When an
  older package omits a revised hook's version, the launcher can recover it from the
  signed SDK the package names. If that SDK is missing, the new cross-release path stops.
  It builds from the original source for the target when a
  build is needed. A compiled library is specific to one build and platform. Existing
  approvals still apply to the reviewed files and build inputs. A new approval may be needed.
* **Wasm**. On a new cross-release path the installer requires a known source SDK and a
  verified comparison with the selected build. The game still validates the module at load.
* **Content**. With automatic registry updates enabled, an installed release can move to
  a newer one for the current game on the same API. The launcher verifies both files,
  checks dependencies and saved IDs, and retains the previous file for recovery. A modified
  file or a removed block stops the replacement. New executable code still needs a player decision.

Mods that edit engine code, use `horizon-internals`, or declare mixins, loops, modules,
state or bridges need a reviewed port across game versions. Pack pins, Java mods, shader
APIs and native binary compatibility are separate. A successful comparison cannot check
gameplay semantics or migrate your own data format. Test against a copy of a save.

## Check a source project

Run these commands from the mod's folder. Replace `BUILD` with a full Horizon commit or
a Nightly name, or omit `--horizon BUILD` to target the current Nightly.

```sh
cargo horizon-mod check --uses
cargo horizon-mod fits --build BUILD
cargo horizon-mod update --compatible-only --horizon BUILD
cargo horizon-mod check
```

The guarded update scans your source and compares both SDKs before writing. It exits with
an error and keeps the old pin if the SDK is unavailable, the usage list is empty, the
project needs engine access or a used contract changed. Read the named items and migration
notes. Use the ordinary `update` command when deliberately porting a breaking change.
After a successful move, use `cargo horizon-mod build` for native code or
`cargo horizon-mod build --wasm` for a fresh module. Check the result on the chosen game.

## Maintaining the API

Add a new operation or a defaulted extension before replacing an existing contract.
Keep a forwarding method when its old semantics still make sense. For an incompatible
hook, publish a new version with a migration note in `crates/horizon-mod-vocab/changes/`.
Check the generated API comparison and SDK surface report. Exercise an old package that
uses the changed contract and one that uses only unrelated APIs. The latter should still
work without any source edits.

To replay the registry update without a live profile, set `HORIZON_COMPAT_FIXTURES`
to a directory with the registry's `index.json` and the two original releases
`mods/compact_blocks-0.1.0.hmod` and `mods/compact_blocks-0.1.1.hmod`. On the 26.4.1
branch, run the following from the repository root. With the snapshot set, the test
also checks the installed file and the recovery copy against the snapshot's digests.

```sh
cargo test --manifest-path launcher/Cargo.toml --lib a_content_upgrade_across_releases_checks_the_old_file_and_preserves_world_ids
```

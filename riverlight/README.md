# Riverlight for Horizon

An experimental Windows port of [Angais’ Riverlight 1.0](https://github.com/Angais/Riverlight-Shaders/releases/tag/v1.0.0). The client builds riverbanks and trees in Rust, then grows curved grass on the GPU. A 21-stage WGSL pack uses Angais’s original wave spectrum and material data. The Java mods stay out of the Horizon game directory.

**Development build.** Visual parity, runtime stability and a 20× speedup have not been demonstrated. The target compares the complete Java setup to the complete Horizon setup, at matched quality. See [coverage and verification](STATUS.md).

## Try the Windows build

Use a separate Horizon game directory with a copy of your test world. This branch needs its own game binary for the terrain features and full-size shader lookup textures. Follow [Horizon’s native client guide](../docs/native-client.md) to prepare your own Minecraft 26.4.1 resources. For source builds use the workspace Rust toolchain and Python 3.11 or later.

[Windows artifacts](https://github.com/TheApple05/horizon/actions/runs/53246765201) are retained for three days after successful builds. If using the artifacts, download `riverlight-windows-x64` and `horizon-shader-windows-x64` while signed in to GitHub. Extract their executables into `target\fast` in a checkout of the matching revision. Skip the Cargo build below. Run the installer with the matching shader sources to install both packs. The shader archive by itself does not include the matching block resource pack.

From the repository root in PowerShell, with the [official complete ZIP](https://github.com/Angais/Riverlight-Shaders/releases/download/v1.0.0/Riverlight-Complete-1.0.zip) in Downloads, run the following commands.

```powershell
$game = Join-Path $HOME 'Riverlight-Test'
New-Item -ItemType Directory -Force -Path $game | Out-Null
cargo build --locked --profile fast -p horizon-game -p horizon-ctl -p horizon-shader-api
python -B tools/riverlight/install.py install --game-dir $game --archive "$HOME\Downloads\Riverlight-Complete-1.0.zip"
.\target\fast\horizon-shader.exe check "$game\shaderpacks\Riverlight"
.\target\fast\horizon-client.exe --game-dir $game --resources "$PWD\.local\horizon-client\26.4.1"
```

In Resource Packs enable **Riverlight-Materials.zip** above other block textures. In Shader Packs select **Riverlight**. Start at 12 chunks on **River**. The two packs are independent switches. Disable both to return to the stock look.

### Check the texture resolution

Several original block textures are 512 × 512. Horizon can resize block colours and LabPBR maps independently to fit its budgets. For a 24 GiB test GPU, start with the following settings in the test directory’s `horizon-graphics.txt` while the game is closed. Replace existing keys if present. These are memory ceilings, and the actual allocation depends on your other resource packs.

```text
textureBudgetMiB:4096
pbrBudgetMiB:4096
resolutionScale:100
dynamicResolution:false
upscaling:native
frameGeneration:off
```

Look for `shader pack riverlight 0.1.0`, `block sprites` and `LabPBR maps` in the client log. Check that the loaded sizes match the source. A refused shader, a reduced atlas or a missing resource pack invalidates a quality comparison.

The installer only accepts the pinned release. It checks the original textures, preserves map bytes and animation metadata, updates the resource format to 104.0 and adds a geometry marker and a blade sprite. It leaves the game settings alone. With the separate original materials archive at `riverlight/inputs/RiverlightMaterials-1.0.zip`, the archive argument may be omitted.

## Profiles and removal

With the game closed, select one profile or verify your installation. The profile command writes the twelve preset settings to the native options sidecar and preserves other saved options.

```powershell
python -B tools/riverlight/install.py profile river --game-dir $game
python -B tools/riverlight/install.py verify --game-dir $game
```

| Profile | Shadow map | Shadow reach | Cloud steps | Indirect samples | Relief steps |
| --- | ---: | ---: | ---: | ---: | ---: |
| fast | 1536 | 64 | 8 | 0 | 0 |
| river | 2048 | 80 | 14 | 4 | 6 |
| cinema | 3072 | 112 | 22 | 12 | 16 |
| still | 4096 | 144 | 32 | 16 | 24 |

To remove the port, disable both packs, exit the game and run `python -B tools/riverlight/install.py uninstall --game-dir $game`. The installer refuses to replace or remove modified packs. Saved shader options remain available for future installs.

## Attribution

Riverlight algorithms, seven lookup and material textures, and the original rendering studies are by [Angais](https://github.com/Angais/Riverlight-Shaders/tree/ce76e9cb053f30464627b318b1bc30d42e873f29). Used with developer permission for this port. The upstream project retains its own rights. This fork grants no additional rights to the original artwork or Riverlight materials. Horizon retains its [license](../LICENSE) and [third-party notices](../THIRD_PARTY_NOTICES.md). This is an independent community experiment.

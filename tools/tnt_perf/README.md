# Repeating the stress tests

The [comparison rules](../../docs/tnt-performance/README.md) cover hardware, quality and acceptance checks. Use the source revision matching the build, including its `tools/tnt_load.py` and `tools/load_suite.py`. The scripts in this directory run from the root of that source tree. Use a Python environment that can run Horizon's existing game harness. The flight recorder also needs PyAV, NumPy and H.264 encoding.

## A small check on Windows

Use a private output directory with free space. Run from the checkout root. Adjust the example paths for your machine and use your own prepared Minecraft 26.4.1 resources. The measurement client is built with `cargo build --locked --profile fast -p horizon-game --bin horizon-client --features testing,horizon-client/state-digest`. Build the reference and candidate separately with matching profiles, compiler and flags. The ordinary play launcher starts without a control socket. The detailed TNT audit commands require the measurement build.

```powershell
$lab = (Resolve-Path 'tools/tnt_perf').Path
$assets = (Resolve-Path '.local/horizon-client/26.4.1').Path
$ref = (Resolve-Path '../binaries/stockd.exe').Path
$run = (Resolve-Path '../binaries/opt15b.exe').Path
$out = Join-Path $env:TEMP ('repeat-' + [guid]::NewGuid().ToString('N'))
$env:HORIZON_TEST_LOOPBACK = '1'
$env:HORIZON_BENCH_RESERVE_MIB = '17408'
python tools/tnt_load.py --client $run --resources $assets --out "$out/seed" --start-frozen --save-base
python tools/tnt_load.py --client $run --resources $assets --out "$out/burst" --start-frozen --base-world "$out/seed/base" --scene burst --side 10 --floor --fixed-spectator --detail audit --reload
python "$lab/recheck.py" "$out/burst"
```

Check the exit code after each command. The 10³ burst has 1,000 fuses, 20,000 movement steps and exactly 1,000 explosions on tick 20. Choose a memory reserve appropriate to the machine. The game uses a private disposable save for each test. A larger side increases the entity count cubically.

The recount reports `terminal_poses` as null on the measurement-only reference, which had no retained model list. It still requires zero tracked and expired entities after the last blast. On builds with held motion it also checks every supplied final list, including the observer's.

On revisions from 22b9a6505055 onward, use `--during-blast --flight spectator --mode realtime --mix` on a separate singleplayer flight to press the strafe, rise and reversal keys when the first explosion reaches this client. The reported `during_blast` interval runs from the first to last observed increase in received blast sounds. A single late count change yields no interval. Movement during this interval and motion before the first blast are separate checks.

With `--reload`, keep `saved-overworld-stacks.json` with the report. The reader checks drop and XP records inside the blast area and records all stacks in the saved Overworld. The comparison also checks the global item count at each turn of a frozen replay. A discrepancy prevents a timing claim. For a separate warm pass, use `--start-frozen --warmup 58`. The driver records those 58 empty turns before placing TNT, keeping the initial cold run separate.

## Staggered fuses and a chain reaction

```powershell
python "$lab/range_check.py" --client $run --resources $assets --out "$out/staggered" --start-frozen --base-world "$out/seed/base" --scene live --side 32 --mode realtime --flight spectator --mix --floor --detail audit --timeout 360
python "$lab/recheck.py" "$out/staggered"
```

Use `--scene chain` to ignite one block in a cube and `--flight creative` for the other flight mode. The return probe saves, visits the largest remaining group, advances the real world and repeats until every original charge is accounted for. Each pass must make progress. If some chunks have left the held set, it uses the normal world-close writer, reopens and verifies the saved charges. Check `remaining_on_disk`, `blasts_with_returns`, the per-tick audit, events received in range, block comparisons and flight metrics. A moving spectator can change the number of nearby effects. Use fixed viewpoints for exact comparisons.

## Paired timings and recording

```powershell
python "$lab/paired.py" run "$out/timed" $ref $run abba --resources $assets --start-frozen --base-world "$out/seed/base" --scene live --side 40 --ticks 6 --detail plain
python "$lab/flat24.py" "$out/seed/base" "$out/flat"
python tools/load_suite.py --client $run --resources $assets --out "$out/mixed" --start-frozen --base-world "$out/flat" --scene mixed --scale 2 --ticks 320 --warmup 58 --lock-seeds --detail audit
```

The flat control is generated from the seed's level metadata in a new folder. It is for repeatable checks on machines and crowds. Keep regular terrain and chunk travel checks in separate runs.

The six-turn test isolates movement. It stops before the first blast. Use both orders on a quiet computer, with no recorder or overlapping builds. Inspect `session.json`, both pair checks and `paired.json`. Compare busy ticks and recovery including exit. A mismatch, reversal or a difference smaller than the variation is inconclusive. To compare audit runs use `python "$lab/compare.py" <first-output> <second-output>`.

For a separate live visual check use `tools/tnt_load.py` with `--mode realtime --flight spectator --mix --clip` and an unused output directory. Budget at least 6 GiB of temporary disk space for a 1080p capture. Run `python "$lab/pack_clip.py" <capture-directory> <new-file.mp4>`. Inspect the timing data with the video. Held frames stay visible when the source stalls. A 60 FPS container alone proves nothing about the source rate.

For a pair of local players add `--lan --exchange` to a complete real-time Spectator flight in `tools/tnt_load.py`. Test the 20-wide burst first. The exchange checks for a crossing during the explosion effects and agreement on the final crater. For the game sound capture use `--mode realtime --flight spectator --clip --mix --showcase` with music and jukebox volume at zero in the test settings. Run `python "$lab/pack_take26.py" <capture-directory> <new-file.mp4>` to align the recorded effects with the video.

### Accounting for long frames

For a completed real-time run, use `python "$lab/pauses.py" <run-folder>`. Repeat with `--observer` for a LAN guest. Keep report.json, stats.json and samples.json together with observer/stats.json when relevant. The [saved comparison](../../docs/tnt-performance/data/Million%20TNT/Flight%20intervals.json) includes both clients from the same LAN flight.

Horizon records the previous frame interval at the beginning of a frame, then measures that frame's CPU work. The script pairs CPU entry i with interval i + 1. Keep both the original tick window and the following intervals so the last long frame is visible. If the recording ends too soon, the script reports the missing interval. It never invents a duration. Probe pairs bracket a pause and cannot identify the responsible function on their own. Check the entire flight and save as well.

### Hardware

Use `--width 1280 --height 720` on the integrated target and 1920 × 1080 on the midrange and high-end targets. Keep all other settings and the initial world unchanged. Record the actual CPU, GPU, memory, driver, refresh rate and machine load with each comparison.

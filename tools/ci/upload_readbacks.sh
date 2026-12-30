#!/usr/bin/env bash
# Pass the regular Cargo test command and target selection. Reuse its build,
# fail on a missing adapter or empty filter, and leave the rest of CI alone.
set -euo pipefail
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export XDG_RUNTIME_DIR="$scratch" WGPU_BACKEND=vulkan LP_NUM_THREADS=2
# The runner can supply a colon-separated list of Nix driver paths.
IFS=: read -ra drivers <<< "${VK_DRIVER_FILES:-${VK_ICD_FILENAMES:-}}"
lavapipe=
for path in "${drivers[@]}" /usr/share/vulkan/icd.d/lvp_icd*.json; do
    if [[ ${path##*/} == lvp_icd*.json && -f "$path" ]]; then
        lavapipe=$path
        break
    fi
done
if [[ -z "$lavapipe" ]]; then
    echo "Missing Mesa software Vulkan driver" >&2
    exit 1
fi
export VK_DRIVER_FILES="$lavapipe" VK_ICD_FILENAMES="$lavapipe"
"$@" --example scene_replay -- replay_gpu_results_keep_missing_draws \
    gfx::upload::tests:: gfx::arena::tests::page_boundary_ \
    gfx::pack_center_depth::tests:: gfx::submit::tests:: gfx::timing::tests:: \
    --test-threads=1 --show-output | tee "$scratch/tests"
for check in 'upload readback mips' 'upload readback tiles' 'upload readback growth' \
             'upload readback overlap' 'arena check ranges' 'arena check growth' 'arena check replacement' \
             'depth readback immediate' 'depth readback threaded' 'depth readback reuse' 'depth readback delayed' \
             'depth readback finite' 'submit readback ownership' \
             'timing readback isolation' 'timing readback coverage' 'timing readback failure'; do
    if [[ $(grep -Fxc "$check Vulkan Cpu" "$scratch/tests") != 1 ]]; then
        echo "Expected one completed $check on software Vulkan" >&2
        exit 1
    fi
done
if [[ $(grep -Fxc "replay check draw order" "$scratch/tests") != 1 ]]; then
    echo "Expected one completed replay report check" >&2
    exit 1
fi

# The full renderer needs a private display even when drawing offscreen.
export HORIZON_HOME="$scratch/game" HORIZON_LAUNCHER_HOME="$scratch/launcher"
export XDG_DATA_HOME="$scratch/data" XDG_CONFIG_HOME="$scratch/config" XDG_CACHE_HOME="$scratch/cache"
export HORIZON_LAUNCHER_NO_SELF_UPDATE=1 HORIZON_NO_AUDIO=1 HORIZON_TELEMETRY_URL=off
export HORIZON_LAUNCHER_TRASH="$scratch/trash" HORIZON_LAUNCHER_CLIPBOARD="$scratch/clip"
export HORIZON_LAUNCHER_DESKTOP="$scratch/desktop"
xvfb-run -a -s "-screen 0 640x480x24 -nolisten tcp" "$@" \
    gfx::lod::pressure::allocation_failure_holds_the_handoff -- \
    --ignored --show-output --test-threads=1 | tee "$scratch/handoff"
if [[ $(grep -Fxc "handoff check allocation Vulkan Cpu" "$scratch/handoff") != 1 ]]; then
    echo "Expected one completed LOD handoff on software Vulkan" >&2
    exit 1
fi

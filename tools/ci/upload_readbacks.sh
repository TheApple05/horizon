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
"$@" gfx::upload::tests:: -- --test-threads=1 --show-output | tee "$scratch/tests"
for check in mips tiles growth overlap; do
    if [[ $(grep -Fxc "upload readback $check Vulkan Cpu" "$scratch/tests") != 1 ]]; then
        echo "Expected one completed $check readback on software Vulkan" >&2
        exit 1
    fi
done

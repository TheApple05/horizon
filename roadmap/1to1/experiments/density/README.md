# Matched sparse-density trials

The release example compares per-column and shared volume sampling. Both
use Horizon's sparse sampler with the same seeded synthetic blended noise.
Each pair checks every finite f32 bit. Hashes help find changes between
replays. First-call setup, warm-up and validation stay outside kernel timing.

Run from the repository root with Rust 1.101.0. Write new CSVs to a fresh
scratch directory. Keep the original runs, including slow pairs.

```sh
cargo build --locked --release -p horizon-core --example lod_density_bench
for seed in 7 0 -17
do
  target/release/examples/lod_density_bench --seed "$seed" --pairs 8 > "$SCRATCH/lod-density-$seed.csv"
done
python3 -B -m tools.horizon_proof.frontier density "$SCRATCH"/lod-density-*.csv
```

The three original CSVs cover 144 pairs across levels 0, 1, 2, 3, 4 and 6.
They agree on 1,367,688 sampled values. The shared volume took longer in
23 pairs. All 48 seed-7 fingerprints repeated on the separate replay.
Shared sampling lost 15 pairs in the first seed-7 trial and six on replay.
Do not pool the fourth CSV with the first three. The reducer rejects a
duplicate seed, level and pair.

These timings were collected on a four-CPU Linux cloud machine with concurrent
builds. The replay itself shows why this is a correctness experiment and a
source of counterexamples. Rerun on idle hardware with independently selected
seeds, then measure real surface rules, biome selection, lighting, decoration,
storage, foreground contention and time until final verified display.

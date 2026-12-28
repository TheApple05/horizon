# Inspect the far terrain plan

With an isolated local world running, enable far terrain and wait for the
first view plan. Request a box in horizontal block coordinates.

```sh
horizon-ctl lod-index -29999984 -29999984 29999984 29999984
horizon-ctl status
```

The index command runs on demand on the game thread. Exclude the diagnostic
call from timing runs. It returns the dimension, view epoch, bounds, area in
blocks and one row per leaf. Bounds include the low edge and exclude the
high edge. A row is `[tile_x, tile_z, level, x0, z0, x1, z1]`. Its unclipped
tile has width `16 << level` and starts at the tile coordinates multiplied by
that width. The row's final four values clip it to the requested box.

The scope is `planning-only`. The index covers the box independently of the
draw distance. It reads no terrain and initiates no new sampling. To test it,
the renderer's Rust tests sweep the rectangles for gaps and overlaps at nine
camera positions and at shifted, zoomed and elevated views. Equal total
area alone would miss a hole canceled by duplicate coverage.

In `status.lod.mapping`, use the view epoch to detect replanning. Inspect
refreshes, cumulative failed samples, retries, stale tiles and work still
pending. A failed read may retain a previous tile for drawing. That tile
does not count as freshly sampled. A valid empty End grid does count.
A complete view can still lack world data, uploads or durable storage.

## Preserve the order of clipped addresses

The in-memory table stores one signed 64-bit integer per leaf. Its upper
32 bits hold signed tile X. The next 24 bits hold Z biased by 2²³ and the
low byte holds the level. The legal source range reaches at most 1,875,000
tiles from zero at level zero. Higher levels divide the range further.
The full Z range therefore fits. For equal X, ordering the low word as
unsigned preserves signed Z followed by level. For unequal X the signed
high word dominates. The resulting order is exactly the previous
`(x, z, level)` sort order. The wire format, on-disk regions and render
plan stay unchanged.

The diagnostic accumulates area while writing the clipped rows. A second
walk over the rows would have to decode every address again. The independent
sweep in the renderer tests still counts gaps and multiply owned area
separately. Run the following from the repository root.

```sh
cargo test --locked -p horizon-client-render --lib lod::index::tests::
```

A local 81-plan comparison emitted 157,476 identical rows. The table
used eight bytes of element storage per slot, down from twelve on the
test machine. Repeated isolated scans took longer. Emitting rows and
their total in one pass was faster than the old two passes in the median
paired run. Keep checking scans, sorting, point queries and the complete
command separately. These checks include no terrain sampling, persistence
or presentation.

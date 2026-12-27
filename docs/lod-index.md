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

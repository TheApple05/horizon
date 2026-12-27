//! A dense reference independent of the span sweep. Keep every vote until
//! the final cell. Child winners alone cannot be merged without losing data.
use super::*;
use horizon_core::random::{LegacyRandom, RandomSource};
use std::collections::BTreeMap;

#[derive(Default)]
struct Layer {
    counts: BTreeMap<(u32, u16), u16>,
    sky: u16,
    emitted: u16,
}

type Counts = BTreeMap<i16, Layer>;

fn recurse(
    columns: &[Column; 256],
    x: usize,
    z: usize,
    side: usize,
    rng: &mut LegacyRandom,
) -> Counts {
    let mut result = Counts::new();
    if side == 1 {
        for span in &columns[z * 16 + x].spans {
            for y in span.min..span.max {
                let layer = result.entry(y).or_default();
                layer.counts.insert((span.state.0, span.biome), 1);
                layer.sky = span.light & 0xf0;
                layer.emitted = span.light & 0xf000;
            }
        }
    } else {
        let half = side / 2;
        let mut quadrants = [(0, 0), (0, half), (half, 0), (half, half)];
        for i in (1..4).rev() {
            quadrants.swap(i, rng.next_int_bound((i + 1) as i32).unwrap() as usize);
        }
        for (dx, dz) in quadrants {
            for (y, child) in recurse(columns, x + dx, z + dz, half, rng) {
                let layer = result.entry(y).or_default();
                for (key, count) in child.counts {
                    *layer.counts.entry(key).or_default() += count;
                }
                layer.sky = layer.sky.max(child.sky);
                layer.emitted = layer.emitted.max(child.emitted);
            }
        }
    }
    result
}

fn expected(counts: Counts) -> Vec<Span> {
    let mut out = Vec::<Span>::new();
    for (y, layer) in counts {
        // BTreeMap visits tied materials in ascending state, then biome order.
        let best = layer.counts.values().max().unwrap();
        let (&(state, biome), _) = layer.counts.iter().find(|(_, n)| *n == best).unwrap();
        let light = layer.sky | layer.emitted;
        if let Some(last) = out.last_mut()
            && last.max == y
            && (last.state.0, last.biome, last.light) == (state, biome, light)
        {
            last.max += 1;
        } else {
            out.push(Span {
                min: y,
                max: y + 1,
                state: BlockStateId(state),
                biome,
                light,
            });
        }
    }
    out
}

fn span(min: i16, max: i16, state: u32, biome: u16, light: u16) -> Span {
    Span {
        min,
        max,
        state: BlockStateId(state),
        biome,
        light,
    }
}

#[test]
fn custom_floor_and_gaps_survive_at_every_width() {
    let mut leaves = std::array::from_fn(|_| Column::default());
    let spans = [span(-96, -80, 1, 3, 0x30a0), span(-72, -60, 2, 4, 0x8010)];
    leaves[0].spans = spans.to_vec().into();
    for width in [2, 4, 8, 16] {
        assert_eq!(Column::reduced(&leaves, 0, 0, width).spans, spans);
    }
}

#[test]
fn ties_use_state_then_biome_with_independent_light_maxima() {
    let mut leaves = std::array::from_fn(|_| Column::default());
    for (index, state, biome, light) in [(0, 2, 0, 0x10f0), (1, 1, 6, 0xe020), (16, 1, 4, 0x1040)] {
        leaves[index].spans.push(span(-2, 0, state, biome, light));
    }
    let expected = [span(-2, 0, 1, 4, 0xe0f0)];
    for width in [2, 4, 8, 16] {
        assert_eq!(Column::reduced(&leaves, 0, 0, width).spans, expected);
    }
}

#[test]
fn reducing_only_child_winners_loses_the_majority() {
    let mut leaves = std::array::from_fn(|_| Column::default());
    for (index, col) in leaves.iter_mut().enumerate() {
        let (x, z) = (index % 16, index / 16);
        if x < 4 && z < 4 {
            col.spans.push(span(0, 1, 2, 3, 0x00f0));
        } else if x % 4 == 3 && z % 4 == 3 {
            col.spans.push(span(0, 1, 1, 3, 0xf000));
        }
    }
    let mut winners = std::array::from_fn(|_| Column::default());
    for z in 0..4 {
        for x in 0..4 {
            winners[z * 16 + x] = Column::reduced(&leaves, x * 4, z * 4, 4);
        }
    }
    // Sixteen votes against fifteen, but just one winning quadrant against fifteen.
    assert_eq!(
        Column::reduced(&winners, 0, 0, 4).spans,
        [span(0, 1, 1, 3, 0xf0f0)]
    );
    assert_eq!(
        Column::reduced(&leaves, 0, 0, 16).spans,
        [span(0, 1, 2, 3, 0xf0f0)]
    );
}

fn random_column(rng: &mut LegacyRandom) -> Column {
    let mut col = Column::default();
    for y in [-60, -54, -51, 32, 112] {
        if rng.next_boolean() {
            col.spans.push(span(
                y,
                y + 1 + rng.next_int_bound(3).unwrap() as i16,
                1 + rng.next_int_bound(4).unwrap() as u32,
                rng.next_int_bound(3).unwrap() as u16,
                (rng.next_int() as u16) & 0xf0f0,
            ));
        }
    }
    col
}

#[test]
fn edits_match_full_counted_rebuilds_under_random_merge_orders() {
    let mut rng = LegacyRandom::new(718349);
    let mut leaves = Arc::new(std::array::from_fn(|_| random_column(&mut rng)));
    let mut lod = Lod::scheduler_for_test();
    let tiles = [1, 2, 3, 4].map(|level| TileKey {
        x: -1,
        z: -1,
        level,
    });
    for key in tiles {
        lod.ready
            .insert(key, Arc::new(vec![Column::default(); 256]));
    }
    for revision in 0..12 {
        if revision != 0 {
            let i = rng.next_int_bound(256).unwrap() as usize;
            Arc::make_mut(&mut leaves)[i] = if revision % 2 == 0 {
                Column::default()
            } else {
                random_column(&mut rng)
            };
        }
        lod.finish_observed((-1, -1), ReducedColumns::new(leaves.clone()));
        for key in tiles {
            let width = 1usize << key.level;
            let offset = 16 - 16 / width;
            for z in 0..16 {
                for x in 0..16 {
                    let actual = &lod.ready[&key][z * 16 + x];
                    if x < offset || z < offset {
                        assert_eq!(*actual, Column::default(), "unrelated chunk changed");
                        continue;
                    }
                    let (lx, lz) = ((x - offset) * width, (z - offset) * width);
                    let oracle = expected(recurse(&leaves, lx, lz, width, &mut rng));
                    assert_eq!(
                        actual.spans, oracle,
                        "revision={revision} width={width} x={lx} z={lz}"
                    );
                }
            }
        }
    }
}

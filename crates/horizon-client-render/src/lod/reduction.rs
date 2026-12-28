use super::{BlockStateId, Column, Span};

/// The two boundaries of a run always carry opposite vote changes.
/// The common case can keep sixteen distinct runs on the stack.
#[derive(Clone, Copy)]
struct Boundary {
    state: BlockStateId,
    biome: u16,
    light: u16,
    y: i16,
    change: i16,
}

pub(super) fn reduce_mixed(columns: &[Column; 256], x: usize, z: usize, width: usize) -> Column {
    let mut events = smallvec::SmallVec::<[Boundary; 32]>::new();
    let mut first: &[Span] = &[];
    for dz in z..z + width {
        for dx in x..x + width {
            let spans = columns[dz * 16 + dx].spans.as_slice();
            for (i, s) in spans.iter().enumerate() {
                // At most one match per column (256 in a chunk). These
                // votes have identical lifetimes, so their light maxima
                // also enter and leave together. A different index is
                // always safe to count separately.
                if let Some(reference) = first.get(i)
                    && s.min == reference.min
                    && s.max == reference.max
                    && s.min < s.max
                    && s.state == reference.state
                    && s.biome == reference.biome
                {
                    let pair = &mut events[2 * i..2 * i + 2];
                    let light = pair[0].light;
                    let next =
                        (light & 0xf0).max(s.light & 0xf0) | (light & 0xf000).max(s.light & 0xf000);
                    pair[0].light = next;
                    pair[1].light = next;
                    pair[0].change += 1;
                    pair[1].change -= 1;
                } else {
                    let start = Boundary {
                        state: s.state,
                        biome: s.biome,
                        light: s.light,
                        y: s.min,
                        change: 1,
                    };
                    events.push(start);
                    events.push(Boundary {
                        y: s.max,
                        change: -1,
                        ..start
                    });
                }
            }
            if first.is_empty() {
                first = spans;
            }
        }
    }
    events.sort_unstable_by_key(|e| e.y);
    let mut result = Column::default();
    let mut votes = smallvec::SmallVec::<[(u64, i32); 8]>::new();
    let mut sky = [0i32; 16];
    let mut block = [0i32; 16];
    let mut occupied = 0;
    // A custom dimension can start below the Overworld floor.
    let mut bottom = events.first().map_or(0, |e| e.y);
    for e in &events {
        if bottom < e.y {
            // Prune after the whole height has voted. On deep columns
            // this avoids scanning every buried material at every step.
            if votes.len() > 8 {
                votes.retain(|v| v.1 != 0);
            }
            if occupied > 0
                && let Some(&(winner, _)) = votes
                    .iter()
                    .max_by_key(|&&(material, count)| (count, std::cmp::Reverse(material)))
            {
                // A losing material can supply either light maximum.
                let light = (sky.iter().rposition(|&n| n > 0).unwrap_or(0) << 4)
                    | (block.iter().rposition(|&n| n > 0).unwrap_or(0) << 12);
                result.push(Span {
                    min: bottom,
                    max: e.y,
                    state: BlockStateId((winner >> 16) as u32),
                    biome: winner as u16,
                    light: light as u16,
                });
            }
            bottom = e.y;
        }
        let change = i32::from(e.change);
        occupied += change;
        sky[usize::from((e.light >> 4) & 15)] += change;
        block[usize::from((e.light >> 12) & 15)] += change;
        // Numeric order breaks ties by state first, then biome.
        let material = (u64::from(e.state.0) << 16) | u64::from(e.biome);
        if let Some(vote) = votes.iter_mut().find(|v| v.0 == material) {
            vote.1 += change;
        } else {
            votes.push((material, change));
        }
    }
    result
}

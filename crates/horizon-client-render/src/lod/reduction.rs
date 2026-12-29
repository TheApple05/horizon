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
    if let Some(result) = reduce_pair(columns, x, z, width) {
        return result;
    }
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

/// A short, densely sampled interval can use one signed vote per layer
/// when there are at most two (state, biome) pairs. This avoids sorting an
/// event for every change of height on slopes. Any rejected input starts
/// the general boundary sweep from the original columns.
fn reduce_pair(columns: &[Column; 256], x: usize, z: usize, width: usize) -> Option<Column> {
    // 768 bytes of scratch. Both limits affect work selection only.
    const LIMIT: usize = 192;
    let mut runs = 0;
    let mut bottom = i16::MAX;
    let mut top = i16::MIN;
    for row in z..z + width {
        for col in &columns[row * 16 + x..row * 16 + x + width] {
            if let Some(first) = col.spans.first() {
                runs += col.spans.len();
                bottom = bottom.min(first.min);
                top = top.max(col.spans.last()?.max);
            }
        }
    }
    let height = usize::try_from(i32::from(top) - i32::from(bottom)).ok()?;
    if height > LIMIT || runs < height.div_ceil(4) {
        return None;
    }

    // Material keys occupy only 48 bits. A layer can receive at most one
    // vote per leaf, so both signs fit even with 256 identical votes.
    const UNSET: u64 = u64::MAX;
    let mut first = UNSET;
    let mut second = UNSET;
    let mut balance = [0i16; LIMIT];
    let mut sky = [0u8; LIMIT];
    let mut block = [0u8; LIMIT];
    for row in z..z + width {
        for col in &columns[row * 16 + x..row * 16 + x + width] {
            let mut previous = bottom;
            for s in &col.spans {
                if s.min < previous || s.max <= s.min || s.max > top {
                    return None;
                }
                previous = s.max;
                let material = (u64::from(s.state.0) << 16) | u64::from(s.biome);
                if first == UNSET {
                    first = material;
                }
                if material != first && second == UNSET {
                    second = material;
                }
                let vote = if material == first {
                    1
                } else if material == second {
                    -1
                } else {
                    return None;
                };
                let start = (s.min - bottom) as usize;
                let end = (s.max - bottom) as usize;
                if end > LIMIT {
                    return None;
                }
                for i in start..end {
                    balance[i] += vote;
                    // Bit zero marks an occupied layer, including a tie in darkness.
                    sky[i] = sky[i].max((s.light as u8 & 0xf0) | 1);
                    block[i] = block[i].max((s.light >> 12) as u8);
                }
            }
        }
    }

    let mut result = Column::default();
    let mut i = 0;
    while i < height {
        if sky[i] == 0 {
            i += 1;
            continue;
        }
        let votes = balance[i];
        let winner = if votes > 0 || (votes == 0 && first < second) {
            first
        } else {
            second
        };
        let min = bottom + i as i16;
        let sky_max = sky[i];
        let block_max = block[i];
        i += 1;
        while i < height && sky[i] == sky_max && block[i] == block_max && balance[i] == votes {
            i += 1;
        }
        // push also joins adjacent runs when the winning margin changes.
        result.push(Span {
            min,
            max: bottom + i as i16,
            state: BlockStateId((winner >> 16) as u32),
            biome: winner as u16,
            light: u16::from(sky_max & 0xf0) | (u16::from(block_max) << 12),
        });
    }
    Some(result)
}

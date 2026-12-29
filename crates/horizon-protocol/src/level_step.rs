//! Optional clientbound level timing while explosions or slow ticks are
//! in progress. One unsigned duration, in microseconds. Zero releases
//! the timing hint. The player and the server always keep their own clocks.
use std::time::Duration;

pub const CHANNEL: &str = "horizon:level_step";
pub const VERSION: &str = "1";

pub fn encode(cost: Option<Duration>) -> Vec<u8> {
    cost.map_or(0, |v| v.as_micros().clamp(1, u128::from(u32::MAX)) as u32)
        .to_be_bytes()
        .to_vec()
}

pub fn decode(bytes: &[u8]) -> Option<Duration> {
    let us = u32::from_be_bytes(bytes.try_into().ok()?);
    Some(Duration::from_micros(u64::from(us)))
}

/// Completed detonations can be presented while a long tick is still
/// running. This separate, optional service only names TNT already paired
/// with the recipient. It never replaces the normal remove or level step.
pub mod progress {
    pub const CHANNEL: &str = "horizon:tnt_progress";
    pub const VERSION: &str = "1";
    pub const LIMIT: usize = 2048;

    /// One fixed-width ID per completed charge, in simulation order. No
    /// ranges, decompression, or allocation based on peer-supplied counts.
    pub fn encode(batch: &[i32], tracked: impl Fn(i32) -> bool) -> Option<Vec<u8>> {
        if batch.len() > LIMIT {
            return None;
        }
        let mut data = Vec::new();
        for &id in batch {
            if tracked(id) {
                data.extend_from_slice(&id.to_be_bytes());
            }
        }
        (!data.is_empty()).then_some(data)
    }

    pub fn decode(data: &[u8]) -> Option<impl Iterator<Item = i32> + '_> {
        let (ids, tail) = data.as_chunks::<4>();
        if !tail.is_empty() || ids.is_empty() || ids.len() > LIMIT {
            return None;
        }
        Some(ids.iter().copied().map(i32::from_be_bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_filters_before_sending_and_rejects_partial_or_overlong_packets() {
        use super::progress as p;
        let ids = [i32::MAX, 3, 71, 1, i32::MIN];
        let bytes = p::encode(&ids, |id| id != 3 && id != 1).unwrap();
        assert_eq!(
            p::decode(&bytes).unwrap().collect::<Vec<_>>(),
            [i32::MAX, 71, i32::MIN]
        );
        assert!(p::encode(&ids, |_| false).is_none());
        assert!(p::decode(&[]).is_none());
        assert!(p::decode(&bytes[1..]).is_none());
        assert!(p::encode(&vec![0; p::LIMIT + 1], |_| true).is_none());
        assert!(p::decode(&vec![0; 4 * p::LIMIT + 4]).is_none());
        let full = p::encode(&vec![7; p::LIMIT], |_| true).unwrap();
        assert_eq!(p::decode(&full).unwrap().count(), p::LIMIT);
    }

    #[test]
    fn timing_is_fixed_size_and_distinguishes_release_from_a_fast_turn() {
        let sample = Duration::from_millis(234);
        assert_eq!(decode(&encode(Some(sample))), Some(sample));
        assert_eq!(encode(None), [0; 4]);
        assert_eq!(encode(Some(Duration::ZERO)), [0, 0, 0, 1]);
        assert_eq!(encode(Some(Duration::MAX)), [255; 4]);
        assert_eq!(decode(&[1; 3]), None);
        assert_eq!(decode(&[1; 5]), None);
    }
}

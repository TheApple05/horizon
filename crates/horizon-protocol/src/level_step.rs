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

#[cfg(test)]
mod tests {
    use super::*;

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

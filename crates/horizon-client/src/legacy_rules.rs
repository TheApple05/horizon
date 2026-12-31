//! Movement selection belongs to the game process, including its integrated server.
//! This setting does not change the save format, data version or network protocol.
use std::sync::atomic::{AtomicBool, Ordering};

static MOVEMENT_116: AtomicBool = AtomicBool::new(false);

/// Called once by the game after validating its options and before spawning world threads.
pub fn select_movement(use_116: bool) {
    MOVEMENT_116.store(use_116, Ordering::Relaxed);
}

pub(crate) fn is_1_16_5() -> bool {
    MOVEMENT_116.load(Ordering::Relaxed)
}

/// KeyboardInput.tick uses independent impulses. Diagonal input is clamped
/// during travel, after crouch and item-use slowdowns have been applied.
pub(crate) fn keyboard(forward: bool, backward: bool, left: bool, right: bool) -> [f32; 2] {
    let axis = |a: bool, b: bool| (i8::from(a) - i8::from(b)) as f32;
    [axis(left, right), axis(forward, backward)]
}

pub(crate) fn impulse(raw: [f32; 2], slow: bool, using_item: bool) -> [f32; 2] {
    raw.map(|axis| {
        // KeyboardInput uses a double constant. LocalPlayer then scales the float.
        let key = if slow {
            (f64::from(axis) * 0.3) as f32
        } else {
            axis
        };
        if using_item { key * 0.2 } else { key }
    })
}

pub(crate) fn start_sprint(forward: f32, under_water: bool) -> bool {
    if under_water {
        forward > 1.0e-5
    } else {
        f64::from(forward) >= 0.8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Raw f32 output of the pinned 1.16.5 KeyboardInput.tick. Regenerate
    // with tools/java_bridge/Keyboard116Reference.java and a local client.
    #[test]
    fn keyboard_matches_each_116_direction_and_slowdown() {
        let cases = include_str!("legacy_rules/keyboard_116.tsv");
        assert_eq!(cases.lines().count(), 32);
        for (mask, row) in cases.lines().enumerate() {
            let raw = keyboard(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0);
            let [x, z] = impulse(raw, mask & 16 != 0, false).map(f32::to_bits);
            assert_eq!(row, format!("{mask}\t{x:08x}\t{z:08x}"));
        }
    }

    #[test]
    fn keyboard_and_slow_input_keep_independent_axes() {
        let diagonal = keyboard(true, false, false, true);
        assert_eq!(diagonal, [-1.0, 1.0]);
        assert_eq!(keyboard(true, true, true, true), [0.0; 2]);
        assert_eq!(impulse(diagonal, true, false), [-0.3, 0.3]);
        assert_eq!(impulse(diagonal, false, true), [-0.2, 0.2]);
        assert_eq!(impulse(diagonal, true, true), [-0.3 * 0.2, 0.3 * 0.2]);
    }

    #[test]
    fn forward_threshold_changes_under_water() {
        assert!(start_sprint(0.8, false));
        assert!(!start_sprint(0.8_f32.next_down(), false));
        assert!(start_sprint(0.1, true));
        assert!(!start_sprint(1.0e-5, true));
    }
}

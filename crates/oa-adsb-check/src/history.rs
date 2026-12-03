//! The bit history of one aircraft's results: bit 0 is the newest, a set bit is a result outside
//! its bound, and only the newest `window` bits count.

use core::cmp::Ordering;

/// The most results a window holds, the width of the history.
pub const MAX_WINDOW: u8 = 16;

fn clamp_window(window: u8) -> u8 {
    match window {
        0 => 1,
        1..=MAX_WINDOW => window,
        _ => MAX_WINDOW,
    }
}

/// The bits that count for `window` results (a window outside `1..=16` is clamped into it).
pub fn mask(window: u8) -> u16 {
    u16::MAX >> (MAX_WINDOW - clamp_window(window))
}

/// The history after one more result; the oldest bit drops off the top.
pub fn push(bits: u16, outside: bool) -> u16 {
    (bits << 1).wrapping_add(u16::from(outside))
}

/// The results outside their bound among the newest `window`.
pub fn outside_count(bits: u16, window: u8) -> u8 {
    (bits & mask(window)).count_ones() as u8
}

/// The number of results held after one more, never more than [`MAX_WINDOW`].
pub fn grow(held: u8) -> u8 {
    if held < MAX_WINDOW {
        held + 1
    } else {
        MAX_WINDOW
    }
}

/// The results that count: those held, up to the window.
pub fn counted(held: u8, window: u8) -> u8 {
    let w = clamp_window(window);
    match held.cmp(&w) {
        Ordering::Less => held,
        _ => w,
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    // REQ: OA-TRK-427
    #[test]
    fn masks() {
        assert_eq!(mask(1), 0b1);
        assert_eq!(mask(3), 0b111);
        assert_eq!(mask(15), 0x7FFF);
        assert_eq!(mask(16), 0xFFFF);
        assert_eq!(mask(0), 0b1);
        assert_eq!(mask(17), 0xFFFF);
        assert_eq!(mask(255), 0xFFFF);
    }

    // REQ: OA-TRK-427
    #[test]
    fn push_drops_the_oldest_of_sixteen() {
        let mut bits = push(0, true);
        assert_eq!(bits, 1);
        for _ in 0..15 {
            bits = push(bits, false);
        }
        assert_eq!(bits, 0x8000);
        assert_eq!(outside_count(bits, 16), 1);
        bits = push(bits, false);
        assert_eq!(bits, 0);
        assert_eq!(outside_count(bits, 16), 0);
    }

    // REQ: OA-TRK-427
    #[test]
    fn outside_count_only_looks_at_the_window() {
        assert_eq!(outside_count(0b1010_1010, 4), 2);
        assert_eq!(outside_count(0b1010_1010, 8), 4);
        assert_eq!(outside_count(0b1010_1010, 1), 0);
        assert_eq!(outside_count(0b1010_1011, 1), 1);
    }

    // REQ: OA-TRK-427
    #[test]
    fn held_results_grow_to_sixteen_and_count_up_to_the_window() {
        assert_eq!(grow(0), 1);
        assert_eq!(grow(15), 16);
        assert_eq!(grow(16), 16);
        assert_eq!(counted(2, 5), 2);
        assert_eq!(counted(5, 5), 5);
        assert_eq!(counted(9, 5), 5);
        assert_eq!(counted(9, 0), 1);
        assert_eq!(counted(9, 40), 9);
    }
}

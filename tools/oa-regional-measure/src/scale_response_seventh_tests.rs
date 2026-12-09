//! Seventh-train mutant closers for the response measurement's arithmetic (OA-REG-079).

use super::*;

// REQ: OA-REG-079
// Derivation: a hold text fits when the row so far, a 3-byte separator, the text and 10 bytes kept
// free come to at most ROW_BYTES (128): 20 + 3 + 95 + 10 = 128 fits, 129 does not; a row so far
// of 40 with a text of 75 is 40 + 3 + 75 + 10 = 128 fits and a text of 76 does not.
#[test]
fn a_hold_text_is_added_to_the_row_up_to_its_size_and_not_past_it() {
    assert_eq!(ROW_BYTES, 128);
    assert!(fits_list_row(20, 95));
    assert!(!fits_list_row(20, 96));
    assert!(fits_list_row(40, 75));
    assert!(!fits_list_row(40, 76));
    assert!(!fits_list_row(41, 75));
    assert!(fits_list_row(0, 0));
}

// REQ: OA-REG-079
// Derivation: with a period of 100 ms a cutoff is late when it began over 10 ms after its slot.
#[test]
fn a_cutoff_is_late_only_past_a_tenth_of_the_period() {
    let period = Duration::from_millis(100);
    assert!(!is_late(Duration::ZERO, period));
    assert!(!is_late(Duration::from_millis(9), period));
    assert!(!is_late(Duration::from_millis(10), period));
    assert!(is_late(Duration::from_micros(10_001), period));
    assert!(is_late(Duration::from_millis(11), period));
    assert!(is_late(Duration::from_secs(1), period));
}

// REQ: OA-REG-079
#[test]
fn a_command_is_delivered_after_its_slot_by_the_drawn_offset() {
    let slot = Instant::now();
    assert_eq!(
        delivered_at(slot, 7_000).duration_since(slot),
        Duration::from_nanos(7_000)
    );
    assert_eq!(delivered_at(slot, 0), slot);
}

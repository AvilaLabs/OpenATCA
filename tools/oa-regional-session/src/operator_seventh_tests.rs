//! Seventh-train mutant closers for the native session's poll rate bound (OA-REG-016).

use super::{NativePolls, MAX_NATIVE_POLLS_PER_WINDOW, NATIVE_POLL_WINDOW_MS};

// REQ: OA-REG-016
// Derivation: the bound is MAX_NATIVE_POLLS_PER_WINDOW (3,000) charges in a window: the limit
// itself is not exhausted, the next charge is, and a charge adds exactly one.
#[test]
fn the_poll_window_is_exhausted_by_one_charge_past_the_limit() {
    let mut polls = NativePolls::default();
    assert!(!polls.exhausted());
    polls.charge(0);
    assert_eq!(polls.charged, 1);
    for _ in 1..MAX_NATIVE_POLLS_PER_WINDOW {
        polls.charge(0);
    }
    assert_eq!(polls.charged, MAX_NATIVE_POLLS_PER_WINDOW);
    assert!(!polls.exhausted());
    polls.charge(0);
    assert!(polls.exhausted());
    polls.charge(0);
    assert!(polls.exhausted());
}

// REQ: OA-REG-016
#[test]
fn a_charge_one_millisecond_before_the_window_ends_stays_in_it_and_at_its_end_opens_the_next() {
    let mut polls = NativePolls::default();
    polls.charge(0);
    polls.charge(NATIVE_POLL_WINDOW_MS - 1);
    assert_eq!(polls.charged, 2);
    polls.charge(NATIVE_POLL_WINDOW_MS);
    assert_eq!(polls.charged, 1);
    assert_eq!(polls.window_start_ms, NATIVE_POLL_WINDOW_MS);
}

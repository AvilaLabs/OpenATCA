//! Seventh-train mutant closers for the native session's poll budget (OA-REG-016).

use super::{NativePolls, MAX_NATIVE_POLLS};

// REQ: OA-REG-016
// Derivation: the budget is MAX_NATIVE_POLLS (100,000) charges: one short of it is not exhausted,
// the charge that reaches it is, and a charge adds exactly one.
#[test]
fn the_poll_budget_is_exhausted_by_exactly_the_limit_charges() {
    let mut polls = NativePolls::default();
    assert!(!polls.exhausted());
    polls.charge();
    assert_eq!(polls, NativePolls(1));
    for _ in 1..MAX_NATIVE_POLLS - 1 {
        polls.charge();
    }
    assert_eq!(polls, NativePolls(MAX_NATIVE_POLLS - 1));
    assert!(!polls.exhausted());
    polls.charge();
    assert!(polls.exhausted());
    polls.charge();
    assert!(polls.exhausted());
}

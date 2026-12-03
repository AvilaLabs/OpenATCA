//! Seventh-train mutant closers for the alert and coast lists.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::alert_list::{CA_LINES, MSAW_LINES, ROWS};
use oa_display::coast_list::*;
use oa_display::list::*;

// REQ: OA-DSP-091
// Derivation: the terrain-alert list is a heading plus ROWS (8) rows = 9 lines; the conflict-alert
// list adds a doubt note: 10 lines.
#[test]
fn alert_list_line_counts_are_exact() {
    assert_eq!(ROWS, 8);
    assert_eq!(MSAW_LINES, 9);
    assert_eq!(CA_LINES, 10);
}

// REQ: OA-DSP-091, OA-DSP-108
#[test]
fn build_coast_list_at_draws_the_rows_and_counts_them() {
    let mut call = [0u8; 8];
    call[..3].copy_from_slice(b"ABC");
    let e = CoastEntry {
        callsign: call,
        addr: 1,
        callsign_conflict: false,
        age_s: Some(10),
    };
    let mut l = list_new(coast_caps()).unwrap();
    let st = build_coast_list_at(&mut l, &[e], 0, 50).unwrap();
    assert_eq!(
        st,
        CoastListStats {
            listed: 1,
            shown: 1,
            more: 0,
            expired: 0
        }
    );
    // Heading plus the one row.
    assert_eq!(l.texts.x.len(), 2);
    let mut l2 = list_new(coast_caps()).unwrap();
    let st2 = build_coast_list_at_with(
        &mut l2,
        &[e],
        0,
        50,
        &oa_display::profile::TEXT_SIZES_TODAY,
    )
    .unwrap();
    assert_eq!(st, st2);
    assert_eq!(l.texts.y, l2.texts.y);
}

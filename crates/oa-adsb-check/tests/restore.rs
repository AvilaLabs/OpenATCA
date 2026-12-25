//! The verdict table put back from its rows (OA-REG-158).
#![allow(clippy::unwrap_used)]

use oa_adsb_check::{CheckTable, RefusalCounts};

// REQ: OA-REG-158
#[test]
fn a_table_put_back_from_its_rows_holds_them_and_takes_none_out_of_order() {
    let mut table = CheckTable::<2>::new();
    let counts = RefusalCounts {
        accepted: 7,
        ..*table.counts()
    };
    table.restart(counts);
    assert!(table.restore_row((5, 6, 1, 1)));
    assert!(!table.restore_row((5, 6, 1, 1)), "an address twice");
    assert!(!table.restore_row((4, 6, 1, 1)), "a lower address");
    assert!(
        !table.restore_row((9, 6, 1, 17)),
        "more results than are kept"
    );
    assert!(table.restore_row((9, 8, 0, 16)));
    assert!(!table.restore_row((10, 8, 0, 0)), "no room");
    assert_eq!(
        table.rows().collect::<Vec<_>>(),
        [(5, 6, 1, 1), (9, 8, 0, 16)]
    );
    assert_eq!(*table.counts(), counts);
}

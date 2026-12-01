//! The one conversion from a row's squawk field to a Mode 3/A code.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use oa_adsb::{squawk_code, Squawk, NONE_U16};

// REQ: OA-ADSB-176
#[test]
fn a_row_squawk_is_read_as_four_octal_digits() {
    // The row holds the four digits as a decimal number, so 7700 is the code 0o7700, which is
    // 7*512 + 7*64 = 4032. 7777 is the largest valid code (4095); one step above (7778), any
    // digit 8 or 9 (7708, 7780, 8000, 9999), a fifth digit (10000) and the value just under the
    // absent marker are invalid; the absent marker is absent; 0000 and 0001 are real codes.
    for (raw, expected) in [
        (NONE_U16, Squawk::Absent),
        (0, Squawk::Code(0)),
        (1, Squawk::Code(1)),
        (7, Squawk::Code(7)),
        (10, Squawk::Code(8)),
        (1200, Squawk::Code(0o1200)),
        (7500, Squawk::Code(0o7500)),
        (7600, Squawk::Code(0o7600)),
        (7700, Squawk::Code(4032)),
        (7776, Squawk::Code(0o7776)),
        (7777, Squawk::Code(4095)),
        (7778, Squawk::Invalid),
        (7708, Squawk::Invalid),
        (7780, Squawk::Invalid),
        (8000, Squawk::Invalid),
        (9999, Squawk::Invalid),
        (10_000, Squawk::Invalid),
        (NONE_U16 - 1, Squawk::Invalid),
    ] {
        assert_eq!(squawk_code(raw), expected, "{raw}");
    }
}

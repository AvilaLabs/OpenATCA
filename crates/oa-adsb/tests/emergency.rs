//! The ADS-B emergency status: the message and the readsb text (OA-ADSB-179).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use oa_adsb::emergency::*;

/// The ME field of a type code 28 subtype 1 message built from the layout of DO-260B, bit by bit,
/// from four octal digits (A B C D) written in the order the identity field gives them.
fn me(status: u8, digits: [u8; 4]) -> [u8; 7] {
    let [a, b, c, d] = digits;
    let bits = [
        c & 1,
        a & 1,
        (c >> 1) & 1,
        (a >> 1) & 1,
        (c >> 2) & 1,
        (a >> 2) & 1,
        0,
        b & 1,
        d & 1,
        (b >> 1) & 1,
        (d >> 1) & 1,
        (b >> 2) & 1,
        (d >> 2) & 1,
    ];
    let id = bits.iter().fold(0u16, |v, &x| v << 1 | u16::from(x));
    [
        28 << 3 | 1,
        status << 5 | (id >> 8) as u8,
        (id & 0xff) as u8,
        0,
        0,
        0,
        0,
    ]
}

// REQ: OA-ADSB-179
#[test]
fn a_squawk_and_status_message_gives_its_state_and_its_code() {
    // 7700 with a general emergency; 7500 unlawful; 7600 no communications; an ordinary code with
    // each state; every state value is read as written.
    let general = status_of_me(&me(1, [7, 7, 0, 0])).unwrap();
    assert_eq!(
        general,
        EmergencyMessage {
            status: STATUS_GENERAL,
            squawk: 0o7700
        }
    );
    let hijack = status_of_me(&me(5, [7, 5, 0, 0])).unwrap();
    assert_eq!(hijack.status, STATUS_UNLAWFUL_INTERFERENCE);
    assert_eq!(hijack.squawk, 0o7500);
    let nordo = status_of_me(&me(4, [7, 6, 0, 0])).unwrap();
    assert_eq!(
        (nordo.status, nordo.squawk),
        (STATUS_NO_COMMUNICATIONS, 0o7600)
    );
    for status in 0..8 {
        let m = status_of_me(&me(status, [1, 2, 3, 4])).unwrap();
        assert_eq!((m.status, m.squawk), (status, 0o1234));
    }
    // The code is read digit by digit: every one of the 4,096 codes comes back as it went in.
    for code in 0u16..4096 {
        let digits = [
            (code >> 9 & 7) as u8,
            (code >> 6 & 7) as u8,
            (code >> 3 & 7) as u8,
            (code & 7) as u8,
        ];
        assert_eq!(status_of_me(&me(1, digits)).unwrap().squawk, code);
    }
}

// REQ: OA-ADSB-179
#[test]
fn a_message_that_is_not_type_28_subtype_1_has_no_status() {
    let good = me(1, [7, 7, 0, 0]);
    assert!(status_of_me(&good).is_some());
    for subtype in [0u8, 2, 3, 7] {
        let mut m = good;
        m[0] = 28 << 3 | subtype;
        assert_eq!(status_of_me(&m), None, "subtype {subtype}");
    }
    for tc in [0u8, 1, 9, 19, 27, 29, 31] {
        let mut m = good;
        m[0] = tc << 3 | 1;
        assert_eq!(status_of_me(&m), None, "type code {tc}");
    }
}

// REQ: OA-ADSB-179
#[test]
fn the_readsb_names_are_the_eight_states_and_nothing_else() {
    for (name, status) in [
        ("none", 0),
        ("general", 1),
        ("lifeguard", 2),
        ("minfuel", 3),
        ("nordo", 4),
        ("unlawful", 5),
        ("downed", 6),
        ("reserved", 7),
    ] {
        assert_eq!(status_of_name(name), Some(status));
    }
    for name in ["", "None", "emergency", "general ", "7700", "hijack"] {
        assert_eq!(status_of_name(name), None, "{name:?}");
    }
}

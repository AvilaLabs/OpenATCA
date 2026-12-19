//! View commands: the limits, the steps, the text forms and the log record.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log_codec::{Dec, Enc};
use crate::input_log_codec_ext::{decode_view_command, encode_view_command};
use crate::liveview::{
    check_offset, check_range, e7_text, parse_view, receipt_line, step_range, Resolved,
    ViewCommand, ViewReceipt, ViewRequest, MAX_OFFSET_CNM, MAX_RANGE_NM, MIN_RANGE_NM, RANGE_STEPS,
};

fn request(line: &str) -> Result<ViewRequest, String> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    parse_view(&fields).expect("a view verb").map(|a| a.request)
}

// Derivation: 1 and 1000 are the limits themselves and are taken; 0 and 1001 are the first values
// outside them, and the extremes of the integer type are refused without overflow.
// REQ: OA-DSP-133
#[test]
fn the_range_limits_are_exact() {
    assert_eq!((MIN_RANGE_NM, MAX_RANGE_NM), (1, 1000));
    assert_eq!(check_range(1), Ok(1));
    assert_eq!(check_range(1000), Ok(1000));
    for nm in [0, 1001, -1, i32::MIN, i32::MAX] {
        assert!(check_range(nm)
            .unwrap_err()
            .contains("outside 1 to 1000 NM"));
    }
    assert_eq!(MAX_OFFSET_CNM, 200_000);
    assert!(check_offset(MAX_OFFSET_CNM, -MAX_OFFSET_CNM).is_ok());
    assert!(check_offset(MAX_OFFSET_CNM + 1, 0).is_err());
    assert!(check_offset(0, -MAX_OFFSET_CNM - 1).is_err());
    assert!(check_offset(i32::MIN, 0).is_err());
}

// Derivation: the ladder is strictly increasing within the limits. In from a step goes to the step
// below and out to the step above; from between two steps in goes to the one below and out to the
// one above; at the ends the way is refused naming the end.
// REQ: OA-DSP-133
#[test]
fn range_steps_go_to_the_next_step_in_or_out() {
    assert!(RANGE_STEPS.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(RANGE_STEPS.first(), Some(&MIN_RANGE_NM));
    assert_eq!(RANGE_STEPS.last(), Some(&MAX_RANGE_NM));
    assert_eq!(step_range(180.0, true), Ok(150));
    assert_eq!(step_range(180.0, false), Ok(200));
    assert_eq!(step_range(100.0, true), Ok(80));
    assert_eq!(step_range(100.0, false), Ok(150));
    assert_eq!(step_range(12.5, true), Ok(10));
    assert_eq!(step_range(12.5, false), Ok(20));
    assert_eq!(step_range(2.0, true), Ok(1));
    assert_eq!(step_range(999.0, false), Ok(1000));
    assert!(step_range(1.0, true).unwrap_err().contains("least"));
    assert!(step_range(0.5, true).unwrap_err().contains("least"));
    assert!(step_range(1000.0, false).unwrap_err().contains("greatest"));
    assert_eq!(step_range(0.5, false), Ok(1));
    assert_eq!(step_range(1600.0, true), Ok(1000));
}

// Derivation: seven places, sign kept for a value that rounds to 0.x, the least value and zero.
// REQ: OA-DSP-133
#[test]
fn coordinates_are_shown_to_seven_places() {
    assert_eq!(e7_text(410_000_000), "41.0000000");
    assert_eq!(e7_text(-870_000_000), "-87.0000000");
    assert_eq!(e7_text(-5_000_000), "-0.5000000");
    assert_eq!(e7_text(1), "0.0000001");
    assert_eq!(e7_text(0), "0.0000000");
    assert_eq!(e7_text(i32::MIN), "-214.7483648");
}

// Derivation: each form reads to the request it names; decimals are exact (no floating point), a
// plus sign and a leading minus are allowed, eight places are one too many; a value outside what
// the scope takes still parses (it is refused and audited when taken); the wrong shapes are errors.
// REQ: OA-DSP-133
#[test]
fn the_view_words_read_exactly() {
    assert_eq!(request("RANGE 90"), Ok(ViewRequest::Range { nm: 90 }));
    assert_eq!(request("RANGE 0"), Ok(ViewRequest::Range { nm: 0 }));
    assert_eq!(request("RANGE -3"), Ok(ViewRequest::Range { nm: -3 }));
    assert_eq!(
        request("RANGE IN"),
        Ok(ViewRequest::RangeStep { inward: true })
    );
    assert_eq!(
        request("RANGE OUT"),
        Ok(ViewRequest::RangeStep { inward: false })
    );
    assert_eq!(
        request("CENTRE 41.5 -87.25"),
        Ok(ViewRequest::Centre {
            lat_e7: 415_000_000,
            lon_e7: -872_500_000
        })
    );
    assert_eq!(
        request("CENTRE +0.0000001 -0.5"),
        Ok(ViewRequest::Centre {
            lat_e7: 1,
            lon_e7: -5_000_000
        })
    );
    assert_eq!(
        request("CENTRE 95 200"),
        Ok(ViewRequest::Centre {
            lat_e7: 950_000_000,
            lon_e7: 2_000_000_000
        })
    );
    assert_eq!(
        request("CENTRE BY -10.5 0.05"),
        Ok(ViewRequest::CentreBy {
            north_cnm: -1050,
            east_cnm: 5
        })
    );
    assert_eq!(
        request("CENTRE FIX FIXB"),
        Ok(ViewRequest::CentreFix {
            ident: *b"FIXB\0\0\0\0"
        })
    );
    assert_eq!(
        request("PROFILE 100 600"),
        Ok(ViewRequest::Profile {
            pitch_um: 100,
            distance_mm: 600
        })
    );
    for line in [
        "CENTRE 41.12345678 0",
        "CENTRE .5 0",
        "CENTRE 5. 0",
        "CENTRE 1234567 0",
        "CENTRE 41 -",
        "CENTRE 4 1 0",
        "CENTRE BY 0.001 0",
        "CENTRE BY x 0",
        "RANGE 99999999999",
        "PROFILE 65536 600",
        "PROFILE 100 -1",
        "RANGE FAR",
        "PROFILE",
    ] {
        assert!(request(line).is_err(), "{line}");
    }
    assert!(parse_view(&["NEXT"]).is_none());
    assert!(parse_view(&[]).is_none());
}

// Derivation: the console says each taken command with what it set, and the chain sequence.
// REQ: OA-DSP-133
#[test]
fn a_taken_command_is_said_with_what_it_set_and_its_audit_number() {
    let receipt = |resolved| ViewReceipt {
        audit_sequence: 7,
        resolved,
    };
    assert_eq!(
        receipt_line(
            1,
            "RANGE",
            &receipt(Resolved {
                range_nm: Some(90.0),
                centre: None,
                profile: None
            })
        ),
        "RANGE UNIT 1 90 NM AUDIT 7"
    );
    assert_eq!(
        receipt_line(
            2,
            "CENTRE",
            &receipt(Resolved {
                range_nm: None,
                centre: Some((410_000_000, -850_000_000)),
                profile: None
            })
        ),
        "CENTRE UNIT 2 41.0000000 -85.0000000 AUDIT 7"
    );
    assert_eq!(
        receipt_line(
            2,
            "PROFILE",
            &receipt(Resolved {
                range_nm: None,
                centre: None,
                profile: Some((100, 600))
            })
        ),
        "PROFILE UNIT 2 100 UM 600 MM AUDIT 7"
    );
}

fn round(command: ViewCommand) {
    let mut enc = Enc::new();
    encode_view_command(&mut enc, &command);
    let mut dec = Dec::new(&enc.bytes);
    assert_eq!(decode_view_command(&mut dec).unwrap(), command);
    dec.finish().unwrap();
    for cut in 0..enc.bytes.len() {
        let mut short = Dec::new(&enc.bytes[..cut]);
        assert!(decode_view_command(&mut short).is_err(), "cut {cut}");
    }
}

// Derivation: every request kind reads back as written and no strict prefix is taken for it; a
// request tag that is not one is refused.
// REQ: OA-DSP-133
#[test]
fn the_log_record_round_trips_and_refuses_what_it_did_not_write() {
    let make = |request| ViewCommand {
        principal: 2,
        time_ns: 5_000_000_000,
        request,
    };
    for request in [
        ViewRequest::Range { nm: 90 },
        ViewRequest::Range { nm: i32::MIN },
        ViewRequest::RangeStep { inward: true },
        ViewRequest::RangeStep { inward: false },
        ViewRequest::Centre {
            lat_e7: -415_000_000,
            lon_e7: 1_799_999_999,
        },
        ViewRequest::CentreFix {
            ident: *b"KORD\0\0\0\0",
        },
        ViewRequest::CentreBy {
            north_cnm: -200_000,
            east_cnm: 200_000,
        },
        ViewRequest::Profile {
            pitch_um: 65_535,
            distance_mm: 1,
        },
    ] {
        round(make(request));
    }
    let mut enc = Enc::new();
    encode_view_command(&mut enc, &make(ViewRequest::RangeStep { inward: true }));
    let mut bad = enc.bytes.clone();
    bad[16] = 9;
    assert!(decode_view_command(&mut Dec::new(&bad)).is_err());
}

// Derivation: the largest record the family writes is a view command by unit 2 with the widest
// coordinates (a centre at the extreme of both) and the longest refusal text. A row of the outbox
// holds it.
// REQ: OA-REG-116
#[test]
fn the_largest_command_the_family_accepts_fits_a_row_of_the_outbox() {
    let a = crate::alert_control::AlertControlAudit {
        audit_log: std::path::PathBuf::from("/nonexistent/never-opened.log"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(
            b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n",
        )
        .unwrap(),
    };
    for request in [
        ViewRequest::Centre {
            lat_e7: i32::MIN,
            lon_e7: i32::MIN,
        },
        ViewRequest::CentreBy {
            north_cnm: i32::MIN,
            east_cnm: i32::MIN,
        },
        ViewRequest::Profile {
            pitch_um: u16::MAX,
            distance_mm: u16::MAX,
        },
    ] {
        let command = ViewCommand {
            principal: 2,
            time_ns: i64::MAX,
            request,
        };
        let event = crate::liveview::refusal_event(&a, &command, &"x".repeat(400)).unwrap();
        assert!(crate::entry_pending::Queued::from_event(&event, Some(u64::MAX), None).is_ok());
    }
}

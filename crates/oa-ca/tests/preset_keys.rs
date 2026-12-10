//! The key table of a facility preset and `ca_preset_parse` agree: each range of the table is the
//! range the parser enforces, at both sides of each end, and the keys stand in the order of the
//! table. Every preset value here is a SYNTHETIC TEST VALUE.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_ca::keys::{
    CA_PRESET_KEYS, PRESET_FACILITY, PRESET_INHIBIT_MAX_DURATION_NS, PRESET_INHIBIT_MAX_EXTENT_E7,
    PRESET_INHIBIT_MAX_START_AHEAD_NS, PRESET_MAX_ALERT_SUPPRESSION_NS, PRESET_VOLUME,
};
use oa_ca::{ca_preset_parse, MAX_VOLUMES};
use oa_safety::keys::{Bound, KeyDoc};

const BOX: &str = "box,-900000000,900000000,-1800000000,1800000000,-1000,60000,9260,1000";

fn body(facility: &str, suppression: &str, inhibit: &[(&str, String)], volumes: usize) -> String {
    let mut text = format!(
        "OACA-PRESET-1\nfacility={facility}\ndefault={BOX}\nmax_alert_suppression_ns={suppression}\nallow_military_group_suppression=false\n"
    );
    for (key, value) in inhibit {
        text.push_str(&format!("{key}={value}\n"));
    }
    for _ in 0..volumes {
        text.push_str(&format!("volume={BOX}\n"));
    }
    text
}

fn parse(text: &str) -> Result<(), &'static str> {
    ca_preset_parse(text.as_bytes(), "ZAU")
        .map(|_| ())
        .map_err(|e| e.reason)
}

/// The refusal a value outside a key's range gets.
fn refusal_of(key: &KeyDoc) -> &'static str {
    if key.name == "max_alert_suppression_ns" {
        "preset suppression duration"
    } else {
        "preset inhibit policy"
    }
}

/// The preset with `key` set to `v` and every other key at a value inside its range.
fn with(key: &KeyDoc, v: i64) -> String {
    match key.name {
        "max_alert_suppression_ns" => body("ZAU", &v.to_string(), &[], 0),
        name => body("ZAU", "60000000000", &[(name, v.to_string())], 0),
    }
}

#[test]
fn every_numeric_range_of_the_preset_table_is_the_range_the_parser_enforces() {
    for key in [
        &PRESET_MAX_ALERT_SUPPRESSION_NS,
        &PRESET_INHIBIT_MAX_DURATION_NS,
        &PRESET_INHIBIT_MAX_START_AHEAD_NS,
        &PRESET_INHIBIT_MAX_EXTENT_E7,
    ] {
        let (low, low_in) = match key.min {
            Bound::Incl(m) => (m as i64 - 1, m as i64),
            Bound::Excl(m) => (m as i64, m as i64 + 1),
            _ => panic!("{} has no lower bound", key.name),
        };
        assert_eq!(
            parse(&with(key, low)),
            Err(refusal_of(key)),
            "{} at {low}",
            key.name
        );
        assert_eq!(
            parse(&with(key, low_in)),
            Ok(()),
            "{} at {low_in}",
            key.name
        );
        match key.max {
            Bound::Incl(m) => {
                assert_eq!(
                    parse(&with(key, m as i64)),
                    Ok(()),
                    "{} at its maximum",
                    key.name
                );
                assert_eq!(
                    parse(&with(key, m as i64 + 1)),
                    Err(refusal_of(key)),
                    "{} over its maximum",
                    key.name
                );
            }
            Bound::Unbounded => {
                assert_eq!(
                    parse(&with(key, i64::MAX)),
                    Ok(()),
                    "{} at i64::MAX",
                    key.name
                );
            }
            _ => panic!("{} has an unexpected upper bound", key.name),
        }
    }
}

#[test]
fn the_facility_length_and_the_volume_count_follow_their_rows() {
    let Bound::Incl(longest) = PRESET_FACILITY.max else {
        panic!("facility maximum");
    };
    let long = "A".repeat(longest as usize);
    let text = body(&long, "none", &[], 0);
    assert_eq!(ca_preset_parse(text.as_bytes(), &long).map(|_| ()), Ok(()));
    let over = "A".repeat(longest as usize + 1);
    let text = body(&over, "none", &[], 0);
    assert!(ca_preset_parse(text.as_bytes(), &over).is_err());
    assert!(ca_preset_parse(body("", "none", &[], 0).as_bytes(), "").is_err());
    let Bound::Incl(most) = PRESET_VOLUME.max else {
        panic!("volume maximum");
    };
    assert_eq!(most as usize, MAX_VOLUMES);
    assert_eq!(parse(&body("ZAU", "none", &[], MAX_VOLUMES)), Ok(()));
    assert_eq!(
        parse(&body("ZAU", "none", &[], MAX_VOLUMES + 1)),
        Err("preset volume count")
    );
}

#[test]
fn the_table_lists_the_keys_in_the_order_of_the_body_and_none_is_no_limit() {
    let names: Vec<&str> = CA_PRESET_KEYS.iter().map(|k| k.name).collect();
    assert_eq!(
        names,
        [
            "facility",
            "default",
            "max_alert_suppression_ns",
            "allow_military_group_suppression",
            "inhibit_max_duration_ns",
            "inhibit_max_start_ahead_ns",
            "inhibit_max_extent_e7",
            "volume"
        ]
    );
    let all = body(
        "ZAU",
        "none",
        &[
            ("inhibit_max_duration_ns", "none".into()),
            ("inhibit_max_start_ahead_ns", "none".into()),
            ("inhibit_max_extent_e7", "none".into()),
        ],
        1,
    );
    let preset = ca_preset_parse(all.as_bytes(), "ZAU").unwrap();
    assert_eq!(preset.max_alert_suppression_ns, None);
    assert_eq!(preset.inhibit_max_duration_ns, None);
    // Out of order is refused, as before.
    let swapped = body(
        "ZAU",
        "none",
        &[
            ("inhibit_max_start_ahead_ns", "0".into()),
            ("inhibit_max_duration_ns", "1".into()),
        ],
        0,
    );
    assert!(parse(&swapped).is_err());
}

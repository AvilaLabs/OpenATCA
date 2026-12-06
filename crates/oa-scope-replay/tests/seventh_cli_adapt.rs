//! Seventh-train mutant closers: the position profile reader and the measurement-time column.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_scope_replay::adapt::{meas_index, row_columns, row_columns_with_meas, ColumnBuf};
use oa_scope_replay::cli::{read_position_profile, CliError};
use oa_scope_replay::position::{
    parse_position_profile, PositionSettings, MAX_POSITION_PROFILE_BYTES,
};
use oa_track::{output_new, output_new_with_meas};
use std::io::Write;

fn profile_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("oa-seventh-{}-{name}", std::process::id()));
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(bytes).unwrap();
    path
}

/// A valid profile of exactly `n` bytes: the two keys, then a comment line padded to size.
fn padded(n: usize) -> Vec<u8> {
    let head = b"pitch_um 250\ndistance_mm 600\n#";
    let mut v = head.to_vec();
    v.resize(n, b'x');
    v
}

// REQ: OA-DSP-127
// Derivation: the limit is 512 bytes; a file of 512 is read, one of 513 is refused naming both.
#[test]
fn a_profile_file_is_read_up_to_the_limit_and_refused_one_over() {
    assert_eq!(MAX_POSITION_PROFILE_BYTES, 512);
    let at = profile_file("at", &padded(512));
    let ok = read_position_profile(&at).unwrap();
    assert_eq!(
        ok,
        PositionSettings {
            pitch_um: 250,
            distance_mm: 600,
            brightness_pct: None
        }
    );
    let under = profile_file("under", &padded(511));
    assert_eq!(read_position_profile(&under).unwrap(), ok);
    let over = profile_file("over", &padded(513));
    match read_position_profile(&over) {
        Err(CliError::Usage(m)) => {
            assert!(m.contains("is 513 bytes"), "{m}");
            assert!(m.contains("at most 512"), "{m}");
        }
        other => panic!("{other:?}"),
    }
    for p in [at, under, over] {
        std::fs::remove_file(p).unwrap();
    }
}

// REQ: OA-DSP-127
#[test]
fn a_profile_file_that_is_not_utf8_is_refused_naming_file_and_line() {
    let path = profile_file("not-utf8", b"pitch_um 250\n# note\n\xFF\n\xC0\xAF\n");
    match read_position_profile(&path) {
        Err(CliError::Usage(m)) => {
            assert_eq!(m, format!("{}: line 3 is not UTF-8", path.display()));
        }
        other => panic!("{other:?}"),
    }
    std::fs::remove_file(path).unwrap();
}

// REQ: OA-DSP-127
#[test]
fn a_profile_value_is_plain_decimal_digits_only() {
    for bad in ["+250", "-1", "2 50", "0x10", "25a", "", " 250"] {
        let text = format!("pitch_um {bad}\ndistance_mm 600\n");
        let e = parse_position_profile(&text).unwrap_err();
        assert_eq!(
            e, "position profile line 1: bad value for pitch_um",
            "{bad:?}"
        );
    }
    assert_eq!(
        parse_position_profile("pitch_um 250\ndistance_mm 600\n")
            .unwrap()
            .pitch_um,
        250
    );
}

// REQ: OA-DSP-099
#[test]
fn the_trackers_own_meas_column_is_used_only_when_recorded_and_the_same_length() {
    let mut buf = ColumnBuf::default();
    // No measurement column recorded, no rows: none (the display shows OLD?).
    let plain = output_new(4);
    assert!(row_columns(&plain, &mut buf).meas_ns.is_none());
    // Recorded, no rows: its own, empty.
    let rec = output_new_with_meas(4);
    assert_eq!(row_columns(&rec, &mut buf).meas_ns, Some(&[][..]));
    // Recorded but a column of another length than the rows: not its own.
    let mut skew = output_new_with_meas(4);
    skew.meas_ns.push(5);
    assert!(row_columns(&skew, &mut buf).meas_ns.is_none());
    // With the caller's index the unrecorded table takes the index's (empty here) column.
    let idx = meas_index(&[]);
    assert_eq!(
        row_columns_with_meas(&plain, &mut buf, &idx).meas_ns,
        Some(&[][..])
    );
}

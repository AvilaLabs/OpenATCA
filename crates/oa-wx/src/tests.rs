//! Tests of the weather crate. Each is tagged with the requirement it holds (docs/requirements/
//! weather.md); each has a named break (a one-line change to the code that it must catch) in the
//! test's own comment.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::layer::{Cell, Config, Freshness, Window};
use crate::levels::{
    descriptor, en_route_level, level_of, terminal_level, Mode, NO_COVERAGE_LEVEL,
};
use crate::mrms::{Sample, LAST_POINT_TOLERANCE};
use crate::png::{adler32, decode_gray, MAX_CHUNKS};
use crate::testenc::{
    chunk, gzip, message, png, png_from_zlib, scanlines, zlib_stored, Spec, SMALL_VALID_S,
};
use crate::Trouble;
use crate::{
    build, decode, decode_gz, gunzip, notice, WeatherFeed, WxError, BASE_FACTOR,
    FUTURE_TOLERANCE_S, MAX_CELLS, MAX_CELLS_LIMIT, MAX_FACTOR, RUN_FACTOR_MAX, RUN_MAX,
    STALE_LIMIT_MAX_S, STALE_LIMIT_S,
};
use oa_display_interface as dif;

// Offsets of the sections of a `Spec::small` message.
const S1: usize = 16;
const S3: usize = 37;
const S4: usize = 109;
const S5: usize = 143;
const S6: usize = 164;
const S7: usize = 170;

const LON0: i32 = -1_000_000_000;
const LAT0: i32 = 400_000_000;
const STEP: i32 = 100_000;

/// A grid whose point at (col, row) is `f`, over `Spec::small`.
fn mosaic(ni: u32, nj: u32, f: &dyn Fn(u32, u32) -> Option<i32>) -> crate::Mosaic {
    decode(&message(&Spec::small(ni, nj), f)).unwrap()
}

/// The window of exactly the centres of the whole grid.
fn whole(ni: u32, nj: u32) -> Window {
    Window {
        south_e7: LAT0 - (nj as i32 - 1) * STEP,
        west_e7: LON0,
        north_e7: LAT0,
        east_e7: LON0 + (ni as i32 - 1) * STEP,
    }
}

fn cfg(mode: Mode, ni: u32, nj: u32) -> Config {
    Config::new(mode, whole(ni, nj))
}

/// The bytes of a message with `bytes` written at `at`.
fn patched(spec: &Spec, at: usize, bytes: &[u8]) -> Vec<u8> {
    let mut m = message(spec, &|c, r| Some((c + r) as i32 * 10 + 200));
    m[at..at + bytes.len()].copy_from_slice(bytes);
    m
}

fn small() -> Vec<u8> {
    message(&Spec::small(13, 9), &|c, r| Some((c + r) as i32 * 10 + 200))
}

fn refusal(bytes: &[u8]) -> WxError {
    decode(bytes).unwrap_err()
}

/// `message` with section 7 replaced by `image` (a PNG), the length rewritten.
fn with_image(msg: &[u8], image: &[u8]) -> Vec<u8> {
    let mut out = msg[..S7].to_vec();
    out.extend_from_slice(&(5 + image.len() as u32).to_be_bytes());
    out.push(7);
    out.extend_from_slice(image);
    out.extend_from_slice(b"7777");
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_be_bytes());
    out
}

// ---- levels ---------------------------------------------------------------------------------

// REQ: OA-WX-005
#[test]
fn terminal_levels_change_at_exactly_the_faa_boundaries_and_ours() {
    // Derivation: JO 7110.65BB 2-6-4 / AIM 7-1-12: LIGHT < 26 dBZ, MODERATE 26 to 40, HEAVY > 40 to
    // 50, EXTREME > 50; level 1 = LIGHT, 2 = MODERATE, 3 and 4 = HEAVY, 5 and 6 = EXTREME. Ours:
    // floor 18.0, 3|4 at 46.0, 5|6 at 57.0. Tenths of dBZ.
    // Break: change `t < MODERATE_FROM_TENTHS` to `<=` (26.0 would be level 1).
    let table: [(i32, u8); 24] = [
        (i32::MIN, 0),
        (-990, 0),
        (0, 0),
        (179, 0),
        (180, 1),
        (181, 1),
        (259, 1),
        (260, 2),
        (261, 2),
        (399, 2),
        (400, 2),
        (401, 3),
        (459, 3),
        (460, 3),
        (461, 4),
        (499, 4),
        (500, 4),
        (501, 5),
        (569, 5),
        (570, 5),
        (571, 6),
        (572, 6),
        (1000, 6),
        (i32::MAX, 6),
    ];
    for (t, want) in table {
        assert_eq!(terminal_level(t), want, "{t} tenths");
    }
}

// REQ: OA-WX-005
#[test]
fn the_descriptors_are_the_faa_words_for_the_levels() {
    // Derivation: 2-6-4e: 1 LIGHT, 2 MODERATE, 3 and 4 HEAVY, 5 and 6 EXTREME.
    // Break: return "MODERATE" for level 3.
    let words: Vec<&str> = (0..=7).map(descriptor).collect();
    assert_eq!(
        words,
        ["NONE", "LIGHT", "MODERATE", "HEAVY", "HEAVY", "EXTREME", "EXTREME", "NONE"]
    );
}

// REQ: OA-WX-006
#[test]
fn the_en_route_scope_shows_moderate_heavy_and_extreme_and_never_light() {
    // Derivation: 2-6-4 note "Light precipitation is not displayed in ERAM"; 2-6-4g lowest
    // displayable MODERATE, highest HEAVY to EXTREME. Levels 2, 4 and 6 are ours.
    // Break: map level 1 to 2 (light would be drawn).
    let table: [(i32, u8); 14] = [
        (179, 0),
        (180, 0),
        (259, 0),
        (260, 2),
        (400, 2),
        (401, 4),
        (460, 4),
        (461, 4),
        (500, 4),
        (501, 6),
        (570, 6),
        (571, 6),
        (i32::MIN, 0),
        (i32::MAX, 6),
    ];
    for (t, want) in table {
        assert_eq!(en_route_level(t), want, "{t} tenths");
        assert_eq!(level_of(Mode::EnRoute, t), want);
        assert_eq!(level_of(Mode::Terminal, t), terminal_level(t));
    }
}

// ---- decoding -------------------------------------------------------------------------------

// REQ: OA-WX-007
#[test]
fn a_small_message_decodes_to_every_point_the_grid_and_the_valid_time() {
    // Derivation: the encoder writes (col + row) * 1 dBZ + 20 dBZ in tenths at each point, 13 by 9
    // points, filters 0 to 4 in turn on the rows. The grid is 40 N, 100 W (written as 260 E),
    // 0.01 degree. The time is 2026-12-20 23:58:42Z = 1,797,811,122 s.
    // Break: unfilter filter 3 with `(left + up) / 3`.
    let m = decode(&small()).unwrap();
    assert_eq!(m.valid_s, SMALL_VALID_S);
    assert_eq!(SMALL_VALID_S, 1_797_811_122);
    assert_eq!((m.grid.ni, m.grid.nj), (13, 9));
    assert_eq!((m.grid.la1_e7, m.grid.lo1_e7), (LAT0, LON0));
    assert_eq!((m.grid.di_e7, m.grid.dj_e7), (STEP, STEP));
    for r in 0..9u32 {
        for c in 0..13u32 {
            let want = (c + r) as i32 * 10 + 200;
            assert_eq!(m.sample(c, r), Some(Sample::Dbz(want)), "{c},{r}");
            assert_eq!(m.tenths(c, r), Some(want));
        }
    }
    assert_eq!(m.sample(13, 0), None);
    assert_eq!(m.sample(0, 9), None);
    assert_eq!(m.tenths(13, 0), None);
    assert_eq!(m.grid.lat_e7(8), i64::from(LAT0) - 8 * i64::from(STEP));
    assert_eq!(m.grid.lon_e7(12), i64::from(LON0) + 12 * i64::from(STEP));
    assert_eq!(m.counts.points, 117);
    assert_eq!(m.counts.dbz, 117);
}

// REQ: OA-WX-007
#[test]
fn the_two_no_value_codes_are_kept_apart_and_counted() {
    // Derivation: the product writes -999.0 outside coverage and -99.0 inside coverage with no
    // echo; 6 by 4 points: column 0 no coverage (4), column 1 no echo (4), the rest 12.5 dBZ
    // (-125 tenths is a value, not a code): 24 points = 4 + 4 + 16.
    // Break: treat -990 as `Dbz` in `sample_of`.
    let m = mosaic(6, 4, &|c, _| match c {
        0 => None,
        1 => Some(-990),
        _ => Some(125),
    });
    assert_eq!(m.sample(0, 0), Some(Sample::NoCoverage));
    assert_eq!(m.sample(1, 3), Some(Sample::NoEcho));
    assert_eq!(m.sample(2, 0), Some(Sample::Dbz(125)));
    assert_eq!(m.tenths(0, 0), None);
    assert_eq!(m.tenths(1, 0), None);
    assert_eq!(m.counts.points, 24);
    assert_eq!(m.counts.no_coverage, 4);
    assert_eq!(m.counts.no_echo, 4);
    assert_eq!(m.counts.dbz, 16);
}

// REQ: OA-WX-007
#[test]
fn the_valid_time_is_exact_at_the_ends_of_its_range_and_in_a_leap_year() {
    // Derivation: 2000-01-01T00:00:00Z = 946,684,800; 2028-02-29T23:59:59Z = 1,835,481,599;
    // 2099-12-31T23:59:59Z = 4,102,444,799 (calendar arithmetic, checked against Python's
    // calendar.timegm).
    // Break: allow years from 1999.
    for (time, want) in [
        ((2000, 1, 1, 0, 0, 0), 946_684_800),
        ((2028, 2, 29, 23, 59, 59), 1_835_481_599),
        ((2099, 12, 31, 23, 59, 59), 4_102_444_799),
    ] {
        let mut spec = Spec::small(2, 2);
        spec.time = time;
        assert_eq!(
            decode(&message(&spec, &|_, _| Some(300))).unwrap().valid_s,
            want
        );
    }
}

// REQ: OA-WX-007
#[test]
fn a_time_that_does_not_exist_is_refused() {
    // Derivation: each is one past an edge: year 1999 and 2100, 2027-02-29, month 13, day 0, day 32,
    // hour 24, minute 60, second 60.
    // Break: accept second 60.
    for time in [
        (1999, 12, 31, 23, 59, 59),
        (2100, 1, 1, 0, 0, 0),
        (2027, 2, 29, 0, 0, 0),
        (2026, 13, 1, 0, 0, 0),
        (2026, 0, 1, 0, 0, 0),
        (2026, 12, 0, 0, 0, 0),
        (2026, 12, 32, 0, 0, 0),
        (2026, 4, 31, 0, 0, 0),
        (2026, 12, 20, 24, 0, 0),
        (2026, 12, 20, 23, 60, 0),
        (2026, 12, 20, 23, 59, 60),
    ] {
        let mut spec = Spec::small(2, 2);
        spec.time = time;
        let e = refusal(&message(&spec, &|_, _| Some(300)));
        assert!(matches!(e, WxError::BadTime(_)), "{time:?}: {e}");
    }
}

// REQ: OA-WX-007
#[test]
fn a_reference_time_that_is_not_an_observation_time_is_refused() {
    // Derivation: octet 12 of section 1 is the significance of the reference time; 3 is the
    // observation time, 1 is the start of the forecast.
    // Break: skip the significance check.
    let m = patched(&Spec::small(13, 9), S1 + 11, &[1]);
    assert_eq!(
        refusal(&m),
        WxError::BadTime("the reference time is not an observation time")
    );
}

// REQ: OA-WX-002
#[test]
fn the_indicator_edition_length_and_end_are_checked() {
    // Derivation: byte 0 to 3 "GRIB", byte 7 the edition (2), bytes 8 to 15 the message length
    // (the input's own length), the last four bytes "7777".
    // Break: skip the length-equals-input check.
    let ok = small();
    assert!(decode(&ok).is_ok());
    assert_eq!(refusal(&ok[..15]), WxError::Truncated("indicator section"));
    assert_eq!(refusal(&[]), WxError::Truncated("indicator section"));
    let mut bad = ok.clone();
    bad[0] = b'X';
    assert_eq!(refusal(&bad), WxError::NotGrib { offset: 0 });
    let mut bad = ok.clone();
    bad[7] = 1;
    assert_eq!(refusal(&bad), WxError::UnsupportedEdition(1));
    let mut bad = ok.clone();
    bad[7] = 3;
    assert_eq!(refusal(&bad), WxError::UnsupportedEdition(3));
    // A length that is one more or one less than the input.
    let n = ok.len() as u64;
    for wrong in [n + 1, n - 1, 40, 0, MAX_BYTES + 1] {
        let mut bad = ok.clone();
        bad[8..16].copy_from_slice(&wrong.to_be_bytes());
        assert_eq!(refusal(&bad), WxError::BadMessageLength(wrong), "{wrong}");
    }
    let mut bad = ok.clone();
    let last = bad.len() - 1;
    bad[last] = b'8';
    assert_eq!(refusal(&bad), WxError::BadEndMarker);
}

const MAX_BYTES: u64 = crate::MAX_MESSAGE_BYTES;

// REQ: OA-WX-002
#[test]
fn no_cut_or_corrupted_input_panics_and_every_cut_is_refused() {
    // Derivation: every proper prefix of a valid message and of its gzip file is refused (the length,
    // end marker or a structure no longer fits), and every byte of an octet the decoder reads,
    // changed to each of 0x00, 0xFF and its complement, is refused: no change is silently accepted
    // and none panics. Break: stop checking the Adler-32 of the image data.
    let ok = small();
    for n in 0..ok.len() {
        assert!(decode(&ok[..n]).is_err(), "prefix {n}");
    }
    let gz = gzip(&ok);
    for n in 0..gz.len() {
        assert!(decode_gz(&gz[..n]).is_err(), "gzip prefix {n}");
    }
    // The octets the decoder does not read: the reserved bytes of the indicator, the centre, the
    // master and local table versions, the production status and the type of data of section 1, the
    // interpretation of the list and the earth's shape (the angles do not depend on it) in section
    // 3, the generating process to the end of the product definition after the checked octets,
    // and the type of the original values in section 5. Nothing else may change and be accepted.
    let unread = [
        4..6,
        S1 + 5..S1 + 11,
        S1 + 12..S1 + 19,
        S1 + 19..S1 + 21,
        S3 + 11..S3 + 12,
        S3 + 14..S3 + 30,
        // The low octet of the basic angle (0 and 1 are the same unit), the resolution flags, the low
        // octet of the last point (within its tolerance) and the reference value (a whole number is
        // a value) are read and any such value is accepted.
        S3 + 41..S3 + 42,
        S3 + 54..S3 + 55,
        S3 + 58..S3 + 59,
        S3 + 62..S3 + 63,
        S5 + 11..S5 + 15,
        S4 + 11..S4 + 18,
        S4 + 22..S4 + 34,
        S5 + 20..S5 + 21,
    ];
    let mut accepted = Vec::new();
    for i in 0..ok.len() {
        for v in [0x00, 0xFF, !ok[i]] {
            if v == ok[i] {
                continue;
            }
            let mut m = ok.clone();
            m[i] = v;
            let read = !unread.iter().any(|r| r.contains(&i));
            if read && decode(&m).is_ok() {
                accepted.push((i, v));
            }
        }
    }
    assert!(accepted.is_empty(), "changes accepted: {accepted:?}");
}

// REQ: OA-WX-002
#[test]
fn a_message_longer_than_its_bound_is_refused_by_its_length_alone() {
    // Derivation: a message of MAX_MESSAGE_BYTES + 1 bytes that says so is out of bounds before any
    // section is read: zero bytes after a valid indicator, 32 MiB + 1.
    // Break: change the `..=` to `..` in `message_length`.
    let mut big = vec![0u8; MAX_BYTES as usize + 1];
    big[..4].copy_from_slice(b"GRIB");
    big[7] = 2;
    big[8..16].copy_from_slice(&(MAX_BYTES + 1).to_be_bytes());
    assert_eq!(refusal(&big), WxError::BadMessageLength(MAX_BYTES + 1));
    // Exactly the bound is not refused for its length (the zeros after the indicator are refused
    // as something else), and nor is the smallest conceivable message, 41 bytes.
    let mut exact = big.clone();
    exact.truncate(MAX_BYTES as usize);
    exact[8..16].copy_from_slice(&MAX_BYTES.to_be_bytes());
    assert_eq!(refusal(&exact), WxError::BadEndMarker);
    let mut least = vec![0u8; 41];
    least[..4].copy_from_slice(b"GRIB");
    least[7] = 2;
    least[8..16].copy_from_slice(&41u64.to_be_bytes());
    assert_eq!(refusal(&least), WxError::BadEndMarker);
    least[8..16].copy_from_slice(&40u64.to_be_bytes());
    assert_eq!(refusal(&least), WxError::BadMessageLength(40));
}

// REQ: OA-WX-002
#[test]
fn sections_must_come_in_order_and_once() {
    // Derivation: 1, (2), 3, 4, 5, 6, 7. A section number the product does not use, one out of
    // place, and a second run of 3 to 7 (a second field) are each refused by name.
    // Break: accept section 8 in the loop.
    let ok = small();
    let mut bad = ok.clone();
    bad[S3 + 4] = 4; // section 3 numbered 4: 4 after 1
    assert_eq!(refusal(&bad), WxError::SectionOrder { section: 4 });
    let mut bad = ok.clone();
    bad[S1 + 4] = 9;
    assert_eq!(refusal(&bad), WxError::SectionOrder { section: 9 });
    // Missing data section: cut section 7 off (the length and end marker rewritten).
    let mut cut = ok[..S7].to_vec();
    cut.extend_from_slice(b"7777");
    let total = cut.len() as u64;
    cut[8..16].copy_from_slice(&total.to_be_bytes());
    assert_eq!(refusal(&cut), WxError::MissingSection("data section"));
    // A second field: sections 3 to 7 again.
    let mut two = ok[..ok.len() - 4].to_vec();
    two.extend_from_slice(&ok[S3..ok.len() - 4]);
    two.extend_from_slice(b"7777");
    let total = two.len() as u64;
    two[8..16].copy_from_slice(&total.to_be_bytes());
    assert_eq!(refusal(&two), WxError::TooManyFields);
}

// REQ: OA-WX-002
#[test]
fn a_section_length_that_is_impossible_is_refused() {
    // Derivation: a section is at least 5 bytes and ends inside the message.
    // Break: allow lengths below 5.
    let ok = small();
    for (at, len, section) in [(S3, 4u32, 3u8), (S3, 0xFFFF_FFFF, 3), (S5, 4, 5)] {
        let mut bad = ok.clone();
        bad[at..at + 4].copy_from_slice(&len.to_be_bytes());
        assert_eq!(
            refusal(&bad),
            WxError::BadSectionLength {
                section,
                length: len
            }
        );
    }
    // A section 5 that is 20 bytes: the template is read at fixed octets, so only 21 is accepted.
    let mut bad = ok.clone();
    bad[S5..S5 + 4].copy_from_slice(&22u32.to_be_bytes());
    assert!(decode(&bad).is_err());
    // A header cut off by the message's end.
    let mut short = ok[..S7 + 3].to_vec();
    short.extend_from_slice(b"7777");
    let total = short.len() as u64;
    short[8..16].copy_from_slice(&total.to_be_bytes());
    assert!(decode(&short).is_err());
}

// REQ: OA-WX-001
#[test]
fn only_the_merged_reflectivity_qc_composite_is_read() {
    // Derivation: discipline 209 (byte 6), category 10 (section 4 octet 10), number 0 (octet 11),
    // template 4.0 (octets 8 and 9). Any other value is another product.
    // Break: drop the discipline from the comparison.
    let spec = Spec::small(13, 9);
    assert_eq!(
        refusal(&patched(&spec, 6, &[0])),
        WxError::UnsupportedProduct {
            discipline: 0,
            category: 10,
            number: 0
        }
    );
    assert_eq!(
        refusal(&patched(&spec, S4 + 9, &[11])),
        WxError::UnsupportedProduct {
            discipline: 209,
            category: 11,
            number: 0
        }
    );
    assert_eq!(
        refusal(&patched(&spec, S4 + 10, &[1])),
        WxError::UnsupportedProduct {
            discipline: 209,
            category: 10,
            number: 1
        }
    );
    assert_eq!(
        refusal(&patched(&spec, S4 + 7, &[0, 8])),
        WxError::UnsupportedProductTemplate(8)
    );
    assert!(matches!(
        refusal(&patched(&spec, S4 + 5, &[0, 1])),
        WxError::BadProduct(_)
    ));
    assert_eq!(
        refusal(&patched(&spec, S4 + 18, &[0, 0, 0, 1])),
        WxError::BadProduct("forecast time is not 0")
    );
}

// REQ: OA-WX-003
#[test]
fn the_grid_template_scan_mode_and_angle_unit_are_the_products() {
    // Derivation: template 3.0 (octets 13 and 14), scanning mode 0x00 (octet 72), angle unit
    // basic 1 / subdivision 1,000,000 (or basic 0) in octets 39 to 46, flags 0x30 at octet 55, no
    // optional list (octet 11), source of the grid 0 (octet 6), earth shape code 0 to 9 (octet 15).
    // Break: skip the scan-mode check.
    let spec = Spec::small(13, 9);
    assert_eq!(
        refusal(&patched(&spec, S3 + 12, &[0, 1])),
        WxError::UnsupportedGridTemplate(1)
    );
    assert_eq!(
        refusal(&patched(&spec, S3 + 71, &[0x40])),
        WxError::UnsupportedScanMode(0x40)
    );
    assert!(matches!(
        refusal(&patched(&spec, S3 + 5, &[1])),
        WxError::BadGrid(_)
    ));
    assert!(matches!(
        refusal(&patched(&spec, S3 + 10, &[2])),
        WxError::BadGrid(_)
    ));
    assert!(matches!(
        refusal(&patched(&spec, S3 + 14, &[10])),
        WxError::BadGrid(_)
    ));
    assert!(matches!(
        refusal(&patched(&spec, S3 + 54, &[0x20])),
        WxError::BadGrid(_)
    ));
    assert!(matches!(
        refusal(&patched(&spec, S3 + 42, &[0, 0, 0, 1])),
        WxError::BadGrid(_)
    ));
    // Basic angle 0 is accepted as microdegrees.
    assert!(decode(&patched(&spec, S3 + 38, &[0, 0, 0, 0])).is_ok());
}

// REQ: OA-WX-003
#[test]
fn the_grid_size_is_bounded_at_exactly_its_limits() {
    // Derivation: a side of at most 16,384, at most 32 Mi (33,554,432) points, and the count in
    // section 3 the product of the sides. 16,384 by 2,048 is exactly 32 Mi: it passes the size
    // check and fails later on the image (this message has a 13 by 9 image); 16,384 by 2,049 and
    // 16,385 by 1 are over.
    // Break: change `points > MAX_GRID_POINTS` to `>=`.
    let spec = Spec::small(13, 9);
    let with_size = |ni: u32, nj: u32, npts: u32| {
        let mut m = patched(&spec, S3 + 6, &npts.to_be_bytes());
        m[S3 + 30..S3 + 34].copy_from_slice(&ni.to_be_bytes());
        m[S3 + 34..S3 + 38].copy_from_slice(&nj.to_be_bytes());
        // The last point, so the grid itself is consistent: la2 and lo2 of the increments.
        let la2 = 40_000_000i64 - (i64::from(nj) - 1) * 10_000;
        let lo2 = 260_000_000i64 + (i64::from(ni) - 1) * 10_000;
        m[S3 + 55..S3 + 59].copy_from_slice(&(la2 as u32).to_be_bytes());
        m[S3 + 59..S3 + 63].copy_from_slice(&(lo2 as u32).to_be_bytes());
        m
    };
    let at_limit = refusal(&with_size(16_384, 2_048, 33_554_432));
    assert!(
        matches!(
            at_limit,
            WxError::Truncated(_)
                | WxError::BadGrid(_)
                | WxError::BadPacking(_)
                | WxError::BadPng(_)
        ),
        "{at_limit}"
    );
    assert_eq!(
        refusal(&with_size(16_384, 2_049, 33_570_816)),
        WxError::GridPoints(33_570_816)
    );
    assert_eq!(
        refusal(&with_size(16_385, 1, 16_385)),
        WxError::GridPoints(16_385)
    );
    assert_eq!(refusal(&with_size(0, 9, 0)), WxError::GridPoints(0));
    assert_eq!(refusal(&with_size(13, 0, 0)), WxError::GridPoints(0));
    // The count in section 3 must be the product.
    assert_eq!(refusal(&with_size(13, 9, 118)), WxError::GridPoints(117));
}

// REQ: OA-WX-003
#[test]
fn the_last_point_must_agree_with_the_increments_to_the_tolerance() {
    // Derivation: la2/lo2 are written rounded by NOAA (the sample's are 1 and 2 microdegrees from
    // exact); 10 microdegrees is accepted, 11 refused, and a whole row (10,000) refused.
    // Break: tolerance 100.
    assert_eq!(LAST_POINT_TOLERANCE, 10);
    let spec = Spec::small(13, 9);
    let la2 = 40_000_000u32 - 8 * 10_000;
    let lo2 = 260_000_000u32 + 12 * 10_000;
    for (dla, dlo, ok) in [
        (0i64, 0i64, true),
        (10, 0, true),
        (-10, 0, true),
        (0, 10, true),
        (0, -10, true),
        (11, 0, false),
        (-11, 0, false),
        (0, 11, false),
        (0, -11, false),
        (10_000, 0, false),
        (0, 10_000, false),
    ] {
        let mut m = patched(
            &spec,
            S3 + 55,
            &((i64::from(la2) + dla) as u32).to_be_bytes(),
        );
        m[S3 + 59..S3 + 63].copy_from_slice(&((i64::from(lo2) + dlo) as u32).to_be_bytes());
        let r = decode(&m);
        assert_eq!(r.is_ok(), ok, "{dla},{dlo}: {r:?}");
        if !ok {
            assert_eq!(
                r.unwrap_err(),
                WxError::BadGrid("the last point disagrees with the increments")
            );
        }
    }
}

// REQ: OA-WX-003
#[test]
fn an_increment_that_is_zero_and_a_grid_past_a_pole_or_the_antimeridian_are_refused() {
    // Derivation: di or dj 0 would divide; latitude beyond 90 is not a place; a grid that runs from
    // 170 E to 190 E crosses the antimeridian, which the product's grid does not.
    // Break: drop the `di <= 0` test.
    let spec = Spec::small(13, 9);
    assert_eq!(
        refusal(&patched(&spec, S3 + 63, &[0, 0, 0, 0])),
        WxError::BadGrid("an increment is not positive")
    );
    assert_eq!(
        refusal(&patched(&spec, S3 + 67, &[0, 0, 0, 0])),
        WxError::BadGrid("an increment is not positive")
    );
    let mut polar = Spec::small(13, 9);
    polar.la1 = 90_050_000;
    polar.dj = 10_000;
    assert_eq!(
        refusal(&message(&polar, &|_, _| Some(300))),
        WxError::BadGrid("latitude beyond a pole")
    );
    let mut south = Spec::small(13, 9);
    south.la1 = -89_950_000;
    assert_eq!(
        refusal(&message(&south, &|_, _| Some(300))),
        WxError::BadGrid("latitude beyond a pole")
    );
    let mut east = Spec::small(13, 9);
    east.lo1 = 179_950_000;
    assert_eq!(
        refusal(&message(&east, &|_, _| Some(300))),
        WxError::BadGrid("the grid crosses the antimeridian")
    );
    // The last column at exactly 180 E is allowed.
    let mut edge = Spec::small(13, 9);
    edge.lo1 = 180_000_000 - 120_000;
    let m = decode(&message(&edge, &|_, _| Some(300))).unwrap();
    assert_eq!(m.grid.lo1_e7, 1_798_800_000);
    assert_eq!(m.grid.lon_e7(12), 1_800_000_000);
}

// REQ: OA-WX-004
#[test]
fn the_packing_is_png_with_an_integral_reference_and_the_scales_the_product_uses() {
    // Derivation: template 5.41 (octets 10, 11), R a float with no fraction (octets 12 to 15),
    // binary scale 0 (16, 17), decimal scale 1 (18, 19), 8 or 16 bits (20), the value count of the
    // grid (6 to 9).
    // Break: drop the `fract()` test.
    let spec = Spec::small(13, 9);
    assert_eq!(
        refusal(&patched(&spec, S5 + 9, &[0, 0])),
        WxError::UnsupportedPacking(0)
    );
    assert_eq!(
        refusal(&patched(&spec, S5 + 9, &[0, 40])),
        WxError::UnsupportedPacking(40)
    );
    for (r, why) in [
        (
            -9990.5f32,
            "reference value is not a whole number within range",
        ),
        (
            f32::NAN,
            "reference value is not a whole number within range",
        ),
        (
            f32::INFINITY,
            "reference value is not a whole number within range",
        ),
        (
            1.0e6 + 4.0,
            "reference value is not a whole number within range",
        ),
    ] {
        assert_eq!(
            refusal(&patched(&spec, S5 + 11, &r.to_bits().to_be_bytes())),
            WxError::BadPacking(why),
            "{r}"
        );
    }
    assert!(matches!(
        refusal(&patched(&spec, S5 + 15, &[0, 1])),
        WxError::BadPacking(_)
    ));
    assert!(matches!(
        refusal(&patched(&spec, S5 + 17, &[0, 0])),
        WxError::BadPacking(_)
    ));
    assert!(matches!(
        refusal(&patched(&spec, S5 + 19, &[12])),
        WxError::BadPacking(_)
    ));
    assert_eq!(
        refusal(&patched(&spec, S5 + 5, &[0, 0, 0, 116])),
        WxError::BadPacking("value count differs from the grid")
    );
}

// REQ: OA-WX-004
#[test]
fn a_message_with_a_bitmap_is_refused() {
    // Derivation: the product has no bitmap (indicator 255); the indicators 0 (a bitmap follows) and
    // 254 (a previous bitmap) would change what a point means.
    // Break: accept indicator 0.
    let spec = Spec::small(13, 9);
    assert_eq!(
        refusal(&patched(&spec, S6 + 5, &[0])),
        WxError::BitmapPresent(0)
    );
    assert_eq!(
        refusal(&patched(&spec, S6 + 5, &[254])),
        WxError::BitmapPresent(254)
    );
}

// REQ: OA-WX-004
#[test]
fn a_reference_value_other_than_the_products_is_applied_and_codes_are_by_value() {
    // Derivation: a sample X is (R + X) / 10 dBZ. With R = -1000 a stored 1,300 is 30.0 dBZ, a stored
    // 10 is -99.0 (the no-echo code, recognised by its value, not by X), and a stored 0 is -100.0, which
    // is not the no-value code and no reflectivity either: two of them refuse the file.
    // Break: use `x` alone for the value.
    let mut spec = Spec::small(3, 2);
    spec.r_tenths = -1000;
    let m = decode(&message(&spec, &|c, _| match c {
        0 => Some(300),
        1 => Some(-990),
        _ => Some(-400),
    }))
    .unwrap();
    assert_eq!(m.sample(0, 0), Some(Sample::Dbz(300)));
    assert_eq!(m.sample(1, 0), Some(Sample::NoEcho));
    assert_eq!(m.sample(2, 1), Some(Sample::Dbz(-400)));
    assert_eq!(
        (m.counts.no_coverage, m.counts.no_echo, m.counts.dbz),
        (0, 2, 4)
    );
    let coded = message(&spec, &|c, _| (c < 2).then_some(300));
    assert_eq!(refusal(&coded), WxError::BadValues { count: 2 });
}

// REQ: OA-WX-004
#[test]
fn a_value_that_is_neither_a_code_nor_a_reflectivity_refuses_the_file_with_the_count() {
    // Derivation: -40.0 and 100.0 dBZ are taken, a tenth past either is not, nor is a tenth beside
    // either code; the words give the number of such points. A reference value one tenth out makes
    // every code such a value: 9 by 13 points less the 13 echoes.
    // Break: take any value that is no code as a reflectivity.
    let spec = Spec::small(13, 9);
    let with = |odd: i32| message(&spec, &move |_, r| Some(if r < 2 { odd } else { -990 }));
    for good in [-400, 1000, -9990, -990] {
        assert!(decode(&with(good)).is_ok(), "{good}");
    }
    for bad in [-401, 1001, -9989, -989, -991, 9000] {
        let e = refusal(&with(bad));
        assert_eq!(e, WxError::BadValues { count: 26 }, "{bad}");
        assert_eq!(
            e.to_string(),
            "26 values are neither a code of the product nor -40 to 100 dBZ"
        );
    }
    let mut shifted = message(&spec, &|_, r| Some(if r < 1 { 300 } else { -990 }));
    shifted[S5 + 11..S5 + 15].copy_from_slice(&(-9989.0f32).to_be_bytes());
    assert_eq!(refusal(&shifted), WxError::BadValues { count: 104 });
}

// REQ: OA-WX-007
#[test]
fn a_file_whose_production_status_says_test_is_refused() {
    // Derivation: octet 20 of section 1, WMO Code Table 1.3: 1 is an operational test, and 5, 7, 9,
    // 11 and 13 the tests of projects. 0 is operational and 2, research, is what NOAA writes in the
    // sample file.
    // Break: skip the status.
    for status in 0..=20u8 {
        let m = patched(&Spec::small(13, 9), S1 + 19, &[status]);
        if [1, 5, 7, 9, 11, 13].contains(&status) {
            assert_eq!(refusal(&m), WxError::TestProduct(status));
        } else {
            assert!(decode(&m).is_ok(), "{status}");
        }
    }
}

// REQ: OA-WX-004
#[test]
fn eight_bit_samples_decode_too() {
    // Derivation: 8 bits is the other depth the packing allows: 8-bit samples X = tenths - R with
    // R = 0, so values 0 to 255 tenths.
    // Break: read 8-bit samples as two bytes.
    let mut spec = Spec::small(9, 5);
    spec.depth = 8;
    spec.r_tenths = 0;
    let m = decode(&message(&spec, &|c, r| Some((c * 20 + r) as i32))).unwrap();
    for r in 0..5 {
        for c in 0..9 {
            assert_eq!(m.tenths(c, r), Some((c * 20 + r) as i32), "{c},{r}");
        }
    }
}

// ---- the PNG --------------------------------------------------------------------------------

fn samples_of(width: u32, height: u32, bytes: usize) -> Vec<u16> {
    (0..width * height)
        .map(|i| {
            let v = i.wrapping_mul(2_654_435_761) >> 11;
            if bytes == 2 {
                (v & 0xFFFF) as u16
            } else {
                (v & 0xFF) as u16
            }
        })
        .collect()
}

fn packed(samples: &[u16], bytes: usize) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|&v| {
            if bytes == 2 {
                v.to_be_bytes().to_vec()
            } else {
                vec![v as u8]
            }
        })
        .collect()
}

// REQ: OA-WX-004
#[test]
fn each_png_filter_is_undone_on_its_own_rows_at_both_depths() {
    // Derivation: the encoder filters every row of a 7 by 6 image with one filter type; decoding
    // must give back the samples exactly. A row's first byte has no left neighbour and the first
    // row no row above.
    // Break: Paeth tie order `pb <= pc` swapped to `pc <= pb`.
    for depth in [8u8, 16] {
        let bytes = usize::from(depth / 8);
        let samples = samples_of(7, 6, bytes);
        for ft in 0..=4u8 {
            let img = png(7, 6, depth, &samples, &|_| ft);
            let got = decode_gray(&img, 7, 6, depth).unwrap();
            assert_eq!(got, packed(&samples, bytes), "filter {ft} depth {depth}");
        }
    }
}

// REQ: OA-WX-004
#[test]
fn a_one_row_image_and_a_one_column_image_decode() {
    // Derivation: the smallest shapes: 1 by 5 and 5 by 1, filters 2 and 4 on the single row.
    // Break: `compact` with `rows - 1`.
    for (w, h) in [(1u32, 5u32), (5, 1), (1, 1)] {
        let samples = samples_of(w, h, 2);
        let img = png(w, h, 16, &samples, &|r| (r % 5) as u8);
        assert_eq!(decode_gray(&img, w, h, 16).unwrap(), packed(&samples, 2));
    }
}

fn plain(width: u32, height: u32) -> (Vec<u16>, Vec<u8>) {
    let s = samples_of(width, height, 2);
    let z = zlib_stored(&scanlines(width, height, 16, &s, &|_| 0));
    (s, z)
}

fn ihdr(
    width: u32,
    height: u32,
    depth: u8,
    colour: u8,
    comp: u8,
    filt: u8,
    interlace: u8,
) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&width.to_be_bytes());
    b.extend_from_slice(&height.to_be_bytes());
    b.extend_from_slice(&[depth, colour, comp, filt, interlace]);
    b
}

fn assemble(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    for (t, b) in chunks {
        chunk(&mut out, t, b);
    }
    out
}

fn bad_png(chunks: &[(&[u8; 4], Vec<u8>)]) -> WxError {
    decode_gray(&assemble(chunks), 4, 3, 16).unwrap_err()
}

// REQ: OA-WX-004
#[test]
fn the_png_header_must_say_what_the_grid_says() {
    // Derivation: width, height, depth, colour type 0, compression 0, filter method 0, no
    // interlace: each one wrong is refused by name. A header of 12 bytes is refused.
    // Break: skip the interlace check.
    let (_, z) = plain(4, 3);
    let cases: [(Vec<u8>, &str); 8] = [
        (ihdr(5, 3, 16, 0, 0, 0, 0), "image size is not the grid's"),
        (ihdr(4, 4, 16, 0, 0, 0, 0), "image size is not the grid's"),
        (ihdr(4, 3, 8, 0, 0, 0, 0), "bit depth is not the packing's"),
        (ihdr(4, 3, 16, 2, 0, 0, 0), "colour type is not greyscale"),
        (
            ihdr(4, 3, 16, 0, 1, 0, 0),
            "compression or filter method is not 0",
        ),
        (
            ihdr(4, 3, 16, 0, 0, 1, 0),
            "compression or filter method is not 0",
        ),
        (ihdr(4, 3, 16, 0, 0, 0, 1), "interlaced"),
        (
            ihdr(4, 3, 16, 0, 0, 0, 0)[..12].to_vec(),
            "IHDR is not 13 bytes",
        ),
    ];
    for (h, why) in cases {
        assert_eq!(
            bad_png(&[(b"IHDR", h), (b"IDAT", z.clone()), (b"IEND", vec![])]),
            WxError::BadPng(why)
        );
    }
}

// REQ: OA-WX-004
#[test]
fn the_png_chunk_structure_is_checked() {
    // Derivation: signature; first chunk IHDR and only one; IDATs consecutive; a critical chunk the
    // profile does not use refused, an ancillary one (lower-case first letter) skipped; IEND empty
    // and last; the chunk count bounded; every length and CRC checked.
    // Break: accept a critical unknown chunk.
    let (s, z) = plain(4, 3);
    let h = || ihdr(4, 3, 16, 0, 0, 0, 0);
    let ok = assemble(&[(b"IHDR", h()), (b"IDAT", z.clone()), (b"IEND", vec![])]);
    assert_eq!(decode_gray(&ok, 4, 3, 16).unwrap(), packed(&s, 2));
    // Ancillary chunks anywhere before IEND, including between IHDR and IDAT and inside the IDAT
    // run's neighbours.
    let with_text = assemble(&[
        (b"IHDR", h()),
        (b"tEXt", b"Comment\0hello".to_vec()),
        (b"IDAT", z.clone()),
        (b"tIME", vec![0; 7]),
        (b"IEND", vec![]),
    ]);
    assert_eq!(decode_gray(&with_text, 4, 3, 16).unwrap(), packed(&s, 2));
    // The data split across IDAT chunks.
    let (a, b) = z.split_at(10);
    let split = assemble(&[
        (b"IHDR", h()),
        (b"IDAT", a.to_vec()),
        (b"IDAT", b.to_vec()),
        (b"IEND", vec![]),
    ]);
    assert_eq!(decode_gray(&split, 4, 3, 16).unwrap(), packed(&s, 2));
    type Chunks<'a> = Vec<(&'a [u8; 4], Vec<u8>)>;
    let cases: Vec<(Chunks, WxError)> = vec![
        (
            vec![(b"IDAT", z.clone()), (b"IEND", vec![])],
            WxError::BadPng("the first chunk is not IHDR"),
        ),
        (
            vec![
                (b"IHDR", h()),
                (b"IHDR", h()),
                (b"IDAT", z.clone()),
                (b"IEND", vec![]),
            ],
            WxError::BadPng("two IHDR chunks"),
        ),
        (
            vec![
                (b"IHDR", h()),
                (b"PLTE", vec![0; 3]),
                (b"IDAT", z.clone()),
                (b"IEND", vec![]),
            ],
            WxError::BadPng("a critical chunk the profile does not use"),
        ),
        (
            vec![
                (b"IHDR", h()),
                (b"IDAT", a.to_vec()),
                (b"tEXt", b"k\0v".to_vec()),
                (b"IDAT", b.to_vec()),
                (b"IEND", vec![]),
            ],
            WxError::BadPng("IDAT chunks are not consecutive"),
        ),
        (
            vec![(b"IHDR", h()), (b"IDAT", z.clone()), (b"IEND", vec![1])],
            WxError::BadPng("IEND carries data"),
        ),
        (
            vec![
                (b"IHDR", h()),
                (b"IDAT", z.clone()),
                (b"IEND", vec![]),
                (b"tEXt", vec![]),
            ],
            WxError::BadPng("data after IEND"),
        ),
        (
            vec![(b"IHDR", h()), (b"IDAT", z.clone())],
            WxError::BadPng("no IEND"),
        ),
        (
            vec![(b"IHDR", h()), (b"IEND", vec![])],
            WxError::BadPng("no image data"),
        ),
    ];
    for (chunks, want) in cases {
        assert_eq!(bad_png(&chunks), want);
    }
    // Nothing but the signature has no IHDR.
    assert_eq!(
        decode_gray(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A], 4, 3, 16).unwrap_err(),
        WxError::BadPng("no image data")
    );
    // Signature wrong in each of its bytes.
    for i in 0..8 {
        let mut bad = ok.clone();
        bad[i] ^= 0x40;
        assert_eq!(
            decode_gray(&bad, 4, 3, 16).unwrap_err(),
            WxError::BadPng("no PNG signature")
        );
    }
    assert_eq!(
        decode_gray(&ok, 4, 3, 12).unwrap_err(),
        WxError::BadPng("bit depth is neither 8 nor 16")
    );
}

// REQ: OA-WX-004
#[test]
fn a_png_chunk_that_fails_its_crc_or_is_cut_short_is_refused() {
    // Derivation: flip one bit of the CRC, of the type, of the body: each is a CRC failure on that
    // chunk; cut the data inside a chunk header, inside a body and inside a CRC: truncated.
    // Break: do not compare the CRC.
    let (_, z) = plain(4, 3);
    let ok = assemble(&[
        (b"IHDR", ihdr(4, 3, 16, 0, 0, 0, 0)),
        (b"IDAT", z),
        (b"IEND", vec![]),
    ]);
    // IHDR chunk: length at 8..12, type 12..16, body 16..29, CRC 29..33.
    for at in [12usize, 16, 28, 29, 32] {
        let mut bad = ok.clone();
        bad[at] ^= 1;
        let e = decode_gray(&bad, 4, 3, 16).unwrap_err();
        match at {
            12 => assert!(
                matches!(e, WxError::PngCrc { .. } | WxError::BadPng(_)),
                "{e}"
            ),
            _ => assert_eq!(e, WxError::PngCrc { chunk: *b"IHDR" }, "{at}"),
        }
    }
    let idat_crc = ok.len() - 12 - 4;
    let mut bad = ok.clone();
    bad[idat_crc] ^= 0x80;
    assert_eq!(
        decode_gray(&bad, 4, 3, 16).unwrap_err(),
        WxError::PngCrc { chunk: *b"IDAT" }
    );
    for cut in [10usize, 20, 31, ok.len() - 14, ok.len() - 3] {
        let e = decode_gray(&ok[..cut], 4, 3, 16).unwrap_err();
        assert!(matches!(e, WxError::Truncated(_)), "{cut}: {e}");
    }
}

// REQ: OA-WX-004
#[test]
fn the_zlib_stream_is_checked_in_its_header_size_and_adler32() {
    // Derivation: CMF 0x78 FLG 0x01 is valid; method 9, window 8 (CINFO 8), a failed FCHECK and the
    // dictionary flag are refused; the Adler-32 is of the inflated bytes; the inflated size is
    // exactly rows * (1 + width * 2); a byte after the trailer is refused.
    // Break: skip the Adler-32 compare.
    let (_, z) = plain(4, 3);
    let run = |zl: Vec<u8>| decode_gray(&png_from_zlib(4, 3, 16, &zl), 4, 3, 16).unwrap_err();
    let mut bad = z.clone();
    bad[0] = 0x79;
    assert_eq!(run(bad), WxError::BadPng("zlib method or window"));
    let mut bad = z.clone();
    bad[0] = 0x88;
    assert_eq!(run(bad), WxError::BadPng("zlib method or window"));
    let mut bad = z.clone();
    bad[1] = 0x02;
    assert_eq!(run(bad), WxError::BadPng("zlib header check"));
    let mut bad = z.clone();
    bad[0] = 0x78;
    bad[1] = 0x20 | 0x1F; // FDICT set, FCHECK valid for 0x78
    assert_eq!(run(bad), WxError::BadPng("zlib preset dictionary"));
    let mut bad = z.clone();
    let n = bad.len();
    bad[n - 1] ^= 1;
    assert_eq!(run(bad), WxError::BadPng("Adler-32 of the image data"));
    let mut bad = z.clone();
    bad.push(0);
    assert_eq!(run(bad), WxError::BadPng("data after the zlib stream"));
    let mut bad = z.clone();
    bad.truncate(bad.len() - 2);
    assert_eq!(run(bad), WxError::Truncated("zlib trailer"));
    assert_eq!(run(vec![0x78]), WxError::Truncated("zlib header"));
    // One byte short and one byte long of image data, each with a correct Adler-32.
    let raw = scanlines(4, 3, 16, &samples_of(4, 3, 2), &|_| 0);
    let short = zlib_stored(&raw[..raw.len() - 1]);
    assert_eq!(
        run(short),
        WxError::BadPng("image data is shorter than the image")
    );
    let mut long = raw.clone();
    long.push(0);
    assert!(matches!(run(zlib_stored(&long)), WxError::Inflate(_)));
    // A row whose filter byte is 5.
    let mut rows = raw.clone();
    rows[9] = 5;
    assert_eq!(
        run(zlib_stored(&rows)),
        WxError::BadPng("filter type is not 0 to 4")
    );
    // The Adler-32 itself, by its definition: 'Wikipedia' is 0x11E60398.
    assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    assert_eq!(adler32(b""), 1);
    // Blocks of 5552 bytes and more reduce correctly: 100,000 bytes of 0xFF is 0x6F2C0D1B? No:
    // computed here directly from the definition.
    let big = vec![0xFFu8; 100_000];
    let (mut a, mut b) = (1u64, 0u64);
    for &x in &big {
        a = (a + u64::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    assert_eq!(adler32(&big), ((b << 16) | a) as u32);
}

// REQ: OA-WX-004
#[test]
fn a_flood_of_empty_chunks_is_stopped_at_the_chunk_bound() {
    // Derivation: MAX_CHUNKS (65,536) chunks are read; the 65,537th is refused before it is read, so
    // an IHDR, 65,534 empty ancillary chunks and an IEND is the most that passes the count.
    // Break: raise MAX_CHUNKS.
    let (_, z) = plain(4, 3);
    let build = |n: usize| {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        chunk(&mut out, b"IHDR", &ihdr(4, 3, 16, 0, 0, 0, 0));
        chunk(&mut out, b"IDAT", &z);
        for _ in 0..n {
            chunk(&mut out, b"tEXt", &[]);
        }
        chunk(&mut out, b"IEND", &[]);
        out
    };
    // IHDR + IDAT + n + IEND chunks in all.
    assert!(decode_gray(&build(MAX_CHUNKS - 3), 4, 3, 16).is_ok());
    assert_eq!(
        decode_gray(&build(MAX_CHUNKS - 2), 4, 3, 16).unwrap_err(),
        WxError::BadPng("too many chunks")
    );
}

// REQ: OA-WX-004
#[test]
fn a_message_whose_image_is_replaced_is_checked_against_the_grid() {
    // Derivation: a whole message with a valid PNG for a different size, and one with the right
    // size, are told apart by the PNG header. Its samples are 0, the no-value code.
    // Break: skip the IHDR check against the grid.
    let m = small();
    let wrong = png(12, 9, 16, &samples_of(12, 9, 2), &|_| 0);
    assert_eq!(
        refusal(&with_image(&m, &wrong)),
        WxError::BadPng("image size is not the grid's")
    );
    let right = png(13, 9, 16, &[0; 13 * 9], &|_| 0);
    assert!(decode(&with_image(&m, &right)).is_ok());
}

// ---- gzip -----------------------------------------------------------------------------------

// REQ: OA-WX-008
#[test]
fn a_gzip_file_of_one_message_decodes_and_anything_else_is_refused() {
    // Derivation: NOAA publishes the file gzipped; one member, whole, its CRC-32 and length right.
    // Two members, a truncated member, a wrong CRC and a wrong magic are refused.
    // Break: accept a second member.
    let msg = small();
    let gz = gzip(&msg);
    assert_eq!(gunzip(&gz).unwrap(), msg);
    assert_eq!(decode_gz(&gz).unwrap().valid_s, SMALL_VALID_S);
    let mut two = gz.clone();
    two.extend_from_slice(&gz);
    assert_eq!(
        gunzip(&two).unwrap_err(),
        WxError::Gzip("not exactly one member")
    );
    assert_eq!(
        gunzip(&gz[..gz.len() - 5]).unwrap_err(),
        WxError::Gzip("file ends inside the member")
    );
    let mut bad = gz.clone();
    let n = bad.len();
    bad[n - 8] ^= 1;
    assert_eq!(
        gunzip(&bad).unwrap_err(),
        WxError::Gzip("CRC-32 of the data")
    );
    let mut bad = gz.clone();
    bad[0] = 0;
    assert_eq!(gunzip(&bad).unwrap_err(), WxError::Gzip("not a gzip file"));
    let mut bad = gz.clone();
    bad[2] = 7;
    assert_eq!(
        gunzip(&bad).unwrap_err(),
        WxError::Gzip("method is not deflate")
    );
    assert!(matches!(gunzip(&[]), Err(WxError::Gzip(_))));
}

// REQ: OA-WX-008
#[test]
fn a_gzip_file_that_inflates_past_the_bound_is_refused() {
    // Derivation: the inflated size is limited to MAX_MESSAGE_BYTES (32 MiB); a stored-block file
    // of 32 MiB + 1 bytes is over by one, 32 MiB exactly is within the size limit (and is then not a
    // GRIB message).
    // Break: raise the limit to 64 MiB.
    let at = vec![0u8; MAX_BYTES as usize];
    let ok = gunzip(&gzip(&at)).unwrap();
    assert_eq!(ok.len() as u64, MAX_BYTES);
    let over = vec![0u8; MAX_BYTES as usize + 1];
    assert_eq!(
        gunzip(&gzip(&over)).unwrap_err(),
        WxError::Gzip("data is invalid or over the size limit")
    );
}

// ---- the layer ------------------------------------------------------------------------------

/// A grid of one level everywhere: 30.0 dBZ (level 2).
fn flat(ni: u32, nj: u32, tenths: i32) -> crate::Mosaic {
    mosaic(ni, nj, &|_, _| Some(tenths))
}

// REQ: OA-WX-009
#[test]
fn one_rectangle_covers_a_flat_window_with_its_exact_corners() {
    // Derivation: 8 by 8 points of 30.0 dBZ, 40 N 100 W, 0.01 degree: two by two blocks of four,
    // all level 2, one run of two blocks in row 0 and the same run in row 1, joined into one
    // rectangle. Its edges are half an increment (0.005 deg = 50,000 e-7) outside the outer
    // centres: west -100.005, east -100 + 0.07 + 0.005 = -99.925, north 40.005, south 40 - 0.07 -
    // 0.005 = 39.925.
    // Break: leave out the half-increment margin.
    let m = flat(8, 8, 300);
    let l = build(Some(&m), &cfg(Mode::Terminal, 8, 8), SMALL_VALID_S).unwrap();
    assert_eq!(l.freshness, Freshness::Current);
    assert_eq!(l.factor, BASE_FACTOR);
    assert_eq!(l.cells.len(), 1);
    assert_eq!(
        l.cells[0],
        Cell {
            level: 2,
            west_e7: -1_000_050_000,
            east_e7: -999_250_000,
            north_e7: 400_050_000,
            south_e7: 399_250_000,
        }
    );
}

// REQ: OA-WX-009
#[test]
fn a_block_takes_the_highest_level_among_its_points() {
    // Derivation: one 4 by 4 block holds 26.0 (level 2), 45.0 (level 3) and 17.9 (none): its level is
    // 3, the highest (7110.65BB 2-6-4h). With 57.1 added it is 6. A block of 17.9 alone is level 0
    // and has no rectangle.
    // Break: take the lowest, or the first, level of the block.
    let at = |hi: Option<i32>| {
        mosaic(4, 4, &move |c, r| match (c, r) {
            (0, 0) => Some(260),
            (3, 3) => Some(450),
            (1, 2) => hi,
            _ => Some(179),
        })
    };
    let c = cfg(Mode::Terminal, 4, 4);
    let l = build(Some(&at(None)), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 1);
    assert_eq!(l.cells[0].level, 3);
    assert_eq!(l.blocks, [0, 0, 0, 1, 0, 0, 0, 0]);
    let l = build(Some(&at(Some(571))), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.cells[0].level, 6);
    let low = mosaic(4, 4, &|_, _| Some(179));
    let l = build(Some(&low), &c, SMALL_VALID_S).unwrap();
    assert!(l.cells.is_empty());
    assert_eq!(l.blocks, [1, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(l.factor, BASE_FACTOR);
}

// REQ: OA-WX-018
#[test]
fn points_with_no_value_and_points_with_no_echo_are_never_drawn() {
    // Derivation: -999.0 (no coverage) and -99.0 (no echo) are codes, not reflectivities: neither
    // may be read as a level. The two blocks of -99.0 are clear and have no cell; the two of -999.0
    // are no-coverage cells (level 7), not clear sky.
    // Break: read the codes as dBZ values (sample_of).
    let m = mosaic(8, 8, &|c, _| if c < 4 { None } else { Some(-990) });
    for mode in [Mode::EnRoute, Mode::Terminal] {
        let l = build(Some(&m), &cfg(mode, 8, 8), SMALL_VALID_S).unwrap();
        let levels: Vec<u8> = l.cells.iter().map(|c| c.level).collect();
        assert_eq!(levels, [NO_COVERAGE_LEVEL], "{mode:?}");
        assert_eq!(l.freshness, Freshness::Current);
        assert_eq!(l.blocks, [2, 0, 0, 0, 0, 0, 0, 2]);
    }
    assert_eq!(m.counts.no_coverage, 32);
    assert_eq!(m.counts.no_echo, 32);
    assert_eq!(m.counts.dbz, 0);
}

// REQ: OA-WX-009
#[test]
fn the_window_selects_the_points_whose_centres_lie_in_it_inclusive() {
    // Derivation: columns 2 to 5 (centres -99.98 to -99.95) of a flat 12 by 8 grid: a window whose
    // west edge is the centre of column 2 and east edge the centre of column 5 takes columns 2 to 5
    // (4 columns, one block of 4); one e-7 unit to the east of column 2 drops it (3 columns), one to
    // the west of column 5 drops that.
    // Break: use `<` for the window's east edge.
    let m = flat(12, 8, 300);
    let win = |w: i32, e: i32| Window {
        south_e7: LAT0 - 7 * STEP,
        west_e7: w,
        north_e7: LAT0,
        east_e7: e,
    };
    let c2 = LON0 + 2 * STEP;
    let c5 = LON0 + 5 * STEP;
    let run = |w: i32, e: i32| {
        let mut c = cfg(Mode::Terminal, 12, 8);
        c.window = win(w, e);
        build(Some(&m), &c, SMALL_VALID_S).unwrap()
    };
    let l = run(c2, c5);
    assert_eq!(l.cells.len(), 1);
    assert_eq!(
        (l.cells[0].west_e7, l.cells[0].east_e7),
        (c2 - 50_000, c5 + 50_000)
    );
    let l = run(c2 + 1, c5);
    assert_eq!(
        (l.cells[0].west_e7, l.cells[0].east_e7),
        (c2 + STEP - 50_000, c5 + 50_000)
    );
    let l = run(c2, c5 - 1);
    assert_eq!(
        (l.cells[0].west_e7, l.cells[0].east_e7),
        (c2 - 50_000, c5 - STEP + 50_000)
    );
    // A window between two centres has no point, and is refused.
    let mut c = cfg(Mode::Terminal, 12, 8);
    c.window = win(c2 + 1, c2 + STEP - 1);
    assert_eq!(
        build(Some(&m), &c, SMALL_VALID_S),
        Err(WxError::BadWindow("the window holds no source point"))
    );
    // A window wholly outside the grid.
    let l = run(LON0 + 100 * STEP, LON0 + 200 * STEP);
    assert!(l.cells.is_empty() && l.outside);
    let l = run(-1_700_000_000, -1_600_000_000);
    assert!(l.cells.is_empty() && l.outside);
}

// REQ: OA-WX-009
#[test]
fn the_window_cuts_rows_by_latitude_and_a_partial_block_is_clipped() {
    // Derivation: a flat 6 by 5 grid: blocks are 4 points; the second block column holds 2 points and
    // the second block row 1 point, so its rectangle ends at the last point: east = lon(5) + 0.005,
    // south = lat(4) - 0.005. Rows 1 to 3 only: north = lat(1) and south = lat(3) take one block row
    // (3 points).
    // Break: size the last block as a full block.
    let m = flat(6, 5, 300);
    let l = build(Some(&m), &cfg(Mode::Terminal, 6, 5), SMALL_VALID_S).unwrap();
    // Row 0 of blocks: two blocks of level 2; row 1 the same: one rectangle spans both.
    assert_eq!(l.cells.len(), 1);
    assert_eq!(l.cells[0].east_e7, LON0 + 5 * STEP + 50_000);
    assert_eq!(l.cells[0].south_e7, LAT0 - 4 * STEP - 50_000);
    let mut c = cfg(Mode::Terminal, 6, 5);
    c.window.north_e7 = LAT0 - STEP;
    c.window.south_e7 = LAT0 - 3 * STEP;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 1);
    assert_eq!(l.cells[0].north_e7, LAT0 - STEP + 50_000);
    assert_eq!(l.cells[0].south_e7, LAT0 - 3 * STEP - 50_000);
    // One e-7 north of row 1's centre takes it out.
    c.window.north_e7 = LAT0 - STEP - 1;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.cells[0].north_e7, LAT0 - 2 * STEP + 50_000);
}

// REQ: OA-WX-010
#[test]
fn a_run_is_at_most_sixteen_blocks_each_way() {
    // Derivation: RUN_MAX is 16. A flat grid 80 points wide is 20 blocks: runs of 16 and 4 in a row;
    // 68 points tall is 17 blocks: rectangles 16 and 1 blocks tall. 80 by 68 is 20 by 17 blocks:
    // 2 columns of runs by 2 stacks = 4 rectangles; 64 by 64 is exactly 16 by 16: one rectangle.
    // Break: raise RUN_MAX to 32 (or use `<=` in the width test).
    assert_eq!(RUN_MAX, 16);
    let c = |ni, nj| cfg(Mode::Terminal, ni, nj);
    let l = build(Some(&flat(64, 64, 300)), &c(64, 64), SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 1);
    let l = build(Some(&flat(68, 64, 300)), &c(68, 64), SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 2);
    let l = build(Some(&flat(64, 68, 300)), &c(64, 68), SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 2);
    let l = build(Some(&flat(80, 68, 300)), &c(80, 68), SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 4);
    // The rectangles tile the window: no block in two, none left out. Block counts: 20 * 17.
    assert_eq!(l.blocks[2], 340);
    let area: i64 = l
        .cells
        .iter()
        .map(|c| i64::from(c.east_e7 - c.west_e7) * i64::from(c.north_e7 - c.south_e7))
        .sum();
    let whole_area = i64::from(80 * STEP) * i64::from(68 * STEP);
    assert_eq!(area, whole_area);
}

// REQ: OA-WX-010
#[test]
fn runs_of_different_levels_or_spans_are_separate_rectangles() {
    // Derivation: blocks (one per 4 by 4 points), 3 wide and 2 tall: row 0 = [2 2 4], row 1 = [2 2 4]
    // joins into two rectangles; row 1 = [2 4 4] does not join (spans differ) and gives four in all;
    // row 1 = [4 2 4] joins only its last block with the one above it: also four.
    // Break: join runs whose levels differ.
    let grid = |lower: [i32; 3]| {
        mosaic(12, 8, &move |c, r| {
            let upper = [300, 300, 480];
            Some(if r < 4 {
                upper[(c / 4) as usize]
            } else {
                lower[(c / 4) as usize]
            })
        })
    };
    let c = cfg(Mode::Terminal, 12, 8);
    let l = build(Some(&grid([300, 300, 480])), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 2);
    let levels: Vec<u8> = l.cells.iter().map(|c| c.level).collect();
    assert_eq!(levels, [2, 4]);
    let l = build(Some(&grid([300, 480, 480])), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 4);
    let mut lv: Vec<u8> = l.cells.iter().map(|c| c.level).collect();
    lv.sort_unstable();
    assert_eq!(lv, [2, 2, 4, 4]);
    // Different levels side by side in a row are different runs.
    let l = build(Some(&grid([480, 300, 480])), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 4);
}

// REQ: OA-WX-011
#[test]
fn the_block_size_doubles_until_the_cells_fit_the_budget() {
    // Derivation: 160 by 160 points = 40 by 40 blocks in a checkerboard of level 2 and 3 blocks:
    // every block is its own run (1,600 rectangles). The budget 2,048 holds them at factor 4; 1,600
    // do not fit a budget of 1,000, so the blocks double to 8 points (20 by 20 blocks, each holding
    // both levels, so all level 3). The departure bound holds a run to 5 of those blocks (24 NM at a
    // lean of 0.018 radian is 0.43 NM), so they join into 4 by 4 rectangles (16 in all).
    // Break: do not double (leave the factor at 4).
    let m = mosaic(160, 160, &|c, r| {
        Some(if (c / 4 + r / 4) % 2 == 0 { 300 } else { 450 })
    });
    let mut c = cfg(Mode::Terminal, 160, 160);
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!((l.factor, l.cells.len()), (4, 1600));
    c.max_cells = 1000;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.factor, 8);
    assert_eq!(l.cells.len(), 16);
    assert!(l.cells.iter().all(|c| c.level == 3));
    // A budget of exactly 1,600 does not double: at the budget is within it.
    c.max_cells = 1600;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!((l.factor, l.cells.len()), (4, 1600));
    c.max_cells = 1599;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.factor, 8);
}

// REQ: OA-WX-011
#[test]
fn past_64_points_the_blocks_go_on_doubling_and_no_level_is_left_out() {
    // Derivation: a 300 by 4 grid with a level 2 point at column 0, level 4 at column 100 and level 5
    // at column 200, each in its own block up to 64 points. Room for 3 keeps 4. Room for 2 doubles to
    // 128, where the first block holds the first two points. Room for 1 doubles to 256, where one block
    // holds all three.
    // Break: leave out the lowest levels when 64 points do not fit.
    assert_eq!(MAX_FACTOR, 256);
    let m = mosaic(300, 4, &|c, r| {
        Some(match (c, r) {
            (0, 0) => 300,
            (100, 0) => 480,
            (200, 0) => 520,
            _ => 100,
        })
    });
    let mut c = cfg(Mode::Terminal, 300, 4);
    for (room, factor, levels) in [(3, 4, &[2, 4, 5][..]), (2, 128, &[4, 5]), (1, 256, &[5])] {
        c.max_cells = room;
        let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
        let got: Vec<u8> = l.cells.iter().map(|c| c.level).collect();
        assert_eq!((l.factor, &got[..]), (factor, levels));
    }
}

// REQ: OA-WX-019
#[test]
fn both_scopes_are_drawn_from_the_same_mosaic_at_their_own_levels() {
    // Derivation: 12 by 4 points with blocks of 20.0 (level 1), 30.0 (2), 45.0 (3): the terminal
    // scope draws levels 1, 2 and 3 in 3 rectangles; the en route scope draws no light, MODERATE as
    // level 2 and HEAVY as level 4: 2 rectangles.
    // Break: en route uses the terminal levels.
    let m = mosaic(12, 4, &|c, _| Some([200, 300, 450][(c / 4) as usize]));
    let t = build(Some(&m), &cfg(Mode::Terminal, 12, 4), SMALL_VALID_S).unwrap();
    let e = build(Some(&m), &cfg(Mode::EnRoute, 12, 4), SMALL_VALID_S).unwrap();
    let tl: Vec<u8> = t.cells.iter().map(|c| c.level).collect();
    let el: Vec<u8> = e.cells.iter().map(|c| c.level).collect();
    assert_eq!(tl, [1, 2, 3]);
    assert_eq!(el, [2, 4]);
    assert_eq!(t.valid_s, e.valid_s);
    assert_eq!(t.age_s, e.age_s);
    assert_ne!(t.text, e.text);
    assert!(t.text.starts_with("WX TERMINAL"));
    assert!(e.text.starts_with("WX ENROUTE"));
}

// REQ: OA-WX-012
#[test]
fn a_layer_is_current_up_to_its_limit_and_stale_one_second_after() {
    // Derivation: the limit is 360 s (AIM 7-1-12: "up to 6 minutes old"); age 360 is current, 361 is
    // stale and draws no cell. With a limit of 60 s: 60 current, 61 stale. The age is whole
    // seconds from the valid time to the clock.
    // Break: compare `age >= limit`.
    assert_eq!(STALE_LIMIT_S, 360);
    let m = flat(8, 8, 300);
    let c = cfg(Mode::Terminal, 8, 8);
    for (age, fresh) in [
        (0, Freshness::Current),
        (359, Freshness::Current),
        (360, Freshness::Current),
        (361, Freshness::Stale),
        (3600, Freshness::Stale),
    ] {
        let l = build(Some(&m), &c, SMALL_VALID_S + age).unwrap();
        assert_eq!(l.freshness, fresh, "age {age}");
        assert_eq!(l.age_s, Some(age));
        assert_eq!(l.limit_s, 360);
        assert_eq!(l.valid_s, Some(SMALL_VALID_S));
        assert_eq!(l.cells.is_empty(), fresh == Freshness::Stale, "age {age}");
        assert_eq!(l.factor == 0, fresh == Freshness::Stale);
    }
    let mut short = c;
    short.stale_s = 60;
    assert_eq!(
        build(Some(&m), &short, SMALL_VALID_S + 60)
            .unwrap()
            .freshness,
        Freshness::Current
    );
    assert_eq!(
        build(Some(&m), &short, SMALL_VALID_S + 61)
            .unwrap()
            .freshness,
        Freshness::Stale
    );
}

// REQ: OA-WX-013
#[test]
fn a_valid_time_ahead_of_the_clock_is_current_to_the_tolerance_and_refused_past_it() {
    // Derivation: two clocks a little apart are normal: up to 120 s ahead is accepted (age 0), 121 s
    // ahead is refused as FutureData.
    // Break: tolerance 600.
    assert_eq!(FUTURE_TOLERANCE_S, 120);
    let m = flat(8, 8, 300);
    let c = cfg(Mode::Terminal, 8, 8);
    for ahead in [1, 119, 120] {
        let l = build(Some(&m), &c, SMALL_VALID_S - ahead).unwrap();
        assert_eq!(l.age_s, Some(0), "{ahead}");
        assert_eq!(l.freshness, Freshness::Current);
    }
    assert_eq!(
        build(Some(&m), &c, SMALL_VALID_S - 121).unwrap_err(),
        WxError::FutureData { ahead_s: 121 }
    );
    assert_eq!(
        build(Some(&m), &c, i64::MIN).unwrap_err(),
        WxError::FutureData { ahead_s: i64::MAX }
    );
    // A clock at the far end of time does not overflow.
    let l = build(Some(&m), &c, i64::MAX).unwrap();
    assert_eq!(l.freshness, Freshness::Stale);
}

// REQ: OA-WX-013
#[test]
fn the_configuration_is_bounded_at_exactly_its_limits() {
    // Derivation: stale limit 1 to 900 s, cells 1 to 8,192, a window with area, latitude within
    // plus or minus 90 degrees, longitude within plus or minus 180.
    // Break: `> STALE_LIMIT_MAX_S` to `>=`.
    assert_eq!(
        (STALE_LIMIT_MAX_S, MAX_CELLS_LIMIT, MAX_CELLS),
        (900, 8192, 2048)
    );
    let m = flat(8, 8, 300);
    let base = cfg(Mode::Terminal, 8, 8);
    let ok = |c: Config| build(Some(&m), &c, SMALL_VALID_S).is_ok();
    let bad = |c: Config| {
        matches!(
            build(Some(&m), &c, SMALL_VALID_S),
            Err(WxError::BadWindow(_))
        )
    };
    assert!(ok(base));
    for s in [1, 900] {
        assert!(ok(Config { stale_s: s, ..base }), "{s}");
    }
    for s in [0, 901, u32::MAX] {
        assert!(bad(Config { stale_s: s, ..base }), "{s}");
    }
    for n in [1, 8192] {
        assert!(
            ok(Config {
                max_cells: n,
                ..base
            }),
            "{n}"
        );
    }
    for n in [0, 8193, usize::MAX] {
        assert!(
            bad(Config {
                max_cells: n,
                ..base
            }),
            "{n}"
        );
    }
    let w = base.window;
    let with = |w: Window| Config { window: w, ..base };
    assert!(bad(with(Window {
        south_e7: w.north_e7,
        ..w
    })));
    assert!(bad(with(Window {
        west_e7: w.east_e7,
        ..w
    })));
    assert!(bad(with(Window {
        south_e7: w.north_e7 + 1,
        ..w
    })));
    assert!(ok(with(Window {
        south_e7: -900_000_000,
        north_e7: -899_000_000,
        ..w
    })));
    assert!(bad(with(Window {
        south_e7: -900_000_001,
        ..w
    })));
    assert!(ok(with(Window {
        south_e7: 899_000_000,
        north_e7: 900_000_000,
        ..w
    })));
    assert!(bad(with(Window {
        north_e7: 900_000_001,
        ..w
    })));
    assert!(ok(with(Window {
        west_e7: -1_800_000_000,
        east_e7: -1_790_000_000,
        ..w
    })));
    assert!(bad(with(Window {
        west_e7: -1_800_000_001,
        ..w
    })));
    assert!(ok(with(Window {
        west_e7: 1_790_000_000,
        east_e7: 1_800_000_000,
        ..w
    })));
    assert!(bad(with(Window {
        east_e7: 1_800_000_001,
        ..w
    })));
    // The same refusals are made with no mosaic yet: the configuration is not a feed matter.
    assert!(matches!(
        build(None, &Config { stale_s: 0, ..base }, SMALL_VALID_S),
        Err(WxError::BadWindow(_))
    ));
}

// REQ: OA-WX-014
#[test]
fn a_layer_with_nothing_received_says_so_and_draws_nothing() {
    // Derivation: no mosaic: freshness None, no age, no valid time, no cells, the not-received
    // notice (MSG-756) in the text.
    // Break: return a Current layer with no cells.
    let l = build(None, &cfg(Mode::EnRoute, 8, 8), SMALL_VALID_S).unwrap();
    assert_eq!(l.freshness, Freshness::None);
    assert_eq!((l.age_s, l.valid_s), (None, None));
    assert!(l.cells.is_empty());
    assert_eq!(l.text, "WX NOT RECEIVED, NOT DRAWN; REPORT TO TECHNICIAN");
    assert_eq!(l.limit_s, STALE_LIMIT_S);
}

// REQ: OA-WX-014
#[test]
fn the_age_is_shown_in_whole_minutes_rounded_down_in_the_words_of_the_message_table() {
    // Derivation: 59 s is 0 min, 60 s is 1, 119 s is 1, 120 s is 2, 360 s is 6; a stale layer says
    // 7 min at 421 s. Terminal and en route have their own words.
    // Break: round the minutes to nearest.
    let m = flat(8, 8, 300);
    let t = cfg(Mode::Terminal, 8, 8);
    let e = cfg(Mode::EnRoute, 8, 8);
    for (age, min) in [(0, 0), (59, 0), (60, 1), (119, 1), (120, 2), (360, 6)] {
        let l = build(Some(&m), &t, SMALL_VALID_S + age).unwrap();
        assert_eq!(l.text, format!("WX TERMINAL MRMS {min} MIN OLD"), "{age}");
        let l = build(Some(&m), &e, SMALL_VALID_S + age).unwrap();
        assert_eq!(l.text, format!("WX ENROUTE MRMS {min} MIN OLD"), "{age}");
    }
    let l = build(Some(&m), &t, SMALL_VALID_S + 421).unwrap();
    assert_eq!(
        l.text,
        "WX STALE 7 MIN OLD, NOT DRAWN; REPORT TO TECHNICIAN"
    );
    assert_eq!(
        notice::age_text(Mode::Terminal, -5),
        "WX TERMINAL MRMS 0 MIN OLD"
    );
    assert_eq!(
        notice::stale_text(-5),
        "WX STALE 0 MIN OLD, NOT DRAWN; REPORT TO TECHNICIAN"
    );
}

// REQ: OA-WX-015
#[test]
fn a_refused_file_is_reported_with_the_reason_in_the_refusals_own_words() {
    // Derivation: "WX FILE REFUSED: {reason}; NO WEATHER HELD; REPORT TO TECHNICIAN" with the error's Display; every refusal has words and
    // every one carries what it refused.
    // Break: leave the reason out.
    let e = WxError::UnsupportedPacking(40);
    assert_eq!(
        notice::refused_text(&e.to_string(), None),
        "WX FILE REFUSED: data representation template 5.40 is not supported; NO WEATHER HELD; \
         REPORT TO TECHNICIAN"
    );
    let all = [
        WxError::Truncated("x"),
        WxError::NotGrib { offset: 3 },
        WxError::UnsupportedEdition(1),
        WxError::BadMessageLength(1),
        WxError::BadEndMarker,
        WxError::BadSectionLength {
            section: 3,
            length: 1,
        },
        WxError::SectionOrder { section: 3 },
        WxError::MissingSection("x"),
        WxError::TooManyFields,
        WxError::UnsupportedGridTemplate(1),
        WxError::BadGrid("x"),
        WxError::GridPoints(1),
        WxError::UnsupportedScanMode(1),
        WxError::UnsupportedProduct {
            discipline: 1,
            category: 2,
            number: 3,
        },
        WxError::UnsupportedProductTemplate(1),
        WxError::BadProduct("x"),
        WxError::UnsupportedPacking(1),
        WxError::BadPacking("x"),
        WxError::BitmapPresent(1),
        WxError::BadValues { count: 1 },
        WxError::TestProduct(1),
        WxError::BadTime("x"),
        WxError::BadPng("x"),
        WxError::PngCrc { chunk: *b"IDAT" },
        WxError::Gzip("x"),
        WxError::FutureData { ahead_s: 9 },
        WxError::BadWindow("x"),
    ];
    for e in &all {
        let words = e.to_string();
        assert!(!words.is_empty());
        assert_eq!(
            notice::refused_text(&e.to_string(), None),
            format!("WX FILE REFUSED: {words}; NO WEATHER HELD; REPORT TO TECHNICIAN")
        );
    }
    assert_eq!(
        WxError::UnsupportedProduct {
            discipline: 1,
            category: 2,
            number: 3
        }
        .to_string(),
        "product 1-2-3 is not the merged reflectivity QC composite"
    );
    assert_eq!(
        WxError::PngCrc { chunk: *b"IDAT" }.to_string(),
        "PNG chunk IDAT fails its CRC-32"
    );
}

// ---- the frame records ----------------------------------------------------------------------

// REQ: OA-WX-016
#[test]
fn the_layer_is_published_as_one_header_and_one_record_a_rectangle() {
    // Derivation: kind 13 first, state = mode << 4 | freshness (terminal 2, current 1 = 0x21), a the
    // age in seconds, b the limit, c 0 (no rectangle is left out), d the block size, e the valid time, the
    // product and source ids, the words; then kind 15, the 8 by 8 points and half of one about them,
    // south, west, north, east in a, b, c, d; then kind 14 each with the level in state and the same
    // fields.
    // Break: swap the south and north fields, or leave the area out.
    let m = flat(8, 8, 300);
    let l = build(Some(&m), &cfg(Mode::Terminal, 8, 8), SMALL_VALID_S + 90).unwrap();
    let mut f = dif::PresentationFrame::default();
    l.append_to(&mut f);
    assert_eq!(f.overlays.len(), 3);
    let h = f.overlays[0];
    assert_eq!(h.kind, 13);
    assert_eq!(h.state, 0x21);
    assert_eq!((h.a, h.b, h.c, h.d), (90, 360, 0, 4));
    assert_eq!(h.e, SMALL_VALID_S as u32);
    assert_eq!(&h.id, b"MRMSCREF");
    assert_eq!(&h.other, b"NOAA\0\0\0\0");
    assert_eq!(h.text.as_str(), "WX TERMINAL MRMS 1 MIN OLD");
    assert_eq!((h.first_point, h.point_count), (0, 0));
    let area = f.overlays[1];
    assert_eq!((area.kind, area.state), (15, 0));
    assert_eq!(
        (area.a, area.b, area.c, area.d),
        (
            LAT0 - 7 * STEP - 50_000,
            LON0 - 50_000,
            LAT0 + 50_000,
            LON0 + 7 * STEP + 50_000
        )
    );
    let c = f.overlays[2];
    assert_eq!((c.kind, c.state), (14, 2));
    assert_eq!(c.a, l.cells[0].south_e7);
    assert_eq!(c.b, l.cells[0].west_e7);
    assert_eq!(c.c, l.cells[0].north_e7);
    assert_eq!(c.d, l.cells[0].east_e7);
    assert!(c.a < c.c && c.b < c.d);
    // En route and stale and none.
    let e = build(Some(&m), &cfg(Mode::EnRoute, 8, 8), SMALL_VALID_S + 361).unwrap();
    let mut f = dif::PresentationFrame::default();
    e.append_to(&mut f);
    assert_eq!(f.overlays.len(), 1);
    assert_eq!(f.overlays[0].state, 0x12);
    let n = build(None, &cfg(Mode::EnRoute, 8, 8), SMALL_VALID_S).unwrap();
    let mut f = dif::PresentationFrame::default();
    n.append_to(&mut f);
    assert_eq!(f.overlays.len(), 1);
    assert_eq!(
        (f.overlays[0].state, f.overlays[0].a, f.overlays[0].e),
        (0x10, i32::MIN, 0)
    );
}

// REQ: OA-WX-016
#[test]
fn the_records_survive_the_wire_and_the_decoder_refuses_malformed_ones() {
    // Derivation: encode a frame with the layer and decode it: the records come back equal. Then
    // each of these is refused by the decoder: a second header, a mode of 0 or 3, a freshness of 3,
    // a negative age (other than the none marker), a limit of 0, a level of 0 or 8, a rectangle with
    // south at or above north, west at or past east, a latitude past 90 degrees, a header with
    // vertices, a rectangle with vertices, and 8,193 rectangles; and of the area the rectangles speak
    // for: none, two, one after a rectangle, one with a state or with corners out of order or off the
    // globe, and one after a header that shows no weather.
    // Break: leave out the level range check, or the check that a current layer has its area.
    let m = flat(8, 8, 300);
    let l = build(Some(&m), &cfg(Mode::Terminal, 8, 8), SMALL_VALID_S).unwrap();
    let mut f = dif::PresentationFrame::default();
    l.append_to(&mut f);
    let mut bytes = Vec::new();
    dif::encode(&f, &mut bytes).unwrap();
    let (back, _) = dif::decode(&bytes).unwrap();
    assert_eq!(back.overlays, f.overlays);
    let refused = |g: &dif::PresentationFrame| {
        let mut b = Vec::new();
        match dif::encode(g, &mut b) {
            Err(_) => true,
            Ok(_) => dif::decode(&b).is_err(),
        }
    };
    let edit = |f: &dyn Fn(&mut dif::PresentationFrame)| {
        let mut g = back.clone();
        f(&mut g);
        refused(&g)
    };
    assert!(edit(&|g| g.overlays.push(g.overlays[0])));
    assert!(edit(&|g| g.overlays[0].state = 0x01));
    assert!(edit(&|g| g.overlays[0].state = 0x31));
    assert!(edit(&|g| g.overlays[0].state = 0x23));
    assert!(edit(&|g| g.overlays[0].a = -1));
    assert!(edit(&|g| g.overlays[0].b = 0));
    assert!(edit(&|g| g.overlays[0].c = -1));
    assert!(edit(&|g| g.overlays[0].d = -1));
    assert!(edit(&|g| g.overlays[2].state = 0));
    assert!(edit(&|g| g.overlays[2].state = 8));
    // A rectangle belongs to a current layer inside the product's grid: none after a stale or an
    // empty header, after one that says the window is outside, or with no header.
    assert!(edit(&|g| g.overlays[0].state = 0x22));
    assert!(edit(&|g| g.overlays[0].state = 0x20));
    assert!(edit(&|g| g.overlays[0].state = 0x21 | dif::WX_OUTSIDE));
    assert!(edit(&|g| {
        g.overlays.remove(0);
    }));
    // An en route layer has levels 2, 4, 6 and no coverage, no odd level.
    for odd in [1, 3, 5] {
        assert!(edit(&|g| {
            g.overlays[0].state = 0x11;
            g.overlays[2].state = odd;
        }));
    }
    for fine in [2, 4, 6, dif::WX_LEVEL_NO_COVERAGE] {
        assert!(!edit(&|g| {
            g.overlays[0].state = 0x11;
            g.overlays[2].state = fine;
        }));
    }
    // A header that says current past its own limit, or with no age, is stale: no rectangle.
    assert!(!edit(&|g| g.overlays[0].a = g.overlays[0].b));
    assert!(edit(&|g| g.overlays[0].a = g.overlays[0].b + 1));
    assert!(edit(&|g| g.overlays[0].a = i32::MIN));
    // A refused file changes the header only.
    assert!(!edit(&|g| g.overlays[0].state = 0x21 | dif::WX_REFUSED));
    // The corners of the area and of a rectangle.
    for at in [1, 2] {
        assert!(edit(&|g| g.overlays[at].a = g.overlays[at].c));
        assert!(edit(&|g| g.overlays[at].b = g.overlays[at].d));
        assert!(edit(&|g| g.overlays[at].c = 900_000_001));
        assert!(edit(&|g| g.overlays[at].a = -900_000_001));
        assert!(edit(&|g| g.overlays[at].d = 1_800_000_001));
        assert!(edit(&|g| g.overlays[at].b = -1_800_000_001));
    }
    // The area: one, before the rectangles, of a layer that shows weather and of no other.
    assert!(edit(&|g| {
        g.overlays.remove(1);
    }));
    assert!(edit(&|g| g.overlays.truncate(1)));
    assert!(!edit(&|g| g.overlays.truncate(2)));
    assert!(edit(&|g| g.overlays.insert(1, g.overlays[1])));
    assert!(edit(&|g| g.overlays.swap(1, 2)));
    assert!(edit(&|g| g.overlays[1].state = 1));
    for state in [0x20, 0x22, 0x21 | dif::WX_OUTSIDE] {
        assert!(!edit(&|g| {
            g.overlays.truncate(1);
            g.overlays[0].state = state;
        }));
        assert!(edit(&|g| {
            g.overlays.truncate(2);
            g.overlays[0].state = state;
        }));
    }
    // The none marker age is accepted.
    let none = build(None, &cfg(Mode::Terminal, 8, 8), SMALL_VALID_S).unwrap();
    let mut g = dif::PresentationFrame::default();
    none.append_to(&mut g);
    assert!(!refused(&g));
    // 8,192 rectangles are accepted, 8,193 are not.
    let mut g = back.clone();
    let cell = g.overlays[2];
    g.overlays.truncate(2);
    for _ in 0..8192 {
        g.overlays.push(cell);
    }
    assert!(!refused(&g));
    g.overlays.push(cell);
    assert!(refused(&g));
}

// REQ: OA-WX-020
#[test]
fn the_same_inputs_give_the_same_layer_and_the_same_bytes() {
    // Derivation: nothing but the mosaic, the configuration and the clock go in, so two builds are
    // equal and so are the encoded frames.
    // Break: iterate a hash map in `build`.
    let m = mosaic(160, 160, &|c, r| Some(((c * 7 + r * 13) % 600) as i32));
    let c = cfg(Mode::Terminal, 160, 160);
    let a = build(Some(&m), &c, SMALL_VALID_S + 30).unwrap();
    let b = build(Some(&m), &c, SMALL_VALID_S + 30).unwrap();
    assert_eq!(a, b);
    let enc = |l: &crate::Layer| {
        let mut f = dif::PresentationFrame::default();
        l.append_to(&mut f);
        let mut out = Vec::new();
        dif::encode(&f, &mut out).unwrap();
        out
    };
    assert_eq!(enc(&a), enc(&b));
    assert!(a.cells.len() <= MAX_CELLS);
}

// ---- the real sample ------------------------------------------------------------------------

const SAMPLE: &[u8] = include_bytes!(
    "../../../testdata/noaa-mrms/MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz"
);

// REQ: OA-WX-017
#[test]
fn the_real_noaa_file_decodes_to_the_counts_and_points_read_from_it_independently() {
    // Derivation: the file is NOAA's MRMS MergedReflectivityQCComposite_00.50 of 2026-12-20 23:58:42Z
    // (testdata/noaa-mrms/README.md for its URL). The counts and the sample points below were read
    // out by a separate decoder (Python's zlib and a hand-written unfilter) of the same file: 24,500,000
    // points, 8,274,490 of -999.0, 13,896,194 of -99.0, 2,329,316 reflectivities; the highest
    // 56.5 dBZ at column 796 row 1483, the lowest -28.0 at column 1855 row 752; 26.0 at column
    // 1914 row 488; 51.0 at column 700 row 921.
    // Break: unfilter filter 4 (Paeth) with the order `pc <= pb`.
    assert_eq!(SAMPLE.len(), 2_061_770);
    let msg = gunzip(SAMPLE).unwrap();
    assert_eq!(msg.len(), 2_116_328);
    let m = decode(&msg).unwrap();
    assert_eq!(m.valid_s, SMALL_VALID_S);
    assert_eq!((m.grid.ni, m.grid.nj), (7000, 3500));
    assert_eq!(
        (m.grid.la1_e7, m.grid.lo1_e7),
        (549_950_000, -1_299_950_000)
    );
    assert_eq!((m.grid.di_e7, m.grid.dj_e7), (100_000, 100_000));
    assert_eq!(m.counts.points, 24_500_000);
    assert_eq!(m.counts.no_coverage, 8_274_490);
    assert_eq!(m.counts.no_echo, 13_896_194);
    assert_eq!(m.counts.dbz, 2_329_316);
    assert_eq!(
        m.counts.no_coverage + m.counts.no_echo + m.counts.dbz,
        m.counts.points
    );
    assert_eq!(m.sample(0, 0), Some(Sample::NoCoverage));
    assert_eq!(m.sample(6999, 3499), Some(Sample::NoCoverage));
    assert_eq!(m.sample(3500, 1750), Some(Sample::NoEcho));
    assert_eq!(m.sample(796, 1483), Some(Sample::Dbz(565)));
    assert_eq!(m.sample(1855, 752), Some(Sample::Dbz(-280)));
    assert_eq!(m.sample(1914, 488), Some(Sample::Dbz(260)));
    assert_eq!(m.sample(700, 921), Some(Sample::Dbz(510)));
    assert_eq!(decode_gz(SAMPLE).unwrap(), m);
}

// REQ: OA-WX-005, OA-WX-017
#[test]
fn the_real_file_has_the_level_counts_its_points_have_at_both_scopes() {
    // Derivation: counted over all 2,329,316 reflectivities by the same independent read: below
    // 18.0 dBZ 1,833,390; level 1 (18.0 to 25.9) 376,260; level 2 (26.0 to 40.0) 116,026; level 3
    // (40.1 to 46.0) 3,309; level 4 (46.1 to 50.0) 304; level 5 (50.1 to 57.0) 27; level 6 none.
    // The sample's values are in steps of 0.5 dBZ, so 11,975 points are exactly 26.0, 559 exactly
    // 40.0, 118 exactly 46.0 and 10 exactly 50.0: the boundary rules decide those.
    // Break: `t <= MODERATE_TO_TENTHS` to `<`.
    let m = decode_gz(SAMPLE).unwrap();
    let mut by = [0u64; 7];
    let mut en = [0u64; 7];
    let mut exact = [0u64; 4];
    for r in 0..m.grid.nj {
        for c in 0..m.grid.ni {
            if let Some(t) = m.tenths(c, r) {
                by[usize::from(terminal_level(t))] += 1;
                en[usize::from(en_route_level(t))] += 1;
                for (i, v) in [260, 400, 460, 500].into_iter().enumerate() {
                    exact[i] += u64::from(t == v);
                }
            }
        }
    }
    assert_eq!(by, [1_833_390, 376_260, 116_026, 3_309, 304, 27, 0]);
    assert_eq!(exact, [11_975, 559, 118, 10]);
    // En route: light and below (0 and 1) are not drawn, 2 is MODERATE, 4 HEAVY, 6 EXTREME.
    assert_eq!(en[0], 1_833_390 + 376_260);
    assert_eq!(en[2], 116_026);
    assert_eq!(en[4], 3_309 + 304);
    assert_eq!(en[6], 27);
    assert_eq!(en[1] + en[3] + en[5], 0);
}

// REQ: OA-WX-009
#[test]
fn the_real_file_makes_a_layer_at_both_scopes_that_loses_no_heavy_point() {
    // Derivation: a window of 20 N to 55 N, 130 W to 60 W (the whole file) at each
    // scope: the layer is current at 2 minutes, its cells are within the budget and inside the window,
    // an en route cell has level 2, 4, 6 or no coverage, and every point of level 3 or more (HEAVY and above: 3,640
    // points in the file) lies under a rectangle of at least its own level, whatever block size the
    // budget forced (7110.65BB 2-6-4h: the highest level is displayed).
    // Break: pool blocks by the lowest level.
    let m = decode_gz(SAMPLE).unwrap();
    let w = Window {
        south_e7: 200_000_000,
        west_e7: -1_300_000_000,
        north_e7: 550_000_000,
        east_e7: -600_000_000,
    };
    for mode in [Mode::Terminal, Mode::EnRoute] {
        let c = Config::new(mode, w);
        let l = build(Some(&m), &c, SMALL_VALID_S + 120).unwrap();
        assert_eq!(l.freshness, Freshness::Current);
        assert_eq!(l.age_s, Some(120));
        assert!(!l.cells.is_empty());
        assert!(l.cells.len() <= c.max_cells);
        assert!(l.factor >= 4);
        for cell in &l.cells {
            assert!(cell.south_e7 < cell.north_e7 && cell.west_e7 < cell.east_e7);
            assert!(cell.south_e7 >= w.south_e7 - 50_000 && cell.north_e7 <= w.north_e7 + 50_000);
            assert!(cell.west_e7 >= w.west_e7 - 50_000 && cell.east_e7 <= w.east_e7 + 50_000);
            assert!(match mode {
                Mode::EnRoute => matches!(cell.level, 2 | 4 | 6 | NO_COVERAGE_LEVEL),
                Mode::Terminal => (1..=NO_COVERAGE_LEVEL).contains(&cell.level),
            });
        }
        let mut heavy = 0u32;
        for r in 0..m.grid.nj {
            for col in 0..m.grid.ni {
                let Some(t) = m.tenths(col, r) else { continue };
                if terminal_level(t) < 3 {
                    continue;
                }
                heavy += 1;
                let (lat, lon) = (m.grid.lat_e7(r) as i32, m.grid.lon_e7(col) as i32);
                let want = level_of(mode, t);
                assert!(
                    l.cells.iter().any(|c| c.level >= want
                        && c.level != NO_COVERAGE_LEVEL
                        && (c.south_e7..=c.north_e7).contains(&lat)
                        && (c.west_e7..=c.east_e7).contains(&lon)),
                    "{mode:?} point {col},{r} at {t} tenths is under no rectangle of level {want}"
                );
            }
        }
        assert_eq!(heavy, 3_309 + 304 + 27);
    }
}

// ---- no coverage, the feed, the run rule ----------------------------------------------------

// REQ: OA-WX-018
#[test]
fn a_block_of_mostly_missing_points_is_no_coverage_and_any_echo_wins() {
    // Derivation: three blocks of 16 points. The first has 9 points with no value and 7 with no
    // echo: more than half, no coverage. The second has 8 and 8: not more than half, clear. The
    // third has 15 with no value and one at 30.0 dBZ: the echo wins, level 2.
    // Break: `>=` where a block row is closed (the second block turns no coverage).
    let m = mosaic(12, 4, &|c, r| {
        let at = r * 4 + c % 4;
        match c / 4 {
            0 => (at >= 9).then_some(-990),
            1 => (at >= 8).then_some(-990),
            _ => (at == 5).then_some(300),
        }
    });
    let l = build(Some(&m), &cfg(Mode::Terminal, 12, 4), SMALL_VALID_S).unwrap();
    let got: Vec<(u8, i32)> = l.cells.iter().map(|c| (c.level, c.west_e7)).collect();
    assert_eq!(
        got,
        [
            (NO_COVERAGE_LEVEL, LON0 - 50_000),
            (2, LON0 + 8 * STEP - 50_000)
        ]
    );
    assert_eq!(l.blocks, [1, 0, 1, 0, 0, 0, 0, 1]);
}

// REQ: OA-WX-011, OA-WX-018
#[test]
fn no_coverage_that_does_not_fit_is_joined_before_the_blocks_double_again() {
    // Derivation: 512 by 512 points with no value and room for 10. At blocks of 64 a run is one
    // block, 64 rectangles; joined 4 by 4 they are 4. Echoes are not joined: 64 rectangles at 64, 16
    // at 128, and the 4 of 256 fit.
    // Break: double the blocks at once, or join the levels too.
    let m = mosaic(512, 512, &|_, _| None);
    let mut c = cfg(Mode::Terminal, 512, 512);
    c.max_cells = 10;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!((l.factor, l.cells.len()), (64, 4));
    assert!(l.cells.iter().all(|c| c.level == NO_COVERAGE_LEVEL));
    let echoes = mosaic(512, 512, &|_, _| Some(300));
    let l = build(Some(&echoes), &c, SMALL_VALID_S).unwrap();
    assert_eq!((l.factor, l.cells.len()), (256, 4));
}

// REQ: OA-WX-018
#[test]
fn outside_the_grid_is_no_coverage_and_a_window_wholly_outside_says_so() {
    // Derivation: an 8 by 8 grid of no echo. A window reaching 8 points east of it has a half with
    // no value, drawn as no coverage from the grid's edge on. A window 100 points east has none of
    // the grid: the layer says so and draws nothing.
    // Break: hold the window's span to the grid.
    let m = flat(8, 8, -990);
    let mut c = cfg(Mode::Terminal, 8, 8);
    c.window.east_e7 = LON0 + 15 * STEP;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert!(!l.outside);
    assert_eq!(l.cells.len(), 1);
    assert_eq!(l.cells[0].level, NO_COVERAGE_LEVEL);
    assert_eq!(l.cells[0].west_e7, LON0 + 8 * STEP - 50_000);
    assert_eq!(l.cells[0].east_e7, LON0 + 15 * STEP + 50_000);
    c.window.west_e7 = LON0 + 100 * STEP;
    c.window.east_e7 = LON0 + 108 * STEP;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert!(l.outside && l.cells.is_empty());
    assert_eq!(l.text, "WX NO COVERAGE");
}

fn feed_of(window: Window) -> WeatherFeed {
    WeatherFeed::new(Config::new(Mode::Terminal, window))
}

// REQ: OA-WX-015
#[test]
fn the_age_of_a_file_never_goes_back_with_the_clock() {
    // Derivation: a file 100 s old at a reading of the clock, then the clock reads 4 minutes
    // earlier: the age is still 100 s. It goes on growing with the clock from there, 10 s later
    // 110 s, and the 241 s from the stepped back reading to V + 101 are all added: 341 s.
    // Break: `tick` takes the reading as it is.
    let mut f = feed_of(whole(8, 8));
    f.tick(SMALL_VALID_S + 100);
    f.offer_mosaic(flat(8, 8, 300));
    assert_eq!(f.layer(SMALL_VALID_S + 100).age_s, Some(100));
    assert_eq!(f.layer(SMALL_VALID_S - 140).age_s, Some(100));
    assert_eq!(f.layer(SMALL_VALID_S - 130).age_s, Some(110));
    assert_eq!(f.layer(SMALL_VALID_S + 101).age_s, Some(341));
}

// REQ: OA-WX-012
#[test]
fn the_same_file_turns_stale_at_the_limit_with_no_new_file() {
    // Derivation: one file and a reading of the clock a second apart for 400 frames: current with
    // its rectangle up to 360 s, stale with none from 361 s.
    // Break: build the layer once, when the file is offered.
    let mut f = feed_of(whole(8, 8));
    f.offer_mosaic(flat(8, 8, 300));
    for age in 0..400i64 {
        let l = f.layer(SMALL_VALID_S + age);
        assert_eq!(l.age_s, Some(age));
        let current = age <= i64::from(STALE_LIMIT_S);
        assert_eq!(l.freshness == Freshness::Current, current, "{age}");
        assert_eq!(l.cells.len(), usize::from(current), "{age}");
    }
}

// REQ: OA-WX-015
#[test]
fn a_refused_file_leaves_the_last_good_one_drawn_and_is_said() {
    // Derivation: a good file, then bytes that are no gzip file: the rectangle stays, the header
    // says refused with the reason and the good file's age. A file from the future and one too
    // long are refused the same way. Past the limit the words are the stale ones, still refused. A
    // good file clears it.
    // Break: drop the held file on a refusal.
    let mut f = feed_of(whole(8, 8));
    f.tick(SMALL_VALID_S + 60);
    f.offer_gz(&gzip(&message(&Spec::small(8, 8), &|_, _| Some(300))))
        .unwrap();
    assert!(f.offer_gz(b"not a file").is_err());
    let l = f.layer(SMALL_VALID_S + 120);
    assert!(l.refused);
    assert_eq!(l.cells.len(), 1);
    assert_eq!(
        l.text,
        "WX FILE REFUSED: gzip layer: not a gzip file; LAST GOOD 2 MIN OLD; REPORT TO TECHNICIAN"
    );
    let mut ahead = Spec::small(8, 8);
    ahead.time = (2026, 12, 21, 1, 0, 0);
    f.offer_mosaic(decode(&message(&ahead, &|_, _| Some(500))).unwrap());
    let l = f.layer(SMALL_VALID_S + 120);
    assert!(l.refused && l.cells.len() == 1);
    assert!(
        l.text.contains(" s ahead of the clock; LAST GOOD 2 MIN"),
        "{}",
        l.text
    );
    assert_eq!(f.offer_too_long(99), Err(WxError::BadMessageLength(99)));
    assert_eq!((f.accepted(), f.refused()), (1, 3));
    let l = f.layer(SMALL_VALID_S + 361);
    assert!(l.refused && l.cells.is_empty());
    assert!(l.text.starts_with("WX STALE 6 MIN OLD"), "{}", l.text);
    // The next good file is a later one: the same one again would be passed over.
    let mut next = flat(8, 8, 300);
    next.valid_s += 120;
    f.offer_mosaic(next);
    assert!(!f.layer(SMALL_VALID_S + 362).refused);
}

// REQ: OA-WX-015
#[test]
fn a_view_the_held_file_cannot_be_cut_to_says_so_keeps_it_and_shows_it_again() {
    // Derivation: a window between two columns holds no point: the layer says the view cannot
    // show weather, with the age of the file, and nothing is refused. A file offered then is held.
    // Back at a view that holds points, it is drawn.
    // Break: drop the held file, count the view as a refused file, or say it is outside the grid.
    let mut none = whole(8, 8);
    none.west_e7 = LON0 + 1;
    none.east_e7 = LON0 + STEP - 1;
    let mut f = feed_of(none);
    f.tick(SMALL_VALID_S + 60);
    f.offer_mosaic(flat(8, 8, 300));
    let l = f.layer(SMALL_VALID_S + 120);
    assert!(!l.refused && l.cells.is_empty() && l.extent.is_none());
    assert_eq!(l.text, "WX NOT SHOWN AT THIS VIEW, 2 MIN OLD");
    // The window is in the grid: the header has no flag of one outside it, and says that there is
    // none to show, with the age.
    let mut frame = dif::PresentationFrame::default();
    l.append_to(&mut frame);
    let head = &frame.overlays[0];
    assert_eq!(
        (head.state, head.a),
        ((dif::WX_MODE_TERMINAL << 4) | dif::WX_NONE, 120)
    );
    assert_eq!(frame.overlays.len(), 1);
    assert_eq!((f.accepted(), f.refused()), (1, 0));
    f.set_view(whole(8, 8), None);
    assert_eq!(f.layer(SMALL_VALID_S + 121).cells.len(), 1);
    f.set_view(none, None);
    assert!(f.offer_gz(b"no").is_err());
    let l = f.layer(SMALL_VALID_S + 122);
    assert!(l.refused);
    assert!(
        l.text.ends_with("; WX NOT SHOWN AT THIS VIEW, 2 MIN OLD"),
        "{}",
        l.text
    );
}

// REQ: OA-WX-015
#[test]
fn an_older_file_does_not_replace_a_newer_one() {
    // Derivation: a level 4 file, then one of level 2 two minutes older, then one of the same
    // time: both are passed over and counted, and the layer is the first's.
    // Break: take whatever comes last.
    let mut f = feed_of(whole(8, 8));
    f.tick(SMALL_VALID_S + 30);
    f.offer_mosaic(flat(8, 8, 480));
    let before = f.layer(SMALL_VALID_S + 30);
    let mut older = flat(8, 8, 300);
    older.valid_s -= 120;
    f.offer_mosaic(older);
    f.offer_mosaic(flat(8, 8, 300));
    assert_eq!(f.layer(SMALL_VALID_S + 30), before);
    assert_eq!((f.accepted(), f.passed_over(), f.refused()), (1, 2, 0));
}

// REQ: OA-WX-009
#[test]
fn a_view_wider_than_the_bound_cuts_the_whole_grid() {
    // Derivation: the whole globe is far more points than the bound. The window is cut to the
    // 8 by 8 grid and 64 points about it: the grid's level 2 and the edge of its coverage.
    // The layer says how far it speaks for: that area and no farther.
    // Break: judge the size before the window is clipped, or give the window as the area.
    let mut f = feed_of(whole(8, 8));
    f.tick(SMALL_VALID_S);
    f.offer_mosaic(flat(8, 8, 300));
    let world = Window {
        south_e7: -900_000_000,
        west_e7: -1_800_000_000,
        north_e7: 900_000_000,
        east_e7: 1_800_000_000,
    };
    f.set_view(world, None);
    let l = f.layer(SMALL_VALID_S);
    assert!(!l.refused && !l.outside);
    assert!(l.cells.iter().any(|c| c.level == 2));
    assert!(l.cells.iter().any(|c| c.level == NO_COVERAGE_LEVEL));
    assert_eq!(
        l.extent,
        Some(Window {
            south_e7: LAT0 - 71 * STEP - 50_000,
            west_e7: LON0 - 64 * STEP - 50_000,
            north_e7: LAT0 + 64 * STEP + 50_000,
            east_e7: LON0 + 71 * STEP + 50_000,
        })
    );
    f.set_view(whole(8, 8), None);
    assert_eq!(f.layer(SMALL_VALID_S).cells.len(), 1);
}

// REQ: OA-WX-015, OA-WX-014
#[test]
fn a_refusal_keeps_the_block_size_and_no_coverage_in_sight() {
    // Derivation: a layer at a coarse block size, then a refused file: the row says both. A window
    // outside the grid with a refused file says both. A reason longer than the text holds is cut
    // and what follows it is whole.
    // Break: put the refusal's row in place of the whole row.
    let mut cfg = Config::new(Mode::Terminal, whole(64, 64));
    cfg.max_cells = 63;
    let mut f = WeatherFeed::new(cfg);
    f.tick(SMALL_VALID_S);
    f.offer_mosaic(mosaic(64, 64, &|c, r| {
        Some(if (c / 8 + r / 8) % 2 == 0 { 300 } else { 450 })
    }));
    let factor = f.layer(SMALL_VALID_S).factor;
    assert!(factor > 4);
    f.refuse_words(&"x".repeat(300));
    let l = f.layer(SMALL_VALID_S);
    assert_eq!(l.text.len(), 192);
    assert!(
        l.text.ends_with(&format!(
            "; LAST GOOD 0 MIN OLD; REPORT TO TECHNICIAN BLOCK {factor}"
        )),
        "{}",
        l.text
    );
    let mut far = whole(8, 8);
    far.west_e7 = LON0 + 100 * STEP;
    far.east_e7 = LON0 + 108 * STEP;
    f.set_view(far, None);
    let l = f.layer(SMALL_VALID_S);
    assert!(
        l.outside && l.text.ends_with("; WX NO COVERAGE"),
        "{}",
        l.text
    );
}

// REQ: OA-WX-021
#[test]
fn a_trouble_is_said_until_it_is_cleared_and_only_by_its_own_name() {
    // Derivation: a held file and a directory that cannot be read: the row says so at once, with
    // the file's age, and the rectangle stays. Clearing another trouble changes nothing.
    // Break: clear whatever is stated.
    let mut f = feed_of(whole(8, 8));
    f.tick(SMALL_VALID_S + 60);
    f.offer_mosaic(flat(8, 8, 300));
    f.set_trouble(Trouble::Directory);
    f.clear_trouble(Trouble::File);
    let l = f.layer(SMALL_VALID_S + 60);
    assert!(l.refused && l.cells.len() == 1);
    assert_eq!(
        l.text,
        "WX DIRECTORY NOT READ; LAST GOOD 1 MIN OLD; REPORT TO TECHNICIAN"
    );
    f.clear_trouble(Trouble::Directory);
    assert!(!f.layer(SMALL_VALID_S + 60).refused);
}

// REQ: OA-WX-013
#[test]
fn a_file_that_came_before_any_clock_reading_is_judged_at_the_first() {
    // Derivation: offered before a reading, the file arrives at the first one: its age is from its
    // valid time; a reading more than 120 s before its valid time refuses it then.
    // Break: take such a file as received at its valid time.
    let mut f = feed_of(whole(8, 8));
    f.offer_mosaic(flat(8, 8, 300));
    assert_eq!(f.layer(SMALL_VALID_S + 30).age_s, Some(30));
    let mut f = feed_of(whole(8, 8));
    f.offer_mosaic(flat(8, 8, 300));
    let l = f.layer(SMALL_VALID_S - 121);
    assert!(l.refused && l.cells.is_empty());
    assert_eq!(f.accepted(), 0);
}

/// [`flat`] valid `after_s` seconds later.
fn flat_later(tenths: i32, after_s: i64) -> crate::Mosaic {
    let mut m = flat(8, 8, tenths);
    m.valid_s += after_s;
    m
}

// REQ: OA-WX-013, OA-WX-015
#[test]
fn a_file_is_judged_by_the_clock_of_the_frame_that_first_shows_it() {
    // Derivation: a frame at the first file's valid time, then a file valid 300 s later offered
    // before the frame at that time: 300 s ahead of the last frame, 0 s ahead of its own, and shown.
    // Of two that wait, one from the future does not cost the good one before or after it, and what
    // could not be read after them stays said.
    // Break: judge the file when it is offered, by the last frame's clock.
    let mut f = feed_of(whole(8, 8));
    f.offer_mosaic(flat_later(300, 0));
    assert_eq!(f.layer(SMALL_VALID_S).cells[0].level, 2);
    f.offer_mosaic(flat_later(480, 300));
    let l = f.layer(SMALL_VALID_S + 300);
    assert_eq!((l.cells[0].level, l.age_s, l.refused), (4, Some(0), false));
    for (first, second) in [(420, 9_000), (9_000, 540)] {
        f.offer_mosaic(flat_later(520, first));
        f.offer_mosaic(flat_later(520, second));
        let good = first.min(second);
        let l = f.layer(SMALL_VALID_S + good);
        assert_eq!(l.valid_s, Some(SMALL_VALID_S + good));
        assert_eq!(l.refused, first == good, "the last one was refused");
    }
    f.offer_mosaic(flat_later(520, 660));
    f.refuse_words("unread");
    let l = f.layer(SMALL_VALID_S + 660);
    assert!(l.refused && l.age_s == Some(0), "{}", l.text);
    assert_eq!((f.accepted(), f.refused()), (5, 3));
}

// REQ: OA-WX-021
#[test]
fn a_file_that_could_not_be_had_is_lost_until_a_later_one_is_held() {
    // Derivation: a file held, then one lost: the picture is not the session's. A file offered after
    // it that is refused or older changes nothing; one that is held ends it. One offered before the
    // loss and judged after it does not.
    // Break: end it at any file.
    let mut f = feed_of(whole(8, 8));
    f.offer_mosaic(flat_later(300, 0));
    f.layer(SMALL_VALID_S);
    assert!(!f.lost());
    f.offer_mosaic(flat_later(300, 60));
    f.lose();
    f.layer(SMALL_VALID_S + 60);
    assert!(f.lost());
    f.offer_mosaic(flat_later(300, 30));
    f.offer_mosaic(flat_later(300, 9_000));
    f.refuse_words("unread");
    f.layer(SMALL_VALID_S + 61);
    assert!(f.lost());
    f.offer_mosaic(flat_later(300, 120));
    assert!(f.lost());
    f.layer(SMALL_VALID_S + 120);
    assert!(!f.lost());
}

// REQ: OA-WX-009
#[test]
fn the_layer_is_the_same_without_the_samples() {
    // Derivation: the blocks are made with the decode, so letting the samples go changes no layer,
    // and leaves a byte for each of the 4 blocks of an 8 by 8 grid.
    // Break: make the layer from the samples.
    let mut m = flat(8, 8, 300);
    let c = cfg(Mode::Terminal, 8, 8);
    let with = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert!(m.owned_bytes() >= 128 + 4);
    m.drop_samples();
    assert_eq!(m.owned_bytes(), 4);
    assert_eq!(build(Some(&m), &c, SMALL_VALID_S).unwrap(), with);
}

// REQ: OA-WX-009
#[test]
fn a_new_window_cuts_the_held_file_again() {
    // Derivation: a 16 by 8 grid, west half level 2 and east half level 4. The feed looks at the
    // west half, then at the east: the held file is cut again, without being offered again. Then
    // at a place the grid does not reach: no coverage, not a blank.
    // Break: keep the first cut.
    let m = mosaic(16, 8, &|c, _| Some(if c < 8 { 300 } else { 480 }));
    let mut half = whole(16, 8);
    half.east_e7 = LON0 + 7 * STEP;
    let mut f = feed_of(half);
    f.offer_mosaic(m);
    let levels = |l: &crate::Layer| l.cells.iter().map(|c| c.level).collect::<Vec<_>>();
    assert_eq!(levels(&f.layer(SMALL_VALID_S)), [2]);
    let mut east = whole(16, 8);
    east.west_e7 = LON0 + 8 * STEP;
    f.set_view(east, None);
    assert_eq!(levels(&f.layer(SMALL_VALID_S)), [4]);
    east.west_e7 = LON0 + 100 * STEP;
    east.east_e7 = LON0 + 110 * STEP;
    f.set_view(east, None);
    assert!(f.layer(SMALL_VALID_S).outside);
}

// REQ: OA-WX-010, OA-WX-014
#[test]
fn past_the_run_factor_a_run_is_one_block_and_the_age_says_the_block() {
    // Derivation: 64 by 64 points in squares of 8 of levels 2 and 3: 64 rectangles at block 4 and
    // at block 8. A budget of 63 doubles to 16, where every block is level 3; above the run factor
    // of 8 the 16 blocks stay 16 rectangles, and the age row says the block size.
    // Break: leave out the run factor rule (one rectangle).
    assert_eq!(RUN_FACTOR_MAX, 8);
    let m = mosaic(64, 64, &|c, r| {
        Some(if (c / 8 + r / 8) % 2 == 0 { 300 } else { 450 })
    });
    let mut c = cfg(Mode::Terminal, 64, 64);
    c.max_cells = 63;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!((l.factor, l.cells.len()), (16, 16));
    assert_eq!(l.text, "WX TERMINAL MRMS 0 MIN OLD BLOCK 16");
    c.max_cells = 64;
    let l = build(Some(&m), &c, SMALL_VALID_S).unwrap();
    assert_eq!(l.factor, 4);
    assert_eq!(l.text, "WX TERMINAL MRMS 0 MIN OLD");
}

// REQ: OA-WX-010
#[test]
fn runs_are_longer_when_the_display_centre_is_given() {
    // Derivation: a flat window 10 degrees wide at 40 N. With no centre the lean is that of the
    // whole 10 degrees (0.11 radian): a block 2.4 NM tall leans 0.27 NM and two 0.54, so a run is
    // one block. With the centre in the middle the lean is half, and three blocks lean 0.40 NM.
    // A centre on the window's edge is as far from the other edge as the whole span.
    // Break: take the whole span whether or not a centre is given.
    let m = flat(1000, 4, 300);
    let mut c = cfg(Mode::Terminal, 1000, 4);
    let whole_span = build(Some(&m), &c, SMALL_VALID_S).unwrap().cells.len();
    assert_eq!(whole_span, 250);
    c.centre = Some((LAT0, (c.window.west_e7 + c.window.east_e7) / 2));
    let centred = build(Some(&m), &c, SMALL_VALID_S).unwrap().cells.len();
    assert_eq!(centred, 84);
    c.centre = Some((LAT0, c.window.west_e7));
    let edge = build(Some(&m), &c, SMALL_VALID_S).unwrap().cells.len();
    assert_eq!(edge, 250);
}

// REQ: OA-WX-011
#[test]
fn the_default_budget_is_4096_en_route_and_2048_terminal() {
    // Break: give both modes one default.
    let w = whole(8, 8);
    assert_eq!(Config::new(Mode::EnRoute, w).max_cells, 4096);
    assert_eq!(Config::new(Mode::Terminal, w).max_cells, 2048);
}

// ---- hostile files whose checksums are right ------------------------------------------------

// REQ: OA-WX-004
#[test]
fn a_changed_image_with_right_checksums_reaches_the_unfilter_and_the_values() {
    // Derivation: the image of a 6 by 4 message is rebuilt with one byte of its filtered rows
    // changed and every CRC-32 and the Adler-32 made again, for every byte and several values. A
    // filter type above 4 is refused by the unfilter; every other change decodes to a whole
    // mosaic of the grid's points or to values that are none, which are refused; nothing panics.
    // Break: take any filter type as no filter.
    let spec = Spec::small(6, 4);
    let msg = message(&spec, &|c, r| Some((c + r) as i32 * 10 + 200));
    let samples: Vec<u16> = (0..4u32)
        .flat_map(|r| (0..6u32).map(move |c| ((c + r) * 10 + 200 + 9990) as u16))
        .collect();
    let rows = scanlines(6, 4, 16, &samples, &|r| (r % 5) as u8);
    let stride = 1 + 6 * 2;
    let (mut bad_filter, mut bad_value, mut decoded) = (0, 0, 0);
    for at in 0..rows.len() {
        for value in [1u8, 4, 5, 0x80, 0xff] {
            let mut changed = rows.clone();
            changed[at] = value;
            let image = png_from_zlib(6, 4, 16, &zlib_stored(&changed));
            match decode(&with_image(&msg, &image)) {
                Ok(m) => {
                    decoded += 1;
                    let c = m.counts;
                    assert_eq!(c.dbz + c.no_echo + c.no_coverage, 24);
                }
                Err(WxError::BadValues { count }) => {
                    assert!((1..=24).contains(&count), "byte {at} value {value}");
                    bad_value += 1;
                }
                Err(e) => {
                    assert_eq!(at % stride, 0, "byte {at} value {value}: {e}");
                    assert!(value > 4);
                    assert!(matches!(e, WxError::BadPng(_)), "{e}");
                    bad_filter += 1;
                }
            }
        }
    }
    assert_eq!(bad_filter, 4 * 3);
    assert_eq!(decoded + bad_value, rows.len() * 5 - 4 * 3);
    assert!(decoded > 50 && bad_value > 50, "{decoded} {bad_value}");
}

// REQ: OA-WX-005
#[test]
fn a_point_past_57_dbz_is_level_six_on_both_scopes() {
    // Break: end the levels at 5.
    let m = flat(8, 8, 600);
    for mode in [Mode::Terminal, Mode::EnRoute] {
        let l = build(Some(&m), &cfg(mode, 8, 8), SMALL_VALID_S).unwrap();
        assert_eq!(l.cells.len(), 1);
        assert_eq!(l.cells[0].level, 6, "{mode:?}");
    }
}

// REQ: OA-WX-003
#[test]
fn a_grid_that_crosses_the_zero_meridian_in_0_to_360_longitudes_decodes() {
    // Derivation: longitudes are written 0 to 360 east. A grid from 359.99 E runs over 0: its
    // columns are -0.01 to 0.06, and the window over them draws one rectangle from -0.015 to
    // 0.065.
    // Break: leave a first longitude above 180 as it is written.
    let mut spec = Spec::small(8, 4);
    spec.lo1 = 359_990_000;
    let m = decode(&message(&spec, &|_, _| Some(300))).unwrap();
    assert_eq!(m.grid.lo1_e7, -100_000);
    assert_eq!(m.grid.lon_e7(7), 600_000);
    let w = Window {
        south_e7: LAT0 - 3 * STEP,
        west_e7: -100_000,
        north_e7: LAT0,
        east_e7: 600_000,
    };
    let l = build(Some(&m), &Config::new(Mode::Terminal, w), SMALL_VALID_S).unwrap();
    assert_eq!(l.cells.len(), 1);
    assert_eq!(
        (l.cells[0].west_e7, l.cells[0].east_e7),
        (-150_000, 650_000)
    );
}

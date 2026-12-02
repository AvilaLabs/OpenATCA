#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
use oa_asterix::{encode_block, Block, Mode3a, SourceId};

const T0: i64 = 1_700_000_000_000_000_000;

fn sites_text(rows: &[&str]) -> String {
    let mut s = format!("{SITES_HEADER}\n");
    for r in rows {
        s.push_str(r);
        s.push('\n');
    }
    s
}

const A: &str = "1\t0\t\t41.00000\t-88.00000\t30.0\t12\t200\t10.000\t0.01000";
const B: &str = "1\t1\tORD\t42.00000\t-87.00000\t30.0\t4.8\t60\t-20.000\t-0.02000";
const C: &str = "2\t0\t\t40.00000\t-89.00000\t30.0\t12\t200\t0.000\t0.00000";

fn sites() -> RadarSites {
    parse_sites(sites_text(&[A, B, C]).as_bytes()).unwrap()
}

/// A one-record block of site `sac`/`sic` at `receipt` + `dt_ns`, range `rho` counts.
fn block(sac: u8, sic: u8, time_ns: i64, rho: u16, mode_a: Option<(u16, bool)>) -> Vec<u8> {
    let ms = u32::try_from(time_ns.div_euclid(1_000_000).rem_euclid(86_400_000)).unwrap();
    let rec = Cat048 {
        source: SourceId { sac, sic },
        time_of_day: Some(oa_asterix::ms_to_time128(ms) % (86_400 * 128)),
        descriptor: Some(Trd048 {
            typ: 2,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar { rho, theta: 1000 }),
        mode3a: mode_a.map(|(code, garbled)| Mode3a {
            code,
            garbled,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: mode_a.is_some_and(|m| m.1),
            raw: 400,
        }),
        ..Cat048::default()
    };
    encode_block(&Block::Cat048(vec![rec])).unwrap()
}

fn row(receipt_ns: i64, sac: u8, sic: u8, block: Vec<u8>) -> RadarRow {
    RadarRow {
        receipt_ns,
        sac,
        sic,
        block,
    }
}

fn sha_hex(bytes: &[u8]) -> String {
    oa_sha256::to_hex(&oa_sha256::sha256(bytes))
}

/// A v2 recording text with `rows` (each already a line) after the sites row.
fn recording(table: &str, digest: &str, rows: &[String]) -> String {
    let _ = table;
    let mut s = format!("{RS2_HEADER}\n{SITES_TAG}\t{digest}\tsites.tsv\n");
    for r in rows {
        s.push_str(r);
        s.push('\n');
    }
    s
}

// REQ: OA-REG-018
#[test]
fn a_radar_row_round_trips_and_is_canonical() {
    let r = row(
        T0 + 5,
        1,
        0,
        block(1, 0, T0 + 5, 2000, Some((0o1200, false))),
    );
    let line = serialize_row(&r);
    assert!(line.starts_with(&format!("RADAR\t{}\t1\t0\t", T0 + 5)));
    assert_eq!(parse_row(&line, 3).unwrap(), r);
    // Lower-case hex only, and the line is well inside the protocol's line limit.
    assert!(line.len() < crate::input::MAX_EVENT_LINE_BYTES);
    assert!(parse_row(&line.to_uppercase(), 3).is_err());
}

// REQ: OA-REG-018
#[test]
fn each_malformed_radar_row_is_refused_with_its_line_number() {
    let good = serialize_row(&row(T0, 1, 0, block(1, 0, T0, 2000, None)));
    let f: Vec<&str> = good.split('\t').collect();
    let with = |i: usize, v: &str| {
        let mut g = f.clone();
        g[i] = v;
        g.join("\t")
    };
    for (bad, why) in [
        (with(0, "RADARX"), "tag"),
        (with(1, "-1"), "negative receipt"),
        (with(1, "1e9"), "receipt exponent"),
        (with(1, ""), "empty receipt"),
        (with(1, "9223372036854775808"), "receipt past i64"),
        (with(2, "256"), "SAC past 255"),
        (with(2, "x"), "SAC text"),
        (with(3, "256"), "SIC past 255"),
        (with(3, ""), "empty SIC"),
        (with(4, "0"), "odd hex"),
        (with(4, "0102"), "block under 3 bytes"),
        (with(4, &"zz".repeat(5)), "not hex"),
        (with(4, &"AA".repeat(5)), "upper-case hex"),
        (format!("{good}\textra"), "six fields"),
        (f[..4].join("\t"), "four fields"),
    ] {
        let e = parse_row(&bad, 17).unwrap_err();
        assert!(
            matches!(e, RadarInputError::BadRow { line: 17, .. }),
            "{why}: {e:?}"
        );
    }
    // The block limit: 256 bytes is accepted, 257 refused; a line over the protocol's 768 bytes
    // is refused as too long (a 256-byte block is a 524-byte line, so the block limit is hit
    // first); 3 bytes is the smallest block.
    let at = |n: usize| format!("RADAR\t1\t1\t0\t{}", "ab".repeat(n));
    assert!(parse_row(&at(256), 1).is_ok());
    assert!(matches!(
        parse_row(&at(257), 4),
        Err(RadarInputError::BadRow { line: 4, .. })
    ));
    assert!(matches!(
        parse_row(&at(400), 4),
        Err(RadarInputError::RowTooLong {
            line: 4,
            bytes: 812
        })
    ));
    assert!(parse_row(&at(3), 1).is_ok());
    assert!(parse_row(&at(2), 1).is_err());
}

// REQ: OA-REG-008
#[test]
fn the_site_table_is_checked_whole_and_nothing_is_repaired() {
    let s = sites();
    assert_eq!(s.rows().len(), 3);
    assert_eq!(s.sensor(1, 0), Some(0));
    assert_eq!(s.sensor(2, 0), Some(2));
    assert_eq!(s.sensor(2, 1), None);
    assert_eq!(s.period_ns(1), 4_800_000_000);
    assert_eq!(s.rows()[1].name, "ORD");
    assert_eq!(s.rows()[1].bias_az_deg, -0.02);
    let err = |t: &str| parse_sites(t.as_bytes()).map(|_| ()).unwrap_err();
    // Duplicate SAC/SIC; wrong header; not ten fields; non-finite; range and period limits.
    assert_eq!(
        err(&sites_text(&[A, B, A])),
        RadarInputError::DuplicateSite { sac: 1, sic: 0 }
    );
    assert!(matches!(
        err("sac\tsic\n1\t0\n"),
        RadarInputError::BadSites { line: 1, .. }
    ));
    assert!(matches!(
        err(&sites_text(&[])),
        RadarInputError::BadSites { line: 2, .. }
    ));
    let bad_rows = [
        "1\t0\t\t41\t-88\t30\t12\t200\t0\t0\textra",
        "1\t0\t\t41\t-88\t30\t12\t200\t0",
        "256\t0\t\t41\t-88\t30\t12\t200\t0\t0",
        "1\t256\t\t41\t-88\t30\t12\t200\t0\t0",
        "1\t0\ttoolongname\t41\t-88\t30\t12\t200\t0\t0",
        "1\t0\t\tnan\t-88\t30\t12\t200\t0\t0",
        "1\t0\t\t41\tinf\t30\t12\t200\t0\t0",
        "1\t0\t\t41\t-88\t30\t0.09\t200\t0\t0",
        "1\t0\t\t41\t-88\t30\t600.1\t200\t0\t0",
        "1\t0\t\t41\t-88\t30\t12\t0\t0\t0",
        "1\t0\t\t41\t-88\t30\t12\t256.1\t0\t0",
        "1\t0\t\t41\t-88\t30\tx\t200\t0\t0",
        "",
    ];
    for r in bad_rows {
        let e = err(&sites_text(&[A, r]));
        assert!(
            matches!(e, RadarInputError::BadSites { line: 3, .. }),
            "{r:?}: {e:?}"
        );
    }
    // The limits themselves are accepted.
    for r in [
        "1\t9\t\t41\t-88\t30\t0.1\t256\t0\t0",
        "1\t9\t\t41\t-88\t30\t600\t0.5\t0\t0",
    ] {
        assert!(parse_sites(sites_text(&[A, r]).as_bytes()).is_ok(), "{r}");
    }
    // A site outside the tracker's limits (latitude 86) is refused by the tracker's check.
    assert!(matches!(
        err(&sites_text(&["1\t0\t\t86\t-88\t30\t12\t200\t0\t0"])),
        RadarInputError::BadSites { line: 0, .. }
    ));
}

// REQ: OA-REG-004
#[test]
fn a_table_past_the_site_limit_is_refused_with_counts() {
    let mut rows = Vec::new();
    for i in 0..(MAX_RADAR_TABLE_SITES + 1) {
        rows.push(format!(
            "{}\t{}\t\t41\t-88\t30\t12\t200\t0\t0",
            1 + i / 256,
            i % 256
        ));
    }
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    let ok = parse_sites(sites_text(&refs[..MAX_RADAR_TABLE_SITES]).as_bytes());
    // 4,096 sites do not all fit the byte cap or the tracker's tables; the limit is the count.
    assert!(ok.is_ok(), "{:?}", ok.err());
    assert_eq!(
        parse_sites(sites_text(&refs).as_bytes())
            .map(|_| ())
            .unwrap_err(),
        RadarInputError::TooManySites {
            sites: MAX_RADAR_TABLE_SITES + 1,
            limit: MAX_RADAR_TABLE_SITES
        }
    );
}

fn loader(table: &str) -> impl FnOnce(&str) -> Result<Vec<u8>, String> + '_ {
    move |name| {
        assert_eq!(name, "sites.tsv");
        Ok(table.as_bytes().to_vec())
    }
}

// REQ: OA-REG-021
#[test]
fn a_version_two_recording_splits_into_the_exact_v1_text_and_its_radar_rows() {
    let table = sites_text(&[A, B, C]);
    let v1_rows = [
        "v1\t1000000000\t900000000\t1\tSURVEILLANCE\t0\tABC123\tZAU1\tGROUND",
        "v1\t2000000000\t900000000\t2\tFLIGHT\t00000000000000000000000000000385\tABC123\tZAU1\tFLIGHT\tDEPART",
    ];
    let radar = |t: i64, sic: u8| serialize_row(&row(t, 1, sic, block(1, sic, t, 2000, None)));
    // Radar rows interleaved with the ordinary ones, and CRLF kept on an ordinary row.
    let mut text = recording(&table, &sha_hex(table.as_bytes()), &[]);
    text.push_str(&format!("{}\r\n{}\n", v1_rows[0], radar(1_500_000_000, 0)));
    text.push_str(&format!("{}\n{}\n", radar(2_000_000_000, 1), v1_rows[1]));
    let side = split(&text, loader(&table)).unwrap();
    assert_eq!(
        side.core_text(),
        format!("OA-RS\t1\n{}\r\n{}\n", v1_rows[0], v1_rows[1])
    );
    assert_eq!(side.row_count(), 2);
    assert_eq!(side.sites().rows().len(), 3);
    assert_eq!(side.sites_name(), "sites.tsv");
    assert_eq!(
        oa_sha256::to_hex(&side.sites_sha256()),
        sha_hex(table.as_bytes())
    );
    assert_eq!(
        side.row(0).unwrap(),
        row(1_500_000_000, 1, 0, block(1, 0, 1_500_000_000, 2000, None))
    );
    assert!(side.row(2).is_none());
    // A recording with no ordinary rows has only the header.
    let only = recording(
        &table,
        &sha_hex(table.as_bytes()),
        &[radar(1_500_000_000, 0)],
    );
    assert_eq!(
        split(&only, loader(&table)).unwrap().core_text(),
        "OA-RS\t1\n"
    );
}

// REQ: OA-REG-008
#[test]
fn every_refusal_stops_the_session_before_it_starts() {
    let table = sites_text(&[A, B, C]);
    let good = sha_hex(table.as_bytes());
    let r1 = serialize_row(&row(T0, 1, 0, block(1, 0, T0, 2000, None)));
    let err = |text: String, t: &str| split(&text, loader(t)).map(|_| ()).unwrap_err();
    // Wrong digest (and the digest of a changed table).
    let wrong = "0".repeat(64);
    assert_eq!(
        err(recording(&table, &wrong, std::slice::from_ref(&r1)), &table),
        RadarInputError::DigestMismatch {
            expected: wrong,
            actual: good.clone()
        }
    );
    let changed = sites_text(&[A, B]);
    assert!(matches!(
        err(
            recording(&table, &good, std::slice::from_ref(&r1)),
            &changed
        ),
        RadarInputError::DigestMismatch { .. }
    ));
    // Malformed table with the right digest; duplicate SAC/SIC with the right digest.
    for t in [
        sites_text(&["1\t0\tnot a site"]),
        sites_text(&[A, A]),
        "sac\n".to_owned(),
    ] {
        let d = sha_hex(t.as_bytes());
        assert!(matches!(
            err(recording(&t, &d, std::slice::from_ref(&r1)), &t),
            RadarInputError::BadSites { .. } | RadarInputError::DuplicateSite { .. }
        ));
    }
    // Header and sites row.
    assert_eq!(
        err("OA-RS\t1\n".to_owned(), &table),
        RadarInputError::BadHeader
    );
    assert_eq!(err(String::new(), &table), RadarInputError::BadHeader);
    assert_eq!(
        err("OA-RS\t2\n".to_owned(), &table),
        RadarInputError::MissingSitesRow
    );
    assert_eq!(
        err(format!("OA-RS\t2\n{r1}\n"), &table),
        RadarInputError::MissingSitesRow
    );
    for (row_text, why) in [
        (format!("{SITES_TAG}\t{good}"), "two fields"),
        (format!("{SITES_TAG}\t{good}\tsites.tsv\tx"), "four fields"),
        (
            format!("{SITES_TAG}\t{}\tsites.tsv", good.to_uppercase()),
            "upper-case digest",
        ),
        (
            format!("{SITES_TAG}\t{}\tsites.tsv", &good[..63]),
            "short digest",
        ),
        (format!("{SITES_TAG}\t{good}\t../sites.tsv"), "path"),
        (format!("{SITES_TAG}\t{good}\t.hidden"), "dot file"),
        (format!("{SITES_TAG}\t{good}\t"), "empty name"),
        (format!("{SITES_TAG}\t{good}\ta b"), "space"),
    ] {
        let text = format!("OA-RS\t2\n{row_text}\n{r1}\n");
        assert!(
            matches!(
                err(text, &table),
                RadarInputError::BadSitesRow(_) | RadarInputError::MissingSitesRow
            ),
            "{why}"
        );
    }
    // An unreadable table.
    let text = recording(&table, &good, &[]);
    assert_eq!(
        split(&text, |_| Err("gone".to_owned()))
            .map(|_| ())
            .unwrap_err(),
        RadarInputError::SitesFile("gone".to_owned())
    );
    // Malformed radar row, receipt regression, and a sealed timestamp.
    let e = err(
        recording(&table, &good, &["RADAR\tx\t1\t0\taabbcc".to_owned()]),
        &table,
    );
    assert_eq!(
        e,
        RadarInputError::BadRow {
            line: 3,
            why: "receipt is not a non-negative decimal"
        }
    );
    let early = serialize_row(&row(T0 - 1, 1, 0, block(1, 0, T0, 2000, None)));
    assert_eq!(
        err(recording(&table, &good, &[r1.clone(), early]), &table),
        RadarInputError::ReceiptRegression { line: 4 }
    );
    // Equal receipts are in order.
    assert!(split(&recording(&table, &good, &[r1.clone(), r1]), loader(&table)).is_ok());
}

// REQ: OA-REG-017
#[test]
fn each_decoder_outcome_is_counted_once_per_sensor_and_the_identity_holds() {
    let s = sites();
    let win = |t: i64| t;
    let mut c = SensorCounts::default();
    let t = T0 + 60_000_000_000;
    // A plot, a garbled plot (code and altitude dropped), and a plot with no code.
    assert!(admit_row(
        &s,
        &row(win(t), 1, 0, block(1, 0, t, 2000, Some((0o1200, false)))),
        &mut c
    ));
    assert!(admit_row(
        &s,
        &row(win(t), 1, 0, block(1, 0, t, 2000, Some((0o7777, true)))),
        &mut c
    ));
    assert!(admit_row(
        &s,
        &row(win(t), 1, 0, block(1, 0, t, 2000, None)),
        &mut c
    ));
    assert_eq!(
        (c.rows, c.plots, c.mode_a_unusable, c.altitude_unusable),
        (3, 3, 1, 1)
    );
    // Source mismatch: the row says site 1/0, the record is site 1/1 (in the table).
    assert!(!admit_row(
        &s,
        &row(win(t), 1, 0, block(1, 1, t, 2000, None)),
        &mut c
    ));
    assert_eq!(c.source_mismatch, 1);
    // Unknown source: the record names SAC 1 SIC 9, not in the table.
    assert!(!admit_row(
        &s,
        &row(win(t), 1, 0, block(1, 9, t, 2000, None)),
        &mut c
    ));
    assert_eq!(c.unknown_source, 1);
    // Window: exactly the window away is in, 1 ns... the time of day has 7.8125 ms counts, so
    // test with whole seconds: 10 s is in, 11 s is out.
    assert!(admit_row(
        &s,
        &row(t, 1, 0, block(1, 0, t - 10_000_000_000, 2000, None)),
        &mut c
    ));
    assert!(admit_row(
        &s,
        &row(t, 1, 0, block(1, 0, t + 10_000_000_000, 2000, None)),
        &mut c
    ));
    assert!(!admit_row(
        &s,
        &row(t, 1, 0, block(1, 0, t - 11_000_000_000, 2000, None)),
        &mut c
    ));
    assert!(!admit_row(
        &s,
        &row(t, 1, 0, block(1, 0, t + 11_000_000_000, 2000, None)),
        &mut c
    ));
    assert_eq!(c.outside_window, 2);
    // Range: 500 m is 70 counts (506.4 m) in, 69 counts (499.8 m) out.
    assert!(admit_row(
        &s,
        &row(t, 1, 0, block(1, 0, t, 70, None)),
        &mut c
    ));
    assert!(!admit_row(
        &s,
        &row(t, 1, 0, block(1, 0, t, 69, None)),
        &mut c
    ));
    assert_eq!(c.out_of_range, 1);
    // Not one record: two records in the block; a CAT021-looking block; garbage; a truncated one.
    let two = {
        let b1 = block(1, 0, t, 2000, None);
        let mut v = vec![48u8, 0, 0];
        v.extend_from_slice(&b1[3..]);
        v.extend_from_slice(&b1[3..]);
        let len = u16::try_from(v.len()).unwrap();
        v[1..3].copy_from_slice(&len.to_be_bytes());
        v
    };
    assert!(!admit_row(&s, &row(t, 1, 0, two), &mut c));
    assert_eq!(c.not_one_record, 1);
    // A block with no record is refused by the decoder; a CAT062 block of one record is another
    // category.
    assert!(!admit_row(&s, &row(t, 1, 0, vec![48, 0, 3]), &mut c));
    assert_eq!((c.not_one_record, c.malformed_blocks), (1, 1));
    let other = encode_block(&Block::Cat062(vec![oa_asterix::cat062::Cat062::default()])).unwrap();
    assert!(!admit_row(&s, &row(t, 1, 0, other), &mut c));
    assert_eq!(c.other_category, 1);
    assert!(!admit_row(
        &s,
        &row(t, 1, 0, vec![48, 0, 9, 1, 2, 3]),
        &mut c
    ));
    assert_eq!(c.malformed_blocks, 2);
    // A row for a SAC/SIC with no site is counted as unknown here too.
    assert!(!admit_row(
        &s,
        &row(t, 9, 9, block(9, 9, t, 2000, None)),
        &mut c
    ));
    assert_eq!(c.unknown_source, 2);
    assert_eq!(
        c.rows,
        c.plots
            + c.unknown_source
            + c.missing_position
            + c.missing_time
            + c.out_of_range
            + c.outside_window
            + c.source_mismatch
            + c.not_one_record
            + c.malformed_blocks
            + c.other_category
    );
    assert_eq!(c.refused(), c.rows - c.plots);
}

// Derivation: a sensor of period P is lost when the latest row is more than 3 P old. At exactly
// 3 P it is still up; 1 ns later it is lost. Before any row it is unseen, never lost.
// REQ: OA-REG-007
#[test]
fn a_sensor_is_lost_only_past_three_periods_and_the_boundary_is_exact() {
    let p = 12_000_000_000i64;
    let last = Some(T0);
    assert_eq!(RADAR_LOSS_SCANS, 3);
    assert_eq!(feed_state(None, p, T0 + 1_000 * p), SensorFeed::Unseen);
    assert_eq!(feed_state(last, p, T0), SensorFeed::Up);
    assert_eq!(feed_state(last, p, T0 + 3 * p - 1), SensorFeed::Up);
    assert_eq!(feed_state(last, p, T0 + 3 * p), SensorFeed::Up);
    assert_eq!(feed_state(last, p, T0 + 3 * p + 1), SensorFeed::Lost);
    // The terminal period (4.8 s) is its own: the same age is lost for it, not for en route.
    let q = 4_800_000_000i64;
    assert_eq!(feed_state(last, q, T0 + 3 * q), SensorFeed::Up);
    assert_eq!(feed_state(last, q, T0 + 3 * q + 1), SensorFeed::Lost);
    assert_eq!(feed_state(last, p, T0 + 3 * q + 1), SensorFeed::Up);
    // Missed scans: whole periods since the latest row, and never below zero.
    assert_eq!(missed_scans(last, p, T0 + p - 1), 0);
    assert_eq!(missed_scans(last, p, T0 + p), 1);
    assert_eq!(missed_scans(last, p, T0 + 5 * p + 7), 5);
    assert_eq!(missed_scans(last, p, T0 - 1), 0);
    assert_eq!(missed_scans(None, p, T0), 0);
}

// REQ: OA-REG-007
#[test]
fn frames_publish_each_seen_sensor_with_counts_and_state_and_the_trailer_accounts_for_all_rows() {
    let table = sites_text(&[A, B, C]);
    let t = |s: i64| T0 + s * 1_000_000_000;
    let r = |at: i64, sac: u8, sic: u8| {
        serialize_row(&row(t(at), sac, sic, block(sac, sic, t(at), 2000, None)))
    };
    let rows = [
        r(1, 1, 0),
        r(2, 1, 1),
        r(2, 1, 0),
        r(30, 1, 0),
        // A row for a SAC/SIC with no site, and one after the last frame.
        r(31, 9, 9),
        r(100, 2, 0),
    ];
    let side = split(
        &recording(&table, &sha_hex(table.as_bytes()), &rows),
        loader(&table),
    )
    .unwrap();
    let mut f = RadarFrames::new(&side);
    // Frame at t(0): nothing admitted, nothing published. Frame at t(2): the rows at 1 and 2
    // (a row at the frame's own receipt is in that frame).
    f.publish_frame(1, t(0)).unwrap();
    f.publish_frame(2, t(2)).unwrap();
    f.publish_frame(3, t(20)).unwrap();
    f.publish_frame(4, t(30)).unwrap();
    f.publish_frame(5, t(40)).unwrap();
    let text = f.finish();
    let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(lines[0].join("\t"), FRAMES_HEADER);
    assert_eq!(lines[1].len(), 20);
    let body: Vec<&Vec<&str>> = lines[2..lines.len() - 1].iter().collect();
    // Frame 2: sensors 1/0 (rows 2) and 1/1 (rows 1), both up with 0 missed scans.
    let frame2: Vec<_> = body.iter().filter(|l| l[0] == "2").collect();
    assert_eq!(frame2.len(), 2);
    assert_eq!(
        frame2[0][2..8],
        ["1", "0", "UP", &t(2).to_string(), "0", "2"]
    );
    assert_eq!(
        frame2[1][2..8],
        ["1", "1", "UP", &t(2).to_string(), "0", "1"]
    );
    // Frame 3 (t=20): 1/1's latest row is 18 s old and its period 4.8 s: 3 periods is 14.4 s, so
    // it is lost with 3 whole missed scans; 1/0 (12 s, 36 s) is up with 1 missed.
    let frame3: Vec<_> = body.iter().filter(|l| l[0] == "3").collect();
    assert_eq!(frame3[0][4], "UP");
    assert_eq!(frame3[0][6], "1");
    assert_eq!(frame3[1][4], "LOST");
    assert_eq!(frame3[1][6], "3");
    // Frame 4 (t=30): 1/0 has a row at exactly t=30 and is up with 0 missed.
    let frame4: Vec<_> = body.iter().filter(|l| l[0] == "4").collect();
    assert_eq!(frame4[0][4..7], ["UP", &t(30).to_string(), "0"]);
    assert_eq!(frame4[0][7], "3");
    // Frames 1 has no lines (no sensor had sent a row); sensor 2/0 never appears (its only row is
    // after the last frame).
    assert!(body.iter().all(|l| l[0] != "1" && l[2] != "2"));
    // Trailer: 5 frames, 6 rows, 1 after the last frame, 1 unknown sensor; that last row makes the
    // third sensor seen, so 3 seen and none unseen.
    assert_eq!(
        lines[lines.len() - 1],
        ["END", "5", "6", "1", "1", "3", "0"]
    );
}

// REQ: OA-REG-004
#[test]
fn the_frame_table_is_bounded_and_refuses_with_its_size() {
    let table = sites_text(&[A]);
    let rows = [serialize_row(&row(T0, 1, 0, block(1, 0, T0, 2000, None)))];
    let side = split(
        &recording(&table, &sha_hex(table.as_bytes()), &rows),
        loader(&table),
    )
    .unwrap();
    let mut f = RadarFrames::new(&side);
    f.out.reserve(0);
    // Fill the table to just under the cap with filler; one frame line then passes it.
    f.out
        .push_str(&"x".repeat(MAX_RADAR_FRAMES_BYTES - f.out.len() - 1));
    let e = f.publish_frame(7, T0).unwrap_err();
    assert!(
        matches!(e, RadarInputError::FramesFull { limit: MAX_RADAR_FRAMES_BYTES, frame: 7, bytes } if bytes > MAX_RADAR_FRAMES_BYTES),
        "{e:?}"
    );
}

// REQ: OA-REG-008
#[test]
fn prepare_reads_only_a_version_two_recording_and_its_table_beside_it() {
    let dir = std::env::temp_dir().join(format!("oa-radar-prepare-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let table = sites_text(&[A, B]);
    std::fs::write(dir.join("sites.tsv"), &table).unwrap();
    let rec = recording(&table, &sha_hex(table.as_bytes()), &[]);
    let input = dir.join("rec.tsv");
    let side = prepare(rec.as_bytes(), &input).unwrap().unwrap();
    assert_eq!(side.sites().rows().len(), 2);
    // Version 1, empty and unrelated text are not radar recordings.
    for text in ["OA-RS\t1\nv1\t1\n", "", "OA-RS\t2", "OA-RS\t20\n", "other"] {
        assert!(
            prepare(text.as_bytes(), &input).unwrap().is_none(),
            "{text:?}"
        );
    }
    // A missing table and a changed table refuse.
    let e = prepare(rec.as_bytes(), &dir.join("sub").join("rec.tsv")).unwrap_err();
    assert!(e.contains("radar site table"), "{e}");
    std::fs::write(dir.join("sites.tsv"), sites_text(&[A])).unwrap();
    let e = prepare(rec.as_bytes(), &input).unwrap_err();
    assert!(e.contains("digest differs"), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}

// REQ: OA-REG-008
#[test]
fn every_limit_of_the_site_table_and_a_row_is_exact() {
    // The table's byte limit: a table of exactly the limit is read (and refused for what is in
    // it, not for its size); one byte more is refused for its size.
    let table = sites_text(&[A]);
    let padded = |n: usize| {
        let mut t = table.clone().into_bytes();
        t.resize(n, b'\n');
        t
    };
    let why_of = |t: Vec<u8>| match parse_sites(&t) {
        Err(RadarInputError::BadSites { why, .. }) => why,
        other => panic!("{other:?}"),
    };
    assert_ne!(
        why_of(padded(MAX_SITE_TABLE_BYTES)),
        "table exceeds its byte limit"
    );
    assert_eq!(
        why_of(padded(MAX_SITE_TABLE_BYTES + 1)),
        "table exceeds its byte limit"
    );
    // A name of 8 bytes is a name; 9 is not.
    let named = |n: &str| sites_text(&[&A.replacen("1\t0\t", &format!("1\t0\t{n}"), 1)]);
    assert_eq!(
        parse_sites(named("ABCDEFGH").as_bytes()).unwrap().rows()[0].name,
        "ABCDEFGH"
    );
    assert!(parse_sites(named("ABCDEFGHI").as_bytes()).is_err());
    // The period reaches the tracker in whole nanoseconds, and a range count is 1/256 NM.
    assert_eq!(sites().period_ns(0), 12_000_000_000);
    assert_eq!(period_to_ns(12.0), 12_000_000_000);
    assert_eq!(period_to_ns(4.8), 4_800_000_000);
    assert_eq!(CAT048_RANGE_QUANTUM_M * 256.0, 1852.0);
    // The row line limit: a garbage line of exactly the limit is a bad row, one byte more is too
    // long.
    let line = |n: usize| format!("RADAR\t{}", "9".repeat(n - 6));
    assert!(matches!(
        parse_row(&line(crate::input::MAX_EVENT_LINE_BYTES), 5),
        Err(RadarInputError::BadRow { line: 5, .. })
    ));
    assert!(matches!(
        parse_row(&line(crate::input::MAX_EVENT_LINE_BYTES + 1), 5),
        Err(RadarInputError::RowTooLong { line: 5, .. })
    ));
    // SAC and SIC: each must be digits, and an empty one is the digits refusal, not a range one.
    let why = |l: &str| match parse_row(l, 1) {
        Err(RadarInputError::BadRow { why, .. }) => why,
        other => panic!("{other:?}"),
    };
    assert_eq!(why("RADAR\t1\t\t0\tabcdef"), "SAC or SIC is not decimal");
    assert_eq!(why("RADAR\t1\t1\t\tabcdef"), "SAC or SIC is not decimal");
    assert_eq!(why("RADAR\t1\tx\t0\tabcdef"), "SAC or SIC is not decimal");
    assert_eq!(why("RADAR\t1\t1\tx\tabcdef"), "SAC or SIC is not decimal");
    // Every byte value survives the hex round trip (the two nibbles do not overlap).
    let all: Vec<u8> = (0..=255u8).collect();
    let r = row(1, 1, 1, all.clone());
    assert_eq!(parse_row(&serialize_row(&r), 1).unwrap().block, all);
}

// REQ: OA-REG-018
#[test]
fn missed_scans_with_no_usable_period_are_zero() {
    assert_eq!(missed_scans(Some(T0), 0, T0 + 5), 0);
    assert_eq!(missed_scans(Some(T0), -1, T0 + 5), 0);
    assert_eq!(missed_scans(Some(T0), 1, T0 + 5), 5);
}

// REQ: OA-REG-017
#[test]
fn rows_the_decoder_cannot_place_are_counted_in_the_field_that_names_why() {
    let s = sites();
    let mut c = SensorCounts::default();
    let t = T0 + 60_000_000_000;
    let with = |f: fn(&mut Cat048)| {
        let mut rec = Cat048 {
            source: SourceId { sac: 1, sic: 0 },
            time_of_day: Some(oa_asterix::ms_to_time128(
                u32::try_from((t / 1_000_000) % 86_400_000).unwrap(),
            )),
            descriptor: Some(Trd048 {
                typ: 2,
                simulated: true,
                ..Trd048::default()
            }),
            polar: Some(Polar {
                rho: 2000,
                theta: 1000,
            }),
            ..Cat048::default()
        };
        f(&mut rec);
        encode_block(&Block::Cat048(vec![rec])).unwrap()
    };
    // No position, no time (twice each, so a repeated count cannot pass as one).
    for _ in 0..2 {
        assert!(!admit_row(
            &s,
            &row(t, 1, 0, with(|r| r.polar = None)),
            &mut c
        ));
        assert!(!admit_row(
            &s,
            &row(t, 1, 0, with(|r| r.time_of_day = None)),
            &mut c
        ));
    }
    assert_eq!((c.missing_position, c.missing_time), (2, 2));
    // A receipt the tracker's clock cannot hold is outside every window.
    for _ in 0..2 {
        assert!(!admit_row(&s, &row(i64::MAX, 1, 0, with(|_| {})), &mut c));
    }
    assert_eq!(c.outside_window, 2);
    assert_eq!(c.rows, 6);
    assert_eq!(
        c.refused(),
        c.rows - c.plots,
        "every refused row is counted once"
    );
}

// REQ: OA-REG-008
#[test]
fn a_line_that_only_starts_like_a_radar_row_is_an_ordinary_line() {
    let table = sites_text(&[A]);
    let mut text = recording(&table, &sha_hex(table.as_bytes()), &[]);
    text.push_str("RADARX\tnot a radar row\nRADAR no tab\nRADAR\n");
    let side = split(&text, loader(&table)).unwrap();
    assert_eq!(side.row_count(), 0);
    assert_eq!(
        side.core_text(),
        "OA-RS\t1\nRADARX\tnot a radar row\nRADAR no tab\nRADAR\n"
    );
}

// REQ: OA-REG-004
#[test]
fn the_row_cap_refuses_the_row_past_it_with_the_count() {
    let table = sites_text(&[A]);
    let rows: Vec<String> = (0..3)
        .map(|i| serialize_row(&row(T0 + i, 1, 0, block(1, 0, T0, 2000, None))))
        .collect();
    let text = recording(&table, &sha_hex(table.as_bytes()), &rows);
    assert_eq!(
        split_capped(&text, loader(&table), 3).unwrap().row_count(),
        3
    );
    assert_eq!(
        split_capped(&text, loader(&table), 2).unwrap_err(),
        RadarInputError::TooManyRows { rows: 3, limit: 2 }
    );
}

// REQ: OA-REG-004
#[test]
fn the_frame_table_cap_is_exact_and_the_counts_and_trailer_are_whole() {
    let table = sites_text(&[A, B, C]);
    let rows = [
        serialize_row(&row(T0, 1, 0, block(1, 0, T0, 2000, None))),
        serialize_row(&row(T0 + 1, 1, 0, block(1, 0, T0 + 1, 2000, None))),
    ];
    let side = split(
        &recording(&table, &sha_hex(table.as_bytes()), &rows),
        loader(&table),
    )
    .unwrap();
    let mut probe = RadarFrames::new(&side);
    probe.publish_frame(1, T0 + 1).unwrap();
    let size = probe.out.len();
    // The cap equal to the table's size passes; one byte under refuses, with that size.
    let mut exact = RadarFrames::new(&side).with_frames_cap(size);
    assert!(exact.publish_frame(1, T0 + 1).is_ok());
    let mut under = RadarFrames::new(&side).with_frames_cap(size - 1);
    assert_eq!(
        under.publish_frame(1, T0 + 1).unwrap_err(),
        RadarInputError::FramesFull {
            bytes: size,
            limit: size - 1,
            frame: 1
        }
    );
    // The counts are readable in table order and are exact; the trailer names seen and unseen.
    let c = exact.counts();
    assert_eq!(c.len(), 3);
    assert_eq!((c[0].rows, c[0].plots), (2, 2));
    assert_eq!((c[1].rows, c[2].rows), (0, 0));
    let text = exact.finish();
    assert!(text.ends_with("END\t1\t2\t0\t0\t1\t2\n"), "{text}");
}

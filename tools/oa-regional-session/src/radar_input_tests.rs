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

/// A one-record CAT034 block of site `sac`/`sic`: message type `msg`, time of day `time_ns`.
fn marker(sac: u8, sic: u8, time_ns: i64, msg: u8) -> Vec<u8> {
    let ms = u32::try_from(time_ns.div_euclid(1_000_000).rem_euclid(86_400_000)).unwrap();
    let rec = oa_asterix::cat034::Cat034 {
        source: SourceId { sac, sic },
        message_type: msg,
        time_of_day: Some(oa_asterix::ms_to_time128(ms) % (86_400 * 128)),
        sector: Some(0),
        ..Default::default()
    };
    encode_block(&Block::Cat034(vec![rec])).unwrap()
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

// REQ: OA-REG-018, OA-REG-065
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

// REQ: OA-REG-018, OA-REG-065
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

// Derivation: a table with the `kind` header has eleven fields a row; the word `mssr` in any
// case, with blanks around it, is an MSSR; every other word, an empty field and a table with the
// ten-column header are the kind the 40 NM limit applies to. A row with the wrong number of
// fields for its table's header is refused, and each row is refused as before.
// REQ: OA-CA-089
#[test]
fn the_site_tables_kind_column_names_an_mssr_and_every_other_text_keeps_the_40_nm_limit() {
    let kinds = |rows: &[&str]| {
        let mut text = format!("{SITES_HEADER_KIND}\n");
        for r in rows {
            text.push_str(r);
            text.push('\n');
        }
        parse_sites(text.as_bytes())
    };
    let kinded = kinds(&[
        "1\t0\tA\t41\t-88\t30\t12\t200\t0\t0\tmssr",
        "1\t1\tB\t41\t-88\t30\t12\t200\t0\t0\tMSSR",
        "1\t2\tC\t41\t-88\t30\t12\t200\t0\t0\t mSsR ",
        "1\t3\tD\t41\t-88\t30\t12\t200\t0\t0\tasr",
        "1\t4\tE\t41\t-88\t30\t12\t200\t0\t0\t",
        "1\t5\tF\t41\t-88\t30\t12\t200\t0\t0\tmssr2",
        "1\t6\tG\t41\t-88\t30\t12\t200\t0\t0\tmonopulse",
    ])
    .unwrap();
    let got: Vec<RadarKind> = kinded.rows().iter().map(|r| r.kind).collect();
    use RadarKind::{Mssr, Other};
    assert_eq!(got, [Mssr, Mssr, Mssr, Other, Other, Other, Other]);
    // The ten-column table has no kind at all.
    assert!(sites().rows().iter().all(|r| r.kind == Other));
    assert_eq!(RadarKind::default(), Other);
    // Fields must match the header: ten under the kind header, eleven under the old one.
    let err = |r: Result<RadarSites, RadarInputError>| r.map(|_| ()).unwrap_err();
    assert!(matches!(
        err(kinds(&["1\t0\tA\t41\t-88\t30\t12\t200\t0\t0"])),
        RadarInputError::BadSites { line: 2, .. }
    ));
    assert!(matches!(
        err(parse_sites(
            sites_text(&["1\t0\tA\t41\t-88\t30\t12\t200\t0\t0\tmssr"]).as_bytes()
        )),
        RadarInputError::BadSites { line: 2, .. }
    ));
    assert!(matches!(
        err(kinds(&["1\t0\tA\t41\t-88\t30\t12\t200\t0\t0\tmssr\textra"])),
        RadarInputError::BadSites { line: 2, .. }
    ));
    // The kind reaches the mode as its range limit.
    let mut mode = crate::separation_mode::SeparationMode::new(
        &crate::surveillance::regional_ca_config(
            crate::surveillance::DEFAULT_SURVEILLANCE_PROFILE,
            None,
        ),
        4,
    );
    mode.set_sites(&kinded);
    assert!(mode.has_sites());
    // Each radar's limit, in table order: 60 NM for the three named MSSR, 40 NM for the rest.
    let nm = 1852.0;
    assert_eq!(
        mode.range_limits(),
        [60.0, 60.0, 60.0, 40.0, 40.0, 40.0, 40.0].map(|n| n * nm)
    );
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

// REQ: OA-REG-021, OA-REG-065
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
    // A malformed radar row is set aside by line and kind (see the set-aside tests); a receipt
    // regression and a sealed timestamp still stop the split.
    let early = serialize_row(&row(T0 - 1, 1, 0, block(1, 0, T0, 2000, None)));
    assert_eq!(
        err(recording(&table, &good, &[r1.clone(), early]), &table),
        RadarInputError::ReceiptRegression { line: 4 }
    );
    // Equal receipts are in order.
    assert!(split(&recording(&table, &good, &[r1.clone(), r1]), loader(&table)).is_ok());
}

// REQ: OA-REG-017, OA-REG-066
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
// REQ: OA-REG-007, OA-REG-067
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

// REQ: OA-REG-018
#[test]
fn frames_write_state_changes_minute_totals_and_frame_totals_and_the_trailer_accounts_for_all_rows()
{
    let table = sites_text(&[A, B, C]);
    let t = |s: i64| T0 + s * 1_000_000_000;
    let m = |at: i64, sac: u8, sic: u8| {
        serialize_row(&row(t(at), sac, sic, marker(sac, sic, t(at), 1)))
    };
    let plot = |at: i64, sac: u8, sic: u8| {
        serialize_row(&row(t(at), sac, sic, block(sac, sic, t(at), 2000, None)))
    };
    let rows = [
        m(1, 1, 0),
        m(2, 1, 1),
        plot(2, 1, 0),
        m(30, 1, 0),
        // A row for a SAC/SIC with no site, and one after the last frame.
        m(31, 9, 9),
        m(100, 2, 0),
    ];
    let side = split(
        &recording(&table, &sha_hex(table.as_bytes()), &rows),
        loader(&table),
    )
    .unwrap();
    let mut f = RadarFrames::new(&side);
    // T0 is 20 s into a minute, so frames at t(0)..t(30) share a minute and t(40) begins the next.
    for (seq, at) in [(1, 0), (2, 2), (3, 20), (4, 30), (5, 40)] {
        f.publish_frame(seq, t(at)).unwrap();
    }
    let text = f.finish();
    let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(lines[0].join("\t"), FRAMES_HEADER);
    let of = |kind: &str| -> Vec<&Vec<&str>> { lines.iter().filter(|l| l[0] == kind).collect() };
    // Column headers for the four kinds, then the body.
    assert_eq!(lines[1][0], "#F");
    assert_eq!(lines[1].len(), 13);
    assert_eq!(lines[3].len(), 5 + 16);
    assert_eq!(
        lines[5],
        [
            "#D",
            "sequence",
            "receipt_ns",
            "reports_dropped",
            "unrecorded"
        ]
    );
    // State lines: 1/0 and 1/1 become UP at frame 2; 1/1 becomes LOST at frame 3 with 3 whole
    // missed scans (18 s of a 4.8 s period). Nothing else changes: no line for 1/0 afterwards.
    let states = of("S");
    assert_eq!(states.len(), 3, "{text}");
    assert_eq!(
        states[0][1..],
        [
            "2",
            &t(2).to_string(),
            "1",
            "0",
            "UP",
            &t(1).to_string(),
            "0"
        ]
    );
    assert_eq!(
        states[1][1..],
        [
            "2",
            &t(2).to_string(),
            "1",
            "1",
            "UP",
            &t(2).to_string(),
            "0"
        ]
    );
    assert_eq!(
        states[2][1..],
        [
            "3",
            &t(20).to_string(),
            "1",
            "1",
            "LOST",
            &t(2).to_string(),
            "3"
        ]
    );
    // Minute totals: written at the first frame (when no sensor was seen yet, so no line) and at
    // the first frame of the next minute, frame 5, one line per seen sensor.
    let minutes = of("M");
    assert_eq!(minutes.len(), 2, "{text}");
    assert!(minutes.iter().all(|l| l[1] == "5"));
    // 1/0: 3 rows, 1 plot, 2 markers.
    assert_eq!(minutes[0][3..9], ["1", "0", "3", "1", "2", "0"]);
    // Frame totals, one per frame: frame 1 sees no sensor.
    let frames = of("F");
    assert_eq!(frames.len(), 5);
    assert_eq!(
        frames[0][3..],
        ["0", "0", "0", "0", "0", "0", "0", "0", "0", "0"]
    );
    // Frame 2: two seen, both up, 3 rows, 1 plot, 2 markers.
    assert_eq!(
        frames[1][3..],
        ["2", "2", "0", "0", "3", "1", "2", "0", "0", "0"]
    );
    // Frame 3: 1/1 is lost.
    assert_eq!(frames[2][3..7], ["2", "1", "0", "1"]);
    // Final totals for the three sensors, then the trailer: 5 frames, 6 rows, 1 after the last
    // frame, 1 unknown sensor; that last row makes the third sensor seen.
    assert_eq!(of("T").len(), 3);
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

// REQ: OA-REG-008, OA-REG-065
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

/// The `S` lines of a frame table as (sequence, sac/sic text, state).
fn state_lines(text: &str) -> Vec<(String, String, String)> {
    text.lines()
        .filter(|l| l.starts_with("S\t"))
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (
                f[1].to_owned(),
                format!("{}/{}", f[3], f[4]),
                f[5].to_owned(),
            )
        })
        .collect()
}

fn frames_of(table: &str, rows: &[String]) -> RadarSide {
    split(
        &recording(table, &sha_hex(table.as_bytes()), rows),
        loader(table),
    )
    .unwrap()
}

// REQ: OA-REG-018, OA-REG-067
#[test]
fn a_site_with_no_plots_and_regular_markers_stays_up_for_an_hour() {
    let table = sites_text(&[A]);
    let s = |n: i64| T0 + n * 1_000_000_000;
    // One revolution every 12 s for an hour and a little more, no plot at all.
    let rows: Vec<String> = (0..=300)
        .map(|k| serialize_row(&row(s(12 * k), 1, 0, marker(1, 0, s(12 * k), 1))))
        .collect();
    let side = frames_of(&table, &rows);
    let mut f = RadarFrames::new(&side);
    for (i, at) in (0..=3600).step_by(10).enumerate() {
        f.publish_frame(i as u64 + 1, s(at)).unwrap();
    }
    assert_eq!((f.counts()[0].markers, f.counts()[0].plots), (301, 0));
    let text = f.finish();
    // Up at the first marker and never any other state: one state line in the whole hour.
    assert_eq!(
        state_lines(&text),
        [("1".to_owned(), "1/0".to_owned(), "UP".to_owned())]
    );
    assert!(!text.contains("LOST") && !text.contains("DEGRADED"));
}

// REQ: OA-REG-018, OA-REG-067
#[test]
fn a_sensor_is_lost_when_its_markers_stop_and_up_again_when_they_resume() {
    let table = sites_text(&[A]);
    let s = |n: i64| T0 + n * 1_000_000_000;
    let at = |k: i64| serialize_row(&row(s(k), 1, 0, marker(1, 0, s(k), 1)));
    let rows = [at(0), at(12), at(24), at(100)];
    let side = frames_of(&table, &rows);
    let mut f = RadarFrames::new(&side);
    // Exactly three periods (36 s) after the last marker (24 s) is still up; one nanosecond more
    // is lost; the marker at 100 s brings it back.
    f.publish_frame(1, s(24)).unwrap();
    f.publish_frame(2, s(60)).unwrap();
    f.publish_frame(3, s(60) + 1).unwrap();
    f.publish_frame(4, s(99)).unwrap();
    f.publish_frame(5, s(100)).unwrap();
    let text = f.finish();
    let want = |q: &str, st: &str| (q.to_owned(), "1/0".to_owned(), st.to_owned());
    assert_eq!(
        state_lines(&text),
        [want("1", "UP"), want("3", "LOST"), want("5", "UP")]
    );
    // The lost line says 3 whole missed scans and names the last marker.
    let lost = text.lines().find(|l| l.contains("\tLOST\t")).unwrap();
    assert!(lost.ends_with(&format!("\t{}\t3", s(24))), "{lost}");
}

// REQ: OA-REG-018, OA-REG-067
#[test]
fn markers_with_every_plot_refused_make_the_sensor_degraded_until_plots_are_good_again() {
    let table = sites_text(&[A]);
    let s = |n: i64| T0 + n * 1_000_000_000;
    let mark = |k: i64| serialize_row(&row(s(k), 1, 0, marker(1, 0, s(k), 1)));
    let good = |k: i64| serialize_row(&row(s(k), 1, 0, block(1, 0, s(k), 2000, None)));
    let bad = |k: i64| serialize_row(&row(s(k), 1, 0, vec![48, 0, 9, 1, 2, 3]));
    // Window 0 is 0 to 120 s (ten 12 s periods) and window 1 is 120 to 240 s.
    let mut rows: Vec<String> = Vec::new();
    for k in 0..30 {
        rows.push(mark(12 * k));
        if k < 10 {
            rows.push(bad(12 * k + 1));
            rows.push(bad(12 * k + 2));
        } else if k < 20 {
            rows.push(good(12 * k + 1));
            rows.push(good(12 * k + 2));
        }
    }
    let side = frames_of(&table, &rows);
    let mut f = RadarFrames::new(&side);
    for (i, at) in [10, 100, 125, 200, 245, 300].into_iter().enumerate() {
        f.publish_frame(i as u64 + 1, s(at)).unwrap();
    }
    let text = f.finish();
    let want = |q: &str, st: &str| (q.to_owned(), "1/0".to_owned(), st.to_owned());
    // Up while window 0 is open; degraded once it closes with 20 of 20 plot rows refused (frame 3
    // at 125 s); up again when window 1, all good, closes (frame 5 at 245 s).
    assert_eq!(
        state_lines(&text),
        [want("1", "UP"), want("3", "DEGRADED"), want("5", "UP")]
    );
    // The plots still count as they were: 20 refused as malformed, 20 admitted.
    let c = text.lines().find(|l| l.starts_with("T\t")).unwrap();
    let f: Vec<&str> = c.split('\t').collect();
    assert_eq!((f[5], f[6], f[7]), ("70", "20", "30"), "{c}");
}

// REQ: OA-REG-018
#[test]
fn the_degraded_threshold_is_exact_and_a_thin_window_is_not_judged() {
    assert_eq!(
        (
            DEGRADED_MIN_PLOTS,
            DEGRADED_REFUSED_PERCENT,
            DEGRADED_WINDOW_SCANS
        ),
        (10, 50, 10)
    );
    // Exactly half refused is not degraded; one more is. Nine plot rows are too few to judge.
    assert!(!window_degraded(10, 5));
    assert!(window_degraded(10, 6));
    assert!(window_degraded(10, 10));
    assert!(!window_degraded(9, 9));
    assert!(!window_degraded(0, 0));
    assert!(!window_degraded(100, 50));
    assert!(window_degraded(100, 51));
}

// REQ: OA-REG-017
#[test]
fn service_messages_are_counted_by_type_and_each_bad_one_by_its_reason() {
    let s = sites();
    let t = T0 + 60_000_000_000;
    let mut c = SensorCounts::default();
    let rec = |f: fn(&mut oa_asterix::cat034::Cat034)| {
        let mut r = oa_asterix::cat034::Cat034 {
            source: SourceId { sac: 1, sic: 0 },
            message_type: 1,
            time_of_day: Some(
                oa_asterix::ms_to_time128(u32::try_from((t / 1_000_000) % 86_400_000).unwrap())
                    % (86_400 * 128),
            ),
            ..Default::default()
        };
        f(&mut r);
        r
    };
    let one = |r: oa_asterix::cat034::Cat034| encode_block(&Block::Cat034(vec![r])).unwrap();
    let go = |b: Vec<u8>, c: &mut SensorCounts| admit_row(&s, &row(t, 1, 0, b), c);
    assert!(go(one(rec(|_| {})), &mut c));
    assert!(go(one(rec(|r| r.message_type = 2)), &mut c));
    assert!(go(one(rec(|r| r.message_type = 2)), &mut c));
    assert!(go(one(rec(|r| r.message_type = 7)), &mut c));
    assert_eq!(
        (c.markers, c.sector_crossings, c.service_other, c.plots),
        (1, 2, 1, 0)
    );
    // Refused: another site's record, no time of day, an hour away, two records and a block with
    // a trailing octet (neither is one record), and a block with no record (malformed).
    assert!(!go(one(rec(|r| r.source.sic = 1)), &mut c));
    assert!(!go(one(rec(|r| r.time_of_day = None)), &mut c));
    assert!(!go(
        one(rec(
            |r| r.time_of_day = r.time_of_day.map(|x| (x + 3600 * 128) % (86_400 * 128))
        )),
        &mut c
    ));
    let two = encode_block(&Block::Cat034(vec![rec(|_| {}), rec(|_| {})])).unwrap();
    assert!(!go(two, &mut c));
    assert!(!go(vec![34, 0, 3], &mut c));
    let mut trailing = one(rec(|_| {}));
    trailing.push(0);
    assert!(!go(trailing, &mut c));
    assert_eq!(
        (
            c.source_mismatch,
            c.missing_time,
            c.outside_window,
            c.not_one_record,
            c.malformed_blocks
        ),
        (1, 1, 1, 2, 1),
        "{c:?}"
    );
    // Every row is accepted or refused once.
    assert_eq!(c.rows, c.accepted() + c.refused());
    assert_eq!(c.refused(), 6);
}

// REQ: OA-REG-018
#[test]
fn frame_totals_count_every_service_type_across_sensors() {
    let table = sites_text(&[A, B]);
    let t = |s: i64| T0 + s * 1_000_000_000;
    let r =
        |at: i64, sic: u8, msg: u8| serialize_row(&row(t(at), 1, sic, marker(1, sic, t(at), msg)));
    let rows = [
        r(1, 0, 1),
        r(1, 0, 2),
        r(1, 0, 2),
        r(1, 1, 1),
        r(1, 1, 2),
        r(1, 1, 7),
        r(1, 1, 7),
        r(1, 1, 7),
    ];
    let side = frames_of(&table, &rows);
    let mut f = RadarFrames::new(&side);
    f.publish_frame(1, t(2)).unwrap();
    let text = f.finish();
    let line = text.lines().find(|l| l.starts_with("F\t")).unwrap();
    // seen 2, up 2, degraded 0, lost 0, rows 8, plots 0, markers 2, sector crossings 3, other 3.
    assert_eq!(
        line.split('\t').skip(3).collect::<Vec<_>>(),
        ["2", "2", "0", "0", "8", "0", "2", "3", "3", "0"]
    );
}

/// Three good radar rows, one second apart.
fn aside_good_rows() -> Vec<String> {
    (0..3)
        .map(|i| {
            serialize_row(&row(
                T0 + i * 1_000_000_000,
                1,
                0,
                block(1, 0, T0, 2000, None),
            ))
        })
        .collect()
}

fn aside_split(rows: &[String]) -> Result<RadarSide, RadarInputError> {
    let table = sites_text(&[A]);
    split(
        &recording(&table, &sha_hex(table.as_bytes()), rows),
        loader(&table),
    )
}

/// Every output of the side: its core text, rows and the totals of what the session reads.
fn aside_outputs(side: &RadarSide) -> (String, Vec<Option<RadarRow>>, String) {
    let rows = (0..side.rows.len()).map(|i| side.row(i)).collect();
    (side.core_text().to_owned(), rows, side.totals_tsv())
}

// A radar row that does not parse is set aside by line and kind, no text, and every other row,
// the core text and the totals are what the same file without it gives.
// REQ: OA-REG-072
#[test]
fn a_bad_radar_row_is_set_aside_by_line_and_every_output_is_alike() {
    use crate::input::InputError;
    let good = aside_good_rows();
    let clean = aside_split(&good).unwrap();
    assert!(clean.set_aside().rows.is_empty() && clean.set_aside().unlisted == 0);
    let faults = [
        ("RADAR\t1\t1\t0".to_owned(), InputError::RadarBadRow),
        ("RADAR\tx\t1\t0\taabbcc".to_owned(), InputError::RadarBadRow),
        (
            "RADAR\t1\t256\t0\taabbcc".to_owned(),
            InputError::RadarBadRow,
        ),
        ("RADAR\t1\t1\t0\tzzzzzz".to_owned(), InputError::RadarBadRow),
        (
            format!(
                "RADAR\t{}",
                "9".repeat(crate::input::MAX_EVENT_LINE_BYTES - 6)
            ),
            InputError::RadarBadRow,
        ),
        (
            format!(
                "RADAR\t{}",
                "9".repeat(crate::input::MAX_EVENT_LINE_BYTES - 6 + 1)
            ),
            InputError::RadarRowTooLong,
        ),
    ];
    for (fault, kind) in &faults {
        // Before the first row (line 3), in the middle (line 5) and after the last (line 6).
        for at in [0usize, 2, 3] {
            let mut rows = good.clone();
            rows.insert(at, fault.clone());
            let side = aside_split(&rows).unwrap();
            let line = (at + 3) as u64;
            assert_eq!(side.set_aside().unlisted, 0);
            assert_eq!(
                side.set_aside().rows,
                vec![(crate::runtime::RejectedRow { line, kind: *kind }, 0)]
            );
            assert_eq!(aside_outputs(&side), aside_outputs(&clean));
        }
    }
}

// The listed bound is 128 rows: 127 and 128 are all listed, 129 lists 128 and counts one.
// REQ: OA-REG-072
#[test]
fn set_aside_radar_rows_stop_listing_at_the_bound_and_are_counted_beyond_it() {
    let good = aside_good_rows();
    let clean = aside_outputs(&aside_split(&good).unwrap());
    let bound = crate::runtime::MAX_REJECTED_ROWS;
    for bad in [bound - 1, bound, bound + 1, bound + 2] {
        let mut rows = vec![good[0].clone()];
        rows.extend((0..bad).map(|_| "RADAR\tbad".to_owned()));
        rows.extend_from_slice(&good[1..]);
        let side = aside_split(&rows).unwrap();
        let lines: Vec<u64> = side.set_aside().rows.iter().map(|(r, _)| r.line).collect();
        assert_eq!(lines, (4..4 + bad.min(bound) as u64).collect::<Vec<_>>());
        assert_eq!(side.set_aside().unlisted, (bad - bad.min(bound)) as u64);
        assert_eq!(aside_outputs(&side), clean);
    }
}

// The header, a receipt regression and a sealed time still stop the split.
// REQ: OA-REG-072
#[test]
fn a_bad_radar_header_or_order_still_stops_after_a_row_is_set_aside() {
    let mut good = aside_good_rows();
    good.insert(1, "RADAR\tbad".to_owned());
    good.swap(0, 2);
    assert_eq!(
        aside_split(&good).unwrap_err(),
        RadarInputError::ReceiptRegression { line: 5 }
    );
    let table = sites_text(&[A]);
    let text = recording(&table, &sha_hex(table.as_bytes()), &aside_good_rows())
        .replacen("OA-RS\t2", "OA-RS\t3", 1);
    assert_eq!(
        split(&text, loader(&table)).unwrap_err(),
        RadarInputError::BadHeader
    );
}

/// A one-record plot block of site `sac`/`sic` at `time_ns` that carries aircraft address `address`.
fn addressed(sac: u8, sic: u8, time_ns: i64, address: u32) -> Vec<u8> {
    let ms = u32::try_from(time_ns.div_euclid(1_000_000).rem_euclid(86_400_000)).unwrap();
    let rec = Cat048 {
        source: SourceId { sac, sic },
        time_of_day: Some(oa_asterix::ms_to_time128(ms) % (86_400 * 128)),
        descriptor: Some(Trd048 {
            typ: 2,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar {
            rho: 2000,
            theta: 1000,
        }),
        address: Some(address),
        ..Cat048::default()
    };
    encode_block(&Block::Cat048(vec![rec])).unwrap()
}

// Derivation: a radar of 4.8 s. A plot received 3.8 s after its time, a scan less a second, is in
// time; one received a millisecond later than that is late.
// REQ: OA-CA-092
#[test]
fn a_plot_is_marked_late_by_its_own_rows_receipt() {
    let table = sites_text(&[B]);
    let ms = |n: i64| T0 + n * 1_000_000;
    let plot = |receipt: i64, address: u32| {
        serialize_row(&row(ms(receipt), 1, 1, addressed(1, 1, ms(0), address)))
    };
    let side = frames_of(&table, &[plot(3_800, 1), plot(3_801, 2)]);
    let mut f = RadarFrames::with_capacity(&side, 4);
    f.admit(ms(5_000));
    let late: Vec<(u32, bool)> = f.reports().iter().map(|r| (r.address, r.late)).collect();
    assert_eq!(late, [(1, false), (2, true)]);
}

// REQ: OA-CA-070
#[test]
fn address_plots_are_held_in_the_room_given_old_ones_are_not_kept_and_the_drops_are_written() {
    let table = sites_text(&[A]);
    let s = |n: i64| T0 + n * 1_000_000_000;
    let plot =
        |n: i64, address: u32| serialize_row(&row(s(n), 1, 0, addressed(1, 0, s(n), address)));
    let rows = vec![
        // 100 s old at the frame: past two scans of 12 s, not kept, not a drop.
        plot(0, 9),
        plot(100, 1),
        plot(100, 2),
        plot(100, 3),
        plot(101, 4),
    ];
    let side = frames_of(&table, &rows);
    let mut f = RadarFrames::with_capacity(&side, 2);
    let room = f.fresh.capacity();
    assert!(room >= 2);
    f.admit(s(105));
    let kept: Vec<u32> = f.reports().iter().map(|r| r.address).collect();
    assert_eq!(kept, [1, 2][..room.min(2)].to_vec());
    // Room for `room` plots: the rest of the four fresh ones are counted, the stale one is not.
    assert_eq!(f.reports_dropped(), 4 - room as u64);
    assert_eq!(f.reports()[0].time_ns, s(100));
    // The buffer is emptied for the next frame and never grows.
    f.clear_reports();
    assert!(f.reports().is_empty());
    assert_eq!(f.fresh.capacity(), room);
    // Feeds: the site has had no marker yet.
    f.update_feeds(s(105));
    assert_eq!(f.feeds(), [SensorFeed::Unseen]);
    // The drops and the session's unrecorded count are one `D` line when either changes.
    f.note_unrecorded(5);
    f.publish_frame(1, s(105)).unwrap();
    f.publish_frame(2, s(106)).unwrap();
    f.note_unrecorded(6);
    f.publish_frame(3, s(107)).unwrap();
    let text = f.finish();
    let d: Vec<&str> = text.lines().filter(|l| l.starts_with("D\t")).collect();
    let dropped = 4 - room as u64;
    assert_eq!(
        d,
        [
            format!("D\t1\t{}\t{dropped}\t5", s(105)),
            format!("D\t3\t{}\t{dropped}\t6", s(107)),
        ]
    );
}

/// Gives the mode a frame's plots and applies each to a track that is where the plot is.
fn note_and_apply(
    m: &mut crate::separation_mode::SeparationMode,
    reports: &[RadarReport],
    feeds: &[SensorFeed],
    now_ns: i64,
) {
    m.note(reports, feeds, now_ns);
    m.apply_plots(|address, time_ns| {
        reports
            .iter()
            .find(|r| r.address == address && r.time_ns == time_ns)
            .map(|r| crate::separation_mode::TrackAt {
                lat_deg: f64::from(r.lat_e7) / 1.0e7,
                lon_deg: f64::from(r.lon_e7) / 1.0e7,
                alt: Some((f64::from(r.alt_ft), 625.0)),
            })
    });
}

// REQ: OA-CA-070
#[test]
fn a_run_started_late_holds_the_same_record_as_one_that_saw_every_frame() {
    let table = sites_text(&[A]);
    let s = |n: i64| T0 + n * 1_000_000_000;
    let mut rows = Vec::new();
    for n in (0..=120).step_by(6) {
        // A marker keeps the radar up; three aircraft are seen on alternate turns.
        rows.push(serialize_row(&row(s(n), 1, 0, marker(1, 0, s(n), 1))));
        for address in [1u32, 2, 3] {
            if (n / 6 + i64::from(address)) % 2 == 0 {
                rows.push(serialize_row(&row(
                    s(n),
                    1,
                    0,
                    addressed(1, 0, s(n), address),
                )));
            }
        }
    }
    let side = frames_of(&table, &rows);
    let mut cfg = crate::surveillance::regional_ca_config(
        crate::surveillance::DEFAULT_SURVEILLANCE_PROFILE,
        None,
    );
    // With no minimum below 5 NM the mode keeps no record.
    (cfg.development_settings, cfg.default_volume.h_m) = (false, oa_ca::THREE_NM_M);
    let mode = || {
        let mut m = crate::separation_mode::SeparationMode::new(&cfg, 8);
        m.set_sites(side.sites());
        m
    };
    // One that saw every frame.
    let (mut seen, mut f1) = (mode(), RadarFrames::with_capacity(&side, 8));
    for n in (0..=120).step_by(2) {
        f1.admit(s(n));
        f1.update_feeds(s(n));
        note_and_apply(&mut seen, f1.reports(), f1.feeds(), s(n));
        f1.clear_reports();
    }
    // One that began at 120 s with the rows already received.
    let (mut late, mut f2) = (mode(), RadarFrames::with_capacity(&side, 8));
    f2.admit(s(120));
    f2.update_feeds(s(120));
    note_and_apply(&mut late, f2.reports(), f2.feeds(), s(120));
    assert_eq!(late.snapshot(), seen.snapshot());
    assert!(!late.snapshot().is_empty());
    // The late one never held more than the room it was given.
    assert!(f2.reports().len() <= 8);
    assert_eq!(f2.reports_dropped(), 0);
}

// REQ: OA-CA-070
#[test]
fn a_plot_is_kept_up_to_exactly_two_scans_old() {
    let table = sites_text(&[A]);
    let s = |n: i64| T0 + n * 1_000_000_000;
    // The site turns every 12 s: 24 s is the longest age that still counts.
    let rows = vec![
        serialize_row(&row(s(76) - 1, 1, 0, addressed(1, 0, s(76) - 1, 1))),
        serialize_row(&row(s(76), 1, 0, addressed(1, 0, s(76), 2))),
        serialize_row(&row(s(100), 1, 0, addressed(1, 0, s(100), 3))),
    ];
    let side = frames_of(&table, &rows);
    let mut f = RadarFrames::with_capacity(&side, 8);
    f.admit(s(100));
    let kept: Vec<u32> = f.reports().iter().map(|r| r.address).collect();
    assert_eq!(kept, [2, 3]);
    assert_eq!(f.reports_dropped(), 0);
}

// ---- the source contract (OA-TRK-461 to OA-TRK-465, OA-TRK-469) ----

use oa_track::source_contract::{
    conform, Admission, Bound, Cases, ContractSource, FeedStep, SourceCounts, SourceFeed, Verdict,
    NO_SENSOR,
};

const SEC: i64 = 1_000_000_000;

/// A one-record CAT048 block with the parts left out or set as asked: time of day (`None` leaves
/// I048/140 out), range counts (`None` leaves I048/040 out), I048/020 TYP, flight level count.
fn custom(
    sac: u8,
    sic: u8,
    time_ns: Option<i64>,
    rho: Option<u16>,
    typ: Option<u8>,
    raw_fl: Option<i16>,
) -> Vec<u8> {
    let rec = Cat048 {
        source: SourceId { sac, sic },
        time_of_day: time_ns.map(|t| {
            let ms = u32::try_from(t.div_euclid(1_000_000).rem_euclid(86_400_000)).unwrap();
            oa_asterix::ms_to_time128(ms) % (86_400 * 128)
        }),
        descriptor: typ.map(|typ| Trd048 {
            typ,
            simulated: true,
            ..Trd048::default()
        }),
        polar: rho.map(|rho| Polar { rho, theta: 1000 }),
        flight_level: raw_fl.map(|raw| FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw,
        }),
        ..Cat048::default()
    };
    encode_block(&Block::Cat048(vec![rec])).unwrap()
}

/// The radar input as the contract drives it: each row is checked as the session checks it (one
/// at a time, by the one row decoder), and the counts and the feed state are those the frames
/// table keeps, read from a table built over the rows offered so far.
struct RadarSource {
    table: String,
    rows: Vec<RadarRow>,
}

impl RadarSource {
    fn new() -> Self {
        RadarSource {
            table: sites_text(&[A, B, C]),
            rows: Vec::new(),
        }
    }

    /// The frames over the rows so far, every row admitted, handed to `f`.
    fn frames<T>(&self, now_ns: i64, f: impl FnOnce(&RadarFrames) -> T) -> T {
        let lines: Vec<String> = self.rows.iter().map(serialize_row).collect();
        let side = frames_of(&self.table, &lines);
        let mut frames = RadarFrames::new(&side);
        frames.admit(now_ns);
        frames.update_feeds(now_ns);
        f(&frames)
    }
}

impl ContractSource for RadarSource {
    type Input = RadarRow;

    fn names(&self) -> &'static [&'static str] {
        RADAR_REFUSAL_NAMES
    }

    fn offer(&mut self, r: &RadarRow) -> Verdict {
        self.rows.push(r.clone());
        let sites = sites();
        let Some(sensor) = sites.sensor(r.sac, r.sic) else {
            return Verdict::Refused {
                sensor: NO_SENSOR,
                reason: 0,
            };
        };
        let sensor = u16::try_from(sensor).unwrap();
        let mut c = SensorCounts::default();
        if admit_row(&sites, r, &mut c) {
            // The time of applicability is the record's time of day, on the day nearest the
            // row's receipt.
            let tod = match oa_asterix::decode_block(&r.block).unwrap().0 {
                Block::Cat048(v) => v[0].time_of_day,
                Block::Cat034(v) => v[0].time_of_day,
                _ => None,
            }
            .unwrap();
            let window = SessionWindow::new(r.receipt_ns, RADAR_TIME_WINDOW_NS).unwrap();
            Verdict::Admitted(Admission {
                toa_ns: window.resolve(tod).unwrap(),
                sensor,
            })
        } else {
            let reason = c.refusals().iter().position(|&n| n > 0).unwrap();
            Verdict::Refused { sensor, reason }
        }
    }

    fn counts(&self) -> SourceCounts {
        self.frames(i64::MAX, |f| f.contract_counts())
    }

    fn feed(&self, sensor: u16, now_ns: i64) -> SourceFeed {
        self.frames(now_ns, |f| {
            f.feeds()
                .get(usize::from(sensor))
                .map_or(SourceFeed::Unseen, |&s| s.into())
        })
    }
}

fn adm(toa_ns: i64, sensor: u16) -> Admission {
    Admission { toa_ns, sensor }
}

const R_UNKNOWN: usize = 0;
const R_NO_POSITION: usize = 1;
const R_NO_TIME: usize = 2;
const R_OUT_OF_RANGE: usize = 3;
const R_OUTSIDE_WINDOW: usize = 4;
const R_MISMATCH: usize = 5;
const R_NOT_ONE: usize = 6;
const R_MALFORMED: usize = 7;
const R_OTHER_CATEGORY: usize = 8;

/// Rows of site 1/0 (sensor 0) at `T0 + 60 s`.
fn plot_row(t: i64, b: Vec<u8>) -> RadarRow {
    row(t, 1, 0, b)
}

fn contract_cases(random: Vec<RadarRow>) -> Cases<RadarRow> {
    let t = T0 + 60 * SEC;
    let plot = |time: Option<i64>, rho: Option<u16>, typ: Option<u8>, fl: Option<i16>| {
        plot_row(t, custom(1, 0, time, rho, typ, fl))
    };
    let two = {
        let b1 = block(1, 0, t, 2000, None);
        let mut v = vec![48u8, 0, 0];
        v.extend_from_slice(&b1[3..]);
        v.extend_from_slice(&b1[3..]);
        let len = u16::try_from(v.len()).unwrap();
        v[1..3].copy_from_slice(&len.to_be_bytes());
        v
    };
    let other = encode_block(&Block::Cat062(vec![oa_asterix::cat062::Cat062::default()])).unwrap();
    let ok = |time: i64, rho: u16| plot(Some(time), Some(rho), Some(2), None);
    Cases {
        exact: vec![
            (ok(t, 2000), adm(t, 0)),
            (
                row(t, 1, 1, block(1, 1, t - SEC, 2000, Some((0o1200, false)))),
                adm(t - SEC, 1),
            ),
            (row(t, 2, 0, marker(2, 0, t, 1)), adm(t, 2)),
            (row(t, 1, 0, marker(1, 0, t, 2)), adm(t, 0)),
            (row(t, 1, 0, marker(1, 0, t, 9)), adm(t, 0)),
        ],
        refusals: vec![
            (row(t, 1, 0, block(1, 9, t, 2000, None)), R_UNKNOWN),
            (plot(Some(t), None, Some(2), None), R_NO_POSITION),
            (plot(None, Some(2000), Some(2), None), R_NO_TIME),
            (ok(t, 69), R_OUT_OF_RANGE),
            (ok(t + 11 * SEC, 2000), R_OUTSIDE_WINDOW),
            (row(t, 1, 0, block(1, 1, t, 2000, None)), R_MISMATCH),
            (plot_row(t, two), R_NOT_ONE),
            (plot_row(t, vec![48, 0, 9, 1, 2, 3]), R_MALFORMED),
            (plot_row(t, other), R_OTHER_CATEGORY),
        ],
        random,
        bounds: vec![
            Bound {
                name: "range, 500 m",
                edge: ok(t, 70),
                edge_admits: adm(t, 0),
                past: ok(t, 69),
                past_refuses: R_OUT_OF_RANGE,
            },
            Bound {
                name: "window, ten seconds after the receipt",
                edge: ok(t + 10 * SEC, 2000),
                edge_admits: adm(t + 10 * SEC, 0),
                past: ok(t + 11 * SEC, 2000),
                past_refuses: R_OUTSIDE_WINDOW,
            },
            Bound {
                name: "window, ten seconds before the receipt",
                edge: ok(t - 10 * SEC, 2000),
                edge_admits: adm(t - 10 * SEC, 0),
                past: ok(t - 11 * SEC, 2000),
                past_refuses: R_OUTSIDE_WINDOW,
            },
            Bound {
                name: "altitude, 100,000 ft",
                edge: plot(Some(t), Some(2000), Some(2), Some(4000)),
                edge_admits: adm(t, 0),
                past: plot(Some(t), Some(2000), Some(2), Some(4001)),
                past_refuses: R_OUT_OF_RANGE,
            },
        ],
        feed: feed_script(),
    }
}

/// Sensor 0 (a 12 s radar): unseen, up on its first marker, lost 36 s and a moment after the last,
/// up on the next marker, degraded when a judged window of its plots was refused, up when a
/// later window was good.
fn feed_script() -> Vec<FeedStep<RadarRow>> {
    let at = |s: i64| T0 + s * SEC;
    let mark = |s: i64| row(at(s), 1, 0, marker(1, 0, at(s), 1));
    let bad = |s: i64| row(at(s), 1, 0, vec![48, 0, 9, 1, 2, 3]);
    let good = |s: i64| row(at(s), 1, 0, block(1, 0, at(s), 2000, None));
    let step = |offer: Vec<RadarRow>, now: i64, expect: SourceFeed| FeedStep {
        offer,
        now_ns: at(now),
        sensor: 0,
        expect,
    };
    // Windows are 120 s from the first row (0 s): window 0 is 0 to 120 s, window 1 is 120 to 240 s.
    let mut window0 = vec![mark(100), mark(112)];
    window0.extend((101..113).map(bad));
    let mut window1 = vec![mark(124), mark(136), mark(148)];
    window1.extend((125..137).map(good));
    window1.extend([mark(160), mark(172), mark(184), mark(196), mark(208)]);
    window1.extend([mark(220), mark(232), mark(244)]);
    // Rows are in the order of their receipts.
    window0.sort_by_key(|r| r.receipt_ns);
    window1.sort_by_key(|r| r.receipt_ns);
    vec![
        step(vec![], 0, SourceFeed::Unseen),
        step(vec![mark(0)], 1, SourceFeed::Up),
        step(vec![], 36, SourceFeed::Up),
        step(vec![], 37, SourceFeed::Lost),
        step(window0, 119, SourceFeed::Up),
        step(vec![], 125, SourceFeed::Degraded),
        step(window1, 245, SourceFeed::Up),
    ]
}

/// A small generator, so the random rows are the same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 24
    }
}

/// `n` rows in the order of their receipts, of every kind a feed can send: plots of the three
/// sites with the parts missing or out of bounds, markers and other service messages, rows that
/// name no site or another site than the block, malformed and foreign blocks.
fn random_rows(n: usize) -> Vec<RadarRow> {
    let mut g = Lcg(0x0048_0034);
    let mut at = T0 + 100 * SEC;
    let sites = [(1u8, 0u8), (1, 1), (2, 0), (9, 9)];
    (0..n)
        .map(|_| {
            at += (g.next() % 3) as i64 * SEC / 2;
            let (sac, sic) = sites[(g.next() % 4) as usize];
            let kind = g.next() % 14;
            let skew = (g.next() % 24) as i64 * SEC - 12 * SEC;
            let rho = (g.next() % 3000) as u16;
            let block = match kind {
                0 => marker(sac, sic, at + skew, 1),
                1 => marker(sac, sic, at + skew, 2),
                2 => marker(sac, sic, at + skew, (g.next() % 12) as u8 + 3),
                3 => custom(sac, sic, Some(at), None, Some(2), None),
                4 => custom(sac, sic, None, Some(rho), Some(2), None),
                5 => custom(sac, (sic + 1) % 2, Some(at), Some(rho), Some(2), None),
                6 => vec![48, 0, 9, 1, 2, 3],
                7 => {
                    let b = custom(sac, sic, Some(at), Some(rho), Some(1), None);
                    b[..b.len() - 1].to_vec()
                }
                8 => encode_block(&Block::Cat062(vec![oa_asterix::cat062::Cat062::default()]))
                    .unwrap(),
                9 => custom(sac, sic, Some(at + skew), Some(rho), Some(1), Some(1200)),
                _ => custom(
                    sac,
                    sic,
                    Some(at + skew / 2),
                    Some(rho),
                    Some((g.next() % 8) as u8),
                    Some((g.next() % 8192) as i16 - 4096),
                ),
            };
            row(at, sac, sic, block)
        })
        .collect()
}

// REQ: OA-TRK-461, OA-TRK-462, OA-TRK-464, OA-TRK-465
#[test]
fn the_session_radar_input_keeps_the_contract_with_its_feed_states() {
    conform(RadarSource::new, &contract_cases(random_rows(4_000))).unwrap();
}

// REQ: OA-TRK-462
#[test]
fn a_radar_input_that_loses_a_marker_from_its_feed_fails_the_contract() {
    // The same source with its feed rule changed to lose a sensor one period too soon.
    struct Early(RadarSource);
    impl ContractSource for Early {
        type Input = RadarRow;
        fn names(&self) -> &'static [&'static str] {
            RADAR_REFUSAL_NAMES
        }
        fn offer(&mut self, r: &RadarRow) -> Verdict {
            self.0.offer(r)
        }
        fn counts(&self) -> SourceCounts {
            self.0.counts()
        }
        fn feed(&self, sensor: u16, now_ns: i64) -> SourceFeed {
            self.0.feed(sensor, now_ns + 12 * SEC)
        }
    }
    let err = conform(|| Early(RadarSource::new()), &contract_cases(Vec::new())).unwrap_err();
    assert_eq!(err.check(), "feed", "{err:?}");
}

// REQ: OA-TRK-461
#[test]
fn a_row_naming_no_site_is_counted_under_no_sensor_and_the_totals_balance() {
    let mut s = RadarSource::new();
    let t = T0 + 5 * SEC;
    s.offer(&row(t, 9, 9, block(9, 9, t, 2000, None)));
    s.offer(&row(t, 1, 0, block(1, 0, t, 2000, None)));
    let c = s.counts();
    assert!(c.balanced());
    assert_eq!(c.refused_named(NO_SENSOR, "unknown_source"), 1);
    assert_eq!(c.sensor(0).unwrap().admitted, 1);
    assert_eq!(c.totals(), (2, 1, 1));
}

// REQ: OA-TRK-469
#[test]
fn primary_only_plots_are_counted_per_sensor_and_stay_inside_the_plot_count() {
    let s = sites();
    let t = T0 + 60 * SEC;
    let mut a = SensorCounts::default();
    let mut b = SensorCounts::default();
    let plot = |sac, sic, typ| {
        row(
            t,
            sac,
            sic,
            custom(sac, sic, Some(t), Some(2000), Some(typ), None),
        )
    };
    for (sac, sic, typ) in [(1, 0, 1), (1, 0, 1), (1, 0, 2), (1, 0, 5)] {
        assert!(admit_row(&s, &plot(sac, sic, typ), &mut a));
    }
    for (sac, sic, typ) in [(1, 1, 1), (1, 1, 3)] {
        assert!(admit_row(&s, &plot(sac, sic, typ), &mut b));
    }
    assert_eq!((a.plots, a.primary_only), (4, 2));
    assert_eq!((b.plots, b.primary_only), (2, 1));
    // The text columns are the ones they always were: the count is not among them.
    assert!(!COUNT_COLUMNS.contains("primary"));
    assert_eq!(
        COUNT_COLUMNS.split('\t').count(),
        count_fields(&a).split('\t').count()
    );
}

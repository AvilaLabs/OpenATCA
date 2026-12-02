#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::radar_input::{split, SITES_HEADER};
use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
use oa_asterix::{ms_to_time128, Block, Mode3a, SourceId};

/// 2023-11-14 22:13:20 UTC, a whole second.
const T0: i64 = 1_700_000_000_000_000_000;

fn sites_text() -> String {
    format!(
        "{SITES_HEADER}\n1\t0\t\t41.0\t-88.0\t30.0\t12\t200\t0\t0\n1\t1\tORD\t42.0\t-87.0\t30.0\t4.8\t60\t0\t0\n"
    )
}

fn rec(sac: u8, sic: u8, time_ns: i64, rho: u16) -> Cat048 {
    let ms = u32::try_from(time_ns.div_euclid(1_000_000).rem_euclid(86_400_000)).unwrap();
    Cat048 {
        source: SourceId { sac, sic },
        time_of_day: Some(ms_to_time128(ms)),
        descriptor: Some(Trd048 {
            typ: 2,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar { rho, theta: 4000 }),
        mode3a: Some(Mode3a {
            code: 0o1200,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw: 400,
        }),
        ..Cat048::default()
    }
}

fn file(blocks: Vec<Vec<Cat048>>) -> Vec<u8> {
    blocks
        .into_iter()
        .flat_map(|b| encode_block(&Block::Cat048(b)).unwrap())
        .collect()
}

fn base(rows: &[(i64, &str, &str)]) -> String {
    let mut s = String::from("OA-RS\t1\n");
    for (i, (t, source, kind)) in rows.iter().enumerate() {
        s.push_str(&format!(
            "v1\t{t}\t{t}\t{}\t{source}\t0\tABCDEF\tZAU1\t{kind}\n",
            i + 1
        ));
    }
    s
}

fn blocks_of(text: &str) -> Vec<(i64, u8, u8)> {
    split(text, |_| Ok(sites_text().into_bytes()))
        .map(|side| {
            (0..side.row_count() as usize)
                .map(|i| side.row(i).unwrap())
                .map(|r| (r.receipt_ns, r.sac, r.sic))
                .collect()
        })
        .unwrap()
}

// Derivation of the order: the ordinary rows are at T0+1 s (ADS-B), T0+2 s (flight) and T0+2 s
// (ADS-B). Radar plots are at T0+0.5 s, T0+1.5 s (1/1), T0+2 s (1/1, then 1/0 and a second 1/0,
// which is first in the file), and T0+3 s. At T0+2 s the ordinary rows come first, then the radar
// rows by SAC, SIC and file order: 1/0 (two, in file order), 1/1.
// REQ: OA-REG-013
#[test]
fn rows_merge_by_receipt_with_ordinary_rows_first_at_a_tie_and_one_record_per_block() {
    let s = |n: i64| T0 + n * 500_000_000; // half seconds
    let f0 = file(vec![
        vec![rec(1, 0, s(4), 2000), rec(1, 0, s(4), 2001)],
        vec![rec(1, 0, s(1), 2002), rec(1, 0, s(6), 2003)],
    ]);
    let f1 = file(vec![vec![rec(1, 1, s(4), 2004), rec(1, 1, s(3), 2005)]]);
    let b = base(&[
        (T0 + 1_000_000_000, "SURVEILLANCE", "GROUND"),
        (T0 + 2_000_000_000, "FLIGHT", "GROUND"),
        (T0 + 2_000_000_000, "SURVEILLANCE", "GROUND"),
    ]);
    let table = sites_text();
    let (text, report) =
        merge_recording(&b, "sites.tsv", table.as_bytes(), &[f0, f1], false).unwrap();
    let digest = oa_sha256::to_hex(&oa_sha256::sha256(table.as_bytes()));
    assert!(text.starts_with(&format!(
        "OA-RS\t2\nRADAR_SITES\t{digest}\tsites.tsv\nRADAR\t{}\t1\t0\t",
        s(1)
    )));
    let kinds: Vec<&str> = text
        .lines()
        .skip(2)
        .map(|l| l.split('\t').next().unwrap())
        .collect();
    // 0.5 s... in order: radar(1.0? no) -- radar at s(1)=0.5 s, ord 1 s, radar s(3)=1.5 s, ord 2 s
    // x2, radar at 2 s x3, radar 3 s.
    assert_eq!(
        kinds,
        ["RADAR", "v1", "RADAR", "v1", "v1", "RADAR", "RADAR", "RADAR", "RADAR"]
    );
    assert_eq!(
        blocks_of(&text),
        [
            (s(1), 1, 0),
            (s(3), 1, 1),
            (s(4), 1, 0),
            (s(4), 1, 0),
            (s(4), 1, 1),
            (s(6), 1, 0)
        ]
    );
    // The two 1/0 plots at the same instant stay in file order: ranges 2000 then 2001 counts.
    let side = split(&text, |_| Ok(table.clone().into_bytes())).unwrap();
    let rho = |i: usize| {
        let block = side.row(i).unwrap().block;
        let (b, _) = oa_asterix::decode_block(&block).unwrap();
        match b {
            Block::Cat048(r) => r[0].polar.unwrap().rho,
            _ => 0,
        }
    };
    assert_eq!((rho(2), rho(3), rho(4)), (2000, 2001, 2004));
    assert_eq!(side.core_text(), b);
    assert_eq!(
        (
            report.files,
            report.blocks,
            report.records,
            report.rows_written
        ),
        (2, 3, 6, 6)
    );
    assert_eq!(
        (report.base_rows_kept, report.base_rows_dropped_surveillance),
        (3, 0)
    );
    assert_eq!(report.output_bytes, text.len() as u64);
    assert_eq!(report.anchor_ns, T0 + 1_000_000_000);
    // The same inputs give the same bytes.
    let again = merge_recording(
        &b,
        "sites.tsv",
        table.as_bytes(),
        &[
            file(vec![
                vec![rec(1, 0, s(4), 2000), rec(1, 0, s(4), 2001)],
                vec![rec(1, 0, s(1), 2002), rec(1, 0, s(6), 2003)],
            ]),
            file(vec![vec![rec(1, 1, s(4), 2004), rec(1, 1, s(3), 2005)]]),
        ],
        false,
    )
    .unwrap();
    assert_eq!(again.0, text);
}

// REQ: OA-REG-013
#[test]
fn leaving_out_adsb_drops_every_surveillance_row_and_counts_them() {
    let b = base(&[
        (T0 + 1_000_000_000, "SURVEILLANCE", "GROUND"),
        (T0 + 2_000_000_000, "FLIGHT", "GROUND"),
        (T0 + 3_000_000_000, "SURVEILLANCE", "FEED\tDOWN\t1"),
        (T0 + 4_000_000_000, "ROUTE", "GROUND"),
    ]);
    let table = sites_text();
    let f = file(vec![vec![rec(1, 0, T0 + 2_500_000_000, 2000)]]);
    let (text, report) = merge_recording(&b, "sites.tsv", table.as_bytes(), &[f], true).unwrap();
    let kinds: Vec<&str> = text
        .lines()
        .skip(2)
        .map(|l| {
            if l.starts_with("RADAR\t") {
                "RADAR"
            } else {
                l.split('\t').nth(4).unwrap_or("?")
            }
        })
        .collect();
    assert_eq!(kinds, ["FLIGHT", "RADAR", "ROUTE"]);
    assert_eq!(
        (report.base_rows_kept, report.base_rows_dropped_surveillance),
        (2, 2)
    );
    // The anchor is the first ordinary row, kept or not.
    assert_eq!(report.anchor_ns, T0 + 1_000_000_000);
    let side = split(&text, |_| Ok(table.clone().into_bytes())).unwrap();
    assert_eq!(side.core_text().lines().count(), 3);
}

// REQ: OA-REG-033
#[test]
fn each_record_that_cannot_be_placed_is_counted_by_reason_and_not_written() {
    let table = sites_text();
    let anchor = T0; // a whole second of the day
    let b = base(&[(anchor, "FLIGHT", "GROUND")]);
    let mut no_pos = rec(1, 0, anchor, 2000);
    no_pos.polar = None;
    let mut no_time = rec(1, 0, anchor, 2000);
    no_time.time_of_day = None;
    // The recording's date is the day nearest the anchor: a time of day 12 h from it is outside
    // the 12 h - 1 ns window, 12 h less one count (7.8125 ms) inside.
    let half_day = 12 * 3_600_000_000_000;
    let f = file(vec![vec![
        rec(1, 0, anchor, 2000),                        // placed
        rec(7, 7, anchor, 2000),                        // unknown SAC (no table at all)
        rec(1, 9, anchor, 2000),                        // unknown SIC in a known SAC
        no_pos,                                         // missing position
        no_time,                                        // missing time
        rec(1, 0, anchor, 69),                          // 499.8 m: out of range
        rec(1, 0, anchor, 70),                          // 506.4 m: placed
        rec(1, 0, anchor + half_day - 7_812_500, 2000), // 12 h less a count: placed
        rec(1, 0, anchor + half_day, 2000),             // 12 h: outside the window
    ]]);
    // A CAT021-only file's records are other-category.
    let (text, r) = merge_recording(&b, "sites.tsv", table.as_bytes(), &[f], false).unwrap();
    assert_eq!(r.records, 9);
    assert_eq!(r.rows_written, 3);
    assert_eq!(
        (
            r.unknown_source,
            r.missing_position,
            r.missing_time,
            r.out_of_range,
            r.outside_window
        ),
        (2, 1, 1, 1, 1)
    );
    assert_eq!(
        r.records,
        r.rows_written
            + r.unknown_source
            + r.missing_position
            + r.missing_time
            + r.out_of_range
            + r.outside_window
            + r.other_category_records
    );
    assert_eq!(blocks_of(&text).len(), 3);
    assert!(r.tsv("d", "sites.tsv").contains("rows_written\t3\n"));
    assert!(r.tsv("d", "sites.tsv").contains("\nbyte_cap\t805306368\n"));
}

// REQ: OA-REG-013
#[test]
fn a_merge_that_cannot_be_trusted_is_refused() {
    let table = sites_text();
    let b = base(&[(T0, "FLIGHT", "GROUND")]);
    let f = file(vec![vec![rec(1, 0, T0, 2000)]]);
    let go = |b: &str, name: &str, t: &[u8], f: Vec<u8>| {
        merge_recording(b, name, t, &[f], false)
            .map(|_| ())
            .unwrap_err()
    };
    assert!(go("OA-RS\t2\n", "sites.tsv", table.as_bytes(), f.clone()).contains("OA-RS<TAB>1"));
    assert!(go("", "sites.tsv", table.as_bytes(), f.clone()).contains("OA-RS<TAB>1"));
    assert!(go("OA-RS\t1\n", "sites.tsv", table.as_bytes(), f.clone()).contains("no rows"));
    assert!(go(&b, "../sites.tsv", table.as_bytes(), f.clone()).contains("plain file name"));
    assert!(go(&b, "sites.tsv", b"nope", f.clone()).contains("line 1"));
    assert!(go(&b, "sites.tsv", table.as_bytes(), vec![48, 0, 9, 1, 2, 3]).contains("file 1"));
    assert!(go("OA-RS\t1\nv1\tx\n", "sites.tsv", table.as_bytes(), f).contains("no receipt time"));
    // No files is a valid merge with no radar rows.
    let (text, r) = merge_recording(&b, "sites.tsv", table.as_bytes(), &[], false).unwrap();
    assert_eq!((r.files, r.rows_written), (0, 0));
    assert_eq!(text.lines().count(), 3);
}

// REQ: OA-REG-004
#[test]
fn other_categories_are_counted_and_the_merged_size_is_capped_exactly() {
    use oa_asterix::cat021::Cat021;
    use oa_asterix::cat062::Cat062;
    let table = sites_text();
    let mut f = file(vec![vec![rec(1, 0, T0 + 1_000_000_000, 2000)]]);
    f.extend(encode_block(&Block::Cat021(vec![Cat021::default(), Cat021::default()])).unwrap());
    f.extend(encode_block(&Block::Cat062(vec![Cat062::default(); 3])).unwrap());
    let b = base(&[(T0, "FLIGHT", "GROUND")]);
    let (text, report) =
        merge_recording(&b, "sites.tsv", table.as_bytes(), &[f.clone()], false).unwrap();
    assert_eq!(
        (report.blocks, report.records, report.rows_written),
        (3, 6, 1)
    );
    assert_eq!(report.other_category_records, 5);
    // A cap equal to the output passes; one byte under refuses with the size and the rows.
    let go = |cap: usize| merge_capped(&b, "sites.tsv", table.as_bytes(), &[f.clone()], false, cap);
    assert!(go(text.len()).is_ok());
    let e = go(text.len() - 1).unwrap_err();
    assert!(
        e.contains(&format!("{} bytes with 1 radar rows", text.len())),
        "{e}"
    );
}

fn marker(sac: u8, sic: u8, time_ns: i64, msg: u8) -> oa_asterix::cat034::Cat034 {
    let ms = u32::try_from(time_ns.div_euclid(1_000_000).rem_euclid(86_400_000)).unwrap();
    oa_asterix::cat034::Cat034 {
        source: SourceId { sac, sic },
        message_type: msg,
        time_of_day: Some(ms_to_time128(ms)),
        ..Default::default()
    }
}

// REQ: OA-REG-013
#[test]
fn north_markers_merge_with_plots_as_radar_rows_and_are_counted_apart() {
    let s = |n: i64| T0 + n * 500_000_000; // half seconds
    let mut f0 = Vec::new();
    f0.extend(encode_block(&Block::Cat034(vec![marker(1, 0, s(2), 1)])).unwrap());
    f0.extend(file(vec![vec![rec(1, 0, s(3), 2000)]]));
    f0.extend(encode_block(&Block::Cat034(vec![marker(1, 0, s(8), 1)])).unwrap());
    f0.extend(encode_block(&Block::Cat034(vec![marker(1, 0, s(5), 2)])).unwrap());
    // A marker from a site not in the table, one with no time of day.
    f0.extend(encode_block(&Block::Cat034(vec![marker(9, 9, s(4), 1)])).unwrap());
    let mut no_time = marker(1, 0, s(4), 1);
    no_time.time_of_day = None;
    f0.extend(encode_block(&Block::Cat034(vec![no_time])).unwrap());
    // A time of day past a day cannot be placed.
    let mut past_day = marker(1, 0, s(4), 1);
    past_day.time_of_day = Some(0xFF_FFFF);
    f0.extend(encode_block(&Block::Cat034(vec![past_day])).unwrap());
    let b = base(&[
        (T0 + 1_000_000_000, "FLIGHT", "GROUND"),
        (T0 + 3_000_000_000, "FLIGHT", "GROUND"),
    ]);
    let table = sites_text();
    let (text, report) = merge_recording(&b, "sites.tsv", table.as_bytes(), &[f0], false).unwrap();
    // Rows in receipt order: marker 1 s, plot 1.5 s, sector crossing 2.5 s, marker 4 s.
    let side = split(&text, |_| Ok(table.clone().into_bytes())).unwrap();
    let times: Vec<i64> = (0..side.row_count() as usize)
        .map(|i| side.row(i).unwrap().receipt_ns)
        .collect();
    assert_eq!(times, [s(2), s(3), s(5), s(8)]);
    let first_byte = |i: usize| side.row(i).unwrap().block[0];
    assert_eq!(
        [first_byte(0), first_byte(1), first_byte(2), first_byte(3)],
        [34, 48, 34, 34]
    );
    assert_eq!(side.core_text(), b);
    assert_eq!(
        (
            report.blocks,
            report.records,
            report.service_records,
            report.service_rows_written,
            report.rows_written
        ),
        (7, 7, 6, 3, 4)
    );
    assert_eq!(
        (
            report.unknown_source,
            report.missing_time,
            report.outside_window
        ),
        (1, 1, 1)
    );
    // The identity: every record read is a row or a counted refusal.
    assert_eq!(
        report.records,
        report.rows_written
            + report.unknown_source
            + report.missing_position
            + report.missing_time
            + report.out_of_range
            + report.outside_window
            + report.other_category_records
    );
    // And the report names both service counts.
    let tsv = report.tsv("x", "sites.tsv");
    assert!(
        tsv.contains("\nservice_records\t6\nservice_rows_written\t3\n"),
        "{tsv}"
    );
}

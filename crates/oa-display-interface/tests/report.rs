//! The presentation report: round trip over seeded random reports, every named refusal, and the
//! golden vectors of docs/interface/vectors/report/.
//! `OA_BLESS_VECTORS=1 cargo test -p oa-display-interface --test report` rewrites the vector files.
#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::Rng;
use oa_display_interface::*;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors/report")
}

fn bytes_of(r: &PresentationReport) -> Vec<u8> {
    let mut out = Vec::new();
    encode_report(r, &mut out).unwrap();
    out
}

fn encode(r: &PresentationReport) -> Result<(), ReportError> {
    encode_report(r, &mut Vec::new())
}

fn item(section: u8, class: u8, index: u16, outcome: u8, reason: u8) -> ReportItem {
    ReportItem {
        section,
        class,
        index,
        outcome,
        reason,
        ..ReportItem::default()
    }
}

fn random_report(seed: u64) -> PresentationReport {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut items = Vec::new();
    for section in [ITEM_ALERT, ITEM_STATUS] {
        let mut index = r.below(3) as u16;
        for _ in 0..r.below(40) {
            let presented = r.below(3) != 0;
            items.push(ReportItem {
                section,
                class: r.word() as u8,
                subject: r.word() as u8,
                index,
                key_a: r.word() as u32,
                key_b: r.word() as u32,
                outcome: if presented {
                    OUTCOME_PRESENTED
                } else {
                    OUTCOME_NOT_PRESENTED
                },
                reason: if presented {
                    REASON_NONE
                } else {
                    1 + r.below(REASONS as u64) as u8
                },
            });
            index += 1 + r.below(3) as u16;
        }
    }
    let mut report = PresentationReport {
        display_seq: r.word(),
        position: r.word() as u32,
        frame_digest: r.bytes(),
        visible_ns: r.word() as i64,
        items,
        rows_stated: r.below(2) == 0,
        rows: Vec::new(),
        text: None,
        aural: None,
        left_out: Vec::new(),
        strip_only: Vec::new(),
    };
    if report.rows_stated {
        report.rows = (0..r.below(30))
            .map(|_| ReportRow {
                list: 1 + r.below(2) as u8,
                index: r.word() as u16,
            })
            .collect();
        if r.below(3) == 0 {
            report.text = Some(ReportText {
                quick_tenths: r.word() as u16,
                other_tenths: r.word() as u16,
            });
            if r.below(2) == 0 {
                report.aural = Some(
                    (0..r.below(6))
                        .map(|k| ReportAural {
                            index: (k * 3 + r.below(3)) as u16,
                            outcome: 1 + r.below(2) as u8,
                        })
                        .collect(),
                );
            }
        }
    }
    report
}

// REQ: OA-DIF-013
#[test]
fn decode_of_encode_is_the_report_and_encode_of_decode_is_the_bytes() {
    for seed in 1..=3_000u64 {
        let report = random_report(seed);
        let bytes = bytes_of(&report);
        let rows = if report.rows_stated {
            2 + REPORT_ROW_LEN * report.rows.len()
        } else {
            0
        };
        assert_eq!(
            bytes.len(),
            REPORT_HEADER_LEN
                + REPORT_ITEM_LEN * report.items.len()
                + rows
                + report.text.map_or(0, |_| REPORT_TEXT_LEN)
                + report
                    .aural
                    .as_ref()
                    .map_or(0, |a| 2 + REPORT_AURAL_LEN * a.len())
        );
        assert_eq!(&bytes[..4], b"OAPR");
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize,
            bytes.len()
        );
        let back = decode_report(&bytes).unwrap();
        assert_eq!(back, report, "seed {seed}");
        assert_eq!(bytes_of(&back), bytes, "seed {seed}");
    }
}

fn good() -> PresentationReport {
    PresentationReport {
        display_seq: 7,
        position: 1,
        frame_digest: [0xD1; 32],
        visible_ns: 1_800_000_000_100_000_000,
        items: vec![
            ReportItem {
                key_a: 0xA1B2C3,
                key_b: 0xA1B2C4,
                ..item(
                    ITEM_ALERT,
                    NET_CONFLICT_ALERT,
                    0,
                    OUTCOME_PRESENTED,
                    REASON_NONE,
                )
            },
            item(ITEM_STATUS, STATUS_FEED, 0, OUTCOME_PRESENTED, REASON_NONE),
        ],
        rows_stated: false,
        rows: Vec::new(),
        text: None,
        aural: None,
        left_out: Vec::new(),
        strip_only: Vec::new(),
    }
}

/// `good_aural()` as a report of minor 4, which states what it had no room for. The form does not
/// ask that the report be full: that is the engine's rule and the kit's.
fn good_left_out() -> PresentationReport {
    let left = |section, class, count| ReportLeftOut {
        section,
        class,
        count,
    };
    PresentationReport {
        left_out: vec![
            left(ITEM_ALERT, NET_CONFLICT_ALERT, 70_000),
            left(ITEM_STATUS, STATUS_FEED, 2),
            left(LEFT_OUT_AURAL, NET_CONFLICT_ALERT, 1),
        ],
        ..good_aural()
    }
}

/// `good_left_out()` as a report of minor 5: its alert, at place 0, is named on the strip alone.
fn good_strip_only() -> PresentationReport {
    PresentationReport {
        strip_only: vec![0],
        ..good_left_out()
    }
}

/// `good_text()` as a report of minor 3, which states what it showed of two aural events.
fn good_aural() -> PresentationReport {
    PresentationReport {
        aural: Some(vec![
            ReportAural {
                index: 0,
                outcome: AURAL_SHOWN,
            },
            ReportAural {
                index: 2,
                outcome: AURAL_NOT_SHOWN,
            },
        ]),
        ..good_text()
    }
}

/// `good_rows()` as a report of minor 2, which states the smallest text drawn: 24.0 minutes for the
/// text read quickly and 16.8 for the rest.
fn good_text() -> PresentationReport {
    PresentationReport {
        text: Some(ReportText {
            quick_tenths: 240,
            other_tenths: 168,
        }),
        ..good_rows()
    }
}

/// `good()` as a report of minor 1, with the rows of a conflict list in the engine's order.
fn good_rows() -> PresentationReport {
    PresentationReport {
        rows_stated: true,
        rows: vec![
            ReportRow {
                list: ROW_LIST_CONFLICT,
                index: 0,
            },
            ReportRow {
                list: ROW_LIST_CONFLICT,
                index: 2,
            },
            ReportRow {
                list: ROW_LIST_TERRAIN,
                index: 5,
            },
        ],
        ..good()
    }
}

// REQ: OA-DIF-013
#[test]
fn a_malformed_report_is_refused_by_its_named_reason() {
    use ReportError as E;
    let bytes = bytes_of(&good());
    let with = |edit: &dyn Fn(&mut Vec<u8>)| {
        let mut b = bytes.clone();
        edit(&mut b);
        decode_report(&b)
    };
    assert_eq!(decode_report(&bytes[..10]), Err(E::TooShort));
    assert_eq!(decode_report(&bytes[..65]), Err(E::TooShort));
    assert_eq!(with(&|b| b[0] = b'X'), Err(E::BadMagic));
    assert_eq!(
        with(&|b| b[4] = 2),
        Err(E::VersionNotSupported { found: 2 })
    );
    assert_eq!(with(&|b| b[8] += 1), Err(E::LengthMismatch));
    assert_eq!(with(&|b| b.push(0)), Err(E::LengthMismatch));
    // A count of three over the bytes of two items.
    assert_eq!(with(&|b| b[64] = 3), Err(E::ItemsTruncated));
    // A count of one with the bytes of two: bytes after the items, in minor 0.
    assert_eq!(with(&|b| b[64] = 1), Err(E::TrailingBytes));
    assert_eq!(with(&|b| b[66] = 5), Err(E::BadSection { section: 5 }));
    assert_eq!(with(&|b| b[66 + 13] = 3), Err(E::BadOutcome { outcome: 3 }));
    assert_eq!(with(&|b| b[66 + 13] = 0), Err(E::BadOutcome { outcome: 0 }));
    // A presented item with a reason.
    assert_eq!(with(&|b| b[66 + 14] = 2), Err(E::BadReason { reason: 2 }));
    // A not presented item with no reason, and with a reason past the four.
    assert_eq!(
        with(&|b| b[66 + 13] = OUTCOME_NOT_PRESENTED),
        Err(E::BadReason { reason: 0 })
    );
    assert_eq!(
        with(&|b| {
            b[66 + 13] = OUTCOME_NOT_PRESENTED;
            b[66 + 14] = 5;
        }),
        Err(E::BadReason { reason: 5 })
    );
    // Two items at the same place, and in the wrong order.
    assert_eq!(with(&|b| b[66 + 15] = ITEM_ALERT), Err(E::ItemsOutOfOrder));
    assert_eq!(
        with(&|b| {
            b[66 + 3] = 1;
            b[66 + 15 + 3] = 0;
            b[66 + 15] = ITEM_ALERT;
        }),
        Err(E::ItemsOutOfOrder)
    );
    // The same refusals on writing.
    let mut swapped = good();
    swapped.items.swap(0, 1);
    assert_eq!(
        encode_report(&swapped, &mut Vec::new()),
        Err(E::ItemsOutOfOrder)
    );
    let mut many = good();
    many.items = (0..=REPORT_ITEMS_MAX as u16)
        .map(|i| item(ITEM_ALERT, 0, i, OUTCOME_PRESENTED, REASON_NONE))
        .collect();
    assert_eq!(
        encode_report(&many, &mut Vec::new()),
        Err(E::ItemsTruncated)
    );
    many.items.pop();
    assert!(encode_report(&many, &mut Vec::new()).is_ok());
}

// REQ: OA-DIF-013
#[test]
fn a_higher_minor_version_is_read_and_its_extra_bytes_are_skipped() {
    // Minor 6 holds the rows of minor 1, the text sizes of minor 2, the aural entries of minor 3,
    // what minor 4 left out and what minor 5 shows on the strip alone, then bytes this version does
    // not know.
    let mut b = bytes_of(&good_strip_only());
    b[6] = 6;
    b.extend_from_slice(&[0xEE; 5]);
    let len = b.len() as u32;
    b[8..12].copy_from_slice(&len.to_le_bytes());
    assert_eq!(decode_report(&b).unwrap(), good_strip_only());
    // The same extra bytes in a minor 5 report are refused, and in a minor 4, a minor 3, a minor 2, a
    // minor 1 and a minor 0 report.
    b[6] = 5;
    assert_eq!(decode_report(&b), Err(ReportError::TrailingBytes));
    b[6] = 4;
    assert_eq!(decode_report(&b), Err(ReportError::TrailingBytes));
    b[6] = 3;
    assert_eq!(decode_report(&b), Err(ReportError::TrailingBytes));
    let mut t = bytes_of(&good_text());
    t.extend_from_slice(&[0xEE; 5]);
    let len = t.len() as u32;
    t[8..12].copy_from_slice(&len.to_le_bytes());
    assert_eq!(decode_report(&t), Err(ReportError::TrailingBytes));
    let mut rows = bytes_of(&good_rows());
    rows.extend_from_slice(&[0xEE; 5]);
    let len = rows.len() as u32;
    rows[8..12].copy_from_slice(&len.to_le_bytes());
    assert_eq!(decode_report(&rows), Err(ReportError::TrailingBytes));
    let mut a = bytes_of(&good());
    a.extend_from_slice(&[0xEE; 5]);
    let len = a.len() as u32;
    a[8..12].copy_from_slice(&len.to_le_bytes());
    assert_eq!(decode_report(&a), Err(ReportError::TrailingBytes));
    // A report of minor 0 is read with no rows stated, and one of minor 1 with none is read as
    // stating that no list is shown.
    assert!(!decode_report(&bytes_of(&good())).unwrap().rows_stated);
    let mut none = good_rows();
    none.rows.clear();
    let back = decode_report(&bytes_of(&none)).unwrap();
    assert!(back.rows_stated && back.rows.is_empty());
}

// Derivation: a report of minor 2 is a report of minor 1 and four bytes, the smallest text of the
// two classes in tenths of an arc minute (240 and 168 here: 24.0 and 16.8 minutes), so the bytes
// after the rows are 0xF0 0x00 0xA8 0x00. A reader of minor 0 or 1 reads what it knows of it
// (the reports of those minors are read as before, and state no text).
// REQ: OA-DIF-030
#[test]
fn a_report_of_minor_2_states_the_smallest_text_and_minor_0_and_1_state_none() {
    use ReportError as E;
    let report = good_text();
    let bytes = bytes_of(&report);
    assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), REPORT_MINOR_TEXT);
    assert_eq!(&bytes[bytes.len() - 4..], &[0xF0, 0x00, 0xA8, 0x00]);
    assert_eq!(bytes.len(), bytes_of(&good_rows()).len() + REPORT_TEXT_LEN);
    assert_eq!(decode_report(&bytes).unwrap(), report);
    // The reports of minor 0 and 1 are read as before and state no text.
    assert_eq!(decode_report(&bytes_of(&good())).unwrap().text, None);
    assert_eq!(decode_report(&bytes_of(&good_rows())).unwrap().text, None);
    // Minor 2 with no room for the sizes: the rows end the bytes, or only part of the sizes follow.
    let rows_end = bytes.len() - REPORT_TEXT_LEN;
    for keep in [rows_end, rows_end + 1, rows_end + 3] {
        let mut short = bytes[..keep].to_vec();
        short[8..12].copy_from_slice(&(keep as u32).to_le_bytes());
        assert_eq!(decode_report(&short), Err(E::TextTruncated), "{keep}");
    }
    // A report that states text and not its rows is refused on writing, by the same reason.
    let mut no_rows = good();
    no_rows.text = good_text().text;
    assert_eq!(
        encode_report(&no_rows, &mut Vec::new()),
        Err(E::TextTruncated)
    );
    // The longest report: the most items and rows and the sizes, which is the limit.
    let mut longest = good_rows();
    longest.items = (0..REPORT_ITEMS_MAX as u16)
        .map(|i| item(ITEM_ALERT, 0, i, OUTCOME_PRESENTED, REASON_NONE))
        .collect();
    longest.rows = (0..REPORT_ROWS_MAX as u16)
        .map(|index| ReportRow {
            list: ROW_LIST_TERRAIN,
            index,
        })
        .collect();
    longest.text = good_text().text;
    longest.aural = Some(
        (0..REPORT_AURAL_MAX as u16)
            .map(|index| ReportAural {
                index,
                outcome: AURAL_SHOWN,
            })
            .collect(),
    );
    longest.left_out = [ITEM_ALERT, ITEM_STATUS, LEFT_OUT_AURAL]
        .into_iter()
        .flat_map(|section| (0..=u8::MAX).map(move |class| (section, class)))
        .map(|(section, class)| ReportLeftOut {
            section,
            class,
            count: u32::MAX,
        })
        .collect();
    longest.strip_only = (0..REPORT_ITEMS_MAX as u16).collect();
    let bytes = bytes_of(&longest);
    assert_eq!(bytes.len(), REPORT_MAX_LEN);
    assert_eq!(decode_report(&bytes).unwrap(), longest);
    // A class the display drew no text of is 0, and is read as it was written.
    let mut zero = good_text();
    zero.text = Some(ReportText::default());
    assert_eq!(decode_report(&bytes_of(&zero)).unwrap(), zero);
}

// REQ: OA-DIF-019
#[test]
fn the_rows_of_a_report_are_refused_by_their_named_reason() {
    use ReportError as E;
    let bytes = bytes_of(&good_rows());
    let at = REPORT_HEADER_LEN + 2 * REPORT_ITEM_LEN;
    let with = |edit: &dyn Fn(&mut Vec<u8>)| {
        let mut b = bytes.clone();
        edit(&mut b);
        decode_report(&b)
    };
    assert_eq!(decode_report(&bytes).unwrap(), good_rows());
    assert_eq!(bytes.len(), at + 2 + 3 * REPORT_ROW_LEN);
    // Minor 1 with no room for the count of rows.
    let mut short = bytes[..at].to_vec();
    short[8..12].copy_from_slice(&(at as u32).to_le_bytes());
    assert_eq!(decode_report(&short), Err(E::RowsTruncated));
    // A count of four over the bytes of three rows; a count of two leaves a row's bytes over.
    assert_eq!(with(&|b| b[at] = 4), Err(E::RowsTruncated));
    assert_eq!(with(&|b| b[at] = 2), Err(E::TrailingBytes));
    // A count over the limit.
    assert_eq!(
        with(&|b| b[at..at + 2].copy_from_slice(&u16::MAX.to_le_bytes())),
        Err(E::RowsTruncated)
    );
    // A list that is neither of the two.
    assert_eq!(with(&|b| b[at + 2] = 0), Err(E::BadRowList { list: 0 }));
    assert_eq!(with(&|b| b[at + 5] = 3), Err(E::BadRowList { list: 3 }));
    // The same refusals on writing.
    let mut bad = good_rows();
    bad.rows[1].list = 9;
    assert_eq!(
        encode_report(&bad, &mut Vec::new()),
        Err(E::BadRowList { list: 9 })
    );
    let mut unstated = good();
    unstated.rows = good_rows().rows;
    assert_eq!(
        encode_report(&unstated, &mut Vec::new()),
        Err(E::RowsTruncated)
    );
    let mut many = good_rows();
    many.rows = (0..=REPORT_ROWS_MAX as u16)
        .map(|index| ReportRow {
            list: ROW_LIST_TERRAIN,
            index,
        })
        .collect();
    assert_eq!(encode_report(&many, &mut Vec::new()), Err(E::RowsTruncated));
    many.rows.pop();
    let longest = bytes_of(&many);
    assert_eq!(
        longest.len(),
        REPORT_HEADER_LEN + 2 * REPORT_ITEM_LEN + 2 + REPORT_ROWS_MAX * REPORT_ROW_LEN
    );
    assert_eq!(decode_report(&longest).unwrap(), many);
}

// REQ: OA-DIF-013
#[test]
fn no_byte_string_makes_the_decoder_panic() {
    let mut r = Rng(99);
    let mut scratch = PresentationReport::default();
    let base = bytes_of(&random_report(5));
    for _ in 0..4_000 {
        let mut b = base.clone();
        for _ in 0..1 + r.below(4) {
            let at = r.below(b.len() as u64) as usize;
            b[at] = r.word() as u8;
        }
        if r.below(3) == 0 {
            b.truncate(r.below(b.len() as u64) as usize);
        }
        // Any answer is fine; the decoder returns one.
        let _ = decode_report_into(&b, &mut scratch);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_hex(path: &PathBuf) -> Vec<u8> {
    let text = std::fs::read_to_string(path).unwrap();
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    digits
        .chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

/// The vectors: name, what it holds, the report.
fn vectors() -> Vec<(&'static str, &'static str, PresentationReport)> {
    let mut reasons = good();
    reasons.display_seq = 8;
    reasons.items = vec![
        item(
            ITEM_ALERT,
            NET_CONFLICT_ALERT,
            0,
            OUTCOME_NOT_PRESENTED,
            REASON_LIST_FULL,
        ),
        item(
            ITEM_ALERT,
            NET_TERRAIN,
            1,
            OUTCOME_NOT_PRESENTED,
            REASON_OFF_AREA,
        ),
        item(
            ITEM_ALERT,
            NET_MODE_C_INTRUDER,
            2,
            OUTCOME_NOT_PRESENTED,
            REASON_NOT_DRAWN,
        ),
        item(
            ITEM_STATUS,
            STATUS_INHIBIT,
            0,
            OUTCOME_NOT_PRESENTED,
            REASON_HIDDEN_ALLOWED,
        ),
    ];
    let mut none = good();
    none.display_seq = 9;
    none.items.clear();
    let mut three = good();
    three.items.push(ReportItem {
        subject: 2,
        ..item(ITEM_STATUS, STATUS_NET, 1, OUTCOME_PRESENTED, REASON_NONE)
    });
    // The same report of minor 1, with the rows of the conflict list and the terrain list.
    let mut rows = good_rows();
    rows.display_seq = 10;
    // The same report of minor 2, which also states the smallest text drawn.
    let mut text = good_text();
    text.display_seq = 11;
    // The same report of minor 3, which also states what the display showed of two aural events.
    let mut aural = good_aural();
    aural.display_seq = 12;
    // The same report of minor 4, which also states what it had no room for.
    let mut left_out = good_left_out();
    left_out.display_seq = 13;
    // The same report of minor 5, which also states the alerts only a line of the strip shows.
    let mut strip_only = good_strip_only();
    strip_only.display_seq = 14;
    vec![
        (
            "strip_only_stated",
            "the report of left_out_stated as minor 5: the alert at place 0 is named on the strip and not shown at its aircraft, display sequence 14 (minor 5)",
            strip_only,
        ),
        (
            "left_out_stated",
            "the report of aural_stated as minor 4: 70,000 conflict alerts, two feed statuses and one sound of a conflict alert left out, display sequence 13 (minor 4)",
            left_out,
        ),
        (
            "aural_stated",
            "the report of text_stated as minor 3: two aural events, the one at place 0 shown and the one at place 2 not shown, display sequence 12 (minor 3)",
            aural,
        ),
        (
            "text_stated",
            "the report of rows_listed as minor 2: the smallest text drawn, 24.0 arc minutes for the text read quickly and 16.8 for the rest, display sequence 11 (minor 2)",
            text,
        ),
        (
            "rows_listed",
            "a conflict alert and a status presented, the rows of the conflict list (alerts 0 and 2) and the terrain list (alert 5), display sequence 10 (minor 1)",
            rows,
        ),
        (
            "all_presented",
            "a conflict alert and two statuses, each presented, display sequence 7",
            three,
        ),
        (
            "not_presented_reasons",
            "one required item for each of the four reasons, display sequence 8",
            reasons,
        ),
        (
            "no_items",
            "a frame with no required item, display sequence 9",
            none,
        ),
    ]
}

// REQ: OA-DIF-013
#[test]
fn the_golden_vectors_are_the_bytes_the_encoder_writes_and_decode_back() {
    let bless = std::env::var_os("OA_BLESS_VECTORS").is_some();
    for (vector, what, report) in vectors() {
        let bytes = bytes_of(&report);
        let hex_path = dir().join(format!("{vector}.hex"));
        let note_path = dir().join(format!("{vector}.txt"));
        if bless {
            std::fs::create_dir_all(dir()).unwrap();
            let lines: String = bytes.chunks(32).map(|c| hex(c) + "\n").collect();
            std::fs::write(&hex_path, lines).unwrap();
            std::fs::write(&note_path, format!("{what}\n{report:#?}\n")).unwrap();
        }
        let on_disk = read_hex(&hex_path);
        assert_eq!(on_disk, bytes, "{vector}");
        assert_eq!(decode_report(&on_disk).unwrap(), report, "{vector}");
    }
}

// REQ: OA-DIF-013
#[test]
fn the_refusal_vectors_are_refused_by_the_reason_their_names_give() {
    let bless = std::env::var_os("OA_BLESS_VECTORS").is_some();
    let base = bytes_of(&good());
    let mut bad_magic = base.clone();
    bad_magic[0] = b'X';
    let mut major_two = base.clone();
    major_two[4] = 2;
    let mut bad_reason = base.clone();
    bad_reason[66 + 14] = 2;
    let mut out_of_order = base.clone();
    out_of_order[66 + 15] = ITEM_ALERT;
    for (vector, bytes, reason) in [
        ("refused_bad_magic", bad_magic, "report_bad_magic"),
        (
            "refused_major_two",
            major_two,
            "report_version_not_supported",
        ),
        ("refused_bad_reason", bad_reason, "report_bad_reason"),
        (
            "refused_out_of_order",
            out_of_order,
            "report_items_out_of_order",
        ),
    ] {
        let hex_path = dir().join(format!("{vector}.hex"));
        if bless {
            std::fs::create_dir_all(dir()).unwrap();
            let lines: String = bytes.chunks(32).map(|c| hex(c) + "\n").collect();
            std::fs::write(&hex_path, lines).unwrap();
            std::fs::write(
                dir().join(format!("{vector}.txt")),
                format!("refused: {reason}\n"),
            )
            .unwrap();
        }
        let on_disk = read_hex(&hex_path);
        assert_eq!(on_disk, bytes, "{vector}");
        assert_eq!(decode_report(&on_disk).unwrap_err().reason(), reason);
        let note = std::fs::read_to_string(dir().join(format!("{vector}.txt"))).unwrap();
        assert_eq!(note.trim(), format!("refused: {reason}"));
    }
}

// Derivation: a report of minor 3 is a report of minor 2 and a u16 count with 3 bytes for each event
// (its place in the frame's aural section as a u16, then 1 shown or 2 not shown): two entries here,
// 0x0000 shown and 0x0002 not shown, so the bytes after the text are 02 00 00 00 01 02 00 02. A
// report of minor 2 states none, and refusals are named.
// REQ: OA-DIF-033
#[test]
fn a_report_of_minor_3_states_what_it_showed_of_each_aural_event() {
    use ReportError as E;
    let report = good_aural();
    let bytes = bytes_of(&report);
    assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), 3);
    assert_eq!(&bytes[bytes.len() - 8..], &[2, 0, 0, 0, 1, 2, 0, 2]);
    assert_eq!(decode_report(&bytes).unwrap(), report);
    assert_eq!(decode_report(&bytes_of(&good_text())).unwrap().aural, None);
    // A report that states entries and no text, an entry out of order or twice, and an outcome
    // that is neither, are refused by their reasons.
    let mut no_text = report.clone();
    no_text.text = None;
    assert_eq!(encode(&no_text), Err(E::AuralTruncated));
    let mut twice = report.clone();
    twice.aural.as_mut().unwrap()[1].index = 0;
    assert_eq!(encode(&twice), Err(E::AuralTruncated));
    let mut bad = report.clone();
    bad.aural.as_mut().unwrap()[0].outcome = 3;
    assert_eq!(encode(&bad), Err(E::BadAuralOutcome { outcome: 3 }));
    // A count the bytes cannot hold.
    let mut short = bytes.clone();
    let at = short.len() - 8;
    short[at..at + 2].copy_from_slice(&3u16.to_le_bytes());
    assert_eq!(decode_report(&short), Err(E::AuralTruncated));
    // A report of minor 3 with no room for its count.
    let mut cut = bytes_of(&good_text());
    cut[6] = 3;
    assert_eq!(decode_report(&cut), Err(E::AuralTruncated));
}

// Derivation: a report of minor 4 is a report of minor 3, a u16 count and 6 bytes for each entry: the
// section, the class and a u32 count (70,000 is 0x00011170). It is written only when something was
// left out, so a whole report keeps the bytes it had.
// REQ: OA-DIF-053
#[test]
fn a_report_of_minor_4_states_what_it_had_no_room_for() {
    use ReportError as E;
    let report = good_left_out();
    let bytes = bytes_of(&report);
    let at = bytes_of(&good_aural()).len();
    assert_eq!(bytes[6..8], [4, 0]);
    assert_eq!(
        bytes[at..],
        [3, 0, 3, 0, 0x70, 0x11, 1, 0, 4, 8, 2, 0, 0, 0, 11, 0, 1, 0, 0, 0]
    );
    assert_eq!(decode_report(&bytes).unwrap(), report);
    assert_eq!(bytes_of(&good_aural())[6..8], [3, 0]);
    assert_eq!(report.left_out_of(ITEM_ALERT), 70_000);
    // Cut anywhere, a section that is none of the three, a count of 0, and an entry out of order.
    for keep in at..bytes.len() {
        let mut short = bytes[..keep].to_vec();
        short[8..12].copy_from_slice(&(keep as u32).to_le_bytes());
        assert_eq!(decode_report(&short), Err(E::BadLeftOut), "{keep}");
    }
    for (place, value) in [(at + 2, 5), (at + 10, 0), (at + 14, 4)] {
        let mut b = bytes.clone();
        b[place] = value;
        assert_eq!(decode_report(&b), Err(E::BadLeftOut), "{place}");
    }
    // A report that does not state its aural entries cannot state what it left out.
    let mut no_aural = report.clone();
    no_aural.aural = None;
    assert_eq!(encode(&no_aural), Err(E::BadLeftOut));
    // Counted one at a time, the entries come in order.
    let mut counted = PresentationReport::default();
    for (section, class) in [(4, 8), (3, 1), (11, 1), (3, 1), (4, 8), (3, 0)] {
        counted.leave_out(section, class);
    }
    let of: Vec<_> = counted
        .left_out
        .iter()
        .map(|l| (l.section, l.class, l.count))
        .collect();
    assert_eq!(of, [(3, 0, 1), (3, 1, 2), (4, 8, 2), (11, 1, 1)]);
}

// Derivation: a report of minor 5 is a report of minor 4 (its count 0 when nothing was left out), a u16
// count and the u16 index of each alert the strip alone shows. An entry is the index of an alert the
// report has as presented; one of an alert not presented, of a status or of nothing, one twice or out
// of order, and entries without the aural entries are refused.
// REQ: OA-DIF-054
#[test]
fn a_report_of_minor_5_says_which_alerts_only_the_strip_shows() {
    use ReportError as E;
    let report = PresentationReport {
        items: vec![
            item(ITEM_ALERT, 3, 1, OUTCOME_PRESENTED, REASON_NONE),
            item(ITEM_ALERT, 3, 2, OUTCOME_NOT_PRESENTED, REASON_NOT_DRAWN),
            item(ITEM_ALERT, 4, 258, OUTCOME_PRESENTED, REASON_NONE),
            item(ITEM_STATUS, 8, 300, OUTCOME_PRESENTED, REASON_NONE),
        ],
        strip_only: vec![1, 258],
        ..good_aural()
    };
    let bytes = bytes_of(&report);
    assert_eq!(bytes[6..8], [5, 0]);
    assert_eq!(bytes[bytes.len() - 8..], [0, 0, 2, 0, 1, 0, 2, 1]);
    assert_eq!(decode_report(&bytes).unwrap(), report);
    for keep in bytes.len() - 6..bytes.len() {
        let mut short = bytes[..keep].to_vec();
        short[8..12].copy_from_slice(&(keep as u32).to_le_bytes());
        assert_eq!(decode_report(&short), Err(E::BadStripOnly), "{keep}");
    }
    for entries in [vec![2], vec![300], vec![7], vec![1, 1], vec![258, 1]] {
        let mut bad = report.clone();
        bad.strip_only = entries;
        assert_eq!(encode(&bad), Err(E::BadStripOnly), "{:?}", bad.strip_only);
    }
    let mut no_aural = report;
    no_aural.aural = None;
    assert_eq!(encode(&no_aural), Err(E::BadStripOnly));
}

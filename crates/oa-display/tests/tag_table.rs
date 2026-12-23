//! The tag table of the data block and what the display draws agree: each row's tag is drawn from
//! its bit or its own condition, and the state tags stand in the order `tags_text` writes them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::list::*;
use oa_display::project::{projection_new, Projection};
use oa_display::text::{text_new, text_str};
use oa_display::traffic::*;

const ORD: (i32, i32) = (419_786_000, -879_048_000);
const PLAIN: TrafficStyle = TrafficStyle {
    unknown_mark: false,
    ..DEFAULT_STYLE
};

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, 0).unwrap()
}

fn tags(flags: u16, age_s: u16, reacquired: bool, r95_unknown: bool) -> String {
    let mut b = text_new();
    tags_text(&mut b, flags, age_s, reacquired, r95_unknown);
    text_str(&b).to_string()
}

/// The texts drawn for one aircraft carrying `mark`.
fn drawn_with(mark: BlockAlertMark) -> Vec<String> {
    let mut set = targets_new(1).unwrap();
    let mut callsign = [0u8; 8];
    callsign[..4].copy_from_slice(b"AAL1");
    let target = Target {
        lat_e7: ORD.0,
        lon_e7: ORD.1,
        track_ddeg: NO_U16,
        gs_dkt: NO_U16,
        alt_ft: 35_000,
        addr: 1,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign,
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    };
    targets_push(&mut set, &target).unwrap();
    let mut l = list_new(traffic_caps(1, &PLAIN).unwrap()).unwrap();
    build_traffic_alerted(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &PLAIN,
        &[],
        &[mark],
    )
    .unwrap();
    (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            l.text[s..s + n].to_string()
        })
        .collect()
}

const NONE: BlockAlertMark = BlockAlertMark {
    address: 1,
    conflict: AlertState::None,
    terrain: AlertState::None,
    altitude: AlertState::None,
    route: AlertState::None,
    sua: AlertState::None,
    conflict_grade: 0,
};

// Derivation: a state tag with a bit is drawn alone, as its tag, when only that bit is set (the
// age of `OLD nn` follows its word); the two with another condition and the claims and the
// point-out tag are drawn from theirs; and every state tag set at once is written in the order of
// the table, which is the order of `tags_text`.
// REQ: OA-DSP-085
#[test]
fn each_state_tag_of_the_table_is_drawn_from_its_condition_and_in_the_table_order() {
    let mut order = Vec::new();
    for row in TAG_DOCS.iter().filter(|r| r.kind == "state") {
        let drawn = match row.tag {
            "R95?" => tags(0, 0, false, true),
            "REACQ" => tags(0, 0, true, false),
            _ => tags(row.bit, 30, false, false),
        };
        assert!(is_tag_line(&drawn), "{drawn:?} is a tag line");
        let word = row.tag.strip_suffix(" nn").unwrap_or(row.tag);
        if word == row.tag {
            assert_eq!(drawn, row.tag, "{}", row.tag);
        } else {
            assert_eq!(drawn, format!("{word} 30"), "{}", row.tag);
        }
        order.push(word.to_owned());
    }
    let all = TAG_DOCS
        .iter()
        .filter(|r| r.kind == "state")
        .fold(0, |acc, r| acc | r.bit);
    let together = tags(all, 30, true, true);
    let words: Vec<&str> = together.split(' ').filter(|w| *w != "30").collect();
    assert_eq!(words, order);
    // No two rows carry one bit, and the bits are the target flags the display knows.
    let mut bits: Vec<u16> = TAG_DOCS
        .iter()
        .filter(|r| r.bit != 0)
        .map(|r| r.bit)
        .collect();
    bits.sort_unstable();
    assert!(bits.windows(2).all(|w| w[0] != w[1]));
    assert!(bits.iter().all(|b| b.is_power_of_two()));
    // The identity claims and the point-out tag.
    let mut b = text_new();
    claim_tags_text(&mut b, CLAIM_ADDRESS);
    assert_eq!(text_str(&b), TAG_CLAIM_ADDRESS.tag);
    let mut b = text_new();
    claim_tags_text(&mut b, CLAIM_CALLSIGN);
    assert_eq!(text_str(&b), TAG_CLAIM_CALLSIGN.tag);
    let mut b = text_new();
    claim_tags_text(&mut b, MARK_POSITION_DOUBT);
    assert_eq!(text_str(&b), TAG_POSITION_DOUBT.tag);
    assert_eq!(
        (TAG_POSITION_DOUBT.kind, TAG_POSITION_DOUBT.bit),
        ("check", 0)
    );
    assert_eq!(TAG_DOCS.iter().filter(|r| r.kind == "check").count(), 1);
    // The increased separation tag is no part of a block's tags: it is written after the blocks are
    // placed, from the word here (OA-DSP-181).
    let mut b = text_new();
    claim_tags_text(&mut b, MARK_ISR);
    assert_eq!(text_str(&b), "");
    assert_eq!(ISR_TAG, TAG_ISR.tag);
    assert_eq!(
        (TAG_ISR.kind, TAG_ISR.bit, TAG_ISR.req),
        ("separation", 0, "OA-DSP-181")
    );
    assert_eq!(
        TAG_DOCS.iter().filter(|r| r.kind == "separation").count(),
        1
    );
    assert_eq!(POINT_OUT_TAG, TAG_POINT_OUT.tag);
    // A table of distinct words.
    let mut all_tags: Vec<&str> = TAG_DOCS.iter().map(|r| r.tag).collect();
    all_tags.sort_unstable();
    all_tags.dedup();
    assert_eq!(all_tags.len(), TAG_DOCS.len());
}

// Derivation: each alert tag of the table is the text drawn above the block of an aircraft that
// carries only that alert, at the grade the row names for `CA`.
// REQ: OA-DSP-174
#[test]
fn each_alert_tag_of_the_table_is_the_text_drawn_for_its_alert() {
    let on = AlertState::Acknowledged;
    for (row, mark) in [
        (
            &TAG_CA,
            BlockAlertMark {
                conflict: on,
                conflict_grade: 1,
                ..NONE
            },
        ),
        (
            &TAG_CA_BANG,
            BlockAlertMark {
                conflict: on,
                conflict_grade: 2,
                ..NONE
            },
        ),
        (
            &TAG_CA_BANG2,
            BlockAlertMark {
                conflict: on,
                conflict_grade: 3,
                ..NONE
            },
        ),
        (
            &TAG_LA,
            BlockAlertMark {
                terrain: on,
                ..NONE
            },
        ),
        (
            &TAG_ALT,
            BlockAlertMark {
                altitude: on,
                ..NONE
            },
        ),
        (&TAG_RTE, BlockAlertMark { route: on, ..NONE }),
        (&TAG_SUA, BlockAlertMark { sua: on, ..NONE }),
    ] {
        assert_eq!(row.kind, "alert");
        assert!(drawn_with(mark).iter().any(|t| t == row.tag), "{}", row.tag);
    }
    assert_eq!(CA_TAGS[1], TAG_CA.tag);
    assert_eq!(CA_TAGS[2], TAG_CA_BANG.tag);
    assert_eq!(CA_TAGS[3], TAG_CA_BANG2.tag);
    assert_eq!(TAG_DOCS.iter().filter(|r| r.kind == "alert").count(), 7);
    // The mark that ends a shortened block is a row of its own, and part of no tag.
    assert_eq!((TAG_MORE.kind, TAG_MORE.tag), ("mark", MORE_MARK));
    let with_it = TAG_DOCS.iter().filter(|r| r.tag.contains(MORE_MARK));
    assert_eq!(with_it.count(), 1);
}

// The part of a tag row kept beside the altitude of an alerting block: with every tag set, the nine that
// say the altitude may not be the aircraft's own now, in the order of the row, and no other.
// REQ: OA-DSP-085
#[test]
fn the_tags_about_the_altitude_are_the_nine_that_doubt_it() {
    let aged = |flags: u16, age_s: u16, claims: u8| {
        let mut b = text_new();
        altitude_doubt_tags_text(&mut b, flags, age_s, claims);
        text_str(&b).to_string()
    };
    let part = |flags: u16, claims: u8| aged(flags, 30, claims);
    let claims = CLAIM_ADDRESS | CLAIM_CALLSIGN | MARK_POSITION_DOUBT;
    assert_eq!(
        part(u16::MAX, claims),
        "CST OLD 30 OLD? RADAR? MOV? 2AC? LQ ADR? POS?"
    );
    assert_eq!(
        part(!ALTITUDE_DOUBT_FLAGS, claims & !ALTITUDE_DOUBT_CLAIMS),
        ""
    );
    // The longest it can be, 41 bytes, is what the text allowance of a target counts for it.
    let longest = aged(!T_MEASUREMENT_AGE_UNKNOWN, 200, claims);
    assert_eq!(longest, "CST OLD 99+ RADAR? MOV? 2AC? LQ ADR? POS?");
    assert_eq!(longest.len(), 41);
    assert!(is_tag_line("CST LQ\u{bb}") && is_alert_tag_line("CA SUA\u{bb}"));
    assert!(!is_tag_line("\u{bb}") && !is_alert_tag_line("AAL1\u{bb}"));
}

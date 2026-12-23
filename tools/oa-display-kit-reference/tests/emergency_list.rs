//! Where the reference display puts the marked emergencies (OA-CA-098): the list stays in its own
//! column above the radar picture, on no other row, breaks its lines only between words and counts
//! what it leaves out; and an emergency word beside a symbol is not covered in a
//! crowd of aircraft.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_display::core::font::{text_block_bounds_px, TextBounds};
use oa_display::core::profile::TEXT_SIZES_TODAY;
use oa_display::core::traffic::{LAYER_BLOCK, LAYER_EMERGENCY};
use oa_display_interface as dif;
use oa_display_kit_reference::synthetic_adaptation;
use oa_reference_display::declutter::CA_LABEL_LAYER;
use oa_reference_display::display::{Display, DisplaySetup};
use oa_reference_display::report::ReportId;
use oa_reference_display::setup::scope_top_inset_px;

/// One row of text of the drawn picture.
struct Row {
    words: String,
    layer: u8,
    bounds: TextBounds,
}

struct Shown {
    rows: Vec<Row>,
    /// What the display's report says of the alerts of the frame: those it did not present.
    not_presented: usize,
    /// The kinds of the statuses the report says were not presented.
    statuses_missed: Vec<u8>,
    /// Where the radar picture begins, pixels from the top.
    radar_top: i32,
}

fn draw(frame: &dif::PresentationFrame) -> Shown {
    let adaptation = synthetic_adaptation().unwrap();
    let mut display = Display::new(&DisplaySetup {
        snapshot: &adaptation.snapshot,
        view: adaptation.view,
        profile: adaptation.profile,
        msaw_marker_budget: 0,
    })
    .unwrap();
    display.draw(frame).unwrap();
    let radar_top = scope_top_inset_px(&TEXT_SIZES_TODAY, adaptation.profile.frame_height).unwrap();
    let list = display.scope_list();
    let t = &list.texts;
    let rows = (0..t.x.len())
        .map(|at| {
            let (start, len) = (t.start[at] as usize, t.len[at] as usize);
            Row {
                words: list.text[start..start + len].to_owned(),
                layer: t.layer[at],
                bounds: text_block_bounds_px(
                    (t.x[at], t.y[at]),
                    t.size[at],
                    t.align[at],
                    len,
                    1,
                    0,
                ),
            }
        })
        .collect();
    let mut report = dif::PresentationReport::default();
    let id = ReportId {
        frame_digest: [0; 32],
        position: 1,
        display_seq: 1,
        visible_ns: frame.header.engine_time_ns,
    };
    display.report(frame, &id, &mut report);
    let not_presented = report
        .items
        .iter()
        .filter(|item| item.section == dif::ITEM_ALERT && item.reason == dif::REASON_LIST_FULL)
        .count();
    let statuses_missed = report
        .items
        .iter()
        .filter(|item| item.section == dif::ITEM_STATUS && item.reason != dif::REASON_NONE)
        .map(|item| item.class)
        .collect();
    Shown {
        not_presented,
        statuses_missed,
        rows,
        radar_top: i32::try_from(radar_top).unwrap(),
    }
}

impl Shown {
    /// The rows of the emergency list, top first: the alert rows that begin in the right half of
    /// the strip above the radar picture.
    fn list(&self) -> Vec<&Row> {
        self.rows.iter().filter(|r| self.of_list(r)).collect()
    }

    fn of_list(&self, row: &Row) -> bool {
        row.layer == CA_LABEL_LAYER && row.bounds.x0 > 600 && row.bounds.y0 < self.radar_top
    }
}

fn overlap(a: TextBounds, b: TextBounds) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// The kit's first quiet frame with nothing on it: its header and picture facts are the engine's.
fn frame() -> dif::PresentationFrame {
    let hex: Vec<u8> = include_str!("../../../docs/interface/vectors/kit/quiet_1.hex")
        .bytes()
        .filter_map(|b| char::from(b).to_digit(16))
        .filter_map(|d| u8::try_from(d).ok())
        .collect();
    let bytes: Vec<u8> = hex.chunks_exact(2).map(|p| p[0] * 16 + p[1]).collect();
    let (mut frame, _) = dif::decode(&bytes).unwrap();
    frame.tracks.clear();
    frame.trail_points.clear();
    frame.flights.clear();
    frame.alerts.clear();
    frame.aural.clear();
    frame.statuses.clear();
    frame.entries.clear();
    frame
}

fn name(text: &str) -> [u8; 8] {
    let mut out = [b' '; 8];
    out[..text.len()].copy_from_slice(text.as_bytes());
    out
}

/// The record of mark `id`, on no track, nothing obtained.
fn record(id: u32) -> dif::EmergencyRecord {
    let number = dif::EmergencyNumber {
        value: dif::NOT_OBTAINED,
        at_ns: i64::MIN,
        by: [0; 8],
    };
    let none = dif::EmergencyText {
        at_ns: i64::MIN,
        ..dif::EmergencyText::default()
    };
    dif::EmergencyRecord {
        id,
        flags: dif::EMERGENCY_OF_FLIGHT,
        alert_key: dif::EMERGENCY_UNATTACHED_KEY | id,
        callsign: name(&format!("UAL{id:03}")),
        marked_by: name("SECTOR1"),
        marked_ns: 0,
        position_ns: i64::MIN,
        found_ns: i64::MIN,
        aircraft_type: none,
        nature: none,
        wishes: none,
        fuel_minutes: number,
        persons: number,
        ..dif::EmergencyRecord::default()
    }
}

/// The alert of each mark of the frame, as the session writes one for a mark on no track.
fn alerted(f: &mut dif::PresentationFrame) {
    for e in &f.emergencies {
        f.alerts.push(dif::AlertRecord {
            net: dif::NET_EMERGENCY_CODE,
            key_a: e.alert_key,
            key_b: 0o7700,
            state: dif::EMERGENCY_SOURCE_CONTROLLER,
            ack: 1,
            flags: dif::FLAG_REQUIRED,
            ..dif::AlertRecord::default()
        });
    }
}

/// Sounds enough that the strip's row of sound marks reaches into the column.
fn sounding(f: &mut dif::PresentationFrame) {
    for key_a in 0..12 {
        f.aural.push(dif::AuralEvent {
            kind: dif::AURAL_CONFLICT_ALERT,
            net: dif::NET_CONFLICT_ALERT,
            key_a,
            grade: 3,
            phase: dif::AURAL_START,
            ..dif::AuralEvent::default()
        });
    }
}

fn mark_row(id: u32) -> String {
    format!("E{id} UAL{id:03} SECTOR1 0000Z NO TRACK")
}

/// Alerts enough to fill both lists beside the radar picture, and a status the strip writes as a
/// row `long` characters wide.
fn busy(f: &mut dif::PresentationFrame, long: usize) {
    for (net, text) in [
        (dif::NET_CONFLICT_ALERT, "UAL1234 DAL5678 1.2NM 300FT 45S"),
        (dif::NET_TERRAIN, "UAL1234 TERRAIN 800FT BELOW MVA"),
    ] {
        for at in 0..8u32 {
            let mut alert = dif::AlertRecord {
                net,
                key_a: 0x100 + at,
                key_b: 0x200 + at,
                flags: dif::FLAG_REQUIRED,
                ..dif::AlertRecord::default()
            };
            alert.text.set(text);
            f.alerts.push(alert);
        }
    }
    let mut status = dif::StatusRecord {
        kind: dif::STATUS_FEED,
        flags: dif::FLAG_REQUIRED,
        ..dif::StatusRecord::default()
    };
    status.text.set(&"FEED LOST ".repeat(12)[..long]);
    f.statuses.push(status);
}

/// The list stands above the radar picture and on no other row.
fn nothing_covers(shown: &Shown) {
    for row in shown.list() {
        assert!(
            row.bounds.y1 <= shown.radar_top,
            "on the radar: {}",
            row.words
        );
        for other in shown.rows.iter().filter(|o| !shown.of_list(o)) {
            assert!(
                !overlap(row.bounds, other.bounds),
                "{} covers {}",
                row.words,
                other.words
            );
        }
    }
}

// Derivation: 1, 4, 5 and 32 marks with both alert lists full, the last mark the selected
// aircraft's. The list has at most ten rows, all above the radar and on no other row;
// the selected one is in it; every mark row is whole; the rows shown and the counted rest make the
// total.
// REQ: OA-CA-098
#[test]
fn the_list_stays_in_its_rows_with_the_selected_mark_and_counts_the_rest() {
    for total in [1u32, 4, 5, 32] {
        let mut f = frame();
        busy(&mut f, 40);
        f.emergencies = (1..=total).map(record).collect();
        f.emergencies.last_mut().unwrap().flags |= dif::EMERGENCY_SELECTED;
        alerted(&mut f);
        sounding(&mut f);
        let shown = draw(&f);
        nothing_covers(&shown);
        let words: Vec<&str> = shown.list().iter().map(|r| r.words.as_str()).collect();
        assert!(words.len() <= 10, "{total}: {words:?}");
        assert_eq!(words[0], format!("EMERGENCY {total}"));
        // A row too long for the column goes on to the next line.
        let joined = words.iter().map(|w| w.trim()).collect::<Vec<_>>().join(" ");
        assert!(
            joined.starts_with(&format!("EMERGENCY {total} {}", mark_row(total))),
            "the selected one first: {words:?}"
        );
        let listed: Vec<u32> = (1..=total)
            .filter(|id| joined.contains(&mark_row(*id)))
            .collect();
        let rest = total as usize - listed.len();
        assert_eq!(shown.not_presented, rest, "a counted mark is not presented");
        let counted = words.iter().find(|w| w.ends_with(" MORE"));
        assert_eq!(
            counted.map(|w| (*w).to_owned()),
            (rest > 0).then(|| format!("+{rest} MORE")),
            "{total}: {words:?}"
        );
    }
}

// Derivation: the longest nature and desires the engine takes (32 characters each), for the
// selected mark among 32. Every line is broken between words, so the lines read, joined, as what
// was stated, what has no row is counted, and the list is still in its rows.
// REQ: OA-CA-098
#[test]
fn long_details_are_broken_between_words_and_never_cut() {
    let nature = "SMOKE IN COCKPIT AND CABIN, FIRE";
    let desires = "LAND AT ORD RWY 28C WITH EQUIPMT";
    let mut f = frame();
    busy(&mut f, 40);
    f.emergencies = (1..=32).map(record).collect();
    let selected = f.emergencies.last_mut().unwrap();
    selected.flags |= dif::EMERGENCY_SELECTED | dif::EMERGENCY_ON_TRACK;
    selected.nature.text.set(nature);
    selected.wishes.text.set(desires);
    let shown = draw(&f);
    nothing_covers(&shown);
    let words: Vec<&str> = shown.list().iter().map(|r| r.words.as_str()).collect();
    assert!(words.len() <= 10, "{words:?}");
    let joined = words.iter().map(|w| w.trim()).collect::<Vec<_>>().join(" ");
    for stated in [format!("NATURE {nature}"), format!("DESIRES {desires}")] {
        assert!(joined.contains(&stated), "{words:?}");
    }
    assert!(words.iter().any(|w| w.ends_with(" MORE")), "{words:?}");
}

// Derivation: a status row reaches far across the strip, into the column. The list goes on below
// it rather than stand on it, with the selected aircraft's mark still first.
// REQ: OA-CA-098
#[test]
fn a_status_row_that_reaches_the_column_is_not_covered() {
    let mut f = frame();
    busy(&mut f, 100);
    f.emergencies = (1..=32).map(record).collect();
    f.emergencies.last_mut().unwrap().flags |= dif::EMERGENCY_SELECTED;
    let shown = draw(&f);
    nothing_covers(&shown);
    let words: Vec<&str> = shown.list().iter().map(|r| r.words.as_str()).collect();
    let joined = words.iter().map(|w| w.trim()).collect::<Vec<_>>().join(" ");
    assert!(
        joined.starts_with(&format!("EMERGENCY 32 {}", mark_row(32))),
        "{words:?}"
    );
    assert!(words.iter().any(|w| w.ends_with(" MORE")), "{words:?}");
}

// Derivation: at 1200 by 604 every banner the frame can raise stands, each as long as the engine
// writes it, with the strip's notices and both alert lists full. The list still has four rows,
// all above the radar and on no other row, the selected aircraft's first.
// REQ: OA-CA-098
#[test]
fn the_list_keeps_four_rows_with_every_banner_up() {
    let mut f = frame();
    busy(&mut f, 40);
    let long = "X".repeat(119);
    for kind in [
        dif::STATUS_FROZEN,
        dif::STATUS_TIME_INCONSISTENT,
        dif::STATUS_RECORD_INCOMPLETE,
        dif::STATUS_NET,
        dif::STATUS_NET_ALSO,
        dif::STATUS_PROBE_DEGRADED,
        dif::STATUS_PROBE_SUA,
        dif::STATUS_FEED,
        dif::STATUS_DISPLAY_NOT_PRESENTING,
        dif::STATUS_REQUIRED_NOT_PRESENTED,
        dif::STATUS_EMERGENCY_NOT_PASSED,
        dif::STATUS_EMERGENCY_CHECK,
        dif::STATUS_CAPACITY,
        dif::STATUS_ISR,
    ] {
        let mut status = dif::StatusRecord {
            kind,
            subject: 1,
            flags: dif::FLAG_REQUIRED,
            ..dif::StatusRecord::default()
        };
        status.text.set(&long);
        f.statuses.push(status);
    }
    f.emergencies = (1..=32).map(record).collect();
    f.emergencies.last_mut().unwrap().flags |= dif::EMERGENCY_SELECTED;
    alerted(&mut f);
    let shown = draw(&f);
    nothing_covers(&shown);
    let words: Vec<&str> = shown.list().iter().map(|r| r.words.as_str()).collect();
    assert!(words.len() >= 4, "{words:?}");
    let joined = words.iter().map(|w| w.trim()).collect::<Vec<_>>().join(" ");
    assert!(
        joined.starts_with(&format!("EMERGENCY 32 {}", mark_row(32))),
        "{words:?}"
    );
    let listed = (1..=32)
        .filter(|id| joined.contains(&format!("E{id} UAL{id:03} ")))
        .count();
    assert_eq!(shown.not_presented, 32 - listed);
}

// Derivation: sixty aircraft stand within a mile of one another, one of them marked and one
// squawking 7700. The word of each is drawn beside its symbol, and no row of any data block stands
// on either word.
// REQ: OA-CA-098
#[test]
fn an_emergency_word_is_not_lost_among_sixty_aircraft() {
    let adaptation = synthetic_adaptation().unwrap();
    let (lat, lon) = (adaptation.view.centre_lat_e7, adaptation.view.centre_lon_e7);
    let mut f = frame();
    for n in 0..60i32 {
        let ident = if n == 41 { 0o7700 } else { 0o1200 };
        f.tracks.push(dif::TrackRecord {
            key: 1000 + n as u32,
            lat_e7: lat + (n / 8) * 20_000,
            lon_e7: lon + (n % 8) * 20_000,
            scope: Some(dif::ScopeTarget {
                alt_ft: 10_000 + 100 * n,
                ident,
                // Observed (`oa_display::core::traffic::IDENT_OBSERVED`).
                ident_state: 1,
                callsign: name(&format!("AAL{n:03}")),
                ..dif::ScopeTarget::default()
            }),
            ..dif::TrackRecord::default()
        });
    }
    f.alerts.push(dif::AlertRecord {
        net: dif::NET_EMERGENCY_CODE,
        key_a: 1019,
        key_b: 0o7700,
        state: dif::EMERGENCY_SOURCE_CONTROLLER,
        ack: 1,
        flags: dif::FLAG_REQUIRED,
        ..dif::AlertRecord::default()
    });
    // The marked aircraft has lost its radio too: its word says both.
    f.alerts.push(dif::AlertRecord {
        net: dif::NET_EMERGENCY_CODE,
        key_a: 1019,
        key_b: 0o7600,
        state: dif::EMERGENCY_SOURCE_CODE,
        flags: dif::FLAG_REQUIRED,
        ..dif::AlertRecord::default()
    });
    let shown = draw(&f);
    let words: Vec<&Row> = shown
        .rows
        .iter()
        .filter(|r| r.layer == LAYER_EMERGENCY && ["EMRG", "EM RF"].contains(&r.words.as_str()))
        .collect();
    let mut said: Vec<&str> = words.iter().map(|r| r.words.as_str()).collect();
    said.sort_unstable();
    assert_eq!(
        said,
        ["EM RF", "EMRG"],
        "the mark with its failure, and the code"
    );
    let blocks: Vec<&Row> = shown
        .rows
        .iter()
        .filter(|r| r.layer == LAYER_BLOCK && !r.words.is_empty())
        .collect();
    assert!(!blocks.is_empty(), "the crowd has blocks");
    for word in words {
        for block in &blocks {
            assert!(
                !overlap(word.bounds, block.bounds),
                "{} stands on EMRG",
                block.words
            );
        }
    }
}

// Derivation: a frame with one status of each kind in turn. A kind the report calls presented when
// its words are what the display draws has them on screen, and one whose words are on screen is
// not called missed. Every kind the banner draws, the emergency check among them, is drawn.
// REQ: OA-CA-097
#[test]
fn a_status_of_any_kind_is_reported_as_it_is_drawn() {
    let banner = [
        dif::STATUS_FROZEN,
        dif::STATUS_TIME_INCONSISTENT,
        dif::STATUS_RECORD_INCOMPLETE,
        dif::STATUS_NET,
        dif::STATUS_NET_ALSO,
        dif::STATUS_PROBE_DEGRADED,
        dif::STATUS_PROBE_SUA,
        dif::STATUS_FEED,
        dif::STATUS_DISPLAY_NOT_PRESENTING,
        dif::STATUS_REQUIRED_NOT_PRESENTED,
        dif::STATUS_FLIGHT_DATA_LOST,
        dif::STATUS_BACKUP_TRACKING,
        dif::STATUS_HOST_FAULT,
        dif::STATUS_SHED,
        dif::STATUS_TRAINING,
        dif::STATUS_EMERGENCY_NOT_PASSED,
        dif::STATUS_EMERGENCY_CHECK,
    ];
    for kind in 1..=dif::STATUS_EMERGENCY_CHECK {
        let mut f = frame();
        let mut status = dif::StatusRecord {
            kind,
            subject: 1,
            flags: dif::FLAG_REQUIRED,
            ..dif::StatusRecord::default()
        };
        let words = "MARKER WORDS";
        status.text.set(words);
        f.statuses.push(status);
        let shown = draw(&f);
        let drawn = shown.rows.iter().any(|r| r.words.contains(words));
        let missed = shown.statuses_missed.contains(&kind);
        assert!(
            !(drawn && missed),
            "kind {kind} is drawn and reported missed"
        );
        // The strip writes this one in its own row.
        if kind == dif::STATUS_ISR {
            assert!(drawn && !missed, "strip kind {kind}: {drawn} {missed}");
        }
        if banner.contains(&kind) {
            assert!(drawn && !missed, "banner kind {kind}: {drawn} {missed}");
        }
    }
}

// Derivation: feed lines of every number to eight, each as long as the engine writes, with the
// strip's sound marks: whatever height the column is pushed to, its rows stand on no other row.
// REQ: OA-CA-098
#[test]
fn the_list_is_clear_of_the_notices_at_any_height_of_the_strip() {
    for lines in 0..=8 {
        for long in [40, 100, 119] {
            let mut f = frame();
            busy(&mut f, 40);
            for subject in 0..lines {
                let mut status = dif::StatusRecord {
                    kind: dif::STATUS_FEED,
                    subject,
                    flags: dif::FLAG_REQUIRED,
                    ..dif::StatusRecord::default()
                };
                status.text.set(&"FEED LOST ".repeat(12)[..long]);
                f.statuses.push(status);
            }
            f.emergencies = (1..=32).map(record).collect();
            f.emergencies.last_mut().unwrap().flags |= dif::EMERGENCY_SELECTED;
            sounding(&mut f);
            nothing_covers(&draw(&f));
        }
    }
}

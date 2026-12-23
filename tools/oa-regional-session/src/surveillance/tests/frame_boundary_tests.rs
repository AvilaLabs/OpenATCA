//! The reference display draws from the decoded presentation frame, the adaptation and its own
//! state (OA-DIF-007): a change of engine state the frame does not carry moves no pixel, and a
//! change of a field of the frame the display draws moves some.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use oa_display_interface as dif;

/// A session with two aircraft, finished, with the frame it published.
fn published_session() -> Surveillance {
    let mut s = loss_session(4);
    for second in 1..=6 {
        loss_frame(&mut s, second, &[(0, 1), (1, 1)]);
    }
    assert!(
        published_has_scope(&s),
        "the aircraft are tracks the scope draws"
    );
    s
}

fn published_has_scope(s: &Surveillance) -> bool {
    published(s).tracks.iter().any(|t| t.scope.is_some())
}

/// The frame the session published for its last update.
fn published(s: &Surveillance) -> dif::PresentationFrame {
    s.standalone
        .as_ref()
        .expect("the session published a frame")
        .decoded()
        .clone()
}

fn controls_digest(s: &mut Surveillance, frame: &dif::PresentationFrame) -> [u8; 32] {
    let interaction = oa_display::interaction::interaction_new();
    let mode = oa_display::core::status_strip::regional_operator_mode_label(
        oa_display::core::status_strip::RegionalOperatorMode::Surveillance,
    );
    surveillance_present_controls_over_frame(s, &interaction, (mode, ""), frame, None)
        .expect("the controls are drawn")
        .0
}

// The engine's own tables are changed after the frame is published: its notices, the followed
// flight, the sectors, the converging runway ghosts, the wake cues and the position doubt of an
// aircraft. None is in the frame, so the redraw over the same frame is the same picture.
// REQ: OA-DIF-007
#[test]
fn a_change_of_engine_state_the_frame_does_not_carry_moves_no_pixel() {
    let mut s = published_session();
    let frame = published(&s);
    let before = controls_digest(&mut s, &frame);
    s.notice_alt = vec!["UAL1".to_owned()];
    s.notice_hold = Some("HOLDS 2".to_owned());
    s.notice_codes = Some("NO CODE 3".to_owned());
    s.notice_isr = 5;
    s.notice_tracks_not_shown = 3;
    s.notice_refused_inputs = Some("REFUSED INPUT".to_owned());
    s.notice_log_stopped = Some(4);
    s.notice_log_on_disk = Some(9_000_000_000);
    s.notice_log_behind = Some(9);
    s.notice_route = Some(crate::route_conform::RouteStatus {
        raised: vec!["DAL22".to_owned()],
        changed: Vec::new(),
        put_off: 2,
    });
    s.ownership = Some(OwnershipLine::NotInView {
        callsign: *b"UAL1\0\0\0\0",
    });
    s.scope_sectors = Some(vec![*b"ZAU12\0\0\0"]);
    s.crda = Some(Box::new(CrdaDraw {
        marks: vec![(413_000_000, -879_000_000, 0x0010_0000)],
        status: Some("CRDA 1 GHOSTS".to_owned()),
    }));
    s.wake = Some(Box::new(WakeDraw {
        marks: Vec::new(),
        status: Some("WAKE STATUS".to_owned()),
    }));
    let after = controls_digest(&mut s, &frame);
    assert_eq!(before, after);
    // Nor does it move the base: the frame is drawn again as it was.
    let drawn = surveillance_draw_published(&mut s, &frame).expect("the base is drawn");
    let redrawn = surveillance_draw_published(&mut s, &frame).expect("the base is drawn again");
    assert_eq!(drawn.digest, redrawn.digest);
}

// A field of the frame the display draws is changed: the strip, the outlines, the marks and the
// ownership line each draw something the unchanged frame does not, and a doubt bit of a track
// changes its block.
// REQ: OA-DIF-007
#[test]
fn a_change_of_a_frame_field_the_display_draws_moves_pixels() {
    let mut s = published_session();
    let frame = published(&s);
    let before = controls_digest(&mut s, &frame);
    let unchanged = controls_digest(&mut s, &frame);
    assert_eq!(before, unchanged);

    let overlay = |frame: &mut dif::PresentationFrame, kind, state, text: &str| {
        let mut o = dif::Overlay {
            kind,
            state,
            first_point: u32::try_from(frame.overlay_points.len()).unwrap(),
            ..dif::Overlay::default()
        };
        o.text.set(text);
        frame.overlays.push(o);
    };
    let ring = |frame: &mut dif::PresentationFrame, kind| {
        let (lat, lon) = (410_000_000, -870_000_000);
        let first_point = u32::try_from(frame.overlay_points.len()).unwrap();
        frame.overlay_points.extend(
            [
                (0, 0),
                (0, 10_000_000),
                (10_000_000, 10_000_000),
                (10_000_000, 0),
            ]
            .map(|(dlat, dlon)| dif::TrailPoint {
                lat_e7: lat + dlat,
                lon_e7: lon + dlon,
            }),
        );
        frame.overlays.push(dif::Overlay {
            kind,
            first_point,
            point_count: 4,
            ..dif::Overlay::default()
        });
    };
    let mut changes: Vec<(&str, dif::PresentationFrame)> = Vec::new();
    let mut with = |name, change: &dyn Fn(&mut dif::PresentationFrame)| {
        let mut changed = frame.clone();
        change(&mut changed);
        changes.push((name, changed));
    };
    with("holds notice", &|f| {
        overlay(f, dif::OVERLAY_STRIP, dif::STRIP_HOLDS, "HOLDS 2");
    });
    with("special use area outline", &|f| {
        ring(f, dif::OVERLAY_SUA_RING)
    });
    with("interference area outline", &|f| {
        ring(f, dif::OVERLAY_INTERFERENCE);
    });
    with("converging runway status", &|f| {
        overlay(f, dif::OVERLAY_STRIP, dif::STRIP_CRDA, "CRDA 2 GHOSTS");
    });
    with("wake status", &|f| {
        overlay(f, dif::OVERLAY_STRIP, dif::STRIP_WAKE, "WAKE 1 CUE");
    });
    with("controls in force", &|f| {
        overlay(
            f,
            dif::OVERLAY_STRIP,
            dif::STRIP_CONTROLS,
            "CA SUPPRESSIONS 1 INHIBITS 0 ENDED 0",
        );
    });
    with("ownership line", &|f| {
        f.overlays.push(dif::Overlay {
            kind: dif::OVERLAY_OWNERSHIP,
            state: 1,
            id: *b"UAL1\0\0\0\0",
            first_point: u32::try_from(f.overlay_points.len()).unwrap(),
            ..dif::Overlay::default()
        });
    });
    with("coast track", &|f| {
        f.overlays.push(dif::Overlay {
            kind: dif::OVERLAY_COAST_TRACK,
            a: 410_500_000,
            b: -870_500_000,
            c: 60,
            d: 360,
            id: *b"UAL12\0\0\0",
            first_point: u32::try_from(f.overlay_points.len()).unwrap(),
            ..dif::Overlay::default()
        });
    });
    with("alert end not audited", &|f| {
        let mut status = dif::StatusRecord {
            kind: dif::STATUS_ALERT_END_NOT_AUDITED,
            ..dif::StatusRecord::default()
        };
        status.text.set("ALERT END NOT AUDITED 2");
        f.statuses.push(status);
    });
    for (name, changed) in &changes {
        let drawn = controls_digest(&mut s, changed);
        assert_ne!(drawn, before, "{name} moved no pixel");
    }
    // A doubt bit of a track is drawn by the base: the position doubt is the `POS?` mark.
    // The tracks hold a flight, so each is a full block the doubt tag is drawn on.
    let mut held = frame.clone();
    for track in &mut held.tracks {
        let scope = track.scope.as_mut().expect("the track has scope columns");
        scope.held |= dif::HELD_CALLSIGN;
        scope.flight_callsign = *b"UAL1\0\0\0\0";
    }
    let base = surveillance_draw_published(&mut s, &held)
        .expect("the base is drawn")
        .digest;
    let mut doubted = held.clone();
    doubted.tracks[0].doubt |= dif::DOUBT_POSITION;
    let marked = surveillance_draw_published(&mut s, &doubted)
        .expect("the base is drawn")
        .digest;
    assert_ne!(base, marked, "the position doubt moved no pixel");
    assert!(surveillance_text_rows(&s)
        .unwrap()
        .iter()
        .any(|row| row.text.contains("POS?")));
    // A suspended block draws no more than the symbol and its tags: the pixels move, and the track
    // keeps its record.
    let mut suspended = held.clone();
    suspended.tracks[0].doubt |= dif::DOUBT_BLOCK_SUSPENDED;
    let hidden = surveillance_draw_published(&mut s, &suspended)
        .expect("the base is drawn")
        .digest;
    assert_ne!(base, hidden, "the suspended block moved no pixel");
    let blocks = |s: &_| {
        surveillance_text_rows(s)
            .unwrap()
            .iter()
            .filter(|row| row.text.contains("UAL1"))
            .count()
    };
    let hidden_blocks = blocks(&s);
    surveillance_draw_published(&mut s, &held).expect("the base is drawn");
    assert_eq!(blocks(&s), hidden_blocks + 1, "one block is not drawn");
}

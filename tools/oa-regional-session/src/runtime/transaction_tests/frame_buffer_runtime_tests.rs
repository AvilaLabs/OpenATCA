#![allow(clippy::indexing_slicing, clippy::type_complexity)]
//! The buffers a cutoff holds between cutoffs never show a row of an earlier or a refused cutoff
//! (OA-REG-081). A runtime rebuilt from a checkpoint has no held buffers, so the same batch run on
//! it is the reference for what a cutoff must show.
use super::*;
use crate::commands::current_views_into;
use oa_display::interaction::{FlightIdentity, TargetView};

const BASE: i64 = 1_800_000_000_000_000_000;
const SEC: i64 = surveillance::SECOND_NS;

/// One aircraft of a scene: its address and flight key, the callsign its track reports and the
/// callsign its flight states.
#[derive(Clone, Copy)]
struct Craft {
    address: u32,
    gufi: u128,
    track_callsign: Option<&'static str>,
    flight_callsign: Option<&'static str>,
}

fn craft(n: u32, track: &'static str, flight: &'static str) -> Craft {
    Craft {
        address: 0x00a0_0000 + n,
        gufi: 0x1000_0000_0000_0000_0000_0000_0000_0000 + u128::from(n),
        track_callsign: Some(track),
        flight_callsign: Some(flight),
    }
}

fn scene_runtime(all: &[Craft]) -> RegionalRuntime {
    let mut engine = runtime_with_centre(*b"ZAU\0");
    let claims: Vec<(u128, u32, [u8; 4])> =
        all.iter().map(|c| (c.gufi, c.address, *b"ZAU\0")).collect();
    seeded_claim_frame(&mut engine, &claims, BASE);
    engine
}

/// A cutoff at `BASE + at_s` seconds: two positions of each listed aircraft, the flight's
/// identity, and a completion for each flight in `complete`.
fn batch(at_s: i64, listed: &[Craft], complete: &[Craft]) -> ReceiptBatch {
    let receipt_ns = BASE + at_s * SEC;
    let mut events = Vec::new();
    let mut sequence = 100u64;
    // Source times never go back within a cutoff: every first report, then every second.
    for source_ns in [receipt_ns - SEC, receipt_ns] {
        for c in listed {
            sequence += 1;
            let callsign = c
                .track_callsign
                .map(|name| format!("\tCALLSIGN\t{name}"))
                .unwrap_or_default();
            let line = format!(
                "v1\t{receipt_ns}\t{source_ns}\t{sequence}\tSURVEILLANCE\t00000000000000000000000000000000\t{:06x}\tZAU\tPOS\t{}\t{}\t10000\t0\t0\t0{callsign}\tACCURACY\t10000\t2000\t0\tOK",
                c.address,
                410_000_000 + i64::from(c.address & 0xff) * 3_000_000,
                -870_000_000 + i64::from(c.address & 0xff) * 2_000_000
            );
            events.push(parse_event_line(&line).expect("position"));
        }
    }
    for c in listed {
        if let Some(name) = c.flight_callsign {
            sequence += 1;
            let line = format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tFLIGHT\t{:032x}\t{:06x}\tZAU\tFLIGHT\tIDENTITY_PARTIAL\t{name}\t-\t-",
                c.gufi, c.address
            );
            events.push(parse_event_line(&line).expect("identity"));
        }
    }
    for c in complete {
        sequence += 1;
        let line = format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tFLIGHT\t{:032x}\t{:06x}\tZAU\tFLIGHT\tCOMPLETE",
            c.gufi, c.address
        );
        events.push(parse_event_line(&line).expect("completion"));
    }
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events,
    }
}

/// Everything a cutoff shows or records of its flights and rows.
fn shown(frame: &RegionalFrame) -> String {
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        frame.surveillance.frame_sha256,
        frame.surveillance.tracks,
        frame.surveillance.flags,
        frame.surveillance.traffic_stats,
        frame.flights,
        frame.controller_views,
        frame.flight_correlation
    )
}

/// The frame the batch gives on `engine`, and the frame it gives on a runtime with no held buffers
/// (a checkpoint clone taken first). The two must be the same.
fn step_against_fresh(engine: &mut RegionalRuntime, batch: &ReceiptBatch) -> RegionalFrame {
    let mut fresh = engine.checkpoint_clone().expect("checkpoint clone");
    assert!(fresh.frame_buffers.is_none());
    let held = regional_step(engine, batch).expect("frame");
    let reference = regional_step(&mut fresh, batch).expect("reference frame");
    assert_eq!(shown(&held), shown(&reference));
    held
}

/// Six aircraft appear; two change callsign, one loses its flight plan; two new low-address
/// aircraft appear (so every later row moves up); three are dropped. Returns the frames.
fn scene() -> (Vec<Craft>, Vec<(i64, Vec<Craft>, Vec<Craft>)>) {
    let a: Vec<Craft> = (10..16).map(|n| craft(n, "AAL10", "AAL10")).collect();
    let renamed = |c: &Craft, name: &'static str| Craft {
        track_callsign: Some(name),
        flight_callsign: Some(name),
        ..*c
    };
    let new_low = [craft(1, "UAL01", "UAL01"), craft(2, "UAL02", "UAL02")];
    let mut everyone = a.clone();
    everyone.extend(new_low);
    let step2 = vec![
        renamed(&a[0], "DAL77"),
        renamed(&a[1], "DAL78"),
        a[2],
        a[3],
        a[4],
        a[5],
    ];
    let step3: Vec<Craft> = new_low
        .iter()
        .copied()
        .chain([renamed(&a[0], "DAL77"), renamed(&a[1], "DAL78"), a[2]])
        .collect();
    let step4 = vec![renamed(&a[0], "DAL77"), renamed(&a[1], "DAL78")];
    let frames = vec![
        (1, a.clone(), vec![]),
        (2, step2, vec![a[2]]),
        (32, step3, vec![]),
        (63, step4, vec![]),
    ];
    (everyone, frames)
}

// REQ: OA-REG-081
#[test]
fn flights_that_appear_change_lose_their_plan_and_drop_show_no_leftover_row() {
    let (everyone, frames) = scene();
    let mut engine = scene_runtime(&everyone);
    let mut counts = Vec::new();
    for (at, listed, complete) in &frames {
        let frame = step_against_fresh(&mut engine, &batch(*at, listed, complete));
        let tracks = frame.surveillance.tracks.len();
        // One flight row and one controller view per track, for the track's own address.
        assert_eq!(frame.flights.len(), tracks);
        assert_eq!(frame.controller_views.len(), tracks);
        for ((track, flight), view) in frame
            .surveillance
            .tracks
            .iter()
            .zip(&frame.flights)
            .zip(&frame.controller_views)
        {
            assert_eq!(flight.address, track.address);
            assert_eq!(view.address, track.address);
        }
        if counts.is_empty() {
            // The first cutoff has flights bound to its rows: a stale buffer would show here.
            assert!(frame
                .controller_views
                .iter()
                .all(|v| v.identity_present == 1));
        }
        counts.push(tracks);
    }
    // Derivation: the six appear (6); the next cutoff is 1 s on and reports all six (6); the third
    // is 30 s on and adds the two new aircraft to the three it reports, the other three coasting
    // (8); the last is 31 s on, and the three that were last reported 61 s before are dropped, so
    // fewer than eight remain.
    assert_eq!(counts[0], 6);
    assert_eq!(counts[1], 6);
    assert_eq!(counts[2], 8);
    assert!(
        counts[3] < counts[2],
        "the later frame has fewer rows than the earlier one: {counts:?}"
    );
}

// The addresses of the plans the flight table holds, which the conflict alert reads for its pairs of
// untracked aircraft, are held in a buffer reserved for the flight capacity: it keeps that capacity
// and the plans of every frame are in it, sorted (OA-CA-078).
// REQ: OA-REG-081
#[test]
fn the_buffer_of_claimed_addresses_keeps_its_reserved_capacity_across_frames() {
    let (everyone, frames) = scene();
    let mut a = scene_runtime(&everyone);
    let mut reserved = None;
    for (at, listed, complete) in &frames {
        regional_step(&mut a, &batch(*at, listed, complete)).expect("frame");
        let held = &a.frame_buffers.as_ref().expect("buffers").claimed;
        assert!(held.windows(2).all(|pair| pair[0] < pair[1]));
        let mut direct = Vec::new();
        flight::claimed_addresses(&a.flights, &mut direct);
        assert_eq!(*held, direct);
        assert!(!held.is_empty());
        assert_eq!(held.capacity(), *reserved.get_or_insert(held.capacity()));
    }
    assert!(reserved.is_some_and(|capacity| capacity >= a.profile.max_flights));
}

// A refusal in `execute` fails the session for good (OA-REG-018): every later cutoff is refused,
// so no cutoff can read a buffer a refused one left. These tests show that, and that what the
// refused cutoff held is dropped, not put back. No input a session can be given reaches such a
// refusal after the buffers are taken, so the first is driven by a test-only fault point.
const FAILED: &str = "session failed; reconstruct from the admitted input prefix";

// REQ: OA-REG-081
#[test]
fn a_cutoff_refused_after_the_buffers_are_taken_drops_them_and_fails_the_session() {
    let (everyone, frames) = scene();
    let mut a = scene_runtime(&everyone);
    for (index, (at, listed, complete)) in frames.iter().enumerate() {
        let input = batch(*at, listed, complete);
        if index < 2 {
            regional_step(&mut a, &input).expect("frame");
            assert!(a.frame_buffers.is_some(), "a good cutoff keeps its buffers");
            continue;
        }
        let views_before = a.views.clone();
        assert!(!views_before.is_empty());
        a.test_fail_view_build = true;
        let refused = regional_step(&mut a, &input);
        assert_eq!(
            refused.expect_err("refused"),
            "test fault: controller views refused"
        );
        assert!(
            a.frame_buffers.is_none(),
            "the buffers are dropped with the error"
        );
        assert!(a.failed);
        assert_eq!(a.views, views_before, "the views of the last frame stay");
        // The next cutoff, good or not, is refused and shows nothing.
        assert_eq!(regional_step(&mut a, &input).expect_err("failed"), FAILED);
        assert!(a.frame_buffers.is_none());
        break;
    }
}

// REQ: OA-REG-081
#[test]
fn a_controller_view_refusal_keeps_the_views_of_the_last_frame() {
    let (everyone, frames) = scene();
    let mut a = scene_runtime(&everyone);
    let first = batch(frames[0].0, &frames[0].1, &frames[0].2);
    let first_on_a = regional_step(&mut a, &first).expect("first");
    let views_before = a.views.clone();
    assert_eq!(views_before, first_on_a.controller_views);
    assert!(!views_before.is_empty());
    // The second cutoff's controller views fail to build.
    let second = batch(frames[1].0, &frames[1].1, &frames[1].2);
    a.test_fail_view_build = true;
    let refused = regional_step(&mut a, &second);
    assert_eq!(
        refused.expect_err("refused"),
        "test fault: controller views refused"
    );
    assert!(a.frame_buffers.is_none());
    assert_eq!(a.views, views_before, "the views of the last frame stay");
    assert_eq!(regional_step(&mut a, &second).expect_err("failed"), FAILED);
}

fn view(address: u32, generation: u32, claims: u16) -> TargetView {
    TargetView {
        address,
        generation,
        identity_claims: claims,
        identity_present: 0,
        reserved: 0,
        identity: FlightIdentity {
            gufi: [0; 16],
            aircraft_address: 0,
            centre: [0; 4],
            plan_id: [0; 12],
        },
    }
}

fn evidence(address: u32, claimants: usize) -> FlightEvidence {
    FlightEvidence {
        address,
        claimants,
        view: None,
        trajectory: None,
        vertical_profile: NO_VERTICAL_PROFILE,
        vertical_note: VerticalNote::Static("test"),
        refusal: None,
    }
}

// Derivation: the prior rows are 5, 6, 7, 8, 9 with generations 1 to 5 and one claim each. The
// new rows are 4 (new), 6 (the same claims, so generation 2 is kept) and 8 (two claims now, so a
// new generation); the counter starts at 10, so 4 takes 11 and 8 takes 12.
// REQ: OA-REG-081
#[test]
fn views_built_over_dirty_buffers_with_more_old_rows_than_new_are_the_fresh_ones() {
    let prior: Vec<TargetView> = (5..10).map(|a| view(a, a - 4, 1)).collect();
    let flights = [evidence(4, 1), evidence(6, 1), evidence(8, 2)];
    // Stale pairs that would win a lookup, and stale rows that would stay in the output.
    let mut by_address = vec![(6, 0), (8, 0), (4, 4)];
    let mut out = vec![view(99, 99, 9); 7];
    let mut next = 10;
    current_views_into(&prior, &flights, &mut next, 12, &mut by_address, &mut out).expect("views");
    let expect = vec![view(4, 11, 1), view(6, 2, 1), view(8, 12, 2)];
    assert_eq!(out, expect);
    assert_eq!(next, 12);
    assert_eq!(by_address.len(), 5, "the index holds the prior rows only");
}

// REQ: OA-REG-081
#[test]
fn a_refused_view_build_over_dirty_buffers_leaves_the_output_empty() {
    let prior: Vec<TargetView> = (5..10).map(|a| view(a, a - 4, 1)).collect();
    // Row 4 is built (a new generation is taken for it) before row 8 is refused: its claimant
    // count does not fit the view's 16 bits.
    let flights = [evidence(5, 1), evidence(4, 1), evidence(8, 70_000)];
    let mut by_address = vec![(1, 1)];
    let mut out = vec![view(99, 99, 9); 7];
    let mut next = 10;
    let refused = current_views_into(&prior, &flights, &mut next, 12, &mut by_address, &mut out);
    assert_eq!(
        refused.expect_err("claimants"),
        "controller identity claimant count overflow"
    );
    assert!(out.is_empty(), "rows built before the refusal are not left");
    // Over the capacity: refused before any row.
    let mut out = vec![view(99, 99, 9); 7];
    let over = current_views_into(&prior, &flights, &mut 0, 2, &mut by_address, &mut out);
    assert_eq!(
        over.expect_err("capacity"),
        "controller view capacity exceeded; REPORT TO TECHNICIAN"
    );
    assert!(out.is_empty());
}

// The generation counter is not a lifetime count: past the last it goes on from 1, never 0.
// REQ: OA-REG-081
#[test]
fn the_view_generation_comes_round_after_the_last_and_is_never_zero() {
    let flights = [evidence(5, 1), evidence(4, 1)];
    let mut by_address = Vec::new();
    let mut out = Vec::new();
    let mut next = u32::MAX - 1;
    current_views_into(&[], &flights, &mut next, 12, &mut by_address, &mut out).expect("builds");
    let generations: Vec<u32> = out.iter().map(|row| row.generation).collect();
    assert_eq!(generations, [u32::MAX, 1]);
    assert_eq!(next, 1);
}

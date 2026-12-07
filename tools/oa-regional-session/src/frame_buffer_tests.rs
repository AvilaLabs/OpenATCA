#![allow(clippy::expect_used)]
//! The per-cutoff buffers the runtime keeps between cutoffs show no row of an earlier cutoff, also
//! after a refused cutoff (OA-REG-081).
use crate::commands::{current_views, current_views_into};
use crate::runtime::{regional_step, RegionalFrame};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use oa_display::interaction::{FlightIdentity, TargetView};

fn load() -> ScaleLoad {
    ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 40,
        variant: LoadVariant::Conus,
    })
}

/// What a frame shows a controller and the session records of it.
fn shown(frame: &RegionalFrame) -> String {
    format!(
        "{:?}{:?}{:?}{:?}",
        frame.surveillance.frame_sha256,
        frame.surveillance.tracks,
        frame.surveillance.flags,
        frame.controller_views
    )
}

fn view(address: u32, generation: u32) -> TargetView {
    TargetView {
        address,
        generation,
        identity_claims: 0,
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

// REQ: OA-REG-081
#[test]
fn a_refused_cutoff_leaves_no_trace_in_the_next_frame() {
    let load = load();
    let new = || new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false);
    let mut a = new().expect("runtime");
    let mut b = new().expect("runtime");
    for second in 1..=12 {
        let batch = load.batch(second).expect("batch");
        regional_step(&mut a, &batch).expect("frame");
        regional_step(&mut b, &batch).expect("frame");
    }
    // A cutoff 200 s on is past the 60 s gap the session accepts: refused, runtime as it was.
    let refused = regional_step(&mut a, &load.batch(212).expect("batch"));
    assert!(refused.is_err(), "the gap is refused");
    let batch = load.batch(13).expect("batch");
    let after_refusal = regional_step(&mut a, &batch).expect("frame after the refusal");
    let alone = regional_step(&mut b, &batch).expect("frame");
    assert!(!alone.surveillance.tracks.is_empty());
    assert_eq!(shown(&after_refusal), shown(&alone));
}

// REQ: OA-REG-081
#[test]
fn a_refused_view_build_leaves_the_output_empty_and_stale_buffers_do_not_show() {
    let prior = [view(5, 1)];
    let mut by_address = vec![(9, 9), (8, 8)];
    let mut out = vec![view(99, 99)];
    let mut next = 0;
    // Over the capacity: refused, with nothing left in the output.
    let refused = current_views_into(&prior, &[], &mut next, 0, &mut by_address, &mut out);
    assert_eq!(
        refused.expect_err("capacity 0"),
        "controller view capacity exceeded; REPORT TO TECHNICIAN"
    );
    assert!(out.is_empty());
    // Stale rows in dirty buffers are not read: the result is the fresh one.
    let mut out = vec![view(99, 99)];
    current_views_into(&prior, &[], &mut next, 4, &mut by_address, &mut out).expect("views");
    assert_eq!(out, current_views(&prior, &[], &mut 0, 4).expect("views"));
    assert!(out.is_empty());
}

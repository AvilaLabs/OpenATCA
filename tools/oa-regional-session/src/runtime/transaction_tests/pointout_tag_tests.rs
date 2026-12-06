//! The `PO` tag on the live scope: set from the point-outs open at the end of each cutoff, drawn
//! for the two positions in it and no other, and gone when the point-out ends.

use super::*;

const TRACK_ADDRESS: u32 = 0x000abc;
const ONE: [u8; 8] = *b"SECTOR1\0";
const TWO: [u8; 8] = *b"SECTOR2\0";
const THREE: [u8; 8] = *b"SECTOR3\0";

fn scan(second: i64) -> ReceiptBatch {
    let receipt_ns = second * surveillance::SECOND_NS;
    ReceiptBatch {
        receipt_ns,
        source_clock_regressions: 0,
        events: vec![parse_event_line(&format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{second}\tSURVEILLANCE\t00000000000000000000000000000000\t{TRACK_ADDRESS:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tN123AB\tACCURACY\t10000\t2000\t0\tOK"
        ))
        .expect("valid synthetic report")],
    }
}

fn runtime_for(unit: Option<[u8; 8]>) -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.scope_unit = unit;
    runtime_with_profile_and_centre(profile, *b"ZAU\0")
}

fn subject(address: u32) -> oa_flight::PoSubject {
    oa_flight::PoSubject {
        gufi: 7,
        address,
        centre: *b"ZAU\0",
        plan_id: [1; 12],
    }
}

fn open_one(runtime: &mut RegionalRuntime, address: u32, now_ms: i64) {
    let mut book = flight::flight_pointouts(&runtime.flights).clone();
    oa_flight::po_request(&mut book, subject(address), ONE, TWO, now_ms).unwrap();
    flight::flight_pointouts_set(&mut runtime.flights, book);
}

/// The tag rows drawn after three scans, with a point-out opened before the third.
fn tags_after(unit: Option<[u8; 8]>, address: u32) -> usize {
    let mut runtime = runtime_for(unit);
    for second in 1..=2 {
        regional_step(&mut runtime, &scan(second)).expect("scan");
    }
    open_one(&mut runtime, address, 2_000);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("text rows")
        .into_iter()
        .filter(|row| row.text == "PO")
        .count()
}

// REQ: OA-DSP-141
#[test]
fn the_tag_is_drawn_on_the_two_positions_of_a_point_out_and_on_no_other() {
    assert_eq!(
        tags_after(Some(ONE), TRACK_ADDRESS),
        1,
        "the sending position"
    );
    assert_eq!(
        tags_after(Some(TWO), TRACK_ADDRESS),
        1,
        "the receiving position"
    );
    assert_eq!(
        tags_after(Some(THREE), TRACK_ADDRESS),
        0,
        "a third position"
    );
    assert_eq!(
        tags_after(None, TRACK_ADDRESS),
        0,
        "a scope with no position"
    );
    assert_eq!(
        tags_after(Some(ONE), TRACK_ADDRESS + 1),
        0,
        "another aircraft"
    );
}

// REQ: OA-DSP-141
#[test]
fn the_tag_is_gone_the_cutoff_after_the_point_out_ends() {
    let mut runtime = runtime_for(Some(TWO));
    for second in 1..=2 {
        regional_step(&mut runtime, &scan(second)).expect("scan");
    }
    open_one(&mut runtime, TRACK_ADDRESS, 2_000);
    let tags = |runtime: &RegionalRuntime| {
        surveillance::surveillance_text_rows(&runtime.surveillance)
            .expect("text rows")
            .into_iter()
            .filter(|row| row.text == "PO")
            .count()
    };
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(tags(&runtime), 1);
    let mut book = flight::flight_pointouts(&runtime.flights).clone();
    oa_flight::po_approve(&mut book, &subject(TRACK_ADDRESS), &TWO, 3_500).unwrap();
    flight::flight_pointouts_set(&mut runtime.flights, book);
    regional_step(&mut runtime, &scan(4)).expect("scan");
    assert_eq!(tags(&runtime), 0);
}

// REQ: OA-FLT-069
#[test]
fn a_cutoff_at_the_limit_expires_the_point_out_before_the_frame_is_drawn() {
    let limit = oa_flight::PO_TIMEOUT_MS / 1_000;
    let mut runtime = runtime_for(Some(ONE));
    for second in 1..=2 {
        regional_step(&mut runtime, &scan(second)).expect("scan");
    }
    open_one(&mut runtime, TRACK_ADDRESS, 2_000);
    regional_step(&mut runtime, &scan(2 + limit - 1)).expect("scan");
    assert_eq!(
        oa_flight::po_len(flight::flight_pointouts(&runtime.flights)),
        1
    );
    regional_step(&mut runtime, &scan(2 + limit)).expect("scan");
    assert_eq!(
        oa_flight::po_len(flight::flight_pointouts(&runtime.flights)),
        0
    );
    let tags = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("text rows")
        .into_iter()
        .filter(|row| row.text == "PO")
        .count();
    assert_eq!(tags, 0);
}

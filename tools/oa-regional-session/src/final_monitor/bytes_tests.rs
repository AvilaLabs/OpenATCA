#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::final_monitor::test_support::kord_model;
use oa_runway::adaptation::final_adaptation_parse;

const BODY: &[u8] = b"OAFM-1\nfacility=ZAU\npair=KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n";
const HALF_S: u64 = 500_000_000;

fn made() -> FinalMonitorSession {
    let adaptation = final_adaptation_parse(BODY, "ZAU").unwrap();
    FinalMonitorSession::configure(&kord_model(), &adaptation, [7; 32], 128).unwrap()
}

/// What one frame of the pair gave.
type Seen = (
    FinalMonitorStatus,
    Vec<RegionalFinalMonitorAlert>,
    Vec<RegionalFinalMonitorDegradedTrack>,
    Option<RegionalFinalMonitorTiming>,
);

/// A frame each half second, so every other one is not due: an aircraft on the 27R final, one
/// between the two finals for a while, and reports that stop arriving for a time.
fn frame(s: &mut FinalMonitorSession, step: u64) -> Seen {
    let now = 100_000_000_000 + step * HALF_S;
    let stale = (60..80).contains(&step);
    let ns = |at| i64::try_from(at).unwrap();
    let newest = ns(if stale { now - 12 * HALF_S } else { now });
    let track = |address, lat_e7| ObservedTrack {
        state_ns: 0,
        newest_source_ns: newest,
        address,
        lat_e7,
        lon_e7: -878_628_000,
        altitude_ft: 1_500,
        vertical_rate_fpm: 0,
        east_mmps: -70_000,
        north_mmps: 0,
        r95_mm: 50_000,
    };
    let between = (10..45).contains(&step) || step >= 90;
    let tracks = [
        track(5, 420_028_308),
        track(9, if between { 419_933_600 } else { 420_028_308 }),
    ];
    let out = s.pairs[0].evaluate_with_ground(ns(now), &tracks, &[], false);
    (out.status, out.alerts, out.degraded, out.timing)
}

fn bytes(s: &FinalMonitorSession) -> Vec<u8> {
    let mut enc = Enc::new();
    s.encode(&mut enc);
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<FinalMonitorSession, CodecError> {
    let mut s = made();
    let mut dec = Dec::new(bytes);
    s.decode(&mut dec)?;
    dec.finish()?;
    Ok(s)
}

// Derivation: the state is written after a frame that was not due, with the alert of the due one
// standing. The 60 frames after it see it end, a loss while the reports are old and a new alert.
// REQ: OA-REG-153, OA-RWY-030
#[test]
fn the_final_monitor_read_back_alerts_in_sixty_frames_what_the_written_one_does() {
    let mut s = made();
    for step in 0..=41 {
        frame(&mut s, step);
    }
    assert_eq!(s.pairs[0].latest.len(), 1);
    let written = bytes(&s);
    let mut back = read(&written).unwrap();
    assert!(bytes(&back) == written);
    let (mut lost, mut alerting) = (0, 0);
    for step in 42..102 {
        let seen = frame(&mut s, step);
        assert_eq!(frame(&mut back, step), seen, "step {step}");
        assert!(bytes(&back) == bytes(&s), "step {step}");
        lost += u32::from(seen.0 != FinalMonitorStatus::Available);
        alerting += u32::from(!seen.1.is_empty());
    }
    assert!(lost > 0 && alerting > 0, "{lost} {alerting}");
}

// Derivation: the first eight bytes count the pairs; the adaptation has one. The count of its
// standing alerts is at bytes 25 to 32, after the two clocks and the flags.
// REQ: OA-REG-153
#[test]
fn bytes_that_do_not_fit_the_final_monitor_are_refused_by_field() {
    let mut s = made();
    for step in 0..=41 {
        frame(&mut s, step);
    }
    let written = bytes(&s);
    let with = |at: usize, byte: u8| {
        let mut bad = written.clone();
        bad[at] = byte;
        read(&bad).err()
    };
    assert_eq!(
        with(0, 2),
        Some(CodecError::BadValue("final_monitor.pairs"))
    );
    assert_eq!(
        with(32, 1),
        Some(CodecError::BadValue("final_monitor.latest"))
    );
    let loss = written.len() - 1;
    assert_eq!(
        with(loss, 9),
        Some(CodecError::UnknownTag("final_monitor.loss", 9))
    );
    assert_eq!(read(&written[..loss]).err(), Some(CodecError::Truncated));
}

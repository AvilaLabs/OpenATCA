#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::msaw_bridge::{regional_msaw_cycle, regional_msaw_synthetic, RegionalMsawFrame};
use oa_msaw::MsawTrack;
use oa_safety::inhibit::{inhibits_new, InhibitTable};
use oa_safety::net::{state_table_new, StateTable};

const S: i64 = 1_000_000_000;

/// A level aircraft over the synthetic terrain, whose floor is 1,000 ft.
fn track(addr: u32, alt_ft: f32) -> MsawTrack {
    MsawTrack {
        lat_deg: 40.5 + f64::from(addr) * 0.1,
        lon_deg: -87.0,
        addr,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        r95_m: 10.0,
        alt_ft,
        vrate_fpm: 0.0,
        flags: 0,
        ground: oa_msaw::AIRBORNE,
        alt_age_s: 0.0,
        alt_change_10s_ft: f32::NAN,
        ground_ft: f32::NAN,
    }
}

/// The aircraft of a second: one stays low, one climbs out at 30 s, one is low from 40 s to
/// 55 s.
fn rows(second: i64) -> Vec<MsawTrack> {
    let climbed = if second < 30 { 800.0 } else { 4_000.0 };
    let mut rows = vec![track(1, 700.0), track(2, climbed)];
    if (40..55).contains(&second) {
        rows.push(track(3, 600.0));
    }
    rows
}

struct Run {
    service: RegionalMsaw,
    states: StateTable,
    inhibits: Box<InhibitTable>,
}

impl Run {
    fn new() -> Run {
        Run {
            service: regional_msaw_synthetic(32).unwrap(),
            states: state_table_new(10 * S, 0).unwrap(),
            inhibits: Box::new(inhibits_new()),
        }
    }

    /// One cycle's frame as text: it holds numbers that are not a number.
    fn cycle(&mut self, second: i64, rows: &[MsawTrack]) -> (RegionalMsawFrame, String) {
        if second == 25 {
            regional_msaw_note_lost_input(&mut self.service, 3);
        }
        let frame = regional_msaw_cycle(
            &mut self.service,
            second * S,
            rows,
            &mut self.states,
            &mut self.inhibits,
        )
        .unwrap();
        let text = format!("{frame:?}");
        (frame, text)
    }

    fn bytes(&self) -> Vec<u8> {
        let mut enc = Enc::new();
        regional_msaw_state_encode(&self.service, &mut enc);
        enc.bytes
    }

    /// A service made anew from the same files that reads this one's state.
    fn read_back(&self) -> Run {
        let mut back = Run {
            states: self.states.clone(),
            inhibits: self.inhibits.clone(),
            ..Run::new()
        };
        let written = self.bytes();
        let mut dec = Dec::new(&written);
        regional_msaw_state_decode(&mut back.service, &mut dec).unwrap();
        dec.finish().unwrap();
        assert!(back.bytes() == written);
        back
    }
}

// Derivation: at 20 s two alerts are open and two rows are told lost before the next cycle; each
// log is given an overflow. The 60 cycles after it see one alert end and one open and end.
// REQ: OA-REG-153
#[test]
fn the_terrain_warning_read_back_does_in_sixty_cycles_what_the_written_one_does() {
    let mut run = Run::new();
    for second in 1..=20 {
        run.cycle(second, &rows(second));
    }
    regional_msaw_note_lost_input(&mut run.service, 2);
    (run.service.alerts.overflow, run.service.skips.overflow) = (7, 9);
    let mut back = run.read_back();
    assert_eq!(back.service.cycles, 20);
    let mut closed = 0;
    for second in 21..=80 {
        let (frame, text) = run.cycle(second, &rows(second));
        assert_eq!(back.cycle(second, &rows(second)).1, text, "{second} s");
        assert!(back.bytes() == run.bytes(), "{second} s");
        closed += frame.closed.len();
    }
    assert_eq!(closed, 2);
}

// Derivation: two rows of one address are refused and latch the service failed: every later
// cycle is unavailable, read back or not, and its time may not go back.
// REQ: OA-REG-153
#[test]
fn a_failed_terrain_warning_reads_back_failed() {
    let mut run = Run::new();
    run.cycle(1, &rows(1));
    run.cycle(2, &[track(1, 700.0), track(1, 700.0)]);
    let mut back = run.read_back();
    let (frame, text) = run.cycle(3, &rows(3));
    assert!(!frame.failure.is_empty());
    assert_eq!(back.cycle(3, &rows(3)).1, text);
    let again = regional_msaw_cycle(
        &mut back.service,
        3 * S,
        &[],
        &mut back.states,
        &mut back.inhibits,
    );
    assert!(again.is_err());
}

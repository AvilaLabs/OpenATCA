#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use alloc::boxed::Box;
use alloc::vec::Vec;

use oa_safety::inhibit::{
    inhibit_create, inhibits_new, InhibitConfig, InhibitRequest, InhibitTable,
};
use oa_safety::net::{state_table_new, NetId, StateTable, NET_COUNT};

use super::*;
use crate::types::{
    Area, CaTrack, Volume, AIRBORNE, F_COAST, MAX_VOLUMES, NO_RANGE_END, NO_REPORT_RATE,
    NO_TRACKER_RANGE,
};
use crate::{
    alert_log_new, ca_cycle_with_inhibits, ca_note_lost_input, ca_open, ca_set_untracked,
    event_log_new, R95_CAP_M,
};

const S: i64 = 1_000_000_000;

fn config() -> CaConfig {
    let volume = Volume {
        area: Area::Box {
            lat_min_e7: -1,
            lat_max_e7: 1,
            lon_min_e7: -1,
            lon_max_e7: 1,
        },
        alt_lo_ft: -100_000,
        alt_hi_ft: 100_000,
        h_m: 5_000.0,
        v_ft: 900.0,
    };
    CaConfig {
        max_tracks: 32,
        max_open: 8,
        max_candidates: 64,
        look_ahead_ns: 120 * S,
        hysteresis_ns: 5 * S,
        vrate_bound_fpm: 8_000.0,
        work_budget: 100_000,
        eval_budget: 1_000,
        max_speed_mps: 700.0,
        r95_cap_m: R95_CAP_M,
        grid_band_m: 10_000.0,
        default_volume: volume,
        volumes: [volume; MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
    }
}

fn track(addr: u32, lat: f64, lon: f64, east: f32, alt_ft: f32, flags: u8) -> CaTrack {
    CaTrack {
        lat_deg: lat,
        lon_deg: lon,
        addr,
        vel_east_mps: east,
        vel_north_mps: 0.0,
        r95_m: 50.0,
        alt_ft,
        vrate_fpm: 0.0,
        flags,
        ground: AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: NO_TRACKER_RANGE,
        range_ends_ds: NO_RANGE_END,
        no_rvsm: false,
    }
}

/// Six head-on pairs, one degree of latitude apart, a new one every 15 s: each closes, passes and
/// parts. The first of the third pair coasts, and the first of the fourth loses its altitude at
/// 60 s.
fn rows(t: i64) -> Vec<CaTrack> {
    let mut rows = Vec::new();
    for k in 0..6_u32 {
        let from = 15 * i64::from(k);
        if t < from {
            continue;
        }
        let lon = -0.12 + 0.0018 * (t - from) as f64;
        let lat = f64::from(k);
        let flags = if k == 2 { F_COAST } else { 0 };
        let alt = if k == 3 && t >= 60 {
            f32::NAN
        } else {
            10_000.0
        };
        rows.push(track(10 + 2 * k, lat, lon, 200.0, alt, flags));
        rows.push(track(11 + 2 * k, lat, -lon, -200.0, 10_000.0, 0));
    }
    rows
}

/// Everything a session keeps for conflict alert.
struct Net {
    ca: CaState,
    alerts: AlertLog,
    events: EventLog,
    states: StateTable,
    inhibits: Box<InhibitTable>,
}

impl Net {
    fn new() -> Self {
        Self {
            ca: ca_new(&config()).unwrap(),
            alerts: alert_log_new(64).unwrap(),
            events: event_log_new(64).unwrap(),
            states: state_table_new(200 * S, S).unwrap(),
            inhibits: Box::new(inhibits_new()),
        }
    }

    fn cycle(&mut self, t: i64) -> crate::CycleOut {
        // The list of untracked aircraft is for one cycle: here it names the fifth pair.
        ca_set_untracked(&mut self.ca, &[18, 19]);
        ca_cycle_with_inhibits(
            &mut self.ca,
            t * S,
            &rows(t),
            &mut self.alerts,
            &mut self.events,
            &mut self.states,
            &mut self.inhibits,
        )
    }

    fn bytes(&self) -> Vec<u8> {
        let mut enc = Enc::new();
        ca_encode(&self.ca, &mut enc);
        alert_log_encode(&self.alerts, &mut enc);
        event_log_encode(&self.events, &mut enc);
        enc.bytes
    }

    /// A net read from `bytes`, with copies of this one's tables of the other crates.
    fn read_back(&self, bytes: &[u8]) -> Self {
        let mut dec = Dec::new(bytes);
        let ca = ca_decode(&ca_config(&self.ca), &mut dec).unwrap();
        let mut alerts = alert_log_new(64).unwrap();
        alert_log_decode(&mut alerts, &mut dec).unwrap();
        let mut events = event_log_new(64).unwrap();
        event_log_decode(&mut events, &mut dec).unwrap();
        dec.finish().unwrap();
        Self {
            ca,
            alerts,
            events,
            states: self.states.clone(),
            inhibits: self.inhibits.clone(),
        }
    }
}

/// A net after 40 cycles, with an area inhibit standing over the second pair.
fn warmed() -> Net {
    let mut net = Net::new();
    let allowed = InhibitConfig {
        max_duration_ns: [Some(3600 * S); NET_COUNT],
        max_start_ahead_ns: Some(3600 * S),
        max_extent_e7: Some(20_000_000),
        max_alert_suppression_ns: None,
        allow_military_group_suppression: false,
    };
    let area = InhibitRequest {
        net: NetId::ConflictAlert,
        vertices: &[
            (5_000_000, -5_000_000),
            (15_000_000, -5_000_000),
            (15_000_000, 5_000_000),
            (5_000_000, 5_000_000),
        ],
        alt_low_ft: 0,
        alt_high_ft: 50_000,
        start_ns: 0,
        end_ns: 3000 * S,
        reason: "EXERCISE",
        author: "SUP A",
    };
    inhibit_create(&mut net.inhibits, &allowed, &area, 0).unwrap();
    for t in 0..40 {
        net.cycle(t);
    }
    net
}

// REQ: OA-REG-153
#[test]
fn conflict_alert_read_back_goes_on_as_the_one_written() {
    let mut live = warmed();
    ca_note_lost_input(&mut live.ca, u64::MAX);
    ca_note_lost_input(&mut live.ca, 1);
    ca_set_untracked(&mut live.ca, &[40, 41]);
    live.ca.rot = 77;
    live.ca.scan_from = 14;
    assert!(!ca_open(&live.ca).is_empty());
    let written = live.bytes();
    let mut back = live.read_back(&written);
    assert_eq!(back.bytes(), written);

    let (mut opened, mut closed, mut lost) = (0, 0, 0);
    for t in 40..100 {
        let out = live.cycle(t);
        assert_eq!(back.cycle(t), out, "cycle {t}");
        // As text: an alert with an altitude unknown holds NaN, which equals nothing.
        let held = |net: &Net| {
            let (open, closed) = (ca_open(&net.ca), &net.alerts.items);
            alloc::format!("{open:?} {closed:?} {:?}", net.events.items)
        };
        assert_eq!(held(&back), held(&live), "cycle {t}");
        opened += out.stats.opened;
        closed += out.stats.closed;
        lost += out.stats.alt_lost;
    }
    assert!(opened > 0 && closed > 0 && lost > 0);
    assert_eq!(back.bytes(), live.bytes());
}

// REQ: OA-REG-153
#[test]
fn bad_conflict_alert_bytes_are_refused_by_name() {
    let cfg = config();
    let mut enc = Enc::new();
    ca_encode(&ca_new(&cfg).unwrap(), &mut enc);
    let fine = enc.bytes;
    let refused = |at: usize, value: u8| {
        let mut bad = fine.clone();
        bad[at] = value;
        ca_decode(&cfg, &mut Dec::new(&bad)).map(|_| ())
    };
    // An empty state: the two lists' lengths, two times, a flag, the totals, then the rest.
    let started = 32;
    let untracked = fine.len() - 8;
    assert_eq!(refused(0, 9), Err(CodecError::BadValue("open")));
    assert_eq!(refused(8, 33), Err(CodecError::BadValue("alt_prev")));
    assert_eq!(refused(started, 2), Err(CodecError::UnknownTag("bool", 2)));
    assert_eq!(
        refused(untracked, 33),
        Err(CodecError::BadValue("untracked"))
    );
    let mut small = cfg;
    small.max_tracks = 0;
    assert_eq!(
        ca_decode(&small, &mut Dec::new(&fine)).map(|_| ()),
        Err(CodecError::BadValue("config"))
    );
    let mut log = Enc::new();
    alert_log_encode(&alert_log_new(4).unwrap(), &mut log);
    event_log_encode(&event_log_new(4).unwrap(), &mut log);
    let mut other = alert_log_new(5).unwrap();
    assert_eq!(
        alert_log_decode(&mut other, &mut Dec::new(&log.bytes)),
        Err(CodecError::BadValue("alerts.capacity"))
    );
    let mut events = event_log_new(5).unwrap();
    assert_eq!(
        event_log_decode(&mut events, &mut Dec::new(&log.bytes[24..])),
        Err(CodecError::BadValue("events.capacity"))
    );
}

// REQ: OA-REG-153
#[test]
fn an_altitude_loss_in_the_log_is_read_back_as_written() {
    let mut log = event_log_new(4).unwrap();
    log.overflow = 2;
    log.items.push(crate::types::AltLost {
        t_ns: 60 * S,
        addr: 7,
        last_alt_ft: 9_975.0,
        lat_e7: 400_000_000,
        lon_e7: -870_000_000,
        flags: 1,
        ground: 2,
    });
    let mut enc = Enc::new();
    event_log_encode(&log, &mut enc);
    let mut back = event_log_new(4).unwrap();
    event_log_decode(&mut back, &mut Dec::new(&enc.bytes)).unwrap();
    assert_eq!(back, log);
}

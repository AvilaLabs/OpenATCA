//! The altitude restart on the reported rate (`alt_restart_on_rate`) through the whole tracker:
//! a late report is re-filtered to the in-order state with the rule on, and with the rule on
//! nothing changes for a flight where it does not fire.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    tracker_buffers, tracker_stats, Measurement, TrackOutput, Tracker, TrackerConfig,
    DEFAULT_CONFIG,
};

const ADDR: u32 = 0xA0_4321;
/// Seconds between reports.
const SCAN_S: i64 = 5;
/// The climb starts this long after the 100 s report: 0.5 s into the interval.
const CLIMB_START_S: f64 = 100.5;

fn config(on: bool) -> TrackerConfig {
    TrackerConfig {
        alt_restart_on_rate: on,
        ..big_config()
    }
}

/// ADS-B reports every 5 s from 0 to 200 s of an aircraft level at 20,000 ft that climbs at
/// `rate_fpm` from `CLIMB_START_S` (the rate is reported from then on).
fn reports(rate_fpm: f64) -> Vec<Measurement> {
    let mut rng = Rng(11);
    (0..=200 / SCAN_S)
        .map(|k| {
            let t = (k * SCAN_S) as f64;
            let climbing = t > CLIMB_START_S;
            let tr = Truth {
                e: 200.0 * t,
                n: 0.0,
                ve: 200.0,
                vn: 0.0,
                alt_ft: 20_000.0 + rate_fpm / 60.0 * (t - CLIMB_START_S).max(0.0),
                vrate_fpm: if climbing { rate_fpm } else { 0.0 },
            };
            measure(
                &frame0(),
                ADDR,
                t,
                &tr,
                SIGMA_POS,
                Some(SIGMA_VEL),
                true,
                &mut rng,
            )
        })
        .collect()
}

/// The altitude, rate and rate variance of every row from `from_s` on, as bits.
fn tail(o: &TrackOutput, from_s: i64) -> Vec<(i64, u32, u32, u32)> {
    (0..o.t_ns.len())
        .filter(|&i| o.t_ns[i] >= from_s * 1_000_000_000)
        .map(|i| {
            (
                o.t_ns[i],
                o.alt_ft[i].to_bits(),
                o.vrate_fpm[i].to_bits(),
                o.vrate_var_fps2[i].to_bits(),
            )
        })
        .collect()
}

// The 105 s report is refused with the rule off (the climb began 0.5 s after the 100 s report,
// 3,000 fpm), and restarts the filter with it on: the rows then follow the climb.
#[test]
fn the_rule_restarts_the_altitude_at_the_first_refused_report_of_a_climb() {
    let ms = reports(3_000.0);
    let (t_off, out_off) = run(&config(false), &ms, 200.0);
    let (_, out_on) = run(&config(true), &ms, 200.0);
    assert!(tracker_stats(&t_off).alt_rejected >= 1);
    // The row at the 105 s report: 225 ft above the level, within a few feet of it with the
    // rule on, still near the level with it off.
    let at = |o: &TrackOutput| {
        let i = (0..o.t_ns.len())
            .find(|&i| o.t_ns[i] == 105_000_000_000)
            .unwrap();
        o.alt_ft[i]
    };
    assert!((at(&out_on) - 20_225.0).abs() < 30.0, "{}", at(&out_on));
    assert!(at(&out_off) < 20_100.0, "{}", at(&out_off));
}

// A report that arrives after the one that followed it is applied at its place in time, and the
// rule decides from the stored state and the report alone: with the rule on the final rows are
// those of the in-order run, bit for bit. (With it off they are not, in this run: the late
// replay keeps the live run of refused altitudes, which differs there. That is the existing
// behaviour and the rule, which ends the run, does not change it.)
// REQ: OA-TRK-009
#[test]
fn a_late_report_is_refiltered_to_the_in_order_state_with_the_rule_on() {
    let ms = reports(3_000.0);
    let i105 = ms.iter().position(|m| m.toa_ns == 105_000_000_000).unwrap();
    let (_, in_order) = run(&config(true), &ms, 200.0);
    // 110 s arrives before 105 s.
    let mut swapped = ms.clone();
    swapped.swap(i105, i105 + 1);
    let (t, late) = run(&config(true), &swapped, 200.0);
    let s = tracker_stats(&t);
    assert_eq!((s.refiltered, s.replayed), (1, 1));
    assert_eq!(s.late_window + s.late_ring + s.duplicates, 0);
    let want = tail(&in_order, 120);
    assert!(want.len() > 20);
    assert_eq!(tail(&late, 120), want);
    // The rule matters in this run: the rows differ between on and off.
    let (_, off) = run(&config(false), &ms, 200.0);
    assert_ne!(tail(&in_order, 105), tail(&off, 105));
}

// A flight with no refused altitude, level and then a 1,000 fpm climb the tracker follows by
// itself: every row is the same with the rule on and off.
#[test]
fn with_no_refused_altitude_the_rule_changes_no_row() {
    let ms = reports(1_000.0);
    let (t_off, off) = run(&config(false), &ms, 200.0);
    let (_, on) = run(&config(true), &ms, 200.0);
    assert_eq!(tracker_stats(&t_off).alt_rejected, 0);
    assert_eq!(tail(&off, 0), tail(&on, 0));
    assert_eq!(off.lat_e7, on.lat_e7);
    assert_eq!(
        config(false).alt_restart_on_rate,
        DEFAULT_CONFIG.alt_restart_on_rate
    );
}

/// The live and anchor filters of the one track.
fn state(t: &Tracker) -> (oa_track::Filter, oa_track::Filter) {
    let b = tracker_buffers(t);
    (b.cur[0], b.anchor[0])
}

/// The fields in which two filters differ, by name.
fn differing(a: &oa_track::Filter, b: &oa_track::Filter) -> Vec<&'static str> {
    let mut d = Vec::new();
    macro_rules! cmp {
        ($($f:ident),*) => { $(if a.$f != b.$f { d.push(stringify!($f)); })* };
    }
    cmp!(
        h,
        v,
        t_ns,
        lat_e7,
        lon_e7,
        trig,
        rej_t_ns,
        rej_lat_e7,
        rej_lon_e7,
        rej_h,
        rej_v,
        has_alt,
        last_baro_alt_ft,
        last_baro_t_ns,
        last_baro_quant_ft,
        h_mode,
        rej_c,
        reacq
    );
    d
}

/// The altitude of the track's row at each report time from 100 s on and whether it is within
/// 100 ft of the report (the altitude filter has followed it).
fn followed(ms: &[Measurement], cfg: &TrackerConfig) -> Vec<(i64, bool)> {
    let (_, out) = run(cfg, ms, 200.0);
    let mut res = Vec::new();
    for m in ms.iter().filter(|m| m.toa_ns >= 100_000_000_000) {
        let i = (0..out.t_ns.len())
            .rev()
            .find(|&i| out.t_ns[i] == m.toa_ns)
            .unwrap();
        res.push((
            m.toa_ns / 1_000_000_000,
            (f64::from(out.alt_ft[i]) - f64::from(m.alt_ft)).abs() < 100.0,
        ));
    }
    res
}

/// `ms` with report `from` moved to arrive after `shift` later ones.
fn delayed(ms: &[Measurement], from: usize, shift: usize) -> Vec<Measurement> {
    let mut v = ms.to_vec();
    let m = v.remove(from);
    v.insert(from + shift, m);
    v
}

// What a late report does to the run of refused altitudes, with the rule on and off, against the
// in-order run, every field of the live and anchor filters compared.
// - Rule off, or on with no rate in the reports (only the fifth refusal restarts): a refused
//   report that arrives late and is re-filtered (105 s or 110 s, one or two reports late) does
//   not count in the live run of refusals, which the replay keeps as it was (the write-back of
//   `rej_v`), so the fifth refusal is the next report: the restart comes one report (5 s) later
//   than in order, never earlier, and the vertical filter differs from the in-order one (`v`
//   alone: `rej_v` is the same at the end). A late report before the first refused one (100 s)
//   changes nothing.
// - Rule on with the rate: the restart is an applied step, not a refusal, and every field of
//   both filters equals the in-order run's.
// A report 4 reports late (3 for 110 s) is outside the out-of-order window and is dropped, which
// is not about the rule.
// REQ: OA-TRK-009
#[test]
fn late_reports_and_the_run_of_refused_altitudes() {
    let mut plain = reports(3_000.0);
    for m in &mut plain {
        m.vrate_fpm = oa_track::NONE_I32;
    }
    let with_rate = reports(3_000.0);
    let idx = |ms: &[Measurement], t: i64| {
        ms.iter()
            .position(|m| m.toa_ns == t * 1_000_000_000)
            .unwrap()
    };
    let first = |v: &[(i64, bool)]| v.iter().find(|x| x.1 && x.0 >= 105).map(|x| x.0).unwrap();
    for (rated, ms) in [(true, &with_rate), (false, &plain)] {
        for on in [false, true] {
            let cfg = config(on);
            let in_order = first(&followed(ms, &cfg));
            let (t0, _) = run(&cfg, ms, 200.0);
            let base = state(&t0);
            let exact = on && rated;
            assert_eq!(
                in_order,
                if exact { 105 } else { 125 },
                "rated {rated} on {on}"
            );
            for (late_t, shift, refused) in [
                (105, 1, true),
                (105, 2, true),
                (110, 1, true),
                (100, 1, false),
                (100, 2, false),
            ] {
                let v = delayed(ms, idx(ms, late_t), shift);
                let (t, _) = run(&cfg, &v, 200.0);
                let st = state(&t);
                assert_eq!(tracker_stats(&t).refiltered, 1);
                let want: &[&str] = if refused && !exact { &["v"] } else { &[] };
                let case = format!("rated {rated} on {on}: {late_t} s {shift} late");
                assert_eq!(differing(&st.0, &base.0), want, "{case}");
                assert_eq!(differing(&st.1, &base.1), Vec::<&str>::new(), "{case}");
                if refused && !exact {
                    assert_eq!(first(&followed(&v, &cfg)), in_order + 5, "{case}");
                }
            }
        }
    }
}

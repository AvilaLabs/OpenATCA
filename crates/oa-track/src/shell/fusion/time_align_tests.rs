//! The time alignment of the radars (OA-TRK-491): the carried plot, the two kinds of sample and
//! what is not one, the group and its base, the dead band, the bound, and two radars of which one
//! stamps late, with and without ADS-B. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::radar::NONE_CODE;
use crate::shell::fusion::time_align::{self, set_offset, TIME_ALIGN_MAX_S};
use crate::shell::fusion::*;
use crate::types::{to_e7, DEFAULT_CONFIG, M_HAS_VEL, NO_IDENT};

const SITE_A: RadarSite = RadarSite {
    lat_deg: 41.976_940_27,
    lon_deg: -87.908_149_72,
    height_m: 207.0,
    sigma_range_m: 70.0,
    sigma_az_deg: 0.08,
    range_quantum_m: 0.0,
    alt_quantum_ft: 100,
    period_ns: 5_000_000_000,
    epoch_ns: 0,
    sensor: 1,
};
/// The second radar, about 60 km east of the first.
const SITE_B: RadarSite = RadarSite {
    lon_deg: -87.183,
    period_ns: 12_000_000_000,
    sensor: 2,
    ..SITE_A
};
const KEY: u32 = 0xA0_0001;
const S: i64 = 1_000_000_000;

fn fusion() -> Fusion {
    let tc = fusion_tracker_config(
        &TrackerConfig {
            out_capacity: 1 << 18,
            init_m: 1,
            ..DEFAULT_CONFIG
        },
        &[SITE_A, SITE_B],
    );
    let mut c = fusion_config(tc);
    c.registration = false;
    c.log_assign = true;
    fusion_new(&c, &[SITE_A, SITE_B]).unwrap()
}

/// A measurement `x` m east and `y` m north of the first site, moving east at `ve` m/s.
fn at(x: f64, y: f64, t_ns: i64, ve: f32) -> Measurement {
    let frame = oa_geo::aeqd::frame_new(SITE_A.lat_deg, SITE_A.lon_deg);
    let (la, lo) = oa_geo::aeqd::unproject(&frame, x, y).unwrap();
    Measurement {
        toa_ns: t_ns,
        pos_cov_m2: [100.0, 0.0, 100.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: ve,
        vel_north_mps: 0.0,
        lat_e7: to_e7(la).unwrap(),
        lon_e7: to_e7(lo).unwrap(),
        alt_ft: 20_000,
        vrate_fpm: 0,
        addr: KEY,
        alt_quant_ft: 25,
        sensor: 900,
        ident: NO_IDENT,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// The plot of `site` of an aircraft `x` m east and `y` m north of the first site at 20,000 ft.
fn plot_of(site: &RadarSite, x: f64, y: f64, t_ns: i64, label: u32) -> RadarPlot {
    let frame = oa_geo::aeqd::frame_new(SITE_A.lat_deg, SITE_A.lon_deg);
    let (la, lo) = oa_geo::aeqd::unproject(&frame, x, y).unwrap();
    let (rho, az) = polar_of(&radar_geom(site), la, lo, 20_000.0 * FT_M);
    RadarPlot {
        time_ns: t_ns,
        range_m: rho,
        az_deg: az,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label,
        mode_a: NONE_CODE,
        primary_only: false,
    }
}

/// A fusion with the alignment on and one track at (20 km, 0) at 100 s moving east at `ve` m/s.
fn with_track(ve: f32) -> Fusion {
    let mut f = fusion();
    fusion_set_time_align(&mut f, true);
    let mut out = output_new(64);
    tracker_update(&mut f.tracker, &at(20_000.0, 0.0, 100 * S, ve), &mut out);
    f
}

/// Offers the alignment a plot of `radar` `along_m` ahead of where the track is at its stamp
/// (104 s for the first radar, 105 s for the second), the track moving at `ve` m/s and last fed
/// by ADS-B at `adsb_ns`.
fn sample(f: &mut Fusion, radar: usize, ve: f32, along_m: f64, adsb_ns: Option<i64>) {
    let t = (104 + radar as i64) * S;
    let (row, _) = tracker_predict_for_association(&f.tracker, KEY, t).unwrap();
    let x = 20_000.0 + (t - 100 * S) as f64 / 1e9 * f64::from(ve) + along_m;
    f.keyinfo.remove(&KEY);
    if let Some(last_adsb_ns) = adsb_ns {
        let known = KeyInfo {
            last_adsb_ns,
            adsb_n: 1,
            direct_n: 0,
            high_integrity: false,
            code_mismatch: 0,
        };
        assert!(f.keyinfo.insert(KEY, known));
    }
    time_align::note(f, radar, &row, &at(x, 0.0, t, 0.0));
}

fn radar(f: &Fusion, i: usize) -> TimeAlign {
    fusion_time_align(f)[i]
}

const FRESH: Option<i64> = Some(104 * S);

// REQ: OA-TRK-491
#[test]
fn off_by_default_and_off_again_drops_what_was_learned() {
    let mut f = fusion();
    assert!(fusion_time_align(&f).is_empty());
    let m = at(20_000.0, 0.0, 100 * S, 0.0);
    assert_eq!(time_align::carried_to_track(&f, 1, KEY, &m), m);
    fusion_set_time_align(&mut f, true);
    assert_eq!(fusion_time_align(&f), &[TimeAlign::default(); 2]);
    set_offset(&mut f, 1, -1.5);
    assert_eq!(radar(&f, 1).shift_ns, -3 * S / 2);
    fusion_set_time_align(&mut f, false);
    assert!(fusion_time_align(&f).is_empty());
}

// REQ: OA-TRK-491
#[test]
fn a_plot_is_carried_along_the_velocity_over_the_shift_and_widened() {
    // 1.5 s late at 100 m/s east: 150 m east. Variance east: (0.25 s x 100 m/s)^2 = 625 m2 for
    // the shift; north nothing.
    let m = at(20_000.0, 0.0, 100 * S, 0.0);
    let c = time_align::carried(&m, -1.5, (100.0, 0.0)).unwrap();
    let frame = oa_geo::aeqd::frame_new(SITE_A.lat_deg, SITE_A.lon_deg);
    let (x, y) =
        oa_geo::aeqd::project(&frame, f64::from(c.lat_e7) / 1e7, f64::from(c.lon_e7) / 1e7);
    // To a metre: east at the plot is not quite east at the site 20 km away.
    assert!((x - 20_150.0).abs() < 1.0 && y.abs() < 1.0, "{x} {y}");
    assert_eq!(c.pos_cov_m2, [100.0 + 625.0, 0.0, 100.0]);
    assert_eq!((c.toa_ns, c.addr), (m.toa_ns, m.addr));
    // No shift: the measurement as it is.
    assert_eq!(time_align::carried(&m, 0.0, (100.0, 0.0)), Some(m));
}

// REQ: OA-TRK-491
#[test]
fn a_plot_older_than_the_tracks_newest_update_is_carried_by_the_tracks_velocity_too() {
    // The track was last updated at 100 s, moving east at 100 m/s. A plot of the second radar
    // (told 1.5 s late) stamped a second before that, and one stamped five seconds after: both
    // are carried 150 m east, with the stamp and the key as they were.
    let mut f = with_track(100.0);
    set_offset(&mut f, 1, -1.5);
    let frame = oa_geo::aeqd::frame_new(SITE_A.lat_deg, SITE_A.lon_deg);
    for t in [99 * S, 105 * S] {
        let m = at(19_000.0, 0.0, t, 0.0);
        let c = time_align::carried_to_track(&f, 1, KEY, &m);
        let (x, y) =
            oa_geo::aeqd::project(&frame, f64::from(c.lat_e7) / 1e7, f64::from(c.lon_e7) / 1e7);
        // To 3 %: the filter's speed after one report is not the report's to the last digit.
        assert!((x - 19_150.0).abs() < 4.5 && y.abs() < 1.0, "{t}: {x} {y}");
        assert_eq!((c.toa_ns, c.addr), (t, KEY));
        // The first radar has no shift: its plot is as it was.
        assert_eq!(time_align::carried_to_track(&f, 0, KEY, &m), m);
    }
}

// REQ: OA-TRK-491
#[test]
fn a_rejected_plot_is_judged_by_the_radars_split_detector_where_it_is_carried_to() {
    // The track is at 20.5 km at 105 s, going east at 100 m/s. A plot 150 m behind it: of the
    // second radar, told 1.5 s late, it lies on the track; of the first it is 150 m behind.
    let mut f = with_track(100.0);
    set_offset(&mut f, 1, -1.5);
    let east_of = |f: &Fusion, radar: usize, site: &RadarSite| {
        let plot = plot_of(site, 20_350.0, 0.0, 105 * S, 0);
        plot_offset_vel(f, KEY, radar, &plot).unwrap().0[0]
    };
    let (late, on_time) = (east_of(&f, 1, &SITE_B), east_of(&f, 0, &SITE_A));
    assert!(
        late.abs() < 25.0 && (on_time + 150.0).abs() < 25.0,
        "{late} {on_time}"
    );
}

// REQ: OA-TRK-491
#[test]
fn a_track_born_of_a_shifted_radars_plots_starts_where_the_aircraft_is_at_the_stamp() {
    // One aircraft at 100 m/s east, seen by the second radar alone, whose plots show where it was
    // 1.5 s before their stamps. The track its first three plots make is where the aircraft is.
    let mut f = fusion();
    fusion_set_time_align(&mut f, true);
    set_offset(&mut f, 1, -1.5);
    let mut out = output_new(1 << 12);
    let mut last = 0;
    for scan in 0..3i64 {
        last = (10 + 12 * scan) * S;
        let x = 100.0 * (last as f64 / 1e9 - 1.5);
        fusion_plots(&mut f, 1, &[plot_of(&SITE_B, x, 20_000.0, last, 7)]);
        fusion_advance(&mut f, last + S, &mut out);
    }
    let key = *f.log.key.last().unwrap();
    let (row, _, _) = tracker_predict_checked(&f.tracker, key, last).unwrap();
    let frame = oa_geo::aeqd::frame_new(SITE_A.lat_deg, SITE_A.lon_deg);
    let (x, _) = oa_geo::aeqd::project(
        &frame,
        f64::from(row.lat_e7) / 1e7,
        f64::from(row.lon_e7) / 1e7,
    );
    // Uncarried it would be 150 m short.
    let truth = 100.0 * last as f64 / 1e9;
    assert!((x - truth).abs() < 50.0, "{x} against {truth}");
}

// REQ: OA-TRK-491
#[test]
fn a_plot_on_a_track_adsb_feeds_teaches_the_radar_its_own_number() {
    // 100 m behind a track of 100 m/s: one second, of which the first sample adds 1/64.
    let mut f = with_track(100.0);
    sample(&mut f, 1, 100.0, -100.0, FRESH);
    let b = radar(&f, 1);
    assert_eq!((b.samples, b.adsb_samples, b.shift_ns), (1, 1, 0));
    // To 3 %: the filter's speed after one report is not the report's to the last digit.
    assert!((b.offset_s + 1.0 / 64.0).abs() < 0.03 / 64.0, "{b:?}");
    assert_eq!(radar(&f, 0), TimeAlign::default());
    // ADS-B 5 s before the plot is fresh, a nanosecond more is not (and no other radar fed it).
    sample(&mut f, 1, 100.0, -100.0, Some(100 * S));
    assert_eq!(radar(&f, 1).adsb_samples, 2);
    sample(&mut f, 1, 100.0, -100.0, Some(100 * S - 1));
    assert_eq!(radar(&f, 1).samples, 2);
}

// REQ: OA-TRK-491
#[test]
fn after_its_first_samples_a_radar_adds_a_1024th_of_each() {
    let mut f = with_track(100.0);
    for _ in 0..2_000 {
        sample(&mut f, 1, 100.0, 0.0, FRESH);
    }
    let before = radar(&f, 1);
    sample(&mut f, 1, 100.0, -100.0, FRESH);
    let added = radar(&f, 1).offset_s - before.offset_s;
    assert!((added + 1.0 / 1024.0).abs() < 0.03 / 1024.0, "{added}");
}

// REQ: OA-TRK-491
#[test]
fn a_plot_after_another_radars_teaches_the_difference_and_keeps_the_sum() {
    let mut f = with_track(100.0);
    // The first radar's plot: nothing before it on the track, no sample.
    sample(&mut f, 0, 100.0, 0.0, None);
    assert_eq!(radar(&f, 0).samples, 0);
    // The second radar's, a second behind: half of 1/64 to each, opposite ways.
    sample(&mut f, 1, 100.0, -100.0, None);
    let (a, b) = (radar(&f, 0), radar(&f, 1));
    assert_eq!((a.samples, b.samples, b.adsb_samples), (1, 1, 0));
    assert!((b.offset_s + 1.0 / 128.0).abs() < 0.03 / 128.0, "{b:?}");
    assert_eq!(a.offset_s, -b.offset_s);
    // Its next plot, five seconds on, follows its own: no sample.
    let (row, _) = tracker_predict_for_association(&f.tracker, KEY, 110 * S).unwrap();
    time_align::note(&mut f, 1, &row, &at(20_900.0, 0.0, 110 * S, 0.0));
    assert_eq!((radar(&f, 0).samples, radar(&f, 1).samples), (1, 1));
}

// REQ: OA-TRK-491
#[test]
fn a_slow_track_or_a_plot_over_three_seconds_along_gives_no_sample() {
    let mut f = with_track(50.5);
    sample(&mut f, 1, 50.5, -50.0, FRESH);
    assert_eq!(radar(&f, 1).samples, 1);
    let mut f = with_track(49.5);
    sample(&mut f, 1, 49.5, -50.0, FRESH);
    assert_eq!(radar(&f, 1).samples, 0);
    let mut f = with_track(100.0);
    sample(&mut f, 1, 100.0, -295.0, FRESH);
    sample(&mut f, 1, 100.0, -305.0, FRESH);
    sample(&mut f, 1, 100.0, 305.0, FRESH);
    assert_eq!(radar(&f, 1).samples, 1);
}

// REQ: OA-TRK-491
#[test]
fn a_number_under_half_a_second_leaves_the_radar_alone() {
    let mut f = with_track(100.0);
    set_offset(&mut f, 1, -0.49);
    assert_eq!(radar(&f, 1).shift_ns, 0);
    set_offset(&mut f, 1, -0.5);
    assert_eq!(radar(&f, 1).shift_ns, -S / 2);
    // In use, it is kept down to a quarter second and dropped under it.
    set_offset(&mut f, 1, -0.26);
    assert_eq!(radar(&f, 1).shift_ns, -S / 4);
    set_offset(&mut f, 1, -0.24);
    assert_eq!(radar(&f, 1).shift_ns, 0);
    // Early stamps are a shift too.
    set_offset(&mut f, 1, 0.75);
    assert_eq!(radar(&f, 1).shift_ns, 3 * S / 4);
    assert!(radar(&f, 1).anchored);
}

// REQ: OA-TRK-491
#[test]
fn a_group_adsb_never_taught_uses_the_differences_from_its_least_late_radar() {
    // 100 pairs of plots, the first radar's on the track and the second's, a second later, 2.5 s
    // of flight behind where it should be: the second radar's number goes down and the first's
    // up by the same amount (sum nothing). The
    // first is the least late and stays; the second is moved by the whole difference between the
    // two numbers, to the sixteenth; ADS-B taught neither.
    let mut f = with_track(100.0);
    for _ in 0..100 {
        sample(&mut f, 0, 100.0, 0.0, None);
        sample(&mut f, 1, 100.0, -250.0, None);
        time_align::new_bucket(&mut f);
    }
    let (a, b) = (radar(&f, 0), radar(&f, 1));
    assert!((a.offset_s + b.offset_s).abs() < 1e-9, "{a:?} {b:?}");
    assert!(a.offset_s > 0.25, "{a:?}");
    assert_eq!(a.shift_ns, 0);
    assert!(!a.anchored && !b.anchored);
    let sixteenths = ((b.offset_s - a.offset_s) * 16.0).round() as i64;
    assert_eq!(b.shift_ns, sixteenths * S / 16, "{a:?} {b:?}");
    assert!(b.shift_ns <= -S / 2, "{b:?}");
}

// REQ: OA-TRK-491
#[test]
fn a_group_is_measured_from_the_mean_of_the_radars_near_its_least_late_one() {
    // Three radars of one group ADS-B never taught: 0.4, 0.1 and -1.2 s. The first two are within
    // half a second of the least late: their mean, 0.25 s, is where the third is measured from.
    let site_c = RadarSite {
        sensor: 3,
        ..SITE_B
    };
    let sites = [SITE_A, SITE_B, site_c];
    let tc = fusion_tracker_config(&DEFAULT_CONFIG, &sites);
    let mut f = fusion_new(&fusion_config(tc), &sites).unwrap();
    fusion_set_time_align(&mut f, true);
    let a = f.time_align.as_mut().unwrap();
    for (t, offset_s) in a.radars.iter_mut().zip([0.4, 0.1, -1.2]) {
        (t.offset_s, t.samples) = (offset_s, 64);
    }
    a.parent.fill(0);
    time_align::new_bucket(&mut f);
    let shifts: Vec<i64> = fusion_time_align(&f).iter().map(|t| t.shift_ns).collect();
    assert_eq!(shifts, [0, 0, -23 * S / 16]);
}

// REQ: OA-TRK-491
#[test]
fn a_shift_in_use_stays_until_the_number_is_a_whole_step_away() {
    let mut f = with_track(100.0);
    set_offset(&mut f, 1, -1.0);
    assert_eq!(radar(&f, 1).shift_ns, -S);
    // Past the rounding step (1.03125) and short of a whole step: as it was.
    set_offset(&mut f, 1, -1.05);
    assert_eq!(radar(&f, 1).shift_ns, -S);
    set_offset(&mut f, 1, -1.07);
    assert_eq!(radar(&f, 1).shift_ns, -17 * S / 16);
}

// REQ: OA-TRK-491
#[test]
fn a_radar_being_carried_is_not_one_of_the_least_late_until_it_is_a_quarter_second_from_them() {
    // Two radars of one group ADS-B never taught. The second is 0.6 s late and is carried. When
    // its number comes to 0.45 s it is still measured from the first alone; at 0.2 s it is one of
    // the least late again and left alone.
    let mut f = fusion();
    fusion_set_time_align(&mut f, true);
    let mut shift_at = |late_s: f64| {
        let a = f.time_align.as_mut().unwrap();
        a.radars[0].samples = 64;
        (a.radars[1].offset_s, a.radars[1].samples) = (late_s, 64);
        a.parent.fill(0);
        time_align::new_bucket(&mut f);
        (radar(&f, 0).shift_ns, radar(&f, 1).shift_ns)
    };
    assert_eq!(shift_at(-0.6), (0, -10 * S / 16));
    assert_eq!(shift_at(-0.45), (0, -7 * S / 16));
    assert_eq!(shift_at(-0.2), (0, 0));
}

// REQ: OA-TRK-491
#[test]
fn a_radar_is_carried_from_its_64th_sample() {
    // Plots a second and a half behind a track ADS-B feeds: the number passes half a second long
    // before, and the shift is used from the 64th sample.
    let mut f = with_track(100.0);
    for _ in 0..63 {
        sample(&mut f, 1, 100.0, -150.0, FRESH);
    }
    time_align::new_bucket(&mut f);
    assert!(radar(&f, 1).offset_s < -0.6);
    assert_eq!(radar(&f, 1).shift_ns, 0);
    sample(&mut f, 1, 100.0, -150.0, FRESH);
    time_align::new_bucket(&mut f);
    assert!(radar(&f, 1).shift_ns <= -S / 2);
}

// REQ: OA-TRK-491
#[test]
fn a_number_stops_at_the_bound() {
    let mut f = with_track(100.0);
    set_offset(&mut f, 1, -9.0);
    assert_eq!(radar(&f, 1).offset_s, -TIME_ALIGN_MAX_S);
    assert_eq!(radar(&f, 1).shift_ns, -3 * S);
    for _ in 0..200 {
        sample(&mut f, 1, 100.0, -290.0, FRESH);
    }
    assert_eq!(radar(&f, 1).offset_s, -TIME_ALIGN_MAX_S);
}

/// How the second radar's stamps are late over a run, and whether ADS-B is heard.
struct Case {
    speed: f64,
    run_s: i64,
    /// Seconds late at second `t` of the run.
    late: fn(i64) -> f64,
    /// ADS-B reports every second until this second of the run (0: none).
    adsb_until_s: i64,
    /// The second radar's number as a stored value, set before the run.
    told: Option<f64>,
}

/// Forty aircraft flying east 3 km apart north to south, seen by both radars. Returns the fusion
/// and the number of keys that took plots.
fn two_radars(c: &Case) -> (Fusion, usize) {
    let mut f = fusion();
    fusion_set_time_align(&mut f, true);
    if let Some(v) = c.told {
        set_offset(&mut f, 1, v);
    }
    let place = |a: u32, t_ns: i64| {
        (
            -20_000.0 + c.speed * t_ns as f64 / 1e9,
            15_000.0 + 3_000.0 * f64::from(a),
        )
    };
    let mut plots: Vec<(usize, RadarPlot)> = Vec::new();
    for (si, site) in [SITE_A, SITE_B].iter().enumerate() {
        let mut t = 10 * S + si as i64 * 2 * S;
        while t < c.run_s * S {
            let late_ns = if si == 1 {
                ((c.late)(t / S) * 1e9) as i64
            } else {
                0
            };
            for a in 0..40u32 {
                let (x, y) = place(a, t);
                plots.push((si, plot_of(site, x, y, t + late_ns, a)));
            }
            t += site.period_ns;
        }
    }
    plots.sort_by_key(|(_, p)| p.time_ns);
    let mut out = output_new(1 << 18);
    let mut next = 0;
    for sec in 1..=c.run_s + 4 {
        if sec <= c.adsb_until_s {
            for a in 0..40u32 {
                let t = sec * S - S / 2;
                let (x, y) = place(a, t);
                let mut m = at(x, y, t, c.speed as f32);
                m.addr = KEY + a;
                fusion_adsb(&mut f, &m);
            }
        }
        while next < plots.len() && plots[next].1.time_ns < sec * S {
            fusion_plots(&mut f, plots[next].0, &[plots[next].1]);
            next += 1;
        }
        // To the present second: nothing is held back.
        fusion_advance(&mut f, sec * S, &mut out);
        output_clear(&mut out);
    }
    let mut keys: Vec<u32> = f.log.key.clone();
    keys.sort_unstable();
    keys.dedup();
    (f, keys.len())
}

fn shifts(f: &Fusion) -> (f64, f64) {
    let a = fusion_time_align(f);
    (a[0].shift_ns as f64 / 1e9, a[1].shift_ns as f64 / 1e9)
}

// REQ: OA-TRK-491
#[test]
fn two_radars_that_agree_are_left_alone() {
    for adsb_until_s in [0, 600] {
        let (f, keys) = two_radars(&Case {
            speed: 150.0,
            run_s: 600,
            late: |_| 0.0,
            adsb_until_s,
            told: None,
        });
        assert_eq!(shifts(&f), (0.0, 0.0), "{:?}", fusion_time_align(&f));
        assert_eq!(keys, 40);
        assert_eq!(f.stats.plots_late, 0);
    }
}

// REQ: OA-TRK-491
#[test]
fn without_adsb_a_radar_a_second_and_a_half_late_is_found_to_a_quarter_second() {
    let (f, _) = two_radars(&Case {
        speed: 80.0,
        run_s: 1_200,
        late: |_| 1.5,
        adsb_until_s: 0,
        told: None,
    });
    let a = fusion_time_align(&f);
    let (sa, sb) = shifts(&f);
    assert_eq!(sa, 0.0, "{a:?}");
    assert!((-1.75..=-1.25).contains(&sb), "{a:?}");
    assert!(!a[0].anchored && !a[1].anchored, "{a:?}");
    assert_eq!(f.stats.plots_late, 0);
}

// REQ: OA-TRK-491
#[test]
fn at_speed_a_late_radar_starts_second_tracks_until_its_shift_is_used() {
    // 250 m/s and 2.5 s: 625 m behind. With nothing slower to learn from, the late radar's plots
    // start tracks of their own; told the shift, there is one track an aircraft.
    let case = |told| Case {
        speed: 250.0,
        run_s: 300,
        late: |_| 2.5,
        adsb_until_s: 0,
        told,
    };
    let (_, untold) = two_radars(&case(None));
    assert!(untold > 40, "{untold}");
    let (f, told) = two_radars(&case(Some(-2.5)));
    assert_eq!(told, 40, "{:?}", fusion_time_align(&f));
}

// REQ: OA-TRK-491
#[test]
fn with_adsb_each_radar_is_found_against_true_time_and_kept_when_adsb_stops() {
    let (f, _) = two_radars(&Case {
        speed: 80.0,
        run_s: 1_500,
        late: |_| 1.5,
        adsb_until_s: 600,
        told: None,
    });
    let a = fusion_time_align(&f);
    let (sa, sb) = shifts(&f);
    assert_eq!(sa, 0.0, "{a:?}");
    assert!((-1.75..=-1.25).contains(&sb), "{a:?}");
    assert!(a[0].anchored && a[1].anchored, "{a:?}");
    assert!(a[1].adsb_samples >= 64, "{a:?}");
    // The first radar's own number stayed within a quarter second of nothing.
    assert!(a[0].offset_s.abs() < 0.25, "{a:?}");
}

// REQ: OA-TRK-491
#[test]
fn a_shift_that_changes_is_followed_to_a_quarter_second() {
    let (f, _) = two_radars(&Case {
        speed: 80.0,
        run_s: 3_600,
        late: |t| if t < 1_200 { 2.0 } else { 1.0 },
        adsb_until_s: 0,
        told: None,
    });
    let (sa, sb) = shifts(&f);
    assert_eq!(sa, 0.0, "{:?}", fusion_time_align(&f));
    assert!((-1.25..=-0.75).contains(&sb), "{:?}", fusion_time_align(&f));
}

// REQ: OA-TRK-491
#[test]
fn a_radar_fed_late_for_five_minutes_is_left_alone_again_after() {
    let (f, _) = two_radars(&Case {
        speed: 80.0,
        run_s: 3_600,
        late: |t| if (600..900).contains(&t) { 1.5 } else { 0.0 },
        adsb_until_s: 0,
        told: None,
    });
    assert_eq!(shifts(&f), (0.0, 0.0), "{:?}", fusion_time_align(&f));
}

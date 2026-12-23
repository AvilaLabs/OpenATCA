//! Tests of address adoption (OA-TRK-443): each decision is made on both sides of every
//! comparison, with the values worked out by hand in the comments.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

use super::addr_adopt::{
    adopt_new_bucket, adopt_on_report, adsb_fresh, code_agrees, follow, held_fresh, inside_gate,
    note_ambiguous, record, renamed, retire_ready, rows_agree, takeable, AdoptState,
};
use super::tests::{make_fusion as make_fusion_off, SITE};
use super::*;
use crate::assoc::Pair;
use crate::fusion_params::{
    ADOPT_ADSB_AGE_NS, ADOPT_ALT_FT, ADOPT_CHI2, ADOPT_CODE_AGE_NS, ADOPT_LOG_MAX, ADOPT_MAX_M,
    ADOPT_PAIRS_MAX, ADOPT_PAIR_AGE_NS, ADOPT_RENAMES_MAX, ADOPT_RUN,
};
use crate::shell::tracker::tracker_live;
use crate::types::{output_len, M_HAS_VEL, NO_IDENT};
use oa_track_core::{tracker_held_code, tracker_retire};

const NS: i64 = 1_000_000_000;

/// A fusion with the adoption turned on, as its consumer would.
pub(super) fn make_fusion(mutate: impl Fn(&mut FusionConfig)) -> Fusion {
    let mut f = make_fusion_off(mutate);
    fusion_set_addr_adopt(&mut f, true);
    f
}
const ADDR: u32 = 0xA1_2345;
const CODE: u16 = 0o4321;

pub(super) fn live_keys(f: &Fusion) -> Vec<u32> {
    tracker_live(&f.tracker)
        .into_iter()
        .map(|(k, _)| k)
        .collect()
}

fn radar_keys(f: &Fusion) -> Vec<u32> {
    live_keys(f)
        .into_iter()
        .filter(|&k| k >= KEY_RADAR_BASE)
        .collect()
}

/// Where the test aircraft is at `t_s`, in the plane of the site: it starts 40 km east and 20 km
/// north and flies east at 100 m/s, `dy` metres north of that line.
fn place(t_s: f64, dy: f64) -> (f64, f64) {
    (40_000.0 + 100.0 * t_s, 20_000.0 + dy)
}

pub(super) fn lat_lon(x: f64, y: f64) -> (f64, f64) {
    let frame = oa_geo::aeqd::frame_new(SITE.lat_deg, SITE.lon_deg);
    oa_geo::aeqd::unproject(&frame, x, y).unwrap()
}

/// A noiseless plot of the aircraft at the scan `k` (4.8 s apart), `dy` metres north of the line.
fn plot(k: i64, dy: f64, alt_ft: i32, code: u16) -> RadarPlot {
    let g = radar_geom(&SITE);
    let t_ns = k * SITE.period_ns;
    let (x, y) = place(t_ns as f64 / 1e9, dy);
    let (lat, lon) = lat_lon(x, y);
    let (rho, az) = polar_of(&g, lat, lon, f64::from(alt_ft) * FT_M);
    RadarPlot {
        time_ns: t_ns,
        range_m: rho,
        az_deg: az,
        alt_ft,
        addr: NO_ADDR,
        label: NO_ADDR,
        mode_a: code,
        primary_only: false,
    }
}

/// An ADS-B report at `t_s`, `dy` metres north of the line, of `addr`.
pub(super) fn report(addr: u32, t_s: f64, dy: f64, alt_ft: i32, code: u16) -> Measurement {
    let (x, y) = place(t_s, dy);
    let (lat, lon) = lat_lon(x, y);
    Measurement {
        toa_ns: (t_s * 1e9) as i64,
        pos_cov_m2: [100.0, 0.0, 100.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: 100.0,
        vel_north_mps: 0.0,
        lat_e7: (lat * 1e7).round() as i32,
        lon_e7: (lon * 1e7).round() as i32,
        alt_ft,
        vrate_fpm: 0,
        addr,
        alt_quant_ft: 25,
        sensor: 7,
        ident: code,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// Feeds the inputs in time order, a second at a time.
fn run(f: &mut Fusion, plots: &[RadarPlot], adsb: &[Measurement]) -> TrackOutput {
    let mut out = output_new(1 << 18);
    let end = plots
        .iter()
        .map(|p| p.time_ns)
        .chain(adsb.iter().map(|m| m.toa_ns))
        .max()
        .unwrap_or(0);
    let (mut pi, mut ai) = (0, 0);
    while pi < plots.len() || ai < adsb.len() {
        let tp = plots.get(pi).map_or(i64::MAX, |p| p.time_ns);
        let ta = adsb.get(ai).map_or(i64::MAX, |m| m.toa_ns);
        if tp <= ta {
            fusion_plots(f, 0, &plots[pi..=pi]);
            pi += 1;
            fusion_advance(f, tp, &mut out);
        } else {
            fusion_adsb(f, &adsb[ai]);
            ai += 1;
            fusion_advance(f, ta, &mut out);
        }
    }
    // Advanced past the last input, not finished: finishing ends every track.
    fusion_advance(f, end + 2 * NS, &mut out);
    out
}

/// Radar scans 0..=`last` of the aircraft, with the radar's code and altitude.
pub(super) fn scans(last: i64, dy: f64, alt_ft: i32, code: u16) -> Vec<RadarPlot> {
    (0..=last).map(|k| plot(k, dy, alt_ft, code)).collect()
}

/// The first report of an address, at 60 s, after the radar track is up (confirmed by the third
/// plot at 9.6 s). A second report a second later and a plot after it let the tracker use it.
fn first_report_world(
    plot_code: u16,
    ads_code: u16,
    ads_alt: i32,
    ads_dy: f64,
    mutate: impl Fn(&mut Fusion),
) -> (Fusion, TrackOutput) {
    let mut f = make_fusion(|_| {});
    mutate(&mut f);
    let plots = scans(14, 0.0, 20_000, plot_code);
    let adsb = [
        report(ADDR, 60.0, ads_dy, ads_alt, ads_code),
        report(ADDR, 61.0, ads_dy, ads_alt, ads_code),
    ];
    let out = run(&mut f, &plots, &adsb);
    (f, out)
}

// REQ: OA-TRK-443
#[test]
fn the_constants_have_the_values_the_requirement_states() {
    assert_eq!(ADOPT_CHI2, 9.21);
    assert_eq!(ADOPT_MAX_M, 1_852.0);
    assert_eq!(ADOPT_ALT_FT, 300.0);
    assert_eq!(ADOPT_RUN, 3);
    assert_eq!(ADOPT_PAIRS_MAX, 48);
    assert_eq!(ADOPT_RENAMES_MAX, 4);
    assert_eq!(ADOPT_LOG_MAX, 32);
    assert_eq!(ADOPT_PAIR_AGE_NS, 36_000_000_000);
}

/// The agreement of two test rows by the code and conflict they carry.
fn agree(a: &OutRow, b: &OutRow) -> bool {
    rows_agree(
        (a.ident, a.ident_conflict),
        a,
        (b.ident, b.ident_conflict),
        b,
    )
}

fn row(code: u16, alt: f32) -> OutRow {
    OutRow {
        t_ns: 0,
        addr: KEY_RADAR_BASE + 1,
        ident: code,
        ident_ns: 0,
        ident_conflict: 0,
        lat_e7: 400_000_000,
        lon_e7: 100_000_000,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        pos_cov_m2: [100.0, 0.0, 100.0],
        vel_cov_m2s2: [0.0; 3],
        turn_rate_rps: 0.0,
        alt_ft: alt,
        alt_var_ft2: 0.0,
        vrate_fpm: 0.0,
        vrate_var_fps2: 0.0,
        mu_h: [1.0, 0.0],
        mu_v: [1.0, 0.0],
        flags: O_HAS_ALT,
    }
}

// REQ: OA-TRK-443
#[test]
fn two_rows_agree_on_one_discrete_code_and_a_mode_c_within_300_feet() {
    let a = row(CODE, 20_000.0);
    assert!(agree(&a, &row(CODE, 20_000.0)));
    // The altitude: 300 ft apart agrees (the comparison is at most), 300.5 ft does not, on each side.
    assert!(agree(&a, &row(CODE, 20_300.0)));
    assert!(agree(&a, &row(CODE, 19_700.0)));
    assert!(!agree(&a, &row(CODE, 20_300.5)));
    assert!(!agree(&a, &row(CODE, 19_699.5)));
    // Another code never agrees, and neither does no code, a code that is not discrete (1200, 7000,
    // 1000, 2000 and the emergency codes all end in 00) or a conflict mark on either row.
    assert!(!agree(&a, &row(0o4322, 20_000.0)));
    // The code half alone: equal and discrete, equal and not discrete, absent, differing, conflicting.
    assert!(code_agrees((CODE, 0), (CODE, 0)));
    assert!(!code_agrees((CODE, 0), (CODE, 1)));
    assert!(!code_agrees((CODE, 1), (CODE, 0)));
    assert!(!code_agrees((CODE, 0), (0o4322, 0)));
    assert!(!code_agrees((0o4300, 0), (0o4300, 0)));
    assert!(!code_agrees((NO_IDENT, 0), (NO_IDENT, 0)));
    for code in [0o1200, 0o7000, 0o1000, 0o2000, 0o7500, 0o7600, 0o7700] {
        assert!(
            !agree(&row(code, 20_000.0), &row(code, 20_000.0)),
            "{code:o}"
        );
    }
    assert!(!agree(&row(NO_IDENT, 20_000.0), &row(NO_IDENT, 20_000.0)));
    let mut c = row(CODE, 20_000.0);
    c.ident_conflict = 1;
    assert!(!agree(&a, &c));
    assert!(!agree(&c, &a));
    // A row with no altitude never agrees.
    let mut n = row(CODE, 20_000.0);
    n.flags = 0;
    assert!(!agree(&a, &n));
    assert!(!agree(&n, &a));
}

fn offset_report(row: &OutRow, north_m: f64, cov: f32) -> Measurement {
    let mut m = report(ADDR, 0.0, 0.0, 20_000, CODE);
    m.pos_cov_m2 = [cov, 0.0, cov];
    m.lat_e7 = row.lat_e7 + (north_m / 0.011_119_5).round() as i32;
    m.lon_e7 = row.lon_e7;
    m
}

// REQ: OA-TRK-443
#[test]
fn a_report_is_inside_the_gate_by_chi_square_and_by_distance() {
    // Row covariance 100 and report covariance 100 sum to 200 per axis, so the chi-square of an
    // offset d north is d*d/200 and 9.21 is reached at d = sqrt(1842) = 42.92 m.
    let r = row(CODE, 20_000.0);
    assert!(inside_gate(&r, &offset_report(&r, 0.0, 100.0)));
    assert!(inside_gate(&r, &offset_report(&r, 42.0, 100.0)));
    assert!(!inside_gate(&r, &offset_report(&r, 44.0, 100.0)));
    // A huge covariance passes the chi-square at any offset, and the distance bound stops it:
    // 1,850 m is inside and 1,860 m is outside (1 NM, 1,852 m).
    assert!(inside_gate(&r, &offset_report(&r, 1_850.0, 1.0e9)));
    assert!(!inside_gate(&r, &offset_report(&r, 1_860.0, 1.0e9)));
    // A covariance that is not positive definite gives no gate.
    let mut bad = row(CODE, 20_000.0);
    bad.pos_cov_m2 = [0.0; 3];
    assert!(!inside_gate(&bad, &offset_report(&bad, 0.0, 0.0)));
}

// REQ: OA-TRK-443
#[test]
fn only_an_icao_address_without_a_track_reported_with_a_discrete_code_and_an_altitude_is_takeable()
{
    let f = make_fusion(|_| {});
    let m = report(ADDR, 1.0, 0.0, 20_000, CODE);
    assert!(takeable(&f, &m));
    let mut x = m;
    x.addr = KEY_RADAR_BASE;
    assert!(!takeable(&f, &x));
    x.addr = ADDR | (1 << 24);
    assert!(!takeable(&f, &x));
    x = m;
    x.ident = NO_IDENT;
    assert!(!takeable(&f, &x));
    x.ident = 0o1200;
    assert!(!takeable(&f, &x));
    x = m;
    x.alt_ft = NONE_I32;
    assert!(!takeable(&f, &x));
    // An address that has a live track is never takeable.
    let mut g = make_fusion(|_| {});
    let mut out = output_new(1 << 16);
    for k in 0..4 {
        fusion_adsb(&mut g, &report(ADDR, f64::from(k), 0.0, 20_000, CODE));
        fusion_advance(&mut g, i64::from(k) * NS, &mut out);
    }
    assert!(tracker_has_key(&g.tracker, ADDR));
    assert!(!takeable(&g, &m));
}

// REQ: OA-TRK-443
#[test]
fn a_report_inside_the_gate_with_the_same_code_and_altitude_gives_the_radar_track_its_address() {
    let (f, out) = first_report_world(CODE, CODE, 20_000, 0.0, |_| {});
    let st = fusion_stats(&f);
    assert_eq!(
        (st.adopt_taken, st.adopt_two_or_more, st.adopt_retired),
        (1, 0, 0)
    );
    let recs = fusion_adoptions(&f);
    assert_eq!(recs.len(), 1);
    let rec = recs[0];
    assert_eq!((rec.kind, rec.addr), (ADOPT_TAKEN, ADDR));
    assert!(rec.radar_key >= KEY_RADAR_BASE);
    assert_eq!(rec.t_ns, 60 * NS);
    assert_eq!(rec.radar, 0);
    assert_eq!(rec.first_ns, fusion_radar_tracks(&f)[0].first_ns);
    assert_eq!(rec.confirm_ns, fusion_radar_tracks(&f)[0].confirm_ns);
    // One track, under the address; the radar key is gone and none other started.
    assert_eq!(live_keys(&f), vec![ADDR]);
    assert_eq!(fusion_radar_tracks(&f).len(), 1);
    // The rows of the track change key at the adoption: radar key before, address after, and no
    // other key ever.
    let keys: std::collections::BTreeSet<u32> = out.addr.iter().copied().collect();
    assert_eq!(
        keys,
        std::collections::BTreeSet::from([rec.radar_key, ADDR])
    );
    assert!(output_len(&out) > 20);
    let last_radar = (0..out.addr.len())
        .filter(|&i| out.addr[i] == rec.radar_key)
        .map(|i| out.t_ns[i])
        .max()
        .unwrap();
    let first_addr = (0..out.addr.len())
        .filter(|&i| out.addr[i] == ADDR)
        .map(|i| out.t_ns[i])
        .min()
        .unwrap();
    assert!(last_radar < first_addr, "{last_radar} {first_addr}");
    // The plots after the adoption were applied to the address, none to the old key.
    let log = fusion_assign_log(&f);
    let after = |k: u32| {
        (0..log.key.len())
            .filter(|&i| log.key[i] == k && log.t_ns[i] > 60 * NS)
            .count()
    };
    assert!(after(ADDR) >= 1);
    assert_eq!(after(rec.radar_key), 0);
}

// REQ: OA-TRK-443
#[test]
fn nothing_is_taken_across_a_code_that_differs_is_not_discrete_or_is_missing() {
    for ads in [0o4322, 0o1200, 0o7700, NO_IDENT] {
        let (f, _) = first_report_world(CODE, ads, 20_000, 0.0, |_| {});
        assert_eq!(fusion_stats(&f).adopt_taken, 0, "code {ads:o}");
        assert!(fusion_adoptions(&f).is_empty());
        // The address starts its own track beside the radar one.
        assert!(live_keys(&f).contains(&ADDR), "code {ads:o}");
        assert_eq!(radar_keys(&f).len(), 1);
    }
    // The radar's code not discrete: the same.
    let (f, _) = first_report_world(0o1200, 0o1200, 20_000, 0.0, |_| {});
    assert_eq!(fusion_stats(&f).adopt_taken, 0);
}

// REQ: OA-TRK-443
#[test]
fn nothing_is_taken_when_the_altitudes_differ_by_more_than_300_feet() {
    let (f, _) = first_report_world(CODE, CODE, 20_300, 0.0, |_| {});
    assert_eq!(
        fusion_stats(&f).adopt_taken,
        1,
        "300 ft apart is within the slack"
    );
    let (f, _) = first_report_world(CODE, CODE, 20_400, 0.0, |_| {});
    assert_eq!(fusion_stats(&f).adopt_taken, 0, "400 ft apart is not");
    assert!(live_keys(&f).contains(&ADDR));
    assert_eq!(radar_keys(&f).len(), 1);
    let (f, _) = first_report_world(CODE, CODE, 19_600, 0.0, |_| {});
    assert_eq!(
        fusion_stats(&f).adopt_taken,
        0,
        "400 ft below is not either"
    );
}

// REQ: OA-TRK-443
#[test]
fn nothing_is_taken_when_the_report_is_outside_the_gate() {
    let (f, _) = first_report_world(CODE, CODE, 20_000, 3_000.0, |_| {});
    assert_eq!(fusion_stats(&f).adopt_taken, 0);
    assert!(live_keys(&f).contains(&ADDR));
}

// REQ: OA-TRK-443
#[test]
fn with_the_adoption_off_the_address_starts_its_own_track() {
    let (f, _) = first_report_world(CODE, CODE, 20_000, 0.0, |f| fusion_set_addr_adopt(f, false));
    assert_eq!(fusion_stats(&f).adopt_taken, 0);
    assert!(fusion_adoptions(&f).is_empty());
    assert_eq!(fusion_addr_adopt_bytes(&f), 0);
    assert!(live_keys(&f).contains(&ADDR));
}

// REQ: OA-TRK-443
#[test]
fn a_report_that_is_not_takeable_or_met_with_the_adoption_off_is_not_searched_for() {
    let r = report(ADDR, 12.0, 0.0, 20_000, CODE);
    // Off: a takeable report with a candidate in the gate changes no count (not even the refusal
    // for want of room in a record that does not exist).
    let mut off = make_fusion_off(|_| {});
    live_track(&mut off, R, CODE, 20_000);
    adopt_on_report(&mut off, &r);
    let st = fusion_stats(&off);
    assert_eq!(
        (st.adopt_taken, st.adopt_log_full, st.adopt_renames_full),
        (0, 0, 0)
    );
    assert!(tracker_has_key(&off.tracker, R) && !tracker_has_key(&off.tracker, ADDR));
    // On: a report that is not takeable uses none of the bucket's searches and counts nothing,
    // with a blocker in its gate.
    let mut on = make_fusion(|_| {});
    live_track(&mut on, R, CODE, 20_000);
    live_track(&mut on, 0xA2_0000, CODE, 20_000);
    let left = on.adopt.as_ref().map(AdoptState::scans_left_for_test);
    let mut x = r;
    x.ident = NO_IDENT;
    adopt_on_report(&mut on, &x);
    assert_eq!(on.adopt.as_ref().map(AdoptState::scans_left_for_test), left);
    assert_eq!(on.stats.adopt_blocked, 0);
}

// REQ: OA-TRK-443
#[test]
fn two_radar_tracks_that_both_qualify_take_nothing() {
    // Two aircraft 30 m apart on one code, one radar-born track each: both are inside the gate of
    // the report, with the same code and altitude, so the report takes neither.
    let mut f = make_fusion(|_| {});
    let mut plots = scans(14, 0.0, 20_000, CODE);
    plots.extend(scans(14, 30.0, 20_000, CODE).into_iter().map(|mut p| {
        p.time_ns += 100_000_000;
        p
    }));
    plots.sort_by_key(|p| p.time_ns);
    let adsb = [
        report(ADDR, 60.0, 15.0, 20_000, CODE),
        report(ADDR, 61.0, 15.0, 20_000, CODE),
    ];
    run(&mut f, &plots, &adsb);
    let st = fusion_stats(&f);
    assert_eq!(st.adopt_taken, 0);
    assert_eq!(st.adopt_two_or_more, 1);
    assert_eq!(radar_keys(&f).len(), 2);
    assert!(live_keys(&f).contains(&ADDR));
}

// REQ: OA-TRK-443
#[test]
fn an_address_that_already_has_a_track_is_never_taken_by_a_radar_track() {
    // The address has a confirmed track of its own (reports without a code), the radar track comes
    // later; a report with the code arrives inside the radar track's gate.
    let mut f = make_fusion(|_| {});
    let plots = scans(14, 0.0, 20_000, CODE);
    let mut adsb: Vec<Measurement> = (0..4)
        .map(|k| report(ADDR, 50.0 + f64::from(k), 0.0, 20_000, NO_IDENT))
        .collect();
    adsb.push(report(ADDR, 60.0, 0.0, 20_000, CODE));
    run(&mut f, &plots, &adsb);
    assert_eq!(fusion_stats(&f).adopt_taken, 0);
    assert!(live_keys(&f).contains(&ADDR));
}

// ---- retiring into the address track ---------------------------------------------------------

/// Scans of the aircraft from the start, and an address that begins to report at 12 s: without a
/// code first (so nothing is taken), with `ads_code` from 16 s on, every second until 70 s.
fn pair_world(
    plot_code: u16,
    ads_code: u16,
    ads_alt: i32,
    extra_line: bool,
) -> (Fusion, TrackOutput) {
    let mut f = make_fusion(|_| {});
    let mut plots = scans(14, 0.0, 20_000, plot_code);
    if extra_line {
        plots.extend(scans(14, 40.0, 20_000, plot_code).into_iter().map(|mut p| {
            p.time_ns += 100_000_000;
            p
        }));
        plots.sort_by_key(|p| p.time_ns);
    }
    let adsb: Vec<Measurement> = (12..=66)
        .map(|s| {
            let code = if s < 16 { NO_IDENT } else { ads_code };
            report(ADDR, f64::from(s), 0.0, ads_alt, code)
        })
        .collect();
    let out = run(&mut f, &plots, &adsb);
    (f, out)
}

// REQ: OA-TRK-443
#[test]
fn a_radar_track_and_an_address_track_that_agree_through_three_ambiguous_plots_become_one() {
    let (f, out) = pair_world(CODE, CODE, 20_000, false);
    let st = fusion_stats(&f);
    assert_eq!((st.adopt_taken, st.adopt_retired), (0, 1), "{st:?}");
    let rec = *fusion_adoptions(&f).last().unwrap();
    assert_eq!((rec.kind, rec.addr), (ADOPT_RETIRED, ADDR));
    assert!(rec.radar_key >= KEY_RADAR_BASE);
    assert_eq!(rec.radar, 0);
    // The radar-born track is gone; the address track stays and carries on.
    assert_eq!(live_keys(&f), vec![ADDR]);
    let last_radar_row = (0..out.addr.len())
        .filter(|&i| out.addr[i] == rec.radar_key)
        .map(|i| out.t_ns[i])
        .max()
        .unwrap();
    assert!(last_radar_row <= rec.t_ns, "{last_radar_row} {}", rec.t_ns);
    // No radar key began after the retirement.
    assert_eq!(fusion_radar_tracks(&f).len(), 1);
}

// REQ: OA-TRK-443
#[test]
fn a_pair_that_disagrees_in_code_or_altitude_is_not_retired() {
    let (f, _) = pair_world(CODE, 0o4322, 20_000, false);
    assert_eq!(fusion_stats(&f).adopt_retired, 0);
    assert_eq!(
        fusion_stats(&f).adopt_retire_refused,
        0,
        "no track is no recheck"
    );
    assert!(fusion_adoptions(&f).is_empty());
    let (f, _) = pair_world(CODE, CODE, 20_400, false);
    assert_eq!(fusion_stats(&f).adopt_retired, 0);
    let (f, _) = pair_world(0o1200, 0o1200, 20_000, false);
    assert_eq!(fusion_stats(&f).adopt_retired, 0);
}

// REQ: OA-TRK-443
#[test]
fn with_the_adoption_off_a_pair_is_never_retired() {
    let mut f = make_fusion(|_| {});
    fusion_set_addr_adopt(&mut f, false);
    let plots = scans(14, 0.0, 20_000, CODE);
    let adsb: Vec<Measurement> = (12..=66)
        .map(|s| {
            report(
                ADDR,
                f64::from(s),
                0.0,
                20_000,
                if s < 16 { NO_IDENT } else { CODE },
            )
        })
        .collect();
    run(&mut f, &plots, &adsb);
    assert_eq!(fusion_stats(&f).adopt_retired, 0);
    assert!(fusion_adoptions(&f).is_empty());
}

// ---- the followed pairs ----------------------------------------------------------------------

fn state_pairs(f: &Fusion) -> Vec<(u32, u32, u8, i64)> {
    f.adopt.as_ref().unwrap().pairs_view()
}

const R: u32 = KEY_RADAR_BASE + 5;
const NEW: u32 = KEY_RADAR_BASE + 200;

// REQ: OA-TRK-443
#[test]
fn a_pair_counts_one_per_distinct_time_and_forgets_at_a_disagreement_or_after_36_seconds() {
    let mut f = make_fusion(|_| {});
    follow(&mut f, 10 * NS, R, ADDR, true);
    assert_eq!(state_pairs(&f), vec![(R, ADDR, 1, 10 * NS)]);
    // The same time again, or an earlier one, counts nothing.
    follow(&mut f, 10 * NS, R, ADDR, true);
    follow(&mut f, 9 * NS, R, ADDR, true);
    assert_eq!(state_pairs(&f), vec![(R, ADDR, 1, 10 * NS)]);
    follow(&mut f, 12 * NS, R, ADDR, true);
    assert_eq!(state_pairs(&f), vec![(R, ADDR, 2, 12 * NS)]);
    // Exactly 36 s after the last time still continues; 1 ns more starts again.
    follow(&mut f, 12 * NS + ADOPT_PAIR_AGE_NS, R, ADDR, true);
    assert_eq!(state_pairs(&f)[0].2, 3);
    follow(&mut f, 12 * NS + 2 * ADOPT_PAIR_AGE_NS + 1, R, ADDR, true);
    assert_eq!(state_pairs(&f)[0].2, 1);
    // A disagreement forgets it.
    follow(&mut f, 100 * NS, R, ADDR, false);
    assert!(state_pairs(&f).is_empty());
    follow(&mut f, 100 * NS, R, ADDR, false);
    assert!(state_pairs(&f).is_empty());
}

// REQ: OA-TRK-443
#[test]
fn a_full_table_drops_pairs_older_than_36_seconds_and_counts_the_one_it_cannot_keep() {
    let mut f = make_fusion(|_| {});
    for i in 0..ADOPT_PAIRS_MAX as u32 {
        follow(&mut f, 10 * NS, KEY_RADAR_BASE + i, ADDR, true);
    }
    assert_eq!(state_pairs(&f).len(), ADOPT_PAIRS_MAX);
    // Full of recent pairs: the next is not kept, and counted.
    follow(&mut f, 20 * NS, KEY_RADAR_BASE + 99, ADDR, true);
    assert_eq!(state_pairs(&f).len(), ADOPT_PAIRS_MAX);
    assert_eq!(f.stats.adopt_pair_full, 1);
    // Exactly 36 s later the old pairs are still recent; after more they are dropped for it.
    follow(&mut f, 10 * NS + ADOPT_PAIR_AGE_NS, NEW, ADDR, true);
    assert_eq!(f.stats.adopt_pair_full, 2);
    follow(&mut f, 10 * NS + ADOPT_PAIR_AGE_NS + 1, NEW, ADDR, true);
    assert_eq!(f.stats.adopt_pair_full, 2);
    assert_eq!(
        state_pairs(&f),
        vec![(NEW, ADDR, 1, 10 * NS + ADOPT_PAIR_AGE_NS + 1)]
    );
}

// REQ: OA-TRK-443
#[test]
fn a_pair_retires_at_exactly_the_third_agreeing_time_and_only_when_both_tracks_are_live() {
    let mut f = make_fusion(|_| {});
    // Two radar tracks' worth of state is not needed: with neither track live, a ready pair is
    // only dropped.
    for k in 1..=2 {
        follow(&mut f, k * 5 * NS, R, ADDR, true);
    }
    retire_ready(&mut f, 15 * NS);
    assert_eq!(state_pairs(&f).len(), 1, "two is not ready");
    follow(&mut f, 15 * NS, R, ADDR, true);
    assert_eq!(state_pairs(&f)[0].2, 3);
    retire_ready(&mut f, 15 * NS);
    assert!(state_pairs(&f).is_empty());
    assert_eq!(fusion_stats(&f).adopt_retired, 0);
    assert!(fusion_adoptions(&f).is_empty());
}

// REQ: OA-TRK-443
#[test]
fn the_record_keeps_its_capacity_and_counts_what_does_not_fit() {
    let mut f = make_fusion(|_| {});
    let cap = f.adopt.as_ref().unwrap().log_capacity();
    assert_eq!(cap, ADOPT_LOG_MAX);
    for i in 0..ADOPT_LOG_MAX {
        record(&mut f, ADOPT_TAKEN, R, ADDR, i as i64);
    }
    assert_eq!(fusion_adoptions(&f).len(), ADOPT_LOG_MAX);
    assert_eq!(f.stats.adopt_log_full, 0);
    record(&mut f, ADOPT_RETIRED, R, ADDR, -1);
    assert_eq!(fusion_adoptions(&f).len(), ADOPT_LOG_MAX);
    assert_eq!(f.stats.adopt_log_full, 1);
    assert_eq!(
        fusion_adoptions(&f)[ADOPT_LOG_MAX - 1].t_ns,
        (ADOPT_LOG_MAX - 1) as i64
    );
    // Clearing keeps the capacity and reads empty.
    fusion_clear_adoptions(&mut f);
    assert!(fusion_adoptions(&f).is_empty());
    assert_eq!(f.adopt.as_ref().unwrap().log_capacity(), ADOPT_LOG_MAX);
}

// ---- the competitor of an ambiguous plot -----------------------------------------------------

/// A live track of `key` at the test aircraft's place, holding `code`, with three reports.
fn live_track(f: &mut Fusion, key: u32, code: u16, alt_ft: i32) {
    live_track_at(f, key, code, alt_ft, 10.0, 0.0);
}

/// The same, with the three reports at `t0`, `t0 + 1` and `t0 + 2` seconds, `dy` metres north of
/// the line.
fn live_track_at(f: &mut Fusion, key: u32, code: u16, alt_ft: i32, t0: f64, dy: f64) {
    let mut out = output_new(1 << 12);
    for s in 0..3 {
        let mut m = report(key, t0 + f64::from(s), dy, alt_ft, code);
        m.addr = key;
        tracker_update(&mut f.tracker, &m, &mut out);
    }
    assert!(tracker_is_confirmed(&f.tracker, key), "{key:x}");
    if key < KEY_RADAR_BASE {
        // An address track has had ADS-B reports, the last of them at the third.
        note_adsb(f, key, ((t0 + 2.0) * 1e9) as i64);
    }
}

/// The ADS-B history the fusion keeps of an address: the newest report at `t_ns`.
fn note_adsb(f: &mut Fusion, key: u32, t_ns: i64) {
    f.keyinfo.insert(
        key,
        KeyInfo {
            last_adsb_ns: t_ns,
            adsb_n: 3,
            direct_n: 0,
            high_integrity: true,
            code_mismatch: 0,
        },
    );
}

/// The pair of a plot with a track: its cost, and the information the association keeps.
fn pair_of(f: &Fusion, key: u32, plot: u32, cost: f64, index: u32) -> (Pair, PairInfo) {
    let mut m = report(key, 12.0, 0.0, 20_000, NO_IDENT);
    m.addr = key;
    let row = tracker_predict_checked(&f.tracker, key, 12 * NS).unwrap().0;
    (
        Pair {
            track: index,
            plot,
            cost,
        },
        PairInfo { m, row },
    )
}

fn ambiguous_world(keys: &[(u32, u16, i32)]) -> (Fusion, Vec<Pair>, Vec<PairInfo>) {
    let mut f = make_fusion(|_| {});
    let mut pairs = Vec::new();
    let mut infos = Vec::new();
    for &(key, code, alt) in keys {
        live_track(&mut f, key, code, alt);
    }
    for (i, &(key, _, _)) in keys.iter().enumerate() {
        let (p, n) = pair_of(&f, key, 0, 1.0 + i as f64, i as u32);
        pairs.push(p);
        infos.push(n);
    }
    (f, pairs, infos)
}

fn note(f: &mut Fusion, t_ns: i64, pairs: &[Pair], infos: &[PairInfo]) {
    note_ambiguous(f, t_ns, 0, 0, pairs, infos);
}

// REQ: OA-TRK-443
#[test]
fn an_ambiguous_plot_between_a_radar_track_and_an_address_track_that_agree_is_followed() {
    let (mut f, pairs, infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_300)]);
    note(&mut f, 10 * NS, &pairs, &infos);
    assert_eq!(state_pairs(&f), vec![(R, ADDR, 1, 10 * NS)]);
    // The assigned track may be either of the two: the same pair.
    let (mut g, pairs, infos) = ambiguous_world(&[(ADDR, CODE, 20_000), (R, CODE, 20_300)]);
    note(&mut g, 10 * NS, &pairs, &infos);
    assert_eq!(state_pairs(&g), vec![(R, ADDR, 1, 10 * NS)]);
}

// REQ: OA-TRK-443
#[test]
fn a_third_track_in_the_gate_of_the_plot_forgets_the_pair() {
    let (mut f, mut pairs, mut infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    note(&mut f, 10 * NS, &pairs, &infos);
    assert_eq!(state_pairs(&f).len(), 1);
    live_track(&mut f, KEY_RADAR_BASE + 9, CODE, 20_000);
    let (p, n) = pair_of(&f, KEY_RADAR_BASE + 9, 0, 3.0, 2);
    pairs.push(p);
    infos.push(n);
    note(&mut f, 12 * NS, &pairs, &infos);
    assert!(state_pairs(&f).is_empty());
    // A pair of another plot does not count as a competitor of this plot.
    let (mut g, mut pairs, mut infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    live_track(&mut g, KEY_RADAR_BASE + 9, CODE, 20_000);
    let (p, n) = pair_of(&g, KEY_RADAR_BASE + 9, 1, 3.0, 2);
    pairs.push(p);
    infos.push(n);
    note(&mut g, 10 * NS, &pairs, &infos);
    assert_eq!(state_pairs(&g).len(), 1);
}

// REQ: OA-TRK-443
#[test]
fn a_third_pair_of_the_plot_in_any_cost_order_stops_the_pair() {
    // The plot is assigned R (cost 1); two others cost 5 (the address) and 3 (a track of another
    // address): there is a third track and the pair is not followed.
    let (mut f, mut pairs, mut infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    pairs[1].cost = 5.0;
    live_track(&mut f, 0xA2_0000, 0o1234, 20_000);
    let (p, n) = pair_of(&f, 0xA2_0000, 0, 3.0, 2);
    pairs.push(p);
    infos.push(n);
    note(&mut f, 10 * NS, &pairs, &infos);
    assert!(state_pairs(&f).is_empty());
}

// REQ: OA-TRK-443
#[test]
fn a_pair_that_does_not_agree_or_is_not_a_radar_track_and_an_address_is_not_followed() {
    // Another code, an altitude 400 ft off, a code that is not discrete.
    for keys in [
        [(R, CODE, 20_000), (ADDR, 0o4322, 20_000)],
        [(R, CODE, 20_000), (ADDR, CODE, 20_400)],
        [(R, 0o1200, 20_000), (ADDR, 0o1200, 20_000)],
        [(R, 0o7700, 20_000), (ADDR, 0o7700, 20_000)],
    ] {
        let (mut f, pairs, infos) = ambiguous_world(&keys);
        // A pair already followed is forgotten by the disagreement.
        follow(&mut f, 5 * NS, R, ADDR, true);
        note(&mut f, 10 * NS, &pairs, &infos);
        assert!(state_pairs(&f).is_empty(), "{keys:?}");
    }
    // Two address tracks, two radar tracks, and a non-ICAO address: nothing followed.
    for keys in [
        [(ADDR, CODE, 20_000), (0xA2_0000, CODE, 20_000)],
        [(R, CODE, 20_000), (KEY_RADAR_BASE + 9, CODE, 20_000)],
        [(R, CODE, 20_000), (ADDR | (1 << 24), CODE, 20_000)],
    ] {
        let (mut f, pairs, infos) = ambiguous_world(&keys);
        note(&mut f, 10 * NS, &pairs, &infos);
        assert!(state_pairs(&f).is_empty(), "{keys:?}");
    }
    // A plot with only one pair has no competitor.
    let (mut f, pairs, infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    note(&mut f, 10 * NS, &pairs[..1], &infos[..1]);
    assert!(state_pairs(&f).is_empty());
}

// REQ: OA-TRK-443
#[test]
fn reading_the_pairs_is_charged_to_the_bucket_and_skipped_and_counted_beyond_it() {
    let (mut f, pairs, infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    // Two pairs read: the budget goes down by two a plot, and a plot that does not fit is skipped.
    f.adopt.as_mut().unwrap().set_reads_left_for_test(3);
    note(&mut f, 10 * NS, &pairs, &infos);
    assert_eq!(f.adopt.as_ref().unwrap().reads_left_for_test(), 1);
    assert_eq!(state_pairs(&f).len(), 1);
    assert_eq!(f.stats.adopt_scan_deferred, 0);
    note(&mut f, 12 * NS, &pairs, &infos);
    assert_eq!(f.adopt.as_ref().unwrap().reads_left_for_test(), 1);
    assert_eq!(state_pairs(&f)[0].2, 1, "the skipped plot counted nothing");
    assert_eq!(f.stats.adopt_scan_deferred, 1);
    // A new bucket restores the budget; exactly enough reads is enough.
    adopt_new_bucket(&mut f);
    f.adopt.as_mut().unwrap().set_reads_left_for_test(2);
    note(&mut f, 12 * NS, &pairs, &infos);
    assert_eq!(f.adopt.as_ref().unwrap().reads_left_for_test(), 0);
    assert_eq!(state_pairs(&f)[0].2, 2);
}

// REQ: OA-TRK-443
#[test]
fn no_pair_is_read_while_no_address_has_had_an_adsb_report() {
    // Two radar tracks competing for a plot: nothing is an address track, so nothing is read, the
    // bucket's budget is untouched and no skip is counted even with the budget at nothing.
    let (mut f, pairs, infos) =
        ambiguous_world(&[(R, CODE, 20_000), (KEY_RADAR_BASE + 9, CODE, 20_000)]);
    assert!(f.keyinfo.is_empty());
    f.adopt.as_mut().unwrap().set_reads_left_for_test(0);
    note(&mut f, 10 * NS, &pairs, &infos);
    assert_eq!(f.adopt.as_ref().unwrap().reads_left_for_test(), 0);
    assert_eq!(f.stats.adopt_scan_deferred, 0);
    // With one address on record the pairs are read again, and a skip is counted.
    let (mut g, pairs, infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    assert_eq!(g.keyinfo.len(), 1);
    g.adopt.as_mut().unwrap().set_reads_left_for_test(0);
    note(&mut g, 10 * NS, &pairs, &infos);
    assert_eq!(g.stats.adopt_scan_deferred, 1);
}

// REQ: OA-TRK-443
#[test]
fn a_bucket_searches_for_the_address_of_at_most_32_reports() {
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    // 32 searches that find nothing (the code differs), then the 33rd is skipped and counted.
    for i in 0..32u32 {
        let mut m = report(0xA3_0000 + i, 12.0, 0.0, 20_000, 0o4322);
        m.addr = 0xA3_0000 + i;
        adopt_on_report(&mut f, &m);
    }
    assert_eq!(f.stats.adopt_scan_deferred, 0);
    assert_eq!(f.adopt.as_ref().unwrap().scans_left_for_test(), 0);
    let m = report(ADDR, 12.0, 0.0, 20_000, CODE);
    adopt_on_report(&mut f, &m);
    assert_eq!(f.stats.adopt_scan_deferred, 1);
    assert_eq!(f.stats.adopt_taken, 0);
    assert!(tracker_has_key(&f.tracker, R));
    // The next bucket searches again, and this time the report matches.
    adopt_new_bucket(&mut f);
    adopt_on_report(&mut f, &m);
    assert_eq!(f.stats.adopt_taken, 1);
    assert!(tracker_has_key(&f.tracker, ADDR));
    assert!(!tracker_has_key(&f.tracker, R));
    assert_eq!(renamed(&f, decision_for(R)).key, ADDR);
    assert_eq!(renamed(&f, decision_for(R)).m.addr, ADDR);
    assert_eq!(
        renamed(&f, decision_for(KEY_RADAR_BASE + 3)).key,
        KEY_RADAR_BASE + 3
    );
    // The renames are forgotten with the bucket.
    adopt_new_bucket(&mut f);
    assert_eq!(renamed(&f, decision_for(R)).key, R);
}

fn decision_for(key: u32) -> Decision {
    let mut m = report(key, 12.0, 0.0, 20_000, NO_IDENT);
    m.addr = key;
    Decision {
        kind: D_APPLY,
        key,
        how: HOW_ASSOC,
        m,
        resid: None,
    }
}

// REQ: OA-TRK-443
#[test]
fn a_taken_key_carries_its_plot_freshness_and_leaves_no_detector_records() {
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    note_plot_scan(&mut f, R, 0, 30 * NS);
    f.hold_run.insert((R, 0), HoldRun { run: 1, bucket: 3 });
    let m = report(ADDR, 12.0, 0.0, 20_000, CODE);
    adopt_on_report(&mut f, &m);
    assert_eq!(f.stats.adopt_taken, 1);
    assert_eq!(f.plot_scan[0].get(&(ADDR, 0)), Some(&(30 * NS)));
    assert_eq!(f.plot_scan[0].get(&(R, 0)), None);
    assert!(f.hold_run.get(&(R, 0)).is_none());
    // The track kept its state: it is confirmed under the address with the code it held.
    assert!(tracker_is_confirmed(&f.tracker, ADDR));
    assert_eq!(tracker_held_code(&f.tracker, ADDR), Some((CODE, 0)));
    assert_eq!(fusion_adoptions(&f)[0].radar_key, R);
}

// REQ: OA-TRK-443
#[test]
fn a_retired_track_leaves_no_entries_and_its_pair_is_dropped() {
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    live_track(&mut f, ADDR, CODE, 20_000);
    note_plot_scan(&mut f, R, 0, 30 * NS);
    f.hold_run.insert((R, 0), HoldRun { run: 1, bucket: 3 });
    for k in 1..=3 {
        follow(&mut f, k * 5 * NS, R, ADDR, true);
    }
    retire_ready(&mut f, 15 * NS);
    assert!(!tracker_has_key(&f.tracker, R));
    assert!(tracker_has_key(&f.tracker, ADDR));
    assert!(state_pairs(&f).is_empty());
    assert_eq!(f.plot_scan[0].get(&(R, 0)), None);
    assert!(f.hold_run.get(&(R, 0)).is_none());
    assert_eq!(f.stats.adopt_retired, 1);
    let rec = fusion_adoptions(&f)[0];
    assert_eq!(
        (rec.kind, rec.radar_key, rec.addr, rec.t_ns),
        (ADOPT_RETIRED, R, ADDR, 15 * NS)
    );
    // The address needs no track for the pair to be dropped, and the radar key no track either.
    let mut g = make_fusion(|_| {});
    live_track(&mut g, R, CODE, 20_000);
    for k in 1..=3 {
        follow(&mut g, k * 5 * NS, R, ADDR, true);
    }
    retire_ready(&mut g, 15 * NS);
    assert!(tracker_has_key(&g.tracker, R));
    assert_eq!(
        (g.stats.adopt_retired, g.stats.adopt_retire_refused),
        (0, 0)
    );
}

/// A tentative track of `key`: one report at the test aircraft's place, holding `code`.
fn tentative_track(f: &mut Fusion, key: u32, code: u16, alt_ft: i32, dy: f64) {
    let mut out = output_new(1 << 12);
    let mut m = report(key, 10.0, dy, alt_ft, code);
    m.addr = key;
    tracker_update(&mut f.tracker, &m, &mut out);
    assert!(tracker_has_key(&f.tracker, key) && !tracker_is_confirmed(&f.tracker, key));
}

// REQ: OA-TRK-443
#[test]
fn a_tentative_track_in_the_gate_blocks_the_taking_unless_its_code_or_altitude_differ() {
    let r = report(ADDR, 12.0, 0.0, 20_000, CODE);
    // One tentative track at the aircraft's place, with the same code or none: it may be the
    // aircraft, so nothing is taken and the refusal is counted.
    for code in [CODE, NO_IDENT] {
        let mut f = make_fusion(|_| {});
        live_track(&mut f, R, CODE, 20_000);
        tentative_track(&mut f, 0xA2_0000, code, 20_000, 0.0);
        adopt_on_report(&mut f, &r);
        assert_eq!(
            (f.stats.adopt_taken, f.stats.adopt_blocked),
            (0, 1),
            "{code:o}"
        );
        assert!(!tracker_has_key(&f.tracker, ADDR));
    }
    // Another discrete code, or an altitude 400 ft away, is another aircraft: the taking goes on.
    for (code, alt) in [(0o1234, 20_000), (CODE, 20_400)] {
        let mut f = make_fusion(|_| {});
        live_track(&mut f, R, CODE, 20_000);
        tentative_track(&mut f, 0xA2_0000, code, alt, 0.0);
        adopt_on_report(&mut f, &r);
        assert_eq!(
            (f.stats.adopt_taken, f.stats.adopt_blocked),
            (1, 0),
            "{code:o} {alt}"
        );
    }
    // One outside the gate (5 km north) does not block.
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    tentative_track(&mut f, 0xA2_0000, CODE, 20_000, 5_000.0);
    adopt_on_report(&mut f, &r);
    assert_eq!((f.stats.adopt_taken, f.stats.adopt_blocked), (1, 0));
}

// REQ: OA-TRK-443
#[test]
fn a_tentative_track_alone_is_never_taken() {
    // A radar-born track still tentative is not a candidate: the taking needs a confirmed one.
    let mut f = make_fusion(|_| {});
    tentative_track(&mut f, R, CODE, 20_000, 0.0);
    adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, 20_000, CODE));
    assert_eq!((f.stats.adopt_taken, f.stats.adopt_blocked), (0, 0));
    assert!(tracker_has_key(&f.tracker, R) && !tracker_has_key(&f.tracker, ADDR));
}

// REQ: OA-TRK-443
#[test]
fn a_handle_at_the_base_is_a_candidate_and_an_address_track_never_is() {
    // A radar track keyed exactly at the base takes the address.
    let mut f = make_fusion(|_| {});
    live_track(&mut f, KEY_RADAR_BASE, CODE, 20_000);
    adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, 20_000, CODE));
    assert_eq!(f.stats.adopt_taken, 1);
    assert!(tracker_has_key(&f.tracker, ADDR));
    // Another address's track in the gate with the same code and altitude may be the aircraft:
    // nothing is taken, and the refusal is counted (a formation partner's track).
    let mut g = make_fusion(|_| {});
    live_track(&mut g, R, CODE, 20_000);
    live_track(&mut g, 0xA2_0000, CODE, 20_000);
    adopt_on_report(&mut g, &report(ADDR, 12.0, 0.0, 20_000, CODE));
    assert_eq!((g.stats.adopt_taken, g.stats.adopt_blocked), (0, 1));
    assert_eq!(g.stats.adopt_two_or_more, 0);
    assert!(tracker_has_key(&g.tracker, R) && !tracker_has_key(&g.tracker, ADDR));
}

// REQ: OA-TRK-443
#[test]
fn a_track_without_an_altitude_is_not_a_candidate_and_no_candidate_is_not_two() {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 12);
    for s in 0..3 {
        let mut m = report(R, 10.0 + f64::from(s), 0.0, 0, CODE);
        m.alt_ft = NONE_I32;
        tracker_update(&mut f.tracker, &m, &mut out);
    }
    assert!(tracker_is_confirmed(&f.tracker, R));
    // The row of a track with no altitude has none (not a number), which no difference passes.
    let row = tracker_predict_checked(&f.tracker, R, 12 * NS).unwrap().0;
    assert!(row.alt_ft.is_nan());
    adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, 0, CODE));
    assert_eq!(f.stats.adopt_taken, 0);
    assert_eq!(f.stats.adopt_two_or_more, 0);
    assert!(tracker_has_key(&f.tracker, R));
}

// REQ: OA-TRK-443
#[test]
fn the_distance_bound_adds_the_squares_of_both_offsets() {
    let r = row(CODE, 20_000.0);
    let mut m = offset_report(&r, 1_000.0, 1.0e9);
    // 1,800 m east of the row: 2,059 m away, outside, though each offset alone is inside.
    let cos = oa_math::cos((f64::from(r.lat_e7) / 1.0e7).to_radians());
    m.lon_e7 = r.lon_e7 + (1_800.0 / (0.011_119_5 * cos)).round() as i32;
    assert!(!inside_gate(&r, &m));
    m.lon_e7 = r.lon_e7 + (1_200.0 / (0.011_119_5 * cos)).round() as i32;
    assert!(inside_gate(&r, &m));
}

// REQ: OA-TRK-443
#[test]
fn the_tables_reserve_what_the_adoption_counts_and_nothing_when_it_is_off() {
    let f = make_fusion(|_| {});
    let a = f.adopt.as_ref().unwrap();
    let expected = a.pairs_capacity() * AdoptState::pair_size()
        + a.offers_capacity() * AdoptState::offer_size()
        + a.log_capacity() * core::mem::size_of::<AdoptRecord>()
        + a.renames_capacity() * core::mem::size_of::<(u32, u32)>();
    assert_eq!(fusion_addr_adopt_bytes(&f), expected);
    assert!(a.log_capacity() >= ADOPT_LOG_MAX && a.renames_capacity() >= ADOPT_RENAMES_MAX);
    assert!(a.pairs_capacity() >= ADOPT_PAIRS_MAX);
    assert!(expected > 0 && AdoptState::pair_size() > 0);
    let mut g = make_fusion(|_| {});
    fusion_set_addr_adopt(&mut g, false);
    assert_eq!(fusion_addr_adopt_bytes(&g), 0);
}

// REQ: OA-TRK-443
#[test]
fn a_taken_or_retired_key_leaves_the_flagged_list_and_only_that_key() {
    const OTHER: u32 = KEY_RADAR_BASE + 9;
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    f.split.as_mut().unwrap().flagged.extend([R, OTHER]);
    adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, 20_000, CODE));
    assert_eq!(f.stats.adopt_taken, 1);
    assert_eq!(f.split.as_ref().unwrap().flagged, [OTHER]);
    let mut g = make_fusion(|_| {});
    live_track(&mut g, R, CODE, 20_000);
    live_track(&mut g, ADDR, CODE, 20_000);
    g.split.as_mut().unwrap().flagged.extend([R, OTHER]);
    for k in 1..=3 {
        follow(&mut g, k * 5 * NS, R, ADDR, true);
    }
    retire_ready(&mut g, 15 * NS);
    assert_eq!(g.stats.adopt_retired, 1);
    assert_eq!(g.split.as_ref().unwrap().flagged, [OTHER]);
}

// REQ: OA-TRK-443
#[test]
fn a_pair_retires_a_handle_at_the_base_and_never_an_address_key() {
    let mut f = make_fusion(|_| {});
    live_track(&mut f, KEY_RADAR_BASE, CODE, 20_000);
    live_track(&mut f, ADDR, CODE, 20_000);
    for k in 1..=3 {
        follow(&mut f, k * 5 * NS, KEY_RADAR_BASE, ADDR, true);
    }
    retire_ready(&mut f, 15 * NS);
    assert_eq!(f.stats.adopt_retired, 1);
    assert!(!tracker_has_key(&f.tracker, KEY_RADAR_BASE));
    // A pair whose first key is an address track is dropped and nothing ends.
    let mut g = make_fusion(|_| {});
    live_track(&mut g, 0xA2_0000, CODE, 20_000);
    live_track(&mut g, ADDR, CODE, 20_000);
    for k in 1..=3 {
        follow(&mut g, k * 5 * NS, 0xA2_0000, ADDR, true);
    }
    retire_ready(&mut g, 15 * NS);
    assert_eq!(g.stats.adopt_retired, 0);
    assert!(tracker_has_key(&g.tracker, 0xA2_0000) && tracker_has_key(&g.tracker, ADDR));
    assert!(state_pairs(&g).is_empty());
}

// REQ: OA-TRK-443
#[test]
fn a_full_record_or_a_full_bucket_refuses_the_taking_and_counts_it() {
    // The renames of the bucket full: the fifth taking is refused, the track keeps its handle.
    let mut f = make_fusion(|_| {});
    for i in 0..=ADOPT_RENAMES_MAX as u32 {
        live_track(
            &mut f,
            KEY_RADAR_BASE + 100 + i,
            CODE,
            20_000 + 1_000 * i as i32,
        );
    }
    for i in 0..ADOPT_RENAMES_MAX as u32 {
        let m = report(0xA4_0000 + i, 12.0, 0.0, 20_000 + 1_000 * i as i32, CODE);
        adopt_on_report(&mut f, &m);
    }
    assert_eq!(f.stats.adopt_taken, ADOPT_RENAMES_MAX as u64);
    assert_eq!(f.stats.adopt_renames_full, 0);
    let last = ADOPT_RENAMES_MAX as u32;
    let m = report(
        0xA4_0000 + last,
        12.0,
        0.0,
        20_000 + 1_000 * last as i32,
        CODE,
    );
    adopt_on_report(&mut f, &m);
    assert_eq!(f.stats.adopt_taken, ADOPT_RENAMES_MAX as u64);
    assert_eq!((f.stats.adopt_renames_full, f.stats.adopt_log_full), (1, 0));
    assert!(tracker_has_key(&f.tracker, KEY_RADAR_BASE + 100 + last));
    // The record full: the taking is refused and counted under the record, and a later bucket,
    // after the consumer has emptied it, takes.
    let mut g = make_fusion(|_| {});
    live_track(&mut g, R, CODE, 20_000);
    for i in 0..ADOPT_LOG_MAX {
        record(
            &mut g,
            ADOPT_TAKEN,
            KEY_RADAR_BASE + 900,
            ADDR + 1,
            i as i64,
        );
    }
    let m = report(ADDR, 12.0, 0.0, 20_000, CODE);
    adopt_on_report(&mut g, &m);
    assert_eq!((g.stats.adopt_taken, g.stats.adopt_log_full), (0, 1));
    assert_eq!(g.stats.adopt_renames_full, 0);
    assert!(tracker_has_key(&g.tracker, R));
    fusion_clear_adoptions(&mut g);
    adopt_new_bucket(&mut g);
    adopt_on_report(&mut g, &m);
    assert_eq!(g.stats.adopt_taken, 1);
    assert!(tracker_has_key(&g.tracker, ADDR));
    // Both full: counted once, under the record.
    let mut h = make_fusion(|_| {});
    live_track(&mut h, R, CODE, 20_000);
    for i in 0..ADOPT_LOG_MAX {
        record(
            &mut h,
            ADOPT_TAKEN,
            KEY_RADAR_BASE + 900,
            ADDR + 1,
            i as i64,
        );
    }
    for i in 0..ADOPT_RENAMES_MAX as u32 {
        h.adopt
            .as_mut()
            .unwrap()
            .push_rename_for_test(KEY_RADAR_BASE + 700 + i, 0xA5_0000 + i);
    }
    adopt_on_report(&mut h, &report(ADDR, 12.0, 0.0, 20_000, CODE));
    assert_eq!(
        (
            h.stats.adopt_taken,
            h.stats.adopt_log_full,
            h.stats.adopt_renames_full
        ),
        (0, 1, 0)
    );
}

// REQ: OA-TRK-443
#[test]
fn a_full_record_keeps_a_ready_pair_until_it_is_emptied() {
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    live_track(&mut f, ADDR, CODE, 20_000);
    for i in 0..ADOPT_LOG_MAX {
        record(
            &mut f,
            ADOPT_TAKEN,
            KEY_RADAR_BASE + 900,
            ADDR + 1,
            i as i64,
        );
    }
    for k in 1..=3 {
        follow(&mut f, k * 5 * NS, R, ADDR, true);
    }
    retire_ready(&mut f, 15 * NS);
    assert_eq!((f.stats.adopt_retired, f.stats.adopt_log_full), (0, 1));
    assert!(tracker_has_key(&f.tracker, R));
    assert_eq!(state_pairs(&f).len(), 1);
    fusion_clear_adoptions(&mut f);
    retire_ready(&mut f, 15 * NS);
    assert_eq!(f.stats.adopt_retired, 1);
    assert!(!tracker_has_key(&f.tracker, R));
}

/// The smallest `n` in `0..hi` for which `holds(n)` is false, given it holds at 0 and stays false.
fn flips_at(hi: i32, holds: impl Fn(i32) -> bool) -> i32 {
    assert!(holds(0) && !holds(hi));
    let (mut lo, mut hi) = (0, hi);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if holds(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

fn units_north(row: &OutRow, units: i32, cov: f32) -> Measurement {
    let mut m = offset_report(row, 0.0, cov);
    m.lat_e7 = row.lat_e7 + units;
    m
}

// REQ: OA-TRK-443
#[test]
fn the_gate_flips_at_chi_square_9_21_and_at_1852_metres() {
    // Row and report covariance 100 each: chi-square d*d/200 reaches 9.21 at d = 42.92 m. The
    // smallest offset, in units of 1e-7 degree, that leaves the gate has a chi-square above 9.21,
    // and the one before it has not.
    let r = row(CODE, 20_000.0);
    let chi2 = |u: i32| {
        let ([x, y], cov) = plot_offset(&r, &units_north(&r, u, 100.0));
        d2_horizontal_offset(x, y, cov, [0.0; 3])
    };
    let n = flips_at(100_000, |u| inside_gate(&r, &units_north(&r, u, 100.0)));
    assert!(chi2(n - 1) <= ADOPT_CHI2 && chi2(n) > ADOPT_CHI2, "{n}");
    assert!((3_800..3_900).contains(&n), "{n}");
    // With a huge covariance only the distance counts: the smallest offset that leaves the gate
    // is more than 1,852 m away, and the one before it is not.
    let dist = |u: i32| {
        let ([x, y], _) = plot_offset(&r, &units_north(&r, u, 1.0e9));
        oa_ieee::sqrt(x * x + y * y)
    };
    let n = flips_at(400_000, |u| inside_gate(&r, &units_north(&r, u, 1.0e9)));
    assert!(dist(n - 1) <= ADOPT_MAX_M && dist(n) > ADOPT_MAX_M, "{n}");
    assert!((165_000..168_000).contains(&n), "{n}");
}

// REQ: OA-TRK-443
#[test]
fn the_altitude_slack_flips_between_300_and_301_feet() {
    for (alt, taken) in [(20_300, 1), (20_301, 0), (19_700, 1), (19_699, 0)] {
        let mut f = make_fusion(|_| {});
        live_track(&mut f, R, CODE, 20_000);
        adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, alt, CODE));
        assert_eq!(f.stats.adopt_taken, taken, "{alt}");
    }
}

// REQ: OA-TRK-443
#[test]
fn a_second_track_in_the_gate_blocks_only_while_it_may_be_the_aircraft() {
    let blocked = |setup: &dyn Fn(&mut Fusion)| {
        let mut f = make_fusion(|_| {});
        live_track(&mut f, R, CODE, 20_000);
        setup(&mut f);
        adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, 20_000, CODE));
        (f.stats.adopt_taken, f.stats.adopt_blocked)
    };
    // An address track with the same code and altitude, with another discrete code, and with
    // the same code 400 ft away: only the first blocks.
    assert_eq!(blocked(&|f| live_track(f, 0xA2_0000, CODE, 20_000)), (0, 1));
    assert_eq!(
        blocked(&|f| live_track(f, 0xA2_0000, 0o1234, 20_000)),
        (1, 0)
    );
    assert_eq!(blocked(&|f| live_track(f, 0xA2_0000, CODE, 20_400)), (1, 0));
    // A radar track with no code, one with a shared code (1200) and one with no altitude cannot
    // be told from the aircraft: they block. A radar track with the code and 400 ft away does not.
    assert_eq!(
        blocked(&|f| live_track(f, KEY_RADAR_BASE + 40, NO_IDENT, 20_000)),
        (0, 1)
    );
    assert_eq!(
        blocked(&|f| live_track(f, KEY_RADAR_BASE + 40, 0o1200, 20_000)),
        (0, 1)
    );
    assert_eq!(
        blocked(&|f| live_track(f, KEY_RADAR_BASE + 40, CODE, 20_400)),
        (1, 0)
    );
    // A track in formation 3 km away is outside the gate and blocks nothing.
    assert_eq!(
        blocked(&|f| live_track_at(f, 0xA2_0000, CODE, 20_000, 10.0, 3_000.0)),
        (1, 0)
    );
}

// REQ: OA-TRK-443
#[test]
fn a_held_code_counts_only_within_36_seconds_of_the_decision_on_either_side() {
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    // The code was given at 12.0 s.
    let held = |f: &Fusion, now: i64| held_fresh(f, R, now);
    assert_eq!(held(&f, 12 * NS + ADOPT_CODE_AGE_NS), Some((CODE, 0)));
    assert_eq!(
        held(&f, 12 * NS + ADOPT_CODE_AGE_NS + 1),
        Some((NO_IDENT, 0))
    );
    assert_eq!(held(&f, 12 * NS - ADOPT_CODE_AGE_NS), Some((CODE, 0)));
    assert_eq!(
        held(&f, 12 * NS - ADOPT_CODE_AGE_NS - 1),
        Some((NO_IDENT, 0))
    );
    assert_eq!(held_fresh(&f, 0xA9_9999, 12 * NS), None);
    // A track whose position is newer than its code takes nothing: the stale code is unknown, so
    // the track is a blocker and not a candidate.
    let mut g = make_fusion(|_| {});
    live_track(&mut g, R, CODE, 20_000);
    let mut out = output_new(1 << 12);
    for t in 14..=48 {
        let mut m = report(R, f64::from(t), 0.0, 20_000, NO_IDENT);
        m.addr = R;
        tracker_update(&mut g.tracker, &m, &mut out);
    }
    adopt_on_report(&mut g, &report(ADDR, 48.0, 0.0, 20_000, CODE));
    assert_eq!(g.stats.adopt_taken, 1, "36 s old is fresh");
    let mut h = make_fusion(|_| {});
    live_track(&mut h, R, CODE, 20_000);
    for t in 14..=48 {
        let mut m = report(R, f64::from(t), 0.0, 20_000, NO_IDENT);
        m.addr = R;
        tracker_update(&mut h.tracker, &m, &mut out);
    }
    let mut m = report(ADDR, 48.0, 0.0, 20_000, CODE);
    m.toa_ns += 1;
    adopt_on_report(&mut h, &m);
    assert_eq!(h.stats.adopt_taken, 0, "36 s and a nanosecond old is not");
}

/// Two tracks of one place and code, the radar one ready to retire at 15 s after three agreeing
/// plots at `times` (seconds).
fn ready_pair(times: [f64; 3], t0: f64, dy_radar: f64) -> Fusion {
    let mut f = make_fusion(|_| {});
    live_track_at(&mut f, R, CODE, 20_000, t0, dy_radar);
    live_track_at(&mut f, ADDR, CODE, 20_000, t0, 0.0);
    for t in times {
        follow(&mut f, (t * 1e9) as i64, R, ADDR, true);
    }
    f
}

// REQ: OA-TRK-443
#[test]
fn a_ready_pair_retires_only_on_evidence_that_still_holds_at_the_bucket_time() {
    // The pair's last plot at 15 s; tracks reported at 60 s, so codes are fresh around 51 s.
    let last = 15 * NS;
    let retired = |now: i64, adsb_at: i64, dy: f64| {
        let mut f = ready_pair([5.0, 10.0, 15.0], 60.0, dy);
        note_adsb(&mut f, ADDR, adsb_at);
        retire_ready(&mut f, now);
        (f.stats.adopt_retired, f.stats.adopt_retire_refused)
    };
    let at = last + ADOPT_PAIR_AGE_NS;
    assert_eq!(retired(at, at, 0.0), (1, 0), "36 s after its last plot");
    assert_eq!(
        retired(at + 1, at + 1, 0.0),
        (0, 1),
        "and a nanosecond more is stale"
    );
    // The ADS-B report of the address: 15 s old is fresh, a nanosecond older is not.
    assert_eq!(retired(at, at - ADOPT_ADSB_AGE_NS, 0.0), (1, 0));
    assert_eq!(retired(at, at - ADOPT_ADSB_AGE_NS - 1, 0.0), (0, 1));
    assert_eq!(retired(at, at + ADOPT_ADSB_AGE_NS, 0.0), (1, 0));
    assert_eq!(retired(at, at + ADOPT_ADSB_AGE_NS + 1, 0.0), (0, 1));
    // The two tracks must still lie within 1,852 m of each other.
    assert_eq!(retired(at, at, 1_800.0), (1, 0));
    assert_eq!(retired(at, at, 1_900.0), (0, 1));
}

// REQ: OA-TRK-443
#[test]
fn a_ready_pair_whose_tracks_no_longer_agree_on_code_or_altitude_is_dropped() {
    let at = 15 * NS + ADOPT_PAIR_AGE_NS;
    for (code, alt) in [(0o1234, 20_000), (CODE, 20_400), (CODE, 20_301)] {
        let mut f = make_fusion(|_| {});
        live_track_at(&mut f, ADDR, CODE, 20_000, 60.0, 0.0);
        live_track_at(&mut f, R, code, alt, 60.0, 0.0);
        note_adsb(&mut f, ADDR, at);
        for t in [5.0, 10.0, 15.0] {
            follow(&mut f, (t * 1e9) as i64, R, ADDR, true);
        }
        retire_ready(&mut f, at);
        assert_eq!(
            (f.stats.adopt_retired, f.stats.adopt_retire_refused),
            (0, 1),
            "{code} {alt}"
        );
        assert!(state_pairs(&f).is_empty());
        assert!(tracker_has_key(&f.tracker, R));
    }
}

// REQ: OA-TRK-443
#[test]
fn three_agreeing_plots_must_span_4_and_a_half_seconds() {
    let retired = |times: [f64; 3]| {
        let mut f = ready_pair(times, 10.0, 0.0);
        retire_ready(&mut f, (times[2] * 1e9) as i64 + 1);
        f.stats.adopt_retired
    };
    assert_eq!(retired([10.0, 12.25, 14.5]), 1, "exactly 4.5 s");
    assert_eq!(
        retired([10.0, 12.0, 14.499_999_999]),
        0,
        "a nanosecond short"
    );
    assert_eq!(
        retired([10.0, 10.1, 10.2]),
        0,
        "one scan seen by three radars"
    );
    // The pair stays followed, so a later agreeing plot completes the span.
    let mut f = ready_pair([10.0, 10.1, 10.2], 10.0, 0.0);
    retire_ready(&mut f, 11 * NS);
    assert_eq!(state_pairs(&f).len(), 1);
    follow(&mut f, 15 * NS, R, ADDR, true);
    retire_ready(&mut f, 15 * NS + 1);
    assert_eq!(f.stats.adopt_retired, 1);
}

// REQ: OA-TRK-443
#[test]
fn a_pair_is_not_followed_into_a_track_whose_adsb_has_stopped_or_across_more_than_1852_metres() {
    let followed = |adsb_at: i64, plot_units_north: i32| {
        let (mut f, pairs, mut infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
        note_adsb(&mut f, ADDR, adsb_at);
        infos[0].m.lat_e7 += plot_units_north;
        note(&mut f, 10 * NS, &pairs, &infos);
        state_pairs(&f).len()
    };
    assert_eq!(followed(10 * NS + ADOPT_ADSB_AGE_NS, 0), 1);
    assert_eq!(followed(10 * NS + ADOPT_ADSB_AGE_NS + 1, 0), 0);
    assert_eq!(followed(10 * NS - ADOPT_ADSB_AGE_NS, 0), 1);
    assert_eq!(followed(10 * NS - ADOPT_ADSB_AGE_NS - 1, 0), 0);
    // The plot against the first track's row: the smallest offset that is followed no longer lies
    // within 1,852 m of the row, and the one before it does.
    let n = flips_at(400_000, |u| followed(12 * NS, u) == 1);
    let (f, _, infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    let _ = f;
    let dist = |u: i32| {
        let mut m = infos[0].m;
        m.lat_e7 += u;
        let ([x, y], _) = plot_offset(&infos[0].row, &m);
        oa_ieee::sqrt(x * x + y * y)
    };
    assert!(dist(n - 1) <= ADOPT_MAX_M && dist(n) > ADOPT_MAX_M, "{n}");
}

// REQ: OA-TRK-443
#[test]
fn the_adoption_starts_off_and_turning_it_on_again_keeps_what_it_holds() {
    let mut f = make_fusion_off(|_| {});
    assert!(f.adopt.is_none());
    assert_eq!(fusion_addr_adopt_bytes(&f), 0);
    live_track(&mut f, R, CODE, 20_000);
    adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, 20_000, CODE));
    assert_eq!(f.stats.adopt_taken, 0, "off, nothing is taken");
    assert!(tracker_has_key(&f.tracker, R));
    fusion_set_addr_adopt(&mut f, true);
    assert!(fusion_addr_adopt_bytes(&f) > 0);
    adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, 20_000, CODE));
    assert_eq!(fusion_adoptions(&f).len(), 1);
    fusion_set_addr_adopt(&mut f, true);
    assert_eq!(fusion_adoptions(&f).len(), 1, "on again keeps the record");
    fusion_set_addr_adopt(&mut f, false);
    assert!(fusion_adoptions(&f).is_empty());
    assert_eq!(fusion_addr_adopt_bytes(&f), 0);
}

// REQ: OA-TRK-443
#[test]
fn the_two_tracks_must_lie_within_1852_metres_east_as_well_as_north() {
    // The radar track reported `lead` seconds later along the line, so it lies 100 m per second east.
    let retired = |lead: f64| {
        let mut f = make_fusion(|_| {});
        live_track_at(&mut f, ADDR, CODE, 20_000, 60.0, 0.0);
        live_track_at(&mut f, R, CODE, 20_000, 60.0 + lead, 0.0);
        let at = 15 * NS + ADOPT_PAIR_AGE_NS;
        note_adsb(&mut f, ADDR, at);
        for t in [5.0, 10.0, 15.0] {
            follow(&mut f, (t * 1e9) as i64, R, ADDR, true);
        }
        retire_ready(&mut f, at);
        f.stats.adopt_retired
    };
    assert_eq!(retired(18.0), 1, "1,800 m east");
    assert_eq!(retired(19.0), 0, "1,900 m east");
    assert_eq!(retired(20.0), 0, "2,000 m east");
    // The plot of an ambiguous pair, 1,900 and 2,000 m east of a track's row, is not followed.
    for east_m in [1_900.0, 2_000.0] {
        let (mut f, pairs, mut infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
        let cos = oa_math::cos((f64::from(infos[0].m.lat_e7) / 1.0e7).to_radians());
        infos[0].m.lon_e7 += (east_m / (0.011_119_5 * cos)).round() as i32;
        note(&mut f, 10 * NS, &pairs, &infos);
        assert!(state_pairs(&f).is_empty(), "{east_m}");
    }
}

// REQ: OA-TRK-443
#[test]
fn an_address_with_no_adsb_report_counted_is_not_fresh() {
    let mut f = make_fusion(|_| {});
    live_track(&mut f, ADDR, CODE, 20_000);
    assert!(adsb_fresh(&f, ADDR, 12 * NS));
    f.keyinfo.insert(
        ADDR,
        KeyInfo {
            last_adsb_ns: 12 * NS,
            adsb_n: 0,
            direct_n: 0,
            high_integrity: false,
            code_mismatch: 0,
        },
    );
    assert!(!adsb_fresh(&f, ADDR, 12 * NS));
    assert!(!adsb_fresh(&f, 0xA9_9999, 12 * NS));
}

// REQ: OA-TRK-443
#[test]
fn with_the_adoption_off_the_record_and_the_follower_have_nothing_to_write_to() {
    let mut f = make_fusion_off(|_| {});
    fusion_clear_adoptions(&mut f);
    adopt_new_bucket(&mut f);
    record(&mut f, 0, R, ADDR, 5 * NS);
    follow(&mut f, 5 * NS, R, ADDR, true);
    assert!(f.adopt.is_none());
    assert!(fusion_adoptions(&f).is_empty());
}

// REQ: OA-TRK-443
#[test]
fn an_ambiguous_plot_whose_pairs_do_not_line_up_or_whose_track_is_gone_follows_nothing() {
    // The pair index is past the pairs, and the competitor has no information.
    let (mut f, pairs, infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    note_ambiguous(&mut f, 10 * NS, 0, 9, &pairs, &infos);
    note_ambiguous(&mut f, 10 * NS, 0, 0, &pairs, &infos[..1]);
    assert!(state_pairs(&f).is_empty());
    // The address track is 1,900 m east of the plot's offset: only the radar track is near.
    let (mut f, pairs, mut infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    let cos = oa_math::cos((f64::from(infos[1].m.lat_e7) / 1.0e7).to_radians());
    infos[1].m.lon_e7 += (1_900.0 / (0.011_119_5 * cos)).round() as i32;
    note(&mut f, 10 * NS, &pairs, &infos);
    assert!(state_pairs(&f).is_empty());
    // The address track has ended: no code is held for it, so the pair does not agree.
    let (mut f, pairs, infos) = ambiguous_world(&[(R, CODE, 20_000), (ADDR, CODE, 20_000)]);
    note(&mut f, 10 * NS, &pairs, &infos);
    assert_eq!(state_pairs(&f).len(), 1);
    assert!(tracker_retire(&mut f.tracker, ADDR));
    note(&mut f, 11 * NS, &pairs, &infos);
    assert!(state_pairs(&f).is_empty());
}

// REQ: OA-TRK-443
#[test]
fn a_taking_and_a_retirement_leave_the_detector_alone_when_there_is_none() {
    let mut f = make_fusion(|_| {});
    f.split = None;
    live_track(&mut f, R, CODE, 20_000);
    adopt_on_report(&mut f, &report(ADDR, 12.0, 0.0, 20_000, CODE));
    assert_eq!(f.stats.adopt_taken, 1);
    let mut f = make_fusion(|_| {});
    f.split = None;
    live_track_at(&mut f, ADDR, CODE, 20_000, 60.0, 0.0);
    live_track_at(&mut f, R, CODE, 20_000, 60.0, 0.0);
    let at = 15 * NS + ADOPT_PAIR_AGE_NS;
    note_adsb(&mut f, ADDR, at);
    for t in [5.0, 10.0, 15.0] {
        follow(&mut f, (t * 1e9) as i64, R, ADDR, true);
    }
    retire_ready(&mut f, at);
    assert_eq!(f.stats.adopt_retired, 1);
}

// REQ: OA-TRK-443
#[test]
fn a_ready_pair_whose_radar_track_has_ended_or_whose_address_track_is_tentative_is_not_retired() {
    let ready = |f: &mut Fusion| {
        for t in [5.0, 10.0, 15.0] {
            follow(f, (t * 1e9) as i64, R, ADDR, true);
        }
        retire_ready(f, 15 * NS);
    };
    // The radar track is not live.
    let mut f = make_fusion(|_| {});
    live_track_at(&mut f, ADDR, CODE, 20_000, 10.0, 0.0);
    note_adsb(&mut f, ADDR, 15 * NS);
    ready(&mut f);
    assert!(state_pairs(&f).is_empty());
    assert_eq!(
        (f.stats.adopt_retired, f.stats.adopt_retire_refused),
        (0, 0)
    );
    // The address track is only tentative, so the evidence is refused and counted.
    let mut f = make_fusion(|_| {});
    live_track_at(&mut f, R, CODE, 20_000, 10.0, 0.0);
    tentative_track(&mut f, ADDR, CODE, 20_000, 0.0);
    note_adsb(&mut f, ADDR, 15 * NS);
    ready(&mut f);
    assert!(state_pairs(&f).is_empty());
    assert_eq!(
        (f.stats.adopt_retired, f.stats.adopt_retire_refused),
        (0, 1)
    );
}

// REQ: OA-TRK-443
#[test]
fn a_report_so_far_ahead_that_no_track_can_be_forecast_to_it_takes_and_blocks_nothing() {
    let far = |mut m: Measurement| {
        m.toa_ns = i64::MAX;
        m
    };
    let r = far(report(ADDR, 12.0, 0.0, 20_000, CODE));
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    assert!(tracker_predict_checked(&f.tracker, R, i64::MAX).is_err());
    adopt_on_report(&mut f, &r);
    assert_eq!((f.stats.adopt_taken, f.stats.adopt_blocked), (0, 0));
    let mut f = make_fusion(|_| {});
    live_track(&mut f, R, CODE, 20_000);
    tentative_track(&mut f, 0xA2_0000, CODE, 20_000, 0.0);
    assert!(tracker_predict_checked(&f.tracker, 0xA2_0000, i64::MAX).is_err());
    adopt_on_report(&mut f, &r);
    assert_eq!((f.stats.adopt_taken, f.stats.adopt_blocked), (0, 0));
}

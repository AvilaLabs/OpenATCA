//! Exact-value and boundary tests of the birth join's helpers (OA-TRK-435): each helper is called
//! with inputs on both sides of every comparison and with values worked out by hand, so a changed
//! operator or constant changes a result.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

use super::birth_join::{
    agree_block, altitude_block, bias_var, chi2, code_block, find_twin, formation_block,
    join_note_plots, join_record, join_watch_plot, offset_m, range_from, Inside, JoinBlock,
    JoinPlot, JoinRec,
};
use super::tests::{adsb_fix, make_fusion_sites, plots_of_site, Line, SITE, SITE_EAST};
use super::*;
use crate::core::code_conflict::TrackCodes;
use crate::fusion_params::{
    CAND_ALT_SLACK_FT, CAND_MAX_VRATE_FPS, JOINS_MAX, JOIN_AGE_NS, JOIN_CHI2, JOIN_CODE_RUN,
    JOIN_DUP_RADIUS_M, JOIN_FORMATION_SCANS, JOIN_PLOTS_MAX, JOIN_UNDO_NS, REG_PRIOR_SIGMA_AZ_DEG,
    REG_PRIOR_SIGMA_RANGE_M,
};
use crate::types::{NONE_I32, NO_IDENT, O_HAS_ALT};

const CODE: u16 = 0o4321;
const OTHER: u16 = 0o2345;
const NS: i64 = 1_000_000_000;

fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-9 * b.abs().max(1.0), "{a} is not {b}");
}

// REQ: OA-TRK-435
#[test]
fn the_join_constants_have_the_values_the_requirement_states() {
    assert_eq!(JOIN_CHI2, 5.0);
    assert_eq!(JOIN_AGE_NS, 36_000_000_000);
    assert_eq!(JOIN_UNDO_NS, 60_000_000_000);
    assert_eq!(JOIN_DUP_RADIUS_M, 100_000.0);
    assert_eq!(JOIN_FORMATION_SCANS, 3);
    assert_eq!(JOINS_MAX, 256);
    assert_eq!(JOIN_PLOTS_MAX, 131_072);
    assert_eq!(JOIN_CODE_RUN, 2);
    assert_eq!(CAND_ALT_SLACK_FT, 300.0);
}

// REQ: OA-TRK-435
#[test]
fn the_reserved_tables_have_their_capacities_and_their_bytes_are_counted_from_them() {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    assert_eq!(fusion_birth_join_bytes(&f), 0);
    fusion_reserve_birth_join(&mut f);
    let st = f.birth_join.as_ref().unwrap();
    assert!(st.plots.capacity() >= JOIN_PLOTS_MAX);
    assert!(st.joins.capacity() >= JOINS_MAX);
    assert_eq!(
        fusion_birth_join_bytes(&f),
        st.joins.capacity() * core::mem::size_of::<JoinRec>()
            + st.plots.capacity() * core::mem::size_of::<JoinPlot>()
    );
    assert_eq!(
        fusion_birth_join_bytes(&f),
        JOINS_MAX * core::mem::size_of::<JoinRec>()
            + JOIN_PLOTS_MAX * core::mem::size_of::<JoinPlot>()
    );
    // Turned off, nothing is counted.
    fusion_set_birth_join(&mut f, false);
    assert_eq!(fusion_birth_join_bytes(&f), 0);
}

// REQ: OA-TRK-435
#[test]
fn an_offset_is_east_times_the_cosine_of_the_latitude_and_north_in_metres() {
    // 60 degrees north: cos = 0.5. 1e8 e7-degrees of longitude is 10 degrees, 1e5 of latitude 0.01.
    let (e, n) = offset_m(600_000_000, 50_000_000, 600_100_000, 150_000_000);
    close(e, 1e8 * 0.011_119_5 * 0.5);
    close(n, 1e5 * 0.011_119_5);
    // A negative difference is a negative offset.
    let (e, n) = offset_m(600_100_000, 150_000_000, 600_000_000, 50_000_000);
    close(e, -1e8 * 0.011_119_5 * oa_math::cos(60.01f64.to_radians()));
    close(n, -1e5 * 0.011_119_5);
    // At the equator the cosine is one.
    let (e, _) = offset_m(0, 0, 0, 1_000_000);
    close(e, 1e6 * 0.011_119_5);
}

// REQ: OA-TRK-435
#[test]
fn the_chi_square_is_the_quadratic_form_on_the_summed_covariances_and_infinite_when_not_positive() {
    // see = 4 + 2 + 3 = 9, sen = 1 + 0.5 = 1.5, snn = 6 + 1 + 3 = 10, det = 90 - 2.25 = 87.75.
    let a = [4.0f32, 1.0, 6.0];
    let b = [2.0f32, 0.5, 1.0];
    let (de, dn) = (3.0, -2.0);
    let expect = (de * de * 10.0 - 2.0 * de * dn * 1.5 + dn * dn * 9.0) / 87.75;
    close(chi2((de, dn), a, b, 3.0), expect);
    // Swapping the offset's sign changes nothing; swapping its axes does.
    close(chi2((-de, -dn), a, b, 3.0), expect);
    assert!((chi2((dn, de), a, b, 3.0) - expect).abs() > 1e-3);
    // A zero determinant, a negative one and a NaN are infinite.
    assert_eq!(chi2((1.0, 1.0), [0.0; 3], [0.0; 3], 0.0), f64::INFINITY);
    assert_eq!(
        chi2((1.0, 1.0), [1.0, 10.0, 1.0], [0.0; 3], 0.0),
        f64::INFINITY
    );
    assert_eq!(
        chi2((1.0, 1.0), [f32::NAN, 0.0, 1.0], [0.0; 3], 0.0),
        f64::INFINITY
    );
    // A determinant just above zero is finite.
    assert!(chi2((1.0, 1.0), [1.0, 0.0, 1.0], [0.0; 3], 0.0).is_finite());
}

// REQ: OA-TRK-435
#[test]
fn the_bias_variance_is_the_prior_until_ten_residuals_are_in_and_then_the_larger_of_the_two() {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let range = 50_000.0;
    let pr = REG_PRIOR_SIGMA_RANGE_M * REG_PRIOR_SIGMA_RANGE_M;
    let pa = REG_PRIOR_SIGMA_AZ_DEG * REG_PRIOR_SIGMA_AZ_DEG;
    let across = |va: f64| {
        let x = range * va.sqrt().to_radians();
        x * x
    };
    // Registration off: the prior, whatever the state says.
    f.reg[0].used = 50;
    f.reg[0].var_range_m2 = 4.0 * pr;
    f.reg[0].var_az_deg2 = 4.0 * pa;
    close(bias_var(&f, 0, range), pr + across(pa));
    // On with fewer than ten residuals: the prior.
    f.cfg.registration = true;
    f.reg[0].used = 9;
    close(bias_var(&f, 0, range), pr + across(pa));
    // On with ten: the larger of the registered and the prior, each term alone.
    f.reg[0].used = 10;
    close(bias_var(&f, 0, range), 4.0 * pr + across(4.0 * pa));
    f.reg[0].var_range_m2 = 0.25 * pr;
    f.reg[0].var_az_deg2 = 4.0 * pa;
    close(bias_var(&f, 0, range), pr + across(4.0 * pa));
    f.reg[0].var_range_m2 = 4.0 * pr;
    f.reg[0].var_az_deg2 = 0.25 * pa;
    close(bias_var(&f, 0, range), 4.0 * pr + across(pa));
    // The other radar's state is its own, and a radar that does not exist has the prior.
    f.reg[1].used = 0;
    close(bias_var(&f, 1, range), pr + across(pa));
    close(bias_var(&f, 7, range), pr + across(pa));
    // A larger range widens the across-beam term only.
    close(bias_var(&f, 7, 0.0), pr);
}

// REQ: OA-TRK-435
#[test]
fn a_range_from_a_site_is_the_flat_earth_distance_with_the_cosine_of_its_latitude() {
    let mut site = SITE;
    site.lat_deg = 0.0;
    site.lon_deg = 0.0;
    // 3 and 4 degrees: 333,585 m north and 444,780 m east.
    close(range_from(&site, 30_000_000, 40_000_000), 555_975.0);
    // A point south-west of the site is the same distance.
    close(range_from(&site, -30_000_000, -40_000_000), 555_975.0);
    // At 60 degrees north the east offset is halved: 3 degrees north, 4 east.
    site.lat_deg = 60.0;
    site.lon_deg = 10.0;
    let n = 3.0 * 111_195.0;
    let e = 4.0 * 111_195.0 * oa_math::cos(60.0f64.to_radians());
    close(
        range_from(&site, 630_000_000, 140_000_000),
        (n * n + e * e).sqrt(),
    );
}

// ---- the plot ring -----------------------------------------------------------------------------

fn plot_at(t_ns: i64) -> RadarPlot {
    RadarPlot {
        time_ns: t_ns,
        range_m: 50_000.0,
        az_deg: 90.0,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label: 1,
        mode_a: NONE_CODE,
    }
}

// REQ: OA-TRK-435
#[test]
fn an_empty_bucket_reserves_nothing_and_a_radar_without_a_site_records_nothing() {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    join_note_plots(&mut f, 0, &[]);
    assert_eq!(fusion_birth_join_bytes(&f), 0);
    join_note_plots(&mut f, 9, &[plot_at(0)]);
    assert_eq!(fusion_birth_join_bytes(&f), 0);
    join_note_plots(&mut f, 1, &[plot_at(5), plot_at(6)]);
    let st = f.birth_join.as_ref().unwrap();
    assert_eq!(st.plots.len(), 2);
    assert_eq!(st.plots[0].t_ns, 5);
    assert_eq!(st.plots[1].radar, 1);
    assert!(st.plots.capacity() >= JOIN_PLOTS_MAX);
    // With the join off nothing is recorded.
    fusion_set_birth_join(&mut f, false);
    join_note_plots(&mut f, 0, &[plot_at(1)]);
    assert!(f.birth_join.is_none());
}

// REQ: OA-TRK-435
#[test]
fn a_full_ring_overwrites_the_oldest_plot_and_remembers_the_newest_time_it_lost() {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let first: Vec<RadarPlot> = (0..JOIN_PLOTS_MAX as i64).map(plot_at).collect();
    join_note_plots(&mut f, 0, &first);
    {
        let st = f.birth_join.as_ref().unwrap();
        assert_eq!(st.plots.len(), JOIN_PLOTS_MAX);
        assert_eq!(st.next, 0);
        assert_eq!(st.lost_until_ns, i64::MIN);
    }
    let more: Vec<RadarPlot> = (0..3).map(|i| plot_at(1_000_000 + i)).collect();
    join_note_plots(&mut f, 0, &more);
    let st = f.birth_join.as_ref().unwrap();
    assert_eq!(st.plots.len(), JOIN_PLOTS_MAX);
    assert_eq!(st.next, 3);
    assert_eq!(st.lost_until_ns, 2);
    assert_eq!(st.plots[0].t_ns, 1_000_000);
    assert_eq!(st.plots[2].t_ns, 1_000_002);
    assert_eq!(st.plots[3].t_ns, 3);
    // The ring turns over at its length.
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let all: Vec<RadarPlot> = (0..(JOIN_PLOTS_MAX as i64 + 1)).map(plot_at).collect();
    join_note_plots(&mut f, 0, &all);
    let st = f.birth_join.as_ref().unwrap();
    assert_eq!(st.next, 1);
    assert_eq!(st.plots[0].t_ns, JOIN_PLOTS_MAX as i64);
}

// ---- the watch table ----------------------------------------------------------------------------

// REQ: OA-TRK-435
#[test]
fn a_join_record_is_kept_for_twice_the_undo_window() {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    join_record(&mut f, 1, 1, 0, CODE);
    // Exactly twice the window later the first record is still there; one nanosecond later it is not.
    join_record(&mut f, 2, 1, 2 * JOIN_UNDO_NS, CODE);
    assert_eq!(f.birth_join.as_ref().unwrap().joins.len(), 2);
    join_record(&mut f, 3, 1, 2 * JOIN_UNDO_NS + 1, CODE);
    let keys: Vec<u32> = f
        .birth_join
        .as_ref()
        .unwrap()
        .joins
        .iter()
        .map(|j| j.key)
        .collect();
    assert_eq!(keys, vec![2, 3]);
    // A record 100 s old stays (it would not with the window halved or the factor added).
    let mut g = make_fusion_sites(&[SITE, SITE_EAST], 64);
    join_record(&mut g, 1, 1, 0, CODE);
    join_record(&mut g, 2, 1, 100 * NS, CODE);
    assert_eq!(g.birth_join.as_ref().unwrap().joins.len(), 2);
    assert_eq!(g.stats.join_made, 2);
}

// ---- the agreement test -------------------------------------------------------------------------

fn row_at(lat_e7: i32, lon_e7: i32, cov: [f32; 3], alt_ft: f32, flags: u16) -> OutRow {
    OutRow {
        t_ns: 0,
        addr: 0,
        ident: NO_IDENT,
        ident_ns: 0,
        ident_conflict: 0,
        lat_e7,
        lon_e7,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        pos_cov_m2: cov,
        vel_cov_m2s2: [0.0; 3],
        turn_rate_rps: 0.0,
        alt_ft,
        alt_var_ft2: 0.0,
        vrate_fpm: 0.0,
        vrate_var_fps2: 0.0,
        mu_h: [0.0; 2],
        mu_v: [0.0; 2],
        flags,
    }
}

fn inside_of(key: u32, radar: usize, row: OutRow) -> Inside {
    Inside {
        key,
        born_ns: i64::from(key),
        radar,
        row,
    }
}

fn meas_at(lat_e7: i32, lon_e7: i32, t_ns: i64, alt_ft: i32, ident: u16) -> Measurement {
    let mut m = adsb_fix(NO_ADDR, t_ns);
    m.lat_e7 = lat_e7;
    m.lon_e7 = lon_e7;
    m.alt_ft = alt_ft;
    m.ident = ident;
    m.pos_cov_m2 = [400.0, 0.0, 400.0];
    m
}

// REQ: OA-TRK-435
#[test]
fn tracks_inside_the_gate_must_be_of_different_radars_and_agree_at_the_chi_square() {
    let f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let site = &f.sites[0];
    let (lat, lon) = (421_500_000, -879_000_000);
    let m = meas_at(lat, lon, 0, 20_000, CODE);
    let cov = [0.0f32; 3];
    let a = inside_of(1, 0, row_at(lat, lon, cov, 20_000.0, O_HAS_ALT));
    // The bias of both radars at the range of the candidate from its site.
    let range = range_from(site, m.lat_e7, m.lon_e7);
    let total = bias_var(&f, 0, range) + bias_var(&f, 1, range);
    // One radar twice, or one track alone, never disagrees by itself in count, but two of one radar do.
    let same = inside_of(2, 0, row_at(lat, lon, cov, 20_000.0, O_HAS_ALT));
    assert_eq!(
        agree_block(&f, &[a_clone(&a), same], site, &m),
        Some(JoinBlock::Disagree)
    );
    assert_eq!(agree_block(&f, &[a_clone(&a)], site, &m), None);
    assert_eq!(agree_block(&f, &[], site, &m), None);
    // Two radars on one point agree.
    let b = inside_of(2, 1, row_at(lat, lon, cov, 20_000.0, O_HAS_ALT));
    assert_eq!(agree_block(&f, &[a_clone(&a), a_clone(&b)], site, &m), None);
    // Apart east by a distance of squared length `x` times the summed bias: chi-square is `x`.
    let apart = |x: f64| {
        let east_m = (x * total).sqrt();
        let k = oa_math::cos((f64::from(lat) * 1e-7).to_radians());
        let dlon = (east_m / (0.011_119_5 * k)).round() as i32;
        inside_of(2, 1, row_at(lat, lon + dlon, cov, 20_000.0, O_HAS_ALT))
    };
    assert_eq!(agree_block(&f, &[a_clone(&a), apart(4.9)], site, &m), None);
    assert_eq!(
        agree_block(&f, &[a_clone(&a), apart(5.1)], site, &m),
        Some(JoinBlock::Disagree)
    );
    // A third track is compared with each of the others.
    let c = inside_of(3, 2, row_at(lat, lon, cov, 20_000.0, O_HAS_ALT));
    let far = apart(5.1);
    assert!(agree_block(&f, &[a_clone(&a), a_clone(&b), far, c], site, &m).is_some());
}

fn a_clone(x: &Inside) -> Inside {
    Inside {
        key: x.key,
        born_ns: x.born_ns,
        radar: x.radar,
        row: x.row,
    }
}

// ---- the altitude test --------------------------------------------------------------------------

// REQ: OA-TRK-435
#[test]
fn altitudes_must_be_valid_and_within_the_slack_plus_the_climb_of_the_tracks_radar() {
    let f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let at = |alt: f32, flags: u16, radar: usize| {
        vec![inside_of(1, radar, row_at(0, 0, [0.0; 3], alt, flags))]
    };
    // The climb allowed over one scan of this radar (4.8 s at 100 ft/s).
    let limit = CAND_ALT_SLACK_FT + CAND_MAX_VRATE_FPS * (SITE.period_ns as f64 * 1e-9);
    assert!((limit - 780.0).abs() < 1e-6);
    let m = |alt: i32| meas_at(0, 0, 0, alt, CODE);
    // Within the limit on either side: no block. Beyond it, a block.
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 0), &m(20_700)),
        None
    );
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 0), &m(19_300)),
        None
    );
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 0), &m(20_781)),
        Some(JoinBlock::Altitude)
    );
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 0), &m(19_219)),
        Some(JoinBlock::Altitude)
    );
    // The same difference of 100 ft is fine, so the slack is added to the climb, not replacing it.
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 0), &m(20_100)),
        None
    );
    // A candidate with no altitude, or a track whose row has none, is blocked whatever else holds.
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 0), &m(NONE_I32)),
        Some(JoinBlock::Altitude)
    );
    assert_eq!(
        altitude_block(&f, &at(20_000.0, 0, 0), &m(20_000)),
        Some(JoinBlock::Altitude)
    );
    // Other flag bits do not stand for the altitude, and with it set they do not matter.
    assert_eq!(
        altitude_block(&f, &at(20_000.0, 0x0100, 0), &m(20_000)),
        Some(JoinBlock::Altitude)
    );
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT | 0x0100, 0), &m(20_000)),
        None
    );
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 0), &m(20_000)),
        None
    );
    // A radar that is not in the list allows no climb: only the slack.
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 9), &m(20_301)),
        Some(JoinBlock::Altitude)
    );
    assert_eq!(
        altitude_block(&f, &at(20_000.0, O_HAS_ALT, 9), &m(20_299)),
        None
    );
    // Every track inside is tested.
    let two = vec![
        inside_of(1, 0, row_at(0, 0, [0.0; 3], 20_000.0, O_HAS_ALT)),
        inside_of(2, 1, row_at(0, 0, [0.0; 3], 25_000.0, O_HAS_ALT)),
    ];
    assert_eq!(
        altitude_block(&f, &two, &m(20_000)),
        Some(JoinBlock::Altitude)
    );
}

// ---- the formation test -------------------------------------------------------------------------

/// A fusion with the join's tables reserved, the candidate's measurement `m` at one place and the
/// reach (metres) of the formation test round it for `radar`.
fn formation_setup() -> (Fusion, Measurement) {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    fusion_reserve_birth_join(&mut f);
    let toa = 100 * SITE.period_ns + 5;
    let mut m = meas_at(421_500_000, -879_000_000, toa, 20_000, CODE);
    m.pos_cov_m2 = [1.0e6, 0.0, 3.0e6];
    (f, m)
}

fn reach_of(f: &Fusion, m: &Measurement, r: usize) -> f64 {
    let var = (f64::from(m.pos_cov_m2[0]) + f64::from(m.pos_cov_m2[2])) / 2.0
        + bias_var(f, r, range_from(&f.sites[r], m.lat_e7, m.lon_e7));
    (JOIN_CHI2 * var).sqrt()
}

fn plot_east(m: &Measurement, dist_m: f64, t_ns: i64, radar: u16) -> JoinPlot {
    let k = oa_math::cos((f64::from(m.lat_e7) * 1e-7).to_radians());
    JoinPlot {
        t_ns,
        lat_e7: m.lat_e7,
        lon_e7: m.lon_e7 + (dist_m / (0.011_119_5 * k)).round() as i32,
        radar,
    }
}

fn inside_radar(radar: usize) -> Vec<Inside> {
    vec![inside_of(
        1,
        radar,
        row_at(0, 0, [0.0; 3], 20_000.0, O_HAS_ALT),
    )]
}

// REQ: OA-TRK-435
#[test]
fn two_plots_of_one_radar_inside_the_reach_in_one_scan_are_a_formation() {
    let (mut f, m) = formation_setup();
    let toa = m.toa_ns;
    for (cand_radar, other) in [(0usize, 1usize), (1, 0)] {
        // Plots of the candidate's radar, and then of the track's, each radar alone is enough.
        for r in [cand_radar, other] {
            let reach = reach_of(&f, &m, r);
            f.birth_join.as_mut().unwrap().plots.clear();
            let st = f.birth_join.as_mut().unwrap();
            st.plots
                .push(plot_east(&m, 0.95 * reach, toa - 10, r as u16));
            st.plots
                .push(plot_east(&m, 0.95 * reach, toa - 9, r as u16));
            let st = f.birth_join.as_ref().unwrap();
            assert_eq!(
                formation_block(&f, st, cand_radar, &inside_radar(other), &m),
                Some(JoinBlock::Formation),
                "radar {r}"
            );
            // Outside the reach they are two plots of nothing near.
            let st = f.birth_join.as_mut().unwrap();
            st.plots.clear();
            st.plots
                .push(plot_east(&m, 1.05 * reach, toa - 10, r as u16));
            st.plots
                .push(plot_east(&m, 1.05 * reach, toa - 9, r as u16));
            let st = f.birth_join.as_ref().unwrap();
            assert_eq!(
                formation_block(&f, st, cand_radar, &inside_radar(other), &m),
                None,
                "radar {r} outside"
            );
            // One plot inside and one outside is one plot.
            let st = f.birth_join.as_mut().unwrap();
            st.plots.clear();
            st.plots
                .push(plot_east(&m, 0.95 * reach, toa - 10, r as u16));
            st.plots
                .push(plot_east(&m, 1.05 * reach, toa - 9, r as u16));
            let st = f.birth_join.as_ref().unwrap();
            assert_eq!(
                formation_block(&f, st, cand_radar, &inside_radar(other), &m),
                None
            );
        }
    }
    // Plots of another radar than the ones in the test do not count.
    let reach = reach_of(&f, &m, 0);
    let st = f.birth_join.as_mut().unwrap();
    st.plots.clear();
    st.plots.push(plot_east(&m, 0.5 * reach, toa - 10, 5));
    st.plots.push(plot_east(&m, 0.5 * reach, toa - 9, 5));
    let st = f.birth_join.as_ref().unwrap();
    assert_eq!(formation_block(&f, st, 0, &inside_radar(1), &m), None);
}

// REQ: OA-TRK-435
#[test]
fn the_formation_test_looks_back_three_scans_and_counts_scans_apart() {
    let (mut f, m) = formation_setup();
    let p = SITE.period_ns;
    let toa = m.toa_ns;
    let from = toa - JOIN_FORMATION_SCANS * p;
    let reach = reach_of(&f, &m, 0);
    let near = |t: i64| plot_east(&m, 0.5 * reach, t, 0);
    let run = |f: &Fusion| {
        let st = f.birth_join.as_ref().unwrap();
        formation_block(f, st, 0, &inside_radar(1), &m)
    };
    // Scan 97 is the first of the three; scan 100 holds toa.
    assert_eq!(from.div_euclid(p), 97);
    for (times, expect) in [
        // `from` is 5 ns into scan 97: plots from there on count, earlier ones in the scan do not.
        (vec![97 * p + 5, 97 * p + 6], Some(JoinBlock::Formation)),
        // Both in scan 97 but before `from`: not counted.
        (vec![97 * p + 4, 97 * p + 3], None),
        // One of them before the window.
        (vec![97 * p + 4, 97 * p + 6], None),
        // Two in scan 100, one at toa and one just before it.
        (vec![toa, toa - 1], Some(JoinBlock::Formation)),
        // One at toa and one just after it: the later one is the future.
        (vec![toa, toa + 1], None),
        (vec![toa + 1, toa + 2], None),
        // Two scans back, both in scan 98.
        (vec![98 * p + 7, 98 * p + 8], Some(JoinBlock::Formation)),
        // Two in different scans.
        (vec![98 * p + 7, 99 * p + 8], None),
        (vec![99 * p - 1, 99 * p], None),
        // Three in three scans.
        (vec![98 * p, 99 * p, 100 * p], None),
        // The same scan twice with another between.
        (
            vec![98 * p + 1, 99 * p + 1, 98 * p + 2],
            Some(JoinBlock::Formation),
        ),
    ] {
        let st = f.birth_join.as_mut().unwrap();
        st.plots.clear();
        for t in &times {
            st.plots.push(near(*t));
        }
        assert_eq!(run(&f), expect, "{times:?}");
    }
    // A third plot in a scan that already has one is still one formation, and the count is of
    // plots, not scans: two plots in two scans then a third in the first scan.
    // The ring's loss: a plot lost at or after `from` leaves the test blind; before it, not.
    let st = f.birth_join.as_mut().unwrap();
    st.plots.clear();
    st.lost_until_ns = from;
    assert_eq!(run(&f), Some(JoinBlock::Blind));
    let st = f.birth_join.as_mut().unwrap();
    st.lost_until_ns = from + 1;
    assert_eq!(run(&f), Some(JoinBlock::Blind));
    let st = f.birth_join.as_mut().unwrap();
    st.lost_until_ns = from - 1;
    assert_eq!(run(&f), None);
}

// REQ: OA-TRK-435
#[test]
fn the_reach_is_the_root_of_the_chi_square_gate_times_the_mean_variance_plus_the_bias() {
    let (mut f, m) = formation_setup();
    let toa = m.toa_ns;
    for r in [0usize, 1] {
        let reach = reach_of(&f, &m, r);
        // By hand: ((1e6 + 3e6) / 2 + bias) * 5, rooted.
        let bias = bias_var(&f, r, range_from(&f.sites[r], m.lat_e7, m.lon_e7));
        close(reach, (5.0 * (2.0e6 + bias)).sqrt());
        for (frac, expect) in [(0.97, Some(JoinBlock::Formation)), (1.03, None)] {
            let st = f.birth_join.as_mut().unwrap();
            st.plots.clear();
            st.plots
                .push(plot_east(&m, frac * reach, toa - 10, r as u16));
            st.plots
                .push(plot_east(&m, frac * reach, toa - 9, r as u16));
            let st = f.birth_join.as_ref().unwrap();
            assert_eq!(
                formation_block(&f, st, r, &inside_radar(1 - r), &m),
                expect,
                "radar {r} at {frac}"
            );
        }
    }
    // A radar that is not in the list ends the test with no answer.
    let st = f.birth_join.as_ref().unwrap();
    assert_eq!(formation_block(&f, st, 9, &inside_radar(1), &m), None);
}

// ---- a track to join ----------------------------------------------------------------------------

/// Radar 0 sees `lines` (the code of line `i` is `codes[i]`); the feed stops once every line has a
/// track. Returns the fusion and the radar-only tracks' keys, one per line.
fn world(lines: &[(Line, u16)]) -> (Fusion, Vec<u32>) {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let mut plots: Vec<RadarPlot> = Vec::new();
    for (i, (l, code)) in lines.iter().enumerate() {
        let one = Line {
            x0: l.x0,
            y0: l.y0,
            vx: l.vx,
            vy: l.vy,
            alt_ft: l.alt_ft,
            label: i as u32 + 1,
        };
        let mut p = plots_of_site(&SITE, &[one], 24, 3 + i as u64, false);
        for x in &mut p {
            x.mode_a = *code;
        }
        plots.extend(p);
    }
    plots.sort_by_key(|p| p.time_ns);
    let mut out = output_new(1 << 18);
    for p in &plots {
        fusion_plots(&mut f, 0, &[*p]);
        fusion_advance(&mut f, p.time_ns, &mut out);
        if f.tracks.len() == lines.len() {
            break;
        }
    }
    assert_eq!(f.tracks.len(), lines.len());
    let keys = f.tracks.iter().map(|r| r.key).collect();
    (f, keys)
}

fn line_at(x0: f64, y0: f64) -> Line {
    Line {
        x0,
        y0,
        vx: -140.0,
        vy: 30.0,
        alt_ft: 20_000,
        label: 1,
    }
}

/// A candidate of `radar` whose last two plots are at the forecast place of track `key` at `t_ns`.
fn cand_at(f: &Fusion, key: u32, radar: u16, t_ns: i64, idents: (u16, u16), alt: i32) -> Cand {
    let (row, _, _) = tracker_predict_checked(&f.tracker, key, t_ns).unwrap();
    let mut m1 = meas_at(row.lat_e7, row.lon_e7, t_ns, alt, idents.1);
    m1.pos_cov_m2 = [2500.0, 0.0, 2500.0];
    let mut m0 = m1;
    m0.toa_ns = t_ns - 4_800_000_000;
    m0.ident = idents.0;
    Cand {
        radar,
        addr: NO_ADDR,
        n: 2,
        first_scan: 0,
        last_scan: 1,
        meas: [m0, m1, m1, m1],
        label: [0; 4],
    }
}

// REQ: OA-TRK-435
#[test]
fn a_track_is_twinned_for_exactly_the_join_age_and_only_by_the_other_radar() {
    let (f, keys) = world(&[(line_at(20_000.0, 25_000.0), CODE)]);
    let key = keys[0];
    let born = f.tracks[0].confirm_ns;
    assert!(f.codes.get(&key).unwrap().agreed_code(JOIN_CODE_RUN) == Some(CODE));
    for (dt, expect) in [
        (NS, Some(key)),
        (JOIN_AGE_NS / 2 + 1, Some(key)),
        (30 * NS, Some(key)),
        (JOIN_AGE_NS, Some(key)),
        (JOIN_AGE_NS + 1, None),
        (JOIN_AGE_NS + NS, None),
    ] {
        let c = cand_at(&f, key, 1, born + dt, (CODE, CODE), 20_000);
        assert_eq!(find_twin(&f, 1, &c), (expect, JoinBlock::None), "{dt}");
    }
    // A track of the candidate's own radar is never its twin.
    let c = cand_at(&f, key, 0, born + 10 * NS, (CODE, CODE), 20_000);
    assert_eq!(find_twin(&f, 0, &c), (None, JoinBlock::None));
    // With the join off there is no twin.
    let mut g = make_fusion_sites(&[SITE, SITE_EAST], 64);
    fusion_set_birth_join(&mut g, false);
    assert_eq!(find_twin(&g, 1, &c), (None, JoinBlock::None));
    // A candidate with no plots has none.
    let mut empty = cand_at(&f, key, 1, born + 10 * NS, (CODE, CODE), 20_000);
    empty.n = 0;
    assert_eq!(find_twin(&f, 1, &empty), (None, JoinBlock::None));
}

// REQ: OA-TRK-435
#[test]
fn a_join_already_made_by_that_radar_to_that_track_is_not_made_again() {
    let (mut f, keys) = world(&[(line_at(20_000.0, 25_000.0), CODE)]);
    let key = keys[0];
    let born = f.tracks[0].confirm_ns;
    let c = cand_at(&f, key, 1, born + 10 * NS, (CODE, CODE), 20_000);
    assert_eq!(find_twin(&f, 1, &c).0, Some(key));
    // Another track's join, or another radar's, leaves it alone.
    join_record(&mut f, key + 7, 1, 0, CODE);
    assert_eq!(find_twin(&f, 1, &c).0, Some(key));
    join_record(&mut f, key, 0, 0, CODE);
    assert_eq!(find_twin(&f, 1, &c).0, Some(key));
    // This radar's join to this track bars it, undone or not.
    join_record(&mut f, key, 1, 0, CODE);
    assert_eq!(find_twin(&f, 1, &c), (None, JoinBlock::None));
}

// REQ: OA-TRK-435
#[test]
fn the_twin_needs_one_stable_discrete_code_the_track_agrees_with() {
    let (f, keys) = world(&[(line_at(20_000.0, 25_000.0), CODE)]);
    let key = keys[0];
    let born = f.tracks[0].confirm_ns;
    let t = born + 10 * NS;
    let go = |idents: (u16, u16), alt: i32| find_twin(&f, 1, &cand_at(&f, key, 1, t, idents, alt));
    assert_eq!(go((CODE, CODE), 20_000), (Some(key), JoinBlock::None));
    assert_eq!(go((OTHER, CODE), 20_000), (None, JoinBlock::NoCode));
    assert_eq!(go((CODE, NO_IDENT), 20_000), (None, JoinBlock::NoCode));
    assert_eq!(go((NO_IDENT, NO_IDENT), 20_000), (None, JoinBlock::NoCode));
    assert_eq!(go((0o1200, 0o1200), 20_000), (None, JoinBlock::NoCode));
    assert_eq!(go((OTHER, OTHER), 20_000), (None, JoinBlock::CodeDiffers));
    assert_eq!(go((CODE, CODE), 22_000), (None, JoinBlock::Altitude));
    assert_eq!(go((CODE, CODE), NONE_I32), (None, JoinBlock::Altitude));
}

// ---- the code evidence --------------------------------------------------------------------------

/// A record on which radar 0 has had `run` plots in a row of `code`.
fn record(code: u16, run: u8) -> TrackCodes {
    let mut tc = TrackCodes::new();
    for i in 0..run {
        tc.observe(0, Some(code), i64::from(i) * 4_800_000_000, 4_800_000_000);
    }
    tc
}

// REQ: OA-TRK-435
#[test]
fn each_track_inside_must_carry_the_candidates_code_as_a_run_of_two() {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let c = cand_at_place(421_500_000, -879_000_000, 1, CODE);
    let m = c.meas[1];
    let key = KEY_RADAR_BASE + 40;
    let inside = vec![inside_of(
        key,
        0,
        row_at(0, 0, [0.0; 3], 20_000.0, O_HAS_ALT),
    )];
    let go = |f: &Fusion| code_block(f, 1, &c, &inside, &m, CODE);
    // No record: no code.
    assert_eq!(go(&f), Some(JoinBlock::NoCode));
    // A run of two on the code: carried. Nothing else near holds it.
    f.codes.insert(key, record(CODE, 2));
    assert_eq!(go(&f), None);
    // A longer run is carried too.
    f.codes.insert(key, record(CODE, 5));
    assert_eq!(go(&f), None);
    // A run of two on another code: it differs.
    f.codes.insert(key, record(OTHER, 2));
    assert_eq!(go(&f), Some(JoinBlock::CodeDiffers));
    // A run of one on the code is not yet a code; on another code it differs already.
    f.codes.insert(key, record(CODE, 1));
    assert_eq!(go(&f), Some(JoinBlock::NoCode));
    f.codes.insert(key, record(OTHER, 1));
    assert_eq!(go(&f), Some(JoinBlock::CodeDiffers));
    // Every track inside is looked at.
    f.codes.insert(key, record(CODE, 2));
    let key2 = KEY_RADAR_BASE + 41;
    let two = vec![
        inside_of(key, 0, row_at(0, 0, [0.0; 3], 20_000.0, O_HAS_ALT)),
        inside_of(key2, 1, row_at(0, 0, [0.0; 3], 20_000.0, O_HAS_ALT)),
    ];
    assert_eq!(
        code_block(&f, 1, &c, &two, &m, CODE),
        Some(JoinBlock::NoCode)
    );
    f.codes.insert(key2, record(CODE, 2));
    assert_eq!(code_block(&f, 1, &c, &two, &m, CODE), None);
}

/// A candidate of `radar` at a place, its last two plots on `code`.
fn cand_at_place(lat_e7: i32, lon_e7: i32, radar: u16, code: u16) -> Cand {
    let m1 = meas_at(lat_e7, lon_e7, 50 * NS, 20_000, code);
    let mut m0 = m1;
    m0.toa_ns = 45 * NS;
    Cand {
        radar,
        addr: NO_ADDR,
        n: 2,
        first_scan: 0,
        last_scan: 1,
        meas: [m0, m1, m1, m1],
        label: [0; 4],
    }
}

// REQ: OA-TRK-435
#[test]
fn a_track_elsewhere_that_holds_the_code_within_the_radius_shares_it() {
    let (mut f, keys) = world(&[
        (line_at(20_000.0, 25_000.0), CODE),
        (line_at(-50_000.0, 10_000.0), CODE),
    ]);
    let (a, b) = (keys[0], keys[1]);
    let t = f.tracks[1].confirm_ns.max(f.tracks[0].confirm_ns) + 5 * NS;
    let (row_a, _, _) = tracker_predict_checked(&f.tracker, a, t).unwrap();
    let (row_b, _, _) = tracker_predict_checked(&f.tracker, b, t).unwrap();
    let at_a = |dlat_e7: i32| {
        let mut c = cand_at_place(row_a.lat_e7 + dlat_e7, row_a.lon_e7, 1, CODE);
        for m in &mut c.meas {
            m.toa_ns += t - 50 * NS;
        }
        c
    };
    let inside = vec![inside_of(a, 0, row_a)];
    let go = |f: &Fusion, c: &Cand| code_block(f, 1, c, &inside, &c.meas[1], CODE);
    // B holds the same code about 70 km away: shared.
    let (e, n) = offset_m(row_a.lat_e7, row_a.lon_e7, row_b.lat_e7, row_b.lon_e7);
    let apart = oa_math::hypot(e, n);
    assert!(apart > 60_000.0 && apart < JOIN_DUP_RADIUS_M, "{apart}");
    assert_eq!(go(&f, &at_a(0)), Some(JoinBlock::CodeShared));
    // The candidate 100 km further north is more than the radius from B: not shared.
    let north = (150_000.0 / 0.011_119_5) as i32;
    assert_eq!(go(&f, &at_a(north)), None);
    // B on another code is not shared; B's code is any run, however short.
    f.codes.insert(b, record(OTHER, 2));
    assert_eq!(go(&f, &at_a(0)), None);
    f.codes.insert(b, record(CODE, 1));
    assert_eq!(go(&f, &at_a(0)), Some(JoinBlock::CodeShared));
    // A record of a key that is no track holds nothing.
    f.codes.insert(b, record(OTHER, 2));
    f.codes.insert(KEY_RADAR_BASE + 5_000, record(CODE, 2));
    assert_eq!(go(&f, &at_a(0)), None);
    // The track inside is not another holder of its own code.
    f.codes.insert(b, record(OTHER, 2));
    assert_eq!(go(&f, &at_a(0)), None);
    // Both inside: neither shares with the other.
    f.codes.insert(b, record(CODE, 2));
    let both = vec![inside_of(a, 0, row_a), inside_of(b, 1, row_b)];
    assert_eq!(
        code_block(&f, 1, &at_a(0), &both, &at_a(0).meas[1], CODE),
        None
    );
}

// REQ: OA-TRK-435
#[test]
fn another_candidate_of_the_radar_on_the_code_nearby_shares_it_unless_it_is_this_one() {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let (lat, lon) = (421_500_000, -879_000_000);
    let c = cand_at_place(lat, lon, 1, CODE);
    let m = c.meas[1];
    let go = |f: &Fusion| code_block(f, 1, &c, &[], &m, CODE);
    assert_eq!(go(&f), None);
    // This very candidate in the table is not another one.
    f.cands.push(c);
    assert_eq!(go(&f), None);
    f.cands.clear();
    // The same plot's time, place or longitude alone does not make it this candidate.
    let other = |edit: &dyn Fn(&mut Cand)| {
        let mut o = cand_at_place(lat, lon + 100, 1, CODE);
        edit(&mut o);
        o
    };
    for (name, o) in [
        ("another place", other(&|_| {})),
        (
            "same time only",
            other(&|o| o.meas[0].toa_ns = c.meas[0].toa_ns),
        ),
        (
            "same time and latitude",
            other(&|o| {
                o.meas[0].toa_ns = c.meas[0].toa_ns;
                o.meas[0].lat_e7 = c.meas[0].lat_e7;
            }),
        ),
        (
            "same longitude only",
            other(&|o| {
                o.meas[0].lon_e7 = c.meas[0].lon_e7;
                o.meas[0].toa_ns += 1;
            }),
        ),
        (
            "same latitude only",
            other(&|o| {
                o.meas[0].lat_e7 = c.meas[0].lat_e7;
                o.meas[0].toa_ns += 1;
            }),
        ),
    ] {
        f.cands.clear();
        f.cands.push(o);
        assert_eq!(go(&f), Some(JoinBlock::CodeShared), "{name}");
    }
    // Another radar's candidate, another code, another place, no plot: none of them hold it.
    for (name, o) in [
        ("another radar", other(&|o| o.radar = 0)),
        ("another code", other(&|o| o.meas[1].ident = OTHER)),
        (
            "100 km away",
            other(&|o| {
                o.meas[1].lat_e7 += (150_000.0 / 0.011_119_5) as i32;
            }),
        ),
        ("no plot", other(&|o| o.n = 0)),
    ] {
        f.cands.clear();
        f.cands.push(o);
        assert_eq!(go(&f), None, "{name}");
    }
    // The candidate's last plot is the one that counts.
    let mut o = other(&|_| {});
    o.n = 1;
    o.meas[0].ident = CODE;
    o.meas[1].ident = OTHER;
    f.cands.clear();
    f.cands.push(o);
    assert_eq!(go(&f), Some(JoinBlock::CodeShared));
}

// ---- the undo -----------------------------------------------------------------------------------

fn watch_world() -> (Fusion, u32, i64, RadarPlot) {
    let (f, keys) = world(&[(line_at(20_000.0, 25_000.0), CODE)]);
    let at = f.tracks[0].confirm_ns + 3 * NS;
    let mut p = plot_at(at);
    p.mode_a = CODE;
    (f, keys[0], at, p)
}

// REQ: OA-TRK-435
#[test]
fn a_joined_radars_plot_on_another_discrete_code_undoes_the_join_inside_the_window_only() {
    let (mut f, key, at, mut p) = watch_world();
    let (row, _, _) = tracker_predict_checked(&f.tracker, key, at).unwrap();
    let m = meas_at(row.lat_e7, row.lon_e7, at, 20_000, CODE);
    join_record(&mut f, key, 1, at - 10 * NS, CODE);
    let undone = |f: &Fusion| f.birth_join.as_ref().unwrap().joins[0].undone;
    // The code it joined on, no code, a code that is not discrete: the join stands.
    for code in [CODE, NONE_CODE, 0o1200, 0o2400] {
        p.mode_a = code;
        join_watch_plot(&mut f, key, 1, &p, &m);
        assert!(!undone(&f), "{code:o}");
    }
    // The other radar's plot, or another track's, is not the joined radar's.
    p.mode_a = OTHER;
    join_watch_plot(&mut f, key, 0, &p, &m);
    join_watch_plot(&mut f, key + 1, 1, &p, &m);
    assert!(!undone(&f));
    // After the window the join is no longer watched; at its last instant it still is.
    p.time_ns = at - 10 * NS + JOIN_UNDO_NS + 1;
    join_watch_plot(&mut f, key, 1, &p, &m);
    assert!(!undone(&f));
    p.time_ns = at - 10 * NS + JOIN_UNDO_NS;
    join_watch_plot(&mut f, key, 1, &p, &m);
    assert!(undone(&f));
    assert_eq!(f.stats.join_undone_code, 1);
    assert_eq!(f.stats.join_undone_altitude, 0);
    // An undone join is counted once and is not watched again.
    join_watch_plot(&mut f, key, 1, &p, &m);
    assert_eq!(f.stats.join_undone_code, 1);
    assert!(birth_join::join_frees(&f, key, 1));
}

// REQ: OA-TRK-435
#[test]
fn a_joined_radars_plot_off_the_tracks_altitude_by_more_than_the_slack_undoes_the_join() {
    let (mut f, key, at, p) = watch_world();
    let (row, _, _) = tracker_predict_checked(&f.tracker, key, at).unwrap();
    assert!(row.flags & O_HAS_ALT != 0);
    let track_alt = row.alt_ft.round() as i32;
    join_record(&mut f, key, 1, at - 10 * NS, CODE);
    let undone = |f: &Fusion| f.birth_join.as_ref().unwrap().joins[0].undone;
    let m = |alt: i32| meas_at(row.lat_e7, row.lon_e7, at, alt, CODE);
    // Within 300 ft either way, and a plot with no altitude: the join stands.
    for alt in [track_alt, track_alt + 290, track_alt - 290, NONE_I32] {
        join_watch_plot(&mut f, key, 1, &p, &m(alt));
        assert!(!undone(&f), "{alt}");
    }
    // The altitude is compared by difference, not by ratio.
    join_watch_plot(&mut f, key, 1, &p, &m(track_alt * 2));
    assert!(undone(&f));
    assert_eq!(f.stats.join_undone_altitude, 1);
    assert_eq!(f.stats.join_undone_code, 0);
    // Below by more than the slack, too.
    let (mut g, key, at, p) = watch_world();
    join_record(&mut g, key, 1, at - 10 * NS, CODE);
    join_watch_plot(&mut g, key, 1, &p, &m(track_alt - 310));
    assert!(g.birth_join.as_ref().unwrap().joins[0].undone);
    // A code apart is counted as the code, not the altitude, when both are.
    let (mut h, key, at, mut p) = watch_world();
    join_record(&mut h, key, 1, at - 10 * NS, CODE);
    p.mode_a = OTHER;
    join_watch_plot(&mut h, key, 1, &p, &m(track_alt + 1_000));
    assert_eq!(
        (h.stats.join_undone_code, h.stats.join_undone_altitude),
        (1, 0)
    );
}

// ---- the candidate that joins -------------------------------------------------------------------

// REQ: OA-TRK-435
#[test]
fn a_joined_candidates_plots_older_than_the_tracks_newest_update_are_not_replayed() {
    let mut out = output_new(1 << 18);
    let mut counts = Vec::new();
    for back in [1i64, 0, -1] {
        // `back` ns before the track's newest update is the candidate's first plot.
        let (mut f, keys) = world(&[(line_at(20_000.0, 25_000.0), CODE)]);
        let key = keys[0];
        let (_, _, last) =
            tracker_predict_checked(&f.tracker, key, f.tracks[0].confirm_ns + NS).unwrap();
        let t = last - back + 4_800_000_000;
        let c = cand_at(&f, key, 1, t, (CODE, CODE), 20_000);
        assert_eq!(c.meas[0].toa_ns, last - back);
        let before = tracker_stats(&f.tracker).offered;
        let r = confirm(&mut f, 1, &c, &mut out);
        assert_eq!(r.map(|x| x.0), Some(key), "joined at {back}");
        assert_eq!(f.stats.join_made, 1);
        counts.push(tracker_stats(&f.tracker).offered - before);
        // The join is on record.
        assert_eq!(f.birth_join.as_ref().unwrap().joins.len(), 1);
    }
    // Older: only the second plot goes in. Equal or newer: both do.
    assert_eq!(counts, vec![1, 2, 2]);
}

// REQ: OA-TRK-435
#[test]
fn only_an_anonymous_candidate_of_a_fusion_with_the_join_on_looks_for_a_twin_and_notes_its_codes() {
    let mut out = output_new(1 << 18);
    // Join on, addressed candidate: no search, no code record under its address.
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let mut c = cand_at_place(421_500_000, -879_000_000, 0, CODE);
    c.addr = 0x00AB_CDEF;
    assert!(confirm(&mut f, 0, &c, &mut out).is_some());
    assert_eq!(f.stats.join_blocked_none, 0);
    assert_eq!(f.stats.join_made, 0);
    assert!(f.codes.get(&0x00AB_CDEF).is_none());
    // Join off, anonymous candidate: no search counted, no codes noted.
    let mut g = make_fusion_sites(&[SITE, SITE_EAST], 64);
    fusion_set_birth_join(&mut g, false);
    let c = cand_at_place(421_500_000, -879_000_000, 0, CODE);
    let (key, _) = confirm(&mut g, 0, &c, &mut out).unwrap();
    assert_eq!(g.stats.join_blocked_none, 0);
    assert!(g.codes.get(&key).is_none());
    // Join on, anonymous candidate with no twin: the search is counted and its two codes noted.
    let mut h = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let (key, _) = confirm(&mut h, 0, &c, &mut out).unwrap();
    assert_eq!(h.stats.join_blocked_none, 1);
    assert_eq!(h.stats.join_made, 0);
    assert_eq!(
        h.codes.get(&key).unwrap().agreed_code(JOIN_CODE_RUN),
        Some(CODE)
    );
    assert_eq!(h.codes.get(&key).unwrap().agreed_code(3), None);
}

// REQ: OA-TRK-435
#[test]
fn a_code_is_noted_for_radar_only_tracks_taking_a_plot_and_for_nothing_else() {
    let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
    let mut p = plot_at(NS);
    p.mode_a = CODE;
    // An address, and the absent address, are no radar-only track.
    note_plot_code(&mut f, 0x00AB_CDEF, 0, &p);
    note_plot_code(&mut f, NO_ADDR, 0, &p);
    assert_eq!(f.codes.len(), 0);
    // The first radar-only key is one.
    note_plot_code(&mut f, KEY_RADAR_BASE, 0, &p);
    assert_eq!(f.codes.len(), 1);
    assert_eq!(f.codes.get(&KEY_RADAR_BASE).unwrap().any_code(), Some(CODE));
}

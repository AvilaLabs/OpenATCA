//! Opt-in real-radar behaviour: failure patterns a clean simulation does not have. Core (pure).
//!
//! Everything here is a field of [`Realism`], which is a field of [`crate::profile::RadarProfile`].
//! [`Realism::OFF`] switches every effect off and makes the simulation draw exactly what it drew
//! before these effects existed, so a profile that does not opt in keeps its output byte for byte
//! (pinned by `tests/identity.rs`). No effect has a default: a value is stated, with its source
//! or `GUESS`, where a profile turns the effect on (see [`crate::profile::REALISTIC_MSSR`]).
//!
//! The effects, each independent and each on its own random stream, so switching one on does not
//! move another's draws:
//!
//! * [`Fade`]: misses in runs (a two-state Gilbert-Elliott chain per aircraft).
//! * [`PdRange`], the cone of silence and [`TerrainMask`]: detection falling with range, and
//!   blind spots.
//! * [`GroundClutter`], [`WeatherClutter`], [`AnomalousProp`]: clustered false plots. These are
//!   primary-radar echoes: a secondary radar receives transponder replies and does not see them,
//!   so the `realistic_mssr` profile has them off. They are for a primary-radar profile.
//! * [`Fruit`] and [`RingAround`]: the false targets of a secondary radar.
//! * [`Reflector`]: mirrored ghost plots of real aircraft.
//! * [`Garble`]: overlapping replies, corrupted codes, the G bit set.
//! * [`Drift`]: slow drift of the radar's registration bias.
//! * [`Realism::time_jitter_s`]: jitter of the time of applicability.

use crate::geom::wrap360;
use crate::prng::Rng;

/// Misses in runs: a two-state (Gilbert-Elliott) chain per aircraft, stepped once per scan in
/// which the aircraft is in coverage. In the good state the target is detected, in the bad state
/// (a fade) it is missed. The chance of leaving a fade per scan is `1 / mean_len_scans`; the
/// chance of entering one is chosen so that the long-run fraction of detected scans is exactly
/// `pd`. A fade replaces the independent miss of the profile's `pd`.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct Fade {
    /// Mean length of a fade, scans (at least 1; 1 gives independent misses).
    pub mean_len_scans: f64,
    /// Long-run detection probability, in `(0, 1]`.
    pub pd: f64,
}

/// Detection falling with range: the detection chance is multiplied by 1 out to `knee_frac` of
/// the coverage range, then falls linearly to `edge_factor` at the coverage range.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct PdRange {
    /// Where the fall starts, as a fraction of the coverage range, in `[0, 1)`.
    pub knee_frac: f64,
    /// The factor at the coverage range, in `[0, 1]`.
    pub edge_factor: f64,
}

/// Terrain masking as a horizon map: the lowest elevation, degrees, at which a target is seen,
/// in equal azimuth sectors clockwise from north (sector `i` covers `[i, i+1) * 360 / n`). No
/// terrain source is in the crate; a viewshed over a terrain model fills this table.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct TerrainMask {
    pub horizon_deg: &'static [f64],
}

/// Ground clutter (a primary-radar echo, not seen by a secondary radar): fixed clusters of
/// plots near the site.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct GroundClutter {
    /// Number of clusters (at most [`MAX_CLUSTERS`]).
    pub clusters: u32,
    /// Mean plots per cluster per scan (Poisson, at most [`MAX_MEAN_PLOTS`]).
    pub mean_plots: f64,
    /// Cluster size: one sigma of the plot scatter about the centre, metres.
    pub radius_m: f64,
    /// Cluster centres are uniform in area within this range of the site, metres.
    pub max_range_m: f64,
}

/// Weather cells (a primary-radar echo, not seen by a secondary radar): clusters that drift with the wind (a flat east-north drift in the radar's
/// plane, from the first scan of the run).
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct WeatherClutter {
    /// Number of cells (at most [`MAX_CLUSTERS`]).
    pub cells: u32,
    /// Mean plots per cell per scan (Poisson, at most [`MAX_MEAN_PLOTS`]).
    pub mean_plots: f64,
    /// Cell size: one sigma of the plot scatter about the centre, metres.
    pub radius_m: f64,
    /// Drift, metres per second towards the east.
    pub wind_east_mps: f64,
    /// Drift, metres per second towards the north.
    pub wind_north_mps: f64,
}

/// Anomalous-propagation patches (a primary-radar echo, not seen by a secondary radar): fixed clusters at long range that are present in a scan with
/// a probability, as ground returns appear when the beam is ducted.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct AnomalousProp {
    /// Number of patches (at most [`MAX_CLUSTERS`]).
    pub patches: u32,
    /// Chance that a patch is present in a scan, in `[0, 1]`.
    pub p_active: f64,
    /// Mean plots per active patch (Poisson, at most [`MAX_MEAN_PLOTS`]).
    pub mean_plots: f64,
    /// Patch size: one sigma of the plot scatter about the centre, metres.
    pub radius_m: f64,
    /// Centres are uniform in area between these ranges of the site, metres.
    pub min_range_m: f64,
    pub max_range_m: f64,
}

/// FRUIT residual: replies of real aircraft to other interrogators that survive the defruiter.
/// Each is a false plot at a range uniform over the coverage and an azimuth uniform over the
/// revolution, carrying the Mode A code of a real aircraft of the run (and no altitude, no
/// address), so a real code appears at the wrong place.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct Fruit {
    /// Mean false plots per revolution after the defruiter (Poisson, at most
    /// [`MAX_MEAN_PLOTS`]).
    pub mean_per_scan: f64,
}

/// Side-lobe ring-around: a real aircraft close to the site answers side-lobe interrogations, so
/// copies of its plot appear at its range over adjacent azimuths (with its codes). The mean number
/// of copies per detected plot is `plots_at_zero * (1 - suppression) * (1 - range / max_range_m)`
/// inside `max_range_m` and 0 at and beyond it; each lies uniformly within `spread_deg` either
/// side of the plot's azimuth.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct RingAround {
    /// Beyond this slant range there is no ring-around, metres.
    pub max_range_m: f64,
    /// Mean copies per plot at zero range with no side-lobe suppression (at most
    /// [`MAX_MEAN_PLOTS`]).
    pub plots_at_zero: f64,
    /// Fraction of side-lobe replies removed by side-lobe suppression, in `[0, 1]`.
    pub suppression: f64,
    /// Half the azimuth spread of the copies, degrees, in `(0, 90]`.
    pub spread_deg: f64,
}

/// A flat reflecting surface facing the radar: perpendicular to the line from the radar to the
/// point at `az_deg`, `range_m`, and extending `half_width_m` either side of that point. A target
/// between the radar and the surface is also seen at its mirror image, if the line from the radar
/// to the image crosses the surface.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct Reflector {
    pub az_deg: f64,
    pub range_m: f64,
    pub half_width_m: f64,
    /// Chance, per scan, that a mirrorable target also produces its ghost, in `[0, 1]`.
    pub pd: f64,
}

/// Garbled replies: a true plot whose reply overlaps another aircraft's (within `dr_m` in range
/// and `daz_deg` in azimuth, same scan) has its codes corrupted with a probability that rises with
/// the number of overlapping neighbours, and the G bit set.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct Garble {
    /// Overlap window in range, metres (a neighbour at exactly this distance overlaps).
    pub dr_m: f64,
    /// Overlap window in azimuth, degrees, in `(0, 90]` (exactly this overlaps).
    pub daz_deg: f64,
    /// Garble chance with no overlapping neighbour, in `[0, 1]`.
    pub base_rate: f64,
    /// Garble chance added by each overlapping neighbour, in `[0, 1]` (neighbours combine as
    /// independent chances).
    pub pair_rate: f64,
    /// Only Mode A/C replies garble: a plot with no Mode S address is one, and the chance that
    /// the reply of a Mode S aircraft (a plot with an address) is a Mode A/C reply is this share,
    /// in `[0, 1]`. A selectively interrogated Mode S reply is never garbled and does not garble
    /// others. The address is never corrupted.
    pub mode_s_ac_share: f64,
}

/// Slow drift of the radar's registration: added to the site's constant bias, linear in the time
/// since the site's epoch.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct
pub struct Drift {
    /// Range drift, metres per hour.
    pub range_m_per_h: f64,
    /// Azimuth drift, degrees per hour.
    pub az_deg_per_h: f64,
}

/// Every opt-in effect. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Realism {
    pub fade: Option<Fade>,
    pub pd_range: Option<PdRange>,
    /// Cone of silence: a target above this elevation (degrees, seen from the antenna) is not
    /// detected. Exactly at the limit it is seen.
    pub cone_elev_deg: Option<f64>,
    /// Terrain masking: a target below the horizon of its azimuth sector is not detected.
    /// Exactly at the horizon it is seen.
    pub terrain: Option<TerrainMask>,
    pub ground: Option<GroundClutter>,
    pub weather: Option<WeatherClutter>,
    pub anomalous: Option<AnomalousProp>,
    pub reflector: Option<Reflector>,
    pub fruit: Option<Fruit>,
    pub ring_around: Option<RingAround>,
    pub garble: Option<Garble>,
    pub drift: Option<Drift>,
    /// One sigma of the jitter added to each plot's time of applicability, seconds; 0 for none.
    pub time_jitter_s: f64,
}

impl Realism {
    /// Every effect off.
    pub const OFF: Realism = Realism {
        fade: None,
        pd_range: None,
        cone_elev_deg: None,
        terrain: None,
        ground: None,
        weather: None,
        anomalous: None,
        reflector: None,
        fruit: None,
        ring_around: None,
        garble: None,
        drift: None,
        time_jitter_s: 0.0,
    };
}

/// Limit: clusters of one kind.
pub const MAX_CLUSTERS: u32 = 1000;
/// Limit: mean plots of a cluster per scan (keeps the Poisson draw short and exact).
pub const MAX_MEAN_PLOTS: f64 = 50.0;

/// Stream salts: the high half of the first stream key, so every effect has its own stream.
pub const SALT_FADE: u64 = 1 << 32;
pub const SALT_PD_RANGE: u64 = 2 << 32;
pub const SALT_JITTER: u64 = 3 << 32;
pub const SALT_GHOST: u64 = 4 << 32;
pub const SALT_GARBLE: u64 = 5 << 32;
pub const SALT_CLUTTER: u64 = 6 << 32;
pub const SALT_CENTRE: u64 = 7 << 32;
pub const SALT_FRUIT: u64 = 8 << 32;
pub const SALT_RING: u64 = 9 << 32;
pub const SALT_GARBLE_MODE: u64 = 10 << 32;

/// The chance of entering a fade per scan that gives long-run detection `pd` with fades of mean
/// length `mean_len_scans`: the chain's stationary bad fraction is `p_gb / (p_gb + p_bg)`, which
/// is `1 - pd` for `p_gb = (1 - pd) / (pd * mean_len_scans)`.
pub fn fade_enter_chance(f: &Fade) -> f64 {
    (1.0 - f.pd) / (f.pd * f.mean_len_scans)
}

/// One step of the fade chain. `fading` is the state before (`None` before the first scan, when
/// the state is drawn from the stationary distribution); returns whether the target is in a fade
/// now. Two draws are always consumed, so the stream does not depend on the state.
pub fn fade_step(f: &Fade, fading: Option<bool>, rng: &mut Rng) -> bool {
    let (u_stay, u_enter) = (rng.unit(), rng.unit());
    match fading {
        None => u_stay < 1.0 - f.pd,
        Some(true) => u_stay < 1.0 - 1.0 / f.mean_len_scans,
        Some(false) => u_enter < fade_enter_chance(f),
    }
}

/// The detection factor of [`PdRange`] at slant range `range_m`.
pub fn pd_range_factor(p: &PdRange, range_m: f64, coverage_m: f64) -> f64 {
    let knee = p.knee_frac * coverage_m;
    if range_m <= knee {
        1.0
    } else {
        let frac = ((range_m - knee) / (coverage_m - knee)).min(1.0);
        1.0 - (1.0 - p.edge_factor) * frac
    }
}

/// True if a target at elevation `elev_deg` and azimuth `az_deg` is hidden by the cone of silence
/// or the terrain mask.
pub fn blind(r: &Realism, elev_deg: f64, az_deg: f64) -> bool {
    if let Some(limit) = r.cone_elev_deg {
        if elev_deg > limit {
            return true;
        }
    }
    if let Some(t) = &r.terrain {
        let n = t.horizon_deg.len();
        let i = ((wrap360(az_deg) / 360.0 * n as f64) as usize).min(n.saturating_sub(1));
        if let Some(&h) = t.horizon_deg.get(i) {
            if elev_deg < h {
                return true;
            }
        }
    }
    false
}

/// The mirror image of a plot at (`range_m`, `az_deg`) in a [`Reflector`], as (range, azimuth),
/// or `None` if the target is not between the radar and the surface (the surface is at or before
/// it) or the line from the radar to the image misses the surface. The mirror is taken in the
/// plane of the measured range and azimuth.
pub fn mirror_ghost(rf: &Reflector, range_m: f64, az_deg: f64) -> Option<(f64, f64)> {
    let (sa, ca) = rf.az_deg.to_radians().sin_cos();
    let (px, py) = (
        range_m * az_deg.to_radians().sin(),
        range_m * az_deg.to_radians().cos(),
    );
    let along = px * sa + py * ca;
    let d = rf.range_m - along;
    if d <= 0.0 {
        return None;
    }
    let (gx, gy) = (px + 2.0 * d * sa, py + 2.0 * d * ca);
    // Where the line from the radar to the image crosses the surface, and how far from its centre.
    let s = rf.range_m / (along + 2.0 * d);
    let (cx, cy) = (rf.range_m * sa, rf.range_m * ca);
    let lateral = ((gx * s - cx).powi(2) + (gy * s - cy).powi(2)).sqrt();
    if lateral > rf.half_width_m {
        return None;
    }
    Some((gx.hypot(gy), wrap360(gx.atan2(gy).to_degrees())))
}

/// The mean ring-around copies of a plot at slant range `range_m`.
pub fn ring_mean(r: &RingAround, range_m: f64) -> f64 {
    if range_m >= r.max_range_m {
        0.0
    } else {
        r.plots_at_zero * (1.0 - r.suppression) * (1.0 - range_m / r.max_range_m)
    }
}

/// The chance that a reply is garbled given `neighbours` overlapping others.
pub fn garble_chance(g: &Garble, neighbours: u32) -> f64 {
    1.0 - (1.0 - g.base_rate) * (1.0 - g.pair_rate).powi(neighbours as i32)
}

/// A Poisson count of mean `mean` (Knuth's product of uniforms; `mean` at most
/// [`MAX_MEAN_PLOTS`]).
pub fn poisson(mean: f64, rng: &mut Rng) -> u32 {
    let limit = (-mean).exp();
    let (mut k, mut p) = (0u32, 1.0);
    loop {
        p *= rng.unit();
        if p <= limit {
            return k;
        }
        k += 1;
    }
}

/// A point uniform in area in the annulus between `r0` and `r1`, as (east, north) metres.
pub fn annulus_point(r0: f64, r1: f64, rng: &mut Rng) -> (f64, f64) {
    let (u1, u2) = (rng.unit(), rng.unit());
    let r = (r0 * r0 + u1 * (r1 * r1 - r0 * r0)).sqrt();
    let a = 2.0 * std::f64::consts::PI * u2;
    (r * a.sin(), r * a.cos())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    const REFLECTOR: Reflector = Reflector {
        az_deg: 90.0,
        range_m: 10_000.0,
        half_width_m: 2_500.0,
        pd: 1.0,
    };

    // REQ: OA-SIM-052
    #[test]
    fn the_mirror_of_a_target_on_the_axis_is_straight_behind_the_surface() {
        let (r, az) = mirror_ghost(&REFLECTOR, 6_000.0, 90.0).unwrap();
        assert!((r - 14_000.0).abs() < 1e-9, "{r}");
        assert!((az - 90.0).abs() < 1e-9, "{az}");
    }

    // REQ: OA-SIM-052
    #[test]
    fn the_mirror_of_an_off_axis_target_is_exact_and_the_surface_width_is_a_boundary() {
        // Target 5 km north of the radar: image at (20 km east, 5 km north); the line to it
        // crosses the surface at (10 km, 2.5 km), 2.5 km from the surface's centre.
        let (r, az) = mirror_ghost(&REFLECTOR, 5_000.0, 0.0).unwrap();
        assert!((r - 20_000.0_f64.hypot(5_000.0)).abs() < 1e-9, "{r}");
        assert!(
            (az - 20_000.0_f64.atan2(5_000.0).to_degrees()).abs() < 1e-9,
            "{az}"
        );
        let narrower = Reflector {
            half_width_m: 2_499.999,
            ..REFLECTOR
        };
        assert!(mirror_ghost(&narrower, 5_000.0, 0.0).is_none());
        let wider = Reflector {
            half_width_m: 2_500.001,
            ..REFLECTOR
        };
        assert!(mirror_ghost(&wider, 5_000.0, 0.0).is_some());
    }

    // REQ: OA-SIM-052
    #[test]
    fn a_target_at_or_beyond_the_surface_has_no_image() {
        assert!(mirror_ghost(&REFLECTOR, 10_000.0, 90.0).is_none());
        assert!(mirror_ghost(&REFLECTOR, 10_000.001, 90.0).is_none());
        assert!(mirror_ghost(&REFLECTOR, 9_999.999, 90.0).is_some());
    }

    // REQ: OA-SIM-051
    #[test]
    fn the_fade_chain_has_the_stated_stationary_and_run_parameters() {
        let f = Fade {
            mean_len_scans: 4.0,
            pd: 0.9,
        };
        assert!((fade_enter_chance(&f) - 0.1 / (0.9 * 4.0)).abs() < 1e-15);
        // Stationary fraction in a fade: p_gb / (p_gb + p_bg) = 0.1.
        let p_gb = fade_enter_chance(&f);
        assert!((p_gb / (p_gb + 0.25) - 0.1).abs() < 1e-12);
    }

    // REQ: OA-SIM-051
    #[test]
    fn the_range_factor_is_one_at_the_knee_and_the_edge_value_at_the_coverage_range() {
        let p = PdRange {
            knee_frac: 0.5,
            edge_factor: 0.5,
        };
        assert_eq!(pd_range_factor(&p, 50_000.0, 100_000.0), 1.0);
        assert_eq!(pd_range_factor(&p, 0.0, 100_000.0), 1.0);
        assert!(
            (pd_range_factor(&p, 50_000.1, 100_000.0) - (1.0 - 0.5 * 0.1 / 50_000.0)).abs() < 1e-12
        );
        assert_eq!(pd_range_factor(&p, 75_000.0, 100_000.0), 0.75);
        assert_eq!(pd_range_factor(&p, 100_000.0, 100_000.0), 0.5);
        assert_eq!(pd_range_factor(&p, 120_000.0, 100_000.0), 0.5);
    }

    // REQ: OA-SIM-053
    #[test]
    fn the_cone_and_the_terrain_are_blind_only_past_their_limits() {
        let cone = Realism {
            cone_elev_deg: Some(45.0),
            ..Realism::OFF
        };
        assert!(!blind(&cone, 44.999, 10.0));
        assert!(!blind(&cone, 45.0, 10.0));
        assert!(blind(&cone, 45.001, 10.0));
        static H: [f64; 4] = [0.0, 2.0, 0.0, 0.0];
        let terr = Realism {
            terrain: Some(TerrainMask { horizon_deg: &H }),
            ..Realism::OFF
        };
        // Sector 1 is [90, 180).
        assert!(blind(&terr, 1.999, 90.0));
        assert!(!blind(&terr, 2.0, 90.0));
        assert!(!blind(&terr, 2.001, 179.999));
        assert!(blind(&terr, 1.0, 179.999));
        assert!(!blind(&terr, 1.0, 180.0));
        assert!(!blind(&terr, 1.0, 89.999));
        assert!(!blind(&Realism::OFF, 89.9, 10.0));
    }

    // REQ: OA-SIM-054
    #[test]
    fn the_garble_chance_rises_with_neighbours() {
        let g = Garble {
            dr_m: 3_000.0,
            daz_deg: 2.0,
            base_rate: 0.1,
            pair_rate: 0.5,
            mode_s_ac_share: 0.0,
        };
        assert!((garble_chance(&g, 0) - 0.1).abs() < 1e-15);
        assert!((garble_chance(&g, 1) - 0.55).abs() < 1e-15);
        assert!((garble_chance(&g, 2) - 0.775).abs() < 1e-15);
    }

    // REQ: OA-SIM-055
    #[test]
    fn the_ring_mean_falls_with_range_and_is_zero_at_and_beyond_the_limit() {
        let r = RingAround {
            max_range_m: 10_000.0,
            plots_at_zero: 4.0,
            suppression: 0.5,
            spread_deg: 3.0,
        };
        assert_eq!(ring_mean(&r, 0.0), 2.0);
        assert_eq!(ring_mean(&r, 5_000.0), 1.0);
        assert!((ring_mean(&r, 9_999.0) - 2.0e-4).abs() < 1e-12);
        assert_eq!(ring_mean(&r, 10_000.0), 0.0);
        assert_eq!(ring_mean(&r, 10_001.0), 0.0);
        let full = RingAround {
            suppression: 1.0,
            ..r
        };
        assert_eq!(ring_mean(&full, 0.0), 0.0);
    }

    #[test]
    fn poisson_counts_have_the_stated_mean() {
        let mut rng = Rng::from_seed(9);
        let n = 20_000;
        let sum: u64 = (0..n).map(|_| u64::from(poisson(3.0, &mut rng))).sum();
        let mean = sum as f64 / f64::from(n);
        assert!((mean - 3.0).abs() < 0.05, "{mean}");
    }
}

//! Named radar error profiles. Core (pure).
//!
//! Every number here is a row of docs/BENCHMARKS.md section 3.1, "Simulated sensor inputs",
//! and is cited at its constant. Nothing is invented. Two things the table does not give, and
//! which therefore are parameters of the site and not of the profile: range and azimuth bias
//! (no sourced value; see [`crate::radar::RadarSite`]) and the split-plot geometry.
//!
//! The detection, false and split rates are one row of the table ("SSR detection; false target
//! reports; split reports; Mode A / Mode C code detection", ICAO SURICG/6 IP/04 Table 1, quoting
//! the 1997 EUROCONTROL standard, grade S). The table gives them as bounds (">97%", "<0.1%",
//! "<0.3%", ">98% / >96%"); each profile uses the bound itself as the rate. They are the
//! only SSR rates in the table, so the two ATC-302 profiles reuse them (the ATC-302 rows give
//! error figures only); that reuse is an assumption.

use crate::realism::{Drift, Fade, Fruit, Garble, PdRange, Realism, Reflector, RingAround};

/// Scan period of a terminal radar, seconds (docs/BENCHMARKS.md 3.1: Stone and Anderson Table 1;
/// ATC-302 section 2).
pub const SCAN_TERMINAL_S: f64 = 4.8;
/// Scan period of an en-route radar, seconds (same row).
pub const SCAN_EN_ROUTE_S: f64 = 12.0;
/// Effective earth radius factor of the standard atmosphere, 4/3. An assumption of the
/// line-of-sight model (the usual radar-horizon convention), not a row of the table.
pub const EARTH_K_STANDARD: f64 = 4.0 / 3.0;

/// SSR detection probability: ">97%" (ICAO SURICG/6 IP/04 Table 1, row 3 of the sensor table).
pub const SSR_PD: f64 = 0.97;
/// Mode A code detection: ">98%" (same row).
pub const SSR_PD_MODE_A: f64 = 0.98;
/// Mode C code detection: ">96%" (same row).
pub const SSR_PD_MODE_C: f64 = 0.96;
/// False target reports: "<0.1%" of plots (same row).
pub const SSR_FALSE_RATE: f64 = 0.001;
/// Split reports: "<0.3%" of plots (same row).
pub const SSR_SPLIT_RATE: f64 = 0.003;

/// One radar's error and detection model. Plain data (A1); A7.2: cold struct, size guard
/// waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarProfile {
    pub name: &'static str,
    /// Random range error, one sigma, metres.
    pub range_sigma_m: f64,
    /// Random azimuth error, one sigma, degrees.
    pub az_sigma_deg: f64,
    /// Range quantum, metres; 0 for none.
    pub range_quantum_m: f64,
    /// Altitude resolution, feet (100 Mode C, 25 Mode S).
    pub alt_quantum_ft: i32,
    /// Whether plots carry the Mode S address.
    pub mode_s: bool,
    /// Probability that a target in coverage is detected on a scan.
    pub pd: f64,
    /// Probability that a detected plot carries its Mode A code.
    pub pd_mode_a: f64,
    /// Probability that a detected plot carries its altitude code.
    pub pd_alt: f64,
    /// Probability, per true plot, of one extra false plot in the same scan.
    pub false_rate: f64,
    /// Probability that a true plot is split in two.
    pub split_rate: f64,
    /// Opt-in real-radar behaviour; [`Realism::OFF`] for the three sourced profiles.
    pub realism: Realism,
}

/// MSSR, the EUROCONTROL 1997 standard's random errors: range 70 m, azimuth 0.08 degree (one
/// sigma). Table 3.1 row "MSSR random error": NLR-CR-2004-472 section 7.1 Table 4, quoting
/// SUR.ET1.ST01.1000-STD-01-01. Mode C resolution 100 ft (NLR-CR-2004-472 section 3). Not a
/// Mode S sensor: no address on the plot (use struct update with `mode_s: true` for one).
pub const MSSR_EUROCONTROL_1997: RadarProfile = RadarProfile {
    name: "MSSR_EUROCONTROL_1997",
    range_sigma_m: 70.0,
    az_sigma_deg: 0.08,
    range_quantum_m: 0.0,
    alt_quantum_ft: 100,
    mode_s: false,
    pd: SSR_PD,
    pd_mode_a: SSR_PD_MODE_A,
    pd_alt: SSR_PD_MODE_C,
    false_rate: SSR_FALSE_RATE,
    split_rate: SSR_SPLIT_RATE,
    realism: Realism::OFF,
};

/// Mode S sensor, the FAA test assumption of MIT Lincoln Laboratory ATC-302 (Gertz and
/// Kaminsky 2002) section 4.1: range 7.6 m (25 ft), azimuth 1 mrad (0.057 degree), one sigma.
/// Table 3.1 row "Mode S sensor". Altitude resolution 25 ft (NLR-CR-2004-472 section 3).
pub const MODE_S_ATC302: RadarProfile = RadarProfile {
    name: "MODE_S_ATC302",
    range_sigma_m: 7.6,
    az_sigma_deg: 1.0e-3 * 180.0 / std::f64::consts::PI,
    range_quantum_m: 0.0,
    alt_quantum_ft: 25,
    mode_s: true,
    pd: SSR_PD,
    pd_mode_a: SSR_PD_MODE_A,
    pd_alt: SSR_PD_MODE_C,
    false_rate: SSR_FALSE_RATE,
    split_rate: SSR_SPLIT_RATE,
    realism: Realism::OFF,
};

/// Older SSR CD-2, the FAA test assumption of ATC-302 section 4.1: range 30.5 m (100 ft) with a
/// 1/8 NM quantum, azimuth 3 mrad (one sigma). Table 3.1 row "Older SSR CD-2". Mode C 100 ft.
pub const SSR_CD2_ATC302: RadarProfile = RadarProfile {
    name: "SSR_CD2_ATC302",
    range_sigma_m: 30.5,
    az_sigma_deg: 3.0e-3 * 180.0 / std::f64::consts::PI,
    range_quantum_m: 1852.0 / 8.0,
    alt_quantum_ft: 100,
    mode_s: false,
    pd: SSR_PD,
    pd_mode_a: SSR_PD_MODE_A,
    pd_alt: SSR_PD_MODE_C,
    false_rate: SSR_FALSE_RATE,
    split_rate: SSR_SPLIT_RATE,
    realism: Realism::OFF,
};

/// Every named profile.
pub const PROFILES: [RadarProfile; 3] = [MSSR_EUROCONTROL_1997, MODE_S_ATC302, SSR_CD2_ATC302];

/// Every named profile with the realism effects on (the sourced profiles above stay as they are).
pub const REALISTIC_PROFILES: [RadarProfile; 1] = [REALISTIC_MSSR];

/// The profile called `name`, if any (a sourced profile or a realistic one).
pub fn profile_by_name(name: &str) -> Option<RadarProfile> {
    PROFILES
        .iter()
        .chain(REALISTIC_PROFILES.iter())
        .copied()
        .find(|p| p.name == name)
}

/// Speed of light, m/s (exact).
const C_MPS: f64 = 299_792_458.0;

/// `realistic_mssr`: [`MSSR_EUROCONTROL_1997`] with every [`Realism`] effect on. The errors and
/// rates of the base profile are the sourced ones; each effect's number is cited at its field, or
/// marked `GUESS` with why: there is no published value, and the number is a plausible magnitude
/// that a user should replace with a measured one. The crate README lists them in a table.
pub const REALISTIC_MSSR: RadarProfile = RadarProfile {
    name: "realistic_mssr",
    realism: Realism {
        // Overall Pd is the sourced SSR_PD (">97%", SURICG/6 IP/04 Table 1). GUESS: a mean fade
        // of 3 scans; no published run length was found, only that misses are not independent.
        fade: Some(Fade {
            mean_len_scans: 3.0,
            pd: SSR_PD,
        }),
        // GUESS: a knee at 70% of coverage and 85% of Pd left at the edge; the standard asks for
        // >97% within coverage and says nothing about the roll-off at its edge.
        pd_range: Some(PdRange {
            knee_frac: 0.7,
            edge_factor: 0.85,
        }),
        // GUESS: 45 degrees; open-array SSR antennas have a cone of silence above the radar but
        // its angle was not found in a source (it depends on the antenna).
        cone_elev_deg: Some(45.0),
        // No terrain source in the crate: a viewshed table goes here (see `TerrainMask`).
        terrain: None,
        // Ground, weather and anomalous-propagation clutter are primary-radar echoes: a secondary
        // radar receives transponder replies and does not see them, so they are off here (they
        // are for a primary-radar profile). Its false targets are FRUIT and ring-around below.
        ground: None,
        weather: None,
        anomalous: None,
        // GUESS: a 1.6 km wall 6 km out at 135 degrees reflecting a third of the scans.
        reflector: Some(Reflector {
            az_deg: 135.0,
            range_m: 6_000.0,
            half_width_m: 800.0,
            pd: 0.3,
        }),
        // The mechanisms are described in ICAO Doc 9684 (Manual on SSR systems); the numbers are
        // not taken from it. GUESS: 0.2 FRUIT plots per scan survive the defruiter.
        fruit: Some(Fruit { mean_per_scan: 0.2 }),
        // GUESS: ring-around out to 20 km with 90% of side-lobe replies suppressed, so 0.2 copies
        // at zero range (2.0 x 0.1), spread over 3 degrees either side.
        ring_around: Some(RingAround {
            max_range_m: 20_000.0,
            plots_at_zero: 2.0,
            suppression: 0.9,
            spread_deg: 3.0,
        }),
        garble: Some(Garble {
            // Two replies overlap when their ranges differ by under half the 20.3 us framing
            // interval (F1 to F2) of an SSR reply, times c (ICAO Annex 10 Vol IV: the framing pulses F1 and F2 of a Mode A/C reply).
            dr_m: 20.3e-6 * C_MPS / 2.0,
            // GUESS: 2.4 degrees, a typical SSR beamwidth (not checked against a data sheet).
            daz_deg: 2.4,
            // GUESS: no garble without an overlap; half the overlapped replies are garbled.
            base_rate: 0.0,
            pair_rate: 0.5,
            // Only Mode A/C replies garble. This base profile is not a Mode S sensor, so every
            // plot is one; a Mode S site would set the share of Mode S replies that are Mode A/C.
            mode_s_ac_share: 0.0,
        }),
        // GUESS: 5 m and 0.005 degrees an hour; slow drift is reported for real radars but no
        // rate was found.
        drift: Some(Drift {
            range_m_per_h: 5.0,
            az_deg_per_h: 0.005,
        }),
        // ESASSP R6, the relative time of applicability of two nearby aircraft, is within 0.3 s
        // RMS (docs/BENCHMARKS.md 3.1, EUROCONTROL-SPEC-0147). Independent jitter on two plots
        // has a difference of sqrt(2) times one plot's, so one sigma is 0.3 / sqrt(2): the bound,
        // not a measured jitter.
        time_jitter_s: 0.3 / std::f64::consts::SQRT_2,
    },
    ..MSSR_EUROCONTROL_1997
};

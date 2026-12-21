//! A wide area multilateration (WAM) system over the truth, written as CAT020 target reports and
//! CAT019 status messages. Core (pure): a function of the truth, the system and the seed.
//!
//! Where a radar sees an aircraft once a revolution, a WAM system reports every aircraft in
//! coverage at a fixed update period, in WGS-84 coordinates. For every truth leg and every update
//! cycle `k` (cycle `k` is at `epoch + k * period`) the truth is queried at that instant; an
//! aircraft inside the coverage circle about the system's reference point is detected with the
//! probability `pd`, and its position gets independent Gaussian errors, `sigma_m` on each of the
//! east and north axes, applied as a metric offset. The altitude is the truth's barometric altitude
//! in whole flight levels of 1/4 (25 ft), the Mode 3/A code is the same sequence the radar gives,
//! and an aircraft with an ICAO address reports it (Mode S multilateration), the others do not
//! (non-Mode S multilateration, an anonymous report).
//!
//! The stream written by [`to_wam_stream`] holds one CAT020 block per update cycle with a report
//! and one CAT019 periodic status message (message type 2, operational) per status period, in
//! time order, so a reader sees the system alive over empty sky. Randomness: one stream per
//! (aircraft, cycle) from [`crate::prng::Rng::from_stream`]; the draw order is detection, Mode A
//! presence, altitude presence, east error, north error. Every number here is a parameter of the
//! run: no standard or published system supplies a default.

use oa_adsb::NON_ICAO;
use oa_asterix::cat019::{Cat019, SystemStatus019, NOGO_OPERATIONAL, PERIODIC_STATUS};
use oa_asterix::cat020::{Accuracy020, Cat020, FlightLevel020, Sdp020, Trd020};
use oa_asterix::units::{CAT020_FL, CAT020_POS_BITS, CAT020_SIGMA_M};
use oa_asterix::{
    e7_to_raw, encode_block, ms_to_time128, Block, Mode3a, RawItem, RawPosition, SourceId,
};
use oa_truth::{
    aircraft_addrs, leg_end_ns, leg_start_ns, legs_of, truth_at, LegIx, Truth, TruthQuery,
};

use crate::error::SimError;
use crate::geom::{frame_at, offset_deg, offset_geodesic_deg, polar_of};
use crate::plots::{NONE_ADDR, NONE_ALT, NONE_CODE};
use crate::prng::Rng;

/// Limit: reports in one run, 64 Mi (a day over one system is a few million).
pub const MAX_WAM_REPORTS: usize = 64 * 1024 * 1024;
/// Limit: reports written in one CAT020 block (one update cycle, split past this).
pub const WAM_RECORDS_PER_BLOCK: usize = 1000;
/// A stream salt, so a WAM system's draws are not those of a radar with the same seed.
const SALT_WAM: u64 = 0x5741_4D00_0000_0000;

/// A WAM system and its run settings. Plain data (A1); A7.2: cold struct, size guard waived.
///
/// There is deliberately no `Default`: the accuracy, the update period and the detection
/// probability have no sourced value, so every run states them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WamSite {
    /// The system's reference point, degrees.
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// Height of the reference point above mean sea level, metres.
    pub height_m: f64,
    /// Radius of coverage about the reference point, metres.
    pub coverage_range_m: f64,
    /// Time between the reports of one aircraft, seconds.
    pub update_period_s: f64,
    /// Time between status messages, seconds.
    pub status_period_s: f64,
    /// The instant (Unix ns) of cycle 0.
    pub epoch_ns: i64,
    /// Position error on each of the east and north axes, one sigma, metres.
    pub sigma_m: f64,
    /// Probability a covered aircraft is reported in a cycle.
    pub pd: f64,
    /// Probability a report carries its Mode 3/A code.
    pub pd_mode_a: f64,
    /// Probability a report carries its flight level.
    pub pd_alt: f64,
    pub sac: u8,
    pub sic: u8,
}

/// One WAM report with its scoring label. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WamReport {
    /// Report time, Unix nanoseconds.
    pub time_ns: i64,
    /// Update cycle since the epoch.
    pub cycle: i64,
    /// Measured position, degrees.
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// Pressure altitude, feet, or [`NONE_ALT`].
    pub alt_ft: i32,
    /// Mode 3/A code, or [`NONE_CODE`].
    pub mode_a: u16,
    /// Reported 24-bit address, or [`NONE_ADDR`].
    pub addr: u32,
    /// The true aircraft behind the report (scoring only).
    pub truth_addr: u32,
}

/// What a run did. Plain record (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WamStats {
    pub aircraft: u64,
    pub legs: u64,
    /// Aircraft-cycle pairs examined.
    pub cycles: u64,
    /// No truth at the cycle's instant.
    pub no_truth: u64,
    /// Outside the coverage circle.
    pub out_of_range: u64,
    /// In coverage and not reported.
    pub missed: u64,
    /// Reports produced.
    pub reports: u64,
}

fn check_site(s: &WamSite) -> Result<(), SimError> {
    let fin = |v: f64| v.is_finite();
    if !(fin(s.lat_deg) && (-90.0..=90.0).contains(&s.lat_deg)) {
        return Err(SimError::BadSite("latitude"));
    }
    if !(fin(s.lon_deg) && (-180.0..=180.0).contains(&s.lon_deg)) {
        return Err(SimError::BadSite("longitude"));
    }
    if !(fin(s.height_m) && (-500.0..=9000.0).contains(&s.height_m)) {
        return Err(SimError::BadSite("height"));
    }
    if !(fin(s.coverage_range_m) && s.coverage_range_m > 0.0 && s.coverage_range_m <= 1.0e6) {
        return Err(SimError::BadSite("coverage range"));
    }
    // At least 0.1 s, so the period is a whole number of nanoseconds over 1e8.
    if !(fin(s.update_period_s) && (0.1..=600.0).contains(&s.update_period_s)) {
        return Err(SimError::BadSite("update period"));
    }
    if !(fin(s.status_period_s) && (0.1..=600.0).contains(&s.status_period_s)) {
        return Err(SimError::BadSite("status period"));
    }
    if !(i64::MIN / 2..=i64::MAX / 2).contains(&s.epoch_ns) {
        return Err(SimError::BadSite("epoch"));
    }
    // A sigma of 1 m to 1 km: the CAT020 deviation of position carries up to 16 km, and a
    // sigma under a metre is not a multilateration system's.
    if !(fin(s.sigma_m) && (1.0..=1000.0).contains(&s.sigma_m)) {
        return Err(SimError::BadSite("position sigma"));
    }
    for (v, w) in [
        (s.pd, "detection probability"),
        (s.pd_mode_a, "Mode A probability"),
        (s.pd_alt, "altitude probability"),
    ] {
        if !(0.0..=1.0).contains(&v) {
            return Err(SimError::BadSite(w));
        }
    }
    Ok(())
}

/// The update period as whole nanoseconds.
pub fn update_period_ns(site: &WamSite) -> i64 {
    (site.update_period_s * 1.0e9).round() as i64
}

/// The status period as whole nanoseconds.
pub fn status_period_ns(site: &WamSite) -> i64 {
    (site.status_period_s * 1.0e9).round() as i64
}

fn mode_a_codes() -> Vec<u16> {
    (1u16..=0o7777)
        .filter(|c| !matches!(*c, 0o7500 | 0o7600 | 0o7700))
        .collect()
}

/// Simulates the system over the truth for the cycles whose instant is in `[from_ns, to_ns)`.
/// Reports are in time order (cycle, then address).
pub fn simulate_wam(
    truth: &Truth,
    site: &WamSite,
    seed: u64,
    from_ns: i64,
    to_ns: i64,
) -> Result<(Vec<WamReport>, WamStats), SimError> {
    check_site(site)?;
    let frame = frame_at(site.lat_deg, site.lon_deg, site.height_m);
    let p_ns = update_period_ns(site);
    let codes = mode_a_codes();
    let mut stats = WamStats::default();
    let mut rows: Vec<WamReport> = Vec::new();
    for (rank, &addr) in aircraft_addrs(truth).iter().enumerate() {
        stats.aircraft += 1;
        let mode_a = codes.get(rank % codes.len()).copied().unwrap_or(NONE_CODE);
        let rep_addr = if addr & NON_ICAO == 0 {
            addr
        } else {
            NONE_ADDR
        };
        let range = legs_of(truth, addr);
        for l in 0..range.count {
            let leg = LegIx(range.first.0 + l);
            let (Some(ls), Some(le)) = (leg_start_ns(truth, leg), leg_end_ns(truth, leg)) else {
                continue;
            };
            stats.legs += 1;
            let (lo, hi) = (ls.max(from_ns), le.min(to_ns.saturating_sub(1)));
            if lo > hi {
                continue;
            }
            let (Some(d0), Some(d1)) =
                (lo.checked_sub(site.epoch_ns), hi.checked_sub(site.epoch_ns))
            else {
                return Err(SimError::BadSite("epoch"));
            };
            // The first cycle at or after `lo`, the last at or before `hi`.
            let (k0, k1) = (-(-d0).div_euclid(p_ns), d1.div_euclid(p_ns));
            for k in k0..=k1 {
                stats.cycles += 1;
                let t = site.epoch_ns.saturating_add(k.saturating_mul(p_ns));
                let TruthQuery::Ok(s) = truth_at(truth, addr, t.div_euclid(1_000_000)) else {
                    stats.no_truth += 1;
                    continue;
                };
                let rem_s = t.rem_euclid(1_000_000) as f64 * 1.0e-9;
                let (lat, lon) = if t.rem_euclid(1_000_000) == 0 {
                    (s.lat_deg, s.lon_deg)
                } else {
                    let (e, n) = (s.vel_east_mps * rem_s, s.vel_north_mps * rem_s);
                    match offset_deg(s.lat_deg, s.lon_deg, e, n)
                        .or_else(|| offset_geodesic_deg(s.lat_deg, s.lon_deg, e, n))
                    {
                        Some(p) => p,
                        None => {
                            stats.no_truth += 1;
                            continue;
                        }
                    }
                };
                let h = s.baro_alt_ft.unwrap_or(0.0) * crate::geom::FT_M;
                let (r_true, _) = polar_of(&frame, lat, lon, h);
                if r_true > site.coverage_range_m {
                    stats.out_of_range += 1;
                    continue;
                }
                let mut rng = Rng::from_stream(seed, u64::from(addr) | SALT_WAM, k as u64);
                let det = rng.chance(site.pd);
                let has_a = rng.chance(site.pd_mode_a);
                let has_alt = rng.chance(site.pd_alt);
                let (ne, nn) = (rng.normal(), rng.normal());
                if !det {
                    stats.missed += 1;
                    continue;
                }
                let Some((mlat, mlon)) = offset_deg(lat, lon, ne * site.sigma_m, nn * site.sigma_m)
                    .or_else(|| {
                        offset_geodesic_deg(lat, lon, ne * site.sigma_m, nn * site.sigma_m)
                    })
                else {
                    stats.no_truth += 1;
                    continue;
                };
                let alt_ft = match s.baro_alt_ft {
                    Some(a) if has_alt => ((a / 25.0).round() * 25.0) as i32,
                    _ => NONE_ALT,
                };
                if rows.len() >= MAX_WAM_REPORTS {
                    return Err(SimError::TooManyPlots);
                }
                rows.push(WamReport {
                    time_ns: t,
                    cycle: k,
                    lat_deg: mlat,
                    lon_deg: mlon,
                    alt_ft,
                    mode_a: if has_a { mode_a } else { NONE_CODE },
                    addr: rep_addr,
                    truth_addr: addr,
                });
                stats.reports += 1;
            }
        }
    }
    rows.sort_by_key(|r| (r.cycle, r.truth_addr));
    Ok((rows, stats))
}

/// The time of day of an instant, 1/128 s counts.
fn time_of_day(t_ns: i64) -> u32 {
    let ms_of_day = t_ns.div_euclid(1_000_000).rem_euclid(86_400_000) as u32;
    ms_to_time128(ms_of_day) % (86_400 * 128)
}

/// One report as a CAT020 record. Refuses a position the element cannot hold, a Mode 3/A code
/// past 12 bits, an altitude past the 14-bit flight level and an address past 24 bits.
fn record_of(r: &WamReport, site: &WamSite) -> Result<Cat020, SimError> {
    let e7 = |deg: f64| (deg * 1.0e7).round();
    if !(-900_000_000.0..=900_000_000.0).contains(&e7(r.lat_deg))
        || !(-1_800_000_000.0..=1_800_000_000.0).contains(&e7(r.lon_deg))
    {
        return Err(SimError::Encode("I020/041 position"));
    }
    let mut rec = Cat020 {
        source: SourceId {
            sac: site.sac,
            sic: site.sic,
        },
        // Mode S multilateration with an address, non-Mode S without; SIM set as the radar's
        // records have it.
        descriptor: Some(Trd020 {
            ssr: r.addr == NONE_ADDR,
            mode_s: r.addr != NONE_ADDR,
            ext: vec![0x04],
            ..Trd020::default()
        }),
        time_of_day: Some(time_of_day(r.time_ns)),
        position: Some(RawPosition {
            lat: e7_to_raw(e7(r.lat_deg) as i32, CAT020_POS_BITS),
            lon: e7_to_raw(e7(r.lon_deg) as i32, CAT020_POS_BITS),
        }),
        accuracy: Some(Accuracy020 {
            sdp: Some(Sdp020 {
                sigma_x: sigma_counts(site.sigma_m)?,
                sigma_y: sigma_counts(site.sigma_m)?,
                rho_xy: 0,
            }),
            ..Accuracy020::default()
        }),
        ..Cat020::default()
    };
    if r.mode_a != NONE_CODE {
        if r.mode_a > 0o7777 {
            return Err(SimError::Encode("I020/070 Mode 3/A code"));
        }
        rec.mode3a = Some(Mode3a {
            code: r.mode_a,
            ..Mode3a::default()
        });
    }
    if r.alt_ft != NONE_ALT {
        // Flight level is the altitude in 100 ft, 1/4 FL (25 ft) per count.
        let raw = (f64::from(r.alt_ft) / 100.0 / CAT020_FL).round();
        if !(-8192.0..=8191.0).contains(&raw) {
            return Err(SimError::Encode("I020/090 flight level"));
        }
        rec.flight_level = Some(FlightLevel020 {
            raw: raw as i16,
            ..FlightLevel020::default()
        });
    }
    if r.addr != NONE_ADDR {
        if r.addr > 0xFF_FFFF {
            return Err(SimError::Encode("I020/220 address"));
        }
        rec.address = Some(r.addr);
    }
    Ok(rec)
}

fn sigma_counts(sigma_m: f64) -> Result<u16, SimError> {
    let n = (sigma_m / CAT020_SIGMA_M).round();
    if !(0.0..=65_535.0).contains(&n) {
        return Err(SimError::Encode("I020/500 sigma"));
    }
    Ok(n as u16)
}

/// The reports as CAT020 data blocks, concatenated, in table order: a new block at each change of
/// cycle and every [`WAM_RECORDS_PER_BLOCK`] records.
pub fn to_cat020(reports: &[WamReport], site: &WamSite) -> Result<Vec<u8>, SimError> {
    check_site(site)?;
    let mut out = Vec::new();
    let mut batch: Vec<Cat020> = Vec::new();
    let mut batch_cycle = i64::MIN;
    let flush = |batch: &mut Vec<Cat020>, out: &mut Vec<u8>| -> Result<(), SimError> {
        if batch.is_empty() {
            return Ok(());
        }
        let b = encode_block(&Block::Cat020(std::mem::take(batch)))
            .map_err(|e| SimError::Asterix(e.to_string()))?;
        out.extend_from_slice(&b);
        Ok(())
    };
    for r in reports {
        if r.cycle != batch_cycle || batch.len() >= WAM_RECORDS_PER_BLOCK {
            flush(&mut batch, &mut out)?;
            batch_cycle = r.cycle;
        }
        batch.push(record_of(r, site)?);
    }
    flush(&mut batch, &mut out)?;
    Ok(out)
}

/// One CAT019 periodic status message at `t_ns`: the system is operational, and the record also
/// carries the reference point (I019/600 and I019/610) as the raw items an operator expects.
pub fn status_block(site: &WamSite, t_ns: i64) -> Result<Vec<u8>, SimError> {
    let raw_pos = |deg: f64| -> Result<[u8; 4], SimError> {
        // 180/2^30 degrees a count.
        let n = (deg * 1_073_741_824.0 / 180.0).round();
        if !(-1_073_741_824.0..=1_073_741_824.0).contains(&n) {
            return Err(SimError::Encode("I019/600 position"));
        }
        Ok((n as i32).to_be_bytes())
    };
    let mut position = raw_pos(site.lat_deg)?.to_vec();
    position.extend_from_slice(&raw_pos(site.lon_deg)?);
    // 0.25 m a count, two's complement.
    let h = (site.height_m / 0.25).round();
    if !(-32_768.0..=32_767.0).contains(&h) {
        return Err(SimError::Encode("I019/610 height"));
    }
    let rec = Cat019 {
        source: SourceId {
            sac: site.sac,
            sic: site.sic,
        },
        message_type: PERIODIC_STATUS,
        time_of_day: Some(time_of_day(t_ns)),
        status: Some(SystemStatus019 {
            nogo: NOGO_OPERATIONAL,
            ..SystemStatus019::default()
        }),
        raw: vec![
            RawItem {
                frn: 8,
                bytes: position,
            },
            RawItem {
                frn: 9,
                bytes: (h as i16).to_be_bytes().to_vec(),
            },
        ],
    };
    encode_block(&Block::Cat019(vec![rec])).map_err(|e| SimError::Asterix(e.to_string()))
}

/// The status period `k` instant: status messages are at `epoch + k * status period`.
pub fn status_time_ns(site: &WamSite, k: i64) -> i64 {
    site.epoch_ns
        .saturating_add(k.saturating_mul(status_period_ns(site)))
}

/// The reports as CAT020 blocks with one CAT019 periodic status message per status period of
/// `site` whose instant is in `[window.0, window.1)`, each placed before the first block at or
/// after its instant, so the stream is in time order. A system with no report still sends its
/// status messages: it is alive over empty sky.
pub fn to_wam_stream(
    reports: &[WamReport],
    site: &WamSite,
    window: (i64, i64),
) -> Result<Vec<u8>, SimError> {
    check_site(site)?;
    let p = status_period_ns(site).max(1);
    // The first status message not before the window.
    let mut next_k = window.0.saturating_sub(site.epoch_ns).div_euclid(p) - 1;
    while status_time_ns(site, next_k) < window.0 {
        next_k += 1;
    }
    let mut out = Vec::new();
    let mut batch: Vec<Cat020> = Vec::new();
    let mut batch_cycle = i64::MIN;
    let mut batch_time = i64::MIN;
    // Status messages up to and including `upto`, in order.
    let statuses = |next_k: &mut i64, upto: i64, out: &mut Vec<u8>| -> Result<(), SimError> {
        while status_time_ns(site, *next_k) <= upto && status_time_ns(site, *next_k) < window.1 {
            out.extend_from_slice(&status_block(site, status_time_ns(site, *next_k))?);
            *next_k += 1;
        }
        Ok(())
    };
    let flush = |batch: &mut Vec<Cat020>,
                 at: i64,
                 next_k: &mut i64,
                 out: &mut Vec<u8>|
     -> Result<(), SimError> {
        if batch.is_empty() {
            return Ok(());
        }
        statuses(next_k, at, out)?;
        let b = encode_block(&Block::Cat020(std::mem::take(batch)))
            .map_err(|e| SimError::Asterix(e.to_string()))?;
        out.extend_from_slice(&b);
        Ok(())
    };
    for r in reports {
        if r.cycle != batch_cycle || batch.len() >= WAM_RECORDS_PER_BLOCK {
            flush(&mut batch, batch_time, &mut next_k, &mut out)?;
            batch_cycle = r.cycle;
            batch_time = r.time_ns;
        }
        batch.push(record_of(r, site)?);
    }
    flush(&mut batch, batch_time, &mut next_k, &mut out)?;
    statuses(&mut next_k, i64::MAX, &mut out)?;
    Ok(out)
}

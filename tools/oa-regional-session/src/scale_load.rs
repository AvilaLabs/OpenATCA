//! Deterministic synthetic ADS-B load for the simultaneous-track scale test (CAP gate J1c). Shell
//! (B1, B3, B7).
//!
//! A seed and a variant fix every aircraft, every report and every byte of every input row: no
//! clock and no randomness outside the seed (RULESET B6). Rows are produced in the session's
//! normal input form (the normalized `POS` line) and read back through [`parse_event_line`], so a
//! generated report goes through the same strict parser as a recorded one. Positions are
//! dead-reckoned in integer fixed point from each aircraft's start; the only floating-point
//! operations are `+ - * /` and rounding (series for sine and cosine, no libm call), which IEEE 754
//! fixes bit for bit on every supported target.
//!
//! The synthetic aircraft are not recorded traffic and carry no facility claim.

use crate::session::ReceiptBatch;

const SECOND_NS: i64 = 1_000_000_000;
/// One nautical mile is 1,852 m by definition; one degree of latitude is sixty of them, in mm.
const MM_PER_DEG: i128 = 60 * 1_852 * 1_000;
/// Millimetres per second of one knot, to the nearest whole value of 1852000/3600 (514.444...).
const MMPS_PER_KNOT: f64 = 514.444_444;
/// The centre of the dense terminal cluster (a Chicago-area point, synthetic use only), e7 degrees.
pub const CLUSTER_LAT_E7: i32 = 419_786_000;
pub const CLUSTER_LON_E7: i32 = -879_048_000;
/// Aircraft the CONUS variant places in the terminal cluster, and the cluster's radius, NM.
pub const CLUSTER_AIRCRAFT: usize = 600;
/// The load the cluster size is quoted for: 600 of 10,000.
pub const FULL_LOAD: usize = 10_000;
pub const CLUSTER_RADIUS_NM: f64 = 40.0;
/// Radius of the worst-case variant's single region, NM.
pub const DENSE_RADIUS_NM: f64 = 100.0;
/// Report interval classes, seconds, and their weights out of 100 (mean about 2.9 s).
const INTERVALS_S: [(u32, u32); 5] = [(1, 10), (2, 20), (3, 40), (4, 20), (5, 10)];
const PI: f64 = core::f64::consts::PI;

/// Which load to generate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadVariant {
    /// Spread over the continental US with a dense terminal cluster of [`CLUSTER_AIRCRAFT`].
    Conus,
    /// Every aircraft within [`DENSE_RADIUS_NM`] of the cluster centre.
    Dense,
}

impl LoadVariant {
    /// Stable name for tables and command lines.
    pub fn name(self) -> &'static str {
        match self {
            LoadVariant::Conus => "conus",
            LoadVariant::Dense => "dense",
        }
    }

    /// Parses [`LoadVariant::name`].
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "conus" => Some(LoadVariant::Conus),
            "dense" => Some(LoadVariant::Dense),
            _ => None,
        }
    }
}

/// The load: how many aircraft, which variant, which seed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadSpec {
    pub seed: u64,
    pub aircraft: usize,
    pub variant: LoadVariant,
}

/// One aircraft's fixed plan. Plain data (A1); A7.2: cold struct, one per simulated aircraft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    address: u32,
    callsign: [u8; 8],
    lat0_e7: i32,
    lon0_e7: i32,
    /// 1e6 over the cosine of the start latitude: the longitude degrees one latitude degree of
    /// east travel spans.
    lon_scale_ppm: i64,
    east_mmps: i32,
    north_mmps: i32,
    alt0_ft: i32,
    vrate_fpm: i32,
    alt_lo_ft: i32,
    alt_hi_ft: i32,
    interval_s: u32,
    phase_s: u32,
    salt: u64,
}

/// SplitMix64: the whole source of "randomness", a pure function of the seed and a counter.
#[derive(Clone, Copy)]
struct Mix(u64);

impl Mix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value in `lo..=hi`.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        let span = u64::try_from(hi - lo + 1).unwrap_or(1).max(1);
        lo + i64::try_from(self.next() % span).unwrap_or(0)
    }

    /// A value in `[0, 1)` with 24 bits.
    fn unit(&mut self) -> f64 {
        (self.next() >> 40) as f64 / 16_777_216.0
    }
}

/// Sine of `x` radians, `|x| <= 2*PI`, by the Taylor series to degree 15 after reduction to
/// `[-PI, PI]`: only `+ - * /`, so bit-identical everywhere. Error under 1e-7.
fn sin_series(x: f64) -> f64 {
    let mut x = x;
    if x > PI {
        x -= 2.0 * PI;
    } else if x < -PI {
        x += 2.0 * PI;
    }
    let x2 = x * x;
    let mut term = x;
    let mut sum = x;
    let mut k = 1.0;
    while k < 8.0 {
        term = -term * x2 / ((2.0 * k) * (2.0 * k + 1.0));
        sum += term;
        k += 1.0;
    }
    sum
}

fn cos_series(x: f64) -> f64 {
    sin_series(x + PI / 2.0)
}

/// The start point and heading of one aircraft, in the region the variant asks for.
fn start_point(mix: &mut Mix, variant: LoadVariant, clustered: bool) -> (i32, i32) {
    let in_disc = |mix: &mut Mix, radius_nm: f64| {
        let r_m = radius_nm * 1_852.0 * sqrt_newton(mix.unit());
        let theta = mix.unit() * 2.0 * PI - PI;
        let north_m = r_m * cos_series(theta);
        let east_m = r_m * sin_series(theta);
        let lat_e7 = f64::from(CLUSTER_LAT_E7) + north_m / 111_120.0 * 1.0e7;
        let cos_lat = cos_series(f64::from(CLUSTER_LAT_E7) / 1.0e7 * PI / 180.0);
        let lon_e7 = f64::from(CLUSTER_LON_E7) + east_m / (111_120.0 * cos_lat) * 1.0e7;
        (lat_e7.round() as i32, lon_e7.round() as i32)
    };
    if clustered {
        return in_disc(mix, CLUSTER_RADIUS_NM);
    }
    match variant {
        LoadVariant::Dense => in_disc(mix, DENSE_RADIUS_NM),
        LoadVariant::Conus => {
            let lat = mix.range(260_000_000, 480_000_000);
            let lon = mix.range(-1_230_000_000, -700_000_000);
            (lat as i32, lon as i32)
        }
    }
}

/// Square root by Newton's method from a fixed start: `+ - * /` only.
fn sqrt_newton(x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = if x > 1.0 { x } else { 1.0 };
    for _ in 0..40 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// Altitude band, climb rate and speed of one aircraft: `(alt0, vrate, lo, hi, knots)`.
fn profile(mix: &mut Mix, variant: LoadVariant, clustered: bool) -> (i32, i32, i32, i32, i64) {
    let class = mix.range(0, 99);
    if clustered || variant == LoadVariant::Dense {
        // Terminal speeds and altitudes; a dense region of fast cruise traffic would leave it
        // inside ten minutes, which is not the stress this variant asks for.
        let knots = mix.range(120, 250);
        let alt0 = mix.range(1_500, if clustered { 10_000 } else { 30_000 }) as i32;
        let (lo, hi) = (1_500, if clustered { 12_000 } else { 36_000 });
        let vrate = match class {
            0..=39 => 0,
            40..=69 => mix.range(500, 2_000) as i32,
            _ => -(mix.range(500, 1_800) as i32),
        };
        return (alt0, vrate, lo, hi, knots);
    }
    match class {
        0..=69 => (
            mix.range(28_000, 41_000) as i32,
            0,
            28_000,
            41_000,
            mix.range(420, 500),
        ),
        70..=84 => (
            mix.range(3_000, 25_000) as i32,
            mix.range(1_500, 3_000) as i32,
            3_000,
            38_000,
            mix.range(250, 420),
        ),
        _ => (
            mix.range(15_000, 38_000) as i32,
            -(mix.range(1_000, 2_500) as i32),
            2_500,
            38_000,
            mix.range(250, 400),
        ),
    }
}

fn pick_interval(mix: &mut Mix) -> u32 {
    let mut roll = mix.range(0, 99);
    for (interval, weight) in INTERVALS_S {
        roll -= i64::from(weight);
        if roll < 0 {
            return interval;
        }
    }
    3
}

fn build_plan(spec: &LoadSpec, index: usize) -> Plan {
    let key = (index as u64).wrapping_mul(0xD1B5_4A32_D192_ED03);
    let mut mix = Mix(spec.seed ^ key);
    // CLUSTER_AIRCRAFT aircraft of a full load (the same share of a smaller one) are in the cluster, evenly spread through the index range
    // so the cluster survives any prefix cut of the load.
    let want = (spec.aircraft * CLUSTER_AIRCRAFT / FULL_LOAD) as u64;
    let n = spec.aircraft.max(1) as u64;
    let i = index as u64;
    let clustered = spec.variant == LoadVariant::Conus && (i * want) / n != ((i + 1) * want) / n;
    let (lat0_e7, lon0_e7) = start_point(&mut mix, spec.variant, clustered);
    let (alt0_ft, vrate_fpm, alt_lo_ft, alt_hi_ft, knots) =
        profile(&mut mix, spec.variant, clustered);
    let heading = mix.unit() * 2.0 * PI - PI;
    let speed_mmps = knots as f64 * MMPS_PER_KNOT;
    let cos_lat = cos_series(f64::from(lat0_e7) / 1.0e7 * PI / 180.0);
    let interval_s = pick_interval(&mut mix);
    let phase_s = u32::try_from(mix.range(0, i64::from(interval_s) - 1)).unwrap_or(0);
    // Multiplying by an odd constant is a bijection of 24 bits: distinct, nonzero addresses.
    let address = (((index as u64 + 1).wrapping_mul(0x9E37_79B1)) & 0x00ff_ffff) as u32;
    let mut callsign = *b"SYN00000";
    let mut n = index + 1;
    for slot in callsign.iter_mut().rev().take(5) {
        *slot = b'0' + (n % 10) as u8;
        n /= 10;
    }
    Plan {
        address,
        callsign,
        lat0_e7,
        lon0_e7,
        lon_scale_ppm: (1.0e6 / cos_lat).round() as i64,
        east_mmps: (speed_mmps * sin_series(heading)).round() as i32,
        north_mmps: (speed_mmps * cos_series(heading)).round() as i32,
        alt0_ft,
        vrate_fpm,
        alt_lo_ft,
        alt_hi_ft,
        interval_s,
        phase_s,
        salt: mix.next(),
    }
}

/// An aircraft of the load flies a straight leg of this many milliseconds and then starts it again from
/// its first position, so a load of many hours stays inside valid coordinates (a straight line at
/// 450 knots leaves them in about nine hours). No leg of an hour or less is changed.
const LEG_MS: i64 = 3_600_000;

/// One report of a plan at `t_ms` after the load's start, as `(lat_e7, lon_e7, alt_ft, vrate_fpm)`.
/// A 5 m deterministic jitter on each horizontal axis stands in for receiver noise.
fn report_state(p: &Plan, t_ms: i64, frame: u32) -> (i32, i32, i32, i32) {
    let mut mix = Mix(p.salt ^ u64::from(frame));
    let jitter_n = i128::from(mix.range(-5_000, 5_000));
    let jitter_e = i128::from(mix.range(-5_000, 5_000));
    let north_mm = i128::from(p.north_mmps) * i128::from(t_ms) / 1_000 + jitter_n;
    let east_mm = i128::from(p.east_mmps) * i128::from(t_ms) / 1_000 + jitter_e;
    let dlat = north_mm * 10_000_000 / MM_PER_DEG;
    let dlon = east_mm * 10_000_000 / MM_PER_DEG * i128::from(p.lon_scale_ppm) / 1_000_000;
    let lat = i128::from(p.lat0_e7) + dlat;
    let lon = i128::from(p.lon0_e7) + dlon;
    let climbed = i64::from(p.vrate_fpm) * t_ms / 60_000;
    let raw_alt = i64::from(p.alt0_ft) + climbed;
    let alt = raw_alt.clamp(i64::from(p.alt_lo_ft), i64::from(p.alt_hi_ft));
    // Levelled off at a band edge: the report says so.
    let vrate = if alt == raw_alt { p.vrate_fpm } else { 0 };
    (
        i32::try_from(lat).unwrap_or(0),
        i32::try_from(lon).unwrap_or(0),
        i32::try_from(alt).unwrap_or(0),
        vrate,
    )
}

/// The generated load: a plan per aircraft, a pure function of the [`LoadSpec`].
pub struct ScaleLoad {
    spec: LoadSpec,
    plans: Vec<Plan>,
}

impl ScaleLoad {
    pub fn new(spec: LoadSpec) -> Self {
        let plans = (0..spec.aircraft).map(|i| build_plan(&spec, i)).collect();
        Self { spec, plans }
    }

    pub fn spec(&self) -> LoadSpec {
        self.spec
    }

    pub fn aircraft(&self) -> usize {
        self.plans.len()
    }

    /// The addresses of every aircraft, in generation order.
    pub fn addresses(&self) -> Vec<u32> {
        self.plans.iter().map(|p| p.address).collect()
    }

    /// The reports of receipt second `second` (at least 1) as (source time, address, plan index),
    /// in source-time order, in `keys` (emptied first). An aircraft reports when `second` is its
    /// phase modulo its interval; its source time is 50..750 ms before the receipt cutoff.
    fn report_keys(&self, second: u32, keys: &mut Vec<(i64, u32, usize)>) {
        keys.clear();
        keys.reserve(self.plans.len() / 2);
        for (index, plan) in self.plans.iter().enumerate() {
            if second % plan.interval_s != plan.phase_s {
                continue;
            }
            let mut mix = Mix(plan.salt.rotate_left(17) ^ u64::from(second));
            let latency_ms = mix.range(50, 750);
            let source_ns = i64::from(second) * SECOND_NS - latency_ms * 1_000_000;
            keys.push((source_ns, plan.address, index));
        }
        // The plan index breaks a tie as the order of generation did, so the order is the same
        // as a stable sort on the source time and the address.
        keys.sort_unstable();
    }

    /// The input line of one report, with sequence number `seq`, written to `out` (emptied first).
    fn write_line(&self, second: u32, key: (i64, u32, usize), seq: u64, out: &mut String) {
        use std::fmt::Write;
        let (source_ns, _, index) = key;
        out.clear();
        let Some(plan) = self.plans.get(index) else {
            return;
        };
        let receipt_ns = i64::from(second) * SECOND_NS;
        let (lat, lon, alt, vrate) = report_state(plan, (source_ns / 1_000_000) % LEG_MS, second);
        let callsign = String::from_utf8_lossy(&plan.callsign);
        // Writing to a `String` cannot fail.
        let _ = write!(
            out,
            "v1\t{receipt_ns}\t{source_ns}\t{seq}\tSURVEILLANCE\t{:032X}\t{:06X}\tZAU1\tPOS\t{lat}\t{lon}\t{alt}\t{}\t{}\t{vrate}\tCALLSIGN\t{}\tACCURACY\t10000\t2000\t0\tOK",
            0, plan.address, plan.east_mmps, plan.north_mmps, callsign
        );
    }

    /// The report rows (normalized input lines) of receipt second `second` (at least 1), in
    /// source-time order.
    pub fn lines(&self, second: u32) -> Vec<String> {
        let mut keys = Vec::new();
        self.report_keys(second, &mut keys);
        let base = u64::from(second) << 20;
        keys.iter()
            .enumerate()
            .map(|(i, &key)| {
                let mut line = String::new();
                self.write_line(second, key, base + i as u64 + 1, &mut line);
                line
            })
            .collect()
    }

    /// The receipt batch of second `second`, every row read back through the session's parser.
    pub fn batch(&self, second: u32) -> Result<ReceiptBatch, String> {
        self.batch_with(second, &mut LoadScratch::default())
    }

    /// [`ScaleLoad::batch`] built in the buffers of `scratch`: a second allocates no block of the
    /// size of its rows once [`ScaleLoad::recycle`] has handed a batch back.
    pub fn batch_with(
        &self,
        second: u32,
        scratch: &mut LoadScratch,
    ) -> Result<ReceiptBatch, String> {
        let mut route_text = crate::input::RouteTexts::new();
        self.report_keys(second, &mut scratch.keys);
        let mut events = std::mem::take(&mut scratch.events);
        events.clear();
        // Sized exactly: a collect through a `Result` loses the length, and the doubling it then
        // does each second leaves freed holes in the heap that count against the peak resident.
        events.reserve_exact(scratch.keys.len());
        let base = u64::from(second) << 20;
        for (i, &key) in scratch.keys.iter().enumerate() {
            self.write_line(second, key, base + i as u64 + 1, &mut scratch.line);
            events.push(
                crate::input::parse_event_line_into(&scratch.line, &mut route_text)
                    .map_err(|e| format!("generated row refused: {e:?}"))?,
            );
        }
        Ok(ReceiptBatch {
            receipt_ns: i64::from(second) * SECOND_NS,
            source_clock_regressions: 0,
            events,
            route_text,
        })
    }

    /// Takes back the events of a batch the step has finished with, for the next second's.
    pub fn recycle(&self, scratch: &mut LoadScratch, batch: ReceiptBatch) {
        if batch.events.capacity() > scratch.events.capacity() {
            scratch.events = batch.events;
        }
    }
}

/// The buffers a load keeps between seconds. A7.2: cold struct; one per run.
#[derive(Default)]
pub struct LoadScratch {
    keys: Vec<(i64, u32, usize)>,
    line: String,
    events: Vec<crate::input::NormalizedEvent>,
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
    use crate::input::EventKind;
    use std::collections::BTreeSet;

    fn spec(variant: LoadVariant, aircraft: usize) -> LoadSpec {
        LoadSpec {
            seed: 7,
            aircraft,
            variant,
        }
    }

    fn position(line: &str) -> (i32, i32, i32) {
        let event = crate::input::parse_event_line(line).unwrap();
        match event.kind {
            EventKind::Position {
                latitude_e7,
                longitude_e7,
                altitude_ft,
                ..
            } => (latitude_e7, longitude_e7, altitude_ft.unwrap()),
            other => panic!("not a position: {other:?}"),
        }
    }

    /// Flat-earth distance from the cluster centre, NM (a test measure, not a product value).
    fn nm_from_centre(lat_e7: i32, lon_e7: i32) -> f64 {
        let dlat = f64::from(lat_e7 - CLUSTER_LAT_E7) / 1.0e7 * 60.0;
        let cos = cos_series(f64::from(CLUSTER_LAT_E7) / 1.0e7 * PI / 180.0);
        let dlon = f64::from(lon_e7 - CLUSTER_LON_E7) / 1.0e7 * 60.0 * cos;
        (dlat * dlat + dlon * dlon).sqrt()
    }

    // Derivation: a straight leg is repeated every LEG_MS, so a report at 40,000 s (11 h) is made of a
    // position inside the leg and parses, where a straight line at 450 knots would have left valid
    // coordinates; and a report one leg later has the same position, to the jitter's 5 m a side.
    // REQ: OA-REG-061
    #[test]
    fn a_load_of_many_hours_stays_inside_valid_coordinates() {
        let load = ScaleLoad::new(spec(LoadVariant::Conus, 200));
        let mut seen = 0;
        for second in [40_000u32, 40_001, 79_999, 80_000] {
            for line in load.lines(second) {
                let (lat, lon, _) = position(&line);
                assert!(
                    lat.abs() < 900_000_000 && lon.abs() < 1_800_000_000,
                    "{line}"
                );
                seen += 1;
            }
            assert!(load.batch(second).is_ok());
        }
        assert!(seen > 0);
        let plan = &load.plans[0];
        let near = |a: i32, b: i32| (i64::from(a) - i64::from(b)).abs() < 2_000;
        let (la, lo, _, _) = report_state(plan, 90_000 % LEG_MS, 1);
        let (lb, lp, _, _) = report_state(plan, (90_000 + 3 * LEG_MS) % LEG_MS, 1);
        assert!(near(la, lb) && near(lo, lp));
    }

    // REQ: OA-REG-064
    #[test]
    fn a_batch_built_in_kept_buffers_is_the_batch_of_its_lines() {
        let load = ScaleLoad::new(spec(LoadVariant::Conus, 300));
        let mut scratch = LoadScratch::default();
        let mut buffer = (std::ptr::null(), 0);
        for second in 1..=8 {
            let batch = load.batch_with(second, &mut scratch).unwrap();
            let expected: Vec<String> = load
                .lines(second)
                .iter()
                .map(|line| format!("{:?}", crate::input::parse_event_line(line).unwrap()))
                .collect();
            let events: Vec<String> = batch.events.iter().map(|e| format!("{e:?}")).collect();
            assert_eq!(events, expected, "second {second}");
            if batch.events.len() <= buffer.1 {
                // A second that fits the buffer of the one before is built in that buffer.
                assert_eq!(batch.events.as_ptr(), buffer.0, "second {second}");
            }
            buffer = (batch.events.as_ptr(), batch.events.capacity());
            load.recycle(&mut scratch, batch);
        }
    }

    // REQ: OA-REG-061
    #[test]
    fn the_series_match_the_library_functions() {
        for step in -62..=62 {
            let x = f64::from(step) * 0.1;
            assert!((sin_series(x) - x.sin()).abs() < 1e-6, "sin {x}");
            assert!((cos_series(x) - x.cos()).abs() < 1e-6, "cos {x}");
        }
        assert!((sqrt_newton(0.25) - 0.5).abs() < 1e-12);
        assert_eq!(sqrt_newton(0.0), 0.0);
    }

    // REQ: OA-REG-061
    #[test]
    fn a_seed_fixes_every_byte_and_another_seed_changes_them() {
        let a = ScaleLoad::new(spec(LoadVariant::Conus, 400));
        let b = ScaleLoad::new(spec(LoadVariant::Conus, 400));
        let other = ScaleLoad::new(LoadSpec {
            seed: 8,
            ..spec(LoadVariant::Conus, 400)
        });
        let lines = |l: &ScaleLoad| (1..=12).flat_map(|s| l.lines(s)).collect::<Vec<_>>();
        assert_eq!(lines(&a), lines(&b));
        assert_ne!(lines(&a), lines(&other));
        assert!(!lines(&a).is_empty());
    }

    fn digest(load: &ScaleLoad, seconds: u32) -> String {
        let text = (1..=seconds)
            .flat_map(|second| load.lines(second))
            .collect::<Vec<_>>()
            .join("\n");
        oa_sha256::sha256(text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    // REQ: OA-REG-061
    #[test]
    fn the_rows_of_a_seed_are_byte_for_byte_the_recorded_digest() {
        // A change to the generator changes every number the scale test reports: it must be a
        // deliberate edit of these digests, never a side effect.
        let conus = ScaleLoad::new(spec(LoadVariant::Conus, 400));
        let dense = ScaleLoad::new(spec(LoadVariant::Dense, 400));
        assert_eq!(
            digest(&conus, 8),
            "f8f755e62d3404ad5f658f8a6fc310d4d5979fef8fa27d2df15c24087c6fd182"
        );
        assert_eq!(
            digest(&dense, 8),
            "fcfc729782303b63feea7848009f2bcfeb165b67d43ab015e74a2683a2af9c03"
        );
    }

    // REQ: OA-REG-061
    #[test]
    fn addresses_are_distinct_valid_and_cover_the_load() {
        let load = ScaleLoad::new(spec(LoadVariant::Conus, 10_000));
        let addresses = load.addresses();
        assert_eq!(addresses.len(), 10_000);
        let distinct: BTreeSet<u32> = addresses.iter().copied().collect();
        assert_eq!(distinct.len(), 10_000);
        assert!(addresses.iter().all(|a| (1..=0x00ff_ffff).contains(a)));
    }

    // REQ: OA-REG-061
    #[test]
    fn every_aircraft_reports_at_its_interval_inside_the_cutoff_ceiling() {
        let load = ScaleLoad::new(spec(LoadVariant::Conus, 10_000));
        let mut last_seen = std::collections::BTreeMap::new();
        let mut peak = 0usize;
        for second in 1..=30u32 {
            let batch = load.batch(second).unwrap();
            peak = peak.max(batch.events.len());
            assert!(batch
                .events
                .iter()
                .all(|e| e.receipt_ns == batch.receipt_ns));
            for event in &batch.events {
                let address = event.identity.aircraft_address;
                if let Some(previous) = last_seen.insert(address, second) {
                    assert!((1..=5).contains(&(second - previous)), "interval");
                }
            }
        }
        // 8,192 is the dense-cutoff ceiling the scale profile runs on.
        assert!(
            peak < crate::session::RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
            "{peak}"
        );
        assert_eq!(last_seen.len(), 10_000, "every aircraft reported in 30 s");
    }

    // REQ: OA-REG-061
    #[test]
    fn the_conus_load_spreads_with_a_dense_terminal_cluster() {
        let load = ScaleLoad::new(spec(LoadVariant::Conus, 10_000));
        let mut seen = BTreeSet::new();
        let (mut cluster, mut climbing, mut descending) = (0, 0, 0);
        let (mut lat_min, mut lat_max) = (i32::MAX, i32::MIN);
        for second in 1..=5u32 {
            for line in load.lines(second) {
                let event = crate::input::parse_event_line(&line).unwrap();
                if !seen.insert(event.identity.aircraft_address) {
                    continue;
                }
                let (lat, lon, _) = position(&line);
                lat_min = lat_min.min(lat);
                lat_max = lat_max.max(lat);
                if nm_from_centre(lat, lon) < CLUSTER_RADIUS_NM + 2.0 {
                    cluster += 1;
                }
                if let EventKind::Position {
                    vertical_rate_fpm: Some(rate),
                    ..
                } = event.kind
                {
                    climbing += i32::from(rate > 0);
                    descending += i32::from(rate < 0);
                }
            }
        }
        // 600 are placed in the cluster; a few of the others are near it by chance.
        assert!((600..700).contains(&cluster), "{cluster}");
        assert!(climbing > 1_000 && descending > 1_000);
        assert!(
            lat_min < 300_000_000 && lat_max > 450_000_000,
            "spread over the US"
        );
    }

    // REQ: OA-REG-061
    #[test]
    fn the_dense_load_puts_every_aircraft_in_one_region_at_every_altitude() {
        let load = ScaleLoad::new(spec(LoadVariant::Dense, 10_000));
        let mut altitudes = BTreeSet::new();
        for second in 1..=5u32 {
            for line in load.lines(second) {
                let (lat, lon, alt) = position(&line);
                assert!(nm_from_centre(lat, lon) < DENSE_RADIUS_NM + 2.0);
                altitudes.insert(alt / 5_000);
            }
        }
        assert!(altitudes.len() >= 6, "{altitudes:?}");
    }

    // REQ: OA-REG-061
    #[test]
    fn a_climbing_aircraft_levels_off_and_reports_zero_rate() {
        let plan = Plan {
            address: 1,
            callsign: *b"SYN00001",
            lat0_e7: 400_000_000,
            lon0_e7: -900_000_000,
            lon_scale_ppm: 1_300_000,
            east_mmps: 0,
            north_mmps: 0,
            alt0_ft: 30_000,
            vrate_fpm: 2_000,
            alt_lo_ft: 3_000,
            alt_hi_ft: 31_000,
            interval_s: 1,
            phase_s: 0,
            salt: 5,
        };
        let (_, _, alt, rate) = report_state(&plan, 30_000, 1);
        assert_eq!((alt, rate), (31_000, 2_000));
        let (_, _, alt, rate) = report_state(&plan, 120_000, 1);
        assert_eq!((alt, rate), (31_000, 0));
    }

    // REQ: OA-REG-061
    #[test]
    fn velocity_and_position_agree_to_a_few_percent() {
        let load = ScaleLoad::new(spec(LoadVariant::Conus, 200));
        let plan = load.plans[3];
        let (lat_a, lon_a, _, _) = report_state(&plan, 60_000, 1);
        let (lat_b, lon_b, _, _) = report_state(&plan, 120_000, 1);
        let north_m = f64::from(lat_b - lat_a) / 1.0e7 * 111_120.0;
        let expected = f64::from(plan.north_mmps) / 1000.0 * 60.0;
        assert!((north_m - expected).abs() < 25.0, "{north_m} {expected}");
        let east_m =
            f64::from(lon_b - lon_a) / 1.0e7 * 111_120.0 * 1.0e6 / plan.lon_scale_ppm as f64;
        let expected = f64::from(plan.east_mmps) / 1000.0 * 60.0;
        assert!((east_m - expected).abs() < 25.0, "{east_m} {expected}");
    }
}

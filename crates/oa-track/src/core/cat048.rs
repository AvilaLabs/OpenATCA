//! CAT048 target reports as the tracker's radar plots: the pure half. Core (pure): a function of
//! the decoded fields of one record, the site table and the session window; the caller owns
//! every buffer. The shell half (`shell::cat048`) walks the bytes with `oa-asterix` and calls
//! [`record_to_plot`] per record.
//!
//! A record is routed to its sensor by its SAC/SIC (I048/010) and converted to a [`RadarPlot`] exactly (every factor below is an integer ratio of the element's
//! LSB, so the `f64` results carry no rounding):
//!
//! | Item | Element | Plot |
//! |---|---|---|
//! | I048/040 range | `rho`, 1/256 NM | `range_m = rho * 463 / 64` m (1 NM = 1852 m) |
//! | I048/040 azimuth | `theta`, 360/2^16 degrees | `az_deg = theta * 45 / 8192` |
//! | I048/090 flight level | `raw`, 1/4 FL (25 ft), 14-bit two's complement | `alt_ft = raw * 25` |
//! | I048/070 Mode 3/A | 12-bit code | `mode_a` |
//! | I048/220 address | 24 bits | `addr` |
//! | I048/140 time of day | 1/128 s since midnight | `time_ns` (7 812 500 ns per count) |
//!
//! **Time.** I048/140 carries no date. It is resolved to the instant with that time of day
//! nearest the session clock, within a stated window on either side ([`SessionWindow`]); a time
//! of day further from the clock is refused. Because the window is under half a day, one
//! instant at most is inside it, and a plot just before midnight against a clock just after it
//! (or the reverse) lands on the neighbouring day.
//!
//! **Codes.** `RadarPlot` has no flag fields. A Mode 3/A code whose garbled (G) or not-validated
//! (V) bit is set is therefore not copied (`mode_a` is [`NONE_CODE`]), and the same for a flight
//! level (`alt_ft` is [`NONE_ALT`]); each is counted. The scoring `label` is always [`NO_ADDR`].
//!
//! **Refusals.** Every record is either written to the output or counted under exactly one
//! reason in [`RecordCounts`]; nothing is dropped silently.

mod bytes;

use crate::core::radar::{
    plot_check, site_check, RadarError, RadarPlot, RadarSite, NONE_ALT, NONE_CODE,
};
use crate::core::types::{NO_ADDR, TIME_LIMIT_NS};
use oa_track_core::source_contract::{SourceCounts, NO_SENSOR};

/// I048/020 TYP of a single primary detection (PSR, no beacon reply).
pub const TYP_PRIMARY_ONLY: u8 = 1;
/// Limit: sites in a table (about 120 radars cover the whole US; sensor numbers are `u16`).
pub const MAX_RADAR_SITES: usize = 256;
/// I048/140 counts in one day (2^7 per second).
pub const TOD_COUNTS_PER_DAY: u32 = 86_400 * 128;
/// Nanoseconds in one I048/140 count (1/128 s).
pub const TOD_COUNT_NS: i64 = 7_812_500;
const DAY_NS: i64 = 86_400_000_000_000;

/// Why a site table or a session window was refused (E5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cat048Error {
    /// More than [`MAX_RADAR_SITES`] sites.
    TooManySites,
    /// Two entries have one SAC/SIC.
    DuplicateSource,
    /// Two entries have one sensor number (`RadarSite::sensor`).
    DuplicateSensor,
    /// A site value is out of range.
    BadSite(RadarError),
    /// The window is negative or half a day or more (a time of day would be ambiguous), or the
    /// clock is outside the tracker's time limit.
    BadWindow,
}

/// One radar: its data source identifier and its site. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SiteSpec {
    pub sac: u8,
    pub sic: u8,
    pub site: RadarSite,
}

/// SAC/SIC to site, built once. Fixed capacity; no allocation. A7.2: cold struct (one table).
#[derive(Debug, Clone, PartialEq)]
pub struct RadarSiteTable {
    entries: [Option<SiteSpec>; MAX_RADAR_SITES],
    len: usize,
}

impl RadarSiteTable {
    /// Builds the table from `specs`. Refuses more than [`MAX_RADAR_SITES`], a repeated SAC/SIC,
    /// a repeated sensor number and a site that [`site_check`] refuses.
    pub fn new(specs: &[SiteSpec]) -> Result<Self, Cat048Error> {
        if specs.len() > MAX_RADAR_SITES {
            return Err(Cat048Error::TooManySites);
        }
        let mut t = RadarSiteTable {
            entries: [None; MAX_RADAR_SITES],
            len: 0,
        };
        for (i, s) in specs.iter().enumerate() {
            site_check(&s.site).map_err(Cat048Error::BadSite)?;
            if specs
                .iter()
                .take(i)
                .any(|p| p.sac == s.sac && p.sic == s.sic)
            {
                return Err(Cat048Error::DuplicateSource);
            }
            if specs.iter().take(i).any(|p| p.site.sensor == s.site.sensor) {
                return Err(Cat048Error::DuplicateSensor);
            }
            if let Some(slot) = t.entries.get_mut(i) {
                *slot = Some(*s);
            }
            t.len += 1;
        }
        Ok(t)
    }

    /// Number of sites.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the table has no site.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The site of radar `sac`/`sic`.
    pub fn find(&self, sac: u8, sic: u8) -> Option<&RadarSite> {
        self.entries
            .iter()
            .flatten()
            .find(|s| s.sac == sac && s.sic == sic)
            .map(|s| &s.site)
    }
}

/// The session clock and how far from it a plot time may be. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionWindow {
    now_ns: i64,
    window_ns: i64,
}

impl SessionWindow {
    /// `now_ns` is the session clock (Unix ns, within the tracker's time limit); a plot time is
    /// accepted within `window_ns` of it, inclusive. `window_ns` is from 0 up to under half a
    /// day.
    pub fn new(now_ns: i64, window_ns: i64) -> Result<Self, Cat048Error> {
        if !(0..DAY_NS / 2).contains(&window_ns) || now_ns.unsigned_abs() > TIME_LIMIT_NS as u64 {
            return Err(Cat048Error::BadWindow);
        }
        Ok(SessionWindow { now_ns, window_ns })
    }

    /// The instant (Unix ns) of time of day `tod` (I048/140 counts) on the day nearest the
    /// clock, if it is within the window. `None` outside the window and for `tod` past a day.
    pub fn resolve(&self, tod: u32) -> Option<i64> {
        if tod >= TOD_COUNTS_PER_DAY {
            return None;
        }
        let base = i64::from(tod) * TOD_COUNT_NS;
        // `base` is on day zero; `t` is the instant with that time of day nearest the clock (the
        // window is under half a day, so no other day's instant can be inside it).
        let t = base + i64::div_euclid(self.now_ns - base + DAY_NS / 2, DAY_NS) * DAY_NS;
        ((t - self.now_ns).abs() <= self.window_ns).then_some(t)
    }
}

/// Range of `rho` counts (1/256 NM), metres. Exact.
pub fn range_m_of(rho: u16) -> f64 {
    f64::from(u32::from(rho) * 463) / 64.0
}

/// Azimuth of `theta` counts (360/2^16 degrees), degrees. Exact.
pub fn az_deg_of(theta: u16) -> f64 {
    f64::from(u32::from(theta) * 45) / 8192.0
}

/// Altitude of `raw` counts of 1/4 FL, feet. Exact.
pub fn alt_ft_of(raw: i16) -> i32 {
    i32::from(raw) * 25
}

/// A plot and the sensor it came from. Plain data (A1). `sensor` is `RadarSite::sensor`, the
/// number `fusion_plots_for_sensor` takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SensorPlot {
    pub sensor: u16,
    pub plot: RadarPlot,
}

impl SensorPlot {
    /// Filler for a fresh output buffer; never a valid plot.
    pub const EMPTY: SensorPlot = SensorPlot {
        sensor: 0,
        plot: RadarPlot {
            time_ns: 0,
            range_m: 0.0,
            az_deg: 0.0,
            alt_ft: NONE_ALT,
            addr: NO_ADDR,
            label: NO_ADDR,
            mode_a: NONE_CODE,
            primary_only: false,
        },
    };
}

/// What the records of a call did. Every record read is in `plots` or in exactly one refusal
/// count (`records == plots + unknown_source + missing_position + missing_time + out_of_range +
/// outside_window + output_full`). Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecordCounts {
    /// CAT048 records read.
    pub records: u64,
    /// Plots written to the output (its first `plots` entries).
    pub plots: u64,
    /// Refused: SAC/SIC not in the table.
    pub unknown_source: u64,
    /// Refused: no I048/040 (a Cartesian-only record has none).
    pub missing_position: u64,
    /// Refused: no I048/140.
    pub missing_time: u64,
    /// Refused: time of day past a day, range under 500 m or over 600 km, or altitude outside
    /// -2 000 to 100 000 ft.
    pub out_of_range: u64,
    /// Refused: time of day further from the session clock than the window.
    pub outside_window: u64,
    /// Refused: the output was full.
    pub output_full: u64,
    /// Plots written without a Mode 3/A code because it was garbled or not validated.
    pub mode_a_unusable: u64,
    /// Plots written without an altitude because the flight level was garbled or not validated.
    pub altitude_unusable: u64,
    /// Of `plots`, those of a primary return only (I048/020 TYP single PSR): anonymous plots,
    /// tracked as every anonymous plot is and counted apart (OA-TRK-469).
    pub primary_only: u64,
}

/// I048/070 as decoded: the V and G bits and the 12-bit code. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeAField {
    pub not_validated: bool,
    pub garbled: bool,
    pub code: u16,
}

/// I048/090 as decoded: the V and G bits and the 14-bit two's complement count of 1/4 FL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlightLevelField {
    pub not_validated: bool,
    pub garbled: bool,
    pub raw: i16,
}

/// The decoded fields of one CAT048 record that make a plot. Plain data (A1); A7.2: transient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordFields {
    pub sac: u8,
    pub sic: u8,
    /// I048/140, 1/128 s since midnight.
    pub time_of_day: Option<u32>,
    /// I048/020 TYP (3 bits): 1 is a single primary detection, with no beacon reply.
    pub typ: Option<u8>,
    /// I048/040 `(rho, theta)` in counts.
    pub polar: Option<(u16, u16)>,
    pub mode_a: Option<ModeAField>,
    pub flight_level: Option<FlightLevelField>,
    /// I048/220, 24 bits.
    pub address: Option<u32>,
}

/// Why one record was not made a plot.
enum Refused {
    Unknown,
    NoPosition,
    NoTime,
    Range,
    Window,
}

/// One record as a sensor number and a plot, with the two code-dropped flags.
fn plot_of(
    f: &RecordFields,
    sites: &RadarSiteTable,
    win: &SessionWindow,
) -> Result<(SensorPlot, bool, bool), Refused> {
    let site = sites.find(f.sac, f.sic).ok_or(Refused::Unknown)?;
    let (rho, theta) = f.polar.ok_or(Refused::NoPosition)?;
    let tod = f.time_of_day.ok_or(Refused::NoTime)?;
    if tod >= TOD_COUNTS_PER_DAY {
        return Err(Refused::Range);
    }
    let time_ns = win.resolve(tod).ok_or(Refused::Window)?;
    let (mode_a, mode_a_bad) = match f.mode_a {
        Some(m) if !(m.garbled || m.not_validated) => (m.code, false),
        Some(_) => (NONE_CODE, true),
        None => (NONE_CODE, false),
    };
    let (alt_ft, alt_bad) = match f.flight_level {
        Some(l) if !(l.garbled || l.not_validated) => (alt_ft_of(l.raw), false),
        Some(_) => (NONE_ALT, true),
        None => (NONE_ALT, false),
    };
    let plot = RadarPlot {
        time_ns,
        range_m: range_m_of(rho),
        az_deg: az_deg_of(theta),
        alt_ft,
        addr: f.address.unwrap_or(NO_ADDR),
        label: NO_ADDR,
        mode_a,
        // A single primary detection: no beacon reply, so no code and no address to trust.
        primary_only: f.typ == Some(TYP_PRIMARY_ONLY),
    };
    plot_check(&plot).map_err(|_| Refused::Range)?;
    Ok((
        SensorPlot {
            sensor: site.sensor,
            plot,
        },
        mode_a_bad,
        alt_bad,
    ))
}

/// Makes one record a plot in the next free entry of `out`, or counts why not. The refusal
/// that applies is the first of: unknown SAC/SIC, no position, no time, a value out of range
/// (time of day, range, altitude), outside the window, output full.
pub fn record_to_plot(
    f: &RecordFields,
    sites: &RadarSiteTable,
    win: &SessionWindow,
    out: &mut [SensorPlot],
    c: &mut RecordCounts,
) {
    c.records += 1;
    match plot_of(f, sites, win) {
        Err(Refused::Unknown) => c.unknown_source += 1,
        Err(Refused::NoPosition) => c.missing_position += 1,
        Err(Refused::NoTime) => c.missing_time += 1,
        Err(Refused::Range) => c.out_of_range += 1,
        Err(Refused::Window) => c.outside_window += 1,
        Ok((sp, mode_a_bad, alt_bad)) => match out.get_mut(c.plots as usize) {
            Some(slot) => {
                *slot = sp;
                c.plots += 1;
                c.mode_a_unusable += u64::from(mode_a_bad);
                c.altitude_unusable += u64::from(alt_bad);
                c.primary_only += u64::from(sp.plot.primary_only);
            }
            None => c.output_full += 1,
        },
    }
}

/// The reasons a record is refused, in the order of [`RecordCounts::refusals`] (the source
/// contract's names, OA-TRK-461).
pub const REFUSAL_NAMES: &[&str] = &[
    "unknown_source",
    "missing_position",
    "missing_time",
    "out_of_range",
    "outside_window",
    "output_full",
];

impl RecordCounts {
    /// The refusal counts in the order of [`REFUSAL_NAMES`].
    pub fn refusals(&self) -> [u64; 6] {
        [
            self.unknown_source,
            self.missing_position,
            self.missing_time,
            self.out_of_range,
            self.outside_window,
            self.output_full,
        ]
    }
}

/// [`record_to_plot`], also counting the record under its sensor in `per`: the site's sensor
/// number for a record of a site in the table, [`NO_SENSOR`] for one of a source not in it.
/// `records == plots + each refusal` holds for every sensor of `per` as it does for `c`.
pub fn record_to_plot_counted(
    f: &RecordFields,
    sites: &RadarSiteTable,
    win: &SessionWindow,
    out: &mut [SensorPlot],
    c: &mut RecordCounts,
    per: &mut SourceCounts,
) {
    let (plots, refused) = (c.plots, c.refusals());
    record_to_plot(f, sites, win, out, c);
    let sensor = sites.find(f.sac, f.sic).map_or(NO_SENSOR, |s| s.sensor);
    if c.plots > plots {
        per.note_admitted(sensor);
    } else if let Some(reason) = c
        .refusals()
        .iter()
        .zip(refused)
        .position(|(now, before)| *now > before)
    {
        per.note_refused(sensor, reason);
    }
}

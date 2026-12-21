//! Reads a STARS plot/playback file into radar plots, ADS-B truth reports and STARS track
//! points. Shell (B1, B3): streams the file a line at a time and keeps only the compact records;
//! every line it cannot use is counted by reason.

use crate::header::{read_header, read_line, Header, HeaderError};
use crate::row::{parse_row, Flagged, Kind, LineError, Report, Row};
use oa_track::radar::{RadarPlot, NONE_ALT, NONE_CODE};
use oa_track::source_contract::{SourceCounts, NO_SENSOR};
use oa_track::NO_ADDR;
use std::collections::BTreeMap;
use std::io::BufRead;

/// Metres per nautical mile (exact).
pub const NM_M: f64 = 1852.0;
/// Counts of the ACP azimuth unit: 4096 to the circle.
pub const ACP_COUNTS: f64 = 4096.0;
/// Nearest plot range kept, nautical miles (the tracker refuses under 500 m).
pub const MIN_RANGE_NM: f64 = 0.3;
/// Furthest plot range kept, nautical miles (the tracker's 600 km).
pub const MAX_RANGE_NM: f64 = 324.0;
/// One STARS track point is kept per track number and this long (two seconds), ns.
pub const REF_THIN_NS: i64 = 2_000_000_000;
/// One in this many plots with a latitude and longitude is kept to fit the plane map.
pub const PLANE_SAMPLE_EVERY: u64 = 40;

/// A sensor target report from a radar. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PpbPlot {
    pub time_ns: i64,
    pub range_nm: f64,
    /// Plane position STARS gave the report, nautical miles from the reference point. Used for
    /// diagnosis and calibration only, never offered to the tracker.
    pub x_nm: f32,
    pub y_nm: f32,
    pub acp: u16,
    /// Index in the header's sensor list.
    pub site: u8,
    pub report: u8,
    /// Mode 3/A as the 12-bit packed value, or [`NONE_CODE`].
    pub mode_a: u16,
    /// Mode C in feet, or [`NONE_ALT`].
    pub alt_ft: i32,
}

/// Registration the tracker was not given: the offsets applied to range and azimuth.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Calib {
    pub range_m: f64,
    pub az_deg: f64,
}

impl PpbPlot {
    /// The plot as the tracker takes it, with `cal` added to its range and azimuth.
    pub fn to_radar_plot(&self, cal: &Calib) -> RadarPlot {
        RadarPlot {
            time_ns: self.time_ns,
            range_m: self.range_nm * NM_M + cal.range_m,
            az_deg: (f64::from(self.acp) * 360.0 / ACP_COUNTS + cal.az_deg).rem_euclid(360.0),
            alt_ft: self.alt_ft,
            addr: NO_ADDR,
            label: NO_ADDR,
            mode_a: self.mode_a,
            // A radar-only report has no beacon part: a primary return (OA-TRK-469).
            primary_only: self.report == report_code(Report::RadarOnly),
        }
    }
}

/// An ADS-B report, the truth of a scoring run. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdsReport {
    pub time_ns: i64,
    pub icao: u32,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_ft: i32,
    pub mode_a: u16,
}

/// A STARS track record's position, one kept per track number and [`REF_THIN_NS`]. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StarsRef {
    pub time_ns: i64,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub track_no: u32,
    /// The record names an aircraft address.
    pub has_icao: bool,
    /// The record's Mode 3/A as the 12-bit packed value, or [`NONE_CODE`].
    pub code: u16,
    /// The record's Mode C in feet, or [`NONE_ALT`].
    pub alt_ft: i32,
}

/// A position of a flight the STARS track records name by its flight identification but give no
/// aircraft address (a helicopter that is radar only, or ADS-B without an address). Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlightPoint {
    pub time_ns: i64,
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// Mode C in feet, or [`NONE_ALT`].
    pub alt_ft: i32,
}

/// One point is kept per flight identification and this long (one second), ns.
pub const FLIGHT_THIN_NS: i64 = 1_000_000_000;

/// A point of the plane map's fit: plane position and the latitude and longitude beside it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaneSample {
    pub x_nm: f64,
    pub y_nm: f64,
    pub lat_deg: f64,
    pub lon_deg: f64,
}

/// What is read from the file and how.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Sensors whose plots are ADS-B reports (truth), by header name.
    pub ads_sensors: Vec<String>,
    /// Rows before this time (Unix ns) are not read.
    pub from_ns: Option<i64>,
    /// Rows at or after this time are not read.
    pub to_ns: Option<i64>,
}

/// Counts of one sensor's plots. Plain data (A1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SensorCounts {
    pub plots_used: u64,
    pub radar_only: u64,
    pub beacon_only: u64,
    pub reinforced: u64,
    pub other_report: u64,
    pub mode_a_valid: u64,
    /// A code was written but its flag is not `V`: not offered.
    pub mode_a_flag_not_v: u64,
    /// A code field that is not four octal digits: not offered.
    pub mode_a_not_octal: u64,
    pub mode_c_valid: u64,
    pub mode_c_flag_not_v: u64,
    pub track_rows: u64,
    /// Plot lines of this sensor read, whatever became of them (the source contract's received,
    /// OA-TRK-461): `plot_lines_read == plots_used + the five refusals below + the two window
    /// counts + ads_used + ads_no_icao + ads_no_position`, the last three for an ADS-B sensor.
    pub plot_lines_read: u64,
    /// Plot lines of this sensor outside the requested window, or in a sealed window: not read.
    pub plots_outside_window: u64,
    pub plots_sealed_window: u64,
    pub plots_missing_range: u64,
    pub plots_bad_range: u64,
    pub plots_missing_azimuth: u64,
    pub plots_bad_azimuth: u64,
    /// For an ADS-B sensor: reports used, with no address, with no position.
    pub ads_used: u64,
    pub ads_no_icao: u64,
    pub ads_no_position: u64,
}

/// Every count of a read. A line is in exactly one of `unreadable_*`, `status_or_other`,
/// `track_rows` or a plot line (used, or one of the `set_aside_*`/`ads_*` reasons).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadCounts {
    pub lines: u64,
    pub blank_lines: u64,
    pub unreadable_too_short: u64,
    pub unreadable_bad_time: u64,
    pub outside_window: u64,
    pub sealed_window: u64,
    pub status_or_other: u64,
    pub track_rows: u64,
    pub track_rows_kept: u64,
    /// Track records whose status is not `Established` (tentative, initiated, delayed).
    pub track_rows_not_established: u64,
    pub track_rows_no_position: u64,
    pub plot_lines: u64,
    pub plots_used: u64,
    pub set_aside_unknown_sensor: u64,
    pub set_aside_missing_range: u64,
    pub set_aside_bad_range: u64,
    pub set_aside_missing_azimuth: u64,
    pub set_aside_bad_azimuth: u64,
    pub ads_used: u64,
    pub ads_no_icao: u64,
    pub ads_no_position: u64,
    /// Plot lines of a sensor not in the header that were outside the window, or in a sealed
    /// window (those read are in `set_aside_unknown_sensor`).
    pub unknown_outside_window: u64,
    pub unknown_sealed_window: u64,
    pub per_sensor: Vec<SensorCounts>,
}

/// The reasons a plot line is refused, in the order of [`ReadCounts::contract_counts`]'s counts:
/// the source contract's names for this source (OA-TRK-461).
pub const REFUSAL_NAMES: &[&str] = &[
    "unknown_source",
    "outside_window",
    "sealed_window",
    "missing_range",
    "bad_range",
    "missing_azimuth",
    "bad_azimuth",
    "missing_address",
    "missing_position",
];

impl ReadCounts {
    /// The plot lines as the source contract states them, per sensor: a radar's lines under the
    /// sensor number the measurement run gives it (its index in the header, plus one), the lines of
    /// the ADS-B sensors under [`crate::run::ADSB_SENSOR`], those of a sensor the header does not
    /// name under `NO_SENSOR`. Track records and status lines are not plot lines.
    pub fn contract_counts(&self, ads_sites: &[usize]) -> SourceCounts {
        let mut out = SourceCounts::new(REFUSAL_NAMES);
        for (site, c) in self.per_sensor.iter().enumerate() {
            let sensor = if ads_sites.contains(&site) {
                crate::run::ADSB_SENSOR
            } else {
                u16::try_from(site).map_or(NO_SENSOR, |s| s.saturating_add(1))
            };
            let refused = [
                0,
                c.plots_outside_window,
                c.plots_sealed_window,
                c.plots_missing_range,
                c.plots_bad_range,
                c.plots_missing_azimuth,
                c.plots_bad_azimuth,
                c.ads_no_icao,
                c.ads_no_position,
            ];
            if c.plot_lines_read > 0 {
                out.add_tally(
                    sensor,
                    c.plot_lines_read,
                    c.plots_used + c.ads_used,
                    &refused,
                );
            }
        }
        let unknown = self.set_aside_unknown_sensor
            + self.unknown_outside_window
            + self.unknown_sealed_window;
        if unknown > 0 {
            out.add_tally(
                NO_SENSOR,
                unknown,
                0,
                &[
                    self.set_aside_unknown_sensor,
                    self.unknown_outside_window,
                    self.unknown_sealed_window,
                ],
            );
        }
        out
    }
}

/// Everything kept from one file. A7.2: cold, one per run.
#[derive(Debug, Clone)]
pub struct Capture {
    pub header: Header,
    pub plots: Vec<PpbPlot>,
    pub ads: Vec<AdsReport>,
    pub refs: Vec<StarsRef>,
    /// Positions of track records that are not Established, thinned like `refs`. Flags only,
    /// never truth.
    pub pending_refs: Vec<StarsRef>,
    pub callsigns: BTreeMap<u32, String>,
    /// Positions of flights named by identification on track records without an address.
    pub flights: BTreeMap<String, Vec<FlightPoint>>,
    pub plane: Vec<PlaneSample>,
    pub counts: ReadCounts,
    /// Header indexes of the ADS-B sensors.
    pub ads_sites: Vec<usize>,
}

/// Four octal digits written as a decimal number (1165) to the 12-bit packed value.
pub fn pack_octal(v: i32) -> Option<u16> {
    if !(0..=7777).contains(&v) {
        return None;
    }
    let mut out = 0u16;
    let mut mul = 1u16;
    let mut rest = v;
    for _ in 0..4 {
        let d = u16::try_from(rest % 10).ok()?;
        if d > 7 {
            return None;
        }
        out += d * mul;
        mul *= 8;
        rest /= 10;
    }
    Some(out)
}

/// The packed code when the field holds a valid one; counts why not otherwise.
fn mode_a_of(f: Flagged, sc: &mut SensorCounts) -> u16 {
    let Some(v) = f.value else {
        return NONE_CODE;
    };
    if f.flag != Some(b'V') {
        sc.mode_a_flag_not_v += 1;
        return NONE_CODE;
    }
    match pack_octal(v) {
        Some(c) => {
            sc.mode_a_valid += 1;
            c
        }
        None => {
            sc.mode_a_not_octal += 1;
            NONE_CODE
        }
    }
}

fn alt_of(f: Flagged, sc: &mut SensorCounts) -> i32 {
    let Some(v) = f.value else {
        return NONE_ALT;
    };
    if f.flag != Some(b'V') {
        sc.mode_c_flag_not_v += 1;
        return NONE_ALT;
    }
    sc.mode_c_valid += 1;
    v.saturating_mul(100)
}

fn report_code(r: Report) -> u8 {
    match r {
        Report::Reinforced => 0,
        Report::RadarOnly => 1,
        Report::BeaconOnly => 2,
        Report::NonRadar | Report::Unknown => 3,
    }
}

/// Counts one more in the field `field` picks of sensor `site`'s counts.
fn note(c: &mut ReadCounts, site: usize, field: impl FnOnce(&mut SensorCounts) -> &mut u64) {
    if let Some(sc) = c.per_sensor.get_mut(site) {
        *field(sc) += 1;
    }
}

/// The reading state: the capture so far and the thinning memory.
struct State<'a> {
    cap: Capture,
    opts: &'a Options,
    last_ref: BTreeMap<u32, i64>,
    last_pending: BTreeMap<u32, i64>,
    with_position: u64,
}

impl State<'_> {
    fn site_of(&self, name: &str) -> Option<usize> {
        self.cap.header.sensors.iter().position(|s| s.name == name)
    }

    fn plot_line(&mut self, row: &Row<'_>, site: usize) {
        let c = &mut self.cap.counts;
        c.plot_lines += 1;
        if let (Some(lat), Some(lon), Some(x), Some(y)) =
            (row.lat_deg, row.lon_deg, row.x_nm, row.y_nm)
        {
            self.with_position += 1;
            if self.with_position % PLANE_SAMPLE_EVERY == 0 {
                self.cap.plane.push(PlaneSample {
                    x_nm: x,
                    y_nm: y,
                    lat_deg: lat,
                    lon_deg: lon,
                });
            }
        }
        if let Some(sc) = c.per_sensor.get_mut(site) {
            sc.plot_lines_read += 1;
        }
        if self.cap.ads_sites.contains(&site) {
            self.ads_line(row, site);
            return;
        }
        let Some(range) = row.range_nm else {
            c.set_aside_missing_range += 1;
            note(c, site, |sc| &mut sc.plots_missing_range);
            return;
        };
        if !(MIN_RANGE_NM..=MAX_RANGE_NM).contains(&range) {
            c.set_aside_bad_range += 1;
            note(c, site, |sc| &mut sc.plots_bad_range);
            return;
        }
        let Some(acp) = row.acp else {
            c.set_aside_missing_azimuth += 1;
            note(c, site, |sc| &mut sc.plots_missing_azimuth);
            return;
        };
        let Some(acp) = u16::try_from(acp).ok().filter(|a| *a < 4096) else {
            c.set_aside_bad_azimuth += 1;
            note(c, site, |sc| &mut sc.plots_bad_azimuth);
            return;
        };
        let (Some(x), Some(y)) = (row.x_nm, row.y_nm) else {
            // The plane position is not needed by the tracker; zero marks its absence.
            return self.push_plot(row, site, range, acp, 0.0, 0.0);
        };
        self.push_plot(row, site, range, acp, x as f32, y as f32);
    }

    fn push_plot(&mut self, row: &Row<'_>, site: usize, range: f64, acp: u16, x: f32, y: f32) {
        let Some(sc) = self.cap.counts.per_sensor.get_mut(site) else {
            return;
        };
        let mode_a = mode_a_of(row.code, sc);
        let alt_ft = alt_of(row.mode_c, sc);
        sc.plots_used += 1;
        match row.report {
            Report::RadarOnly => sc.radar_only += 1,
            Report::BeaconOnly => sc.beacon_only += 1,
            Report::Reinforced => sc.reinforced += 1,
            Report::NonRadar | Report::Unknown => sc.other_report += 1,
        }
        self.cap.counts.plots_used += 1;
        self.cap.plots.push(PpbPlot {
            time_ns: row.time_ns,
            range_nm: range,
            x_nm: x,
            y_nm: y,
            acp,
            site: u8::try_from(site).unwrap_or(u8::MAX),
            report: report_code(row.report),
            mode_a,
            alt_ft,
        });
    }

    fn ads_line(&mut self, row: &Row<'_>, site: usize) {
        let c = &mut self.cap.counts;
        let Some(icao) = row.icao else {
            c.ads_no_icao += 1;
            note(c, site, |sc| &mut sc.ads_no_icao);
            return;
        };
        let (Some(lat_deg), Some(lon_deg)) = (row.lat_deg, row.lon_deg) else {
            c.ads_no_position += 1;
            note(c, site, |sc| &mut sc.ads_no_position);
            return;
        };
        note(c, site, |sc| &mut sc.ads_used);
        let mut scratch = SensorCounts::default();
        let mode_a = mode_a_of(row.code, &mut scratch);
        let alt_ft = alt_of(row.mode_c, &mut scratch);
        c.ads_used += 1;
        if !row.callsign.is_empty() {
            self.cap
                .callsigns
                .entry(icao)
                .or_insert_with(|| row.callsign.to_owned());
        }
        self.cap.ads.push(AdsReport {
            time_ns: row.time_ns,
            icao,
            lat_deg,
            lon_deg,
            alt_ft,
            mode_a,
        });
    }

    fn flight_point(&mut self, row: &Row<'_>) {
        let (Some(lat_deg), Some(lon_deg)) = (row.lat_deg, row.lon_deg) else {
            return;
        };
        let mut scratch = SensorCounts::default();
        let alt_ft = alt_of(row.mode_c, &mut scratch);
        let list = self
            .cap
            .flights
            .entry(row.flight_id.to_owned())
            .or_default();
        if list
            .last()
            .is_some_and(|p| row.time_ns.saturating_sub(p.time_ns) < FLIGHT_THIN_NS)
        {
            return;
        }
        list.push(FlightPoint {
            time_ns: row.time_ns,
            lat_deg,
            lon_deg,
            alt_ft,
        });
    }

    fn track_line(&mut self, row: &Row<'_>, site: usize) {
        if !row.flight_id.is_empty() {
            match row.icao {
                Some(icao) => {
                    self.cap
                        .callsigns
                        .entry(icao)
                        .or_insert_with(|| row.flight_id.to_owned());
                }
                None => self.flight_point(row),
            }
        }
        let c = &mut self.cap.counts;
        c.track_rows += 1;
        if let Some(sc) = c.per_sensor.get_mut(site) {
            sc.track_rows += 1;
        }
        let mut scratch = SensorCounts::default();
        let (code, alt_ft) = (
            mode_a_of(row.code, &mut scratch),
            alt_of(row.mode_c, &mut scratch),
        );
        if !row.established {
            c.track_rows_not_established += 1;
            if let (Some(track_no), Some(lat_deg), Some(lon_deg)) =
                (row.track_no, row.lat_deg, row.lon_deg)
            {
                let last = self
                    .last_pending
                    .get(&track_no)
                    .copied()
                    .unwrap_or(i64::MIN);
                if row.time_ns.saturating_sub(last) >= REF_THIN_NS {
                    self.last_pending.insert(track_no, row.time_ns);
                    self.cap.pending_refs.push(StarsRef {
                        time_ns: row.time_ns,
                        lat_deg,
                        lon_deg,
                        track_no,
                        has_icao: row.icao.is_some(),
                        code,
                        alt_ft,
                    });
                }
            }
            return;
        }
        let c = &mut self.cap.counts;
        let (Some(track_no), Some(lat_deg), Some(lon_deg)) =
            (row.track_no, row.lat_deg, row.lon_deg)
        else {
            c.track_rows_no_position += 1;
            return;
        };
        let last = self.last_ref.get(&track_no).copied().unwrap_or(i64::MIN);
        if row.time_ns.saturating_sub(last) < REF_THIN_NS {
            return;
        }
        self.last_ref.insert(track_no, row.time_ns);
        c.track_rows_kept += 1;
        self.cap.refs.push(StarsRef {
            time_ns: row.time_ns,
            lat_deg,
            lon_deg,
            track_no,
            has_icao: row.icao.is_some(),
            code,
            alt_ft,
        });
    }

    fn line(&mut self, text: &str) {
        let c = &mut self.cap.counts;
        c.lines += 1;
        if text.trim().is_empty() {
            c.blank_lines += 1;
            return;
        }
        let row = match parse_row(text) {
            Ok(r) => r,
            Err(LineError::TooShort) => {
                c.unreadable_too_short += 1;
                return;
            }
            Err(LineError::BadTime) => {
                c.unreadable_bad_time += 1;
                return;
            }
        };
        // The plot lines of a sensor, counted per sensor even when the window or the seal turns
        // them away, so each is in the sensor's counts under one outcome.
        let plot_site = (row.kind == Kind::Plot)
            .then(|| {
                self.cap
                    .header
                    .sensors
                    .iter()
                    .position(|s| s.name == row.sensor)
            })
            .flatten();
        let c = &mut self.cap.counts;
        if self.opts.from_ns.is_some_and(|f| row.time_ns < f)
            || self.opts.to_ns.is_some_and(|t| row.time_ns >= t)
        {
            c.outside_window += 1;
            if row.kind == Kind::Plot {
                match plot_site {
                    Some(site) => {
                        note(c, site, |sc| &mut sc.plot_lines_read);
                        note(c, site, |sc| &mut sc.plots_outside_window);
                    }
                    None => c.unknown_outside_window += 1,
                }
            }
            return;
        }
        if oa_sealed::in_sealed_window(row.time_ns) {
            c.sealed_window += 1;
            if row.kind == Kind::Plot {
                match plot_site {
                    Some(site) => {
                        note(c, site, |sc| &mut sc.plot_lines_read);
                        note(c, site, |sc| &mut sc.plots_sealed_window);
                    }
                    None => c.unknown_sealed_window += 1,
                }
            }
            return;
        }
        if row.kind == Kind::Other {
            c.status_or_other += 1;
            return;
        }
        let site = self.site_of(row.sensor);
        let c = &mut self.cap.counts;
        let Some(site) = site else {
            if row.kind == Kind::Plot {
                c.plot_lines += 1;
                c.set_aside_unknown_sensor += 1;
            } else {
                c.status_or_other += 1;
            }
            return;
        };
        match row.kind {
            Kind::Plot => self.plot_line(&row, site),
            Kind::Track => self.track_line(&row, site),
            Kind::Other => {}
        }
    }
}

/// Reads a whole file from its first line, one line at a time.
pub fn read_capture<R: BufRead>(r: &mut R, opts: &Options) -> Result<Capture, HeaderError> {
    let header = read_header(r)?;
    let ads_sites: Vec<usize> = header
        .sensors
        .iter()
        .enumerate()
        .filter(|(_, s)| opts.ads_sensors.contains(&s.name))
        .map(|(i, _)| i)
        .collect();
    let n = header.sensors.len();
    let mut st = State {
        cap: Capture {
            header,
            plots: Vec::new(),
            ads: Vec::new(),
            refs: Vec::new(),
            pending_refs: Vec::new(),
            callsigns: BTreeMap::new(),
            flights: BTreeMap::new(),
            plane: Vec::new(),
            counts: ReadCounts {
                per_sensor: vec![SensorCounts::default(); n],
                ..ReadCounts::default()
            },
            ads_sites,
        },
        opts,
        last_ref: BTreeMap::new(),
        last_pending: BTreeMap::new(),
        with_position: 0,
    };
    let mut buf = Vec::new();
    while read_line(r, &mut buf)? {
        st.line(&String::from_utf8_lossy(&buf));
    }
    Ok(st.cap)
}

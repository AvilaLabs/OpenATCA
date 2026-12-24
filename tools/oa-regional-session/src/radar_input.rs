//! Radar plots in the regional session's input (R3). Shell (B1, B3, B7).
//!
//! A recording that carries radar is an `OA-RS<TAB>2` file. Its second line binds the radar site
//! table by digest, and its radar rows are separate from the ordinary `v1` rows:
//!
//! ```text
//! OA-RS<TAB>2
//! RADAR_SITES<TAB><sha256 of the table, 64 lower-case hex digits><TAB><file name beside this file>
//! v1<TAB>...                                  ordinary rows, unchanged
//! RADAR<TAB>receipt_ns<TAB>sac<TAB>sic<TAB>hex of one CAT048 block holding one record
//! ```
//!
//! The radar row carries the record as the sensor sent it, in a block of one record, so the one
//! CAT048 decoder (`oa_track::cat048`) reads it at admission and there is no second plot format.
//! The row does not carry a source time or a sequence number: the record has its own time of day,
//! and rows are ordered by their position in the file.
//!
//! A version-2 file is split before the session reads it: the radar rows leave, the header is
//! written back as `OA-RS<TAB>1`, and every other row stays byte for byte. The session therefore
//! reads exactly the text a recording without radar would give it, so its frames, tracks and
//! alerts cannot differ with radar present or absent. The radar side is admitted on its own
//! (decoded, validated and counted per sensor) and published each frame in `radar-frames.tsv`.
//! Nothing here reaches the tracker: that is fusion (R4).

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use oa_asterix::Block;
use oa_track::cat048::{cat048_to_plots, RadarSiteTable, SensorPlot, SessionWindow, SiteSpec};
use oa_track::radar::{polar_to_geodetic, radar_geom, RadarGeom, RadarSite, FT_M, NONE_ALT};

use crate::separation_mode::plot_age_limit_ns;

/// The header of a recording with no radar.
pub const RS1_HEADER: &str = "OA-RS\t1";
/// The header of a recording that may carry radar rows.
pub const RS2_HEADER: &str = "OA-RS\t2";
/// First field of the row that binds the site table.
pub const SITES_TAG: &str = "RADAR_SITES";
/// First field of a radar row.
pub const ROW_TAG: &str = "RADAR";
/// First line of the site table (the format `oa-sensorsim --grid` writes as `sites.tsv`).
pub const SITES_HEADER: &str =
    "sac\tsic\tname\tlat_deg\tlon_deg\theight_m\tperiod_s\tcoverage_nm\tbias_range_m\tbias_az_deg";
/// First line of a site table that also names each radar's kind: the header above and a last
/// column `kind` (OA-CA-089). Either header is read; every row has the fields its header names.
pub const SITES_HEADER_KIND: &str =
    "sac\tsic\tname\tlat_deg\tlon_deg\theight_m\tperiod_s\tcoverage_nm\tbias_range_m\tbias_az_deg\tkind";
/// First line of `radar-frames.tsv`.
pub const FRAMES_HEADER: &str = "OA_REGIONAL_RADAR_FRAMES\t2";

/// Most radar rows in one session. A whole-US hour is about 7 million plots (a 10-minute
/// 543-site run made 1.17 million); this is 2^23, 1.2 times that, and one row is about 85 bytes.
pub const MAX_RADAR_ROWS: u64 = 8_388_608;
/// Most bytes in one radar row's CAT048 block (a plot record is under 30).
pub const MAX_RADAR_BLOCK_BYTES: usize = 256;
/// Most sites in a table (SAC and SIC are one octet each; the grid writer's limit).
pub const MAX_RADAR_TABLE_SITES: usize = 4096;
/// Most bytes in a site table.
pub const MAX_SITE_TABLE_BYTES: usize = 524_288;
/// Most bytes in `radar-frames.tsv`.
pub const MAX_RADAR_FRAMES_BYTES: usize = 268_435_456;
/// One I048/040 range count in metres (1/256 NM, exact).
pub const CAT048_RANGE_QUANTUM_M: f64 = 7.234375;
/// How far a record's time of day may be from the receipt of its row, nanoseconds. GUESS: 10 s,
/// a little over one en-route scan (12 s) either side; no source states a plot latency bound.
pub const RADAR_TIME_WINDOW_NS: i64 = 10_000_000_000;
/// A sensor is lost when more than this many of its scan periods have passed with no north
/// marker (CAT034 I034/000 message type 1, one per antenna revolution). GUESS: 3, the number of
/// consecutive missed scans after which radar trackers commonly coast a track to nothing; no
/// public source states a value. Liveness comes from the markers, never from plots: a healthy
/// radar over empty sky sends no plots and must stay up.
pub const RADAR_LOSS_SCANS: i64 = 3;
/// A sensor is judged for DEGRADED over windows of this many scan periods, laid on a grid from
/// its first row. GUESS: 10 (two minutes at 12 s), long enough to hold a few hundred plots at a
/// busy site and short enough to clear within minutes.
pub const DEGRADED_WINDOW_SCANS: i64 = 10;
/// A window with fewer plot rows than this is not judged. GUESS: 10.
pub const DEGRADED_MIN_PLOTS: u64 = 10;
/// A window is degraded when more than this percentage of its plot rows were refused. GUESS: 50.
pub const DEGRADED_REFUSED_PERCENT: u64 = 50;
/// How often the per-sensor totals line is written, nanoseconds of frame receipt time.
pub const FRAMES_TOTALS_INTERVAL_NS: i64 = 60_000_000_000;

/// Placeholders in the tracker's `RadarSite` for fields a site table does not carry. R3 decodes
/// and counts; it does not read them. Fusion (R4) must replace them with sensor-profile values.
const PLACEHOLDER_SIGMA_RANGE_M: f64 = 100.0;
const PLACEHOLDER_SIGMA_AZ_DEG: f64 = 0.1;
const PLACEHOLDER_ALT_QUANTUM_FT: u16 = 25;

/// Why radar input was refused. Each refusal names what and where; nothing is repaired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RadarInputError {
    /// The first line is not `OA-RS<TAB>2`.
    BadHeader,
    /// A version-2 file with no `RADAR_SITES` row on its second line.
    MissingSitesRow,
    /// The `RADAR_SITES` row is malformed: its digest, its file name or its field count.
    BadSitesRow(&'static str),
    /// The site table's SHA-256 differs from the one the recording names.
    DigestMismatch { expected: String, actual: String },
    /// The site table could not be read.
    SitesFile(String),
    /// The site table is malformed on `line` (1 is its header).
    BadSites { line: usize, why: &'static str },
    /// Two sites have the same SAC and SIC.
    DuplicateSite { sac: u8, sic: u8 },
    /// More sites than [`MAX_RADAR_TABLE_SITES`].
    TooManySites { sites: usize, limit: usize },
    /// A radar row is malformed.
    BadRow { line: usize, why: &'static str },
    /// A radar row is longer than the protocol's line limit.
    RowTooLong { line: usize, bytes: usize },
    /// A radar row's receipt time is before the previous radar row's.
    ReceiptRegression { line: usize },
    /// A radar row's receipt time is in a sealed window.
    SealedTimestamp { line: usize },
    /// More radar rows than the cap.
    TooManyRows { rows: u64, limit: u64 },
    /// The per-frame radar table would pass its byte cap.
    FramesFull {
        bytes: usize,
        limit: usize,
        frame: u64,
    },
}

impl fmt::Display for RadarInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadHeader => write!(f, "radar recording header is not OA-RS<TAB>2"),
            Self::MissingSitesRow => write!(f, "radar recording has no RADAR_SITES row on line 2"),
            Self::BadSitesRow(w) => write!(f, "RADAR_SITES row: {w}"),
            Self::DigestMismatch { expected, actual } => write!(
                f,
                "radar site table digest differs: recording names {expected}, file is {actual}"
            ),
            Self::SitesFile(e) => write!(f, "radar site table: {e}"),
            Self::BadSites { line, why } => write!(f, "radar site table line {line}: {why}"),
            Self::DuplicateSite { sac, sic } => {
                write!(f, "radar site table repeats SAC/SIC {sac}/{sic}")
            }
            Self::TooManySites { sites, limit } => {
                write!(
                    f,
                    "radar site table has {sites} sites, the limit is {limit}"
                )
            }
            Self::BadRow { line, why } => write!(f, "radar row on line {line}: {why}"),
            Self::RowTooLong { line, bytes } => {
                write!(f, "radar row on line {line} is {bytes} bytes")
            }
            Self::ReceiptRegression { line } => {
                write!(f, "radar row on line {line}: receipt time moved backward")
            }
            Self::SealedTimestamp { line } => {
                write!(f, "radar row on line {line}: sealed receipt time refused")
            }
            Self::TooManyRows { rows, limit } => {
                write!(f, "radar rows: {rows} would pass the limit of {limit}")
            }
            Self::FramesFull {
                bytes,
                limit,
                frame,
            } => write!(
                f,
                "radar frame table reached {bytes} bytes (limit {limit}) at frame {frame}"
            ),
        }
    }
}

impl std::error::Error for RadarInputError {}

/// What a radar is, as far as 3 NM separation reads it (OA-CA-089). Only a monopulse secondary
/// surveillance radar has a larger range limit; a radar whose kind is not stated, or not known,
/// is `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RadarKind {
    /// No kind given, or one this table does not know: the 40 NM limit.
    #[default]
    Other,
    /// A monopulse secondary surveillance radar (the word `mssr`, in any case): the 60 NM limit.
    Mssr,
}

impl RadarKind {
    /// The kind a table's `kind` field names: `mssr` in any case is [`RadarKind::Mssr`], every
    /// other text (and none) is [`RadarKind::Other`].
    pub fn parse(text: &str) -> Self {
        if text.trim().eq_ignore_ascii_case("mssr") {
            Self::Mssr
        } else {
            Self::Other
        }
    }
}

/// One site of the table, as written (`sites.tsv`). A7.2: cold struct.
#[derive(Debug, Clone, PartialEq)]
pub struct SiteRow {
    pub sac: u8,
    pub sic: u8,
    pub name: String,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub height_m: f64,
    pub period_s: f64,
    pub coverage_nm: f64,
    pub bias_range_m: f64,
    pub bias_az_deg: f64,
    /// The radar's kind; [`RadarKind::Other`] for a table without the `kind` column.
    pub kind: RadarKind,
}

/// The parsed, checked site table. A7.2: cold struct (one per session).
#[derive(Debug, Clone)]
pub struct RadarSites {
    rows: Vec<SiteRow>,
    /// One decoder table per SAC (a table holds at most 256 sites, one per SIC); the sensor
    /// number of a site is its index in `rows`.
    tables: Vec<(u8, RadarSiteTable)>,
    index: BTreeMap<(u8, u8), usize>,
}

/// A scan period in seconds as whole nanoseconds.
fn period_to_ns(period_s: f64) -> i64 {
    (period_s * 1e9).round() as i64
}

fn finite(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parses and checks a site table: the exact header (ten columns, or eleven with `kind`), that
/// many tab-separated fields per site, finite numbers, a period of 0.1 to 600 s, a coverage of 0 to 256 NM (the CAT048 range limit), no
/// repeated SAC/SIC, at least one and at most [`MAX_RADAR_TABLE_SITES`] sites.
pub fn parse_sites(bytes: &[u8]) -> Result<RadarSites, RadarInputError> {
    if bytes.len() > MAX_SITE_TABLE_BYTES {
        return Err(RadarInputError::BadSites {
            line: 0,
            why: "table exceeds its byte limit",
        });
    }
    let text = std::str::from_utf8(bytes).map_err(|_| RadarInputError::BadSites {
        line: 0,
        why: "not UTF-8",
    })?;
    let mut lines = text.split('\n');
    let with_kind = match lines.next() {
        Some(SITES_HEADER) => false,
        Some(SITES_HEADER_KIND) => true,
        _ => {
            return Err(RadarInputError::BadSites {
                line: 1,
                why: "header is not the sites.tsv header",
            });
        }
    };
    let mut rows: Vec<SiteRow> = Vec::new();
    let mut index = BTreeMap::new();
    let mut remaining = lines.peekable();
    let mut line_no = 1usize;
    while let Some(line) = remaining.next() {
        line_no += 1;
        if line.is_empty() && remaining.peek().is_none() {
            break; // the final newline
        }
        let bad = |why| RadarInputError::BadSites { line: line_no, why };
        let f: Vec<&str> = line.split('\t').collect();
        let (fields, kind) = match (with_kind, f.as_slice()) {
            (false, fields @ [_, _, _, _, _, _, _, _, _, _]) => (fields, RadarKind::Other),
            (true, [fields @ .., kind]) if fields.len() == 10 => (fields, RadarKind::parse(kind)),
            _ => return Err(bad("not ten fields")),
        };
        let [sac, sic, name, lat, lon, height, period, coverage, br, azimuth_bias] = fields else {
            return Err(bad("not ten fields"));
        };
        let sac: u8 = sac.parse().map_err(|_| bad("SAC is not 0 to 255"))?;
        let sic: u8 = sic.parse().map_err(|_| bad("SIC is not 0 to 255"))?;
        if !name.is_ascii() || name.len() > 8 {
            return Err(bad("name is not up to 8 ASCII bytes"));
        }
        let row = SiteRow {
            sac,
            sic,
            name: (*name).to_owned(),
            lat_deg: finite(lat).ok_or_else(|| bad("latitude is not a finite number"))?,
            lon_deg: finite(lon).ok_or_else(|| bad("longitude is not a finite number"))?,
            height_m: finite(height).ok_or_else(|| bad("height is not a finite number"))?,
            period_s: finite(period).ok_or_else(|| bad("period is not a finite number"))?,
            coverage_nm: finite(coverage).ok_or_else(|| bad("coverage is not a finite number"))?,
            bias_range_m: finite(br).ok_or_else(|| bad("range bias is not a finite number"))?,
            bias_az_deg: finite(azimuth_bias)
                .ok_or_else(|| bad("azimuth bias is not a finite number"))?,
            kind,
        };
        if !(0.1..=600.0).contains(&row.period_s) {
            return Err(bad("period is not 0.1 to 600 s"));
        }
        if !(row.coverage_nm > 0.0 && row.coverage_nm <= 256.0) {
            return Err(bad("coverage is not above 0 and at most 256 NM"));
        }
        if rows.len() >= MAX_RADAR_TABLE_SITES {
            return Err(RadarInputError::TooManySites {
                sites: rows.len() + 1,
                limit: MAX_RADAR_TABLE_SITES,
            });
        }
        if index.insert((sac, sic), rows.len()).is_some() {
            return Err(RadarInputError::DuplicateSite { sac, sic });
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err(RadarInputError::BadSites {
            line: 2,
            why: "no site",
        });
    }
    let mut by_sac: BTreeMap<u8, Vec<SiteSpec>> = BTreeMap::new();
    for (sensor, row) in rows.iter().enumerate() {
        let site = RadarSite {
            lat_deg: row.lat_deg,
            lon_deg: row.lon_deg,
            height_m: row.height_m,
            sigma_range_m: PLACEHOLDER_SIGMA_RANGE_M,
            sigma_az_deg: PLACEHOLDER_SIGMA_AZ_DEG,
            range_quantum_m: CAT048_RANGE_QUANTUM_M,
            alt_quantum_ft: PLACEHOLDER_ALT_QUANTUM_FT,
            period_ns: period_to_ns(row.period_s),
            epoch_ns: 0,
            sensor: u16::try_from(sensor).map_err(|_| RadarInputError::TooManySites {
                sites: rows.len(),
                limit: MAX_RADAR_TABLE_SITES,
            })?,
        };
        by_sac.entry(row.sac).or_default().push(SiteSpec {
            sac: row.sac,
            sic: row.sic,
            site,
        });
    }
    let mut tables = Vec::with_capacity(by_sac.len());
    for (sac, specs) in by_sac {
        let table = RadarSiteTable::new(&specs).map_err(|_| RadarInputError::BadSites {
            line: 0,
            why: "a site is outside the tracker's site limits",
        })?;
        tables.push((sac, table));
    }
    Ok(RadarSites {
        rows,
        tables,
        index,
    })
}

impl RadarSites {
    /// The sites, in table order (the sensor number of a site is its index).
    pub fn rows(&self) -> &[SiteRow] {
        &self.rows
    }

    /// The name a feed line gives sensor `sensor`: the site's name in capitals, cut at 8 characters,
    /// or `R` and its SAC and SIC when the name is empty or not plain ASCII. Zero padded.
    pub fn label(&self, sensor: usize) -> [u8; 8] {
        let mut out = [0u8; 8];
        let Some(row) = self.rows.get(sensor) else {
            return out;
        };
        let name = row.name.trim();
        let text = if !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic()) {
            name.to_ascii_uppercase()
        } else {
            format!("R{:03}/{:03}", row.sac, row.sic)
        };
        for (slot, byte) in out.iter_mut().zip(text.bytes()) {
            *slot = byte;
        }
        out
    }

    /// The sensor number of SAC/SIC `sac`/`sic`, if it is in the table.
    pub fn sensor(&self, sac: u8, sic: u8) -> Option<usize> {
        self.index.get(&(sac, sic)).copied()
    }

    /// The decoder table of SAC `sac`, if any site has it.
    pub(crate) fn table_of(&self, sac: u8) -> Option<&RadarSiteTable> {
        self.tables.iter().find(|(s, _)| *s == sac).map(|(_, t)| t)
    }

    /// The sites as the fusion takes them, in table order, with the sensor profile of
    /// [`crate::radar_fusion`] (the sensor number of a site is its index, as in the decoder
    /// tables). The site table names no errors, so every site gets the one profile's.
    pub fn fusion_sites(&self) -> Vec<RadarSite> {
        self.rows
            .iter()
            .enumerate()
            .map(|(sensor, row)| RadarSite {
                lat_deg: row.lat_deg,
                lon_deg: row.lon_deg,
                height_m: row.height_m,
                sigma_range_m: crate::radar_fusion::SIGMA_RANGE_M,
                sigma_az_deg: crate::radar_fusion::SIGMA_AZ_DEG,
                range_quantum_m: CAT048_RANGE_QUANTUM_M,
                alt_quantum_ft: crate::radar_fusion::ALT_QUANTUM_FT,
                period_ns: period_to_ns(row.period_s),
                epoch_ns: 0,
                sensor: u16::try_from(sensor).unwrap_or(u16::MAX),
            })
            .collect()
    }

    /// The period of sensor `sensor`, nanoseconds.
    pub(crate) fn period_ns(&self, sensor: usize) -> i64 {
        self.rows
            .get(sensor)
            .map_or(i64::MAX, |r| period_to_ns(r.period_s))
    }
}

/// One radar row, decoded from its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadarRow {
    pub receipt_ns: i64,
    pub sac: u8,
    pub sic: u8,
    /// One CAT048 block holding one record.
    pub block: Vec<u8>,
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Writes one radar row (without its line ending). The hex is lower case.
pub fn serialize_row(row: &RadarRow) -> String {
    let mut s = format!("{ROW_TAG}\t{}\t{}\t{}\t", row.receipt_ns, row.sac, row.sic);
    for b in &row.block {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Parses one radar line (no line ending). The receipt is a non-negative decimal, SAC and SIC are
/// decimal octets, the block is 3 to [`MAX_RADAR_BLOCK_BYTES`] bytes of lower-case hex.
pub fn parse_row(line: &str, line_no: usize) -> Result<RadarRow, RadarInputError> {
    let bad = |why| RadarInputError::BadRow { line: line_no, why };
    if line.len() > crate::input::MAX_EVENT_LINE_BYTES {
        return Err(RadarInputError::RowTooLong {
            line: line_no,
            bytes: line.len(),
        });
    }
    let f: Vec<&str> = line.split('\t').collect();
    let [tag, receipt, sac, sic, hex] = f.as_slice() else {
        return Err(bad("not five fields"));
    };
    if *tag != ROW_TAG {
        return Err(bad("not a RADAR row"));
    }
    if receipt.is_empty() || !receipt.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("receipt is not a non-negative decimal"));
    }
    let receipt_ns: i64 = receipt
        .parse()
        .map_err(|_| bad("receipt exceeds 64 bits"))?;
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(sac) || !digits(sic) {
        return Err(bad("SAC or SIC is not decimal"));
    }
    let sac: u8 = sac.parse().map_err(|_| bad("SAC is not 0 to 255"))?;
    let sic: u8 = sic.parse().map_err(|_| bad("SIC is not 0 to 255"))?;
    let h = hex.as_bytes();
    if h.len() % 2 != 0 || h.len() < 6 || h.len() / 2 > MAX_RADAR_BLOCK_BYTES {
        return Err(bad("block is not 3 to 256 bytes of hex"));
    }
    let mut block = Vec::with_capacity(h.len() / 2);
    for pair in h.chunks_exact(2) {
        let (Some(&hi), Some(&lo)) = (pair.first(), pair.get(1)) else {
            return Err(bad("block hex"));
        };
        let (Some(hi), Some(lo)) = (hex_nibble(hi), hex_nibble(lo)) else {
            return Err(bad("block is not lower-case hex"));
        };
        block.push(hi.wrapping_shl(4).wrapping_add(lo));
    }
    Ok(RadarRow {
        receipt_ns,
        sac,
        sic,
        block,
    })
}

/// Counts of the rows a sensor sent. Every row is in `plots`, in a service count or in exactly
/// one refusal count: `rows == plots + markers + sector_crossings + service_other +
/// unknown_source + missing_position + missing_time + out_of_range + outside_window +
/// source_mismatch + not_one_record + malformed_blocks + other_category`.
/// A7.2: cold struct (one per site).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SensorCounts {
    pub rows: u64,
    pub plots: u64,
    /// CAT034 north markers (message type 1), the feed's liveness.
    pub markers: u64,
    /// CAT034 sector crossing messages (message type 2).
    pub sector_crossings: u64,
    /// CAT034 messages of another type, well formed and counted.
    pub service_other: u64,
    /// The record names a SAC/SIC that is not in the table.
    pub unknown_source: u64,
    pub missing_position: u64,
    pub missing_time: u64,
    /// Time of day past a day, range outside 500 m to 600 km, or altitude outside -2 000 to
    /// 100 000 ft.
    pub out_of_range: u64,
    /// Time of day further from the row's receipt than [`RADAR_TIME_WINDOW_NS`].
    pub outside_window: u64,
    /// The record's own SAC/SIC is another site's, not the row's.
    pub source_mismatch: u64,
    /// The block holds no record or several, not exactly one.
    pub not_one_record: u64,
    /// The block is not a well-formed CAT048 block.
    pub malformed_blocks: u64,
    /// The block is CAT021 or CAT062.
    pub other_category: u64,
    /// Plots admitted without a Mode 3/A code because it was garbled or not validated.
    pub mode_a_unusable: u64,
    /// Plots admitted without an altitude because the flight level was garbled or not validated.
    pub altitude_unusable: u64,
    /// Of `plots`, those of a primary return only (I048/020 TYP single PSR): anonymous, tracked
    /// as every anonymous plot is and counted apart (OA-TRK-469). Not a column of the text
    /// tables, which keep the columns they have always had.
    pub primary_only: u64,
}

/// The reasons a row is refused, in the order of [`SensorCounts::refusals`]: the source
/// contract's names for the radar input (OA-TRK-461).
pub const RADAR_REFUSAL_NAMES: &[&str] = &[
    "unknown_source",
    "missing_position",
    "missing_time",
    "out_of_range",
    "outside_window",
    "source_mismatch",
    "not_one_record",
    "malformed_blocks",
    "other_category",
];

impl SensorCounts {
    /// The refusal counts in the order of [`RADAR_REFUSAL_NAMES`].
    pub fn refusals(&self) -> [u64; 9] {
        [
            self.unknown_source,
            self.missing_position,
            self.missing_time,
            self.out_of_range,
            self.outside_window,
            self.source_mismatch,
            self.not_one_record,
            self.malformed_blocks,
            self.other_category,
        ]
    }

    /// Rows refused, for any reason (not plots and not accepted service messages).
    pub fn refused(&self) -> u64 {
        self.rows.saturating_sub(self.accepted())
    }

    /// Rows admitted: plots and service messages.
    pub fn accepted(&self) -> u64 {
        self.plots + self.markers + self.sector_crossings + self.service_other
    }
}

/// The feed state of one sensor at a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorFeed {
    /// No north marker has arrived from it yet.
    Unseen,
    /// Its latest north marker is no more than [`RADAR_LOSS_SCANS`] periods old.
    Up,
    /// Markers arrive, but the last judged window refused more than
    /// [`DEGRADED_REFUSED_PERCENT`] percent of its plot rows.
    Degraded,
    /// Its latest north marker is more than [`RADAR_LOSS_SCANS`] periods old.
    Lost,
}

impl From<SensorFeed> for oa_track::source_contract::SourceFeed {
    fn from(f: SensorFeed) -> Self {
        use oa_track::source_contract::SourceFeed;
        match f {
            SensorFeed::Unseen => SourceFeed::Unseen,
            SensorFeed::Up => SourceFeed::Up,
            SensorFeed::Degraded => SourceFeed::Degraded,
            SensorFeed::Lost => SourceFeed::Lost,
        }
    }
}

impl SensorFeed {
    fn name(self) -> &'static str {
        match self {
            Self::Unseen => "UNSEEN",
            Self::Up => "UP",
            Self::Degraded => "DEGRADED",
            Self::Lost => "LOST",
        }
    }
}

/// The feed state of a sensor with the given scan `period_ns` and latest marker receipt `last`, at
/// `now_ns`: lost when strictly more than [`RADAR_LOSS_SCANS`] periods have passed.
pub fn feed_state(last: Option<i64>, period_ns: i64, now_ns: i64) -> SensorFeed {
    match last {
        None => SensorFeed::Unseen,
        Some(t) => {
            if now_ns.saturating_sub(t) > period_ns.saturating_mul(RADAR_LOSS_SCANS) {
                SensorFeed::Lost
            } else {
                SensorFeed::Up
            }
        }
    }
}

/// Scans that have passed since the latest marker (whole periods, never negative).
pub fn missed_scans(last: Option<i64>, period_ns: i64, now_ns: i64) -> i64 {
    match last {
        Some(t) if period_ns > 0 => now_ns.saturating_sub(t).max(0) / period_ns,
        _ => 0,
    }
}

/// Admits a CAT034 row: one well-formed record from the row's own site, with a time of day inside
/// the window. Counts it as a marker, a sector crossing or another service message; any other
/// outcome is the refusal that names it. Returns true if admitted.
fn admit_service(window: &SessionWindow, row: &RadarRow, counts: &mut SensorCounts) -> bool {
    let Ok((Block::Cat034(records), n)) = oa_asterix::decode_block(&row.block) else {
        counts.malformed_blocks += 1;
        return false;
    };
    let (Some(record), 1, true) = (records.first(), records.len(), n == row.block.len()) else {
        counts.not_one_record += 1;
        return false;
    };
    if (record.source.sac, record.source.sic) != (row.sac, row.sic) {
        counts.source_mismatch += 1;
        return false;
    }
    let Some(tod) = record.time_of_day else {
        counts.missing_time += 1;
        return false;
    };
    if window.resolve(tod).is_none() {
        counts.outside_window += 1;
        return false;
    }
    match record.message_type {
        oa_asterix::cat034::NORTH_MARKER => counts.markers += 1,
        oa_asterix::cat034::SECTOR_CROSSING => counts.sector_crossings += 1,
        _ => counts.service_other += 1,
    }
    true
}

/// The sensor whose north marker `row` is: a CAT034 row of a site in the table that
/// [`admit_service`] admits as a north marker (one well-formed record from the row's own site,
/// with a time of day inside the window). None for any other row. The one test of a marker, for
/// the run that reads a recording and for the session's own record of each radar's latest marker.
pub(crate) fn north_marker_sensor(sites: &RadarSites, row: &RadarRow) -> Option<usize> {
    if row.block.first() != Some(&34) {
        return None;
    }
    let sensor = sites.sensor(row.sac, row.sic)?;
    let window = SessionWindow::new(row.receipt_ns, RADAR_TIME_WINDOW_NS).ok()?;
    let mut counts = SensorCounts::default();
    let admitted = admit_service(&window, row, &mut counts);
    (admitted && counts.markers == 1).then_some(sensor)
}

/// Decodes one row into `counts` (the one CAT048 decoder, then the row-level checks; CAT034
/// rows by [`admit_service`]). Returns true if the row was admitted: a plot or a service message.
#[cfg(test)]
fn admit_row(sites: &RadarSites, row: &RadarRow, counts: &mut SensorCounts) -> bool {
    admit_row_plot(sites, row, counts, &mut None)
}

/// The report of a plot with an aircraft address, at the position the radar measured (its
/// altitude used for the slant range, the radar's own height without one). `None` for a plot with
/// no address, one timed after its receipt, or one whose position cannot be made.
fn report_of(g: &RadarGeom, plot: &SensorPlot, receipt_ns: i64) -> Option<RadarReport> {
    let p = &plot.plot;
    if p.addr == oa_track_core::types::NO_ADDR || p.time_ns > receipt_ns {
        return None;
    }
    let height_m = if p.alt_ft == NONE_ALT {
        g.height_m
    } else {
        f64::from(p.alt_ft) * FT_M
    };
    let at = polar_to_geodetic(g, p.range_m, p.az_deg, height_m).ok()?;
    Some(RadarReport {
        address: p.addr,
        sensor: plot.sensor,
        time_ns: p.time_ns,
        lat_e7: oa_track::to_e7(at.lat_deg)?,
        lon_e7: oa_track::to_e7(at.lon_deg)?,
        alt_ft: p.alt_ft,
        late: false,
    })
}

/// [`admit_row`], also giving an admitted plot in `seen` (`None` stays when the row is not a
/// plot).
fn admit_row_plot(
    sites: &RadarSites,
    row: &RadarRow,
    counts: &mut SensorCounts,
    seen: &mut Option<SensorPlot>,
) -> bool {
    counts.rows += 1;
    let (Some(table), Some(sensor)) = (sites.table_of(row.sac), sites.sensor(row.sac, row.sic))
    else {
        // The caller checks the sensor first; a row for no table site is counted as unknown.
        counts.unknown_source += 1;
        return false;
    };
    let Ok(window) = SessionWindow::new(row.receipt_ns, RADAR_TIME_WINDOW_NS) else {
        counts.outside_window += 1;
        return false;
    };
    if row.block.first() == Some(&34) {
        return admit_service(&window, row, counts);
    }
    let mut out = [SensorPlot::EMPTY; 1];
    let c = cat048_to_plots(&row.block, table, &window, &mut out);
    if c.malformed_blocks > 0 {
        counts.malformed_blocks += 1;
    } else if c.other_category_records > 0 {
        counts.other_category += 1;
    } else if c.records != 1 {
        counts.not_one_record += 1;
    } else if let (1, Some(plot)) = (c.plots, out.first()) {
        if usize::from(plot.sensor) == sensor {
            counts.plots += 1;
            counts.mode_a_unusable += c.mode_a_unusable;
            counts.altitude_unusable += c.altitude_unusable;
            counts.primary_only += c.primary_only;
            *seen = Some(*plot);
            return true;
        }
        counts.source_mismatch += 1;
    } else {
        counts.unknown_source += c.unknown_source;
        counts.missing_position += c.missing_position;
        counts.missing_time += c.missing_time;
        counts.out_of_range += c.out_of_range;
        counts.outside_window += c.outside_window;
    }
    false
}

/// A radar row held by position: its receipt, its sensor claim and its block's place in the arena.
#[derive(Debug, Clone, Copy)]
struct RowRef {
    receipt_ns: i64,
    sac: u8,
    sic: u8,
    len: u16,
    offset: u32,
}

/// The radar half of a version-2 recording: the sites, the rows (held compactly) and the text the
/// session reads. A7.2: cold struct (one per session).
#[derive(Debug)]
pub struct RadarSide {
    sites: RadarSites,
    sites_sha256: [u8; 32],
    sites_name: String,
    core: String,
    rows: Vec<RowRef>,
    arena: Vec<u8>,
    /// Radar rows that did not parse, set aside by line and kind (never their text).
    set_aside: crate::operator::SetAsideRows,
    /// The file line of each line of the core text after its header, so a line number the
    /// session reports names the line in the file the technician holds.
    core_lines: Vec<u32>,
    /// Set by the caller: the session runs the radar through the fusion (OA-REG-098) instead of
    /// only counting it.
    fusion: Option<crate::radar_fusion::RadarFusionOptions>,
}

/// A file name with no directory part, so the table is always beside the recording.
pub(crate) fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Splits a version-2 recording. `load_sites` is given the table's file name and returns its
/// bytes (the caller resolves it beside the recording and applies the sealed-path guard).
pub fn split(
    text: &str,
    load_sites: impl FnOnce(&str) -> Result<Vec<u8>, String>,
) -> Result<RadarSide, RadarInputError> {
    split_capped(text, load_sites, MAX_RADAR_ROWS)
}

/// [`split`] with the row cap given, so the refusal past it can be tested at a small size.
fn split_capped(
    text: &str,
    load_sites: impl FnOnce(&str) -> Result<Vec<u8>, String>,
    max_rows: u64,
) -> Result<RadarSide, RadarInputError> {
    let mut pieces = text.split_inclusive('\n');
    if pieces.next().map(|p| p.trim_end_matches(['\r', '\n'])) != Some(RS2_HEADER) {
        return Err(RadarInputError::BadHeader);
    }
    let sites_line = pieces
        .next()
        .ok_or(RadarInputError::MissingSitesRow)?
        .trim_end_matches(['\r', '\n']);
    let f: Vec<&str> = sites_line.split('\t').collect();
    let [tag, digest, name] = f.as_slice() else {
        return Err(if f.first() == Some(&SITES_TAG) {
            RadarInputError::BadSitesRow("not three fields")
        } else {
            RadarInputError::MissingSitesRow
        });
    };
    if *tag != SITES_TAG {
        return Err(RadarInputError::MissingSitesRow);
    }
    if digest.len() != 64 || !digest.bytes().all(|b| hex_nibble(b).is_some()) {
        return Err(RadarInputError::BadSitesRow(
            "digest is not 64 lower-case hex digits",
        ));
    }
    if !is_plain_file_name(name) {
        return Err(RadarInputError::BadSitesRow(
            "file name is not a plain name of letters, digits, dot, dash and underscore",
        ));
    }
    let bytes = load_sites(name).map_err(RadarInputError::SitesFile)?;
    let actual = oa_sha256::to_hex(&oa_sha256::sha256(&bytes));
    if actual != *digest {
        return Err(RadarInputError::DigestMismatch {
            expected: (*digest).to_owned(),
            actual,
        });
    }
    let sites = parse_sites(&bytes)?;
    let sites_sha256 = oa_sha256::sha256(&bytes);

    let mut core = String::with_capacity(text.len());
    core.push_str(RS1_HEADER);
    core.push('\n');
    let mut rows: Vec<RowRef> = Vec::new();
    let mut arena: Vec<u8> = Vec::new();
    let mut prior = 0i64;
    let mut line_no = 2usize;
    let mut core_lines: Vec<u32> = Vec::new();
    let mut set_aside = crate::operator::SetAsideRows::default();
    for piece in pieces {
        line_no += 1;
        let line = piece.trim_end_matches(['\r', '\n']);
        if !line.starts_with(ROW_TAG) || line.as_bytes().get(ROW_TAG.len()) != Some(&b'\t') {
            core.push_str(piece);
            core_lines.push(u32::try_from(line_no).unwrap_or(u32::MAX));
            continue;
        }
        let row = match parse_row(line, line_no) {
            Ok(row) => row,
            Err(error) => {
                let kind = match error {
                    RadarInputError::RowTooLong { .. } => crate::input::InputError::RadarRowTooLong,
                    _ => crate::input::InputError::RadarBadRow,
                };
                if set_aside.rows.len() < crate::runtime::MAX_REJECTED_ROWS {
                    let line = u64::try_from(line_no).unwrap_or(u64::MAX);
                    set_aside
                        .rows
                        .push((crate::runtime::RejectedRow { line, kind }, 0));
                } else {
                    set_aside.unlisted = set_aside.unlisted.saturating_add(1);
                }
                continue;
            }
        };
        if oa_sealed::in_sealed_window(row.receipt_ns) {
            return Err(RadarInputError::SealedTimestamp { line: line_no });
        }
        if row.receipt_ns < prior {
            return Err(RadarInputError::ReceiptRegression { line: line_no });
        }
        prior = row.receipt_ns;
        let seen_rows = u64::try_from(rows.len()).unwrap_or(u64::MAX);
        if seen_rows >= max_rows {
            return Err(RadarInputError::TooManyRows {
                rows: seen_rows.saturating_add(1),
                limit: max_rows,
            });
        }
        let offset = u32::try_from(arena.len()).map_err(|_| RadarInputError::TooManyRows {
            rows: seen_rows.saturating_add(1),
            limit: max_rows,
        })?;
        let len = u16::try_from(row.block.len()).map_err(|_| RadarInputError::BadRow {
            line: line_no,
            why: "block length",
        })?;
        arena.extend_from_slice(&row.block);
        rows.push(RowRef {
            receipt_ns: row.receipt_ns,
            sac: row.sac,
            sic: row.sic,
            len,
            offset,
        });
    }
    Ok(RadarSide {
        sites,
        sites_sha256,
        sites_name: (*name).to_owned(),
        core,
        rows,
        arena,
        set_aside,
        core_lines,
        fusion: None,
    })
}

/// Reads and splits the recording `bytes` that was read from `input`, if it is version 2; a
/// version-1 recording (or any other text) gives `Ok(None)` and is for the ordinary reader. The
/// site table is read from the recording's own directory through the sealed-path guard.
pub fn prepare(bytes: &[u8], input: &Path) -> Result<Option<RadarSide>, String> {
    let head = bytes.get(..RS2_HEADER.len()).unwrap_or(&[]);
    if head != RS2_HEADER.as_bytes() || !matches!(bytes.get(RS2_HEADER.len()), Some(b'\n' | b'\r'))
    {
        return Ok(None);
    }
    let bytes = crate::training::live_recording_bytes(bytes, "--input")?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "input not UTF-8".to_owned())?;
    let dir = input.parent().unwrap_or(Path::new("."));
    split(text, |name| {
        crate::cli::read_guarded(&dir.join(name), MAX_SITE_TABLE_BYTES)
    })
    .map(Some)
    .map_err(|e| e.to_string())
}

impl RadarSide {
    /// The text the session reads: `OA-RS<TAB>1` and every ordinary row, byte for byte.
    pub fn core_text(&self) -> &str {
        &self.core
    }

    /// The radar rows that did not parse and were set aside (the first
    /// `MAX_REJECTED_ROWS` by line and kind, the rest counted).
    pub fn set_aside(&self) -> &crate::operator::SetAsideRows {
        &self.set_aside
    }

    /// The line of the recording file that line `core_line` (1 is the header) of the core text
    /// came from; a line past the core text is returned as given.
    pub fn file_line(&self, core_line: u64) -> u64 {
        core_line
            .checked_sub(2)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| self.core_lines.get(at))
            .map_or(core_line, |line| u64::from(*line))
    }

    /// Radar rows in the recording.
    pub fn row_count(&self) -> u64 {
        self.rows.len() as u64
    }

    /// The SHA-256 of the site table.
    pub fn sites_sha256(&self) -> [u8; 32] {
        self.sites_sha256
    }

    /// The table's file name as the recording names it.
    pub fn sites_name(&self) -> &str {
        &self.sites_name
    }

    /// The site table.
    pub fn sites(&self) -> &RadarSites {
        &self.sites
    }

    /// Every row admitted: the final counts of each site (seen or not), one line each, after a
    /// header, and a last line with the rows that name no site. For input-only staging, which has
    /// no frames.
    pub fn totals_tsv(&self) -> String {
        let mut f = RadarFrames::new(self);
        f.admit_through(i64::MAX);
        let mut out = format!("OA_REGIONAL_RADAR_INPUT\t1\nsac\tsic\t{COUNT_COLUMNS}\n");
        for (site, c) in self.sites.rows.iter().zip(&f.counts) {
            out.push_str(&format!(
                "{}\t{}\t{}\n",
                site.sac,
                site.sic,
                count_fields(c)
            ));
        }
        out.push_str(&format!(
            "END\t{}\t{}\n",
            self.rows.len(),
            f.unknown_sensor_rows
        ));
        out
    }

    /// What the settings say the radar of a recording is used for.
    pub(crate) fn use_word(&self) -> &'static str {
        match self.fusion() {
            None => "COUNTED_NOT_TRACKED",
            Some(options) if options.registration => "FUSED_REGISTRATION_ON",
            Some(_) => "FUSED_REGISTRATION_OFF",
        }
    }

    /// Asks for the radar to be fused (OA-REG-098). Without it the radar is counted and not
    /// tracked, as it was.
    pub fn set_fusion(&mut self, options: Option<crate::radar_fusion::RadarFusionOptions>) {
        self.fusion = options;
    }

    /// The fusion setting, if the run asked for one.
    pub fn fusion(&self) -> Option<crate::radar_fusion::RadarFusionOptions> {
        self.fusion
    }

    /// Copies row `i` into `into`, reusing the room of its block.
    fn fill_row(&self, i: usize, into: &mut RadarRow) -> bool {
        let Some(r) = self.rows.get(i) else {
            return false;
        };
        let start = r.offset as usize;
        let Some(block) = self.arena.get(start..start + usize::from(r.len)) else {
            return false;
        };
        into.receipt_ns = r.receipt_ns;
        into.sac = r.sac;
        into.sic = r.sic;
        into.block.clear();
        into.block.extend_from_slice(block);
        true
    }

    pub(crate) fn row(&self, i: usize) -> Option<RadarRow> {
        let r = self.rows.get(i)?;
        let start = r.offset as usize;
        let block = self.arena.get(start..start + usize::from(r.len))?.to_vec();
        Some(RadarRow {
            receipt_ns: r.receipt_ns,
            sac: r.sac,
            sic: r.sic,
            block,
        })
    }
}

/// The count columns of a per-sensor totals line, after the sensor's SAC and SIC.
const COUNT_COLUMNS: &str = "rows\tplots\tmarkers\tsector_crossings\tservice_other\tunknown_source\tmissing_position\tmissing_time\tout_of_range\toutside_window\tsource_mismatch\tnot_one_record\tmalformed_blocks\tother_category\tmode_a_unusable\taltitude_unusable";

/// The count fields of `c` in [`COUNT_COLUMNS`] order, tab separated, no line ending.
fn count_fields(c: &SensorCounts) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        c.rows,
        c.plots,
        c.markers,
        c.sector_crossings,
        c.service_other,
        c.unknown_source,
        c.missing_position,
        c.missing_time,
        c.out_of_range,
        c.outside_window,
        c.source_mismatch,
        c.not_one_record,
        c.malformed_blocks,
        c.other_category,
        c.mode_a_unusable,
        c.altitude_unusable
    )
}

/// Whether a window of `rows` plot rows with `refused` refused is degraded.
fn window_degraded(rows: u64, refused: u64) -> bool {
    rows >= DEGRADED_MIN_PLOTS
        && refused.saturating_mul(100) > rows.saturating_mul(DEGRADED_REFUSED_PERCENT)
}

/// What a frame knows of one sensor besides its counts. A7.2: cold struct (one per site).
#[derive(Debug, Clone, Copy, Default)]
struct SensorTrack {
    /// Receipt of the first row of any kind: the origin of the sensor's judging windows.
    origin: Option<i64>,
    /// Receipt of the latest north marker.
    last_marker: Option<i64>,
    /// Index of the current judging window, from `origin`.
    window: i64,
    /// Plot rows and refused plot rows in the current window.
    window_plots: u64,
    window_refused: u64,
    /// The last completed window was degraded.
    degraded: bool,
    /// The state last written to the table (a state line is written when it changes).
    shown: Option<SensorFeed>,
}

/// Admits the radar rows in receipt order as frames pass and publishes the feed state. The
/// table has three kinds of line: a state line when a sensor's state changes, a per-sensor
/// totals line once a minute, and a line of totals over all sensors at each frame; the
/// per-sensor totals close the table. A7.2: cold struct (one per session).
#[derive(Debug)]
pub struct RadarFrames<'a> {
    side: &'a RadarSide,
    next: usize,
    counts: Vec<SensorCounts>,
    tracks: Vec<SensorTrack>,
    unknown_sensor_rows: u64,
    out: String,
    frames: u64,
    frames_cap: usize,
    /// The minute (frame receipt time over [`FRAMES_TOTALS_INTERVAL_NS`]) last written.
    minute: Option<i64>,
    /// Plots with an aircraft address admitted since the last [`RadarFrames::clear_reports`];
    /// reserved at the session's track capacity and never grown.
    fresh: Vec<RadarReport>,
    /// Plots with an address not kept because `fresh` was full (the session total).
    reports_dropped: u64,
    /// Each site's geometry, for the position of its plots.
    geoms: Vec<RadarGeom>,
    /// Feed state of each sensor at the last [`RadarFrames::update_feeds`], reserved at the
    /// number of sites.
    feeds: Vec<SensorFeed>,
    /// The two totals the last `D` line carried.
    shown_dropped: (u64, u64),
    /// Plots of addresses the session's record had no room for (told by the session).
    unrecorded: u64,
}

/// An admitted radar plot that carries an aircraft address: which radar saw it, when (the plot's
/// own time, not its receipt) and where it measured the target. A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RadarReport {
    pub address: u32,
    pub sensor: u16,
    pub time_ns: i64,
    /// Degrees times 1e7.
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// The plot's altitude, feet, or `NONE_ALT` when it has none.
    pub alt_ft: i32,
    /// The plot was received too long after its time to count in a run
    /// ([`crate::separation_mode::plot_is_late`], OA-CA-092).
    pub late: bool,
}

impl<'a> RadarFrames<'a> {
    pub fn new(side: &'a RadarSide) -> Self {
        Self::with_capacity(side, 0)
    }

    /// As [`Self::new`], with room for `report_capacity` address-bearing plots between two clears
    /// (the session's track capacity), written over so that no page is first touched in a frame.
    pub fn with_capacity(side: &'a RadarSide, report_capacity: usize) -> Self {
        let n = side.sites.rows.len();
        let mut fresh = Vec::with_capacity(report_capacity);
        crate::memory_guard::Prefault::prefault(&mut fresh);
        let mut out = String::from(FRAMES_HEADER);
        out.push('\n');
        out.push_str("#F\tsequence\treceipt_ns\tsensors_seen\tup\tdegraded\tlost\trows\tplots\tmarkers\tsector_crossings\tservice_other\trefused\n");
        out.push_str("#S\tsequence\treceipt_ns\tsac\tsic\tstate\tlast_marker_ns\tmissed_scans\n");
        out.push_str(&format!(
            "#M\tsequence\treceipt_ns\tsac\tsic\t{COUNT_COLUMNS}\n"
        ));
        out.push_str(&format!("#T\tframes\t-\tsac\tsic\t{COUNT_COLUMNS}\n"));
        out.push_str("#D\tsequence\treceipt_ns\treports_dropped\tunrecorded\n");
        Self {
            side,
            geoms: side.sites.fusion_sites().iter().map(radar_geom).collect(),
            next: 0,
            counts: vec![SensorCounts::default(); n],
            tracks: vec![SensorTrack::default(); n],
            unknown_sensor_rows: 0,
            out,
            frames: 0,
            frames_cap: MAX_RADAR_FRAMES_BYTES,
            minute: None,
            fresh,
            reports_dropped: 0,
            feeds: Vec::with_capacity(n),
            shown_dropped: (0, 0),
            unrecorded: 0,
        }
    }

    /// The table's byte cap, lowered so the refusal past it can be tested at a small size.
    #[cfg(test)]
    fn with_frames_cap(mut self, cap: usize) -> Self {
        self.frames_cap = cap;
        self
    }

    /// Moves sensor `sensor`'s judging window up to `now_ns`: a window that has ended is judged,
    /// and a gap of whole empty windows clears the degraded flag.
    fn roll(&mut self, sensor: usize, now_ns: i64) {
        let width = self
            .side
            .sites
            .period_ns(sensor)
            .saturating_mul(DEGRADED_WINDOW_SCANS);
        let Some(t) = self.tracks.get_mut(sensor) else {
            return;
        };
        let Some(origin) = t.origin else {
            return;
        };
        if width <= 0 {
            return;
        }
        let index = now_ns.saturating_sub(origin).max(0) / width;
        if index > t.window {
            t.degraded = index == t.window.saturating_add(1)
                && window_degraded(t.window_plots, t.window_refused);
            t.window = index;
            t.window_plots = 0;
            t.window_refused = 0;
        }
    }

    fn admit_through(&mut self, receipt_ns: i64) {
        while let Some(r) = self.side.rows.get(self.next) {
            if r.receipt_ns > receipt_ns {
                break;
            }
            if let (Some(row), Some(sensor)) = (
                self.side.row(self.next),
                self.side.sites.sensor(r.sac, r.sic),
            ) {
                self.roll(sensor, r.receipt_ns);
                if let (Some(c), Some(t)) =
                    (self.counts.get_mut(sensor), self.tracks.get_mut(sensor))
                {
                    let markers = c.markers;
                    let is_plot_row = row.block.first() != Some(&34);
                    let mut seen = None;
                    let admitted = admit_row_plot(&self.side.sites, &row, c, &mut seen);
                    // A plot older than the record keeps an address cannot make a track eligible: it
                    // is not kept, so a long backlog (a late start) cannot fill the buffer.
                    let keep_ns = plot_age_limit_ns(self.side.sites.period_ns(sensor));
                    let report = seen
                        .filter(|_| r.receipt_ns >= receipt_ns.saturating_sub(keep_ns))
                        .and_then(|plot| report_of(self.geoms.get(sensor)?, &plot, r.receipt_ns));
                    if let Some(mut report) = report {
                        let period_ns = self.side.sites.period_ns(sensor);
                        report.late = crate::separation_mode::plot_is_late(
                            report.time_ns,
                            r.receipt_ns,
                            period_ns,
                        );
                        if self.fresh.len() < self.fresh.capacity() {
                            self.fresh.push(report);
                        } else {
                            self.reports_dropped = self.reports_dropped.saturating_add(1);
                        }
                    }
                    t.origin.get_or_insert(r.receipt_ns);
                    if c.markers > markers {
                        t.last_marker = Some(r.receipt_ns);
                    }
                    if is_plot_row {
                        t.window_plots += 1;
                        if !admitted {
                            t.window_refused += 1;
                        }
                    }
                }
            } else {
                self.unknown_sensor_rows += 1;
            }
            self.next = self.next.saturating_add(1);
        }
    }

    /// Admits every radar row received at or before `receipt_ns` (a row at the frame's own
    /// receipt time is counted in that frame, after the ordinary events of that receipt), then
    /// writes a state line for each sensor whose state changed, the per-sensor totals if a new
    /// minute has begun, and the line of totals over all sensors.
    pub fn publish_frame(&mut self, sequence: u64, receipt_ns: i64) -> Result<(), RadarInputError> {
        self.admit_through(receipt_ns);
        self.frames += 1;
        let minute = receipt_ns.div_euclid(FRAMES_TOTALS_INTERVAL_NS);
        let write_minute = self.minute.is_none_or(|m| minute > m);
        let mut tally = [0u64; 4];
        let mut sum = SensorCounts::default();
        for (sensor, site) in self.side.sites.rows.iter().enumerate() {
            self.roll(sensor, receipt_ns);
            let (Some(c), Some(&t)) = (self.counts.get(sensor), self.tracks.get(sensor)) else {
                continue;
            };
            if t.origin.is_none() {
                continue;
            }
            let period = self.side.sites.period_ns(sensor);
            let mut feed = feed_state(t.last_marker, period, receipt_ns);
            if feed == SensorFeed::Up && t.degraded {
                feed = SensorFeed::Degraded;
            }
            if t.shown != Some(feed) {
                let last_text = t
                    .last_marker
                    .map_or_else(|| "-".to_owned(), |m| m.to_string());
                let missed = missed_scans(t.last_marker, period, receipt_ns);
                self.out.push_str(&format!(
                    "S\t{sequence}\t{receipt_ns}\t{}\t{}\t{}\t{last_text}\t{missed}\n",
                    site.sac,
                    site.sic,
                    feed.name(),
                ));
                if let Some(slot) = self.tracks.get_mut(sensor) {
                    slot.shown = Some(feed);
                }
            }
            if write_minute {
                self.out.push_str(&format!(
                    "M\t{sequence}\t{receipt_ns}\t{}\t{}\t{}\n",
                    site.sac,
                    site.sic,
                    count_fields(c)
                ));
            }
            let slot = match feed {
                SensorFeed::Up => 0,
                SensorFeed::Degraded => 1,
                SensorFeed::Lost => 2,
                SensorFeed::Unseen => 3,
            };
            if let Some(n) = tally.get_mut(slot) {
                *n += 1;
            }
            sum.rows += c.rows;
            sum.plots += c.plots;
            sum.markers += c.markers;
            sum.sector_crossings += c.sector_crossings;
            sum.service_other += c.service_other;
        }
        if write_minute {
            self.minute = Some(minute);
        }
        let totals = (self.reports_dropped, self.unrecorded);
        if totals != self.shown_dropped {
            self.out.push_str(&format!(
                "D\t{sequence}\t{receipt_ns}\t{}\t{}\n",
                totals.0, totals.1
            ));
            self.shown_dropped = totals;
        }
        let [up, degraded, lost, unseen_now] = tally;
        let seen = up + degraded + lost + unseen_now;
        let refused = sum.rows.saturating_sub(sum.accepted());
        self.out.push_str(&format!(
            "F\t{sequence}\t{receipt_ns}\t{seen}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{refused}\n",
            up,
            degraded,
            lost,
            sum.rows,
            sum.plots,
            sum.markers,
            sum.sector_crossings,
            sum.service_other
        ));
        if self.out.len() > self.frames_cap {
            return Err(RadarInputError::FramesFull {
                bytes: self.out.len(),
                limit: self.frames_cap,
                frame: sequence,
            });
        }
        Ok(())
    }

    /// Closes the table: the rows no frame reached are admitted and counted, then each seen
    /// sensor's final totals (`T` lines) and a trailer line `END<TAB>frames<TAB>rows<TAB>
    /// rows_after_last_frame<TAB>rows_unknown_sensor<TAB>sensors_seen<TAB>sensors_unseen`.
    /// Returns the table's text.
    pub fn finish(mut self) -> String {
        let before = self.next as u64;
        self.admit_through(i64::MAX);
        let after = self.next as u64 - before;
        let mut seen = 0usize;
        for (site, (c, t)) in self
            .side
            .sites
            .rows
            .iter()
            .zip(self.counts.iter().zip(self.tracks.iter()))
        {
            if t.origin.is_some() {
                seen += 1;
                self.out.push_str(&format!(
                    "T\t{}\t-\t{}\t{}\t{}\n",
                    self.frames,
                    site.sac,
                    site.sic,
                    count_fields(c)
                ));
            }
        }
        let unseen = self.tracks.iter().filter(|t| t.origin.is_none()).count();
        self.out.push_str(&format!(
            "END\t{}\t{}\t{after}\t{}\t{seen}\t{unseen}\n",
            self.frames,
            self.side.rows.len(),
            self.unknown_sensor_rows
        ));
        self.out
    }

    /// Admits every radar row received at or before `receipt_ns`, as [`Self::publish_frame`] does
    /// first; a later publish at the same or a later receipt admits the same rows once.
    pub fn admit(&mut self, receipt_ns: i64) {
        self.admit_through(receipt_ns);
    }

    /// The address-bearing plots admitted since the last [`Self::clear_reports`].
    pub fn reports(&self) -> &[RadarReport] {
        &self.fresh
    }

    /// Empties the plots, keeping the room.
    pub fn clear_reports(&mut self) {
        self.fresh.clear();
    }

    /// Plots not kept, the session total: the buffer was full.
    pub fn reports_dropped(&self) -> u64 {
        self.reports_dropped
    }

    /// Tells the table how many plots the session's record had no room for (a session total); the
    /// next frame writes a `D` line with both totals if either changed.
    pub fn note_unrecorded(&mut self, total: u64) {
        self.unrecorded = total;
    }

    /// Sets the feed state of every sensor at `now_ns`, in table order. The state
    /// [`Self::publish_frame`] writes: a sensor not yet seen is `Unseen`, and a sensor whose last
    /// judged window was degraded is `Degraded` while it is up.
    pub fn update_feeds(&mut self, now_ns: i64) {
        self.feeds.clear();
        for sensor in 0..self.side.sites.rows.len() {
            self.roll(sensor, now_ns);
            let period = self.side.sites.period_ns(sensor);
            let state = match self.tracks.get(sensor) {
                Some(t) if t.origin.is_some() => {
                    let feed = feed_state(t.last_marker, period, now_ns);
                    if feed == SensorFeed::Up && t.degraded {
                        SensorFeed::Degraded
                    } else {
                        feed
                    }
                }
                _ => SensorFeed::Unseen,
            };
            self.feeds.push(state);
        }
    }

    /// The counts as the source contract states them (OA-TRK-461): each site's rows under its
    /// table index as the sensor, admitted being the plots and the service messages. The rows that
    /// name no site in the table are counted under `NO_SENSOR` as `unknown_source`.
    pub fn contract_counts(&self) -> oa_track::source_contract::SourceCounts {
        use oa_track::source_contract::{SourceCounts, NO_SENSOR};
        let mut out = SourceCounts::new(RADAR_REFUSAL_NAMES);
        for (sensor, c) in self.counts.iter().enumerate() {
            if c.rows > 0 {
                let id = u16::try_from(sensor).unwrap_or(NO_SENSOR);
                out.add_tally(id, c.rows, c.accepted(), &c.refusals());
            }
        }
        if self.unknown_sensor_rows > 0 {
            let n = self.unknown_sensor_rows;
            out.add_tally(NO_SENSOR, n, 0, &[n]);
        }
        out
    }

    /// The feed states set by [`Self::update_feeds`].
    pub fn feeds(&self) -> &[SensorFeed] {
        &self.feeds
    }

    /// Receipt of the latest north marker of each sensor, in table order, none for a sensor with
    /// no marker yet, as of the last [`Self::update_feeds`] (it fills `out`, which is cleared).
    pub fn last_markers(&self, out: &mut Vec<Option<i64>>) {
        out.clear();
        out.extend(
            (0..self.side.sites.rows.len())
                .map(|sensor| self.tracks.get(sensor).and_then(|t| t.last_marker)),
        );
    }

    /// The sites of the table.
    pub fn sites(&self) -> &RadarSites {
        &self.side.sites
    }

    /// The counts so far, in table order.
    pub fn counts(&self) -> &[SensorCounts] {
        &self.counts
    }
}

#[cfg(test)]
#[path = "radar_input_tests.rs"]
mod tests;

/// The radar rows of a fusing run, handed to the session a record at a time. The rows and their
/// blocks are reused from record to record, so after the first records of a run the feed makes no
/// allocator call (OA-REG-081).
pub(crate) struct RadarFeed<'a> {
    side: &'a RadarSide,
    next: usize,
    /// Rows given back, with the room of their blocks.
    spare: Vec<RadarRow>,
    /// The record being filled.
    chunk: Vec<RadarRow>,
}

impl<'a> RadarFeed<'a> {
    pub(crate) fn new(side: &'a RadarSide) -> Self {
        Self {
            side,
            next: 0,
            spare: Vec::new(),
            chunk: Vec::new(),
        }
    }

    /// Takes the next at most `max` rows whose receipt is at or before `receipt_ns`, in file
    /// order, as the record to give; `None` when there are none. Give the record back with
    /// [`Self::recycle`].
    pub(crate) fn next_record(&mut self, receipt_ns: i64, max: usize) -> Option<Vec<RadarRow>> {
        let mut rows = core::mem::take(&mut self.chunk);
        rows.clear();
        while rows.len() < max {
            match self.side.rows.get(self.next) {
                Some(r) if r.receipt_ns <= receipt_ns => {}
                _ => break,
            }
            let mut row = self.spare.pop().unwrap_or(RadarRow {
                receipt_ns: 0,
                sac: 0,
                sic: 0,
                block: Vec::new(),
            });
            if self.side.fill_row(self.next, &mut row) {
                rows.push(row);
            }
            self.next += 1;
        }
        if rows.is_empty() {
            self.chunk = rows;
            return None;
        }
        Some(rows)
    }

    /// Takes back a record from [`Self::next_record`], keeping the room of its rows.
    pub(crate) fn recycle(&mut self, mut rows: Vec<RadarRow>) {
        self.spare.append(&mut rows);
        self.chunk = rows;
    }
}

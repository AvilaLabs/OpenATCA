//! One data line of a STARS plot/playback (`.ppb`) file. Shell (B1): a function of the line.
//!
//! The columns are those of `docs/PPB_FORMAT.md`; every column index used here is named there
//! with the evidence for it. A line is tab-separated text; the caller strips the line end.

use crate::calendar::{month_of, unix_ns};

/// Columns of the file, by index (docs/PPB_FORMAT.md section 3).
pub mod col {
    pub const TIME: usize = 0;
    pub const SENSOR: usize = 1;
    pub const STATUS_FLAG: usize = 2;
    pub const FLIGHT_ID: usize = 3;
    pub const CODE: usize = 4;
    pub const MODE_C: usize = 6;
    pub const RANGE_NM: usize = 11;
    pub const ACP: usize = 12;
    pub const X_NM: usize = 13;
    pub const Y_NM: usize = 14;
    pub const PLOT_OR_TRACK: usize = 15;
    pub const TRACK_STATUS: usize = 16;
    pub const REPORT_TYPE: usize = 20;
    pub const LAT: usize = 40;
    pub const LON: usize = 41;
    pub const ICAO: usize = 48;
    pub const CALLSIGN: usize = 52;
}

/// Fewest tab-separated fields a record needs for the columns above (index 52 is the highest).
pub const MIN_FIELDS: usize = 53;
/// Fields kept from a line; any beyond are ignored.
const KEEP: usize = 56;

/// What a line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A sensor target report: column 15 is `R`.
    Plot,
    /// A STARS track record: column 15 is a track number.
    Track,
    /// Neither: a status line or a line without sensor values.
    Other,
}

/// The report type of column 20.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    Reinforced,
    RadarOnly,
    BeaconOnly,
    NonRadar,
    Unknown,
}

/// Why a line could not be read at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineError {
    TooShort,
    BadTime,
}

/// A code or level with its validity letter: `1165-V`, `133-V`, `-8-V`, ` -I`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flagged {
    pub value: Option<i32>,
    /// The letter after the last `-`, or `None` when there is none.
    pub flag: Option<u8>,
}

/// One line, parsed. Plain data (A1).
#[derive(Debug, Clone, Copy)]
pub struct Row<'a> {
    pub time_ns: i64,
    pub sensor: &'a str,
    pub kind: Kind,
    pub report: Report,
    /// Mode 3/A as written (octal digits read as a decimal number, such as 1165), with its flag.
    pub code: Flagged,
    /// Mode C in hundreds of feet, with its flag.
    pub mode_c: Flagged,
    pub range_nm: Option<f64>,
    pub acp: Option<i32>,
    pub x_nm: Option<f64>,
    pub y_nm: Option<f64>,
    pub track_no: Option<u32>,
    pub lat_deg: Option<f64>,
    pub lon_deg: Option<f64>,
    pub icao: Option<u32>,
    pub callsign: &'a str,
    /// Column 3, the flight identification of the flight plan (on track records).
    pub flight_id: &'a str,
    /// Column 16 is `Established`.
    pub established: bool,
}

/// `Apr 12 2024 19:41:00.019` to Unix ns.
pub fn parse_time(s: &str) -> Option<i64> {
    let mut it = s.split_whitespace();
    let month = month_of(it.next()?)?;
    let day: u32 = it.next()?.parse().ok()?;
    let year: i64 = it.next()?.parse().ok()?;
    let tod = it.next()?;
    if it.next().is_some() {
        return None;
    }
    let (hms, frac) = tod.split_once('.')?;
    let mut p = hms.split(':');
    let h: u32 = p.next()?.parse().ok()?;
    let m: u32 = p.next()?.parse().ok()?;
    let sec: u32 = p.next()?.parse().ok()?;
    if p.next().is_some() || frac.len() != 3 {
        return None;
    }
    let ms: u32 = frac.parse().ok()?;
    unix_ns(year, month, day, h, m, sec, ms)
}

/// `1165-V` or `-8-V` or ` -I`: the value, then `-`, then one letter.
pub fn parse_flagged(s: &str) -> Flagged {
    let t = s.trim();
    let Some((value, flag)) = t.rsplit_once('-') else {
        return Flagged {
            value: None,
            flag: None,
        };
    };
    Flagged {
        value: value.trim().parse().ok(),
        flag: flag.trim().bytes().next(),
    }
}

/// `354844N` or `0840035W` (`dd mm ss` or `ddd mm ss`, then the hemisphere) to signed degrees.
pub fn parse_dms(s: &str) -> Option<f64> {
    let t = s.trim();
    let hemi = t.chars().last()?;
    let digits = t.get(..t.len() - 1)?;
    let (d, rest) = match hemi {
        'N' | 'S' => digits.split_at_checked(2)?,
        'E' | 'W' => digits.split_at_checked(3)?,
        _ => return None,
    };
    if rest.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (m, sec) = rest.split_at(2);
    let (deg, min, secs) = (num(d)?, num(m)?, num(sec)?);
    if min >= 60.0 || secs >= 60.0 || deg > 180.0 {
        return None;
    }
    let v = deg + min / 60.0 + secs / 3600.0;
    Some(if matches!(hemi, 'S' | 'W') { -v } else { v })
}

fn report_of(s: &str) -> Report {
    match s.trim() {
        "Reinforced" => Report::Reinforced,
        "Radar Only" => Report::RadarOnly,
        "Beacon Only" => Report::BeaconOnly,
        "Non-radar" => Report::NonRadar,
        _ => Report::Unknown,
    }
}

/// A finite decimal number; anything else (NaN, infinity, text) is `None`.
pub(crate) fn num(s: &str) -> Option<f64> {
    let v: f64 = s.trim().parse().ok()?;
    v.is_finite().then_some(v)
}

/// `0xa2679a` to its number.
fn parse_icao(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix("0x")?;
    u32::from_str_radix(h, 16).ok().filter(|v| *v <= 0xff_ffff)
}

/// Parses one line (without its line end).
pub fn parse_row(line: &str) -> Result<Row<'_>, LineError> {
    let mut f = [""; KEEP];
    let mut n = 0usize;
    for part in line.split('\t') {
        if let Some(slot) = f.get_mut(n) {
            *slot = part;
        }
        n += 1;
    }
    if n < MIN_FIELDS {
        return Err(LineError::TooShort);
    }
    let at = |i: usize| f.get(i).copied().unwrap_or("");
    let time_ns = parse_time(at(col::TIME)).ok_or(LineError::BadTime)?;
    let pt = at(col::PLOT_OR_TRACK).trim();
    let track_no: Option<u32> = pt.parse().ok();
    let kind = if pt == "R" {
        Kind::Plot
    } else if track_no.is_some() && !at(col::TRACK_STATUS).trim().is_empty() {
        Kind::Track
    } else {
        Kind::Other
    };
    Ok(Row {
        time_ns,
        sensor: at(col::SENSOR).trim(),
        kind,
        report: report_of(at(col::REPORT_TYPE)),
        code: parse_flagged(at(col::CODE)),
        mode_c: parse_flagged(at(col::MODE_C)),
        range_nm: num(at(col::RANGE_NM)),
        acp: at(col::ACP).trim().parse().ok(),
        x_nm: num(at(col::X_NM)),
        y_nm: num(at(col::Y_NM)),
        track_no,
        lat_deg: parse_dms(at(col::LAT)),
        lon_deg: parse_dms(at(col::LON)),
        icao: parse_icao(at(col::ICAO)),
        callsign: at(col::CALLSIGN).trim(),
        flight_id: at(col::FLIGHT_ID).trim(),
        established: at(col::TRACK_STATUS).trim() == "Established",
    })
}

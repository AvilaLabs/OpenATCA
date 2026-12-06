//! The header of a STARS plot/playback file, up to `Start Of Data`. Shell (B1).

use crate::row::parse_dms;
use std::io::BufRead;

/// Most header lines read before the data marker must have appeared.
pub const MAX_HEADER_LINES: usize = 400;
/// Longest line read, bytes. A longer line is a format error, not a row to skip.
pub const MAX_LINE_BYTES: usize = 1 << 16;

/// A sensor named in the header with its offset from the reference point, nautical miles.
#[derive(Debug, Clone, PartialEq)]
pub struct Sensor {
    pub name: String,
    pub x_nm: f64,
    pub y_nm: f64,
}

/// What the header gives. Plain data (A1).
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub sensors: Vec<Sensor>,
    pub ref_lat_deg: f64,
    pub ref_lon_deg: f64,
}

/// A malformed header or an unreadable stream.
#[derive(Debug)]
pub enum HeaderError {
    Io(std::io::Error),
    NoData,
    NoReferencePoint,
    NoSensors,
    LineTooLong,
}

impl std::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HeaderError::Io(e) => write!(f, "read error: {e}"),
            HeaderError::NoData => write!(f, "no `Start Of Data` line in the first lines"),
            HeaderError::NoReferencePoint => write!(f, "no `Selected Reference Point` line"),
            HeaderError::NoSensors => write!(f, "no sensor offsets in the header"),
            HeaderError::LineTooLong => write!(f, "a line is longer than {MAX_LINE_BYTES} bytes"),
        }
    }
}

impl std::error::Error for HeaderError {}

/// Reads one line into `buf` without its CR LF; false at the end of the stream.
pub fn read_line<R: BufRead>(r: &mut R, buf: &mut Vec<u8>) -> Result<bool, HeaderError> {
    buf.clear();
    let mut limited = std::io::Read::take(&mut *r, MAX_LINE_BYTES as u64 + 1);
    let n = limited.read_until(b'\n', buf).map_err(HeaderError::Io)?;
    if n == 0 {
        return Ok(false);
    }
    if buf.len() > MAX_LINE_BYTES {
        return Err(HeaderError::LineTooLong);
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(true)
}

/// `QRV:          X: -43.14 nm - Y: 3.50 nm`.
fn sensor_line(line: &str) -> Option<Sensor> {
    let (name, rest) = line.trim().split_once(':')?;
    let rest = rest.trim().strip_prefix("X:")?;
    let (x, rest) = rest.split_once("nm")?;
    let rest = rest.trim().strip_prefix('-')?.trim().strip_prefix("Y:")?;
    let (y, _) = rest.split_once("nm")?;
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    Some(Sensor {
        name: name.to_owned(),
        x_nm: x.trim().parse().ok()?,
        y_nm: y.trim().parse().ok()?,
    })
}

/// `354844N - 0840035W`.
fn reference_point(value: &str) -> Option<(f64, f64)> {
    let (lat, lon) = value.split_once(" - ")?;
    Some((parse_dms(lat)?, parse_dms(lon)?))
}

/// Reads the header and leaves the stream at the first line after `Start Of Data` (and the blank
/// line that follows it, which the caller meets as an empty line).
pub fn read_header<R: BufRead>(r: &mut R) -> Result<Header, HeaderError> {
    let mut buf = Vec::new();
    let mut sensors = Vec::new();
    let mut reference = None;
    for _ in 0..MAX_HEADER_LINES {
        if !read_line(r, &mut buf)? {
            return Err(HeaderError::NoData);
        }
        let line = String::from_utf8_lossy(&buf);
        if line.starts_with("Start Of Data") {
            let (ref_lat_deg, ref_lon_deg) = reference.ok_or(HeaderError::NoReferencePoint)?;
            if sensors.is_empty() {
                return Err(HeaderError::NoSensors);
            }
            return Ok(Header {
                sensors,
                ref_lat_deg,
                ref_lon_deg,
            });
        }
        if let Some(v) = line.strip_prefix("Selected Reference Point:") {
            reference = reference_point(v.trim());
        } else if let Some(s) = sensor_line(&line) {
            sensors.push(s);
        }
    }
    Err(HeaderError::NoData)
}

//! The product: the NOAA MRMS merged reflectivity QC composite, as NCEP's `GRIB2` file of it (one
//! message, one field). Pure: bytes in, a [`Mosaic`] out, no I/O.
//!
//! **Why this product.** A scope's weather is a mosaic of the radar network, not one radar: the
//! AIM (7-1-12) says ARTCCs "display a mosaic of data obtained from multiple NEXRAD sites", and the
//! composite reflectivity (the highest echo in each column) is the field a controller's precipitation
//! levels are read from. MRMS is NOAA's public mosaic of the WSR-88D network (with the Canadian and
//! terminal radars), on a regular 0.01 degree grid over the conterminous US, every two minutes,
//! free on NOAA's open data bucket. One radar's Level III product would be a polar patch that the
//! scope would have to mosaic itself, and it needs a bzip2 decoder besides.
//!
//! **What is read.** Section 1: an observation time, and a production status that is no test. Section 3: template 3.0, a regular
//! latitude/longitude grid scanned west to east and north to south, angles in microdegrees,
//! both increments given, the last point agreeing with the increments. Section 4: template 4.0,
//! discipline 209, category 10, number 0 (the local MRMS code of the QC composite), forecast 0.
//! Section 5: template 5.41 (PNG), reference value an integer, binary scale 0, decimal scale 1,
//! 8 or 16 bits, so a sample `X` is `(R + X) / 10` dBZ. Section 6: no bitmap (indicator 255): the
//! product marks the points it has no value for with two codes of its own, -999.0 and -99.0, and
//! [`Sample`] keeps them apart. Section 7: the PNG ([`crate::png`]). Every value is one of the two
//! codes or a reflectivity from [`MIN_TENTHS`] to [`MAX_TENTHS`]. Everything else is refused by
//! name.

use crate::blocks::{Blocks, Pool};
use crate::error::WxError;
use crate::png::decode_gray;
use crate::{MAX_GRID_POINTS, MAX_MESSAGE_BYTES, MAX_SIDE};
use oa_math::calendar::{days_from_civil, days_in_month};
use oa_zip::{GzipError, GzipReader, InflateLimits};
use std::convert::Infallible;

/// MRMS's code for a point it has no value for: tenths of dBZ, -999.0. In the sample file these
/// points lie outside the radar network's coverage.
pub const NO_COVERAGE_TENTHS: i32 = -9990;
/// MRMS's code for a point inside coverage with no echo: tenths of dBZ, -99.0.
pub const NO_ECHO_TENTHS: i32 = -990;
/// The lowest and the highest reflectivity taken as one, tenths of dBZ. Ours: the product's own
/// description gives a unit and no range. The sample file's go from -28.0 to 56.5; a value outside
/// these bounds is taken for a file that was written or read wrongly.
pub const MIN_TENTHS: i32 = -400;
pub const MAX_TENTHS: i32 = 1000;

/// How far the last point the grid definition gives may be from the one its increments give,
/// microdegrees. Ours: NOAA writes the last point rounded (the sample file's is 1 and 2
/// microdegrees from the exact one); a whole row or column is 10,000, so 10 refuses every grid
/// that is a row out.
pub const LAST_POINT_TOLERANCE: i64 = 10;

/// One point of the mosaic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sample {
    /// The product's code -999.0: no value for this point.
    NoCoverage,
    /// The product's code -99.0: covered, no echo.
    NoEcho,
    /// A reflectivity, tenths of dBZ.
    Dbz(i32),
}

/// The regular latitude/longitude grid, rows north to south, columns west to east. Positions are
/// those of the cell centres, degrees times 10^7; the longitude is in -180 to 180 and the last
/// column does not pass 180.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Grid {
    pub ni: u32,
    pub nj: u32,
    /// Latitude of row 0 and longitude of column 0.
    pub la1_e7: i32,
    pub lo1_e7: i32,
    /// Increments, positive.
    pub di_e7: i32,
    pub dj_e7: i32,
}

impl Grid {
    /// Latitude of the centre of `row`, 1e-7 degree.
    pub fn lat_e7(&self, row: u32) -> i64 {
        i64::from(self.la1_e7) - i64::from(row) * i64::from(self.dj_e7)
    }

    /// Longitude of the centre of `col`, 1e-7 degree.
    pub fn lon_e7(&self, col: u32) -> i64 {
        i64::from(self.lo1_e7) + i64::from(col) * i64::from(self.di_e7)
    }
}

/// What the decode counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Counts {
    pub points: u64,
    pub no_coverage: u64,
    pub no_echo: u64,
    /// Points with a reflectivity, whatever its level.
    pub dbz: u64,
}

/// A decoded mosaic: the grid, the valid time, the counts, the blocks the layer is made from and
/// the samples.
#[derive(Debug, Clone, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Mosaic {
    /// The valid (observation) time, seconds since the Unix epoch.
    pub valid_s: i64,
    pub grid: Grid,
    pub counts: Counts,
    pub(crate) blocks: Blocks,
    pub(crate) r_tenths: i32,
    /// Big-endian samples of `bytes` bytes each, row after row.
    pub(crate) samples: Vec<u8>,
    pub(crate) bytes: u8,
}

impl Mosaic {
    /// The bytes its blocks and its samples hold.
    pub fn owned_bytes(&self) -> usize {
        self.blocks
            .owned_bytes()
            .saturating_add(self.samples.capacity())
    }

    /// Lets the samples go: the layer is made from the blocks and is the same without them. No
    /// point can be read afterwards.
    pub fn drop_samples(&mut self) {
        self.samples = Vec::new();
    }

    /// The point at `col`, `row`; `None` outside the grid, and everywhere once the samples were
    /// let go.
    pub fn sample(&self, col: u32, row: u32) -> Option<Sample> {
        if col >= self.grid.ni || row >= self.grid.nj {
            return None;
        }
        let i = (u64::from(row) * u64::from(self.grid.ni) + u64::from(col)) as usize;
        let b = usize::from(self.bytes);
        let s = self
            .samples
            .get(i.checked_mul(b)?..i.checked_mul(b)?.checked_add(b)?)?;
        let x = s.iter().fold(0i32, |a, &v| (a << 8) | i32::from(v));
        Some(sample_of(self.r_tenths.checked_add(x)?))
    }

    /// The reflectivity at `col`, `row`, tenths of dBZ; `None` for a point with no value (and
    /// outside the grid).
    pub fn tenths(&self, col: u32, row: u32) -> Option<i32> {
        match self.sample(col, row)? {
            Sample::Dbz(t) => Some(t),
            _ => None,
        }
    }
}

fn sample_of(tenths: i32) -> Sample {
    match tenths {
        NO_COVERAGE_TENTHS => Sample::NoCoverage,
        NO_ECHO_TENTHS => Sample::NoEcho,
        t => Sample::Dbz(t),
    }
}

/// A section of the message: its bytes, read by octet number as the specification numbers them.
struct Sect<'a> {
    b: &'a [u8],
    what: &'static str,
}

impl Sect<'_> {
    fn n(&self, octet: usize, len: usize) -> Result<u64, WxError> {
        let at = octet - 1;
        let s = self
            .b
            .get(at..at + len)
            .ok_or(WxError::Truncated(self.what))?;
        Ok(s.iter().fold(0u64, |a, &v| (a << 8) | u64::from(v)))
    }

    fn u8(&self, octet: usize) -> Result<u8, WxError> {
        self.n(octet, 1).map(|v| v as u8)
    }

    fn u16(&self, octet: usize) -> Result<u16, WxError> {
        self.n(octet, 2).map(|v| v as u16)
    }

    fn u32(&self, octet: usize) -> Result<u32, WxError> {
        self.n(octet, 4).map(|v| v as u32)
    }

    /// GRIB sign and magnitude.
    fn sm(&self, octet: usize, len: usize) -> Result<i64, WxError> {
        let v = self.n(octet, len)?;
        let top = 1u64 << (len * 8 - 1);
        let mag = (v & (top - 1)) as i64;
        Ok(if v & top != 0 { -mag } else { mag })
    }
}

/// The message length of `data` at 0, checked as the only message.
fn message_length(data: &[u8]) -> Result<usize, WxError> {
    if data.len() < 16 {
        return Err(WxError::Truncated("indicator section"));
    }
    if data.get(0..4) != Some(b"GRIB".as_slice()) {
        return Err(WxError::NotGrib { offset: 0 });
    }
    let s = Sect {
        b: data,
        what: "indicator section",
    };
    let edition = s.u8(8)?;
    if edition != 2 {
        return Err(WxError::UnsupportedEdition(edition));
    }
    let len = s.n(9, 8)?;
    // 16 (section 0) + 21 (section 1) + 4 (section 8) is the smallest conceivable message.
    if !(41..=MAX_MESSAGE_BYTES).contains(&len) || len != data.len() as u64 {
        return Err(WxError::BadMessageLength(len));
    }
    Ok(data.len())
}

/// Decodes the GRIB2 file of one MRMS composite (the bytes of the `.grib2`, not the `.gz`).
pub fn decode(data: &[u8]) -> Result<Mosaic, WxError> {
    let len = message_length(data)?;
    if data.get(len - 4..) != Some(b"7777".as_slice()) {
        return Err(WxError::BadEndMarker);
    }
    let discipline = Sect {
        b: data,
        what: "indicator section",
    }
    .u8(7)?;
    let body_end = len - 4;
    let mut parts = Parts::default();
    let (mut pos, mut last) = (16usize, 0u8);
    while pos < body_end {
        let head = Sect {
            b: data.get(pos..).unwrap_or(&[]),
            what: "section header",
        };
        let slen = head.u32(1)?;
        let num = head.u8(5)?;
        let end = pos
            .checked_add(slen as usize)
            .filter(|e| slen >= 5 && *e <= body_end)
            .ok_or(WxError::BadSectionLength {
                section: num,
                length: slen,
            })?;
        let sect = data.get(pos..end).ok_or(WxError::Truncated("section"))?;
        let in_order = match num {
            1 => last == 0,
            2 => last == 1,
            3 => last == 1 || last == 2,
            4 => last == 3,
            5 => last == 4,
            6 => last == 5,
            7 => last == 6,
            _ => false,
        };
        if !in_order {
            // A second set of sections is a second field.
            return Err(if last == 7 && (3..=7).contains(&num) {
                WxError::TooManyFields
            } else {
                WxError::SectionOrder { section: num }
            });
        }
        match num {
            1 => parts.time = Some(read_time(sect)?),
            2 => {}
            3 => parts.grid = Some(read_grid(sect)?),
            4 => read_product(sect, discipline)?,
            5 => parts.pack = Some(read_packing(sect)?),
            6 => {
                let ind = Sect {
                    b: sect,
                    what: "bitmap section",
                }
                .u8(6)?;
                if ind != 255 {
                    return Err(WxError::BitmapPresent(ind));
                }
            }
            _ => parts.payload = sect.get(5..),
        }
        last = num;
        pos = end;
    }
    if last != 7 {
        return Err(WxError::MissingSection("data section"));
    }
    parts.finish()
}

#[derive(Default)]
struct Parts<'a> {
    time: Option<i64>,
    grid: Option<(Grid, u64)>,
    pack: Option<Packing>,
    payload: Option<&'a [u8]>,
}

struct Packing {
    ndata: u32,
    r_tenths: i32,
    bits: u8,
}

impl Parts<'_> {
    fn finish(self) -> Result<Mosaic, WxError> {
        let valid_s = self.time.ok_or(WxError::MissingSection("identification"))?;
        let (grid, npts) = self
            .grid
            .ok_or(WxError::MissingSection("grid definition"))?;
        let pack = self
            .pack
            .ok_or(WxError::MissingSection("data representation"))?;
        let payload = self
            .payload
            .ok_or(WxError::MissingSection("data section"))?;
        if u64::from(pack.ndata) != npts {
            return Err(WxError::BadPacking("value count differs from the grid"));
        }
        let samples = decode_gray(payload, grid.ni, grid.nj, pack.bits)?;
        let bytes = pack.bits / 8;
        let (counts, blocks) = read_points(&samples, usize::from(bytes), pack.r_tenths, &grid)?;
        Ok(Mosaic {
            valid_s,
            grid,
            counts,
            blocks,
            r_tenths: pack.r_tenths,
            samples,
            bytes,
        })
    }
}

/// Counts the points and makes the blocks of them. Refused when a value is neither a code nor a
/// reflectivity there can be.
fn read_points(
    samples: &[u8],
    bytes: usize,
    r_tenths: i32,
    grid: &Grid,
) -> Result<(Counts, Blocks), WxError> {
    let mut c = Counts {
        points: u64::from(grid.ni) * u64::from(grid.nj),
        ..Counts::default()
    };
    let mut pool = Pool::new(grid.ni, grid.nj);
    let mut bad = 0u64;
    for s in samples.chunks_exact(bytes) {
        let x = s.iter().fold(0i32, |a, &v| (a << 8) | i32::from(v));
        let sample = sample_of(r_tenths.saturating_add(x));
        match sample {
            Sample::NoCoverage => c.no_coverage += 1,
            Sample::NoEcho => c.no_echo += 1,
            Sample::Dbz(t) if !(MIN_TENTHS..=MAX_TENTHS).contains(&t) => bad += 1,
            Sample::Dbz(_) => c.dbz += 1,
        }
        pool.push(sample);
    }
    if bad > 0 {
        return Err(WxError::BadValues { count: bad });
    }
    Ok((c, pool.finish()))
}

/// The codes of WMO Code Table 1.3 (production status) that name a test: of the operational
/// products, and of the projects that have a test code of their own.
const TEST_STATUS: [u8; 6] = [1, 5, 7, 9, 11, 13];

/// Section 1: the observation time, seconds since the epoch, of a file that is no test.
fn read_time(sect: &[u8]) -> Result<i64, WxError> {
    let s = Sect {
        b: sect,
        what: "identification",
    };
    if s.u8(12)? != 3 {
        return Err(WxError::BadTime(
            "the reference time is not an observation time",
        ));
    }
    let status = s.u8(20)?;
    if TEST_STATUS.contains(&status) {
        return Err(WxError::TestProduct(status));
    }
    let year = i64::from(s.u16(13)?);
    let (month, day) = (i64::from(s.u8(15)?), i64::from(s.u8(16)?));
    let (hour, min, sec) = (
        i64::from(s.u8(17)?),
        i64::from(s.u8(18)?),
        i64::from(s.u8(19)?),
    );
    if !(2000..=2099).contains(&year) {
        return Err(WxError::BadTime("year outside 2000 to 2099"));
    }
    if days_in_month(year, month).is_none_or(|m| day < 1 || day > m) {
        return Err(WxError::BadTime("impossible date"));
    }
    if hour > 23 || min > 59 || sec > 59 {
        return Err(WxError::BadTime("impossible time of day"));
    }
    let days = days_from_civil(year, month, day).ok_or(WxError::BadTime("impossible date"))?;
    Ok(days * 86_400 + hour * 3_600 + min * 60 + sec)
}

/// Section 3: template 3.0 and the checks of the module comment. Returns the grid and the point
/// count the section declares.
fn read_grid(sect: &[u8]) -> Result<(Grid, u64), WxError> {
    let s = Sect {
        b: sect,
        what: "grid definition",
    };
    if s.u8(6)? != 0 {
        return Err(WxError::BadGrid("grid source is not a template"));
    }
    let npts = u64::from(s.u32(7)?);
    if s.u8(11)? != 0 {
        return Err(WxError::BadGrid("optional point list not supported"));
    }
    let template = s.u16(13)?;
    if template != 0 {
        return Err(WxError::UnsupportedGridTemplate(template));
    }
    if sect.len() != 72 {
        return Err(WxError::BadSectionLength {
            section: 3,
            length: sect.len() as u32,
        });
    }
    // The angles are the same on every earth shape; only the codes of table 3.2 are accepted.
    if s.u8(15)? > 9 {
        return Err(WxError::BadGrid("earth shape code is not in table 3.2"));
    }
    let (ni, nj) = (s.u32(31)?, s.u32(35)?);
    if ni == 0 || nj == 0 || ni > MAX_SIDE || nj > MAX_SIDE {
        return Err(WxError::GridPoints(
            u64::from(ni).saturating_mul(u64::from(nj)),
        ));
    }
    let points = u64::from(ni) * u64::from(nj);
    if points > MAX_GRID_POINTS || points != npts {
        return Err(WxError::GridPoints(points));
    }
    let (basic, subdiv) = (s.u32(39)?, s.u32(43)?);
    if !(basic == 0 || (basic == 1 && subdiv == 1_000_000)) {
        return Err(WxError::BadGrid("angle unit is not a microdegree"));
    }
    let (la1, lo1) = (s.sm(47, 4)?, s.sm(51, 4)?);
    if s.u8(55)? & 0x30 != 0x30 {
        return Err(WxError::BadGrid("increments are not both given"));
    }
    let (la2, lo2) = (s.sm(56, 4)?, s.sm(60, 4)?);
    let (di, dj) = (s.u32(64)?, s.u32(68)?);
    let scan = s.u8(72)?;
    if scan != 0 {
        return Err(WxError::UnsupportedScanMode(scan));
    }
    grid_of(
        ni,
        nj,
        (la1, lo1),
        (la2, lo2),
        (i64::from(di), i64::from(dj)),
    )
}

/// The grid of the microdegree values of section 3, checked.
fn grid_of(
    ni: u32,
    nj: u32,
    first: (i64, i64),
    last: (i64, i64),
    steps: (i64, i64),
) -> Result<(Grid, u64), WxError> {
    const DEG: i64 = 1_000_000;
    let (la1, lo1) = first;
    let (di, dj) = steps;
    if di <= 0 || dj <= 0 {
        return Err(WxError::BadGrid("an increment is not positive"));
    }
    let lo1 = if lo1 > 180 * DEG {
        lo1 - 360 * DEG
    } else {
        lo1
    };
    let lo_last = lo1 + (i64::from(ni) - 1) * di;
    let la_last = la1 - (i64::from(nj) - 1) * dj;
    if la1.abs() > 90 * DEG || la_last.abs() > 90 * DEG {
        return Err(WxError::BadGrid("latitude beyond a pole"));
    }
    if lo1 < -180 * DEG || lo_last > 180 * DEG {
        return Err(WxError::BadGrid("the grid crosses the antimeridian"));
    }
    let off_lat = (last.0 - la_last).abs();
    let off_lon = (last.1 - lo_last + 180 * DEG).rem_euclid(360 * DEG) - 180 * DEG;
    if off_lat > LAST_POINT_TOLERANCE || off_lon.abs() > LAST_POINT_TOLERANCE {
        return Err(WxError::BadGrid(
            "the last point disagrees with the increments",
        ));
    }
    let e7 = |v: i64| i32::try_from(v * 10).map_err(|_| WxError::BadGrid("angle overflows"));
    let grid = Grid {
        ni,
        nj,
        la1_e7: e7(la1)?,
        lo1_e7: e7(lo1)?,
        di_e7: e7(di)?,
        dj_e7: e7(dj)?,
    };
    Ok((grid, u64::from(ni) * u64::from(nj)))
}

/// Section 4: template 4.0 and the product's three numbers.
fn read_product(sect: &[u8], discipline: u8) -> Result<(), WxError> {
    let s = Sect {
        b: sect,
        what: "product definition",
    };
    if s.u16(6)? != 0 {
        return Err(WxError::BadProduct("coordinate values after the template"));
    }
    let template = s.u16(8)?;
    if template != 0 {
        return Err(WxError::UnsupportedProductTemplate(template));
    }
    let (category, number) = (s.u8(10)?, s.u8(11)?);
    if (discipline, category, number) != (209, 10, 0) {
        return Err(WxError::UnsupportedProduct {
            discipline,
            category,
            number,
        });
    }
    if s.u32(19)? != 0 {
        return Err(WxError::BadProduct("forecast time is not 0"));
    }
    Ok(())
}

/// Section 5: template 5.41 with `E` 0 and `D` 1.
fn read_packing(sect: &[u8]) -> Result<Packing, WxError> {
    let s = Sect {
        b: sect,
        what: "data representation",
    };
    let template = s.u16(10)?;
    if template != 41 {
        return Err(WxError::UnsupportedPacking(template));
    }
    if sect.len() != 21 {
        return Err(WxError::BadSectionLength {
            section: 5,
            length: sect.len() as u32,
        });
    }
    let r = f32::from_bits(s.u32(12)?);
    if !r.is_finite() || r.fract() != 0.0 || r.abs() > 1.0e6 {
        return Err(WxError::BadPacking(
            "reference value is not a whole number within range",
        ));
    }
    if s.sm(16, 2)? != 0 || s.sm(18, 2)? != 1 {
        return Err(WxError::BadPacking("scales are not binary 0 and decimal 1"));
    }
    let bits = s.u8(20)?;
    if bits != 8 && bits != 16 {
        return Err(WxError::BadPacking("bits per value is neither 8 nor 16"));
    }
    Ok(Packing {
        ndata: s.u32(6)?,
        r_tenths: r as i32,
        bits,
    })
}

/// Reads the single member of a gzip file of at most [`MAX_MESSAGE_BYTES`] bytes.
pub fn gunzip(gz: &[u8]) -> Result<Vec<u8>, WxError> {
    let limits = InflateLimits {
        max_output: MAX_MESSAGE_BYTES,
        max_ratio: 8,
        ratio_exempt_bytes: 1 << 20,
    };
    let mut out: Vec<u8> = Vec::new();
    let mut reader = GzipReader::new(limits);
    let mut sink = |b: &[u8]| -> Result<(), Infallible> {
        out.extend_from_slice(b);
        Ok(())
    };
    reader.push(gz, &mut sink).map_err(|e| {
        WxError::Gzip(match e {
            GzipError::BadMagic => "not a gzip file",
            GzipError::UnsupportedMethod(_) => "method is not deflate",
            GzipError::ReservedFlags(_) => "reserved flags",
            GzipError::HeaderFieldTooLong => "header field too long",
            GzipError::HeaderCrc { .. } => "header CRC",
            GzipError::Data(_) => "data is invalid or over the size limit",
            GzipError::CrcMismatch { .. } => "CRC-32 of the data",
            GzipError::SizeMismatch { .. } => "size of the data",
            GzipError::Failed | GzipError::Sink(_) => "reader failed",
        })
    })?;
    let summary = reader.finish();
    if summary.truncated.is_some() {
        return Err(WxError::Gzip("file ends inside the member"));
    }
    if summary.members != 1 {
        return Err(WxError::Gzip("not exactly one member"));
    }
    Ok(out)
}

/// Decodes the `.grib2.gz` file as NOAA publishes it.
pub fn decode_gz(gz: &[u8]) -> Result<Mosaic, WxError> {
    decode(&gunzip(gz)?)
}

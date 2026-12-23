//! A test encoder for the product: a GRIB2 message with a PNG-packed field in the profile the
//! decoder reads, written from a function of the grid. It uses stored deflate blocks, so the
//! bytes are plain and a test can say what it means; the real sample covers the compressed
//! streams. Not part of the product.

use crate::png::adler32;
use oa_zip::crc32;

/// What a message holds, apart from its values.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived
pub struct Spec {
    pub ni: u32,
    pub nj: u32,
    /// Microdegrees; the longitude as NOAA writes it, 0 to 360 east.
    pub la1: i64,
    pub lo1: i64,
    pub di: i64,
    pub dj: i64,
    /// Year, month, day, hour, minute, second of the observation.
    pub time: (u16, u8, u8, u8, u8, u8),
    pub depth: u8,
    pub r_tenths: i32,
    /// The filter type of each row, cycled; `[0]` for none.
    pub filters: Vec<u8>,
}

impl Spec {
    /// A small grid over Kansas: `ni` by `nj` points of 0.01 degree from 40 N, 100 W, valid at
    /// 2026-12-20 23:58:42Z, 16 bits, `R` -9990, every filter in turn.
    pub fn small(ni: u32, nj: u32) -> Spec {
        Spec {
            ni,
            nj,
            la1: 40_000_000,
            lo1: 260_000_000,
            di: 10_000,
            dj: 10_000,
            time: (2026, 12, 20, 23, 58, 42),
            depth: 16,
            r_tenths: -9990,
            filters: vec![0, 1, 2, 3, 4],
        }
    }
}

/// The valid time of [`Spec::small`], seconds since the epoch.
pub const SMALL_VALID_S: i64 = 1_797_811_122;

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(bytes);
}

/// Sign and magnitude, four bytes.
fn sm4(v: i64) -> [u8; 4] {
    let mag = v.unsigned_abs() as u32;
    (if v < 0 { mag | 0x8000_0000 } else { mag }).to_be_bytes()
}

/// The sample of a point: `tenths` as `X`, or 0 (the product's -999.0) for `None`.
fn sample(spec: &Spec, v: Option<i32>) -> u16 {
    match v {
        None => 0,
        Some(t) => u16::try_from(t - spec.r_tenths).unwrap_or(u16::MAX),
    }
}

/// A whole message. `tenths(col, row)` is the reflectivity of a point in tenths of dBZ, or `None`
/// for the product's -999.0.
pub fn message(spec: &Spec, tenths: &dyn Fn(u32, u32) -> Option<i32>) -> Vec<u8> {
    let mut samples = Vec::new();
    for row in 0..spec.nj {
        for col in 0..spec.ni {
            samples.push(sample(spec, tenths(col, row)));
        }
    }
    let filters = spec.filters.clone();
    let image = png(spec.ni, spec.nj, spec.depth, &samples, &|r| {
        filters
            .get(r as usize % filters.len().max(1))
            .copied()
            .unwrap_or(0)
    });
    let mut body: Vec<u8> = Vec::new();
    // Section 1.
    put(&mut body, &21u32.to_be_bytes());
    put(&mut body, &[1, 0, 161, 0, 0, 255, 1, 3]);
    put(&mut body, &spec.time.0.to_be_bytes());
    put(
        &mut body,
        &[
            spec.time.1,
            spec.time.2,
            spec.time.3,
            spec.time.4,
            spec.time.5,
            2,
            7,
        ],
    );
    // Section 3, template 3.0.
    put(&mut body, &72u32.to_be_bytes());
    put(&mut body, &[3, 0]);
    put(&mut body, &(spec.ni * spec.nj).to_be_bytes());
    put(&mut body, &[0, 0, 0, 0, 2]);
    for _ in 0..3 {
        put(&mut body, &[1, 0, 0x61, 0x28, 0xee]);
    }
    put(&mut body, &spec.ni.to_be_bytes());
    put(&mut body, &spec.nj.to_be_bytes());
    put(&mut body, &1u32.to_be_bytes());
    put(&mut body, &1_000_000u32.to_be_bytes());
    put(&mut body, &sm4(spec.la1));
    put(&mut body, &sm4(spec.lo1));
    put(&mut body, &[0x30]);
    put(
        &mut body,
        &sm4(spec.la1 - (i64::from(spec.nj) - 1) * spec.dj),
    );
    put(
        &mut body,
        &sm4(spec.lo1 + (i64::from(spec.ni) - 1) * spec.di),
    );
    put(&mut body, &(spec.di as u32).to_be_bytes());
    put(&mut body, &(spec.dj as u32).to_be_bytes());
    put(&mut body, &[0]);
    // Section 4, template 4.0: 209-10-0.
    put(&mut body, &34u32.to_be_bytes());
    put(&mut body, &[4, 0, 0, 0, 0, 10, 0, 8, 0, 0x61, 0, 0, 0, 0]);
    put(&mut body, &0u32.to_be_bytes());
    put(&mut body, &[102, 0, 0, 0, 1, 0xf4, 255, 1, 0, 0, 0, 0]);
    // Section 5, template 5.41.
    put(&mut body, &21u32.to_be_bytes());
    put(&mut body, &[5]);
    put(&mut body, &(spec.ni * spec.nj).to_be_bytes());
    put(&mut body, &[0, 41]);
    put(&mut body, &(spec.r_tenths as f32).to_bits().to_be_bytes());
    put(&mut body, &[0, 0, 0, 1, spec.depth, 0]);
    // Section 6: no bitmap.
    put(&mut body, &6u32.to_be_bytes());
    put(&mut body, &[6, 255]);
    // Section 7.
    put(&mut body, &(5 + image.len() as u32).to_be_bytes());
    put(&mut body, &[7]);
    put(&mut body, &image);
    let total = 16 + body.len() + 4;
    let mut out = Vec::with_capacity(total);
    put(&mut out, b"GRIB");
    put(&mut out, &[0, 0, 209, 2]);
    put(&mut out, &(total as u64).to_be_bytes());
    put(&mut out, &body);
    put(&mut out, b"7777");
    out
}

/// Appends one PNG chunk with its CRC-32.
pub fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], body: &[u8]) {
    put(out, &(body.len() as u32).to_be_bytes());
    let start = out.len();
    put(out, ty);
    put(out, body);
    let crc = crc32(out.get(start..).unwrap_or(&[]));
    put(out, &crc.to_be_bytes());
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// The filtered scanlines of `samples` (`width * height`, each `depth` bits), the filter of a row
/// from `filter(row)`.
pub fn scanlines(
    width: u32,
    height: u32,
    depth: u8,
    samples: &[u16],
    filter: &dyn Fn(u32) -> u8,
) -> Vec<u8> {
    let bps = usize::from(depth / 8);
    let mut raw_rows: Vec<Vec<u8>> = Vec::new();
    for row in 0..height as usize {
        let mut line = Vec::new();
        for col in 0..width as usize {
            let v = samples
                .get(row * width as usize + col)
                .copied()
                .unwrap_or(0);
            if bps == 2 {
                put(&mut line, &v.to_be_bytes());
            } else {
                line.push(v as u8);
            }
        }
        raw_rows.push(line);
    }
    let mut out = Vec::new();
    let zero = vec![0u8; raw_rows.first().map_or(0, Vec::len)];
    for (r, line) in raw_rows.iter().enumerate() {
        let above = if r == 0 {
            &zero
        } else {
            raw_rows.get(r - 1).unwrap_or(&zero)
        };
        let ft = filter(r as u32);
        out.push(ft);
        for (i, &x) in line.iter().enumerate() {
            let a = if i >= bps {
                line.get(i - bps).copied().unwrap_or(0)
            } else {
                0
            };
            let b = above.get(i).copied().unwrap_or(0);
            let c = if i >= bps {
                above.get(i - bps).copied().unwrap_or(0)
            } else {
                0
            };
            let pred = match ft {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                _ => paeth(a, b, c),
            };
            out.push(x.wrapping_sub(pred));
        }
    }
    out
}

/// The zlib stream of `data` in stored blocks.
pub fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut blocks = data.chunks(65_535).peekable();
    if blocks.peek().is_none() {
        put(&mut out, &[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(b) = blocks.next() {
        out.push(u8::from(blocks.peek().is_none()));
        put(&mut out, &(b.len() as u16).to_le_bytes());
        put(&mut out, &(!(b.len() as u16)).to_le_bytes());
        put(&mut out, b);
    }
    put(&mut out, &adler32(data).to_be_bytes());
    out
}

/// A greyscale PNG of `samples`, its image data in IDAT chunks of 8,192 bytes.
pub fn png(
    width: u32,
    height: u32,
    depth: u8,
    samples: &[u16],
    filter: &dyn Fn(u32) -> u8,
) -> Vec<u8> {
    let z = zlib_stored(&scanlines(width, height, depth, samples, filter));
    png_from_zlib(width, height, depth, &z)
}

/// A greyscale PNG whose image data is `zlib`.
pub fn png_from_zlib(width: u32, height: u32, depth: u8, zlib: &[u8]) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    put(&mut ihdr, &width.to_be_bytes());
    put(&mut ihdr, &height.to_be_bytes());
    put(&mut ihdr, &[depth, 0, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    for part in zlib.chunks(8192) {
        chunk(&mut out, b"IDAT", part);
    }
    chunk(&mut out, b"IEND", &[]);
    out
}

/// A gzip file of `data`, as NOAA publishes a message, in stored blocks.
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    let mut blocks = data.chunks(65_535).peekable();
    if blocks.peek().is_none() {
        put(&mut out, &[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(b) = blocks.next() {
        out.push(u8::from(blocks.peek().is_none()));
        put(&mut out, &(b.len() as u16).to_le_bytes());
        put(&mut out, &(!(b.len() as u16)).to_le_bytes());
        put(&mut out, b);
    }
    put(&mut out, &crc32(data).to_le_bytes());
    put(&mut out, &(data.len() as u32).to_le_bytes());
    out
}

//! The PNG of data representation template 5.41, in the one profile the product uses: greyscale,
//! 8 or 16 bits a sample, one image, no interlacing, the size and depth the grid and section 5
//! declare. Pure: bytes in, packed samples out, no I/O.
//!
//! Every chunk's CRC-32 is checked, the zlib header and the Adler-32 trailer are checked, the
//! inflated size must be exactly the image's (a stream that is shorter or longer is refused, and
//! the inflater stops at that size), and each row's filter byte must be 0 to 4. A critical chunk
//! this profile does not use (a palette, say) is refused; an ancillary one is skipped after its
//! CRC is checked.

use crate::error::WxError;
use oa_zip::{crc32, InflateLimits, Inflater, StreamError};
use std::convert::Infallible;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Limit: chunks read from one image. A real MRMS image has one IHDR, about 260 IDATs of 8 KiB
/// and one IEND; the count stops a payload of empty chunks from costing more than the bytes.
pub const MAX_CHUNKS: usize = 65_536;

fn be32(data: &[u8], at: usize) -> Option<u32> {
    let b = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(b.try_into().ok()?))
}

/// Adler-32 of `data` (RFC 1950).
pub fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 bytes is the most that cannot overflow `b` before the reduction.
    for block in data.chunks(5552) {
        for &x in block {
            a += u32::from(x);
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
}

/// The samples of the image, packed row after row, each sample big-endian in `depth / 8` bytes,
/// with the filter bytes removed. `width`, `height` and `depth` (8 or 16) are what the caller
/// expects; the image must say the same.
pub fn decode_gray(png: &[u8], width: u32, height: u32, depth: u8) -> Result<Vec<u8>, WxError> {
    if depth != 8 && depth != 16 {
        return Err(WxError::BadPng("bit depth is neither 8 nor 16"));
    }
    if png.get(..8) != Some(SIGNATURE.as_slice()) {
        return Err(WxError::BadPng("no PNG signature"));
    }
    let (idat, ihdr_seen) = chunks(png, width, height, depth)?;
    if !ihdr_seen {
        return Err(WxError::BadPng("no IHDR"));
    }
    let bps = usize::from(depth / 8);
    let row = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(bps))
        .ok_or(WxError::BadPng("row size overflows"))?;
    let stride = row
        .checked_add(1)
        .ok_or(WxError::BadPng("row size overflows"))?;
    let total = usize::try_from(height)
        .ok()
        .and_then(|h| h.checked_mul(stride))
        .ok_or(WxError::BadPng("image size overflows"))?;
    let mut data = inflate_zlib(&idat, total)?;
    unfilter(&mut data, row, bps)?;
    compact(&mut data, row);
    Ok(data)
}

/// Walks the chunks, checking each CRC, and returns the IDAT data joined and whether IHDR agreed
/// with the expected image.
fn chunks(png: &[u8], width: u32, height: u32, depth: u8) -> Result<(Vec<u8>, bool), WxError> {
    let mut pos = 8usize;
    let mut idat: Vec<u8> = Vec::new();
    let (mut ihdr, mut idat_state, mut iend) = (false, 0u8, false);
    for count in 0.. {
        if pos == png.len() {
            break;
        }
        if count >= MAX_CHUNKS {
            return Err(WxError::BadPng("too many chunks"));
        }
        if iend {
            return Err(WxError::BadPng("data after IEND"));
        }
        let len = be32(png, pos).ok_or(WxError::Truncated("PNG chunk header"))?;
        let len = usize::try_from(len).map_err(|_| WxError::BadPng("chunk length"))?;
        let ty: [u8; 4] = png
            .get(pos + 4..pos + 8)
            .and_then(|b| b.try_into().ok())
            .ok_or(WxError::Truncated("PNG chunk header"))?;
        let body_end = (pos + 8)
            .checked_add(len)
            .ok_or(WxError::BadPng("chunk length"))?;
        let body = png
            .get(pos + 8..body_end)
            .ok_or(WxError::Truncated("PNG chunk"))?;
        let crc = be32(png, body_end).ok_or(WxError::Truncated("PNG chunk"))?;
        let typed = png
            .get(pos + 4..body_end)
            .ok_or(WxError::Truncated("PNG chunk"))?;
        if crc32(typed) != crc {
            return Err(WxError::PngCrc { chunk: ty });
        }
        pos = body_end + 4;
        if count == 0 && &ty != b"IHDR" {
            return Err(WxError::BadPng("the first chunk is not IHDR"));
        }
        match &ty {
            b"IHDR" => {
                if ihdr {
                    return Err(WxError::BadPng("two IHDR chunks"));
                }
                check_header(body, width, height, depth)?;
                ihdr = true;
            }
            b"IDAT" => {
                // Consecutive: 0 none yet, 1 in the run, 2 the run has ended.
                if idat_state == 2 {
                    return Err(WxError::BadPng("IDAT chunks are not consecutive"));
                }
                idat_state = 1;
                idat.extend_from_slice(body);
            }
            b"IEND" => {
                if !body.is_empty() {
                    return Err(WxError::BadPng("IEND carries data"));
                }
                iend = true;
            }
            _ => {
                if ty[0] & 0x20 == 0 {
                    return Err(WxError::BadPng("a critical chunk the profile does not use"));
                }
            }
        }
        if &ty != b"IDAT" && idat_state == 1 {
            idat_state = 2;
        }
    }
    if idat.is_empty() {
        return Err(WxError::BadPng("no image data"));
    }
    if !iend {
        return Err(WxError::BadPng("no IEND"));
    }
    Ok((idat, ihdr))
}

fn check_header(body: &[u8], width: u32, height: u32, depth: u8) -> Result<(), WxError> {
    if body.len() != 13 {
        return Err(WxError::BadPng("IHDR is not 13 bytes"));
    }
    if be32(body, 0) != Some(width) || be32(body, 4) != Some(height) {
        return Err(WxError::BadPng("image size is not the grid's"));
    }
    if body.get(8) != Some(&depth) {
        return Err(WxError::BadPng("bit depth is not the packing's"));
    }
    if body.get(9) != Some(&0) {
        return Err(WxError::BadPng("colour type is not greyscale"));
    }
    if body.get(10) != Some(&0) || body.get(11) != Some(&0) {
        return Err(WxError::BadPng("compression or filter method is not 0"));
    }
    if body.get(12) != Some(&0) {
        return Err(WxError::BadPng("interlaced"));
    }
    Ok(())
}

/// The zlib stream of `idat`, inflated to exactly `total` bytes.
fn inflate_zlib(idat: &[u8], total: usize) -> Result<Vec<u8>, WxError> {
    let (cmf, flg) = match (idat.first(), idat.get(1)) {
        (Some(&c), Some(&f)) => (c, f),
        _ => return Err(WxError::Truncated("zlib header")),
    };
    if cmf & 0x0F != 8 || cmf >> 4 > 7 {
        return Err(WxError::BadPng("zlib method or window"));
    }
    if (u16::from(cmf) << 8 | u16::from(flg)) % 31 != 0 {
        return Err(WxError::BadPng("zlib header check"));
    }
    if flg & 0x20 != 0 {
        return Err(WxError::BadPng("zlib preset dictionary"));
    }
    let body = idat.get(2..).ok_or(WxError::Truncated("zlib stream"))?;
    let mut out: Vec<u8> = Vec::with_capacity(total);
    let mut inf = Inflater::new(InflateLimits::output_only(total as u64));
    let mut sink = |b: &[u8]| -> Result<(), Infallible> {
        out.extend_from_slice(b);
        Ok(())
    };
    let used = match inf.push(body, &mut sink) {
        Ok(c) if c.finished => c.input,
        Ok(_) => return Err(WxError::Truncated("deflate stream")),
        Err(StreamError::Inflate(e)) => return Err(WxError::Inflate(e)),
        Err(StreamError::Sink(never)) => match never {},
    };
    if out.len() != total {
        return Err(WxError::BadPng("image data is shorter than the image"));
    }
    let trailer = body.get(used..).ok_or(WxError::Truncated("zlib trailer"))?;
    match trailer.len() {
        0..=3 => return Err(WxError::Truncated("zlib trailer")),
        4 => {}
        _ => return Err(WxError::BadPng("data after the zlib stream")),
    }
    if be32(trailer, 0) != Some(adler32(&out)) {
        return Err(WxError::BadPng("Adler-32 of the image data"));
    }
    Ok(out)
}

/// Undoes the row filters in place. `data` is rows of one filter byte then `row` bytes; the
/// filtered row is replaced by its raw bytes, so the row above is always raw.
fn unfilter(data: &mut [u8], row: usize, bps: usize) -> Result<(), WxError> {
    let stride = row + 1;
    let mut above: Vec<u8> = vec![0; row];
    for line in data.chunks_exact_mut(stride) {
        let (ft, px) = line.split_first_mut().ok_or(WxError::BadPng("empty row"))?;
        match *ft {
            0 => {}
            1 => {
                for i in bps..row {
                    let left = px.get(i - bps).copied().unwrap_or(0);
                    if let Some(x) = px.get_mut(i) {
                        *x = x.wrapping_add(left);
                    }
                }
            }
            2 => {
                for (x, up) in px.iter_mut().zip(&above) {
                    *x = x.wrapping_add(*up);
                }
            }
            3 => {
                for i in 0..row {
                    let left = if i >= bps {
                        px.get(i - bps).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    let up = above.get(i).copied().unwrap_or(0);
                    let avg = ((u16::from(left) + u16::from(up)) / 2) as u8;
                    if let Some(x) = px.get_mut(i) {
                        *x = x.wrapping_add(avg);
                    }
                }
            }
            4 => {
                for i in 0..row {
                    let (a, c) = if i >= bps {
                        (
                            px.get(i - bps).copied().unwrap_or(0),
                            above.get(i - bps).copied().unwrap_or(0),
                        )
                    } else {
                        (0, 0)
                    };
                    let b = above.get(i).copied().unwrap_or(0);
                    if let Some(x) = px.get_mut(i) {
                        *x = x.wrapping_add(paeth(a, b, c));
                    }
                }
            }
            _ => return Err(WxError::BadPng("filter type is not 0 to 4")),
        }
        above.copy_from_slice(px);
    }
    Ok(())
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

/// Drops the filter byte of every row, in place. Row 0 first: each later row's source lies above
/// its destination and past every row not yet moved.
fn compact(data: &mut Vec<u8>, row: usize) {
    let stride = row + 1;
    let rows = data.len() / stride;
    if row == 0 || rows == 0 {
        data.clear();
        return;
    }
    data.copy_within(1..stride, 0);
    for r in 1..rows {
        data.copy_within(r * stride + 1..(r + 1) * stride, r * row);
    }
    data.truncate(rows * row);
}

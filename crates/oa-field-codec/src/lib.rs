#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! Fixed-width little-endian fields: [`Enc`] appends them, [`Dec`] reads them back without
//! indexing and refuses what does not fit ([`CodecError`]). The input log's records, the
//! tracker's state and the state of the alert nets are written with these.

#[cfg(not(any(
    target_pointer_width = "64",
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
)))]
compile_error!("core supports native 64-bit targets and wasm32-unknown-unknown only");

extern crate alloc;

use alloc::{format, string::String, vec::Vec};

/// Why a record body did not decode.
// A7.2: cold enum, size guard waived; one per refused record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    Truncated,
    TrailingBytes,
    UnknownTag(&'static str, u8),
    /// A tag an older log used for a record this build no longer reads: refused by name, never read
    /// as another record.
    RetiredTag(&'static str, u8),
    BadValue(&'static str),
}

impl CodecError {
    pub fn text(self) -> String {
        match self {
            Self::Truncated => "record body ends inside a field".into(),
            Self::TrailingBytes => "record body has bytes after its last field".into(),
            Self::UnknownTag(what, tag) => format!("unknown {what} tag {tag}"),
            Self::RetiredTag(what, tag) => format!(
                "{what} tag {tag} is retired: an older log's immediate RELIEF record, which this build does not replay"
            ),
            Self::BadValue(what) => format!("invalid {what}"),
        }
    }
}

/// Appends fixed-width little-endian fields.
pub struct Enc {
    pub bytes: Vec<u8>,
}

impl Enc {
    pub fn new() -> Self {
        Self { bytes: Vec::new() }
    }
    pub fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }
    pub fn bool(&mut self, value: bool) {
        self.bytes.push(u8::from(value));
    }
    pub fn u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&u16::to_le_bytes(value));
    }
    pub fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&u32::to_le_bytes(value));
    }
    pub fn i32(&mut self, value: i32) {
        self.bytes.extend_from_slice(&i32::to_le_bytes(value));
    }
    pub fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&u64::to_le_bytes(value));
    }
    pub fn i64(&mut self, value: i64) {
        self.bytes.extend_from_slice(&i64::to_le_bytes(value));
    }
    pub fn u128(&mut self, value: u128) {
        self.bytes.extend_from_slice(&u128::to_le_bytes(value));
    }
    /// The bits of the value, so that a negative zero comes back as written. A NaN is written as
    /// the one NaN core code writes (its sign and payload differ between machines).
    pub fn f32(&mut self, value: f32) {
        self.u32(oa_math::canon_nan_f32(value).to_bits());
    }
    /// As [`Enc::f32`].
    pub fn f64(&mut self, value: f64) {
        self.u64(oa_math::canon_nan(value).to_bits());
    }
    /// A count or an index, as eight bytes.
    pub fn usize(&mut self, value: usize) {
        self.u64(u64::try_from(value).unwrap_or(u64::MAX));
    }
    pub fn raw(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }
    pub fn opt_i32(&mut self, value: Option<i32>) {
        self.bool(value.is_some());
        self.i32(value.unwrap_or(0));
    }
}

impl Default for Enc {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads fixed-width little-endian fields without indexing.
pub struct Dec<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Dec<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    /// Bytes not yet read.
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }
    pub fn finish(&self) -> Result<(), CodecError> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(CodecError::TrailingBytes)
        }
    }
    fn take(&mut self, count: usize) -> Result<&'a [u8], CodecError> {
        let end = self.pos.checked_add(count).ok_or(CodecError::Truncated)?;
        let slice = self.buf.get(self.pos..end).ok_or(CodecError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }
    pub fn arr<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        self.take(N)?.try_into().map_err(|_| CodecError::Truncated)
    }
    pub fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(u8::from_le_bytes(self.arr()?))
    }
    pub fn bool(&mut self) -> Result<bool, CodecError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            tag => Err(CodecError::UnknownTag("bool", tag)),
        }
    }
    pub fn u16(&mut self) -> Result<u16, CodecError> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    pub fn u32(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    pub fn i32(&mut self) -> Result<i32, CodecError> {
        Ok(i32::from_le_bytes(self.arr()?))
    }
    pub fn u64(&mut self) -> Result<u64, CodecError> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
    pub fn i64(&mut self) -> Result<i64, CodecError> {
        Ok(i64::from_le_bytes(self.arr()?))
    }
    pub fn u128(&mut self) -> Result<u128, CodecError> {
        Ok(u128::from_le_bytes(self.arr()?))
    }
    pub fn f32(&mut self) -> Result<f32, CodecError> {
        Ok(f32::from_bits(self.u32()?))
    }
    pub fn f64(&mut self) -> Result<f64, CodecError> {
        Ok(f64::from_bits(self.u64()?))
    }
    pub fn usize(&mut self) -> Result<usize, CodecError> {
        usize::try_from(self.u64()?).map_err(|_| CodecError::BadValue("count"))
    }
    /// `N` values in a row, here and in the next six; the count is not written.
    pub fn bools<const N: usize>(&mut self) -> Result<[bool; N], CodecError> {
        let mut values = [false; N];
        for value in &mut values {
            *value = self.bool()?;
        }
        Ok(values)
    }
    pub fn u16s<const N: usize>(&mut self) -> Result<[u16; N], CodecError> {
        let mut values = [0; N];
        for value in &mut values {
            *value = self.u16()?;
        }
        Ok(values)
    }
    pub fn u32s<const N: usize>(&mut self) -> Result<[u32; N], CodecError> {
        let mut values = [0; N];
        for value in &mut values {
            *value = self.u32()?;
        }
        Ok(values)
    }
    pub fn u64s<const N: usize>(&mut self) -> Result<[u64; N], CodecError> {
        let mut values = [0; N];
        for value in &mut values {
            *value = self.u64()?;
        }
        Ok(values)
    }
    pub fn i64s<const N: usize>(&mut self) -> Result<[i64; N], CodecError> {
        let mut values = [0; N];
        for value in &mut values {
            *value = self.i64()?;
        }
        Ok(values)
    }
    pub fn f32s<const N: usize>(&mut self) -> Result<[f32; N], CodecError> {
        let mut values = [0.0; N];
        for value in &mut values {
            *value = self.f32()?;
        }
        Ok(values)
    }
    pub fn f64s<const N: usize>(&mut self) -> Result<[f64; N], CodecError> {
        let mut values = [0.0; N];
        for value in &mut values {
            *value = self.f64()?;
        }
        Ok(values)
    }
    /// The length of a list, at most `max`: a longer one is refused as `field`.
    pub fn len(&mut self, max: usize, field: &'static str) -> Result<usize, CodecError> {
        let len = self.usize()?;
        refuse_unless(len <= max, field).map(|()| len)
    }
    pub fn rest(&mut self, count: usize) -> Result<&'a [u8], CodecError> {
        self.take(count)
    }
    pub fn opt_i32(&mut self) -> Result<Option<i32>, CodecError> {
        let present = self.bool()?;
        let value = self.i32()?;
        Ok(present.then_some(value))
    }
}

/// Refuses as `field` what does not hold.
pub fn refuse_unless(holds: bool, field: &'static str) -> Result<(), CodecError> {
    if holds {
        Ok(())
    } else {
        Err(CodecError::BadValue(field))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    // REQ: OA-REG-150
    #[test]
    fn a_float_comes_back_with_its_bits_and_values_in_a_row_in_their_order() {
        let fine = 0.1_f64 + 0.2;
        let mut enc = Enc::new();
        enc.f32(f32::NAN);
        enc.f32(-0.0);
        enc.f64(fine);
        enc.f64(-0.0);
        enc.usize(7);
        enc.u16(1);
        enc.u16(2);
        let mut dec = Dec::new(&enc.bytes);
        assert!(dec.f32().unwrap().is_nan());
        assert_eq!(dec.f32().unwrap().to_bits(), (-0.0f32).to_bits());
        assert_eq!(dec.f64().unwrap().to_bits(), fine.to_bits());
        assert_eq!(dec.f64().unwrap().to_bits(), (-0.0f64).to_bits());
        assert_eq!(dec.usize(), Ok(7));
        assert_eq!(dec.u16s(), Ok([1u16, 2]));
        assert_eq!(dec.finish(), Ok(()));
        assert_eq!(dec.u8(), Err(CodecError::Truncated));
    }
}

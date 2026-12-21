//! ASTERIX category 020, multilateration target reports (Part 14; the definition read is Ed 1.8).
//! Typed decode and encode of the items a multilateration (WAM) source gives the tracker; every other item is
//! kept as raw bytes, skipped by its length. Core (pure).
//!
//! The item layouts are those of the public definition (a machine-readable mirror of the UAP and
//! of every item; its Ed 1.5 and Ed 1.8 files have the same structure item for item, and no
//! item the typed layer reads differs between them). The fields hold raw counts of the LSBs in
//! [`crate::units`] (A9). The Reserved Expansion Field (FRN 27) and the Special Purpose Field
//! (FRN 28) are explicit-length items kept raw.

use crate::common::*;
use crate::error::ErrorKind;
use crate::uap::{compound_subs, UAP_020};
use crate::wire::{compound_join, compound_parts};

/// I020/020 Target Report Descriptor (5.2.3): the technology bits of the primary subfield, and
/// the extension octets as on the wire (first extent RAB, SPI, CHN, GBS, CRT, SIM, TST, each
/// with its FX bit).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Trd020 {
    /// SSR: non-Mode S 1090 MHz multilateration.
    pub ssr: bool,
    /// MS: Mode S 1090 MHz multilateration.
    pub mode_s: bool,
    /// HF multilateration.
    pub hf: bool,
    /// VDL Mode 4 multilateration.
    pub vdl4: bool,
    /// UAT multilateration.
    pub uat: bool,
    /// DME/TACAN multilateration.
    pub dme: bool,
    /// OT: other technology multilateration.
    pub other_technology: bool,
    pub ext: Vec<u8>,
}

impl Trd020 {
    /// RAB: the report is from a field monitor (a fixed transponder), not from a target.
    pub fn field_monitor(&self) -> bool {
        self.ext.first().is_some_and(|b| b >> 7 & 1 == 1)
    }

    /// SIM: a simulated target report.
    pub fn simulated(&self) -> bool {
        self.ext.first().is_some_and(|b| b >> 2 & 1 == 1)
    }

    /// TST: a test target.
    pub fn test_target(&self) -> bool {
        self.ext.first().is_some_and(|b| b >> 1 & 1 == 1)
    }
}

/// I020/042 position in Cartesian coordinates (5.2.5): X and Y in 0.5 m, 24-bit two's
/// complement each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Cartesian020 {
    pub x: i32,
    pub y: i32,
}

/// I020/090 flight level (5.2.10).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct FlightLevel020 {
    /// V: code not validated.
    pub not_validated: bool,
    /// G: garbled code.
    pub garbled: bool,
    /// 14-bit two's complement, 1/4 FL.
    pub raw: i16,
}

/// I020/170 track status (5.2.7): the first part, and the extension octets as on the wire (the
/// first extent holds GHO; its other bits are spare).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct TrackStatus020 {
    /// CNF: track in the initiation phase.
    pub tentative: bool,
    /// TRE: last report for a track.
    pub last_report: bool,
    /// CST: extrapolated.
    pub extrapolated: bool,
    /// CDM, two bits: 0 maintaining, 1 climbing, 2 descending, 3 invalid.
    pub cdm: u8,
    /// MAH: horizontal manoeuvre.
    pub manoeuvre: bool,
    /// STH: smoothed position (0 measured).
    pub smoothed: bool,
    pub ext: Vec<u8>,
}

impl TrackStatus020 {
    /// GHO: a ghost target report.
    pub fn ghost(&self) -> bool {
        self.ext.first().is_some_and(|b| b >> 7 & 1 == 1)
    }
}

/// I020/245 target identification (5.2.14): the source of the identification and eight
/// characters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Ident020 {
    /// STI, two bits: 0 not downlinked, 1 registration, 2 callsign, 3 undefined.
    pub sti: u8,
    pub ident: Ident,
}

/// I020/500 subitem 2, standard deviation of position (5.2.19): sigma X, sigma Y in 0.25 m and
/// the correlation coefficient (two's complement).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Sdp020 {
    pub sigma_x: u16,
    pub sigma_y: u16,
    pub rho_xy: i16,
}

/// I020/500 position accuracy (5.2.19): three optional subitems, each present or absent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Accuracy020 {
    /// DOP of position: x, y and covariance, 0.25 each.
    pub dop: Option<[u16; 3]>,
    /// Standard deviation of position.
    pub sdp: Option<Sdp020>,
    /// Standard deviation of geometric height, 0.5 m.
    pub sdh: Option<u16>,
}

/// One CAT020 data record. A7.2 and A3: a short-lived decode result, not a hot collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Cat020 {
    /// I020/010 (mandatory).
    pub source: SourceId,
    /// I020/020.
    pub descriptor: Option<Trd020>,
    /// I020/140 time of day, 1/128 s since midnight (24 bits).
    pub time_of_day: Option<u32>,
    /// I020/041 position in WGS-84 coordinates, 180/2^25 degrees.
    pub position: Option<RawPosition>,
    /// I020/042.
    pub cartesian: Option<Cartesian020>,
    /// I020/161 track number, 12 bits.
    pub track_number: Option<u16>,
    /// I020/170.
    pub track_status: Option<TrackStatus020>,
    /// I020/070.
    pub mode3a: Option<Mode3a>,
    /// I020/090.
    pub flight_level: Option<FlightLevel020>,
    /// I020/220 target address, 24 bits.
    pub address: Option<u32>,
    /// I020/245.
    pub ident: Option<Ident020>,
    /// I020/105 geometric height (WGS-84), 6.25 ft, two's complement.
    pub geometric_height: Option<i16>,
    /// I020/500.
    pub accuracy: Option<Accuracy020>,
    /// Items not decoded above (030, 050, 055, 100, 110, 202, 210, 230, 250, 260, 300, 310,
    /// 400, RE, SP).
    pub raw: Vec<RawItem>,
}

/// The FRN of I020/030, warning and error conditions (kept raw).
const FRN_WARNINGS: u8 = 24;

impl Cat020 {
    /// The codes of I020/030 (5.2.2), one to each octet; empty without the item.
    pub fn warning_codes(&self) -> impl Iterator<Item = u8> + '_ {
        self.raw
            .iter()
            .filter(|r| r.frn == FRN_WARNINGS)
            .flat_map(|r| r.bytes.iter().map(|b| b >> 1))
    }
}

fn tail(b: &[u8], from: usize) -> Vec<u8> {
    b.get(from..).unwrap_or(&[]).to_vec()
}

fn first(b: &[u8]) -> Result<u8, ErrorKind> {
    b.first().copied().ok_or(ErrorKind::Truncated)
}

fn fixed(b: &[u8], n: usize) -> Result<u32, ErrorKind> {
    let mut p = 0;
    let v = rd(b, &mut p, n)?;
    done(b, p)?;
    Ok(v)
}

/// Decodes the item `bytes` of FRN `frn` into `rec`; `Ok(false)` if the FRN is not typed here.
pub(crate) fn decode_item(rec: &mut Cat020, frn: u8, b: &[u8]) -> Result<bool, ErrorKind> {
    match frn {
        1 => {
            rec.source = SourceId {
                sac: first(b)?,
                sic: *b.get(1).ok_or(ErrorKind::Truncated)?,
            }
        }
        2 => {
            let p = first(b)?;
            rec.descriptor = Some(Trd020 {
                ssr: p >> 7 & 1 == 1,
                mode_s: p >> 6 & 1 == 1,
                hf: p >> 5 & 1 == 1,
                vdl4: p >> 4 & 1 == 1,
                uat: p >> 3 & 1 == 1,
                dme: p >> 2 & 1 == 1,
                other_technology: p >> 1 & 1 == 1,
                ext: tail(b, 1),
            });
        }
        3 => rec.time_of_day = Some(fixed(b, 3)?),
        4 => {
            let mut p = 0;
            let lat = sext(rd(b, &mut p, 4)?, 32);
            let lon = sext(rd(b, &mut p, 4)?, 32);
            done(b, p)?;
            check_lat(lat, 25)?;
            check_lon(lon, 25)?;
            rec.position = Some(RawPosition { lat, lon });
        }
        5 => {
            let mut p = 0;
            let x = sext(rd(b, &mut p, 3)?, 24);
            let y = sext(rd(b, &mut p, 3)?, 24);
            done(b, p)?;
            rec.cartesian = Some(Cartesian020 { x, y });
        }
        6 => rec.track_number = Some(fixed(b, 2)? as u16 & 0xFFF),
        7 => {
            let p = first(b)?;
            rec.track_status = Some(TrackStatus020 {
                tentative: p >> 7 & 1 == 1,
                last_report: p >> 6 & 1 == 1,
                extrapolated: p >> 5 & 1 == 1,
                cdm: p >> 3 & 3,
                manoeuvre: p >> 2 & 1 == 1,
                smoothed: p >> 1 & 1 == 1,
                ext: tail(b, 1),
            });
        }
        8 => {
            let v = fixed(b, 2)?;
            rec.mode3a = Some(Mode3a {
                not_validated: v >> 15 & 1 == 1,
                garbled: v >> 14 & 1 == 1,
                l_or_change: v >> 13 & 1 == 1,
                code: (v & 0xFFF) as u16,
            });
        }
        10 => {
            let v = fixed(b, 2)?;
            rec.flight_level = Some(FlightLevel020 {
                not_validated: v >> 15 & 1 == 1,
                garbled: v >> 14 & 1 == 1,
                raw: sext(v & 0x3FFF, 14) as i16,
            });
        }
        12 => rec.address = Some(fixed(b, 3)?),
        13 => {
            if b.len() != 7 {
                return Err(ErrorKind::InvalidValue);
            }
            // Six zero octets are "no identification", kept raw; any other code must be valid.
            match decode_ident_opt(b.get(1..).unwrap_or(&[]))? {
                Some(ident) => {
                    rec.ident = Some(Ident020 {
                        sti: first(b)? >> 6,
                        ident,
                    })
                }
                None => return Ok(false),
            }
        }
        15 => rec.geometric_height = Some(sext(fixed(b, 2)?, 16) as i16),
        19 => {
            let mut acc = Accuracy020::default();
            for (i, s, _) in compound_parts(b, compound_subs(&UAP_020, 19))? {
                let mut p = s;
                match i {
                    0 => {
                        acc.dop = Some([
                            rd(b, &mut p, 2)? as u16,
                            rd(b, &mut p, 2)? as u16,
                            rd(b, &mut p, 2)? as u16,
                        ])
                    }
                    1 => {
                        acc.sdp = Some(Sdp020 {
                            sigma_x: rd(b, &mut p, 2)? as u16,
                            sigma_y: rd(b, &mut p, 2)? as u16,
                            rho_xy: sext(rd(b, &mut p, 2)?, 16) as i16,
                        })
                    }
                    _ => acc.sdh = Some(rd(b, &mut p, 2)? as u16),
                }
            }
            rec.accuracy = Some(acc);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn one(
    out: &mut Items,
    frn: u8,
    f: impl FnOnce(&mut Vec<u8>) -> Result<(), ErrorKind>,
) -> Result<(), ItemError> {
    let mut v = Vec::new();
    f(&mut v).map_err(|k| (frn, k))?;
    out.push((frn, v));
    Ok(())
}

/// The typed items of `rec` as `(FRN, bytes)` in FRN order.
pub(crate) fn encode_items(rec: &Cat020) -> Result<Items, ItemError> {
    let mut o = Vec::new();
    one(&mut o, 1, |v| {
        v.push(rec.source.sac);
        v.push(rec.source.sic);
        Ok(())
    })?;
    if let Some(t) = &rec.descriptor {
        one(&mut o, 2, |v| {
            let p = flag(t.ssr, 7)
                | flag(t.mode_s, 6)
                | flag(t.hf, 5)
                | flag(t.vdl4, 4)
                | flag(t.uat, 3)
                | flag(t.dme, 2)
                | flag(t.other_technology, 1)
                | u32::from(!t.ext.is_empty());
            put(v, p, 1);
            v.extend_from_slice(&t.ext);
            Ok(())
        })?;
    }
    if let Some(t) = rec.time_of_day {
        one(&mut o, 3, |v| emit_u(v, t, 24, 3))?;
    }
    if let Some(p) = &rec.position {
        one(&mut o, 4, |v| {
            check_lat(p.lat, 25)?;
            check_lon(p.lon, 25)?;
            emit_s(v, p.lat, 32, 4)?;
            emit_s(v, p.lon, 32, 4)
        })?;
    }
    if let Some(c) = &rec.cartesian {
        one(&mut o, 5, |v| {
            emit_s(v, c.x, 24, 3)?;
            emit_s(v, c.y, 24, 3)
        })?;
    }
    if let Some(n) = rec.track_number {
        one(&mut o, 6, |v| emit_u(v, u32::from(n), 12, 2))?;
    }
    if let Some(t) = &rec.track_status {
        one(&mut o, 7, |v| {
            let p = flag(t.tentative, 7)
                | flag(t.last_report, 6)
                | flag(t.extrapolated, 5)
                | pack_u(u32::from(t.cdm), 2)? << 3
                | flag(t.manoeuvre, 2)
                | flag(t.smoothed, 1)
                | u32::from(!t.ext.is_empty());
            put(v, p, 1);
            v.extend_from_slice(&t.ext);
            Ok(())
        })?;
    }
    if let Some(m) = &rec.mode3a {
        one(&mut o, 8, |v| {
            let p = flag(m.not_validated, 15)
                | flag(m.garbled, 14)
                | flag(m.l_or_change, 13)
                | pack_u(u32::from(m.code), 12)?;
            put(v, p, 2);
            Ok(())
        })?;
    }
    if let Some(f) = &rec.flight_level {
        one(&mut o, 10, |v| {
            let p = flag(f.not_validated, 15) | flag(f.garbled, 14) | pack_s(i32::from(f.raw), 14)?;
            put(v, p, 2);
            Ok(())
        })?;
    }
    if let Some(a) = rec.address {
        one(&mut o, 12, |v| emit_u(v, a, 24, 3))?;
    }
    if let Some(id) = &rec.ident {
        one(&mut o, 13, |v| {
            put(v, pack_u(u32::from(id.sti), 2)? << 6, 1);
            encode_ident(&id.ident, v)
        })?;
    }
    if let Some(h) = rec.geometric_height {
        one(&mut o, 15, |v| emit_s(v, i32::from(h), 16, 2))?;
    }
    if let Some(a) = &rec.accuracy {
        let mut parts: Vec<(usize, Vec<u8>)> = Vec::new();
        if let Some(d) = a.dop {
            let mut v = Vec::new();
            for x in d {
                put(&mut v, u32::from(x), 2);
            }
            parts.push((0, v));
        }
        if let Some(s) = a.sdp {
            let mut v = Vec::new();
            put(&mut v, u32::from(s.sigma_x), 2);
            put(&mut v, u32::from(s.sigma_y), 2);
            emit_s(&mut v, i32::from(s.rho_xy), 16, 2).map_err(|k| (19, k))?;
            parts.push((1, v));
        }
        if let Some(h) = a.sdh {
            let mut v = Vec::new();
            put(&mut v, u32::from(h), 2);
            parts.push((2, v));
        }
        if parts.is_empty() {
            return Err((19, ErrorKind::EmptyCompound));
        }
        o.push((19, compound_join(&parts)));
    }
    Ok(o)
}

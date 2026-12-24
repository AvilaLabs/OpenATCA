//! A [`StoredFilter`] as bytes: every field as the column holds it, floats by their bits.

use oa_field_codec::{CodecError, Dec, Enc};

use super::StoredFilter;
use crate::vfilter::{VFilter, VModel};

impl core::fmt::Debug for StoredFilter {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.get().fmt(out)
    }
}

pub(crate) fn stored_filter_encode(f: &StoredFilter, enc: &mut Enc) {
    let StoredFilter {
        x,
        p,
        mu,
        v,
        t_ns,
        lat_e7,
        lon_e7,
        trig,
        rej_t_ns,
        rej_lat_e7,
        rej_lon_e7,
        rej_h,
        rej_v,
        has_alt,
        last_baro_alt_ft,
        last_baro_t_ns,
        last_baro_quant_ft,
        h_mode,
        rej_c,
        reacq,
    } = f;
    for value in x.iter().flatten().chain(p.iter().flatten()).chain(mu) {
        enc.f64(*value);
    }
    vfilter_encode(v, enc);
    enc.i64(*t_ns);
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.f64(trig[0]);
    enc.f64(trig[1]);
    enc.i64(*rej_t_ns);
    enc.i32(*rej_lat_e7);
    enc.i32(*rej_lon_e7);
    enc.u8(*rej_h);
    enc.u8(*rej_v);
    enc.u8(*has_alt);
    enc.i32(*last_baro_alt_ft);
    enc.i64(*last_baro_t_ns);
    enc.u16(*last_baro_quant_ft);
    enc.u8(*h_mode);
    enc.u8(*rej_c);
    enc.u8(*reacq);
}

pub(crate) fn stored_filter_decode(dec: &mut Dec<'_>) -> Result<StoredFilter, CodecError> {
    Ok(StoredFilter {
        x: [dec.f64s()?, dec.f64s()?],
        p: [dec.f64s()?, dec.f64s()?],
        mu: dec.f64s()?,
        v: vfilter_decode(dec)?,
        t_ns: dec.i64()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        trig: dec.f64s()?,
        rej_t_ns: dec.i64()?,
        rej_lat_e7: dec.i32()?,
        rej_lon_e7: dec.i32()?,
        rej_h: dec.u8()?,
        rej_v: dec.u8()?,
        has_alt: dec.u8()?,
        last_baro_alt_ft: dec.i32()?,
        last_baro_t_ns: dec.i64()?,
        last_baro_quant_ft: dec.u16()?,
        h_mode: dec.u8()?,
        rej_c: dec.u8()?,
        reacq: dec.u8()?,
    })
}

pub(crate) fn vfilter_encode(v: &VFilter, enc: &mut Enc) {
    let VFilter { m, mu } = v;
    for model in m {
        let VModel { x, p } = model;
        for value in x.iter().chain(p) {
            enc.f64(*value);
        }
    }
    for value in mu {
        enc.f64(*value);
    }
}

pub(crate) fn vfilter_decode(dec: &mut Dec<'_>) -> Result<VFilter, CodecError> {
    let mut model = || {
        Ok::<_, CodecError>(VModel {
            x: dec.f64s()?,
            p: dec.f64s()?,
        })
    };
    let m = [model()?, model()?];
    Ok(VFilter { m, mu: dec.f64s()? })
}

//! The paths in the primary returns as bytes (OA-REG-158): the pool, the targets begun that are
//! kept, and the count of plots over a call's bound.

use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

impl Targets {
    pub(crate) fn state_encode(&self, enc: &mut Enc) {
        let Targets {
            paths,
            // The pool's radars, made with it.
            radars: _,
            // `step` clears it before each call of the pool.
            group: _,
            begun,
            over,
        } = self;
        paths.encode(enc);
        enc.usize(begun.len());
        for target in begun {
            let BegunTarget {
                path,
                radar,
                t_ns,
                vel_mps,
            } = target;
            enc.u64(*path);
            enc.u16(*radar);
            enc.i64(*t_ns);
            enc.f64(vel_mps.0);
            enc.f64(vel_mps.1);
        }
        enc.u64(*over);
    }

    pub(crate) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.paths.decode(dec)?;
        self.begun.clear();
        for _ in 0..dec.len(BEGUN_KEPT, "radar.targets")? {
            self.begun.push_back(BegunTarget {
                path: dec.u64()?,
                radar: dec.u16()?,
                t_ns: dec.i64()?,
                vel_mps: (dec.f64()?, dec.f64()?),
            });
        }
        self.over = dec.u64()?;
        Ok(())
    }
}

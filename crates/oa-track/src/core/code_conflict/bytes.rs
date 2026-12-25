//! A track's code runs as bytes (OA-REG-158). Core (pure).

use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

impl TrackCodes {
    /// Appends the record.
    pub fn encode(&self, enc: &mut Enc) {
        let TrackCodes {
            base_ns,
            slots,
            active,
            calm,
            known,
        } = self;
        enc.i64(*base_ns);
        for slot in slots {
            let RadarRun {
                radar,
                code,
                period_ms,
                start_ms,
                last_ms,
                run,
                seen,
                same,
            } = slot;
            enc.u16(*radar);
            enc.u16(*code);
            enc.u32(*period_ms);
            enc.i32(*start_ms);
            enc.i32(*last_ms);
            enc.u8(*run);
            enc.u16(*seen);
            enc.u8(*same);
        }
        enc.bool(*active);
        enc.u8(*calm);
        enc.u16(*known);
    }

    /// Reads what [`TrackCodes::encode`] wrote.
    pub fn decode(dec: &mut Dec<'_>) -> Result<TrackCodes, CodecError> {
        let base_ns = dec.i64()?;
        let mut slots = [FREE_RUN; CODE_RADAR_SLOTS];
        for slot in &mut slots {
            *slot = RadarRun {
                radar: dec.u16()?,
                code: dec.u16()?,
                period_ms: dec.u32()?,
                start_ms: dec.i32()?,
                last_ms: dec.i32()?,
                run: dec.u8()?,
                seen: dec.u16()?,
                same: dec.u8()?,
            };
        }
        Ok(TrackCodes {
            base_ns,
            slots,
            active: dec.bool()?,
            calm: dec.u8()?,
            known: dec.u16()?,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;

    /// One second of a track two radars see with different discrete codes for a while.
    fn step(codes: &mut TrackCodes, i: i64) -> (CodeObs, bool, usize) {
        let radar = u16::from(i % 2 == 0) + 1;
        let code = if radar == 2 && (10..60).contains(&i) {
            0o2345
        } else {
            0o1234
        };
        let seen = codes.observe(radar, Some(code), i * S, 4 * S);
        (seen, codes.is_active(), codes.radars_held())
    }

    fn bytes(codes: &TrackCodes) -> Vec<u8> {
        let mut enc = Enc::new();
        codes.encode(&mut enc);
        enc.bytes
    }

    // Derivation: at 30 s the two codes have stood apart for 20 s; the 60 s after see the flag
    // up and, once the codes agree again, down.
    // REQ: OA-REG-158
    #[test]
    fn code_runs_read_back_flag_as_the_written_ones_do() {
        let mut codes = TrackCodes::new();
        for i in 0..30 {
            step(&mut codes, i);
        }
        let written = bytes(&codes);
        let mut back = TrackCodes::decode(&mut Dec::new(&written)).unwrap();
        assert!(bytes(&back) == written);
        let mut flags = [false; 2];
        for i in 30..90 {
            let seen = step(&mut codes, i);
            assert_eq!(step(&mut back, i), seen, "{i} s");
            assert!(bytes(&back) == bytes(&codes), "{i} s");
            flags[usize::from(seen.1)] = true;
        }
        assert_eq!(flags, [true, true]);
        let cut = written.len() - 1;
        let refused = TrackCodes::decode(&mut Dec::new(&written[..cut]));
        assert_eq!(refused, Err(CodecError::Truncated));
    }
}

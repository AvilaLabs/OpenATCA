//! The counts of the multilateration input as bytes (OA-REG-158). Core (pure).

use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

impl WamCounts {
    /// Appends the counts.
    pub fn encode(&self, enc: &mut Enc) {
        let WamCounts {
            records,
            reports,
            statuses,
            refused,
            mode_a_unusable,
            altitude_unusable,
            skipped_items,
        } = self;
        for count in [
            records,
            reports,
            statuses,
            mode_a_unusable,
            altitude_unusable,
            skipped_items,
        ]
        .into_iter()
        .chain(refused)
        {
            enc.u64(*count);
        }
    }

    /// Reads what [`WamCounts::encode`] wrote.
    pub fn decode(dec: &mut Dec<'_>) -> Result<WamCounts, CodecError> {
        Ok(WamCounts {
            records: dec.u64()?,
            reports: dec.u64()?,
            statuses: dec.u64()?,
            mode_a_unusable: dec.u64()?,
            altitude_unusable: dec.u64()?,
            skipped_items: dec.u64()?,
            refused: dec.u64s()?,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // Derivation: every count its own value, so one written in another's place is seen.
    // REQ: OA-REG-158
    #[test]
    fn the_counts_read_back_are_the_written_ones() {
        let mut counts = WamCounts {
            records: 1,
            reports: 2,
            statuses: 3,
            refused: [0; WAM_REASONS],
            mode_a_unusable: 4,
            altitude_unusable: 5,
            skipped_items: 6,
        };
        for (at, refused) in counts.refused.iter_mut().zip(7..) {
            *at = refused;
        }
        let mut enc = Enc::new();
        counts.encode(&mut enc);
        let mut dec = Dec::new(&enc.bytes);
        assert_eq!(WamCounts::decode(&mut dec), Ok(counts));
        assert_eq!(dec.finish(), Ok(()));
        let cut = enc.bytes.len() - 1;
        let refused = WamCounts::decode(&mut Dec::new(&enc.bytes[..cut]));
        assert_eq!(refused, Err(CodecError::Truncated));
    }
}

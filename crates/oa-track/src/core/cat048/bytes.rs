//! The counts of the CAT048 input as bytes (OA-REG-158). Core (pure).

use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

impl RecordCounts {
    /// Appends the counts.
    pub fn encode(&self, enc: &mut Enc) {
        let RecordCounts {
            records,
            plots,
            unknown_source,
            missing_position,
            missing_time,
            out_of_range,
            outside_window,
            output_full,
            mode_a_unusable,
            altitude_unusable,
            primary_only,
        } = self;
        for count in [
            records,
            plots,
            unknown_source,
            missing_position,
            missing_time,
            out_of_range,
            outside_window,
            output_full,
            mode_a_unusable,
            altitude_unusable,
            primary_only,
        ] {
            enc.u64(*count);
        }
    }

    /// Reads what [`RecordCounts::encode`] wrote.
    pub fn decode(dec: &mut Dec<'_>) -> Result<RecordCounts, CodecError> {
        Ok(RecordCounts {
            records: dec.u64()?,
            plots: dec.u64()?,
            unknown_source: dec.u64()?,
            missing_position: dec.u64()?,
            missing_time: dec.u64()?,
            out_of_range: dec.u64()?,
            outside_window: dec.u64()?,
            output_full: dec.u64()?,
            mode_a_unusable: dec.u64()?,
            altitude_unusable: dec.u64()?,
            primary_only: dec.u64()?,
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
        let counts = RecordCounts {
            records: 1,
            plots: 2,
            unknown_source: 3,
            missing_position: 4,
            missing_time: 5,
            out_of_range: 6,
            outside_window: 7,
            output_full: 8,
            mode_a_unusable: 9,
            altitude_unusable: 10,
            primary_only: 11,
        };
        let mut enc = Enc::new();
        counts.encode(&mut enc);
        let mut dec = Dec::new(&enc.bytes);
        assert_eq!(RecordCounts::decode(&mut dec), Ok(counts));
        assert_eq!(dec.finish(), Ok(()));
    }
}

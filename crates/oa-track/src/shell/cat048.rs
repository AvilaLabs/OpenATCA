//! CAT048 target reports to the tracker's radar plots: the shell half. Walks the bytes with
//! `oa-asterix` ([`visit_cat048_block`], which does not allocate) and hands each record's decoded
//! fields to the core's [`record_to_plot`]. Everything else (the site table, the session
//! window, the unit conversions, the refusals and their counts) is in `core::cat048` and is
//! re-exported here, so `oa_track::cat048` has the whole interface.
//!
//! A block the decoder refuses ends the pass, is counted once with the decoder's error, and
//! contributes nothing: the records read before the refusal inside that block are taken back.

use oa_asterix::{visit_cat048_block, AsterixError, BlockSummary};
use oa_track_core::source_contract::SourceCounts;

pub use crate::core::cat048::{
    alt_ft_of, az_deg_of, range_m_of, record_to_plot, record_to_plot_counted, Cat048Error,
    FlightLevelField, ModeAField, RadarSiteTable, RecordCounts, RecordFields, SensorPlot,
    SessionWindow, SiteSpec, MAX_RADAR_SITES, REFUSAL_NAMES, TOD_COUNTS_PER_DAY, TOD_COUNT_NS,
    TYP_PRIMARY_ONLY,
};

/// What one call did: the record counts (readable as fields of this value, `c.plots`) and the
/// blocks the decoder could not read. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cat048Counts {
    pub record: RecordCounts,
    /// Blocks the decoder refused (at most one: the pass ends there).
    pub malformed_blocks: u64,
    /// Octets from the start of the refused block to the end of the input, not read.
    pub malformed_bytes_unread: u64,
    /// The decoder's error for that block.
    pub malformed: Option<AsterixError>,
    /// Records of CAT021 and CAT062 blocks: counted, not plots, items not decoded.
    pub other_category_records: u64,
}

impl core::ops::Deref for Cat048Counts {
    type Target = RecordCounts;

    fn deref(&self) -> &RecordCounts {
        &self.record
    }
}

/// Decodes the CAT048 blocks in `bytes` (any number, back to back) into `out`, in order, and
/// returns what happened (see [`Cat048Counts`]). A block of another category is counted and
/// skipped. No allocation: the walk keeps one record on the stack.
pub fn cat048_to_plots(
    bytes: &[u8],
    sites: &RadarSiteTable,
    win: &SessionWindow,
    out: &mut [SensorPlot],
) -> Cat048Counts {
    walk_blocks(bytes, sites, win, out, None)
}

/// [`cat048_to_plots`], also counting every record under its sensor in `per` (the source
/// contract's counts, OA-TRK-461): the site's sensor number, or `NO_SENSOR` for a source not in
/// the table. The records of a refused block are taken back from `per` as from the counts. This
/// one allocates, for `per`'s rows and one copy of them per block.
pub fn cat048_to_plots_counted(
    bytes: &[u8],
    sites: &RadarSiteTable,
    win: &SessionWindow,
    out: &mut [SensorPlot],
    per: &mut SourceCounts,
) -> Cat048Counts {
    walk_blocks(bytes, sites, win, out, Some(per))
}

fn walk_blocks(
    bytes: &[u8],
    sites: &RadarSiteTable,
    win: &SessionWindow,
    out: &mut [SensorPlot],
    mut per: Option<&mut SourceCounts>,
) -> Cat048Counts {
    let mut c = Cat048Counts::default();
    let mut rest = bytes;
    while !rest.is_empty() {
        let at = bytes.len() - rest.len();
        let before = c.record;
        let per_before = per.as_deref().cloned();
        let walked = visit_cat048_block(rest, at, |v| {
            let fields = RecordFields {
                sac: v.source.sac,
                sic: v.source.sic,
                time_of_day: v.time_of_day,
                typ: v.typ,
                polar: v.polar.map(|p| (p.rho, p.theta)),
                mode_a: v.mode3a.map(|m| ModeAField {
                    not_validated: m.not_validated,
                    garbled: m.garbled,
                    code: m.code,
                }),
                flight_level: v.flight_level.map(|l| FlightLevelField {
                    not_validated: l.not_validated,
                    garbled: l.garbled,
                    raw: l.raw,
                }),
                address: v.address,
            };
            match per.as_deref_mut() {
                Some(p) => record_to_plot_counted(&fields, sites, win, out, &mut c.record, p),
                None => record_to_plot(&fields, sites, win, out, &mut c.record),
            }
        });
        let used = match walked {
            Ok(BlockSummary::Cat048 { len, .. }) => len,
            Ok(BlockSummary::Other { len, records, .. }) => {
                c.other_category_records += records as u64;
                len
            }
            Err(e) => {
                // Nothing of a refused block counts: take back its records.
                c.record = before;
                if let (Some(p), Some(b)) = (per.as_deref_mut(), per_before) {
                    *p = b;
                }
                c.malformed_blocks = 1;
                c.malformed_bytes_unread = rest.len() as u64;
                c.malformed = Some(e);
                break;
            }
        };
        // A decoded block is at least its three header octets, so this always advances.
        rest = rest.get(used..).unwrap_or(&[]);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: a count of the record counts is read through the call's result, and a field of the
    // result itself is not one of them.
    // REQ: OA-TRK-310
    #[test]
    fn the_record_counts_are_read_through_the_result_of_a_call() {
        let c = Cat048Counts {
            record: RecordCounts {
                records: 5,
                plots: 3,
                ..RecordCounts::default()
            },
            malformed_blocks: 1,
            ..Cat048Counts::default()
        };
        let through: &RecordCounts = &c;
        assert_eq!(through, &c.record);
        assert_eq!((c.records, c.plots), (5, 3));
        assert_eq!(c.malformed_blocks, 1);
    }
}

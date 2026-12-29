//! What conflict alert's row of a track carries from the session: its flags, and what its center
//! has stated of its RVSM approval (OA-CA-008). The statement is the flight's: a track joined to a
//! flight takes what that flight states, and one that loses its plan and has no other keeps it.

use std::collections::BTreeMap;

use oa_ca::{CaTrack, RVSM_FLOOR_FT};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::*;

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct RowNotes {
    /// Track address to whether it is approved. A track with no entry is unknown.
    stated: BTreeMap<u32, bool>,
    /// Rows at or above FL 290 conflict alert judged with no statement, over the session.
    pub(crate) unknown_rows: u64,
    /// The addresses of the last frame's rows that conflict alert has coasting or uncertain,
    /// ascending; made again by each frame.
    coasting: Vec<u32>,
}

impl RowNotes {
    /// What the flight the track is joined to states, which can be nothing.
    pub(crate) fn note(&mut self, address: u32, said: Option<bool>) {
        match said {
            Some(approved) => self.stated.insert(address, approved),
            None => self.stated.remove(&address),
        };
    }

    /// Drops the tracks that have ended (`live` in ascending order), marks the rows of those stated
    /// not approved and counts those at altitude with no statement.
    pub(super) fn apply(&mut self, rows: &mut [CaTrack], live: &[u32]) {
        self.stated
            .retain(|address, _| live.binary_search(address).is_ok());
        self.coasting.clear();
        let marked = rows
            .iter()
            .filter(|r| r.flags & (F_COAST | F_UNCERTAIN) != 0);
        self.coasting.extend(marked.map(|r| r.addr));
        self.coasting.sort_unstable();
        for row in rows {
            match self.stated.get(&row.addr) {
                Some(approved) => row.no_rvsm = !approved,
                None if f64::from(row.alt_ft) >= RVSM_FLOOR_FT => {
                    self.unknown_rows = self.unknown_rows.saturating_add(1);
                }
                None => {}
            }
        }
    }

    pub(super) fn encode(&self, enc: &mut Enc) {
        enc.u64(self.unknown_rows);
        enc.u32(u32::try_from(self.stated.len()).unwrap_or(u32::MAX));
        for (address, approved) in &self.stated {
            enc.u32(*address);
            enc.bool(*approved);
        }
    }

    /// Reads what [`RowNotes::encode`] wrote, of at most `max` tracks.
    pub(super) fn decode(max: usize, dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        let unknown_rows = dec.u64()?;
        let count = usize::try_from(dec.u32()?).unwrap_or(usize::MAX);
        refuse_unless(count <= max, "rvsm.count")?;
        let mut stated = BTreeMap::new();
        for _ in 0..count {
            stated.insert(dec.u32()?, dec.bool()?);
        }
        Ok(Self {
            stated,
            unknown_rows,
            coasting: Vec::new(),
        })
    }
}

/// The conflict-alert flags of the row of `address`: unbacked, coasting, uncertain, identity
/// unconfirmed.
pub(super) fn ca_row_flags(s: &Surveillance, address: u32, time_ns: i64, out_flags: u16) -> u8 {
    let mut ca_flags = 0;
    if !tracker_is_backed(s.trk(), address) {
        ca_flags |= oa_ca::F_UNBACKED;
    }
    if coasting_by_report_age(s, address, time_ns, out_flags) {
        ca_flags |= F_COAST;
    }
    if out_flags & O_UNCERTAIN != 0 {
        ca_flags |= F_UNCERTAIN;
    }
    if out_flags & O_IDENTITY_UNCONFIRMED != 0 {
        ca_flags |= F_IDENTITY_UNCONFIRMED;
    }
    ca_flags
}

pub(crate) fn surveillance_note_rvsm(s: &mut Surveillance, address: u32, said: Option<bool>) {
    s.row_notes.note(address, said);
}

/// [`RowNotes::unknown_rows`](RowNotes::unknown_rows) of the session.
pub(crate) fn surveillance_rvsm_unknown_rows(s: &Surveillance) -> u64 {
    s.row_notes.unknown_rows
}

/// What the conflict probe takes of the last frame, `frame`: its ground column, the addresses
/// conflict alert has coasting or uncertain, ascending, and the alerts its alert list shows, so
/// neither one only held nor one suppressed.
pub(crate) fn surveillance_probe_marks<'a>(
    s: &'a Surveillance,
    frame: &'a SurveillanceFrame,
) -> ProbeMarks<'a> {
    (&s.ground.col, &s.row_notes.coasting, &frame.ca_open)
}

/// [`surveillance_probe_marks`].
pub(crate) type ProbeMarks<'a> = (&'a [u8], &'a [u32], &'a [oa_ca::Alert]);

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn rows() -> Vec<CaTrack> {
        [(1, 30_000.0), (2, 30_000.0), (3, 20_000.0)]
            .into_iter()
            .map(|(addr, alt_ft)| CaTrack {
                addr,
                alt_ft,
                ..CaTrack::BARE
            })
            .collect()
    }

    // REQ: OA-CA-008
    #[test]
    fn a_statement_is_held_until_the_track_ends() {
        let mut held = RowNotes::default();
        held.note(1, Some(false));
        let mut first = rows();
        held.apply(&mut first, &[1, 2, 3]);
        assert!(first[0].no_rvsm && !first[1].no_rvsm);
        assert_eq!(held.unknown_rows, 1, "track 2, and track 3 is below FL 290");
        // No note again, as when the plan is lost: the track keeps what was stated.
        let mut second = rows();
        held.apply(&mut second, &[1, 2, 3]);
        assert!(second[0].no_rvsm);
        // Joined to a flight that states nothing, the track takes that.
        let mut joined = held.clone();
        joined.note(1, None);
        let mut other = rows();
        joined.apply(&mut other, &[1, 2, 3]);
        assert!(!other[0].no_rvsm);
        let mut enc = Enc::new();
        held.encode(&mut enc);
        let bytes = enc.bytes;
        assert_eq!(RowNotes::decode(3, &mut Dec::new(&bytes)).unwrap(), held);
        assert!(RowNotes::decode(0, &mut Dec::new(&bytes)).is_err());
        // The track ends, and a later one of the address is unknown.
        held.apply(&mut rows(), &[2, 3]);
        let mut third = rows();
        held.apply(&mut third, &[1, 2, 3]);
        assert!(!third[0].no_rvsm);
    }
}

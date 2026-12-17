//! Two `DIS2` streams compared with the comparator of the session (row w5-01): one stream takes the
//! session's place as the first side, so two backups are read through the same joins, gates and
//! classes as a backup against the session. Only the first side's `P` lines stand for "open
//! pairs"; they are what that backup shows.

use crate::main_tail::{MFrame, MTrack};
use crate::simple_tail::SCycle;

/// A cycle of a backup read as an update of the session.
pub fn frame_of(c: &SCycle) -> MFrame {
    MFrame {
        index: 0,
        time_ms: c.time_ms,
        tracks: c
            .tracks
            .iter()
            .map(|t| MTrack {
                addr: t.addr,
                lat_e7: t.lat_e7,
                lon_e7: t.lon_e7,
                alt_ft: t.alt_ft,
                flags: u16::from(t.state == 'C'),
            })
            .collect(),
        pairs: Some(
            c.pairs
                .iter()
                .map(|&(a, b, _)| (a.min(b), a.max(b)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    use crate::simple_tail::{SItem, SimpleTail};

    // Derivation: a coasting track of a backup is a coasting track of the first side, a pair keeps
    // its two addresses in order, and the altitude and the cycle's time are carried over.
    // REQ: OA-DIS-032
    #[test]
    fn a_cycle_reads_as_a_session_update() {
        let mut t = SimpleTail::new();
        t.push(
            b"DIS2 x\nB 5000\nT a00001 300000000 -820000000 35000 0 0 A 700\n\
              T a00002 300100000 -820000000 - 0 0 C 9000\nP a00002 a00001 4000 4000 1 60000\n\
              H status=ok\nE 5000 2 1\n",
        );
        let Ok(Some(SItem::Cycle(c))) = t.next_item() else {
            return;
        };
        let f = frame_of(&c);
        assert_eq!(f.time_ms, 5000);
        assert_eq!(f.tracks.len(), 2);
        assert!(!f.tracks[0].coasting());
        assert!(f.tracks[1].coasting());
        assert_eq!(f.tracks[0].alt_ft, Some(35000));
        assert_eq!(f.tracks[1].alt_ft, None);
        assert_eq!(f.pairs, Some(vec![(0xa00001, 0xa00002)]));
    }
}

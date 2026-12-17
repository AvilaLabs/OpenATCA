//! The output record stream, version `DIS2` (`FORMAT.md`).

use crate::engine::Cycle;
use crate::oaf::ReadCounts;
use std::fmt::Write;

/// First line of every stream.
pub const MAGIC: &str = "DIS2";

/// What the thread adds to a cycle: the wall clock, the input side and the time the cycle took.
#[derive(Clone, Copy, Debug, Default)]
pub struct Extras {
    pub wall_ms: i64,
    pub input_age_ms: i64,
    pub cycle_us: u64,
    pub read: ReadCounts,
}

/// The first line.
pub fn header() -> String {
    format!("{MAGIC} dis-thread {}\n", env!("CARGO_PKG_VERSION"))
}

/// The second line: the conflict alert's minima and look-ahead for this run (`C`).
pub fn config(h_min_mm: i64, v_min_mft: i64) -> String {
    format!("C {h_min_mm} {v_min_mft} {}\n", crate::ca::HORIZON_MS)
}

/// One cycle as one block of lines: `B`, the `T` and `P` lines, `H`, then `E`.
pub fn block(c: &Cycle, x: &Extras) -> String {
    let mut s = String::with_capacity(64 + c.tracks.len() * 56);
    let _ = writeln!(s, "B {}", c.time_ms);
    for t in &c.tracks {
        let alt = t.alt_ft.map_or_else(|| "-".to_string(), |a| a.to_string());
        let _ = writeln!(
            s,
            "T {:06x} {} {} {} {} {} {} {}",
            t.addr, t.lat_e7, t.lon_e7, alt, t.ve_mmps, t.vn_mmps, t.state, t.age_ms
        );
    }
    for p in &c.pairs {
        let _ = writeln!(
            s,
            "P {:06x} {:06x} {} {} {} {}",
            p.a,
            p.b,
            p.first_ms,
            p.last_ms,
            u8::from(p.now),
            p.ttl_first_ms
        );
    }
    let h = &c.health;
    let k = &h.counts;
    let status = if h.ca.incomplete { "degraded" } else { "ok" };
    let _ = writeln!(
        s,
        "H wall_ms={} input_age_ms={} cycle_us={} status={} confirmed={} tentative={} coasting={} ground={} \
         frames={} bytes_discarded={} frames_not_message={} payloads_refused={} payloads_not_ads={} \
         records={} records_dropped={} reports_in={} accepted={} refused_non_icao={} refused_source={} \
         refused_stale={} refused_out_of_order={} refused_duplicate_time={} refused_clock_ahead={} refused_clock_behind={} \
         refused_capacity={} ground_no_track={} gate_rejects={} reinits={} tentative_restarts={} \
         confirmations={} dropped={} tentative_expired={} clock_rebases={} ca_tracks={} ca_considered={} \
         ca_tested={} ca_in_conflict={} ca_not_scanned={} ca_incomplete={} pairs_open={} pairs_held={} pairs_opened={} pairs_closed={} ca_vfr={}",
        x.wall_ms,
        x.input_age_ms,
        x.cycle_us,
        status,
        h.confirmed,
        h.tentative,
        h.coasting,
        h.ground,
        x.read.frames,
        x.read.bytes_discarded,
        x.read.frames_not_message,
        x.read.payloads_refused,
        x.read.payloads_not_ads,
        x.read.records,
        x.read.records_dropped,
        k.reports_in,
        k.accepted,
        k.refused_non_icao,
        k.refused_source,
        k.refused_stale,
        k.refused_out_of_order,
        k.refused_duplicate_time,
        k.refused_clock_ahead,
        k.refused_clock_behind,
        k.refused_capacity,
        k.ground_no_track,
        k.gate_rejects,
        k.reinits,
        k.tentative_restarts,
        k.confirmed,
        k.dropped,
        k.tentative_expired,
        k.clock_rebases,
        h.ca.tracks_tested,
        h.ca.pairs_considered,
        h.ca.pairs_tested,
        h.ca.pairs_in_conflict,
        h.ca.tracks_not_scanned,
        u8::from(h.ca.incomplete),
        h.pairs_open,
        h.pairs_held,
        h.total_opened,
        h.total_closed,
        h.ca.pairs_vfr,
    );
    let _ = writeln!(s, "E {} {} {}", c.time_ms, c.tracks.len(), c.pairs.len());
    s
}

/// A line between blocks: the thread is alive and its input is this old.
pub fn heartbeat(wall_ms: i64, input_age_ms: i64, last_cycle_ms: i64) -> String {
    format!("K {wall_ms} {input_age_ms} {last_cycle_ms}\n")
}

/// The last line of a stream that ended on purpose.
pub fn end(last_cycle_ms: i64, reason: &str) -> String {
    format!("Z {last_cycle_ms} {reason}\n")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::engine::{CycleHealth, PairOut, TrackOut};

    // Derivation: a cycle with one track and one pair writes B, T, P, H, E in that order, the track
    // line carries its fields in the order FORMAT.md gives and an absent altitude is a dash, and E
    // repeats the cycle time and the two counts.
    // REQ: OA-DIS-010
    #[test]
    fn a_block_has_its_lines_in_order() {
        let c = Cycle {
            time_ms: 5_000,
            tracks: vec![TrackOut {
                addr: 0xa0_0001,
                lat_e7: 300_000_000,
                lon_e7: -820_000_000,
                alt_ft: None,
                ve_mmps: 100,
                vn_mmps: -5,
                state: 'C',
                age_ms: 7_000,
            }],
            pairs: vec![PairOut {
                a: 1,
                b: 2,
                first_ms: 1_000,
                last_ms: 4_000,
                now: true,
                ttl_first_ms: 60_000,
            }],
            health: CycleHealth::default(),
        };
        let b = block(
            &c,
            &Extras {
                wall_ms: 42,
                input_age_ms: 7,
                cycle_us: 9,
                read: ReadCounts::default(),
            },
        );
        let lines: Vec<&str> = b.lines().collect();
        assert_eq!(lines[0], "B 5000");
        assert_eq!(lines[1], "T a00001 300000000 -820000000 - 100 -5 C 7000");
        assert_eq!(lines[2], "P 000001 000002 1000 4000 1 60000");
        assert!(lines[3].starts_with("H wall_ms=42 input_age_ms=7 cycle_us=9 status=ok "));
        assert_eq!(lines[4], "E 5000 1 1");
        assert_eq!(lines.len(), 5);
    }

    // Derivation: the line after the header states the minima of the run in millimetres and
    // thousandths of a foot and the look-ahead in ms; the health line carries the held alerts and
    // the pairs left out for the VFR code.
    // REQ: OA-DIS-023
    #[test]
    fn the_config_line_states_the_minima() {
        assert_eq!(config(9_260_000, 1_000_000), "C 9260000 1000000 120000\n");
        assert_eq!(config(1_300_000, 300_000), "C 1300000 300000 120000\n");
        let c = Cycle {
            time_ms: 1_000,
            tracks: Vec::new(),
            pairs: Vec::new(),
            health: CycleHealth::default(),
        };
        let b = block(&c, &Extras::default());
        assert!(b.contains(" pairs_open=0 pairs_held=0 pairs_opened=0 pairs_closed=0 ca_vfr=0\n"));
    }
}

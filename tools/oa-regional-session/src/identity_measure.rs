//! What a recorded hour says about first reports, births and identity claims (row w2-63, OA-TRK-448
//! to 451). Shell (B1, B3, B7); measurement only: it reads the normalized events and changes no
//! tracker, frame or pin.
//!
//! Per address it keeps the time of the first report with a position and the gap to the second, so
//! the 60 s first-report expiry can be judged against what real aircraft did; per second the
//! addresses first heard (births); per address the callsign changes and out-and-back jumps; and the
//! callsigns that two live addresses carry at once. Every table is bounded by the addresses in the
//! hour, which a 24-bit address space caps at 2^25 entries.

use crate::identity_book::distance_m;
use crate::identity_claims::{callsign_usable, is_formation};
use crate::input::{EventKind, NormalizedEvent};
use std::collections::{BTreeMap, BTreeSet};

const SECOND_NS: i64 = 1_000_000_000;
/// A callsign or an out-and-back counts only inside this window, ns: the drop age (OA-TRK-012).
pub const CLAIM_WINDOW_NS: i64 = 60 * SECOND_NS;
/// An out-and-back jump pair counts only inside this window, ns (OA-TRK-448, ours).
pub const OUT_AND_BACK_NS: i64 = 30 * SECOND_NS;
/// A jump needs more than this speed, m/s: 1,000 kt.
pub const JUMP_SPEED_MPS: f64 = 1_000.0 * 0.514_444_444_444;
/// A jump needs more than this distance, m: 1 nm.
pub const JUMP_MIN_M: f64 = 1_852.0;
/// Upper edges of the gap bins, seconds: a gap is in the first bin whose edge it does not pass.
pub const GAP_EDGES_S: [i64; 5] = [20, 30, 45, 60, i64::MAX];

#[derive(Clone, Copy, Debug, Default)]
struct Aircraft {
    first_ns: i64,
    second_seen: bool,
    last_ns: i64,
    last_lat_e7: i32,
    last_lon_e7: i32,
    /// The position before the last jump and when the jump happened; `i64::MIN` for none.
    jumped_from: (i32, i32),
    jumped_at_ns: i64,
    callsign: Option<[u8; 8]>,
    callsign_at_ns: i64,
    /// The callsign before the last change and when it changed; `i64::MIN` for none.
    prior_callsign: Option<[u8; 8]>,
    changed_at_ns: i64,
}

/// What the hour showed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measured {
    pub reports: u64,
    pub addresses: u64,
    /// Addresses by gap from the first report to the second, per [`GAP_EDGES_S`].
    pub gap_bins: [u64; 5],
    /// Addresses with one report and no second.
    pub never_second: u64,
    /// Births in each second of source time that had any, unsorted.
    pub births_per_second: Vec<u64>,
    pub peak_births_5s: u64,
    pub callsign_changes: u64,
    /// A callsign that changed back to the one before it within the window.
    pub callsign_change_backs: u64,
    pub impossible_jumps: u64,
    /// A jump followed by a jump back within [`OUT_AND_BACK_NS`].
    pub out_and_backs: u64,
    /// Times a report gave a callsign another live address (heard within the window) already had.
    pub shared_callsign_reports: u64,
    pub shared_callsign_distinct: u64,
    /// Of the shared reports, those whose callsign has no usable shape (OA-TRK-448), and how many
    /// callsigns that was: the rule ignores them and counts them here.
    pub not_usable_reports: u64,
    pub not_usable_callsigns: u64,
    /// Seconds in which each tag would show, summed over tracks, and the tracks that showed it.
    pub adr_track_seconds: u64,
    pub adr_tracks: u64,
    pub cs2_track_seconds: u64,
    pub cs2_tracks: u64,
    pub back_track_seconds: u64,
    pub back_tracks: u64,
    pub examples: Vec<([u8; 8], Example)>,
}

/// Births are not counted this long after the first event, ns: an hour's first minute holds every
/// aircraft already in the air, which are not births.
pub const WARMUP_NS: i64 = 60 * SECOND_NS;

/// The measurement in progress.
#[derive(Default)]
pub struct Measure {
    start_ns: Option<i64>,
    warmup_ns: i64,
    air: BTreeMap<u32, Aircraft>,
    births: BTreeMap<i64, u64>,
    holders: BTreeMap<[u8; 8], BTreeMap<u32, i64>>,
    shared: BTreeMap<[u8; 8], ()>,
    /// The second of source time last evaluated for the tags.
    second: i64,
    /// When each address's `ADR?` tag would end (60 s after its out-and-back).
    adr_until: BTreeMap<u32, i64>,
    adr_tracks: BTreeSet<u32>,
    /// When each address's `CS?` tag for a callsign that changed back would end.
    back_until: BTreeMap<u32, i64>,
    back_tracks: BTreeSet<u32>,
    cs2_tracks: BTreeSet<u32>,
    not_usable: BTreeSet<[u8; 8]>,
    examples: BTreeMap<[u8; 8], Example>,
    out: Measured,
}

/// A callsign two live addresses held at once, as first found.
#[derive(Clone, Debug, PartialEq)]
pub struct Example {
    pub addresses: Vec<u32>,
    pub first_ns: i64,
    pub last_ns: i64,
    /// Distance between the two aircraft when found, metres.
    pub apart_m: f64,
    pub reports: u64,
    /// Track-seconds `CS2?` would show for this callsign.
    pub track_seconds: u64,
}

impl Measure {
    /// A measurement that leaves the first [`WARMUP_NS`] out of the births.
    #[must_use]
    pub fn new() -> Self {
        Self {
            warmup_ns: WARMUP_NS,
            ..Self::default()
        }
    }

    /// Takes one event; only positions count.
    pub fn push(&mut self, event: &NormalizedEvent) {
        let EventKind::Position {
            latitude_e7,
            longitude_e7,
            track_callsign,
            ..
        } = event.kind
        else {
            return;
        };
        let address = event.identity.aircraft_address;
        let at = event.source_ns;
        self.out.reports += 1;
        self.start_ns.get_or_insert(at);
        self.tick(at.div_euclid(SECOND_NS));
        let known = self.air.contains_key(&address);
        if !known {
            self.out.addresses += 1;
            let start = *self.start_ns.get_or_insert(at);
            if at - start >= self.warmup_ns {
                *self.births.entry(at.div_euclid(SECOND_NS)).or_default() += 1;
            }
            self.air.insert(
                address,
                Aircraft {
                    first_ns: at,
                    last_ns: at,
                    last_lat_e7: latitude_e7,
                    last_lon_e7: longitude_e7,
                    jumped_at_ns: i64::MIN,
                    callsign_at_ns: i64::MIN,
                    ..Aircraft::default()
                },
            );
        }
        let Some(a) = self.air.get_mut(&address) else {
            return;
        };
        if known {
            if !a.second_seen {
                a.second_seen = true;
                let gap_s = (at - a.first_ns).max(0) / SECOND_NS;
                let bin = GAP_EDGES_S.iter().position(|&e| gap_s <= e).unwrap_or(4);
                if let Some(n) = self.out.gap_bins.get_mut(bin) {
                    *n += 1;
                }
            }
            let dt = (at - a.last_ns).max(1) as f64 / SECOND_NS as f64;
            let d = distance_m((a.last_lat_e7, a.last_lon_e7), (latitude_e7, longitude_e7));
            if at > a.last_ns && d > JUMP_MIN_M && d / dt > JUMP_SPEED_MPS {
                self.out.impossible_jumps += 1;
                let back = a.jumped_at_ns != i64::MIN
                    && at - a.jumped_at_ns <= OUT_AND_BACK_NS
                    && distance_m(a.jumped_from, (latitude_e7, longitude_e7)) <= JUMP_MIN_M;
                if back {
                    self.out.out_and_backs += 1;
                    a.jumped_at_ns = i64::MIN;
                    let until = self.adr_until.get(&address).copied().unwrap_or(i64::MIN);
                    let from = at.max(until);
                    self.out.adr_track_seconds +=
                        u64::try_from((at + CLAIM_WINDOW_NS - from) / SECOND_NS).unwrap_or(0);
                    self.adr_until.insert(address, at + CLAIM_WINDOW_NS);
                    self.adr_tracks.insert(address);
                } else {
                    a.jumped_from = (a.last_lat_e7, a.last_lon_e7);
                    a.jumped_at_ns = at;
                }
            }
            if at > a.last_ns {
                a.last_ns = at;
                a.last_lat_e7 = latitude_e7;
                a.last_lon_e7 = longitude_e7;
            }
        }
        if let Some(call) = track_callsign {
            if a.callsign.is_some_and(|held| held != call) {
                self.out.callsign_changes += 1;
                if a.prior_callsign == Some(call) && at - a.changed_at_ns <= CLAIM_WINDOW_NS {
                    self.out.callsign_change_backs += 1;
                    let until = self.back_until.get(&address).copied().unwrap_or(i64::MIN);
                    let from = at.max(until);
                    self.out.back_track_seconds +=
                        u64::try_from((at + CLAIM_WINDOW_NS - from) / SECOND_NS).unwrap_or(0);
                    self.back_until.insert(address, at + CLAIM_WINDOW_NS);
                    self.back_tracks.insert(address);
                }
                a.prior_callsign = a.callsign;
                a.changed_at_ns = at;
                if let Some(old) = a.callsign {
                    if let Some(h) = self.holders.get_mut(&old) {
                        h.remove(&address);
                    }
                }
            }
            a.callsign = Some(call);
            a.callsign_at_ns = at;
            let h = self.holders.entry(call).or_default();
            let other = h
                .iter()
                .find(|(&o, &t)| o != address && at - t <= CLAIM_WINDOW_NS)
                .map(|(&o, _)| o);
            h.insert(address, at);
            if let Some(o) = other {
                self.out.shared_callsign_reports += 1;
                if !callsign_usable(&call) {
                    self.out.not_usable_reports += 1;
                    self.not_usable.insert(call);
                }
                self.shared.insert(call, ());
                let apart = self.air.get(&o).map_or(f64::NAN, |b| {
                    distance_m((b.last_lat_e7, b.last_lon_e7), (latitude_e7, longitude_e7))
                });
                let e = self.examples.entry(call).or_insert(Example {
                    addresses: vec![o, address],
                    first_ns: at,
                    last_ns: at,
                    apart_m: apart,
                    reports: 0,
                    track_seconds: 0,
                });
                e.last_ns = e.last_ns.max(at);
                e.reports += 1;
                if !e.addresses.contains(&address) && e.addresses.len() < 4 {
                    e.addresses.push(address);
                }
            }
        }
    }

    /// Counts, for each second since the last one seen, the addresses that would show `CS2?`:
    /// those whose callsign another address also reported within the last 60 s.
    fn tick(&mut self, sec: i64) {
        if self.second == 0 {
            self.second = sec;
        }
        let from = self.second.saturating_add(1);
        self.second = self.second.max(sec);
        for now in from..=sec.min(from.saturating_add(120)) {
            let now_ns = now.saturating_mul(SECOND_NS);
            for call in self.shared.keys() {
                let Some(h) = self.holders.get(call) else {
                    continue;
                };
                if !callsign_usable(call) {
                    continue;
                }
                let live: Vec<u32> = h
                    .iter()
                    .filter(|(_, &t)| t <= now_ns && now_ns - t <= CLAIM_WINDOW_NS)
                    .map(|(&a, _)| a)
                    .collect();
                // An address shows the tag when some other live holder is not its formation mate.
                let at = |a: u32| {
                    self.air
                        .get(&a)
                        .map_or((0, 0), |x| (x.last_lat_e7, x.last_lon_e7))
                };
                let shown: Vec<u32> = live
                    .iter()
                    .copied()
                    .filter(|&a| {
                        live.iter()
                            .any(|&o| o != a && !is_formation(a, o, distance_m(at(a), at(o))))
                    })
                    .collect();
                if !shown.is_empty() {
                    if let Some(e) = self.examples.get_mut(call) {
                        e.track_seconds += shown.len() as u64;
                    }
                    self.out.cs2_track_seconds += shown.len() as u64;
                    self.cs2_tracks.extend(shown);
                }
            }
        }
    }

    /// The figures of the hour.
    pub fn finish(mut self) -> Measured {
        self.out.adr_tracks = self.adr_tracks.len() as u64;
        self.out.cs2_tracks = self.cs2_tracks.len() as u64;
        self.out.back_tracks = self.back_tracks.len() as u64;
        self.out.examples = std::mem::take(&mut self.examples).into_iter().collect();
        self.out.never_second = self.air.values().filter(|a| !a.second_seen).count() as u64;
        self.out.births_per_second = self.births.values().copied().collect();
        let mut peak = 0;
        for &s in self.births.keys() {
            let sum: u64 = self.births.range(s..s + 5).map(|(_, &n)| n).sum();
            peak = peak.max(sum);
        }
        self.out.peak_births_5s = peak;
        self.out.shared_callsign_distinct = self.shared.len() as u64;
        self.out.not_usable_callsigns = self.not_usable.len() as u64;
        self.out
    }
}

/// `p50`, `p95`, `p99`, `max` of the values (nearest rank).
#[must_use]
pub fn quantiles(values: &[u64]) -> [u64; 4] {
    let mut v = values.to_vec();
    v.sort_unstable();
    let at = |p: usize| {
        let n = v.len();
        let rank = ((n * p).div_ceil(100)).max(1) - 1;
        v.get(rank.min(n.saturating_sub(1))).copied().unwrap_or(0)
    };
    [at(50), at(95), at(99), v.last().copied().unwrap_or(0)]
}

/// The report text.
#[must_use]
pub fn report(m: &Measured) -> String {
    let q = quantiles(&m.births_per_second);
    let names = ["<=20 s", "20-30 s", "30-45 s", "45-60 s", ">60 s"];
    let mut s = format!(
        "identity-measure reports {} addresses {}\n",
        m.reports, m.addresses
    );
    for (n, c) in names.iter().zip(m.gap_bins) {
        s.push_str(&format!("first-to-second gap {n} {c}\n"));
    }
    s.push_str(&format!("never a second report {}\n", m.never_second));
    s.push_str(&format!(
        "births per second (seconds with any) p50 {} p95 {} p99 {} max {}; peak in 5 s {}\n",
        q[0], q[1], q[2], q[3], m.peak_births_5s
    ));
    s.push_str(&format!(
        "callsign changes {} changed back within 60 s {}\n",
        m.callsign_changes, m.callsign_change_backs
    ));
    s.push_str(&format!(
        "impossible jumps {} out-and-back within 30 s {}\n",
        m.impossible_jumps, m.out_and_backs
    ));
    s.push_str(&format!(
        "reports of a callsign another live address held {} ({} callsigns)\n",
        m.shared_callsign_reports, m.shared_callsign_distinct
    ));
    s.push_str(&format!(
        "callsign not usable (shape) on {} of those reports, {} callsigns\n",
        m.not_usable_reports, m.not_usable_callsigns
    ));
    s.push_str(&format!(
        "tag ADR? {} track-seconds on {} tracks; CS2? {} track-seconds on {} tracks; CS? after a change back {} track-seconds on {} tracks\n",
        m.adr_track_seconds, m.adr_tracks, m.cs2_track_seconds, m.cs2_tracks, m.back_track_seconds, m.back_tracks
    ));
    for (call, e) in &m.examples {
        let text: String = call
            .iter()
            .take_while(|&&b| b != 0)
            .map(|&b| {
                if b.is_ascii_graphic() || b == b' ' {
                    b as char
                } else {
                    '?'
                }
            })
            .collect();
        let addrs: Vec<String> = e.addresses.iter().map(|a| format!("{a:06X}")).collect();
        s.push_str(&format!(
            "shared callsign [{}] addresses {} from {} s to {} s ({} reports), {:.0} m apart when found, {} track-seconds\n",
            text,
            addrs.join(","),
            e.first_ns / SECOND_NS,
            e.last_ns / SECOND_NS,
            e.reports,
            e.apart_m,
            e.track_seconds
        ));
    }
    s
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::input::{Identity, PositionAccuracy, SourceKind};

    fn ev(addr: u32, s: i64, lat: i32, lon: i32, call: Option<&[u8; 8]>) -> NormalizedEvent {
        NormalizedEvent {
            input_receipt_ns: s * SECOND_NS,
            receipt_ns: s * SECOND_NS,
            source_ns: s * SECOND_NS,
            sequence: 0,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: addr,
            },
            centre: *b"ZAU1",
            kind: EventKind::Position {
                latitude_e7: lat,
                longitude_e7: lon,
                altitude_ft: None,
                east_mmps: 0,
                north_mmps: 0,
                vertical_rate_fpm: None,
                track_callsign: call.copied(),
                accuracy: PositionAccuracy::UNKNOWN,
                squawk: None,
            },
        }
    }

    // Derivation: gaps of 20, 21, 30, 31, 45, 46, 60, 61 s fall in the bins whose upper edge they
    // reach (the edge is inclusive), and a lone address is counted as never given a second.
    #[test]
    fn a_gap_is_in_the_first_bin_whose_edge_it_does_not_pass() {
        let mut m = Measure {
            warmup_ns: 0,
            ..Measure::default()
        };
        for (i, gap) in [20, 21, 30, 31, 45, 46, 60, 61].into_iter().enumerate() {
            let a = 0xA0_0000 + i as u32;
            m.push(&ev(a, 100, 400_000_000, -880_000_000, None));
            m.push(&ev(a, 100 + gap, 400_000_000, -880_000_000, None));
        }
        m.push(&ev(0xA1_0000, 100, 400_000_000, -880_000_000, None));
        let out = m.finish();
        assert_eq!(out.gap_bins, [1, 2, 2, 2, 1]);
        assert_eq!(out.never_second, 1);
        assert_eq!(out.addresses, 9);
        assert_eq!(out.births_per_second, vec![9]);
        assert_eq!(out.peak_births_5s, 9);
    }

    // Derivation: the first event is at 100 s; an address first heard at 159 s is inside the 60 s
    // warm-up and is not a birth, one at 160 s is.
    #[test]
    fn births_start_after_the_warm_up_minute() {
        let mut m = Measure::new();
        m.push(&ev(1, 100, 0, 0, None));
        m.push(&ev(2, 159, 0, 0, None));
        m.push(&ev(3, 160, 0, 0, None));
        let out = m.finish();
        assert_eq!((out.addresses, out.births_per_second), (3, vec![1]));
    }

    // Derivation: 1 degree of latitude is 111.2 km. A jump of 0.5 degree in 1 s is 55.6 km at
    // 55,600 m/s, over both limits; back to the start 20 s later is an out-and-back. A 0.0001 degree
    // step is 11 m and no jump. Back after 31 s is a second jump, not an out-and-back.
    #[test]
    fn an_out_and_back_is_a_jump_and_a_jump_back_within_30_s() {
        let mut m = Measure {
            warmup_ns: 0,
            ..Measure::default()
        };
        let (a, b) = (0i32, 5_000_000);
        for (t, lat) in [(0, a), (1, b), (21, a), (22, a + 1_000)] {
            m.push(&ev(0xA0_0001, t, lat, 0, None));
        }
        for (t, lat) in [(0, a), (1, b), (32, a)] {
            m.push(&ev(0xA0_0002, t, lat, 0, None));
        }
        let out = m.finish();
        assert_eq!(out.impossible_jumps, 4);
        assert_eq!(out.out_and_backs, 1);
        // The tag lasts 60 s from the jump back, on the one track.
        assert_eq!((out.adr_track_seconds, out.adr_tracks), (60, 1));
    }

    // Derivation: UAL123 then UAL124 then UAL123 again 20 s later is two changes and one change
    // back; a single change is not one. Two addresses with UAL999 within 60 s count one callsign.
    #[test]
    fn a_callsign_that_changes_back_and_one_shared_by_two_addresses_are_counted() {
        let (u3, u4, u9) = (b"UAL123\0\0", b"UAL124\0\0", b"UAL999\0\0");
        let mut m = Measure {
            warmup_ns: 0,
            ..Measure::default()
        };
        m.push(&ev(1, 0, 0, 0, Some(u3)));
        m.push(&ev(1, 10, 0, 0, Some(u4)));
        m.push(&ev(1, 20, 0, 0, Some(u3)));
        m.push(&ev(2, 0, 0, 0, Some(u3)));
        m.push(&ev(3, 0, 0, 0, Some(u9)));
        m.push(&ev(3, 10, 0, 0, Some(u4)));
        m.push(&ev(4, 0, 100_000_000, 0, Some(u9)));
        m.push(&ev(4, 59, 100_000_000, 0, Some(u9)));
        let out = m.finish();
        assert_eq!(out.callsign_changes, 3);
        assert_eq!(out.callsign_change_backs, 1);
        // Address 2 took UAL123 while address 1 held it; address 4's UAL999 had no live holder
        // (address 3 had changed away from it first).
        assert_eq!(out.shared_callsign_reports, 1);
        assert_eq!(out.shared_callsign_distinct, 1);
    }

    // Derivation: address 1 reports UAL123 at 0 s and address 2 at 10 s, so both hold it from 10 s;
    // each is live 60 s after its last report (addresses 1 and 2 report once). Seconds 11 to 60
    // have two holders (50 s, 100 track-seconds); seconds 61 to 70 have one holder, which does not
    // show the tag. The first example is address 1 with address 2.
    #[test]
    fn a_shared_callsign_is_counted_in_track_seconds_while_both_hold_it() {
        let u3 = b"UAL123\0\0";
        let mut m = Measure::new();
        m.push(&ev(1, 0, 0, 0, Some(u3)));
        m.push(&ev(2, 10, 100_000_000, 0, Some(u3)));
        m.push(&ev(3, 100, 0, 0, None));
        let out = m.finish();
        assert_eq!((out.cs2_track_seconds, out.cs2_tracks), (100, 2));
        assert_eq!(out.examples.len(), 1);
        assert_eq!(out.examples[0].1.addresses, vec![1, 2]);
        // One report of the second address while the first held the callsign, and 100 track-seconds.
        assert_eq!(
            (out.examples[0].1.reports, out.examples[0].1.track_seconds),
            (1, 100)
        );
        assert_eq!(out.reports, 3);
        assert!((out.examples[0].1.apart_m - 1_111_949.0).abs() < 2_000.0);
    }

    // Derivation: two military addresses with UAL123, 1 km apart, are a formation and show no tag;
    // the same pair 53 km apart (0.48 degree of latitude) shows it for the 50 s of seconds 11 to 60
    // on both (100 track-seconds); a civil pair 1 km apart shows it too (100); a callsign with no
    // usable shape (TEST) shows nothing and is counted once as not usable.
    #[test]
    fn a_formation_and_an_unusable_callsign_show_no_tag() {
        let run = |a: u32, b: u32, lat_b: i32, call: &[u8; 8]| {
            let mut m = Measure::new();
            m.push(&ev(a, 0, 0, 0, Some(call)));
            m.push(&ev(b, 10, lat_b, 0, Some(call)));
            m.push(&ev(0xC0_0000, 100, 0, 0, None));
            m.finish()
        };
        let u = b"UAL123\0\0";
        let near = run(0xAE_0001, 0xAE_0002, 90_000, u);
        assert_eq!((near.cs2_track_seconds, near.cs2_tracks), (0, 0));
        let far = run(0xAE_0001, 0xAE_0002, 4_800_000, u);
        assert_eq!((far.cs2_track_seconds, far.cs2_tracks), (100, 2));
        let civil = run(0xA0_0001, 0xA0_0002, 90_000, u);
        assert_eq!((civil.cs2_track_seconds, civil.cs2_tracks), (100, 2));
        let mixed = run(0xAE_0001, 0xA0_0002, 90_000, u);
        assert_eq!(mixed.cs2_track_seconds, 100);
        let test = run(0xA0_0001, 0xA0_0002, 90_000, b"TEST\0\0\0\0");
        assert_eq!(
            (
                test.cs2_track_seconds,
                test.not_usable_reports,
                test.not_usable_callsigns
            ),
            (0, 1, 1)
        );
    }

    // Derivation: 0.0167 degree of latitude is 1,857 m, over 1 nm (1,852 m), and 0.0166 degree is
    // 1,846 m, under it. 1,857 m in 3 s is 619 m/s, over 1,000 kt (514.4 m/s), and in 4 s is 464 m/s,
    // under it. So only the first of (3 s, 1,857 m), (4 s, 1,857 m), (1 s, 1,846 m) is a jump. A report
    // with the time of the last one is not newer: its far position is no jump and is not kept, so the
    // report after it, 1 s later, is the one jump (55.6 km in 1 s) from the position kept.
    // REQ: OA-TRK-448
    #[test]
    fn a_jump_needs_over_a_nautical_mile_and_over_1000_knots_and_a_newer_report() {
        let mut m = Measure {
            warmup_ns: 0,
            ..Measure::default()
        };
        for (addr, t, lat) in [(1, 3, 167_000), (2, 4, 167_000), (3, 1, 166_000)] {
            m.push(&ev(addr, 0, 0, 0, None));
            m.push(&ev(addr, t, lat, 0, None));
        }
        assert_eq!(m.out.impossible_jumps, 1);
        for (t, lat) in [(0, 0), (1, 0), (1, 5_000_000), (2, 5_000_000)] {
            m.push(&ev(9, t, lat, 0, None));
        }
        let out = m.finish();
        assert_eq!(out.impossible_jumps, 2);
        assert_eq!(out.reports, 6 + 4);
    }

    // Derivation: UAL123, then UAL124 at 100 s, then UAL123 at 161 s is 61 s after the change, over
    // the 60 s window: two changes and no change back. The same at 160 s is 60 s, inside it: one
    // change back. Two addresses reporting one callsign 30 s apart (at 100 s and 130 s) share it; the
    // pair 70 s apart (0 s and 70 s) does not.
    // REQ: OA-TRK-448
    #[test]
    fn the_windows_of_a_change_back_and_of_a_shared_callsign_are_60_s_inclusive() {
        let (u3, u4) = (b"UAL123\0\0", b"UAL124\0\0");
        let mut m = Measure {
            warmup_ns: 0,
            ..Measure::default()
        };
        for (addr, back_at) in [(1, 161), (2, 160)] {
            m.push(&ev(addr, 0, 0, 0, Some(u3)));
            m.push(&ev(addr, 100, 0, 0, Some(u4)));
            m.push(&ev(addr, back_at, 0, 0, Some(u3)));
        }
        let out = m.out.clone();
        assert_eq!((out.callsign_changes, out.callsign_change_backs), (4, 1));
        let before = out.shared_callsign_reports;
        let w = b"DAL777\0\0";
        m.push(&ev(5, 100, 0, 0, Some(w)));
        m.push(&ev(6, 130, 0, 0, Some(w)));
        let x = b"AAL888\0\0";
        m.push(&ev(7, 0, 0, 0, Some(x)));
        m.push(&ev(8, 70, 0, 0, Some(x)));
        let out = m.finish();
        assert_eq!(out.shared_callsign_reports - before, 1);
    }

    #[test]
    fn quantiles_use_nearest_rank() {
        assert_eq!(quantiles(&[]), [0; 4]);
        assert_eq!(quantiles(&[5]), [5; 4]);
        let v: Vec<u64> = (1..=100).collect();
        assert_eq!(quantiles(&v), [50, 95, 99, 100]);
    }
}

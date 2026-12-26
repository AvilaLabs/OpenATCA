//! What the recorded reports say about every address, the truth the audit judges the blocks by
//! (OA-REG-085). A child of [`tag_audit`](super).
use super::{offset_nm, EXAMPLES, IMPOSSIBLE_KT, IMPOSSIBLE_MIN_NM, NS_PER_S};
use crate::input::{EventKind, NormalizedEvent, SourceKind};
use std::collections::{BTreeMap, BTreeSet};

/// The source time and callsign of one report.
pub(super) type RecentReport = (i64, [u8; 8]);
/// Reports kept per address for the callsign its track had taken.
pub(super) const RECENT_REPORTS: usize = 6;
/// A silence this long ends what an address had named: its track was dropped (OA-REG-085).
const NAME_SILENCE_NS: i64 = 60 * NS_PER_S;

/// The newest position report of one address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Report {
    pub(super) source_ns: i64,
    pub(super) lat_e7: i32,
    pub(super) lon_e7: i32,
    /// East and north velocity, mm/s, when the report carries one.
    pub(super) velocity: Option<(i32, i32)>,
    /// The newest the address has named.
    pub(super) callsign: Option<[u8; 8]>,
    /// The report this one replaced: its source time and position.
    pub(super) prev: Option<(i64, i32, i32)>,
    /// The source time of the address's newest report that carried a callsign.
    pub(super) call_ns: Option<i64>,
    /// The report's own position noise, one sigma per axis, metres.
    pub(super) sigma_m: u32,
}

/// What the recorded reports say about every address so far.
#[derive(Debug, Default)]
pub struct Book {
    pub(super) newest: BTreeMap<u32, Report>,
    /// The source time and callsign of each address's newest reports that named one, oldest
    /// first, at most [`RECENT_REPORTS`]: what it had named when its track last took a report.
    pub(super) recent: BTreeMap<u32, Vec<RecentReport>>,
    /// Every callsign an address has reported.
    pub(super) history: BTreeMap<u32, BTreeSet<[u8; 8]>>,
    /// Reports of one address too far from its previous report to be one aircraft (more than
    /// [`IMPOSSIBLE_KT`] over a gap of up to a minute): the address, the receipt time of the
    /// later report, its source time, the distance and the speed that implies.
    pub(super) jumps: Vec<(u32, i64, f64, f64)>,
    pub(super) jump_addresses: BTreeSet<u32>,
    pub(super) jump_total: u64,
    /// Surveillance position reports taken, and those carrying a callsign.
    pub(super) reports: u64,
    pub(super) with_callsign: u64,
}

impl Book {
    /// Takes one input event; only surveillance position reports count.
    pub fn note(&mut self, event: &NormalizedEvent) {
        let EventKind::Position {
            latitude_e7,
            longitude_e7,
            east_mmps,
            north_mmps,
            track_callsign,
            accuracy,
            ..
        } = event.kind
        else {
            return;
        };
        if event.source != SourceKind::Surveillance {
            return;
        }
        let address = event.identity.aircraft_address;
        self.reports += 1;
        self.with_callsign += u64::from(track_callsign.is_some());
        if let Some(callsign) = track_callsign {
            self.history.entry(address).or_default().insert(callsign);
        }
        let report = Report {
            source_ns: event.source_ns,
            lat_e7: latitude_e7,
            lon_e7: longitude_e7,
            velocity: accuracy.has_velocity.then_some((east_mmps, north_mmps)),
            callsign: track_callsign,
            prev: None,
            call_ns: track_callsign.map(|_| event.source_ns),
            sigma_m: accuracy.pos_sigma_mm / 1000,
        };
        let mut held = self.newest.get(&address).copied();
        if let Some(silent) = held.as_mut() {
            if report.source_ns.saturating_sub(silent.source_ns) > NAME_SILENCE_NS {
                (silent.callsign, silent.call_ns) = (None, None);
                self.recent.remove(&address);
            }
        }
        if let Some(callsign) = track_callsign {
            let recent = self.recent.entry(address).or_default();
            if !recent.iter().any(|&(ns, _)| ns == event.source_ns) {
                recent.push((event.source_ns, callsign));
                recent.sort_by_key(|&(ns, _)| ns);
                if recent.len() > RECENT_REPORTS {
                    recent.remove(0);
                }
            }
        }
        if held.is_some_and(|held| held.source_ns > report.source_ns) {
            return;
        }
        // A report that names none leaves the name as it was.
        let report = match held {
            Some(held) => Report {
                callsign: report.callsign.or(held.callsign),
                call_ns: report.call_ns.or(held.call_ns),
                ..report
            },
            None => report,
        };
        if let Some(held) = held {
            self.note_jump(address, &held, &report, event.receipt_ns);
        }
        let prev = held.map(|h| (h.source_ns, h.lat_e7, h.lon_e7));
        self.newest.insert(address, Report { prev, ..report });
    }

    fn note_jump(&mut self, address: u32, was: &Report, now: &Report, receipt_ns: i64) {
        let dt_ns = now.source_ns - was.source_ns;
        if dt_ns <= 0 || dt_ns > 60 * NS_PER_S {
            return;
        }
        let (east, north) = offset_nm((was.lat_e7, was.lon_e7), (now.lat_e7, now.lon_e7));
        let nm = oa_math::hypot(east, north);
        let kt = nm / (dt_ns as f64 * 1e-9 / 3600.0);
        if kt > IMPOSSIBLE_KT && nm >= IMPOSSIBLE_MIN_NM {
            self.jump_addresses.insert(address);
            if self.jumps.len() < EXAMPLES {
                self.jumps.push((address, receipt_ns, nm, kt));
            }
            self.jump_total += 1;
        }
    }

    /// Reports that put one address two places no aircraft could have flown between, and the
    /// distinct addresses.
    pub fn jump_counts(&self) -> (u64, usize) {
        (self.jump_total, self.jump_addresses.len())
    }

    /// The newest callsign `address` had named at or before `track_ns` (none when it had named
    /// none by then); `None` when it has named none at all.
    pub(super) fn callsign_at(&self, address: u32, track_ns: i64) -> Option<Option<[u8; 8]>> {
        let named = self.recent.get(&address)?;
        let by_then = named.iter().rev().find(|&&(ns, _)| ns <= track_ns);
        Some(by_then.map(|&(_, callsign)| callsign))
    }

    /// Whether the callsign of `address` at `track_ns` is a change that no later report had
    /// repeated: the session shows the address until one does.
    pub(super) fn changed_at(&self, address: u32, track_ns: i64) -> bool {
        let Some(named) = self.recent.get(&address) else {
            return false;
        };
        let mut by_then = named.iter().rev().filter(|&&(ns, _)| ns <= track_ns);
        matches!((by_then.next(), by_then.next()), (Some(a), Some(b)) if a.1 != b.1)
    }

    /// Addresses with a report.
    pub fn addresses(&self) -> usize {
        self.newest.len()
    }
}

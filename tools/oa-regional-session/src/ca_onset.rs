//! The conflict-alert onset ledger: what each candidate presentation rule would do on recorded
//! traffic, measured without changing anything a controller sees.
//!
//! OA-CA-012 opens an alert on its first cycle in conflict and the session presents it at once.
//! The ledger watches every open alert, frame by frame, and records the first frame at which each
//! of four rules held: the conflict confirmed for `confirm_ns` (five values tried side by side),
//! an urgent time to loss, loss now, or doubt about the evidence. The would-be presentation time
//! of one candidate is the earliest of its confirmation and the three other rules. When the
//! alert closes, one record is kept. The ledger only reads the alert tables; it writes nothing the
//! session publishes. A8: the ledger and its open table are allocated when it is enabled; the
//! per-frame update moves entries inside that capacity and allocates nothing.

use crate::surveillance::SECOND_NS;
use oa_ca::{Alert, AF_RATE_UNKNOWN, AF_SAME_AIRCRAFT, AF_SUPPRESSED};

/// The candidate confirmation times, ns: an alert in conflict this long is presented.
pub(crate) const CONFIRM_NS: [i64; 5] = [
    0,
    3 * SECOND_NS,
    6 * SECOND_NS,
    12 * SECOND_NS,
    24 * SECOND_NS,
];
const CANDIDATES: usize = CONFIRM_NS.len();
/// The time to loss at or below which an alert is urgent, seconds.
const URGENT_TTL_S: f32 = 30.0;
/// The most closed records kept; one more is counted in `records_dropped`.
const MAX_RECORDS: usize = 1 << 18;

/// One open alert's account so far. A8: plain data, one per open alert.
#[derive(Clone, Copy, Debug)]
struct Entry {
    addr_a: u32,
    addr_b: u32,
    start_ns: i64,
    end_ns: i64,
    ttl_first_s: f32,
    ttl_peak_s: f32,
    confirmed_ns: [Option<i64>; CANDIDATES],
    urgent_ns: Option<i64>,
    loss_ns: Option<i64>,
    doubt_ns: Option<i64>,
    suppressed: bool,
}

impl Entry {
    fn key(&self) -> (u32, u32, i64) {
        (self.addr_a, self.addr_b, self.start_ns)
    }

    fn record(&self, open_at_end: bool) -> OnsetRecord {
        let mut presented_ns = [None; CANDIDATES];
        for (slot, confirmed) in presented_ns.iter_mut().zip(self.confirmed_ns) {
            *slot = [confirmed, self.urgent_ns, self.loss_ns, self.doubt_ns]
                .into_iter()
                .flatten()
                .min();
        }
        OnsetRecord {
            addr_a: self.addr_a,
            addr_b: self.addr_b,
            start_ns: self.start_ns,
            end_ns: self.end_ns,
            open_at_end,
            presented_ns,
            urgent_ns: self.urgent_ns,
            loss_ns: self.loss_ns,
            doubt_ns: self.doubt_ns,
            ttl_first_s: self.ttl_first_s,
            ttl_peak_s: self.ttl_peak_s,
            suppressed: self.suppressed,
            same_aircraft: false,
        }
    }

    /// Joins `other`, the entry of the same pair under the other key, into this one, which has the
    /// earlier start (or, with equal starts, stands as it is): the later end, the more urgent time
    /// to loss, the earlier time at which each rule held, and the suppression of either.
    fn join(&mut self, other: &Entry) {
        self.end_ns = self.end_ns.max(other.end_ns);
        self.ttl_peak_s = self.ttl_peak_s.min(other.ttl_peak_s);
        for (slot, theirs) in self.confirmed_ns.iter_mut().zip(other.confirmed_ns) {
            *slot = earlier(*slot, theirs);
        }
        self.urgent_ns = earlier(self.urgent_ns, other.urgent_ns);
        self.loss_ns = earlier(self.loss_ns, other.loss_ns);
        self.doubt_ns = earlier(self.doubt_ns, other.doubt_ns);
        self.suppressed |= other.suppressed;
    }
}

/// The earlier of two times, the one that is set if only one is.
fn earlier(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// One alert's would-be presentation, as the ledger kept it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OnsetRecord {
    pub addr_a: u32,
    pub addr_b: u32,
    pub start_ns: i64,
    pub end_ns: i64,
    /// The alert was still open when the run ended (its end is the last cycle seen).
    pub open_at_end: bool,
    /// Per candidate of [`CONFIRM_NS`], the first frame time a rule held; none if none did.
    pub presented_ns: [Option<i64>; CANDIDATES],
    pub urgent_ns: Option<i64>,
    pub loss_ns: Option<i64>,
    pub doubt_ns: Option<i64>,
    pub ttl_first_s: f32,
    pub ttl_peak_s: f32,
    pub suppressed: bool,
    /// The alert lay between the old and the new key of one aircraft, and ended when the track
    /// changed key (OA-CA-072); its end is the last frame it was seen in conflict.
    pub same_aircraft: bool,
}

/// The ledger of one session: a bounded table of the open alerts and the closed records.
#[derive(Debug)]
pub(crate) struct CaOnsetLedger {
    /// Open alerts, sorted by key, at most `capacity`.
    open: Vec<Entry>,
    capacity: usize,
    records: Vec<OnsetRecord>,
    /// The most records kept; set to [`MAX_RECORDS`], lower only by the tests.
    max_records: usize,
    /// Open alerts seen while the table was full, counted once per frame they were seen.
    overflow_observations: u64,
    /// Closed alerts the table never held (it was full when they opened).
    overflow_closed: u64,
    /// Closed records past [`MAX_RECORDS`], or that could not be allocated.
    records_dropped: u64,
}

/// What a finished run kept.
#[derive(Debug, PartialEq)]
pub(crate) struct CaOnsetReport {
    pub records: Vec<OnsetRecord>,
    pub overflow_observations: u64,
    pub overflow_closed: u64,
    pub records_dropped: u64,
}

impl CaOnsetLedger {
    /// A ledger for at most `capacity` open alerts, allocated now.
    pub(crate) fn new(capacity: usize) -> Result<Self, String> {
        let mut open = Vec::new();
        open.try_reserve_exact(capacity)
            .map_err(|_| "CA onset ledger allocation refused")?;
        Ok(Self {
            open,
            capacity,
            records: Vec::new(),
            max_records: MAX_RECORDS,
            overflow_observations: 0,
            overflow_closed: 0,
            records_dropped: 0,
        })
    }

    /// The fill of the open table and of the closed records, for the fill monitor; the refused
    /// counts are the closed alerts the open table never held and the records past the limit.
    pub(crate) fn fill(&self) -> [crate::fill_monitor::FillSample; 2] {
        let sample = |used: usize, capacity: usize, refused: u64| crate::fill_monitor::FillSample {
            used: used as u64,
            capacity: capacity as u64,
            refused,
        };
        [
            sample(self.open.len(), self.capacity, self.overflow_closed),
            sample(self.records.len(), self.max_records, self.records_dropped),
        ]
    }

    /// A copy for a runtime transaction, keeping the table's capacity.
    pub(crate) fn checkpoint_clone(&self) -> Result<Self, String> {
        Ok(Self {
            open: crate::checkpoint::clone_vec(&self.open, self.open.capacity())?,
            capacity: self.capacity,
            max_records: self.max_records,
            records: crate::checkpoint::clone_vec(&self.records, self.records.capacity())?,
            overflow_observations: self.overflow_observations,
            overflow_closed: self.overflow_closed,
            records_dropped: self.records_dropped,
        })
    }

    fn position(&self, key: (u32, u32, i64)) -> Result<usize, usize> {
        self.open.binary_search_by(|entry| entry.key().cmp(&key))
    }

    /// One frame at `t_ns`, after the cycle: the alerts open now, the alerts that closed in it,
    /// and whether the cycle lost input.
    pub(crate) fn observe(
        &mut self,
        t_ns: i64,
        open: &[Alert],
        closed: &[Alert],
        lost_input: bool,
    ) {
        for alert in open {
            let key = (alert.addr_a, alert.addr_b, alert.start_ns);
            let index = match self.position(key) {
                Ok(index) => index,
                Err(index) => {
                    if self.open.len() >= self.capacity {
                        self.overflow_observations = self.overflow_observations.saturating_add(1);
                        continue;
                    }
                    self.open.insert(
                        index,
                        Entry {
                            addr_a: alert.addr_a,
                            addr_b: alert.addr_b,
                            start_ns: alert.start_ns,
                            end_ns: alert.end_ns,
                            ttl_first_s: alert.ttl_first_s,
                            ttl_peak_s: alert.ttl_peak_s,
                            confirmed_ns: [None; CANDIDATES],
                            urgent_ns: None,
                            loss_ns: None,
                            doubt_ns: None,
                            suppressed: false,
                        },
                    );
                    index
                }
            };
            let Some(entry) = self.open.get_mut(index) else {
                continue;
            };
            entry.end_ns = alert.end_ns;
            entry.ttl_first_s = alert.ttl_first_s;
            entry.ttl_peak_s = alert.ttl_peak_s;
            entry.suppressed |= alert.flags & AF_SUPPRESSED != 0;
            let in_conflict = alert.end_ns == t_ns;
            let age_ns = t_ns.saturating_sub(alert.start_ns);
            for (slot, confirm_ns) in entry.confirmed_ns.iter_mut().zip(CONFIRM_NS) {
                if slot.is_none() && in_conflict && age_ns >= confirm_ns {
                    *slot = Some(t_ns);
                }
            }
            if entry.urgent_ns.is_none() && alert.ttl_peak_s <= URGENT_TTL_S {
                entry.urgent_ns = Some(t_ns);
            }
            if entry.loss_ns.is_none() && alert.ticks_current > 0 {
                entry.loss_ns = Some(t_ns);
            }
            let doubt =
                alert.flags & AF_RATE_UNKNOWN != 0 || alert.ticks_unevaluated > 0 || lost_input;
            if entry.doubt_ns.is_none() && doubt {
                entry.doubt_ns = Some(t_ns);
            }
        }
        for alert in closed {
            // Closed by a change of key: the rename closed its entry already.
            if alert.flags & AF_SAME_AIRCRAFT != 0 {
                continue;
            }
            let key = (alert.addr_a, alert.addr_b, alert.start_ns);
            let Ok(index) = self.position(key) else {
                self.overflow_closed = self.overflow_closed.saturating_add(1);
                continue;
            };
            let mut entry = self.open.remove(index);
            entry.end_ns = alert.end_ns;
            entry.ttl_first_s = alert.ttl_first_s;
            entry.ttl_peak_s = alert.ttl_peak_s;
            entry.suppressed |= alert.flags & AF_SUPPRESSED != 0;
            self.keep(entry.record(false));
        }
    }

    /// The aircraft `old` is now `new` (OA-REG-100): the open entries follow it, in key order. An
    /// entry between the two keys is one aircraft: it closes, as a record that says so. Two entries
    /// of one pair become one, the earlier start (with equal starts, the one of the smaller
    /// original key) standing and taking the worst of both ([`Entry::join`]).
    pub(crate) fn rename_key(&mut self, old: u32, new: u32) {
        if old == new {
            return;
        }
        // From the last entry back, so that removing one leaves the indices still to visit as they are.
        for at in (0..self.open.len()).rev() {
            let Some(entry) = self.open.get(at).copied() else {
                continue;
            };
            if entry.addr_a != old && entry.addr_b != old {
                continue;
            }
            let partner = if entry.addr_a == old {
                entry.addr_b
            } else {
                entry.addr_a
            };
            if partner == new {
                self.open.remove(at);
                let mut record = entry.record(false);
                record.same_aircraft = true;
                self.keep(record);
                continue;
            }
            let renamed = Entry {
                addr_a: partner.min(new),
                addr_b: partner.max(new),
                ..entry
            };
            let standing = self
                .open
                .iter()
                .position(|e| (e.addr_a, e.addr_b) == (renamed.addr_a, renamed.addr_b));
            match standing.and_then(|j| self.open.get_mut(j)) {
                Some(kept) => {
                    let renamed_first = renamed.start_ns < kept.start_ns
                        || (renamed.start_ns == kept.start_ns && old == old.min(new));
                    if renamed_first {
                        let mut base = renamed;
                        base.join(kept);
                        *kept = base;
                    } else {
                        kept.join(&renamed);
                    }
                    self.open.remove(at);
                }
                None => {
                    if let Some(slot) = self.open.get_mut(at) {
                        *slot = renamed;
                    }
                }
            }
        }
        self.open.sort_unstable_by_key(Entry::key);
    }

    /// Keeps one closed record, or counts it dropped when the table of records is full.
    fn keep(&mut self, record: OnsetRecord) {
        if self.records.len() >= self.max_records || self.records.try_reserve(1).is_err() {
            self.records_dropped = self.records_dropped.saturating_add(1);
        } else {
            self.records.push(record);
        }
    }

    /// Ends the run: the alerts still open join the records as open at the end.
    pub(crate) fn finish(mut self) -> CaOnsetReport {
        let open = std::mem::take(&mut self.open);
        for entry in &open {
            self.keep(entry.record(true));
        }
        CaOnsetReport {
            records: self.records,
            overflow_observations: self.overflow_observations,
            overflow_closed: self.overflow_closed,
            records_dropped: self.records_dropped,
        }
    }
}

fn time_text(time: Option<i64>) -> String {
    time.map_or_else(|| "never".to_owned(), |t| t.to_string())
}

/// The columns of the onset file.
pub(crate) fn tsv_columns() -> String {
    let mut header = String::from("addr_a\taddr_b\tstart_ns\tend_ns\tstate");
    for confirm_ns in CONFIRM_NS {
        header.push_str(&format!("\tpresent_confirm_{}s_ns", confirm_ns / SECOND_NS));
    }
    header.push_str(
        "\turgent_ns\tloss_ns\tdoubt_ns\tttl_first_s\tttl_peak_s\treached_loss\tsuppressed\n",
    );
    header
}

impl CaOnsetReport {
    /// The records as `ca_onsets.tsv`: one line per alert, "never" where no rule held.
    pub(crate) fn tsv(&self) -> String {
        let mut text = format!("OA_REGIONAL_CA_ONSETS\t1\n{}", tsv_columns());
        for record in &self.records {
            text.push_str(&format!(
                "{:06x}\t{:06x}\t{}\t{}\t{}",
                record.addr_a,
                record.addr_b,
                record.start_ns,
                record.end_ns,
                if record.open_at_end {
                    "open_at_end"
                } else if record.same_aircraft {
                    "closed_same_aircraft"
                } else {
                    "closed"
                },
            ));
            for presented in record.presented_ns {
                text.push('\t');
                text.push_str(&time_text(presented));
            }
            text.push_str(&format!(
                "\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                time_text(record.urgent_ns),
                time_text(record.loss_ns),
                time_text(record.doubt_ns),
                record.ttl_first_s,
                record.ttl_peak_s,
                u8::from(record.loss_ns.is_some()),
                u8::from(record.suppressed),
            ));
        }
        text
    }

    /// The hour-summary lines. Per candidate: the alerts, the transients (closed with no rule
    /// ever holding), the delay from detection to presentation (p50, p95, maximum, nearest rank,
    /// over the alerts that were presented), and the alerts that reached loss but were presented
    /// after their first current cycle (`loss_late`, none by construction) or with a delay when
    /// loss was current at detection (`loss_at_detection_delayed`, none by construction).
    pub(crate) fn summary(&self) -> String {
        let mut text = format!(
            "ca_onset_alerts\t{}\nca_onset_open_at_end\t{}\nca_onset_overflow_observations\t{}\nca_onset_overflow_closed\t{}\nca_onset_records_dropped\t{}\n",
            self.records.len(),
            self.records.iter().filter(|r| r.open_at_end).count(),
            self.overflow_observations,
            self.overflow_closed,
            self.records_dropped,
        );
        for (index, confirm_ns) in CONFIRM_NS.into_iter().enumerate() {
            let name = format!("ca_onset_confirm_{}s", confirm_ns / SECOND_NS);
            let mut delays = Vec::new();
            let mut transients = 0u64;
            let mut loss_late = 0u64;
            let mut loss_at_detection_delayed = 0u64;
            for record in &self.records {
                match record.presented_ns.get(index).copied().flatten() {
                    Some(presented) => {
                        delays.push(presented.saturating_sub(record.start_ns));
                        if let Some(loss) = record.loss_ns {
                            if presented > loss {
                                loss_late += 1;
                            }
                            if loss == record.start_ns && presented > record.start_ns {
                                loss_at_detection_delayed += 1;
                            }
                        }
                    }
                    None if !record.open_at_end => transients += 1,
                    None => {}
                }
            }
            delays.sort_unstable();
            // Nearest rank: the smallest delay at or above `percent` of the alerts; 0 with none.
            let rank = |percent: usize| {
                delays
                    .get((delays.len() * percent).div_ceil(100).saturating_sub(1))
                    .copied()
                    .unwrap_or(0)
            };
            text.push_str(&format!(
                "{name}_alerts\t{}\n{name}_transients\t{transients}\n{name}_delay_p50_ns\t{}\n{name}_delay_p95_ns\t{}\n{name}_delay_max_ns\t{}\n{name}_loss_late\t{loss_late}\n{name}_loss_at_detection_delayed\t{loss_at_detection_delayed}\n",
                self.records.len(),
                rank(50),
                rank(95),
                delays.last().copied().unwrap_or(0),
            ));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    const S: i64 = SECOND_NS;

    /// An alert that began at `start` s, last in conflict at `end` s, with no doubt, no loss and a
    /// time to loss of 100 s.
    fn alert(start: i64, end: i64) -> Alert {
        Alert {
            addr_a: 0xa0,
            addr_b: 0xb0,
            start_ns: start * S,
            end_ns: end * S,
            peak_ns: start * S,
            ttl_first_s: 100.0,
            ttl_peak_s: 100.0,
            h_now_peak_m: 0.0,
            h_miss_peak_m: 0.0,
            min_h_miss_m: 0.0,
            min_v_miss_ft: 0.0,
            h_eff_m: 0.0,
            v_eff_ft: 0.0,
            alt_ft: 0.0,
            lat_e7: 0,
            lon_e7: 0,
            ticks_conflict: 1,
            ticks_current: 0,
            ticks_unevaluated: 0,
            flags: 0,
            ground_either: 0,
            later_ds: 0,
            area_shown: 0,
        }
    }

    // Derivation: an alert of (0xa0, 0xb0) from 10 s is observed, then 0xb0 takes the key 0x90 and
    // the alert is observed under (0x90, 0xa0): the one entry goes on, so the alert that closes
    // is one record from 10 s with its confirmations kept, not an open entry left behind and a
    // second begun. A key not in an entry changes nothing, and an equal key either.
    // REQ: OA-REG-100
    #[test]
    fn a_renamed_alert_is_one_record_from_its_first_cycle() {
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        ledger.observe(10 * S, &[alert(10, 10)], &[], false);
        ledger.observe(13 * S, &[alert(10, 13)], &[], false);
        ledger.rename_key(0xb0, 0xb0);
        ledger.rename_key(0xc0, 0x90);
        assert_eq!((ledger.open[0].addr_a, ledger.open[0].addr_b), (0xa0, 0xb0));
        ledger.rename_key(0xb0, 0x90);
        let renamed = |mut a: Alert| {
            a.addr_a = 0x90;
            a.addr_b = 0xa0;
            a
        };
        ledger.observe(14 * S, &[renamed(alert(10, 14))], &[], false);
        ledger.observe(20 * S, &[], &[renamed(alert(10, 14))], false);
        let report = ledger.finish();
        assert_eq!(report.records.len(), 1);
        let record = report.records[0];
        assert_eq!((record.addr_a, record.addr_b), (0x90, 0xa0));
        assert_eq!((record.start_ns, record.end_ns), (10 * S, 14 * S));
        // Confirmed at 0 s of age (frame 10 s) and at 3 s (13 s): the entry's own history.
        assert_eq!(record.presented_ns[0], Some(10 * S));
        assert_eq!(record.presented_ns[1], Some(13 * S));
        assert_eq!(report.overflow_closed, 0);
    }

    // Derivation: two entries of one pair after the change keep the earlier start; an entry
    // between the two keys goes.
    // REQ: OA-REG-100
    #[test]
    fn two_entries_of_one_pair_after_a_key_change_keep_the_earlier_start() {
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        let mut other = alert(12, 12);
        other.addr_a = 0x90;
        let mut third = alert(11, 11);
        third.addr_a = 0xb0;
        third.addr_b = 0xc0;
        ledger.observe(12 * S, &[alert(10, 12), other, third], &[], false);
        assert_eq!(ledger.open.len(), 3);
        ledger.rename_key(0x90, 0xa0);
        // (0xa0, 0xb0) from 10 s and (0xa0, 0xb0) from 12 s are one; (0xa0, 0xb0) is not (0xb0, 0xc0).
        let keys: Vec<(u32, u32, i64)> = ledger.open.iter().map(Entry::key).collect();
        assert_eq!(keys, [(0xa0, 0xb0, 10 * S), (0xb0, 0xc0, 11 * S)]);
        // An entry between the two keys goes.
        ledger.rename_key(0xc0, 0xb0);
        assert_eq!(ledger.open.len(), 1);
        // It closed, as a record that says so, from its own start and last frame.
        assert_eq!(ledger.records.len(), 1);
        let record = ledger.records[0];
        assert_eq!((record.addr_a, record.addr_b), (0xb0, 0xc0));
        assert_eq!((record.start_ns, record.end_ns), (11 * S, 11 * S));
        assert!(record.same_aircraft && !record.open_at_end);
    }

    // Derivation: the alert log of the frame of the change holds the alert that was between the two
    // keys, with the flag; the ledger closed its entry at the change, so it is not asked again
    // (that would count a closed alert it never held).
    // REQ: OA-REG-100
    #[test]
    fn the_close_of_the_same_aircraft_is_not_counted_twice() {
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        ledger.observe(10 * S, &[alert(10, 10)], &[], false);
        ledger.rename_key(0xa0, 0xb0);
        let mut ended = alert(10, 10);
        ended.flags |= AF_SAME_AIRCRAFT;
        ledger.observe(11 * S, &[], &[ended], false);
        let report = ledger.finish();
        assert_eq!(report.records.len(), 1);
        assert!(report.records[0].same_aircraft);
        assert_eq!(report.overflow_closed, 0);
        // The same alert closed without the flag, with no entry, is counted as it always was.
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        ledger.observe(11 * S, &[], &[alert(10, 10)], false);
        assert_eq!(ledger.finish().overflow_closed, 1);
    }

    // Derivation: of two entries of one pair the earlier start stands with the later end, the more
    // urgent time to loss, the earlier time each rule held and the suppression of either; with
    // equal starts the smaller original key's entry stands.
    // REQ: OA-REG-100
    #[test]
    fn two_entries_of_one_pair_are_joined_with_the_worst_of_both() {
        for (old, new, earlier_is_old) in
            [(0x90, 0xb0, true), (0x90, 0xb0, false), (0xb0, 0x90, true)]
        {
            let mut ledger = CaOnsetLedger::new(8).expect("ledger");
            let under = |key: u32, mut a: Alert| {
                a.addr_a = key.min(0xa0);
                a.addr_b = key.max(0xa0);
                a
            };
            let mut early = alert(10, 12);
            early.ttl_peak_s = 90.0;
            let mut late = alert(11, 15);
            late.ttl_peak_s = 20.0;
            late.ticks_current = 1;
            late.flags |= AF_SUPPRESSED;
            let (a, b) = if earlier_is_old {
                (early, late)
            } else {
                (late, early)
            };
            ledger.observe(15 * S, &[under(old, a), under(new, b)], &[], false);
            assert_eq!(ledger.open.len(), 2);
            ledger.rename_key(old, new);
            assert_eq!(ledger.open.len(), 1);
            let entry = ledger.open[0];
            assert_eq!(entry.start_ns, 10 * S);
            assert_eq!(entry.end_ns, 15 * S);
            assert_eq!(entry.ttl_peak_s, 20.0);
            assert!(entry.suppressed);
            assert_eq!(entry.loss_ns, Some(15 * S));
            // Confirmed at 0 s for the earlier alert too: the earlier time stands.
            assert_eq!(entry.confirmed_ns[0], Some(15 * S));
        }
        // Equal starts: the standing entry's first-cycle time to loss is that of the smaller key.
        for (old, new, expect) in [(0x90u32, 0xb0u32, 1.0f32), (0xb0, 0x90, 2.0)] {
            let mut ledger = CaOnsetLedger::new(8).expect("ledger");
            let mut a = alert(10, 12);
            a.addr_a = old.min(0xa0);
            a.addr_b = old.max(0xa0);
            a.ttl_first_s = 1.0;
            let mut b = alert(10, 12);
            b.addr_a = new.min(0xa0);
            b.addr_b = new.max(0xa0);
            b.ttl_first_s = 2.0;
            ledger.observe(12 * S, &[a, b], &[], false);
            ledger.rename_key(old, new);
            assert_eq!(ledger.open.len(), 1);
            assert_eq!(ledger.open[0].ttl_first_s, expect, "{old:x}->{new:x}");
        }
    }

    /// Runs a steady conflict from 10 s for `cycles` one-second frames, then a closing frame.
    fn run_steady(mutate: impl Fn(&mut Alert), cycles: i64) -> OnsetRecord {
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        for frame in 0..cycles {
            let mut a = alert(10, 10 + frame);
            mutate(&mut a);
            ledger.observe((10 + frame) * S, &[a], &[], false);
        }
        let mut last = alert(10, 10 + cycles - 1);
        mutate(&mut last);
        ledger.observe((10 + cycles + 3) * S, &[], &[last], false);
        let report = ledger.finish();
        assert_eq!(report.records.len(), 1);
        report.records[0]
    }

    // REQ: OA-REG-062
    #[test]
    fn a_one_cycle_alert_is_never_presented_above_confirm_zero() {
        let record = run_steady(|_| {}, 1);
        assert_eq!(record.presented_ns[0], Some(10 * S));
        assert!(record.presented_ns[1..].iter().all(Option::is_none));
        assert!(!record.open_at_end);
        let report = CaOnsetReport {
            records: vec![record],
            overflow_observations: 0,
            overflow_closed: 0,
            records_dropped: 0,
        };
        assert!(report
            .summary()
            .contains("ca_onset_confirm_3s_transients\t1\n"));
        assert!(report
            .summary()
            .contains("ca_onset_confirm_0s_transients\t0\n"));
        assert!(report.tsv().contains("\tnever\t"));
    }

    // REQ: OA-REG-062
    #[test]
    fn an_urgent_alert_is_presented_at_detection_for_every_candidate() {
        let record = run_steady(
            |a| {
                a.ttl_first_s = 30.0;
                a.ttl_peak_s = 30.0;
            },
            1,
        );
        assert_eq!(record.urgent_ns, Some(10 * S));
        assert_eq!(record.presented_ns, [Some(10 * S); CANDIDATES]);
        let record = run_steady(
            |a| {
                a.ttl_first_s = 30.5;
                a.ttl_peak_s = 30.5;
            },
            1,
        );
        assert_eq!(record.urgent_ns, None);
    }

    // REQ: OA-REG-062
    #[test]
    fn the_first_current_cycle_presents_for_every_candidate() {
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        for frame in 0..5 {
            let mut a = alert(10, 10 + frame);
            a.ticks_current = u32::from(frame == 3);
            ledger.observe((10 + frame) * S, &[a], &[], false);
        }
        let report = ledger.finish();
        let record = report.records[0];
        assert!(record.open_at_end);
        assert_eq!(record.loss_ns, Some(13 * S));
        assert_eq!(record.presented_ns[0], Some(10 * S));
        // Candidates 3 s and up present at the first frame at or after their time or at loss.
        assert_eq!(record.presented_ns[1], Some(13 * S));
        assert_eq!(record.presented_ns[4], Some(13 * S));
        let summary = report.summary();
        assert!(summary.contains("ca_onset_confirm_24s_loss_late\t0\n"));
        assert!(summary.contains("ca_onset_confirm_24s_loss_at_detection_delayed\t0\n"));
    }

    // REQ: OA-REG-062
    #[test]
    fn each_doubt_source_presents_at_detection() {
        for source in 0..3 {
            let mut ledger = CaOnsetLedger::new(8).expect("ledger");
            let mut a = alert(10, 10);
            match source {
                0 => a.flags |= AF_RATE_UNKNOWN,
                1 => a.ticks_unevaluated = 1,
                _ => {}
            }
            ledger.observe(10 * S, &[a], &[], source == 2);
            let record = ledger.finish().records[0];
            assert_eq!(record.doubt_ns, Some(10 * S), "source {source}");
            assert_eq!(record.presented_ns, [Some(10 * S); CANDIDATES]);
        }
        // Lost input in a later frame doubts every alert open in that frame, not before.
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        ledger.observe(10 * S, &[alert(10, 10)], &[], false);
        ledger.observe(11 * S, &[alert(10, 11)], &[], true);
        let record = ledger.finish().records[0];
        assert_eq!(record.doubt_ns, Some(11 * S));
        assert_eq!(record.presented_ns[4], Some(11 * S));
    }

    // REQ: OA-REG-062
    #[test]
    fn a_steady_conflict_is_presented_at_start_plus_confirm() {
        let record = run_steady(|_| {}, 40);
        for (presented, confirm_ns) in record.presented_ns.iter().zip(CONFIRM_NS) {
            assert_eq!(*presented, Some(10 * S + confirm_ns));
        }
        assert_eq!(record.urgent_ns, None);
        assert_eq!(record.loss_ns, None);
        // A frame that skips the exact time presents at the first frame at or after it.
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        ledger.observe(10 * S, &[alert(10, 10)], &[], false);
        ledger.observe(14 * S, &[alert(10, 14)], &[], false);
        let record = ledger.finish().records[0];
        assert_eq!(record.presented_ns[1], Some(14 * S));
        assert_eq!(record.presented_ns[2], None);
        // A kept-alive alert (end before the frame) does not confirm.
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        ledger.observe(10 * S, &[alert(10, 10)], &[], false);
        ledger.observe(20 * S, &[alert(10, 10)], &[], false);
        assert_eq!(ledger.finish().records[0].presented_ns[1], None);
    }

    // REQ: OA-REG-062
    #[test]
    fn ledger_overflow_is_counted_and_reported() {
        let mut ledger = CaOnsetLedger::new(1).expect("ledger");
        let first = alert(10, 10);
        let mut second = alert(10, 10);
        second.addr_a = 0xa1;
        ledger.observe(10 * S, &[first, second], &[], false);
        ledger.observe(11 * S, &[first, second], &[], false);
        // The second never fit: it is counted again each frame it is seen, and once when it closes.
        ledger.observe(20 * S, &[], &[second], false);
        let report = ledger.finish();
        assert_eq!(report.records.len(), 1);
        assert_eq!(report.overflow_observations, 2);
        assert_eq!(report.overflow_closed, 1);
        let summary = report.summary();
        assert!(summary.contains("ca_onset_overflow_observations\t2\n"));
        assert!(summary.contains("ca_onset_overflow_closed\t1\n"));
    }

    // REQ: OA-REG-062
    #[test]
    fn summary_counts_delays_and_open_alerts_per_candidate() {
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        // One steady alert that closes, one transient, one still open.
        let steady = |end: i64| alert(10, end);
        for t in 10..=14 {
            ledger.observe(t * S, &[steady(t)], &[], false);
        }
        let mut transient = alert(20, 20);
        transient.addr_a = 0xa1;
        ledger.observe(20 * S, &[transient], &[], false);
        ledger.observe(24 * S, &[], &[transient, steady(14)], false);
        let mut open = alert(30, 30);
        open.addr_a = 0xa2;
        ledger.observe(30 * S, &[open], &[], false);
        let report = ledger.finish();
        assert_eq!(report.records.len(), 3);
        let summary = report.summary();
        assert!(summary.contains("ca_onset_alerts\t3\n"));
        assert!(summary.contains("ca_onset_open_at_end\t1\n"));
        // At 3 s: the steady alert waited 3 s, the transient never, the open one not yet.
        assert!(summary.contains("ca_onset_confirm_3s_transients\t1\n"));
        assert!(summary.contains(&format!("ca_onset_confirm_3s_delay_max_ns\t{}\n", 3 * S)));
        assert!(summary.contains("ca_onset_confirm_0s_delay_p50_ns\t0\n"));
        let tsv = report.tsv();
        assert_eq!(
            tsv.lines().nth(1).map(str::to_owned),
            Some(tsv_columns().trim_end().to_owned())
        );
        assert_eq!(tsv.lines().count(), 5);
        assert!(tsv.contains("\topen_at_end\t"));
    }

    /// A record for the summary tests; times in seconds, `presented` per candidate.
    fn rec(start: i64, open: bool, presented: [Option<i64>; 5], loss: Option<i64>) -> OnsetRecord {
        OnsetRecord {
            addr_a: 1,
            addr_b: 2,
            start_ns: start * S,
            end_ns: start * S,
            open_at_end: open,
            presented_ns: presented.map(|p| p.map(|t| t * S)),
            urgent_ns: None,
            loss_ns: loss.map(|t| t * S),
            doubt_ns: None,
            ttl_first_s: 100.0,
            ttl_peak_s: 100.0,
            suppressed: false,
            same_aircraft: false,
        }
    }

    fn report(records: Vec<OnsetRecord>) -> CaOnsetReport {
        CaOnsetReport {
            records,
            overflow_observations: 7,
            overflow_closed: 3,
            records_dropped: 2,
        }
    }

    // REQ: OA-REG-062
    #[test]
    fn the_summary_pins_every_count_per_candidate() {
        let n = None;
        let r = report(vec![
            rec(
                0,
                false,
                [Some(0), Some(3), Some(6), Some(12), Some(24)],
                Some(0),
            ),
            rec(
                10,
                false,
                [Some(10), Some(13), Some(16), Some(22), n],
                Some(15),
            ),
            rec(20, true, [Some(20), n, n, n, n], None),
            rec(30, false, [n; 5], None),
            rec(40, false, [Some(45); 5], Some(45)),
        ]);
        let text = r.summary();
        // Per candidate: transients, p50, p95 and max delay (s), loss_late, at-detection-delayed.
        let expect = |name: &str, t: [i64; 6]| {
            let line = format!(
                "{name}_alerts\t5\n{name}_transients\t{}\n{name}_delay_p50_ns\t{}\n{name}_delay_p95_ns\t{}\n{name}_delay_max_ns\t{}\n{name}_loss_late\t{}\n{name}_loss_at_detection_delayed\t{}\n",
                t[0],
                t[1] * S,
                t[2] * S,
                t[3] * S,
                t[4],
                t[5]
            );
            assert!(text.contains(&line), "{name}\n{text}");
        };
        expect("ca_onset_confirm_0s", [1, 0, 5, 5, 0, 0]);
        expect("ca_onset_confirm_3s", [1, 3, 5, 5, 1, 1]);
        expect("ca_onset_confirm_6s", [1, 6, 6, 6, 2, 1]);
        expect("ca_onset_confirm_12s", [1, 12, 12, 12, 2, 1]);
        expect("ca_onset_confirm_24s", [2, 5, 24, 24, 1, 1]);
        assert!(text.starts_with(
            "ca_onset_alerts\t5\nca_onset_open_at_end\t1\nca_onset_overflow_observations\t7\nca_onset_overflow_closed\t3\nca_onset_records_dropped\t2\n"
        ));
    }

    // REQ: OA-REG-062
    #[test]
    fn nearest_rank_percentiles_sit_on_the_right_element() {
        // Delays 1..=n seconds, shuffled; nearest rank is ceil(n * p / 100), one-based.
        for (n, p50, p95) in [
            (1, 1, 1),
            (2, 1, 2),
            (7, 4, 7),
            (10, 5, 10),
            (20, 10, 19),
            (21, 11, 20),
            (100, 50, 95),
        ] {
            let records = (0..n)
                .rev()
                .map(|k| rec(0, false, [Some(k + 1), None, None, None, None], None))
                .collect();
            let text = report(records).summary();
            let get = |field: &str| {
                text.lines()
                    .find_map(|l| l.strip_prefix(&format!("ca_onset_confirm_0s_{field}\t")))
                    .and_then(|v| v.parse::<i64>().ok())
                    .expect(field)
            };
            assert_eq!(get("delay_p50_ns"), p50 * S, "n={n}");
            assert_eq!(get("delay_p95_ns"), p95 * S, "n={n}");
            assert_eq!(get("delay_max_ns"), n * S, "n={n}");
        }
        // No presented alert: every delay is zero.
        let text = report(vec![rec(0, false, [None; 5], None)]).summary();
        assert!(text.contains("ca_onset_confirm_0s_delay_p50_ns\t0\nca_onset_confirm_0s_delay_p95_ns\t0\nca_onset_confirm_0s_delay_max_ns\t0\n"));
        let text = report(vec![]).summary();
        assert!(text.contains("ca_onset_alerts\t0\n"));
        assert!(text.contains("ca_onset_confirm_24s_delay_max_ns\t0\n"));
    }

    // REQ: OA-REG-062
    #[test]
    fn suppression_is_kept_once_seen_and_only_for_the_suppression_flag() {
        let at = |flags: u16, end: i64| {
            let mut a = alert(10, end);
            a.flags = flags;
            a
        };
        // Open alert: none, another flag, then the suppression flag, then clear again.
        for (flags, want) in [(0, false), (AF_RATE_UNKNOWN, false), (AF_SUPPRESSED, true)] {
            let mut ledger = CaOnsetLedger::new(4).expect("ledger");
            ledger.observe(10 * S, &[at(flags, 10)], &[], false);
            assert_eq!(ledger.finish().records[0].suppressed, want, "{flags}");
        }
        let mut ledger = CaOnsetLedger::new(4).expect("ledger");
        ledger.observe(10 * S, &[at(AF_SUPPRESSED, 10)], &[], false);
        ledger.observe(11 * S, &[at(0, 11)], &[], false);
        assert!(ledger.finish().records[0].suppressed);
        // Closing flags: set at close, other flag at close, and cleared at close after a suppression.
        for (before, closing, want) in [
            (0, AF_SUPPRESSED, true),
            (0, AF_RATE_UNKNOWN, false),
            (0, 0, false),
            (AF_SUPPRESSED, 0, true),
        ] {
            let mut ledger = CaOnsetLedger::new(4).expect("ledger");
            ledger.observe(10 * S, &[at(before, 10)], &[], false);
            ledger.observe(20 * S, &[], &[at(closing, 10)], false);
            assert_eq!(
                ledger.finish().records[0].suppressed,
                want,
                "{before} {closing}"
            );
        }
    }

    // REQ: OA-REG-062
    #[test]
    fn the_record_table_is_bounded_and_overflow_is_counted_at_close_and_at_the_end() {
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        ledger.max_records = 2;
        let keyed = |k: u32| {
            let mut a = alert(10, 10);
            a.addr_a = k;
            a
        };
        let all: Vec<Alert> = (1..=3).map(keyed).collect();
        ledger.observe(10 * S, &all, &[], false);
        ledger.observe(20 * S, &[], &all, false);
        // Two kept, the third dropped; a fourth still open at the end is dropped too.
        ledger.observe(30 * S, &[keyed(4)], &[], false);
        let report = ledger.finish();
        assert_eq!(report.records.len(), 2);
        assert_eq!(report.records_dropped, 2);
        assert_eq!(report.records[0].addr_a, 1);
        assert_eq!(report.records[1].addr_a, 2);
        // Exactly full is not a drop.
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        ledger.max_records = 2;
        ledger.observe(10 * S, &all[..2], &[], false);
        ledger.observe(20 * S, &[], &all[..2], false);
        let report = ledger.finish();
        assert_eq!((report.records.len(), report.records_dropped), (2, 0));
    }

    // REQ: OA-REG-062
    #[test]
    fn finish_orders_open_alerts_by_key_and_marks_them_open() {
        let mut ledger = CaOnsetLedger::new(8).expect("ledger");
        let mut late = alert(10, 12);
        late.addr_a = 0x20;
        let mut early = alert(10, 12);
        early.addr_a = 0x10;
        let mut closed = alert(5, 5);
        closed.addr_a = 0x30;
        ledger.observe(5 * S, &[closed], &[], false);
        ledger.observe(10 * S, &[late, early], &[], false);
        ledger.observe(12 * S, &[], &[closed], false);
        let report = ledger.finish();
        let keys: Vec<(u32, bool, i64)> = report
            .records
            .iter()
            .map(|r| (r.addr_a, r.open_at_end, r.end_ns))
            .collect();
        assert_eq!(
            keys,
            vec![
                (0x30, false, 5 * S),
                (0x10, true, 12 * S),
                (0x20, true, 12 * S)
            ]
        );
        assert_eq!(report.records_dropped, 0);
    }

    // REQ: OA-REG-062
    #[test]
    fn a_freed_slot_and_a_returning_pair_are_separate_alerts() {
        let mut ledger = CaOnsetLedger::new(1).expect("ledger");
        ledger.observe(10 * S, &[alert(10, 10)], &[], false);
        ledger.observe(20 * S, &[], &[alert(10, 10)], false);
        // The slot is free again: the same pair starting anew is tracked, not an overflow.
        ledger.observe(30 * S, &[alert(30, 30)], &[], false);
        let report = ledger.finish();
        assert_eq!(report.overflow_observations, 0);
        assert_eq!(report.overflow_closed, 0);
        assert_eq!(report.records.len(), 2);
        assert_eq!(
            (report.records[0].start_ns, report.records[0].open_at_end),
            (10 * S, false)
        );
        assert_eq!(
            (report.records[1].start_ns, report.records[1].open_at_end),
            (30 * S, true)
        );
        assert_eq!(report.records[1].presented_ns[0], Some(30 * S));
    }

    // REQ: OA-REG-062
    #[test]
    fn the_ledger_table_does_not_allocate_after_it_is_made() {
        let mut ledger = CaOnsetLedger::new(4).expect("ledger");
        let pointer = ledger.open.as_ptr();
        for t in 10..30 {
            let mut alerts = Vec::new();
            for k in 0..4u32 {
                let mut a = alert(10, t);
                a.addr_a = 0xa0 + k;
                alerts.push(a);
            }
            ledger.observe(t * S, &alerts, &[], false);
        }
        assert_eq!(ledger.open.as_ptr(), pointer);
        assert_eq!(ledger.open.len(), 4);
    }
}

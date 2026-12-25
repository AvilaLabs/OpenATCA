//! The table of holds and the operations on it.

use crate::list::{write_due, write_stack};

mod state;
use crate::{
    AuditOp, AuditRecord, Config, ConfigError, Counts, Due, Efc, FixId, Hold, HoldEntry,
    HoldRecord, Leg, Refusal, StackEntry, Turn, MAX_CONFIG_NS, MAX_HOLDS,
};
pub use state::{hold_table_decode, hold_table_encode};

/// The holds, one per flight, with their versions.
///
/// One counter in the table gives the versions: every accepted enter, amend, EFC revision and
/// EFC withdrawal takes the next number, starting at 1, and that number is the hold's version. A
/// number is never given twice in a table's life, so a caller holding the version of a hold
/// that was cancelled cannot change a later hold of the same flight.
///
/// Kept sorted by flight handle, so nothing depends on the order holds were entered in. All
/// storage is inline; nothing allocates. A vacated slot is reset, so two tables with the same
/// holds are equal in every slot.
#[derive(Debug, Clone)]
// A7.2: one per controller room, not a hot record, size guard waived
pub struct HoldTable {
    config: Config,
    holds: [Hold; MAX_HOLDS],
    len: usize,
    /// The last version given; 0 before the first write.
    last_version: u64,
    counts: Counts,
}

const BLANK: Hold = Hold {
    record: HoldRecord {
        flight: 0,
        fix: [0; 8],
        course_deg: 0,
        turn: Turn::Right,
        leg: Leg::TimeS(0),
        altitude_ft: None,
        efc: Efc::NotStated,
        entered_by: 0,
        entered_ns: 0,
        changed_by: 0,
        changed_ns: 0,
    },
    version: 0,
};

fn record_of(e: &HoldEntry, principal: u64, time_ns: i64) -> HoldRecord {
    HoldRecord {
        flight: e.flight,
        fix: e.fix,
        course_deg: e.course_deg,
        turn: e.turn,
        leg: e.leg,
        altitude_ft: e.altitude_ft,
        efc: e.efc,
        entered_by: principal,
        entered_ns: time_ns,
        changed_by: principal,
        changed_ns: time_ns,
    }
}

impl HoldTable {
    /// An empty table with the limits the caller gives, or the first fault in them.
    pub fn new(config: Config) -> Result<HoldTable, ConfigError> {
        if config.efc_warn_ns <= 0 {
            return Err(ConfigError::EfcWarnNotPositive);
        }
        if config.efc_warn_ns > MAX_CONFIG_NS {
            return Err(ConfigError::EfcWarnTooLarge);
        }
        if config.max_efc_ahead_ns <= 0 {
            return Err(ConfigError::MaxEfcAheadNotPositive);
        }
        if config.max_efc_ahead_ns > MAX_CONFIG_NS {
            return Err(ConfigError::MaxEfcAheadTooLarge);
        }
        Ok(HoldTable {
            config,
            holds: [BLANK; MAX_HOLDS],
            len: 0,
            last_version: 0,
            counts: Counts::ZERO,
        })
    }

    /// The limits this table was built with.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// How many holds the table holds.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the table holds none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The counts of accepted operations and of refusals.
    pub fn counts(&self) -> &Counts {
        &self.counts
    }

    /// The hold of `flight` with its version.
    pub fn get(&self, flight: u64) -> Option<Hold> {
        let ix = self.find(flight).ok()?;
        self.holds.get(ix).copied()
    }

    /// Whether `other` has the same config, the same holds in every slot and the same version
    /// counter. The counts are not compared.
    pub fn same_state(&self, other: &HoldTable) -> bool {
        self.config == other.config
            && self.len == other.len
            && self.holds == other.holds
            && self.last_version == other.last_version
    }

    fn live(&self) -> &[Hold] {
        self.holds.get(..self.len).unwrap_or(&[])
    }

    fn find(&self, flight: u64) -> Result<usize, usize> {
        self.live()
            .binary_search_by_key(&flight, |h| h.record.flight)
    }

    fn refuse<T>(&mut self, reason: Refusal) -> Result<T, Refusal> {
        self.counts.note(reason);
        Err(reason)
    }

    fn done(&mut self, audit: AuditRecord) -> Result<AuditRecord, Refusal> {
        self.counts.accept();
        Ok(audit)
    }

    /// The EFC checks, against the time of the operation: after it, and not too far ahead.
    fn check_efc(&self, efc: Efc, time_ns: i64) -> Result<(), Refusal> {
        if let Efc::At(at) = efc {
            if at <= time_ns {
                return Err(Refusal::EfcNotAfterEntry);
            }
            if at.saturating_sub(time_ns) > self.config.max_efc_ahead_ns {
                return Err(Refusal::EfcTooFarAhead);
            }
        }
        Ok(())
    }

    /// The field checks of an entry, in the order of [`Refusal`]. `prior` is the EFC of the hold
    /// being amended; an EFC equal to it is kept without further checks.
    fn check_entry(&self, e: &HoldEntry, time_ns: i64, prior: Option<Efc>) -> Result<(), Refusal> {
        if e.fix == [0; 8] {
            return Err(Refusal::FixNotStated);
        }
        if e.course_deg == 0 || e.course_deg > 360 {
            return Err(Refusal::CourseOutOfRange);
        }
        if matches!(e.leg, Leg::TimeS(0) | Leg::DistanceTenthNm(0)) {
            return Err(Refusal::LegZero);
        }
        if matches!(prior, Some(Efc::At(_))) && e.efc == Efc::NotStated {
            return Err(Refusal::EfcLostByAmend);
        }
        // An amendment that keeps the stored EFC is not checked against the time, so a hold
        // whose EFC has passed can still be amended.
        if prior == Some(e.efc) {
            return Ok(());
        }
        self.check_efc(e.efc, time_ns)
    }

    /// The number the next accepted write takes, or `VersionExhausted` when none is left.
    fn next_version(&self) -> Result<u64, Refusal> {
        self.last_version
            .checked_add(1)
            .ok_or(Refusal::VersionExhausted)
    }

    /// Finds the hold, checks the version and that `time_ns` is not before its last write.
    /// `next` asks for the counter to have a later number to give (every operation but cancel).
    fn locate(
        &self,
        flight: u64,
        expected_version: u64,
        time_ns: i64,
        next: bool,
    ) -> Result<(usize, Hold), Refusal> {
        let ix = self.find(flight).map_err(|_| Refusal::UnknownHold)?;
        let h = *self.holds.get(ix).ok_or(Refusal::UnknownHold)?;
        if h.version != expected_version {
            return Err(Refusal::StaleVersion);
        }
        if next && self.last_version == u64::MAX {
            return Err(Refusal::VersionExhausted);
        }
        if time_ns < h.record.changed_ns {
            return Err(Refusal::TimeWentBack);
        }
        Ok((ix, h))
    }

    /// Enters a hold at the next version of the table. A flight with a hold already is refused, never replaced.
    pub fn enter(
        &mut self,
        entry: &HoldEntry,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        match self.try_enter(entry, principal, time_ns) {
            Ok(a) => self.done(a),
            Err(r) => self.refuse(r),
        }
    }

    fn try_enter(
        &mut self,
        e: &HoldEntry,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let at = match self.find(e.flight) {
            Ok(_) => return Err(Refusal::HoldAlreadyExists),
            Err(at) => at,
        };
        let version = self.next_version()?;
        self.check_entry(e, time_ns, None)?;
        if self.len >= MAX_HOLDS {
            return Err(Refusal::TableFull);
        }
        let record = record_of(e, principal, time_ns);
        // `at <= len < MAX_HOLDS`, so both ranges are inside the array.
        self.holds.copy_within(at..self.len, at.saturating_add(1));
        if let Some(slot) = self.holds.get_mut(at) {
            *slot = Hold { record, version };
        }
        self.len = self.len.saturating_add(1);
        self.last_version = version;
        Ok(AuditRecord {
            op: AuditOp::Enter,
            flight: e.flight,
            before: None,
            after: Some(record),
            version_before: 0,
            version_after: version,
            principal,
            time_ns,
        })
    }

    /// Replaces the whole record of the flight in `entry`, if `expected_version` is current. An
    /// EFC that is stated is never dropped by omission: use [`Self::withdraw_efc`].
    pub fn amend(
        &mut self,
        entry: &HoldEntry,
        expected_version: u64,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let r = self.try_amend(entry, expected_version, principal, time_ns);
        self.finish(r)
    }

    fn try_amend(
        &mut self,
        e: &HoldEntry,
        expected_version: u64,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let (ix, old) = self.locate(e.flight, expected_version, time_ns, true)?;
        self.check_entry(e, time_ns, Some(old.record.efc))?;
        let record = HoldRecord {
            entered_by: old.record.entered_by,
            entered_ns: old.record.entered_ns,
            ..record_of(e, principal, time_ns)
        };
        Ok(self.replace(ix, old, record, AuditOp::Amend))
    }

    /// Sets the EFC of the flight's hold, if `expected_version` is current. Everything else in the
    /// record stays; who and when are the caller's.
    pub fn revise_efc(
        &mut self,
        flight: u64,
        expected_version: u64,
        efc_ns: i64,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let r = self.try_revise(flight, expected_version, efc_ns, principal, time_ns);
        self.finish(r)
    }

    fn try_revise(
        &mut self,
        flight: u64,
        expected_version: u64,
        efc_ns: i64,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let (ix, old) = self.locate(flight, expected_version, time_ns, true)?;
        self.check_efc(Efc::At(efc_ns), time_ns)?;
        let record = HoldRecord {
            efc: Efc::At(efc_ns),
            changed_by: principal,
            changed_ns: time_ns,
            ..old.record
        };
        Ok(self.replace(ix, old, record, AuditOp::ReviseEfc))
    }

    /// Removes the EFC of the flight's hold, if `expected_version` is current and it has one.
    pub fn withdraw_efc(
        &mut self,
        flight: u64,
        expected_version: u64,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let r = self.try_withdraw(flight, expected_version, principal, time_ns);
        self.finish(r)
    }

    fn try_withdraw(
        &mut self,
        flight: u64,
        expected_version: u64,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let (ix, old) = self.locate(flight, expected_version, time_ns, true)?;
        if old.record.efc == Efc::NotStated {
            return Err(Refusal::NothingToWithdraw);
        }
        let record = HoldRecord {
            efc: Efc::NotStated,
            changed_by: principal,
            changed_ns: time_ns,
            ..old.record
        };
        Ok(self.replace(ix, old, record, AuditOp::WithdrawEfc))
    }

    /// Removes the flight's hold, if `expected_version` is current. The hold is returned in the
    /// audit record and is gone from the table.
    pub fn cancel(
        &mut self,
        flight: u64,
        expected_version: u64,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let r = self.try_cancel(flight, expected_version, principal, time_ns);
        self.finish(r)
    }

    fn try_cancel(
        &mut self,
        flight: u64,
        expected_version: u64,
        principal: u64,
        time_ns: i64,
    ) -> Result<AuditRecord, Refusal> {
        let (ix, old) = self.locate(flight, expected_version, time_ns, false)?;
        // `ix < len`, so the range is inside the array.
        self.holds.copy_within(ix.saturating_add(1)..self.len, ix);
        self.len = self.len.saturating_sub(1);
        if let Some(slot) = self.holds.get_mut(self.len) {
            *slot = BLANK;
        }
        Ok(AuditRecord {
            op: AuditOp::Cancel,
            flight,
            before: Some(old.record),
            after: None,
            version_before: old.version,
            version_after: old.version,
            principal,
            time_ns,
        })
    }

    fn finish(&mut self, r: Result<AuditRecord, Refusal>) -> Result<AuditRecord, Refusal> {
        match r {
            Ok(a) => self.done(a),
            Err(e) => self.refuse(e),
        }
    }

    /// Writes `record` over slot `ix` at the next version. Nothing here can refuse.
    fn replace(&mut self, ix: usize, old: Hold, record: HoldRecord, op: AuditOp) -> AuditRecord {
        let next = self.last_version.saturating_add(1);
        self.last_version = next;
        if let Some(slot) = self.holds.get_mut(ix) {
            *slot = Hold {
                record,
                version: next,
            };
        }
        AuditRecord {
            op,
            flight: record.flight,
            before: Some(old.record),
            after: Some(record),
            version_before: old.version,
            version_after: next,
            principal: record.changed_by,
            time_ns: record.changed_ns,
        }
    }

    /// Every hold once in `out[..n]`, in the order passed (longest first), due (soonest first), no
    /// EFC (earliest entered first), ahead (soonest first); ties by flight handle. Returns `n`.
    /// Refuses, writing nothing, when `now_ns` is before a hold's last change or `out` is
    /// shorter than the table. Never truncates.
    pub fn due_list(&mut self, now_ns: i64, out: &mut [Due]) -> Result<usize, Refusal> {
        let warn = self.config.efc_warn_ns;
        match write_due(self.live(), now_ns, warn, out) {
            Ok(n) => Ok(n),
            Err(r) => self.refuse(r),
        }
    }

    /// The holds at `fix` in `out[..n]`, ascending by altitude, those with none last, ties by
    /// flight handle. Holds at one stated altitude are all listed and flagged. Returns `n`.
    /// Refuses, writing nothing, when the fix is not stated or `out` is too short.
    pub fn stack(&mut self, fix: &FixId, out: &mut [StackEntry]) -> Result<usize, Refusal> {
        match write_stack(self.live(), fix, out) {
            Ok(n) => Ok(n),
            Err(r) => self.refuse(r),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // The one refusal that no sequence of operations can reach in a test: the counter cannot be
    // counted to `u64::MAX`, so it is set directly.
    // REQ: OA-FLT-055
    #[test]
    fn an_exhausted_counter_refuses_every_write_but_a_cancel() {
        let mut t = HoldTable::new(Config {
            efc_warn_ns: 10,
            max_efc_ahead_ns: 100,
        })
        .unwrap();
        let e = |flight| HoldEntry {
            flight,
            fix: [1; 8],
            course_deg: 90,
            turn: Turn::Right,
            leg: Leg::TimeS(60),
            altitude_ft: None,
            efc: Efc::NotStated,
        };
        t.enter(&e(1), 1, 0).unwrap();
        t.last_version = u64::MAX - 1;
        let a = t.revise_efc(1, 1, 5, 1, 0).unwrap();
        assert_eq!((a.version_before, a.version_after), (1, u64::MAX));
        assert_eq!(t.get(1).unwrap().version, u64::MAX);
        let before = t.clone();
        assert_eq!(
            t.amend(&e(1), u64::MAX, 1, 0),
            Err(Refusal::VersionExhausted)
        );
        assert_eq!(
            t.revise_efc(1, u64::MAX, 6, 1, 0),
            Err(Refusal::VersionExhausted)
        );
        assert_eq!(
            t.withdraw_efc(1, u64::MAX, 1, 0),
            Err(Refusal::VersionExhausted)
        );
        assert_eq!(t.enter(&e(2), 1, 0), Err(Refusal::VersionExhausted));
        assert!(t.same_state(&before));
        assert_eq!(t.counts().refused(Refusal::VersionExhausted), 4);
        // An enter that already exists, or has a bad field, is named by its place in the order:
        // the existing hold first, then the exhausted counter, then the fields.
        assert_eq!(t.enter(&e(1), 1, 0), Err(Refusal::HoldAlreadyExists));
        let bad = HoldEntry {
            fix: [0; 8],
            ..e(2)
        };
        assert_eq!(t.enter(&bad, 1, 0), Err(Refusal::VersionExhausted));
        // Unknown and stale are named before exhausted, time after it.
        assert_eq!(t.amend(&e(9), 1, 1, 0), Err(Refusal::UnknownHold));
        assert_eq!(t.amend(&e(1), 3, 1, 0), Err(Refusal::StaleVersion));
        assert_eq!(
            t.amend(&e(1), u64::MAX, 1, -1),
            Err(Refusal::VersionExhausted)
        );
        // A cancel needs no new number and still works; the counter stays where it was.
        let a = t.cancel(1, u64::MAX, 1, 0).unwrap();
        assert_eq!((a.version_before, a.version_after), (u64::MAX, u64::MAX));
        assert!(t.is_empty());
        assert_eq!(t.enter(&e(1), 1, 0), Err(Refusal::VersionExhausted));
    }

    // REQ: OA-FLT-054
    #[test]
    fn a_cancel_resets_the_vacated_slot() {
        let mut t = HoldTable::new(Config {
            efc_warn_ns: 10,
            max_efc_ahead_ns: 100,
        })
        .unwrap();
        let e = |flight| HoldEntry {
            flight,
            fix: [1; 8],
            course_deg: 90,
            turn: Turn::Right,
            leg: Leg::TimeS(60),
            altitude_ft: Some(3000),
            efc: Efc::NotStated,
        };
        t.enter(&e(1), 1, 0).unwrap();
        t.enter(&e(2), 1, 0).unwrap();
        t.cancel(1, 1, 1, 0).unwrap();
        assert_eq!(t.holds[1], BLANK);
        assert_eq!(t.holds[0].record.flight, 2);
        assert_eq!(t.last_version, 2);
    }
}

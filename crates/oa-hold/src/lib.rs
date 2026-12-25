#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-hold: the pure core of the table of holds and the list a controller needs from it. Class:
//! core (RULESET B1, B7). A library only: nothing here is wired to a session or a display.
//!
//! * A hold is an aircraft told to hold at a fix. [`HoldTable`] records what the controller
//!   entered: the fix, the inbound course, the turn, the leg, the altitude if one was stated and
//!   the expect-further-clearance (EFC) time if one was given.
//! * It sends nothing and decides no clearance. It says who is holding where and what is due.
//! * [`HoldTable::due_list`] lists every hold with how long is left to its EFC; [`HoldTable::stack`]
//!   lists the holds at one fix by altitude.
//!
//! No time limit, leg time or altitude band of any order is written here. Every such limit is a
//! field of [`Config`], which the caller must give and which [`HoldTable::new`] checks. The only
//! numbers in this crate are our own limits, named as such below.
//!
//! Identifiers have the form `oa-sector-plan` uses: a flight is a `u64` handle, a fix is eight
//! bytes and an all-zero fix is "not stated" there and is not accepted here. Times are
//! nanoseconds in an `i64`. Only the writer of the state (OA-REG-152) allocates; nothing here
//! reads a clock or a file, uses a float, or panics on any input.

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("the core crates support 64-bit targets only, so that usize is 64 bits everywhere");

mod list;
mod table;

pub use table::{hold_table_decode, hold_table_encode, HoldTable};

/// The most holds in one table. Our own limit, not an FAA value. A hold is one record of about
/// eighty bytes, so the table is about eighty kilobytes. Work per call is at most
/// `MAX_HOLDS * log(MAX_HOLDS)`.
pub const MAX_HOLDS: usize = 1024;

/// The largest value either config field may take, one day in nanoseconds. Our own sanity bound,
/// not an FAA value.
pub const MAX_CONFIG_NS: i64 = 86_400_000_000_000;

/// A fix, in the eight-byte form of `oa-flight`'s owner field. All zero means "not stated".
pub type FixId = [u8; 8];

/// The limits the caller must give. There are no defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: configuration, size guard waived
pub struct Config {
    /// An EFC nearer than this (and not yet passed) is [`DueState::Due`]. In `1..=MAX_CONFIG_NS`.
    pub efc_warn_ns: i64,
    /// An EFC further ahead than this, at the time of the operation, is refused. In
    /// `1..=MAX_CONFIG_NS`.
    pub max_efc_ahead_ns: i64,
}

/// Why a [`Config`] was refused. Checked in the order listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// `efc_warn_ns` is zero or negative.
    EfcWarnNotPositive,
    /// `efc_warn_ns` is over [`MAX_CONFIG_NS`].
    EfcWarnTooLarge,
    /// `max_efc_ahead_ns` is zero or negative.
    MaxEfcAheadNotPositive,
    /// `max_efc_ahead_ns` is over [`MAX_CONFIG_NS`].
    MaxEfcAheadTooLarge,
}

/// The direction of the turns. Always stated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Right,
    Left,
}

/// The leg of the pattern, as the controller stated it. Zero is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leg {
    TimeS(u16),
    DistanceTenthNm(u16),
}

/// The expect-further-clearance time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Efc {
    /// The time, in nanoseconds on the caller's clock.
    At(i64),
    NotStated,
}

/// What the controller entered for one hold. The table adds who and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct HoldEntry {
    pub flight: u64,
    pub fix: FixId,
    /// The inbound course in whole degrees, `1..=360`.
    pub course_deg: u16,
    pub turn: Turn,
    pub leg: Leg,
    /// Feet. `None` means none was stated; it is never stored as zero.
    pub altitude_ft: Option<i32>,
    pub efc: Efc,
}

/// One hold as the table keeps it. `entered_by` and `entered_ns` are the principal and time of
/// the `enter` and never change, so they say when the hold began. `changed_by` and `changed_ns`
/// are those of the last accepted write; they equal the entry at first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct HoldRecord {
    pub flight: u64,
    pub fix: FixId,
    pub course_deg: u16,
    pub turn: Turn,
    pub leg: Leg,
    pub altitude_ft: Option<i32>,
    pub efc: Efc,
    pub entered_by: u64,
    pub entered_ns: i64,
    pub changed_by: u64,
    pub changed_ns: i64,
}

/// A record with its version. The table has one counter: every accepted enter, amendment, EFC
/// revision or EFC withdrawal takes the next number, from 1, and that number is the hold's
/// version. A number is never given twice in a table's life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Hold {
    pub record: HoldRecord,
    pub version: u64,
}

/// What an accepted operation was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOp {
    Enter,
    Amend,
    ReviseEfc,
    WithdrawEfc,
    Cancel,
}

/// What one accepted operation did, as data. The caller writes it where it keeps audit records;
/// this crate writes it nowhere. `before` is `None` for an enter and `after` is `None` for a
/// cancel. The version before an enter is 0, and after it is the number the enter took. For a
/// cancel they are equal: it takes no number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct AuditRecord {
    pub op: AuditOp,
    pub flight: u64,
    pub before: Option<HoldRecord>,
    pub after: Option<HoldRecord>,
    pub version_before: u64,
    pub version_after: u64,
    pub principal: u64,
    pub time_ns: i64,
}

/// Where a hold stands against its EFC at a given time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DueState {
    /// No EFC was stated.
    NoEfc,
    /// The EFC is more than `efc_warn_ns` ahead; `ns` is how far.
    Ahead { ns: i64 },
    /// The EFC is ahead by `0 < ns <= efc_warn_ns`.
    Due { ns: i64 },
    /// Now is at or past the EFC; `ns` is how long ago, 0 or more.
    Passed { ns: i64 },
}

/// One line of the due list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Due {
    pub flight: u64,
    pub fix: FixId,
    pub altitude_ft: Option<i32>,
    pub efc: Efc,
    pub entered_ns: i64,
    pub state: DueState,
}

impl Due {
    /// An unused slot to fill a caller's slice with. Only the first `n` entries returned by
    /// [`HoldTable::due_list`] mean anything.
    pub const BLANK: Due = Due {
        flight: 0,
        fix: [0; 8],
        altitude_ft: None,
        efc: Efc::NotStated,
        entered_ns: 0,
        state: DueState::NoEfc,
    };
}

/// Whether a hold shares its altitude with another at the same fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackFlag {
    Alone,
    /// Another hold at this fix has the same stated altitude. Both are listed.
    SharedAltitude,
}

/// One line of a stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct StackEntry {
    pub flight: u64,
    pub altitude_ft: Option<i32>,
    pub efc: Efc,
    pub flag: StackFlag,
}

impl StackEntry {
    /// An unused slot to fill a caller's slice with.
    pub const BLANK: StackEntry = StackEntry {
        flight: 0,
        altitude_ft: None,
        efc: Efc::NotStated,
        flag: StackFlag::Alone,
    };
}

/// The reason a call was refused. Each has its own count in [`Counts`]. A call is checked in the
/// order the variants are listed, skipping the checks that do not apply to it, and the first that
/// applies is the one returned. A refusal changes nothing but its count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Amend, revise, withdraw or cancel: the flight has no hold.
    UnknownHold,
    /// The expected version is not the hold's current one.
    StaleVersion,
    /// The table's version counter is at `u64::MAX`, so a write has no number to take. Not checked
    /// for cancel, which takes none. For an enter it is checked after `HoldAlreadyExists` and
    /// before the field checks, though it is listed here with the others.
    VersionExhausted,
    /// The time is before the hold's `changed_ns`.
    TimeWentBack,
    /// Withdraw: the hold has no EFC to withdraw.
    NothingToWithdraw,
    /// Enter: the flight already has a hold. Amend it instead.
    HoldAlreadyExists,
    /// The fix is all zero.
    FixNotStated,
    /// The course is not in `1..=360`.
    CourseOutOfRange,
    /// The leg is zero.
    LegZero,
    /// Amend: the hold has an EFC and the new record states none. Use `withdraw_efc`.
    EfcLostByAmend,
    /// The EFC is at or before the time of the operation. An amendment that leaves the EFC as it
    /// is is not checked for this or for `EfcTooFarAhead`.
    EfcNotAfterEntry,
    /// The EFC is further ahead of the time of the operation than `max_efc_ahead_ns`.
    EfcTooFarAhead,
    /// Enter: the table already holds [`MAX_HOLDS`] holds.
    TableFull,
    /// `due_list`: now is before some hold's `changed_ns` (which is never before its `entered_ns`).
    NowBeforeLastChange,
    /// `due_list` or `stack`: the slice is shorter than the list. Nothing was written.
    OutputTooShort,
}

/// The number of [`Refusal`] variants.
pub const REFUSAL_COUNT: usize = 15;

/// Every reason, in the order of [`Refusal`] and of [`Counts::refused`].
pub const REFUSALS: [Refusal; REFUSAL_COUNT] = [
    Refusal::UnknownHold,
    Refusal::StaleVersion,
    Refusal::VersionExhausted,
    Refusal::TimeWentBack,
    Refusal::NothingToWithdraw,
    Refusal::HoldAlreadyExists,
    Refusal::FixNotStated,
    Refusal::CourseOutOfRange,
    Refusal::LegZero,
    Refusal::EfcLostByAmend,
    Refusal::EfcNotAfterEntry,
    Refusal::EfcTooFarAhead,
    Refusal::TableFull,
    Refusal::NowBeforeLastChange,
    Refusal::OutputTooShort,
];

impl Refusal {
    /// The slot of this reason in [`Counts::refused`].
    pub const fn index(self) -> usize {
        match self {
            Refusal::UnknownHold => 0,
            Refusal::StaleVersion => 1,
            Refusal::VersionExhausted => 2,
            Refusal::TimeWentBack => 3,
            Refusal::NothingToWithdraw => 4,
            Refusal::HoldAlreadyExists => 5,
            Refusal::FixNotStated => 6,
            Refusal::CourseOutOfRange => 7,
            Refusal::LegZero => 8,
            Refusal::EfcLostByAmend => 9,
            Refusal::EfcNotAfterEntry => 10,
            Refusal::EfcTooFarAhead => 11,
            Refusal::TableFull => 12,
            Refusal::NowBeforeLastChange => 13,
            Refusal::OutputTooShort => 14,
        }
    }
}

/// How many operations were accepted and how many calls were refused for each reason. Counts
/// saturate at `u64::MAX`. A query (`due_list`, `stack`) that succeeds is not counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Counts {
    /// Accepted enter, amend, revise, withdraw and cancel.
    pub accepted: u64,
    pub refused: [u64; REFUSAL_COUNT],
}

impl Counts {
    pub const ZERO: Counts = Counts {
        accepted: 0,
        refused: [0; REFUSAL_COUNT],
    };

    /// The count for one reason.
    pub fn refused(&self, reason: Refusal) -> u64 {
        self.refused.get(reason.index()).copied().unwrap_or(0)
    }

    pub(crate) fn note(&mut self, reason: Refusal) {
        if let Some(c) = self.refused.get_mut(reason.index()) {
            *c = c.saturating_add(1);
        }
    }

    pub(crate) fn accept(&mut self) {
        self.accepted = self.accepted.saturating_add(1);
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    // REQ: OA-FLT-054
    #[test]
    fn counts_saturate_and_each_reason_has_its_own_slot() {
        let mut c = Counts::ZERO;
        c.refused[Refusal::StaleVersion.index()] = u64::MAX - 1;
        c.note(Refusal::StaleVersion);
        assert_eq!(c.refused(Refusal::StaleVersion), u64::MAX);
        c.note(Refusal::StaleVersion);
        assert_eq!(c.refused(Refusal::StaleVersion), u64::MAX);
        for r in REFUSALS {
            if r != Refusal::StaleVersion {
                assert_eq!(c.refused(r), 0);
            }
        }
        for (i, r) in REFUSALS.iter().enumerate() {
            assert_eq!(r.index(), i);
            c.note(*r);
        }
        assert_eq!(c.refused(Refusal::OutputTooShort), 1);
        assert_eq!(c.refused(Refusal::UnknownHold), 1);
        c.accepted = u64::MAX;
        c.accept();
        assert_eq!(c.accepted, u64::MAX);
        c.accepted = 4;
        c.accept();
        assert_eq!(c.accepted, 5);
    }
}

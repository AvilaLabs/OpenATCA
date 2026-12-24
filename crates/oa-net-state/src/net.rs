//! The state of each safety net (**core**, B1, B2), M5 design rule 1: a net always says what state
//! it is in. Each net reports its state every cycle with the time; the table keeps the last report.
//! A net that stops reporting is unavailable, never silently running: a report older than the
//! staleness limit reads as `Unavailable(StateStale)`, and a net that has never reported as
//! `Unavailable(NeverReported)`. (Ueberlingen, 2002: conflict alert off in a fallback mode and
//! nothing said so; BFU recommendation 10/2004.)
//!
//! "Inhibited" is not reported by a net: it is derived from the inhibition table (at least one
//! inhibition in force for the net), so a net cannot claim it and an inhibition cannot be hidden.

mod bytes;
pub use bytes::{state_table_decode, state_table_encode};

use crate::inhibit::{inhibits_in_force, suppressed_overflow_net, InhibitTable, TimeNs};

/// Number of safety nets.
pub const NET_COUNT: usize = 4;

/// The safety nets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NetId {
    ConflictAlert = 0,
    Msaw = 1,
    AreaProximity = 2,
    ApproachPath = 3,
}

/// Every net, in display order.
pub const NETS: [NetId; NET_COUNT] = [
    NetId::ConflictAlert,
    NetId::Msaw,
    NetId::AreaProximity,
    NetId::ApproachPath,
];

/// The net's position in tables indexed by net.
pub fn net_index(n: NetId) -> usize {
    n as usize
}

/// The name shown to a controller (the font has capitals, digits and a few marks).
pub fn net_name(n: NetId) -> &'static str {
    match n {
        NetId::ConflictAlert => "CONFLICT ALERT",
        NetId::Msaw => "MSAW",
        NetId::AreaProximity => "AREA PROXIMITY",
        NetId::ApproachPath => "APPROACH PATH",
    }
}

/// Why a net is degraded or unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    /// The cycle's work budget ran out: `count` is what was not evaluated (rule 5).
    BudgetExceeded = 1,
    /// The altimeter setting was refused as stale or missing (MSAW below the transition level).
    AltimeterRefused = 2,
    /// Surveillance for the area is lost or too old.
    SurveillanceLost = 3,
    /// Altitude data are missing for `count` tracks (rule 4).
    AltitudeMissing = 4,
    /// A required adaptation or terrain input is missing or refused.
    InputMissing = 5,
    /// Maintenance or a fallback mode.
    Maintenance = 6,
    /// The net's last report is older than the staleness limit. Set by the table, not by a net.
    StateStale = 7,
    /// The net has never reported. Set by the table.
    NeverReported = 8,
    /// The report is dated after the time of the query. Set by the table.
    TimeInconsistent = 9,
    /// Suppressions on the net were lost because the suppressed-alert log was full: what an
    /// inhibition hid is no longer fully recorded. Set by the table, not by a net.
    SuppressionLogFull = 10,
    /// A track's horizontal uncertainty radius was invalid or exceeded the configured cap and was
    /// held to that cap.
    RadiusCapped = 11,
    /// The net runs on development settings, not facility minima (a session without an issued
    /// adaptation package). Set by the session that owns the settings, not by a net.
    DevelopmentParameters = 12,
    /// The net's cycle failed and the service stays failed until it is rebuilt: its evaluation can
    /// no longer be relied on. The session that owns the service carries the kind of the failure.
    CycleFailed = 13,
    /// Obstacle (DOF) lines were refused while reading the data: those obstacles are missing from
    /// the floor. `count` is the number of lines refused. Set by the session that loaded them.
    ObstacleRejected = 14,
    /// The obstacle file is out of date (or not yet in force) for the session's date. Set by the
    /// session that owns the data.
    ObstacleOutOfDate = 15,
    /// Terrain tiles were not loaded: refused at setup (past the tile budget, void or unreadable) or
    /// needed by an adapted area and absent from the terrain directory. Aircraft over them have no
    /// terrain floor. `count` is the number of tiles. Set by the session that loaded them.
    TerrainNotLoaded = 16,
}

/// Every reason, in code order.
pub const REASONS: [Reason; 16] = [
    Reason::BudgetExceeded,
    Reason::AltimeterRefused,
    Reason::SurveillanceLost,
    Reason::AltitudeMissing,
    Reason::InputMissing,
    Reason::Maintenance,
    Reason::StateStale,
    Reason::NeverReported,
    Reason::TimeInconsistent,
    Reason::SuppressionLogFull,
    Reason::RadiusCapped,
    Reason::DevelopmentParameters,
    Reason::CycleFailed,
    Reason::ObstacleRejected,
    Reason::ObstacleOutOfDate,
    Reason::TerrainNotLoaded,
];

/// Slots of a per-reason table: indexed by the reason's code, so one more than the largest code.
const REASON_SLOTS: usize = 17;

/// The position of a reason in a per-reason table.
fn reason_slot(r: Reason) -> usize {
    r as usize
}

/// The text of a reason: the cause and the step, at most 43 characters, so that the longest banner
/// line (119 characters) fits its buffer.
pub fn reason_text(r: Reason) -> &'static str {
    match r {
        Reason::BudgetExceeded => "BUDGET EXCEEDED - REPORT TO TECHNICIAN",
        Reason::AltimeterRefused => "ALTIMETER REFUSED - REPORT TO TECHNICIAN",
        Reason::SurveillanceLost => "SURVEILLANCE LOST - REPORT TO TECHNICIAN",
        Reason::AltitudeMissing => "ALTITUDE MISSING - REPORT TO TECHNICIAN",
        Reason::InputMissing => "INPUT MISSING - REPORT TO TECHNICIAN",
        Reason::Maintenance => "MAINTENANCE - REPORT TO TECHNICIAN",
        Reason::StateStale => "STATE STALE - REPORT TO TECHNICIAN",
        Reason::NeverReported => "NEVER REPORTED - REPORT TO TECHNICIAN",
        Reason::TimeInconsistent => "STATE DATED AHEAD - REPORT TO TECHNICIAN",
        Reason::SuppressionLogFull => "SUPPRESSION LOG FULL - REPORT TO TECHNICIAN",
        Reason::RadiusCapped => "UNCERTAINTY CAPPED - REPORT TO TECHNICIAN",
        // The 43-character limit leaves no room to add "not facility minima".
        Reason::DevelopmentParameters => "DEVELOPMENT SETTINGS - REPORT TO TECHNICIAN",
        Reason::CycleFailed => "CYCLE FAILED - REPORT TO TECHNICIAN",
        Reason::ObstacleRejected => "OBSTACLES REJECTED - REPORT TO TECHNICIAN",
        Reason::ObstacleOutOfDate => "OBSTACLE OUT OF DATE - REPORT TO TECHNICIAN",
        Reason::TerrainNotLoaded => "TERRAIN NOT LOADED - REPORT TO TECHNICIAN",
    }
}

/// The area a degradation affects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Whole,
    /// A polygon id of the adaptation.
    Polygon(u32),
}

/// What a net reports each cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetReport {
    Running,
    /// Running with a shortfall: reason, area, and count of affected items. The count may be work
    /// left unevaluated or input items that were missing, rejected, or altered.
    Degraded {
        reason: Reason,
        area: Area,
        count: u32,
    },
    Unavailable {
        reason: Reason,
    },
}

/// A net's state as shown: its report (after the staleness rule) or, for a running net with an
/// inhibition in force, `Inhibited`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetState {
    Running,
    Degraded {
        reason: Reason,
        area: Area,
        count: u32,
    },
    Inhibited,
    Unavailable {
        reason: Reason,
    },
}

/// One net at one time: its state, the inhibitions in force on it (also shown when it is degraded
/// or unavailable) and the age of the state (`None` when it has never reported or is dated in the
/// future).
// A7.2: cold struct, size guard waived (four per frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetStatus {
    pub net: NetId,
    pub state: NetState,
    pub inhibitions: u32,
    pub age_ns: Option<i64>,
    /// The other degradations in force beside the one `state` names: every latched reason (see
    /// [`state_latch`]) and a suppression log that lost entries. Empty unless degraded.
    pub also: AlsoReasons,
}

/// The counts of the degraded reasons in force besides the one a [`NetState`] names, by reason.
/// A count of zero is a reason not in force. Plain data (A1).
// A7.2: cold struct, size guard waived (four per frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlsoReasons {
    counts: [u32; REASON_SLOTS],
}

impl AlsoReasons {
    /// No other reason.
    pub const NONE: AlsoReasons = AlsoReasons {
        counts: [0; REASON_SLOTS],
    };

    /// The reasons given with their counts; a reason given twice takes the larger count, one with
    /// a count of zero is not in force.
    pub fn of(items: &[(Reason, u32)]) -> AlsoReasons {
        let mut a = AlsoReasons::NONE;
        for &(r, c) in items {
            if let Some(slot) = a.counts.get_mut(reason_slot(r)) {
                *slot = (*slot).max(c);
            }
        }
        a
    }

    /// The count of `r`, zero when it is not in force.
    pub fn count(&self, r: Reason) -> u32 {
        self.counts.get(reason_slot(r)).copied().unwrap_or(0)
    }

    /// Number of reasons in force.
    pub fn len(&self) -> usize {
        self.counts.iter().filter(|&&c| c > 0).count()
    }

    /// True if no reason is in force.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The first reason in force by code, with its count.
    fn first(&self) -> Option<(Reason, u32)> {
        self.iter().next()
    }

    fn clear(&mut self, r: Reason) {
        if let Some(c) = self.counts.get_mut(reason_slot(r)) {
            *c = 0;
        }
    }

    /// The reasons in force with their counts, in code order.
    pub fn iter(&self) -> impl Iterator<Item = (Reason, u32)> + '_ {
        REASONS
            .iter()
            .map(|&r| (r, self.count(r)))
            .filter(|&(_, c)| c > 0)
    }
}

/// True if the net is anything but plainly running: the display must say so.
pub fn status_needs_banner(s: &NetStatus) -> bool {
    s.state != NetState::Running
}

#[derive(Clone, Copy, Debug)]
// A7.2: cold struct, size guard waived (four per facility).
struct Slot {
    report: NetReport,
    at_ns: TimeNs,
    reported: bool,
    /// The last report offered was refused as dated too far ahead; cleared by the next accepted one.
    bad_time: bool,
}

/// The last report of each net and the staleness limit. Fixed size; no allocation.
// A7.2: cold struct, size guard waived (one per facility).
#[derive(Clone, Debug)]
pub struct StateTable {
    slots: [Slot; NET_COUNT],
    stale_limit_ns: i64,
    /// A report may be dated at most this far after the report-time clock.
    future_horizon_ns: i64,
    /// Standing degradations by net and reason (see [`state_latch`]); zero is not in force.
    latched: [[u32; REASON_SLOTS]; NET_COUNT],
    rejected: u32,
    future_rejected: u32,
    backdated_applied: u32,
}

/// Why a state table or report was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateError {
    /// The staleness limit must be positive and is supplied by the configuration (no default).
    BadStaleLimit,
    /// The future horizon must not be negative and is supplied by the configuration.
    BadHorizon,
    /// The report is dated before the net's previous report and is not worse than it.
    TimeBackwards,
    /// The report is dated further ahead of the report-time clock than the horizon allows.
    TimeAhead,
}

/// A table with the staleness limit and the future horizon from the configuration (neither has a
/// default). Every net starts as never reported.
pub fn state_table_new(
    stale_limit_ns: i64,
    future_horizon_ns: i64,
) -> Result<StateTable, StateError> {
    if stale_limit_ns <= 0 {
        return Err(StateError::BadStaleLimit);
    }
    if future_horizon_ns < 0 {
        return Err(StateError::BadHorizon);
    }
    Ok(StateTable {
        slots: [Slot {
            report: NetReport::Running,
            at_ns: 0,
            reported: false,
            bad_time: false,
        }; NET_COUNT],
        stale_limit_ns,
        future_horizon_ns,
        latched: [[0; REASON_SLOTS]; NET_COUNT],
        rejected: 0,
        future_rejected: 0,
        backdated_applied: 0,
    })
}

/// How bad a report is: running 0, degraded 1, unavailable 2.
fn severity(r: &NetReport) -> u8 {
    match r {
        NetReport::Running => 0,
        NetReport::Degraded { .. } => 1,
        NetReport::Unavailable { .. } => 2,
    }
}

/// Records a net's report dated `at_ns`, offered at `now_ns` on the report-time clock.
///
/// * Dated more than the horizon after `now_ns`: refused and counted, and the net reads
///   `Unavailable(TimeInconsistent)` until a valid report arrives. The stored report is untouched,
///   so one bad timestamp cannot lock the net out.
/// * Dated before the stored report: a report that is worse than the stored one (unavailable over
///   degraded over running) replaces its state at once and keeps the later timestamp, so a late
///   bad news is never lost; any other backdated report is refused and counted.
/// * Otherwise it replaces the stored report.
pub fn state_report(
    t: &mut StateTable,
    net: NetId,
    report: NetReport,
    at_ns: TimeNs,
    now_ns: TimeNs,
) -> Result<(), StateError> {
    let horizon = t.future_horizon_ns;
    let Some(slot) = t.slots.get_mut(net_index(net)) else {
        return Ok(());
    };
    if at_ns > now_ns.saturating_add(horizon) {
        slot.bad_time = true;
        t.future_rejected = t.future_rejected.saturating_add(1);
        return Err(StateError::TimeAhead);
    }
    if slot.reported && at_ns < slot.at_ns {
        if severity(&report) > severity(&slot.report) {
            slot.report = report;
            slot.bad_time = false;
            t.backdated_applied = t.backdated_applied.saturating_add(1);
            return Ok(());
        }
        t.rejected = t.rejected.saturating_add(1);
        return Err(StateError::TimeBackwards);
    }
    *slot = Slot {
        report,
        at_ns,
        reported: true,
        bad_time: false,
    };
    Ok(())
}

/// Holds `reason` in force on `net` for the life of the table, with `count` of what it affects:
/// every later status of the net is degraded and names it, whatever the net reports each cycle
/// and whatever else is degraded (the reasons are shown together). A reason is never lifted. The
/// count is the largest given, so the call is repeated each cycle without growing it. A count of
/// zero holds nothing. For a standing condition of the session's data.
pub fn state_latch(t: &mut StateTable, net: NetId, reason: Reason, count: u32) {
    if let Some(c) = t
        .latched
        .get_mut(net_index(net))
        .and_then(|row| row.get_mut(reason_slot(reason)))
    {
        *c = (*c).max(count);
    }
}

/// Like [`state_latch`] but adds `count` to what is held, for a loss counted a cycle at a time
/// (saturating at `u32::MAX`).
pub fn state_latch_add(t: &mut StateTable, net: NetId, reason: Reason, count: u32) {
    if count == 0 {
        return;
    }
    if let Some(c) = t
        .latched
        .get_mut(net_index(net))
        .and_then(|row| row.get_mut(reason_slot(reason)))
    {
        *c = (*c).saturating_add(count);
    }
}

/// The count held for `reason` on `net` by [`state_latch`] and [`state_latch_add`]; zero if none.
pub fn state_latched(t: &StateTable, net: NetId, reason: Reason) -> u32 {
    t.latched
        .get(net_index(net))
        .and_then(|row| row.get(reason_slot(reason)))
        .copied()
        .unwrap_or(0)
}

/// Reports refused, dated before the stored one without being worse, or too far ahead.
pub fn state_rejected(t: &StateTable) -> u32 {
    t.rejected.saturating_add(t.future_rejected)
}

/// Reports refused as dated too far ahead of the report-time clock.
pub fn state_future_rejected(t: &StateTable) -> u32 {
    t.future_rejected
}

/// Backdated reports that were worse than the stored one and replaced its state.
pub fn state_backdated_applied(t: &StateTable) -> u32 {
    t.backdated_applied
}

/// The staleness limit, nanoseconds.
pub fn state_stale_limit(t: &StateTable) -> i64 {
    t.stale_limit_ns
}

/// The status of `net` at `now_ns`. A report older than the limit (strictly: an age equal to the
/// limit is still current) is `Unavailable(StateStale)`; a net whose last offered report was
/// refused as dated too far ahead is `Unavailable(TimeInconsistent)`; never reported is `Unavailable(NeverReported)`; a report dated
/// after `now_ns` is `Unavailable(TimeInconsistent)`. A running net with an inhibition in force is
/// `Inhibited`. Every degradation in force is carried: the one the net reports, and in
/// [`NetStatus::also`] each latched reason ([`state_latch`]) and a suppression log that lost
/// entries; a running net with any of them reads degraded, naming the first by code. Work: one pass
/// over the inhibition table.
pub fn net_status(st: &StateTable, inh: &InhibitTable, net: NetId, now_ns: TimeNs) -> NetStatus {
    let inhibitions = inhibits_in_force(inh, net, now_ns);
    let unavailable = |reason, age_ns| NetStatus {
        net,
        state: NetState::Unavailable { reason },
        inhibitions,
        age_ns,
        also: AlsoReasons::NONE,
    };
    let Some(slot) = st.slots.get(net_index(net)) else {
        return unavailable(Reason::NeverReported, None);
    };
    if slot.bad_time {
        return unavailable(Reason::TimeInconsistent, None);
    }
    if !slot.reported {
        return unavailable(Reason::NeverReported, None);
    }
    let Some(age) = now_ns.checked_sub(slot.at_ns) else {
        return unavailable(Reason::TimeInconsistent, None);
    };
    if age < 0 {
        return unavailable(Reason::TimeInconsistent, None);
    }
    if age > st.stale_limit_ns {
        return unavailable(Reason::StateStale, Some(age));
    }
    // Every degradation in force is shown together: the latched ones, and suppressions lost on this
    // net since the log was last cleared, whatever else the net reports.
    let mut standing = AlsoReasons {
        counts: st
            .latched
            .get(net_index(net))
            .copied()
            .unwrap_or([0; REASON_SLOTS]),
    };
    let lost = u32::try_from(suppressed_overflow_net(inh, net)).unwrap_or(u32::MAX);
    if let Some(c) = standing
        .counts
        .get_mut(reason_slot(Reason::SuppressionLogFull))
    {
        *c = (*c).max(lost);
    }
    let (state, also) = match slot.report {
        NetReport::Running => match standing.first() {
            Some((reason, count)) => {
                standing.clear(reason);
                (
                    NetState::Degraded {
                        reason,
                        area: Area::Whole,
                        count,
                    },
                    standing,
                )
            }
            None if inhibitions > 0 => (NetState::Inhibited, AlsoReasons::NONE),
            None => (NetState::Running, AlsoReasons::NONE),
        },
        NetReport::Degraded {
            reason,
            area,
            count,
        } => {
            // The same reason held and reported: one entry, the larger count.
            let held = standing.count(reason);
            standing.clear(reason);
            (
                NetState::Degraded {
                    reason,
                    area,
                    count: count.max(held),
                },
                standing,
            )
        }
        NetReport::Unavailable { reason } => (NetState::Unavailable { reason }, AlsoReasons::NONE),
    };
    NetStatus {
        net,
        state,
        inhibitions,
        age_ns: Some(age),
        also,
    }
}

/// The status of every net, in [`NETS`] order.
pub fn net_statuses(st: &StateTable, inh: &InhibitTable, now_ns: TimeNs) -> [NetStatus; NET_COUNT] {
    NETS.map(|n| net_status(st, inh, n, now_ns))
}

#[cfg(kani)]
mod proofs {
    use super::*;
    use crate::inhibit::inhibits_new;

    // REQ: OA-SAF-016
    #[kani::proof]
    fn future_timestamp_refusal_is_unavailable_until_valid_recovery() {
        let stale_limit_ns: i64 = kani::any();
        let future_horizon_ns: i64 = kani::any();
        let now_ns: i64 = kani::any();
        kani::assume(stale_limit_ns > 0);
        kani::assume(future_horizon_ns >= 0);

        let last_acceptable_ns = now_ns.saturating_add(future_horizon_ns);
        let mut states = state_table_new(stale_limit_ns, future_horizon_ns).unwrap();
        let inhibits = inhibits_new();
        let before = net_status(&states, &inhibits, NetId::Msaw, now_ns);
        assert_eq!(
            before.state,
            NetState::Unavailable {
                reason: Reason::NeverReported
            }
        );

        if last_acceptable_ns < i64::MAX {
            let future_ns = last_acceptable_ns + 1;
            kani::cover!(
                last_acceptable_ns < i64::MAX,
                "representable future timestamp refused"
            );
            kani::cover!(future_ns == i64::MAX, "last representable future refused");
            assert_eq!(
                state_report(
                    &mut states,
                    NetId::Msaw,
                    NetReport::Running,
                    future_ns,
                    now_ns
                ),
                Err(StateError::TimeAhead)
            );
            assert_eq!(state_future_rejected(&states), 1);
            assert_eq!(state_rejected(&states), 1);
            kani::cover!(
                state_future_rejected(&states) == 1,
                "future refusal counted"
            );
            assert_eq!(
                net_status(&states, &inhibits, NetId::Msaw, now_ns).state,
                NetState::Unavailable {
                    reason: Reason::TimeInconsistent
                }
            );

            assert_eq!(
                state_report(&mut states, NetId::Msaw, NetReport::Running, now_ns, now_ns),
                Ok(())
            );
            let recovered = net_status(&states, &inhibits, NetId::Msaw, now_ns);
            assert_eq!(recovered.state, NetState::Running);
            assert_eq!(recovered.age_ns, Some(0));
            assert_eq!(state_future_rejected(&states), 1);
            assert_eq!(state_rejected(&states), 1);
            kani::cover!(
                recovered.state == NetState::Running,
                "valid report restores running state"
            );
        } else {
            // A saturated cutoff admits every representable timestamp, including i64::MAX.
            assert_eq!(last_acceptable_ns, i64::MAX);
            kani::cover!(
                last_acceptable_ns == i64::MAX,
                "saturated horizon admits maximum timestamp"
            );
            assert_eq!(
                state_report(
                    &mut states,
                    NetId::Msaw,
                    NetReport::Running,
                    i64::MAX,
                    now_ns
                ),
                Ok(())
            );
            let accepted = net_status(&states, &inhibits, NetId::Msaw, i64::MAX);
            assert_eq!(accepted.state, NetState::Running);
            assert_eq!(accepted.age_ns, Some(0));
            assert_eq!(state_future_rejected(&states), 0);
            assert_eq!(state_rejected(&states), 0);
        }
    }
}

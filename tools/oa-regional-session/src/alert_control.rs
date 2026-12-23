//! Operator conflict-alert controls (shell, I10): a pair suppression, a group suppression or an
//! area inhibit, and the removal of each, taken from one named principal and recorded in the audit
//! log before it takes effect. The libraries own the rules (`oa_safety::inhibit`) and the facility
//! policy comes from the issued CA preset; this module only checks the principal, asks the library,
//! appends the audit record and then applies the result.
//!
//! * A command names its principal. The registry must hold that principal, enabled, with a role
//!   that may acknowledge alerts; otherwise the command is refused unaudited (an audit record
//!   needs a valid role and the registry gave none).
//! * A command the facility policy or the tables refuse is refused with its reason and an audit
//!   record that says it was refused.
//! * An accepted command is tried on a copy of the table first. Its audit record is appended
//!   next, and only when the append succeeds does the copy replace the live table, so a control
//!   never exists without its record.
//! * Every control has a finite window starting at the command time and ends by itself; each can
//!   be removed earlier by id, which is audited the same way.

use crate::emergency_marks::{Detail, DetailField, EmergencyTable, Facts};
use crate::entry_held::{Append, Record, Sink};
use crate::surveillance::SECOND_NS;
use oa_audit_core::{Action, Checkpoint, Event, PrincipalRegistry};
use oa_safety::geom::Vertex;
use oa_safety::inhibit::{
    alert_control_expire, alert_control_remove, alert_controls_in_force, emergency_ack_create,
    emergency_acks_slice, emergency_acks_sweep, events_take, function_inhibit_create,
    function_inhibits_slice, group_suppress_create, group_suppressions, inhibit_create,
    inhibit_remove, inhibits_in_force, inhibits_slice, pair_suppress_create, pair_suppressions,
    track_inhibit_create, track_inhibits_slice, track_inhibits_sweep, volume_inhibit_create,
    AlertControlText, EmergencyAckEnded, EmergencyAckRequest, Event as InhibitEvent, EventKind,
    GroupSuppressPurpose, GroupSuppressRequest, InhibitConfig, InhibitError, InhibitRequest,
    InhibitTable, PairSuppressRequest, RemoveError, Subject, TrackCase, TrackEnded,
    TrackInhibitRequest, TrackLive, AUTHOR_BYTES, EMERGENCY_ACK_CAP, EMERGENCY_ACK_ENDED_EMPTY,
    EVENT_CAP, GROUP_TRACK_CAP, NO_DURATION_LIMIT, TRACK_ENDED_EMPTY, TRACK_INHIBIT_CAP,
};
use oa_safety::net::NetId;
use std::fmt::Write as _;
use std::path::PathBuf;

/// Characters reserved on the strip for the controls notice (the text is at most 40).
pub use oa_reference_display::setup::NOTICE_MAX_CHARS;

/// How long a control that ended stays counted on the strip: the window for its review.
pub const ENDED_NOTICE_NS: i64 = 60 * SECOND_NS;

/// How long a console pair suppression lasts: two minutes from the entry. GUESS: the function
/// suppresses "the CA/MCI display between specific aircraft for a specific alert" (JO 7110.65BB
/// 5-13-1 en route, 5-14-6 terminal), which matches one alert instance, but no duration or end
/// condition is public. The facility preset's maximum still caps it.
pub const CA_SUPPRESS_NS: i64 = 120 * SECOND_NS;

/// Ended controls held for the strip. A control past this count is lost to the record and counted
/// into the safety banner's event losses.
pub const ENDED_CAP: usize = 64;

/// Which control a command creates or removes.
// A7.2: cold enum, size guard waived; one operator command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertControlKind {
    /// One identified alert between two tracks.
    Pair,
    /// Alerts among a named set of tracks (a military special operation).
    Group,
    /// Alerts inside an area and altitude band.
    Area,
    /// Terrain warnings inside an adapted volume.
    Terrain,
    /// Terrain warnings of one aircraft, for a named case.
    TerrainAircraft,
    /// Every terrain warning of the facility.
    TerrainAll,
    /// The sound of one aircraft's emergency-code alert (row w2-69).
    Emergency,
    /// A marked emergency and its details (OA-CA-094).
    EmergencyMark,
}

impl AlertControlKind {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Pair => "pair",
            Self::Group => "group",
            Self::Area => "area",
            Self::Terrain => "terrain",
            Self::TerrainAircraft => "terrain-aircraft",
            Self::TerrainAll => "terrain-all",
            Self::Emergency => "emergency",
            Self::EmergencyMark => "emergency-mark",
        }
    }
}

/// What a command asks for.
// A7.2: cold enum, size guard waived; one operator command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlertControlRequest {
    /// Suppress the open alert between the two tracks for `duration_ns` from the command time.
    PairSuppress {
        addr_a: u32,
        addr_b: u32,
        duration_ns: i64,
    },
    /// Suppress alerts among `members` for `duration_ns`.
    GroupSuppress {
        members: Vec<u32>,
        purpose: GroupSuppressPurpose,
        duration_ns: i64,
    },
    /// Inhibit conflict alert in the polygon and the altitude band for `duration_ns`.
    AreaInhibit {
        vertices: Vec<Vertex>,
        alt_low_ft: i32,
        alt_high_ft: i32,
        duration_ns: i64,
    },
    /// Inhibit terrain warning (MSAW) in the adapted volume the facility names by `volume`. No
    /// polygon and no duration: the volume is as adapted and the inhibit ends when removed.
    TerrainVolume { volume: u32 },
    /// Inhibit the terrain warning of one aircraft for a named case. It ends when the track drops
    /// or the flight's active status ends, or when removed.
    TerrainAircraft { addr: u32, case: TrackCase },
    /// Inhibit the whole terrain warning function. The facility manager only.
    TerrainAll,
    /// Acknowledge the emergency-code alert of the aircraft at `addr` for `code` (7700, 7600, 7500
    /// or 7400): its sound stops, its alert and words stay. It ends when the alert does, so the
    /// aircraft under another code sounds again. JO 7110.65BB gives no such entry; ours.
    EmergencyAcknowledge { addr: u32, code: u16 },
    /// Mark an emergency a controller states (JO 7110.65BB 10-2-5 a) on the aircraft of the track
    /// `key`. It is acknowledged by its entry and stays until [`Self::EmergencyEnd`].
    EmergencyMark { key: u32 },
    /// Mark an emergency a controller states on the flight called `callsign`, which need not be
    /// on any track.
    EmergencyFlight {
        callsign: [u8; 8],
        /// The plan number that tells two flights of one name apart, all zero for none.
        plan: [u8; 12],
    },
    /// End the marked emergency `id`, for the command's reason: the only thing that does. It must
    /// be on the `selected` aircraft, or `named` by its callsign or key.
    EmergencyEnd {
        id: u32,
        selected: Option<u32>,
        named: Option<[u8; 8]>,
    },
    /// State one detail of the marked emergency `id` (10-2-1).
    EmergencyDetail { id: u32, detail: Detail },
    /// Set one detail of the marked emergency `id` back to not obtained.
    EmergencyClear { id: u32, field: DetailField },
    /// Move the marked emergency `id` to the aircraft of the track `key`.
    EmergencyMove { id: u32, key: u32 },
    /// The controller has checked the aircraft of the marked emergency `id`.
    EmergencyChecked { ids: Vec<u32> },
    /// The sending position has passed the marked emergency `id` to the other facility by voice.
    EmergencyPassed { id: u32, callsign: [u8; 8] },
    /// End the control `id` of `kind` now.
    Remove { kind: AlertControlKind, id: u32 },
}

impl AlertControlRequest {
    /// The number of the marked emergency a command names.
    pub(crate) fn emergency_id(&self) -> Option<u32> {
        match self {
            Self::EmergencyEnd { id, .. }
            | Self::EmergencyDetail { id, .. }
            | Self::EmergencyClear { id, .. }
            | Self::EmergencyMove { id, .. }
            | Self::EmergencyPassed { id, .. } => Some(*id),
            Self::EmergencyChecked { ids } => ids.first().copied(),
            _ => None,
        }
    }

    /// Whether the command takes effect at its own input, whatever the disk does (OA-REG-116): it
    /// adds a warning, keeps one or brings one back. Every other waits for its record. `on` is the
    /// track the marked emergency it names is on.
    pub(crate) fn at_once(&self, on: Option<u32>) -> bool {
        match self {
            Self::Remove { .. }
            | Self::EmergencyMark { .. }
            | Self::EmergencyFlight { .. }
            | Self::EmergencyDetail { .. }
            | Self::EmergencyChecked { .. } => true,
            // A mark on no track is put on one; one on another aircraft is taken off it.
            Self::EmergencyMove { key, .. } => on.is_none_or(|on| on == *key),
            Self::PairSuppress { .. }
            | Self::GroupSuppress { .. }
            | Self::AreaInhibit { .. }
            | Self::TerrainVolume { .. }
            | Self::TerrainAircraft { .. }
            | Self::TerrainAll
            | Self::EmergencyAcknowledge { .. }
            | Self::EmergencyEnd { .. }
            | Self::EmergencyClear { .. }
            | Self::EmergencyPassed { .. } => false,
        }
    }

    /// Whether `later`, entered after this command and at once, says the opposite of it, so that
    /// this one, still held, must not take effect after it. `about` is what `later` is about: the
    /// aircraft of the acknowledgment it removes, or the marked emergencies it is about; none for
    /// a control that is not in force.
    pub(crate) fn undone_by(&self, later: &Self, about: &[u32]) -> bool {
        use AlertControlKind as Kind;
        match later {
            Self::Remove { kind, .. } => match kind {
                // A group or an area can cover a pair, so a removal of any is against them all.
                Kind::Pair | Kind::Group | Kind::Area => matches!(
                    self,
                    Self::PairSuppress { .. }
                        | Self::GroupSuppress { .. }
                        | Self::AreaInhibit { .. }
                ),
                // The whole function covers a volume and an aircraft.
                Kind::Terrain | Kind::TerrainAircraft | Kind::TerrainAll => matches!(
                    self,
                    Self::TerrainVolume { .. } | Self::TerrainAircraft { .. } | Self::TerrainAll
                ),
                Kind::Emergency => match self {
                    Self::EmergencyAcknowledge { addr, .. } => {
                        about.is_empty() || about.contains(addr)
                    }
                    _ => false,
                },
                Kind::EmergencyMark => false,
            },
            // What is said of a mark keeps it, and one detail said again is not then cleared. A
            // pass by voice was made whatever is said after it.
            Self::EmergencyMark { .. }
            | Self::EmergencyFlight { .. }
            | Self::EmergencyMove { .. } => match self {
                Self::EmergencyEnd { id, .. } | Self::EmergencyMove { id, .. } => {
                    about.contains(id)
                }
                _ => false,
            },
            Self::EmergencyDetail { id: of, detail } => match self {
                Self::EmergencyEnd { id, .. } => id == of,
                Self::EmergencyClear { id, field } => id == of && *field == detail.field(),
                _ => false,
            },
            _ => false,
        }
    }

    /// Whether the command acts on the table of marked emergencies.
    pub(crate) fn of_emergency_mark(&self) -> bool {
        matches!(
            self,
            Self::EmergencyMark { .. }
                | Self::EmergencyFlight { .. }
                | Self::EmergencyEnd { .. }
                | Self::EmergencyDetail { .. }
                | Self::EmergencyClear { .. }
                | Self::EmergencyMove { .. }
                | Self::EmergencyChecked { .. }
                | Self::EmergencyPassed { .. }
        )
    }
}

/// One operator command: who, when, why, what.
// A7.2: cold struct, size guard waived; one operator command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertControlCommand {
    /// The principal that gives the command; the audit record and the control carry it.
    pub principal: u64,
    /// The command time, nanoseconds since the epoch: when the control starts.
    pub time_ns: u64,
    /// The operator's reason, at most 32 printable ASCII bytes.
    pub reason: String,
    /// The role the command claims for its principal. A claim that differs from the registry's
    /// role is refused and audited; `None` makes no claim.
    pub role: Option<oa_audit_core::Role>,
    pub request: AlertControlRequest,
}

/// The audit chain a session records its commands on: the log file, the chain position the caller
/// last saw and the principal registry. The checkpoint moves forward with each appended record.
// A7.2: cold struct, size guard waived; one per session.
pub struct AlertControlAudit {
    pub audit_log: PathBuf,
    pub checkpoint: Checkpoint,
    pub registry: PrincipalRegistry,
}

/// The `audit_sequence` of a receipt whose record is queued for the chain, not yet on it. Records
/// are numbered from 1, so 0 is no record's number.
pub const AUDIT_QUEUED: u64 = 0;

/// The `audit_sequence` of a receipt whose record could not be queued: the command took effect
/// (it brings a warning back, and never waits for the disk) and the record is counted lost.
pub const AUDIT_NOT_RECORDED: u64 = u64::MAX;

/// An accepted command.
// A7.2: cold struct, size guard waived; one per command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlertControlReceipt {
    pub kind: AlertControlKind,
    /// The control created, or the control removed.
    pub id: u32,
    /// True when a control was removed, false when one was created.
    pub removed: bool,
    pub start_ns: i64,
    /// The end of a created control; the removal instant for a removal.
    pub end_ns: i64,
    /// Sequence of the audit record appended before the command took effect, or
    /// [`AUDIT_QUEUED`] or [`AUDIT_NOT_RECORDED`] for a command that took effect without waiting
    /// for its record.
    pub audit_sequence: u64,
}

/// Why a command dated before the session clock is refused.
pub(crate) const BEFORE_CLOCK: &str =
    "the command is dated before the session clock; REPORT TO TECHNICIAN";

/// What a command came to when its record may be queued instead of appended.
pub(crate) type Ran = crate::entry_held::Pass<AlertControlReceipt>;

/// A refused command and why.
// A7.2: cold struct, size guard waived; one per refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertControlRefusal {
    pub reason: String,
    /// True when an audit record of the refusal was appended.
    pub audited: bool,
}

fn refuse(reason: impl Into<String>) -> AlertControlRefusal {
    AlertControlRefusal {
        reason: reason.into(),
        audited: false,
    }
}

/// The session's conflict-alert control policy, from the issued preset: pair and group limits and
/// the area-inhibit limits for the conflict-alert net, and the terrain net's lack of a clock limit.
/// A session without a preset has none, so every command is refused (the libraries accept nothing without a configured maximum).
pub fn policy_from_preset(preset: Option<&oa_ca::CaPreset>) -> InhibitConfig {
    let mut policy = oa_safety::inhibit::inhibit_config_none();
    if let Some(preset) = preset {
        if let Some(slot) = policy
            .max_duration_ns
            .get_mut(oa_safety::net::net_index(NetId::ConflictAlert))
        {
            *slot = preset.inhibit_max_duration_ns;
        }
        // Terrain warning has no clock limit: no source sets one (JO 7110.65BB 5-13-2, JO 7210.3EE
        // 12-6-7, EUROCONTROL MSAW-14/15), so its inhibits end by removal or their own condition.
        if let Some(slot) = policy
            .max_duration_ns
            .get_mut(oa_safety::net::net_index(NetId::Msaw))
        {
            *slot = Some(NO_DURATION_LIMIT);
        }
        policy.max_start_ahead_ns = preset.inhibit_max_start_ahead_ns;
        policy.max_extent_e7 = preset.inhibit_max_extent_e7;
        policy.max_alert_suppression_ns = preset.max_alert_suppression_ns;
        policy.allow_military_group_suppression = preset.allow_military_group_suppression;
    }
    policy
}

/// What a terrain inhibit covers, as every position is told.
// A7.2: cold enum, size guard waived; one per inhibit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishedTarget {
    /// An adapted volume, by the number the facility adapted it under.
    Volume(u32),
    /// One aircraft, by its address, and the case it was inhibited for.
    Aircraft { addr: u32, case: TrackCase },
    /// The whole terrain warning function.
    Function,
}

/// One terrain inhibit in force: what the frame carries to every position, with the principal and
/// reason it was made under (EUROCONTROL MSAW-15).
// A7.2: cold struct, size guard waived; one per inhibit in force.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedInhibit {
    pub id: u32,
    pub target: PublishedTarget,
    pub principal: u64,
    pub reason: String,
    pub start_ns: i64,
}

/// The terrain inhibits held, volumes first, then aircraft in the order they were made, then the
/// function. None has an end time.
pub fn published_terrain_inhibits(table: &InhibitTable) -> Vec<PublishedInhibit> {
    let text = |field: &[u8]| oa_safety::inhibit::text_of(field).to_owned();
    let volumes = inhibits_slice(table)
        .iter()
        .filter(|i| i.net == NetId::Msaw && i.volume != 0)
        .map(|i| PublishedInhibit {
            id: i.id,
            target: PublishedTarget::Volume(i.volume),
            principal: author_principal(&i.author),
            reason: text(&i.reason),
            start_ns: i.start_ns,
        });
    let aircraft = track_inhibits_slice(table)
        .iter()
        .filter(|i| i.net == NetId::Msaw)
        .map(|i| PublishedInhibit {
            id: i.id,
            target: PublishedTarget::Aircraft {
                addr: i.addr,
                case: i.case,
            },
            principal: author_principal(&i.author),
            reason: text(&i.reason),
            start_ns: i.start_ns,
        });
    let function = function_inhibits_slice(table)
        .filter(|i| i.net == NetId::Msaw)
        .map(|i| PublishedInhibit {
            id: i.id,
            target: PublishedTarget::Function,
            principal: author_principal(&i.author),
            reason: text(&i.reason),
            start_ns: i.start_ns,
        });
    volumes.chain(aircraft).chain(function).collect()
}

/// The strip text for the controls in force and the ones that ended in the last minute, or `None`
/// when there are none of either. Suppressions are the pair and group controls; inhibits are the
/// conflict-alert area inhibits; ended are the controls that ran out or were removed. At most 144,
/// 64 and `ENDED_CAP`, so the text is at most 40 characters.
pub fn alert_controls_text(suppressions: u32, inhibits: u32, ended: u32) -> Option<String> {
    (suppressions > 0 || inhibits > 0 || ended > 0)
        .then(|| format!("CA SUPPRESSIONS {suppressions} INHIBITS {inhibits} ENDED {ended}"))
}

/// The addresses of both aircraft of every pair whose open alert a controller suppressed and whose
/// suppression is in force at `now_ns`, sorted and without repeats: the aircraft whose data blocks
/// carry the `CI` mark. A pair counts only while its alert instance is still open, so a pair whose
/// track was lost (the alert closed) is no longer marked, and a later alert between the same two
/// aircraft is a new instance the suppression does not cover.
pub fn inhibited_addresses(table: &InhibitTable, open: &[oa_ca::Alert], now_ns: i64) -> Vec<u32> {
    let mut out = Vec::new();
    for control in pair_suppressions(table)
        .iter()
        .filter(|c| c.start_ns <= now_ns && now_ns < c.end_ns)
    {
        let live = open.iter().any(|a| {
            a.addr_a.min(a.addr_b) == control.addr_a
                && a.addr_a.max(a.addr_b) == control.addr_b
                && a.start_ns == control.alert_start_ns
        });
        if live {
            out.extend([control.addr_a, control.addr_b]);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// One control that ended: which kind, its id, and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndedControl {
    // An area inhibit is dated by the pass that found it end, a pair or group control by its end.
    pub kind: AlertControlKind,
    pub id: u32,
    pub end_ns: i64,
    /// A pair suppression that ran out or lost its alert, or an aircraft inhibit whose track
    /// dropped or whose flight's status ended, and whose end is not yet on the audit chain; `None`
    /// for every other end.
    pub audit: Option<EndAudit>,
}

/// Why a pair suppression ended without a command.
// A7.2: cold enum, size guard waived; one per ended control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// The suppression ran out at its end.
    Expired,
    /// A track of the pair is gone, so its alert closed.
    TrackLost,
    /// The alert closed with both tracks still there (the pair separated).
    AlertClosed,
}

impl EndReason {
    fn word(self) -> &'static str {
        match self {
            Self::Expired => "EXPIRED",
            Self::TrackLost => "TRACK LOST",
            Self::AlertClosed => "ALERT CLOSED",
        }
    }
}

/// The record of an end that came without a command, kept until it is on the audit chain.
// A7.2: cold enum, size guard waived; one per ended control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndAudit {
    Pair(PairEnd),
    Aircraft(TrackEnded),
    Emergency(EmergencyAckEnded),
}

/// The record of a pair suppression's end, kept until it is on the audit chain.
// A7.2: cold struct, size guard waived; one per ended control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairEnd {
    pub reason: EndReason,
    /// The principal that entered the suppression (its author).
    pub principal: u64,
    pub addr_a: u32,
    pub addr_b: u32,
    pub alert_start_ns: i64,
    pub start_ns: i64,
}

const ENDED_EMPTY: EndedControl = EndedControl {
    kind: AlertControlKind::Pair,
    id: 0,
    end_ns: 0,
    audit: None,
};

/// The controls that ended in the last `ENDED_NOTICE_NS` of session time, in the order they were
/// found. Fixed size; it never grows and nothing is allocated to fill it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndedControls {
    items: [EndedControl; ENDED_CAP],
    /// Items held. The three counters are narrow so the record keeps its size.
    len: u16,
    /// Records that failed to write on the last pass and are still pending.
    audit_failed: u16,
    /// Pair-end records that left the table without being written (record full), cumulative.
    audit_lost: u32,
}

impl EndedControls {
    pub fn new() -> Self {
        Self {
            items: [ENDED_EMPTY; ENDED_CAP],
            len: 0,
            audit_failed: 0,
            audit_lost: 0,
        }
    }

    /// The controls held, oldest found first.
    pub fn items(&self) -> &[EndedControl] {
        self.items.get(..usize::from(self.len)).unwrap_or(&[])
    }

    /// How many ended within `ENDED_NOTICE_NS` before `now_ns`.
    pub fn count(&self, now_ns: i64) -> u32 {
        let n = self
            .items()
            .iter()
            .filter(|c| now_ns.saturating_sub(c.end_ns) < ENDED_NOTICE_NS)
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// How many pair-end audit records are not on the chain: those that failed on the last pass
    /// plus those lost from the table unwritten. This is the number the strip shows.
    pub fn audit_unwritten(&self) -> u64 {
        u64::from(self.audit_failed).saturating_add(u64::from(self.audit_lost))
    }

    /// Drops what ended `ENDED_NOTICE_NS` or more before `now_ns`, except a pair end whose audit
    /// record is not yet written: that stays until it is, so it is never dropped silently.
    fn prune(&mut self, now_ns: i64) {
        let mut kept = 0usize;
        for i in 0..usize::from(self.len) {
            if let Some(c) = self.items.get(i).copied() {
                if c.audit.is_some() || now_ns.saturating_sub(c.end_ns) < ENDED_NOTICE_NS {
                    if let Some(slot) = self.items.get_mut(kept) {
                        *slot = c;
                    }
                    kept += 1;
                }
            }
        }
        self.len = u16::try_from(kept).unwrap_or(u16::MAX);
    }

    /// Holds `control`; false (and nothing held) when the record is full. A pair end whose audit
    /// record is still unwritten that does not fit is counted in `audit_lost`.
    fn push(&mut self, control: EndedControl) -> bool {
        match self.items.get_mut(usize::from(self.len)) {
            Some(slot) => {
                *slot = control;
                self.len += 1;
                true
            }
            None => {
                if control.audit.is_some() {
                    self.audit_lost = self.audit_lost.saturating_add(1);
                }
                false
            }
        }
    }

    /// Counts `n` end records that were queued and lost at the flush as unwritten, for the strip.
    pub(crate) fn add_lost(&mut self, n: u32) {
        self.audit_lost = self.audit_lost.saturating_add(n);
    }

    /// Gives up the pending records when no audit chain is held: there is nothing to write them to.
    pub(crate) fn discard_audit(&mut self) {
        for control in self.items.iter_mut().take(usize::from(self.len)) {
            control.audit = None;
        }
        self.audit_failed = 0;
    }
}

impl Default for EndedControls {
    fn default() -> Self {
        Self::new()
    }
}

/// The pair and group controls and the conflict-alert area inhibits in force at `now_ns`.
pub fn alert_control_counts(table: &InhibitTable, now_ns: i64) -> (u32, u32) {
    (
        alert_controls_in_force(table, now_ns),
        inhibits_in_force(table, NetId::ConflictAlert, now_ns),
    )
}

/// Clears what ended from the table into `ended`: the pair and group controls whose end has come
/// (then dropped from their tables), the area inhibits that expired, and the area inhibits taken
/// out by command (their review events). Run each cycle and around each command: a control that
/// stayed past its end would fill the tables and the event log, and its end would go unreviewed.
/// An end that does not fit in `ended` is counted into the table's event losses, which the safety
/// banner shows.
pub(crate) fn housekeeping(table: &mut InhibitTable, ended: &mut EndedControls, now_ns: i64) {
    housekeeping_inner(table, ended, now_ns, true, &[]);
}

/// [`housekeeping`] for the pass right after a command: the only control that ended is the one the
/// command removed, which the command's own audit record covers.
fn housekeeping_quiet(table: &mut InhibitTable, ended: &mut EndedControls, now_ns: i64) {
    housekeeping_inner(table, ended, now_ns, false, &[]);
}

/// The author text of a control as the principal that entered it (`P<id>`); 0 when it is not one.
fn author_principal(author: &[u8]) -> u64 {
    let end = author.iter().position(|&b| b == 0).unwrap_or(author.len());
    author
        .get(..end)
        .and_then(|a| core::str::from_utf8(a).ok())
        .and_then(|a| a.strip_prefix('P'))
        .and_then(|a| a.parse::<u64>().ok())
        .unwrap_or(0)
}

/// Ends the pair suppressions in force whose alert instance is no longer open at `now_ns`, and
/// returns each with why: [`EndReason::TrackLost`] when `track_alive` is false for either aircraft
/// (true for an address the cycle holds a track for), [`EndReason::AlertClosed`] otherwise. The ends
/// are taken at `now_ns`; the next [`housekeeping_ended`] pass notes them.
pub(crate) fn end_pairs_without_alert(
    table: &mut InhibitTable,
    open: &[oa_ca::Alert],
    track_alive: impl Fn(u32) -> bool,
    now_ns: i64,
) -> Vec<(u32, EndReason)> {
    let mut lost = Vec::new();
    for c in pair_suppressions(table)
        .iter()
        .filter(|c| c.start_ns <= now_ns && now_ns < c.end_ns)
    {
        let live = open.iter().any(|a| {
            a.addr_a.min(a.addr_b) == c.addr_a
                && a.addr_a.max(a.addr_b) == c.addr_b
                && a.start_ns == c.alert_start_ns
        });
        if !live {
            let both = track_alive(c.addr_a) && track_alive(c.addr_b);
            let reason = if both {
                EndReason::AlertClosed
            } else {
                EndReason::TrackLost
            };
            lost.push((c.id, reason));
        }
    }
    for (id, _) in &lost {
        let _ = alert_control_remove(table, *id, "SYSTEM", now_ns);
    }
    lost
}

/// Ends the aircraft inhibits whose track is no longer held or whose flight's active status has
/// ended (`live` has the tracks held now, with the status of each), notes each as ended with the
/// record to put on the audit chain, and returns how many ended. The sweep is the only way these
/// end besides a removal command.
pub(crate) fn end_aircraft_inhibits(
    table: &mut InhibitTable,
    ended: &mut EndedControls,
    live: &[TrackLive],
    now_ns: i64,
) -> usize {
    if track_inhibits_slice(table).is_empty() {
        return 0;
    }
    let mut out = [TRACK_ENDED_EMPTY; TRACK_INHIBIT_CAP];
    let n = track_inhibits_sweep(table, now_ns, live, &mut out);
    let mut lost = 0u64;
    for end in out.iter().take(n) {
        let control = EndedControl {
            kind: AlertControlKind::TerrainAircraft,
            id: end.id,
            end_ns: now_ns,
            audit: Some(EndAudit::Aircraft(*end)),
        };
        if !ended.push(control) {
            lost = lost.saturating_add(1);
        }
    }
    oa_safety::inhibit::events_overflow_add(table, lost);
    n
}

/// Ends the emergency acknowledgments whose alert is no longer listed (`live` has the (address,
/// code) of every emergency alert of the frame), notes each as ended with the record to put on the
/// audit chain, and returns how many ended. The sweep is the only way these end besides a removal
/// command.
pub(crate) fn end_emergency_acks(
    table: &mut InhibitTable,
    ended: &mut EndedControls,
    live: &[(u32, u16)],
    now_ns: i64,
) -> usize {
    if emergency_acks_slice(table).is_empty() {
        return 0;
    }
    let mut out = [EMERGENCY_ACK_ENDED_EMPTY; EMERGENCY_ACK_CAP];
    let n = emergency_acks_sweep(table, now_ns, live, &mut out);
    let mut lost = 0u64;
    for end in out.iter().take(n) {
        let control = EndedControl {
            kind: AlertControlKind::Emergency,
            id: end.id,
            end_ns: now_ns,
            audit: Some(EndAudit::Emergency(*end)),
        };
        if !ended.push(control) {
            lost = lost.saturating_add(1);
        }
    }
    oa_safety::inhibit::events_overflow_add(table, lost);
    n
}

/// [`housekeeping`] after [`end_pairs_without_alert`]: the ends in `lost` are noted with their
/// reason instead of as expiries.
pub(crate) fn housekeeping_ended(
    table: &mut InhibitTable,
    ended: &mut EndedControls,
    now_ns: i64,
    lost: &[(u32, EndReason)],
) {
    housekeeping_inner(table, ended, now_ns, true, lost);
}

fn housekeeping_inner(
    table: &mut InhibitTable,
    ended: &mut EndedControls,
    now_ns: i64,
    record_pairs: bool,
    lost: &[(u32, EndReason)],
) {
    ended.prune(now_ns);
    let mut lost_count = 0u64;
    let mut note = |ended: &mut EndedControls, control: EndedControl| {
        if !ended.push(control) {
            lost_count = lost_count.saturating_add(1);
        }
    };
    for c in pair_suppressions(table)
        .iter()
        .filter(|c| c.end_ns <= now_ns)
    {
        let reason = lost
            .iter()
            .find(|(id, _)| *id == c.id)
            .map_or(EndReason::Expired, |(_, r)| *r);
        note(
            ended,
            EndedControl {
                kind: AlertControlKind::Pair,
                id: c.id,
                end_ns: c.end_ns,
                audit: record_pairs.then(|| {
                    EndAudit::Pair(PairEnd {
                        reason,
                        principal: author_principal(&c.author),
                        addr_a: c.addr_a,
                        addr_b: c.addr_b,
                        alert_start_ns: c.alert_start_ns,
                        start_ns: c.start_ns,
                    })
                }),
            },
        );
    }
    for c in group_suppressions(table)
        .iter()
        .filter(|c| c.end_ns <= now_ns)
    {
        note(
            ended,
            EndedControl {
                kind: AlertControlKind::Group,
                id: c.id,
                end_ns: c.end_ns,
                audit: None,
            },
        );
    }
    alert_control_expire(table, now_ns);
    oa_safety::inhibit::inhibit_expire(table, now_ns);
    let mut events = [EVENT_EMPTY; EVENT_CAP];
    let taken = events_take(table, &mut events);
    for event in events.iter().take(taken) {
        // A creation is in the command's audit record; an expiry or a removal is the end to review.
        // An aircraft inhibit's end by track or status is noted by its own sweep, with its record.
        // An emergency acknowledgment's events are its own: a command's record has its removal and
        // its sweep has its end, and none of it is an area's.
        if event.subject != Subject::EmergencyCode
            && !matches!(
                event.kind,
                EventKind::Created | EventKind::TrackDropped | EventKind::StatusEnded
            )
        {
            note(
                ended,
                EndedControl {
                    kind: AlertControlKind::Area,
                    id: event.id,
                    end_ns: event.time_ns,
                    audit: None,
                },
            );
        }
    }
    oa_safety::inhibit::events_overflow_add(table, lost_count);
}

const EVENT_EMPTY: InhibitEvent = InhibitEvent {
    time_ns: 0,
    id: 0,
    kind: EventKind::Created,
    subject: Subject::Net(NetId::ConflictAlert),
    by: [0; AUTHOR_BYTES],
};

/// `text` as printable ASCII of at most `max` characters, anything else shown as `?`.
fn clean(text: &str, max: usize) -> String {
    text.chars()
        .take(max)
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

fn hex_list(values: impl Iterator<Item = u32>) -> String {
    let mut out = String::new();
    for (i, v) in values.enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{v:06X}");
    }
    out
}

/// What a command resolved to before the audit record is written.
struct Planned {
    kind: AlertControlKind,
    op: &'static str,
    target: String,
    detail: String,
}

fn plan(cmd: &AlertControlCommand, open: &[oa_ca::Alert], now_ns: i64) -> Planned {
    match &cmd.request {
        AlertControlRequest::PairSuppress {
            addr_a,
            addr_b,
            duration_ns,
        } => {
            let (lo, hi) = (*addr_a.min(addr_b), *addr_a.max(addr_b));
            let alert = open
                .iter()
                .find(|a| a.addr_a.min(a.addr_b) == lo && a.addr_a.max(a.addr_b) == hi);
            Planned {
                kind: AlertControlKind::Pair,
                op: "create",
                target: format!("CA-PAIR {lo:06X}/{hi:06X}"),
                detail: format!(
                    "addrs\t{lo:06X},{hi:06X}\nalert_start_ns\t{}\nstart_ns\t{now_ns}\nduration_ns\t{duration_ns}",
                    alert.map_or_else(|| "none".to_owned(), |a| a.start_ns.to_string()),
                ),
            }
        }
        AlertControlRequest::GroupSuppress {
            members,
            purpose,
            duration_ns,
        } => {
            let mut sorted = members.clone();
            sorted.sort_unstable();
            Planned {
                kind: AlertControlKind::Group,
                op: "create",
                target: format!(
                    "CA-GROUP n={} first={:06X}",
                    sorted.len(),
                    sorted.first().copied().unwrap_or(0)
                ),
                detail: format!(
                    "members\t{}\npurpose\t{purpose:?}\nstart_ns\t{now_ns}\nduration_ns\t{duration_ns}",
                    hex_list(sorted.iter().copied())
                ),
            }
        }
        AlertControlRequest::AreaInhibit {
            vertices,
            alt_low_ft,
            alt_high_ft,
            duration_ns,
        } => {
            let mut verts = String::new();
            for (i, (lat, lon)) in vertices.iter().enumerate() {
                if i > 0 {
                    verts.push(',');
                }
                let _ = write!(verts, "{lat}:{lon}");
            }
            Planned {
                kind: AlertControlKind::Area,
                op: "create",
                target: format!("CA-AREA vertices={}", vertices.len()),
                detail: format!(
                    "vertices\t{verts}\nalt_ft\t{alt_low_ft}..{alt_high_ft}\nstart_ns\t{now_ns}\nduration_ns\t{duration_ns}"
                ),
            }
        }
        AlertControlRequest::TerrainVolume { volume } => Planned {
            kind: AlertControlKind::Terrain,
            op: "create",
            target: format!("TERRAIN-VOLUME {volume}"),
            detail: format!("volume\t{volume}\nstart_ns\t{now_ns}\nend\tnone"),
        },
        AlertControlRequest::TerrainAircraft { addr, case } => Planned {
            kind: AlertControlKind::TerrainAircraft,
            op: "create",
            target: format!("TERRAIN-AIRCRAFT {addr:06X}"),
            detail: format!(
                "addr\t{addr:06X}\ncase\t{}\nstart_ns\t{now_ns}\nend\ttrack drop or status end",
                case.word()
            ),
        },
        AlertControlRequest::EmergencyAcknowledge { addr, code } => Planned {
            kind: AlertControlKind::Emergency,
            op: "create",
            target: format!("EMERGENCY-ACK {addr:06X} {code:04o}"),
            detail: format!(
                "addr\t{addr:06X}\ncode\t{code:04o}\nstart_ns\t{now_ns}\nend\talert gone"
            ),
        },
        AlertControlRequest::EmergencyMark { .. }
        | AlertControlRequest::EmergencyFlight { .. }
        | AlertControlRequest::EmergencyEnd { .. }
        | AlertControlRequest::EmergencyDetail { .. }
        | AlertControlRequest::EmergencyClear { .. }
        | AlertControlRequest::EmergencyMove { .. }
        | AlertControlRequest::EmergencyChecked { .. }
        | AlertControlRequest::EmergencyPassed { .. } => {
            planned_emergency(&cmd.request, cmd.principal, now_ns)
        }
        AlertControlRequest::TerrainAll => Planned {
            kind: AlertControlKind::TerrainAll,
            op: "create",
            target: "TERRAIN-ALL".to_owned(),
            detail: format!("start_ns\t{now_ns}\nend\tnone"),
        },
        AlertControlRequest::Remove { kind, id } => Planned {
            kind: *kind,
            op: "remove",
            target: format!("CA-REMOVE {} id={id}", kind.word()),
            detail: format!("id\t{id}\nat_ns\t{now_ns}"),
        },
    }
}

/// Why the library refused a create, in the words the controller reads. `BadAlertControl` covers
/// several causes, so the policy is read back to name the one that applies.
fn create_reason(
    error: &InhibitError,
    policy: &InhibitConfig,
    request: &AlertControlRequest,
) -> String {
    let text = match error {
        InhibitError::NoMaxConfigured => {
            if matches!(
                request,
                AlertControlRequest::TerrainVolume { .. }
                    | AlertControlRequest::TerrainAircraft { .. }
                    | AlertControlRequest::TerrainAll
            ) {
                "facility policy permits no terrain inhibit; REPORT TO TECHNICIAN"
            } else {
                "facility policy sets no area inhibit duration limit; REPORT TO TECHNICIAN"
            }
        }
        InhibitError::NoStartHorizonConfigured => {
            "facility policy sets no area inhibit start horizon; REPORT TO TECHNICIAN"
        }
        InhibitError::NoExtentConfigured => {
            "facility policy sets no area inhibit extent limit; REPORT TO TECHNICIAN"
        }
        InhibitError::EndNotAfterStart => {
            "the end is not after the start; give an end after the start"
        }
        InhibitError::StartTooFar => {
            "the start is beyond the facility start horizon; give an earlier start"
        }
        InhibitError::AreaTooLarge => {
            "the area exceeds the facility extent limit; give a smaller area"
        }
        InhibitError::EventLogFull => "the inhibit event log is full; REPORT TO TECHNICIAN",
        InhibitError::IdsExhausted | InhibitError::AlertControlIdsExhausted => {
            "control identifiers are exhausted; REPORT TO TECHNICIAN"
        }
        InhibitError::AlreadyExpired => {
            "the window has already ended; give a window that has not ended"
        }
        InhibitError::TooLong => {
            "the duration exceeds the facility maximum; give a shorter duration"
        }
        InhibitError::BadPolygon(why) => return format!("invalid area: {why}"),
        InhibitError::BadBand => "the altitude band is inverted; give the lower altitude first",
        InhibitError::EmptyReason => "a reason is required; give a reason",
        InhibitError::EmptyAuthor => "a principal is required; REPORT TO TECHNICIAN",
        InhibitError::BadText(why) => return format!("invalid text: {why}"),
        InhibitError::TableFull => "the inhibit table is full; REPORT TO TECHNICIAN",
        InhibitError::AlertControlFull => "the suppression table is full; REPORT TO TECHNICIAN",
        InhibitError::AlertControlWorkLimit => {
            "the suppression lookup budget is too small; REPORT TO TECHNICIAN"
        }
        InhibitError::NotOpenEnded => {
            "the facility policy sets a duration limit on this net; REPORT TO TECHNICIAN"
        }
        InhibitError::BadTrackAddress => "the aircraft address is zero; check the address",
        InhibitError::TrackAlreadyInhibited => {
            "that aircraft is already inhibited; remove its inhibit first"
        }
        InhibitError::TrackTableFull => "the aircraft inhibit table is full; REPORT TO TECHNICIAN",
        InhibitError::UnknownVolume => {
            "no adapted volume has that number; give a volume the facility adapted"
        }
        InhibitError::VolumeAlreadyInhibited => {
            "that volume is already inhibited; remove its inhibit first"
        }
        InhibitError::BadEmergencyCode => {
            "the code is not an emergency code; give 7700, 7600, 7500 or 7400"
        }
        InhibitError::EmergencyAlreadyAcknowledged => {
            "that aircraft's emergency alert is already acknowledged; remove it first"
        }
        InhibitError::EmergencyAckFull => {
            "the emergency acknowledgment table is full; REPORT TO TECHNICIAN"
        }
        InhibitError::FunctionAlreadyInhibited => {
            "the terrain warning function is already inhibited; remove its inhibit first"
        }
        InhibitError::BadAlertControl => {
            let duration = match request {
                AlertControlRequest::PairSuppress { duration_ns, .. }
                | AlertControlRequest::GroupSuppress { duration_ns, .. } => Some(*duration_ns),
                _ => None,
            };
            match (request, policy.max_alert_suppression_ns) {
                (_, None) => "facility policy permits no alert suppression; REPORT TO TECHNICIAN",
                (_, Some(max)) if duration.is_some_and(|d| d > max) => {
                    "the duration exceeds the facility maximum suppression; give a shorter duration"
                }
                (_, Some(_)) if duration.is_some_and(|d| d <= 0) => "the duration must be positive",
                (
                    AlertControlRequest::GroupSuppress { purpose, .. },
                    Some(_),
                ) if *purpose != GroupSuppressPurpose::MilitarySpecialOperation => {
                    "group suppression is permitted only for a military special operation"
                }
                (AlertControlRequest::GroupSuppress { .. }, Some(_))
                    if !policy.allow_military_group_suppression =>
                {
                    "facility policy does not permit group suppression; REPORT TO TECHNICIAN"
                }
                (AlertControlRequest::GroupSuppress { members, .. }, Some(_))
                    if members.len() < 2 || members.len() > GROUP_TRACK_CAP =>
                {
                    "a group needs two to 64 tracks"
                }
                (AlertControlRequest::GroupSuppress { .. }, Some(_)) => {
                    "the group has a zero or repeated track, or the same group is already suppressed; check the tracks"
                }
                _ => "the pair is invalid, or the same alert is already suppressed; check the two ids",
            }
        }
    };
    text.to_owned()
}

/// What the command did to the trial table.
struct Applied {
    id: u32,
    removed: bool,
    start_ns: i64,
    end_ns: i64,
}

/// A terrain inhibit made, which has no end time ([`oa_safety::inhibit::OPEN_END`]), or why not.
fn open_ended(
    made: Result<u32, InhibitError>,
    policy: &InhibitConfig,
    request: &AlertControlRequest,
    now_ns: i64,
) -> Result<Applied, String> {
    made.map(|id| Applied {
        id,
        removed: false,
        start_ns: now_ns,
        end_ns: oa_safety::inhibit::OPEN_END,
    })
    .map_err(|error| create_reason(&error, policy, request))
}

/// The three terrain inhibits, none of which has an end time.
fn apply_terrain(
    trial: &mut InhibitTable,
    policy: &InhibitConfig,
    cmd: &AlertControlCommand,
    author: &str,
    now_ns: i64,
) -> Result<Applied, String> {
    let created = match &cmd.request {
        AlertControlRequest::TerrainVolume { volume } => volume_inhibit_create(
            trial,
            policy,
            NetId::Msaw,
            *volume,
            (&cmd.reason, author),
            now_ns,
        ),
        AlertControlRequest::TerrainAircraft { addr, case } => track_inhibit_create(
            trial,
            policy,
            &TrackInhibitRequest {
                net: NetId::Msaw,
                addr: *addr,
                case: *case,
                start_ns: now_ns,
                reason: &cmd.reason,
                author,
            },
            now_ns,
        ),
        _ => function_inhibit_create(trial, policy, NetId::Msaw, (&cmd.reason, author), now_ns),
    };
    open_ended(created, policy, &cmd.request, now_ns)
}

/// The acknowledgment of one aircraft's emergency alert. The alert the controller names must be
/// listed now: an acknowledgment of nothing would silence a sound that has not started.
fn apply_emergency(
    trial: &mut InhibitTable,
    emergencies: &[(u32, u16)],
    policy: &InhibitConfig,
    cmd: &AlertControlCommand,
    author: &str,
    now_ns: i64,
) -> Result<Applied, String> {
    let AlertControlRequest::EmergencyAcknowledge { addr, code } = cmd.request else {
        return Err("not an emergency acknowledgment; REPORT TO TECHNICIAN".to_owned());
    };
    if !emergencies.contains(&(addr, code)) {
        return Err(
            "no emergency alert for that aircraft and code; check the aircraft and the code"
                .to_owned(),
        );
    }
    open_ended(
        emergency_ack_create(
            trial,
            &EmergencyAckRequest {
                addr,
                code,
                start_ns: now_ns,
                reason: &cmd.reason,
                author,
            },
            now_ns,
        ),
        policy,
        &cmd.request,
        now_ns,
    )
}

/// The alerts a command may name: the open conflict alerts and the (address, code) of the
/// emergency alerts listed.
pub(crate) struct Listed<'a> {
    pub(crate) open: &'a [oa_ca::Alert],
    pub(crate) emergencies: &'a [(u32, u16)],
    /// The facility's limits on what a command may create.
    pub(crate) policy: &'a InhibitConfig,
    /// The session clock: a command may not be dated before it.
    pub(crate) clock_ns: Option<i64>,
}

fn apply(
    trial: &mut InhibitTable,
    listed: &Listed<'_>,
    policy: &InhibitConfig,
    cmd: &AlertControlCommand,
    author: &str,
    now_ns: i64,
) -> Result<Applied, String> {
    let text = AlertControlText {
        reason: &cmd.reason,
        author,
    };
    let created = |trial_id: Result<u32, InhibitError>, duration: i64| -> Result<Applied, String> {
        let end_ns = now_ns.saturating_add(duration);
        trial_id
            .map(|id| Applied {
                id,
                removed: false,
                start_ns: now_ns,
                end_ns,
            })
            .map_err(|error| create_reason(&error, policy, &cmd.request))
    };
    match &cmd.request {
        AlertControlRequest::PairSuppress {
            addr_a,
            addr_b,
            duration_ns,
        } => {
            let (lo, hi) = (*addr_a.min(addr_b), *addr_a.max(addr_b));
            let Some(alert) = listed
                .open
                .iter()
                .find(|a| a.addr_a.min(a.addr_b) == lo && a.addr_a.max(a.addr_b) == hi)
            else {
                return Err(
                    "no open conflict alert between those tracks; check the two ids".to_owned(),
                );
            };
            let end_ns = now_ns
                .checked_add(*duration_ns)
                .ok_or("the duration overflows")?;
            alert_control_expire(trial, now_ns);
            created(
                pair_suppress_create(
                    trial,
                    policy,
                    &PairSuppressRequest {
                        addr_a: lo,
                        addr_b: hi,
                        alert_start_ns: alert.start_ns,
                        start_ns: now_ns,
                        end_ns,
                        text,
                    },
                    now_ns,
                ),
                *duration_ns,
            )
        }
        AlertControlRequest::GroupSuppress {
            members,
            purpose,
            duration_ns,
        } => {
            let end_ns = now_ns
                .checked_add(*duration_ns)
                .ok_or("the duration overflows")?;
            alert_control_expire(trial, now_ns);
            created(
                group_suppress_create(
                    trial,
                    policy,
                    &GroupSuppressRequest {
                        members,
                        start_ns: now_ns,
                        end_ns,
                        purpose: *purpose,
                        text,
                    },
                    now_ns,
                ),
                *duration_ns,
            )
        }
        AlertControlRequest::AreaInhibit {
            vertices,
            alt_low_ft,
            alt_high_ft,
            duration_ns,
        } => {
            let end_ns = now_ns
                .checked_add(*duration_ns)
                .ok_or("the duration overflows")?;
            created(
                inhibit_create(
                    trial,
                    policy,
                    &InhibitRequest {
                        net: NetId::ConflictAlert,
                        vertices,
                        alt_low_ft: *alt_low_ft,
                        alt_high_ft: *alt_high_ft,
                        start_ns: now_ns,
                        end_ns,
                        reason: &cmd.reason,
                        author,
                    },
                    now_ns,
                ),
                *duration_ns,
            )
        }
        AlertControlRequest::TerrainVolume { .. }
        | AlertControlRequest::TerrainAircraft { .. }
        | AlertControlRequest::TerrainAll => apply_terrain(trial, policy, cmd, author, now_ns),
        AlertControlRequest::EmergencyAcknowledge { .. } => {
            apply_emergency(trial, listed.emergencies, policy, cmd, author, now_ns)
        }
        // Taken on the table of marks by [`apply_mark`], never on this one.
        AlertControlRequest::EmergencyMark { .. }
        | AlertControlRequest::EmergencyFlight { .. }
        | AlertControlRequest::EmergencyEnd { .. }
        | AlertControlRequest::EmergencyDetail { .. }
        | AlertControlRequest::EmergencyClear { .. }
        | AlertControlRequest::EmergencyMove { .. }
        | AlertControlRequest::EmergencyChecked { .. }
        | AlertControlRequest::EmergencyPassed { .. } => {
            Err("not an alert control; REPORT TO TECHNICIAN".to_owned())
        }
        AlertControlRequest::Remove { kind, id } => apply_remove(trial, *kind, *id, author, now_ns),
    }
}

/// Ends the control `id` of `kind` now.
fn apply_remove(
    trial: &mut InhibitTable,
    kind: AlertControlKind,
    id: u32,
    author: &str,
    now_ns: i64,
) -> Result<Applied, String> {
    if let Some(actual) = removal_mismatch(trial, kind, id, now_ns) {
        return Err(format!(
            "control {id} is a {actual} control, not a {} control; give the control's own kind",
            kind.word()
        ));
    }
    let result = match kind {
        AlertControlKind::Area
        | AlertControlKind::Terrain
        | AlertControlKind::TerrainAircraft
        | AlertControlKind::TerrainAll
        | AlertControlKind::Emergency => inhibit_remove(trial, id, author, now_ns),
        AlertControlKind::EmergencyMark => {
            return Err("end a marked emergency with EMERGENCY_END".to_owned())
        }
        AlertControlKind::Pair | AlertControlKind::Group => {
            alert_control_remove(trial, id, author, now_ns)
        }
    };
    match result {
        Ok(()) => Ok(Applied {
            id,
            removed: true,
            start_ns: now_ns,
            end_ns: now_ns,
        }),
        Err(RemoveError::NotFound) => Err("no such control in force; check the id".to_owned()),
        Err(RemoveError::EventLogFull) => {
            Err("the inhibit event log is full; REPORT TO TECHNICIAN".to_owned())
        }
        Err(RemoveError::BadAuthor) => {
            Err("a principal is required; REPORT TO TECHNICIAN".to_owned())
        }
    }
}

/// The kind of control `id` really is when it is not the `kind` the command names, so a removal
/// never ends another net's control. `None` when it is the named kind, or when no control of that
/// number is held at all (the library then reports it as not found).
fn removal_mismatch(
    table: &InhibitTable,
    kind: AlertControlKind,
    id: u32,
    now_ns: i64,
) -> Option<&'static str> {
    let pair = pair_suppressions(table)
        .iter()
        .any(|c| c.id == id && c.end_ns > now_ns);
    let group = group_suppressions(table)
        .iter()
        .any(|c| c.id == id && c.end_ns > now_ns);
    let area_net = inhibits_slice(table)
        .iter()
        .find(|i| i.id == id)
        .map(|i| i.net);
    let aircraft = track_inhibits_slice(table).iter().any(|c| c.id == id);
    let function = function_inhibits_slice(table).any(|c| c.id == id);
    // An emergency acknowledgment is named apart from every other control, both ways.
    let emergency = emergency_acks_slice(table).iter().any(|c| c.id == id);
    if emergency && kind != AlertControlKind::Emergency {
        return Some(AlertControlKind::Emergency.word());
    }
    if kind == AlertControlKind::Emergency && !emergency {
        let other = if aircraft {
            Some(AlertControlKind::TerrainAircraft.word())
        } else if function {
            Some(AlertControlKind::TerrainAll.word())
        } else if pair {
            Some("pair")
        } else if group {
            Some("group")
        } else {
            area_net.map(|net| {
                if net == NetId::Msaw {
                    "terrain"
                } else {
                    "area"
                }
            })
        };
        return other;
    }
    // The aircraft and function inhibits are named apart from every other kind, both ways.
    let actual = if aircraft {
        Some(AlertControlKind::TerrainAircraft)
    } else if function {
        Some(AlertControlKind::TerrainAll)
    } else {
        None
    };
    let terrain_kind = |k| {
        matches!(
            k,
            AlertControlKind::TerrainAircraft | AlertControlKind::TerrainAll
        )
    };
    match (kind, actual) {
        (k, Some(a)) if k != a => Some(a.word()),
        (k, None) if terrain_kind(k) && area_net.is_some() => {
            Some(if area_net == Some(NetId::Msaw) {
                "terrain"
            } else {
                "area"
            })
        }
        (k, None) if terrain_kind(k) && pair => Some("pair"),
        (k, None) if terrain_kind(k) && group => Some("group"),
        (AlertControlKind::Pair, None) if !pair && group => Some("group"),
        (AlertControlKind::Group, None) if !group && pair => Some("pair"),
        (AlertControlKind::Area, None) if area_net == Some(NetId::Msaw) => Some("terrain"),
        (AlertControlKind::Terrain, None) if area_net == Some(NetId::ConflictAlert) => Some("area"),
        _ => None,
    }
}

/// The record's words of a command on the marked emergencies. What the table says of the aircraft
/// is added by [`EmergencyTable::record_words`].
fn planned_emergency(request: &AlertControlRequest, principal: u64, now_ns: i64) -> Planned {
    let at = |id: u32| format!("emergency\t{id}\nat_ns\t{now_ns}");
    let (op, target, detail) = match request {
        AlertControlRequest::EmergencyMark { key } => (
            "create",
            format!("EMERGENCY track {key:06X}"),
            format!("aircraft\ttrack {key:06X}\nstart_ns\t{now_ns}\nend\ta controller's"),
        ),
        AlertControlRequest::EmergencyFlight { callsign, plan } => {
            let name = crate::emergency_marks::name_text(callsign);
            let entered = match crate::emergency_marks::name_text(plan) {
                "" => "none",
                plan => plan,
            };
            (
                "create",
                format!("EMERGENCY flight {name}"),
                format!(
                    "aircraft\tflight {name}\nplan_entered\t{entered}\nstart_ns\t{now_ns}\nend\ta controller's"
                ),
            )
        }
        AlertControlRequest::EmergencyEnd { id, .. } => {
            ("remove", format!("EMERGENCY-END {id}"), at(*id))
        }
        AlertControlRequest::EmergencyDetail { id, detail } => (
            "state",
            format!("EMERGENCY-DETAIL {id} {}", detail.word()),
            format!(
                "emergency\t{id}\n{}\t{}\nat_ns\t{now_ns}",
                detail.word(),
                detail.value_text()
            ),
        ),
        AlertControlRequest::EmergencyClear { id, field } => (
            "state",
            format!("EMERGENCY-CLEAR {id} {}", field.word()),
            at(*id),
        ),
        AlertControlRequest::EmergencyMove { id, key } => (
            "state",
            format!("EMERGENCY-MOVE {id} track {key:06X}"),
            at(*id),
        ),
        AlertControlRequest::EmergencyChecked { ids } => {
            // The target holds 96 bytes and the details every number, whatever they are.
            let first = ids.first().copied().unwrap_or(0);
            let target = match ids.len() {
                0 | 1 => format!("EMERGENCY-CHECKED {first}"),
                n => format!("EMERGENCY-CHECKED n={n} first={first}"),
            };
            ("state", target, format!("at_ns\t{now_ns}"))
        }
        AlertControlRequest::EmergencyPassed { id, .. } => (
            "state",
            format!("EMERGENCY-PASSED {id}"),
            // The position that says it, by name.
            format!(
                "{}\nby\t{}",
                at(*id),
                crate::emergency_marks::name_text(&position_name(principal))
            ),
        ),
        _ => ("state", String::new(), String::new()),
    };
    Planned {
        kind: AlertControlKind::EmergencyMark,
        op,
        target,
        detail,
    }
}

/// A command on the marked emergencies, taken on a copy of their table. The position that states
/// it is the principal's: a console entry's principal is its unit number.
fn apply_mark(
    trial: &mut EmergencyTable,
    facts: &Facts<'_>,
    cmd: &AlertControlCommand,
    now_ns: i64,
) -> Result<Applied, String> {
    let by = position_name(cmd.principal);
    let done = |id: u32, removed: bool| Applied {
        id,
        removed,
        start_ns: now_ns,
        end_ns: if removed {
            now_ns
        } else {
            oa_safety::inhibit::OPEN_END
        },
    };
    let kept = |id: u32| done(id, false);
    let said = str::to_owned;
    match &cmd.request {
        AlertControlRequest::EmergencyMark { key } => trial.mark(*key, by, now_ns, facts).map(kept),
        AlertControlRequest::EmergencyFlight { callsign, .. } => {
            trial.mark_flight(*callsign, by, now_ns, facts).map(kept)
        }
        AlertControlRequest::EmergencyEnd {
            id,
            selected,
            named,
        } => {
            let word = named.as_ref().map(|n| crate::emergency_marks::name_text(n));
            trial
                .end(*id, *selected, word)
                .map(|()| done(*id, true))
                .map_err(said)
        }
        AlertControlRequest::EmergencyDetail { id, detail } => trial
            .state(*id, *detail, by, now_ns)
            .map(|()| kept(*id))
            .map_err(said),
        AlertControlRequest::EmergencyClear { id, field } => {
            trial.clear(*id, *field).map(|()| kept(*id)).map_err(said)
        }
        AlertControlRequest::EmergencyMove { id, key } => {
            trial.move_to(*id, *key, facts).map(|()| kept(*id))
        }
        AlertControlRequest::EmergencyChecked { ids } => {
            let first = ids.first().copied().unwrap_or(0);
            trial.checked(ids, now_ns).map(|()| kept(first))
        }
        AlertControlRequest::EmergencyPassed { id, callsign } => {
            trial.passed(*id, *callsign, by).map(|()| kept(*id))
        }
        _ => Err("not an emergency mark command; REPORT TO TECHNICIAN".to_owned()),
    }
}

/// The name of the position of the principal: the unit's, or the principal's number.
pub(crate) fn position_name(principal: u64) -> [u8; 8] {
    let unit = usize::try_from(principal.wrapping_sub(1))
        .ok()
        .and_then(|at| crate::commands::UNITS.get(at));
    if let Some(name) = unit {
        return *name;
    }
    let mut name = [0; 8];
    for (to, from) in name.iter_mut().zip(format!("P{principal}").bytes()) {
        *to = from;
    }
    name
}

fn audit_event(
    principal: u64,
    role: oa_audit_core::Role,
    planned: &Planned,
    cmd: &AlertControlCommand,
    outcome: Result<&Applied, &str>,
) -> Result<Event, String> {
    let mut details = String::from("ALERT-CONTROL-V1\n");
    let _ = write!(
        details,
        "op\t{}\nkind\t{}\nprincipal\t{principal}\noperator_reason\t{}\n{}\n",
        planned.op,
        planned.kind.word(),
        clean(&cmd.reason, 64),
        planned.detail
    );
    if let Some(claimed) = cmd.role {
        let _ = writeln!(details, "claimed_role\t{claimed:?}");
    }
    match outcome {
        Ok(applied) => {
            let _ = write!(details, "result\taccepted\nid\t{}\n", applied.id);
        }
        Err(reason) => {
            let _ = write!(
                details,
                "result\trefused\nrefusal\t{}\n",
                clean(reason, 160)
            );
        }
    }
    let (target, target_len) = oa_audit_core::target(planned.target.as_bytes())
        .map_err(|error| format!("alert control audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("alert control audit details: {error:?}"))?;
    let event = Event {
        principal,
        role,
        action: Action::AlertAcknowledge,
        target,
        target_len,
        time_ns: cmd.time_ns,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event)
        .map_err(|error| format!("alert control audit event: {error:?}"))?;
    Ok(event)
}

/// Appends the audit record of every pair suppression that ended without a command (ran out, or
/// lost its alert) and is not yet on the chain, to the same chain as its entry and removal, under
/// the principal that entered it and dated at its end. A record that cannot be appended stays
/// pending and is tried again on the next pass; the pass goes on to the later items, because a
/// refused principal or a bad event touches nothing on the chain, and an append that fails leaves
/// the checkpoint as it was, so a later item either writes at the right place or fails the same
/// way. A record already written is cleared and never written twice. Returns the first error; it
/// is for the caller to show, never to fail the session over.
///
/// The records go where `sink` says: in a session that defers its entry records they are queued, and a record that is queued is cleared as one written is. The three
/// kinds of end bring a warning back, so none of them waits for the disk. A queued record that is
/// lost at the flush is counted on the strip by the runtime ([`EndedControls::add_lost`]).
pub(crate) fn audit_ended(
    ended: &mut EndedControls,
    audit: &mut AlertControlAudit,
    sink: &mut Sink<'_>,
) -> Result<(), String> {
    let mut first_error = None;
    let mut failed = 0u16;
    for control in ended.items.iter_mut().take(usize::from(ended.len)) {
        let Some(end) = control.audit else { continue };
        match audit_one(control.id, control.end_ns, &end, audit, sink) {
            Ok(()) => control.audit = None,
            Err(error) => {
                failed = failed.saturating_add(1);
                first_error.get_or_insert(error);
            }
        }
    }
    ended.audit_failed = failed;
    first_error.map_or(Ok(()), Err)
}

/// One end's record on the chain; the checkpoint moves only when the append succeeds.
fn audit_one(
    id: u32,
    end_ns: i64,
    end: &EndAudit,
    audit: &mut AlertControlAudit,
    sink: &mut Sink<'_>,
) -> Result<(), String> {
    match end {
        EndAudit::Pair(end) => audit_pair_end(id, end_ns, end, audit, sink),
        EndAudit::Aircraft(end) => audit_aircraft_end(id, end_ns, end, audit, sink),
        EndAudit::Emergency(end) => audit_emergency_end(id, end_ns, end, audit, sink),
    }
}

/// The record of an aircraft inhibit that ended by its track dropping or its flight's status
/// ending, under the principal that made it and dated at the sweep that found it.
fn audit_aircraft_end(
    id: u32,
    end_ns: i64,
    end: &TrackEnded,
    audit: &mut AlertControlAudit,
    sink: &mut Sink<'_>,
) -> Result<(), String> {
    let principal = author_principal(&end.author);
    let role =
        oa_audit_core::authorize_principal(&audit.registry, principal, Action::AlertAcknowledge)
            .map_err(|error| format!("alert control end principal refused: {error:?}"))?;
    let why = if end.why == EventKind::TrackDropped {
        "TRACK DROPPED"
    } else {
        "STATUS ENDED"
    };
    let planned = Planned {
        kind: AlertControlKind::TerrainAircraft,
        op: "end",
        target: format!("TERRAIN-AIRCRAFT {:06X}", end.addr),
        detail: format!(
            "addr\t{:06X}\ncase\t{}\nend_ns\t{end_ns}",
            end.addr,
            end.case.word()
        ),
    };
    let cmd = AlertControlCommand {
        principal,
        time_ns: u64::try_from(end_ns).map_err(|_| "negative end time".to_owned())?,
        reason: why.into(),
        role: None,
        request: AlertControlRequest::Remove {
            kind: AlertControlKind::TerrainAircraft,
            id,
        },
    };
    let applied = Applied {
        id,
        removed: true,
        start_ns: end_ns,
        end_ns,
    };
    let event = audit_event(principal, role, &planned, &cmd, Ok(&applied))?;
    match sink.append(audit, event, Record::End) {
        Append::Failed(error) => Err(error),
        Append::Recorded { .. } | Append::Queued => Ok(()),
    }
    .map_err(|error| format!("alert control end audit append: {error:?}"))
}

/// The record of an emergency acknowledgment that ended because its alert is gone, under the
/// principal that made it and dated at the sweep that found it.
fn audit_emergency_end(
    id: u32,
    end_ns: i64,
    end: &EmergencyAckEnded,
    audit: &mut AlertControlAudit,
    sink: &mut Sink<'_>,
) -> Result<(), String> {
    let principal = author_principal(&end.author);
    let role =
        oa_audit_core::authorize_principal(&audit.registry, principal, Action::AlertAcknowledge)
            .map_err(|error| format!("alert control end principal refused: {error:?}"))?;
    let planned = Planned {
        kind: AlertControlKind::Emergency,
        op: "end",
        target: format!("EMERGENCY-ACK {:06X} {:04o}", end.addr, end.code),
        detail: format!(
            "addr\t{:06X}\ncode\t{:04o}\nstart_ns\t{}\nend_ns\t{end_ns}",
            end.addr, end.code, end.start_ns
        ),
    };
    let cmd = AlertControlCommand {
        principal,
        time_ns: u64::try_from(end_ns).map_err(|_| "negative end time".to_owned())?,
        reason: "ALERT ENDED".into(),
        role: None,
        request: AlertControlRequest::Remove {
            kind: AlertControlKind::Emergency,
            id,
        },
    };
    let applied = Applied {
        id,
        removed: true,
        start_ns: end.start_ns,
        end_ns,
    };
    let event = audit_event(principal, role, &planned, &cmd, Ok(&applied))?;
    match sink.append(audit, event, Record::End) {
        Append::Failed(error) => Err(error),
        Append::Recorded { .. } | Append::Queued => Ok(()),
    }
    .map_err(|error| format!("alert control end audit append: {error:?}"))
}

/// One pair end's record on the chain.
fn audit_pair_end(
    id: u32,
    end_ns: i64,
    end: &PairEnd,
    audit: &mut AlertControlAudit,
    sink: &mut Sink<'_>,
) -> Result<(), String> {
    let role = oa_audit_core::authorize_principal(
        &audit.registry,
        end.principal,
        Action::AlertAcknowledge,
    )
    .map_err(|error| format!("alert control end principal refused: {error:?}"))?;
    let (lo, hi) = (end.addr_a, end.addr_b);
    let planned = Planned {
        kind: AlertControlKind::Pair,
        op: "end",
        target: format!("CA-PAIR {lo:06X}/{hi:06X}"),
        detail: format!(
            "addrs\t{lo:06X},{hi:06X}\nalert_start_ns\t{}\nstart_ns\t{}\nend_ns\t{}",
            end.alert_start_ns, end_ns, end_ns,
        ),
    };
    let cmd = AlertControlCommand {
        principal: end.principal,
        time_ns: u64::try_from(end_ns).map_err(|_| "negative end time".to_owned())?,
        reason: end.reason.word().into(),
        role: None,
        request: AlertControlRequest::Remove {
            kind: AlertControlKind::Pair,
            id,
        },
    };
    let applied = Applied {
        id,
        removed: true,
        start_ns: end.start_ns,
        end_ns,
    };
    let event = audit_event(end.principal, role, &planned, &cmd, Ok(&applied))?;
    match sink.append(audit, event, Record::End) {
        Append::Failed(error) => Err(error),
        Append::Recorded { .. } | Append::Queued => Ok(()),
    }
    .map_err(|error| format!("alert control end audit append: {error:?}"))
}

/// Runs one command against the session's table. `listed` are the alerts it may name, the policy
/// and the session clock (a command may not be dated before it). The records go where `sink` says.
/// In pass 1 ([`crate::entry_held::Mode::Hold`]) the command is checked and applied to a trial copy, its record is queued and the real table is
/// left as it is; in pass 2 ([`crate::entry_held::Mode::Second`]) the same code runs again, builds
/// the record again and takes effect only if it is the record that was admitted. The checks of
/// the command's own time, principal and role were made in pass 1 and are not made again: the
/// session has moved on and they would be made against a later clock.
pub(crate) fn run(
    inhibits: &mut InhibitTable,
    marks: (&mut EmergencyTable, &Facts<'_>),
    ended: &mut EndedControls,
    listed: &Listed<'_>,
    audit: &mut AlertControlAudit,
    cmd: &AlertControlCommand,
    sink: &mut Sink<'_>,
) -> Result<Ran, AlertControlRefusal> {
    let (policy, clock_ns) = (listed.policy, listed.clock_ns);
    if cmd.principal == 0 || cmd.time_ns == 0 {
        return Err(refuse(
            "audit principal and timestamp must be positive; REPORT TO TECHNICIAN",
        ));
    }
    let role = oa_audit_core::authorize_principal(
        &audit.registry,
        cmd.principal,
        Action::AlertAcknowledge,
    )
    .map_err(|error| {
        refuse(format!(
            "alert control principal refused: {error:?}; REPORT TO TECHNICIAN"
        ))
    })?;
    let now_ns = i64::try_from(cmd.time_ns)
        .map_err(|_| refuse("command time overflows; REPORT TO TECHNICIAN"))?;
    if oa_sealed::in_sealed_window(now_ns) {
        return Err(refuse(
            "command time is in a sealed window; REPORT TO TECHNICIAN",
        ));
    }
    let author = format!("P{}", cmd.principal);
    let mut planned = plan(cmd, listed.open, now_ns);
    let by = position_name(cmd.principal);
    planned.detail += &marks.0.record_words(&cmd.request, by, marks.1);
    let outcome = if let Some(claimed) = cmd.role.filter(|claimed| *claimed != role) {
        Err(format!(
            "the principal's role is {role:?}, not the {claimed:?} claimed; REPORT TO TECHNICIAN"
        ))
    } else if matches!(cmd.request, AlertControlRequest::TerrainAll)
        && role != oa_audit_core::Role::Configure
    {
        // JO 7210.3EE 12-6-7a: switching the whole function off is the facility manager's action,
        // read from the registry, not from the claim.
        Err(format!(
            "only the facility manager (configure role) may inhibit all terrain warning; role is {role:?}"
        ))
    } else if let Some(why) = sink
        .admitted()
        .and_then(|text| marks.0.renamed(&cmd.request, text))
    {
        // The controller named the aircraft, or read its name, before the label changed.
        Err(why)
    } else if !sink.skips_clock() && clock_ns.is_some_and(|clock| now_ns < clock) {
        Err(BEFORE_CLOCK.to_owned())
    } else {
        // Note what ended before the command's own expiry pass would drop it unseen.
        housekeeping(inhibits, ended, now_ns);
        let mut trial = Box::new(inhibits.clone());
        let mut trial_marks = cmd.request.of_emergency_mark().then(|| marks.0.clone());
        let tried = match trial_marks.as_mut() {
            Some(trial) => apply_mark(trial, marks.1, cmd, now_ns),
            None => apply(&mut trial, listed, policy, cmd, &author, now_ns),
        };
        match tried {
            Ok(applied) => Ok((applied, trial, trial_marks)),
            Err(reason) => {
                // A refusal is counted in the table the library keeps; keep that count.
                *inhibits = *trial;
                Err(reason)
            }
        }
    };
    match outcome {
        Ok((applied, trial, trial_marks)) => {
            let event =
                audit_event(cmd.principal, role, &planned, cmd, Ok(&applied)).map_err(refuse)?;
            let audit_sequence = match sink.append(audit, event, Record::Command) {
                Append::Recorded { sequence } => sequence,
                Append::Queued if !sink.takes_effect() => return Ok(Ran::Queued),
                Append::Queued => AUDIT_QUEUED,
                // A command that brings a warning back is never refused for the disk: the row
                // is counted lost and the receipt says so.
                Append::Failed(_) if sink.never_refused() => AUDIT_NOT_RECORDED,
                // The record on the chain says accepted and the command did not take effect: its
                // refusal is queued behind it.
                Append::Failed(reason) if sink.is_second() => {
                    let reason = reason.0;
                    let refused = audit_event(cmd.principal, role, &planned, cmd, Err(&reason))
                        .map_err(refuse)?;
                    let audited = matches!(
                        sink.append(audit, refused, Record::Refusal),
                        Append::Recorded { .. } | Append::Queued
                    );
                    return Err(AlertControlRefusal { reason, audited });
                }
                Append::Failed(error) => {
                    return Err(refuse(format!(
                        "alert control audit append: {error:?}; REPORT TO TECHNICIAN"
                    )))
                }
            };
            *inhibits = *trial;
            if let Some(table) = trial_marks {
                *marks.0 = table;
            }
            housekeeping_quiet(inhibits, ended, now_ns);
            Ok(Ran::Done(AlertControlReceipt {
                kind: planned.kind,
                id: applied.id,
                removed: applied.removed,
                start_ns: applied.start_ns,
                end_ns: applied.end_ns,
                audit_sequence,
            }))
        }
        Err(reason) => {
            let event =
                audit_event(cmd.principal, role, &planned, cmd, Err(&reason)).map_err(refuse)?;
            match sink.append(audit, event, Record::Refusal) {
                Append::Recorded { .. } | Append::Queued => Err(AlertControlRefusal {
                    reason,
                    audited: true,
                }),
                Append::Failed(error) => Err(refuse(format!(
                    "{reason}; the refusal could not be audited: {error:?}; REPORT TO TECHNICIAN"
                ))),
            }
        }
    }
}

/// Queues the refusal of a held command that was not applied, and gives the text its row shows:
/// the command is refused for `reason` and nothing changed. It is built as the refusal of a
/// command that failed its checks, and is not waited for.
pub(crate) fn queue_refusal(
    audit: &mut AlertControlAudit,
    pending: &mut crate::entry_pending::PendingEntries,
    cmd: &AlertControlCommand,
    of: &str,
    reason: &str,
) -> String {
    let text = format!("REFUSED: {}", reason.to_ascii_uppercase());
    let Ok(role) = oa_audit_core::authorize_principal(
        &audit.registry,
        cmd.principal,
        Action::AlertAcknowledge,
    ) else {
        return text;
    };
    let Ok(now_ns) = i64::try_from(cmd.time_ns) else {
        return text;
    };
    let mut planned = plan(cmd, &[], now_ns);
    planned.detail += of;
    if let Ok(event) = audit_event(cmd.principal, role, &planned, cmd, Err(reason)) {
        let mut sink = Sink::new(pending, crate::entry_held::Mode::End);
        let _ = sink.append(audit, event, Record::Refusal);
    }
    text
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;
    use oa_safety::inhibit::{inhibit_config_none, inhibits_new};

    const S: i64 = 1_000_000_000;

    fn pair_request(duration_ns: i64) -> AlertControlRequest {
        AlertControlRequest::PairSuppress {
            addr_a: 2,
            addr_b: 1,
            duration_ns,
        }
    }

    fn group_request(
        members: Vec<u32>,
        purpose: GroupSuppressPurpose,
        duration_ns: i64,
    ) -> AlertControlRequest {
        AlertControlRequest::GroupSuppress {
            members,
            purpose,
            duration_ns,
        }
    }

    fn area_request() -> AlertControlRequest {
        AlertControlRequest::AreaInhibit {
            vertices: vec![(1, 1), (1, 9), (9, 9)],
            alt_low_ft: 0,
            alt_high_ft: 1,
            duration_ns: S,
        }
    }

    // Derivation: each library refusal has its own controller-facing text; the ones the preset
    // policy decides are read back from the policy (no limit, over the limit, not positive, group
    // not permitted, wrong purpose, bad member count, other).
    // REQ: OA-CA-060, OA-SAF-021, OA-SAF-022
    #[test]
    fn every_library_refusal_has_its_own_reason() {
        let none = inhibit_config_none();
        let mut open = inhibit_config_none();
        open.max_alert_suppression_ns = Some(10 * S);
        open.allow_military_group_suppression = true;
        let military = GroupSuppressPurpose::MilitarySpecialOperation;
        let reason = |e: InhibitError| create_reason(&e, &none, &area_request());
        let fixed = [
            (
                InhibitError::NoMaxConfigured,
                "facility policy sets no area inhibit duration limit; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::NoStartHorizonConfigured,
                "facility policy sets no area inhibit start horizon; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::NoExtentConfigured,
                "facility policy sets no area inhibit extent limit; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::EndNotAfterStart,
                "the end is not after the start; give an end after the start",
            ),
            (
                InhibitError::StartTooFar,
                "the start is beyond the facility start horizon; give an earlier start",
            ),
            (
                InhibitError::AreaTooLarge,
                "the area exceeds the facility extent limit; give a smaller area",
            ),
            (
                InhibitError::EventLogFull,
                "the inhibit event log is full; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::IdsExhausted,
                "control identifiers are exhausted; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::AlertControlIdsExhausted,
                "control identifiers are exhausted; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::AlreadyExpired,
                "the window has already ended; give a window that has not ended",
            ),
            (
                InhibitError::TooLong,
                "the duration exceeds the facility maximum; give a shorter duration",
            ),
            (
                InhibitError::BadBand,
                "the altitude band is inverted; give the lower altitude first",
            ),
            (
                InhibitError::EmptyReason,
                "a reason is required; give a reason",
            ),
            (
                InhibitError::EmptyAuthor,
                "a principal is required; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::TableFull,
                "the inhibit table is full; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::AlertControlFull,
                "the suppression table is full; REPORT TO TECHNICIAN",
            ),
            (
                InhibitError::AlertControlWorkLimit,
                "the suppression lookup budget is too small; REPORT TO TECHNICIAN",
            ),
        ];
        for (error, text) in fixed {
            assert_eq!(reason(error), text);
        }
        assert_eq!(
            reason(InhibitError::BadPolygon("three")),
            "invalid area: three"
        );
        assert_eq!(reason(InhibitError::BadText("long")), "invalid text: long");

        let bad = |policy: &InhibitConfig, request: &AlertControlRequest| {
            create_reason(&InhibitError::BadAlertControl, policy, request)
        };
        assert_eq!(
            bad(&none, &pair_request(S)),
            "facility policy permits no alert suppression; REPORT TO TECHNICIAN"
        );
        assert_eq!(
            bad(&open, &pair_request(10 * S + 1)),
            "the duration exceeds the facility maximum suppression; give a shorter duration"
        );
        assert_eq!(
            bad(&open, &pair_request(10 * S)),
            "the pair is invalid, or the same alert is already suppressed; check the two ids"
        );
        assert_eq!(
            bad(&open, &pair_request(0)),
            "the duration must be positive"
        );
        assert_eq!(
            bad(&open, &pair_request(-S)),
            "the duration must be positive"
        );
        assert_eq!(
            bad(
                &open,
                &group_request(vec![1, 2], GroupSuppressPurpose::Other, S)
            ),
            "group suppression is permitted only for a military special operation"
        );
        let mut closed = open;
        closed.allow_military_group_suppression = false;
        assert_eq!(
            bad(&closed, &group_request(vec![1, 2], military, S)),
            "facility policy does not permit group suppression; REPORT TO TECHNICIAN"
        );
        assert_eq!(
            bad(&open, &group_request(vec![1], military, S)),
            "a group needs two to 64 tracks"
        );
        assert_eq!(
            bad(&open, &group_request((1..=65).collect(), military, S)),
            "a group needs two to 64 tracks"
        );
        assert_eq!(
            bad(&open, &group_request((1..=64).collect(), military, S)),
            "the group has a zero or repeated track, or the same group is already suppressed; check the tracks"
        );
        assert_eq!(
            bad(&open, &group_request(vec![1, 2], military, S)),
            "the group has a zero or repeated track, or the same group is already suppressed; check the tracks"
        );
        assert_eq!(
            bad(&open, &area_request()),
            "the pair is invalid, or the same alert is already suppressed; check the two ids"
        );
    }

    // Derivation: the preset's pair/group limit, military permission and the three inhibit limits
    // become the library's policy, the inhibit limits on the conflict-alert net only; no preset
    // gives a policy that allows nothing.
    // REQ: OA-CA-036, OA-CA-060
    #[test]
    fn the_preset_policy_maps_field_for_field_and_no_preset_allows_nothing() {
        assert_eq!(policy_from_preset(None), inhibit_config_none());
        let body = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=7\nallow_military_group_suppression=true\ninhibit_max_duration_ns=11\ninhibit_max_start_ahead_ns=13\ninhibit_max_extent_e7=17\n";
        let preset = oa_ca::ca_preset_parse(body, "ZAU").unwrap();
        let policy = policy_from_preset(Some(&preset));
        assert_eq!(policy.max_alert_suppression_ns, Some(7));
        assert!(policy.allow_military_group_suppression);
        assert_eq!(policy.max_start_ahead_ns, Some(13));
        assert_eq!(policy.max_extent_e7, Some(17));
        for net in oa_safety::net::NETS {
            // The terrain net takes no clock limit: none is sourced (OA-CA-062).
            let expected = match net {
                NetId::ConflictAlert => Some(11),
                NetId::Msaw => Some(oa_safety::inhibit::NO_DURATION_LIMIT),
                _ => None,
            };
            assert_eq!(
                policy.max_duration_ns[oa_safety::net::net_index(net)],
                expected
            );
        }
        let bare = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n";
        let preset = oa_ca::ca_preset_parse(bytes_of(bare), "ZAU").unwrap();
        // A preset gives the terrain net its no-limit slot and nothing else.
        let mut expected = inhibit_config_none();
        expected.max_duration_ns[oa_safety::net::net_index(NetId::Msaw)] =
            Some(oa_safety::inhibit::NO_DURATION_LIMIT);
        assert_eq!(policy_from_preset(Some(&preset)), expected);
    }

    fn bytes_of(b: &'static [u8]) -> &'static [u8] {
        b
    }

    // Derivation: the notice shows nothing with nothing in force or ended and otherwise all three
    // counts, each one even when zero, so the inhibits, the suppressions and the ended controls
    // are never confused. The longest, 144 suppressions, 64 inhibits and a full ended record, is
    // 40 characters.
    // REQ: OA-CA-060, OA-SAF-012
    #[test]
    fn the_notice_text_names_all_three_counts_and_is_absent_when_there_are_none() {
        assert_eq!(alert_controls_text(0, 0, 0), None);
        assert_eq!(
            alert_controls_text(3, 0, 0).as_deref(),
            Some("CA SUPPRESSIONS 3 INHIBITS 0 ENDED 0")
        );
        assert_eq!(
            alert_controls_text(0, 2, 0).as_deref(),
            Some("CA SUPPRESSIONS 0 INHIBITS 2 ENDED 0")
        );
        assert_eq!(
            alert_controls_text(0, 0, 5).as_deref(),
            Some("CA SUPPRESSIONS 0 INHIBITS 0 ENDED 5")
        );
        let longest = alert_controls_text(144, 64, ENDED_CAP as u32).unwrap();
        assert_eq!(longest, "CA SUPPRESSIONS 144 INHIBITS 64 ENDED 64");
        assert_eq!(longest.len(), NOTICE_MAX_CHARS);
    }

    // Derivation: text copied into an audit record is printable ASCII and bounded: other bytes
    // read `?`, the cut is exact, and a short text is unchanged.
    // REQ: OA-AUDIT-001
    #[test]
    fn audit_text_is_printable_and_bounded() {
        assert_eq!(clean("ABC", 3), "ABC");
        assert_eq!(clean("ABCD", 3), "ABC");
        assert_eq!(clean("", 3), "");
        assert_eq!(clean("A\tB\u{e9}~ ", 9), "A?B?~ ");
        assert_eq!(
            hex_list([1u32, 0xabcdef, 0].into_iter()),
            "000001,ABCDEF,000000"
        );
        assert_eq!(hex_list(std::iter::empty()), "");
    }

    // Derivation: 20 inhibits queue 20 creation events, more than the 16 a short buffer would
    // hold; one cleaning leaves none.
    // REQ: OA-CA-060
    #[test]
    fn cleaning_drains_every_queued_event_at_once() {
        let mut table = Box::new(inhibits_new());
        let mut policy = inhibit_config_none();
        policy.max_duration_ns = [Some(10 * S); oa_safety::net::NET_COUNT];
        policy.max_start_ahead_ns = Some(0);
        policy.max_extent_e7 = Some(100);
        for _ in 0..20 {
            inhibit_create(
                &mut table,
                &policy,
                &InhibitRequest {
                    net: NetId::ConflictAlert,
                    vertices: &[(1, 1), (1, 9), (9, 9)],
                    alt_low_ft: 0,
                    alt_high_ft: 1,
                    start_ns: S,
                    end_ns: 5 * S,
                    reason: "R",
                    author: "P1",
                },
                S,
            )
            .unwrap();
        }
        assert_eq!(oa_safety::inhibit::events_len(&table), 20);
        let mut ended = EndedControls::new();
        housekeeping(&mut table, &mut ended, S);
        assert_eq!(oa_safety::inhibit::events_len(&table), 0);
        assert!(ended.items().is_empty());
        assert_eq!(oa_safety::inhibit::inhibits_slice(&table).len(), 20);
    }

    // Derivation: one control of each kind is held, a pair (number P) and a group (G) in force
    // from 1 s to 5 s, a conflict-alert area (A) to 5 s and a terrain area (T) to 5 s. A removal
    // naming the wrong kind of a number held in force answers the actual kind: the pair's number
    // as a group is `pair`, the group's as a pair is `group`, the terrain's as an area is
    // `terrain`, the area's as a terrain is `area`. A removal naming the right kind, or a number
    // nothing holds, answers `None`. A pair or group is in force while its end is after now: at
    // 5 s minus 1 ns the wrong kind is still told, at 5 s it is not (the library then says no
    // such control).
    // Mutation killed: `>` as `>=` or `<` on the end test, `&&` as `||`, the nets of the two area
    // arms swapped, or the answers of the pair and group arms swapped.
    // REQ: OA-CA-060
    #[test]
    fn a_removal_of_the_wrong_kind_is_told_the_actual_kind_exactly_while_the_control_is_in_force() {
        let mut table = Box::new(inhibits_new());
        let mut policy = inhibit_config_none();
        policy.max_alert_suppression_ns = Some(10 * S);
        policy.allow_military_group_suppression = true;
        policy.max_duration_ns = [Some(10 * S); oa_safety::net::NET_COUNT];
        policy.max_start_ahead_ns = Some(0);
        policy.max_extent_e7 = Some(100);
        let text = AlertControlText {
            reason: "R",
            author: "P1",
        };
        let pair = oa_safety::inhibit::pair_suppress_create(
            &mut table,
            &policy,
            &PairSuppressRequest {
                addr_a: 1,
                addr_b: 2,
                alert_start_ns: 0,
                start_ns: S,
                end_ns: 5 * S,
                text,
            },
            S,
        )
        .unwrap();
        let group = oa_safety::inhibit::group_suppress_create(
            &mut table,
            &policy,
            &GroupSuppressRequest {
                members: &[3, 4],
                start_ns: S,
                end_ns: 5 * S,
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                text,
            },
            S,
        )
        .unwrap();
        let mut areas = Vec::new();
        for net in [NetId::ConflictAlert, NetId::Msaw] {
            areas.push(
                inhibit_create(
                    &mut table,
                    &policy,
                    &InhibitRequest {
                        net,
                        vertices: &[(1, 1), (1, 9), (9, 9)],
                        alt_low_ft: 0,
                        alt_high_ft: 1,
                        start_ns: S,
                        end_ns: 5 * S,
                        reason: "R",
                        author: "P1",
                    },
                    S,
                )
                .unwrap(),
            );
        }
        let (area, terrain) = (areas[0], areas[1]);
        let ids = [pair, group, area, terrain];
        assert!(
            ids.iter()
                .enumerate()
                .all(|(i, a)| ids[i + 1..].iter().all(|b| a != b)),
            "four distinct numbers {ids:?}"
        );
        let ask = |kind, id, now| removal_mismatch(&table, kind, id, now);
        use AlertControlKind::{Area, Group, Pair, Terrain};
        assert_eq!(ask(Group, pair, 2 * S), Some("pair"));
        assert_eq!(ask(Pair, group, 2 * S), Some("group"));
        assert_eq!(ask(Pair, pair, 2 * S), None);
        assert_eq!(ask(Group, group, 2 * S), None);
        assert_eq!(ask(Pair, 9_999, 2 * S), None);
        assert_eq!(ask(Group, 9_999, 2 * S), None);
        assert_eq!(ask(Terrain, area, 2 * S), Some("area"));
        assert_eq!(ask(Area, terrain, 2 * S), Some("terrain"));
        assert_eq!(ask(Area, area, 2 * S), None);
        assert_eq!(ask(Terrain, terrain, 2 * S), None);
        assert_eq!(ask(Area, 9_999, 2 * S), None);
        assert_eq!(ask(Terrain, 9_999, 2 * S), None);
        // The pair and group arms end with the window; the area arms do not read it.
        assert_eq!(ask(Group, pair, 5 * S - 1), Some("pair"));
        assert_eq!(ask(Pair, group, 5 * S - 1), Some("group"));
        assert_eq!(ask(Group, pair, 5 * S), None);
        assert_eq!(ask(Pair, group, 5 * S), None);
    }

    // Derivation: the in-force counts are those of the conflict-alert net: a pair control, a group
    // control and an area inhibit give (2, 1); a Msaw inhibit is not counted; after every window
    // ends the counts are zero. The cleaning each cycle removes the ended inhibit and its events.
    // REQ: OA-CA-060, OA-SAF-023
    #[test]
    fn counts_cover_the_conflict_alert_controls_in_force_and_cleaning_drops_ended_inhibits() {
        let mut table = Box::new(inhibits_new());
        let mut policy = inhibit_config_none();
        policy.max_alert_suppression_ns = Some(10 * S);
        policy.allow_military_group_suppression = true;
        policy.max_duration_ns = [Some(10 * S); oa_safety::net::NET_COUNT];
        policy.max_start_ahead_ns = Some(0);
        policy.max_extent_e7 = Some(100);
        let text = AlertControlText {
            reason: "R",
            author: "P1",
        };
        let pair_id = oa_safety::inhibit::pair_suppress_create(
            &mut table,
            &policy,
            &PairSuppressRequest {
                addr_a: 1,
                addr_b: 2,
                alert_start_ns: 0,
                start_ns: S,
                end_ns: 5 * S,
                text,
            },
            S,
        )
        .unwrap();
        let group_id = oa_safety::inhibit::group_suppress_create(
            &mut table,
            &policy,
            &GroupSuppressRequest {
                members: &[3, 4],
                start_ns: S,
                end_ns: 5 * S,
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                text,
            },
            S,
        )
        .unwrap();
        let vertices = [(1, 1), (1, 9), (9, 9)];
        let mut area_ids = Vec::new();
        for (net, end) in [(NetId::ConflictAlert, 4 * S), (NetId::Msaw, 8 * S)] {
            area_ids.push(
                inhibit_create(
                    &mut table,
                    &policy,
                    &InhibitRequest {
                        net,
                        vertices: &vertices,
                        alt_low_ft: 0,
                        alt_high_ft: 1,
                        start_ns: S,
                        end_ns: end,
                        reason: "R",
                        author: "P1",
                    },
                    S,
                )
                .unwrap(),
            );
        }
        assert_eq!(alert_control_counts(&table, 0), (0, 0));
        assert_eq!(alert_control_counts(&table, S), (2, 1));
        assert_eq!(alert_control_counts(&table, 4 * S), (2, 0));
        assert_eq!(alert_control_counts(&table, 5 * S), (0, 0));
        assert_eq!(oa_safety::inhibit::events_len(&table), 2);
        let mut ended = EndedControls::new();
        housekeeping(&mut table, &mut ended, 4 * S);
        assert_eq!(oa_safety::inhibit::events_len(&table), 0);
        assert_eq!(oa_safety::inhibit::inhibits_slice(&table).len(), 1);
        assert_eq!(
            ended.items(),
            [EndedControl {
                kind: AlertControlKind::Area,
                id: area_ids[0],
                end_ns: 4 * S,
                audit: None,
            }]
        );
        housekeeping(&mut table, &mut ended, 9 * S);
        assert!(oa_safety::inhibit::inhibits_slice(&table).is_empty());
        // The pair and group ended at 5 s and are dropped from their tables; the Msaw inhibit's
        // expiry is kept as well, not discarded with the other net's events; an area end is dated
        // by the pass that found it.
        assert!(pair_suppressions(&table).is_empty());
        assert!(group_suppressions(&table).is_empty());
        let ids: Vec<_> = ended
            .items()
            .iter()
            .map(|c| (c.kind, c.id, c.end_ns))
            .collect();
        assert_eq!(
            ids,
            [
                (AlertControlKind::Area, area_ids[0], 4 * S),
                (AlertControlKind::Pair, pair_id, 5 * S),
                (AlertControlKind::Group, group_id, 5 * S),
                (AlertControlKind::Area, area_ids[1], 9 * S),
            ]
        );
        assert_eq!(ended.count(9 * S), 4);
    }

    fn ended_at(id: u32, end_ns: i64) -> EndedControl {
        EndedControl {
            kind: AlertControlKind::Pair,
            id,
            end_ns,
            audit: None,
        }
    }

    // Derivation: a control ended at T is counted while now - T < 60 s and not from 60 s on; the
    // count does not need a housekeeping pass, and pruning drops the same ones.
    // REQ: OA-SAF-012, OA-CA-060
    #[test]
    fn an_ended_control_is_counted_for_exactly_sixty_seconds() {
        let mut ended = EndedControls::new();
        assert!(ended.push(ended_at(1, 10 * S)));
        assert_eq!(ended.count(10 * S), 1);
        assert_eq!(ended.count(70 * S - 1), 1);
        assert_eq!(ended.count(70 * S), 0);
        ended.prune(70 * S - 1);
        assert_eq!(ended.items().len(), 1);
        ended.prune(70 * S);
        assert!(ended.items().is_empty());
    }

    fn pending_end(id: u32, end_ns: i64) -> EndedControl {
        EndedControl {
            audit: Some(EndAudit::Pair(PairEnd {
                reason: EndReason::Expired,
                principal: 51,
                addr_a: 1,
                addr_b: 2,
                alert_start_ns: 0,
                start_ns: 0,
            })),
            ..ended_at(id, end_ns)
        }
    }

    // Derivation: a pair end whose audit record is unwritten stays held after the 60 s notice
    // time (it is no longer counted for the strip, but is not dropped); once its record is
    // written it is pruned like any other, at exactly 60 s.
    // REQ: OA-CA-060, OA-CA-061
    #[test]
    fn a_pair_end_with_an_unwritten_record_is_not_pruned() {
        let mut ended = EndedControls::new();
        assert!(ended.push(pending_end(1, 10 * S)));
        ended.prune(10_000 * S);
        assert_eq!(ended.items().len(), 1);
        assert_eq!(ended.count(10_000 * S), 0);
        ended.discard_audit();
        ended.prune(70 * S - 1);
        assert_eq!(ended.items().len(), 1);
        ended.prune(70 * S);
        assert!(ended.items().is_empty());
    }

    // Derivation: a full record (64) that has to drop a pair end whose record is unwritten counts
    // it: 0 before, 1 after, and a plain end dropped beside it adds nothing.
    // REQ: OA-CA-060, OA-CA-061
    #[test]
    fn an_unwritten_pair_end_that_does_not_fit_is_counted() {
        let mut ended = EndedControls::new();
        for id in 0..ENDED_CAP as u32 {
            assert!(ended.push(ended_at(id, 5 * S)));
        }
        assert_eq!(ended.audit_unwritten(), 0);
        assert!(!ended.push(ended_at(998, 5 * S)));
        assert_eq!(ended.audit_unwritten(), 0);
        assert!(!ended.push(pending_end(999, 5 * S)));
        assert_eq!(ended.audit_unwritten(), 1);
        assert!(!ended.push(pending_end(1000, 5 * S)));
        assert_eq!(ended.audit_unwritten(), 2);
    }

    // Derivation: pruning keeps the newer ones in order and drops the older ones among them.
    // REQ: OA-SAF-012
    #[test]
    fn pruning_keeps_the_recent_ones_in_order() {
        let mut ended = EndedControls::new();
        for (id, end) in [(1, 0), (2, 30 * S), (3, S), (4, 50 * S)] {
            assert!(ended.push(ended_at(id, end)));
        }
        ended.prune(62 * S);
        let ids: Vec<_> = ended.items().iter().map(|c| c.id).collect();
        assert_eq!(ids, [2, 4]);
    }

    // Derivation: a full record holds `ENDED_CAP` and refuses the next one; housekeeping counts
    // each end it cannot hold into the table's event losses, which the safety banner shows.
    // REQ: OA-SAF-012
    #[test]
    fn a_full_record_counts_the_ends_it_cannot_hold_as_event_losses() {
        let mut ended = EndedControls::new();
        for id in 0..ENDED_CAP as u32 {
            assert!(ended.push(ended_at(id, 5 * S)));
        }
        assert_eq!(ended.items().len(), ENDED_CAP);
        assert!(!ended.push(ended_at(999, 5 * S)));
        assert_eq!(ended.items().len(), ENDED_CAP);

        let mut table = Box::new(inhibits_new());
        let mut policy = inhibit_config_none();
        policy.max_alert_suppression_ns = Some(10 * S);
        for n in 0..3u32 {
            oa_safety::inhibit::pair_suppress_create(
                &mut table,
                &policy,
                &PairSuppressRequest {
                    addr_a: 1 + n,
                    addr_b: 100,
                    alert_start_ns: 0,
                    start_ns: S,
                    end_ns: 2 * S,
                    text: AlertControlText {
                        reason: "R",
                        author: "P1",
                    },
                },
                S,
            )
            .unwrap();
        }
        assert_eq!(oa_safety::inhibit::events_overflow(&table), 0);
        housekeeping(&mut table, &mut ended, 3 * S);
        assert_eq!(oa_safety::inhibit::events_overflow(&table), 3);
        assert_eq!(ended.items().len(), ENDED_CAP);
        assert!(pair_suppressions(&table).is_empty());
    }

    /// One pair control of aircraft 1 and 2 on the alert that started at 1 s, in force from 2 s up
    /// to 5 s.
    fn one_suppressed_pair() -> Box<oa_safety::inhibit::InhibitTable> {
        let mut table = Box::new(inhibits_new());
        let mut policy = inhibit_config_none();
        policy.max_alert_suppression_ns = Some(10 * S);
        oa_safety::inhibit::pair_suppress_create(
            &mut table,
            &policy,
            &PairSuppressRequest {
                addr_a: 2,
                addr_b: 1,
                alert_start_ns: S,
                start_ns: 2 * S,
                end_ns: 5 * S,
                text: AlertControlText {
                    reason: "R",
                    author: "P1",
                },
            },
            2 * S,
        )
        .unwrap();
        table
    }

    fn open_alert(addr_a: u32, addr_b: u32, start_ns: i64) -> oa_ca::Alert {
        oa_ca::Alert {
            addr_a,
            addr_b,
            start_ns,
            end_ns: start_ns,
            peak_ns: start_ns,
            ttl_first_s: 0.0,
            ttl_peak_s: 0.0,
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
            ticks_current: 1,
            ticks_unevaluated: 0,
            flags: 0,
            ground_either: 0,
            area_shown: 0,
        }
    }

    // The mark is on both aircraft of the suppressed pair's own alert, in either address order,
    // only from the control's start up to and not including its end; never for another pair that
    // shares an aircraft or a start time, nor for a later alert of the same pair.
    // REQ: OA-CA-061
    #[test]
    fn the_ci_mark_is_for_the_suppressed_pairs_own_alert_while_the_control_is_in_force() {
        let table = one_suppressed_pair();
        let own = [open_alert(1, 2, S)];
        assert_eq!(inhibited_addresses(&table, &own, 2 * S), [1, 2]);
        assert_eq!(
            inhibited_addresses(&table, &[open_alert(2, 1, S)], 2 * S),
            [1, 2]
        );
        assert_eq!(inhibited_addresses(&table, &own, 5 * S - 1), [1, 2]);
        for now_ns in [2 * S - 1, 5 * S, 6 * S] {
            assert!(
                inhibited_addresses(&table, &own, now_ns).is_empty(),
                "{now_ns}"
            );
        }
        for other in [
            open_alert(1, 3, S),
            open_alert(3, 2, S),
            open_alert(0, 2, S),
            open_alert(3, 4, S),
            open_alert(1, 2, S + 1),
        ] {
            assert!(
                inhibited_addresses(&table, &[other], 2 * S).is_empty(),
                "{other:?}"
            );
        }
    }

    // A control that has run out, or has not started, is not ended a second time as an alert
    // closure or a lost track; one in force is, with the reason the tracks give.
    // REQ: OA-CA-061
    #[test]
    fn only_a_control_in_force_is_ended_by_the_close_of_its_alert() {
        for now_ns in [2 * S - 1, 5 * S, 6 * S] {
            let mut table = one_suppressed_pair();
            assert!(end_pairs_without_alert(&mut table, &[], |_| true, now_ns).is_empty());
            assert_eq!(pair_suppressions(&table)[0].end_ns, 5 * S);
        }
        for (alive, reason) in [
            (3u32, EndReason::AlertClosed),
            (1, EndReason::TrackLost),
            (2, EndReason::TrackLost),
        ] {
            let mut table = one_suppressed_pair();
            let id = pair_suppressions(&table)[0].id;
            // `alive` names the aircraft with no track, 3 being neither of the pair.
            let lost = end_pairs_without_alert(&mut table, &[], |a| a != alive, 3 * S);
            assert_eq!(lost, [(id, reason)]);
            assert_eq!(pair_suppressions(&table)[0].end_ns, 3 * S);
        }
        let mut table = one_suppressed_pair();
        let own = [open_alert(1, 2, S)];
        assert!(end_pairs_without_alert(&mut table, &own, |_| false, 3 * S).is_empty());
        // Another pair that shares an aircraft, or a later alert of the same pair, does not keep it.
        for other in [
            open_alert(1, 3, S),
            open_alert(0, 2, S),
            open_alert(3, 4, S),
            open_alert(1, 2, S + 1),
        ] {
            let mut table = one_suppressed_pair();
            let id = pair_suppressions(&table)[0].id;
            let lost = end_pairs_without_alert(&mut table, &[other], |_| true, 3 * S);
            assert_eq!(lost, [(id, EndReason::AlertClosed)]);
        }
    }

    // Derivation: the largest record the family writes is a command with the most text: an area
    // inhibit of 32 vertices (the library's most) at the widest coordinates, a group of 64
    // addresses (its most), a principal of 20 digits, the longest reason and a claimed role, and as a
    // refusal the longest refusal text. A row of the outbox holds every one of them, so a command
    // that is accepted today is not refused for its length once records are queued.
    // REQ: OA-REG-116
    #[test]
    fn the_largest_command_the_family_accepts_fits_a_row_of_the_outbox() {
        let vertices: Vec<Vertex> = (0..32)
            .map(|i| (-899_999_999 + i, -1_799_999_999 + i))
            .collect();
        let requests = [
            AlertControlRequest::AreaInhibit {
                vertices,
                alt_low_ft: -2000,
                alt_high_ft: 60_000,
                duration_ns: i64::MAX,
            },
            AlertControlRequest::GroupSuppress {
                members: (0..64).map(|i| 0x00FF_FFFF - i).collect(),
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                duration_ns: i64::MAX,
            },
        ];
        for request in requests {
            let cmd = AlertControlCommand {
                principal: u64::MAX,
                time_ns: u64::MAX >> 1,
                reason: "R".repeat(200),
                role: Some(oa_audit_core::Role::Configure),
                request,
            };
            let planned = plan(&cmd, &[], i64::MAX);
            let applied = Applied {
                id: u32::MAX,
                removed: false,
                start_ns: i64::MAX,
                end_ns: i64::MAX,
            };
            let refusal = "x".repeat(400);
            for outcome in [Ok(&applied), Err(refusal.as_str())] {
                let event = audit_event(
                    cmd.principal,
                    oa_audit_core::Role::Configure,
                    &planned,
                    &cmd,
                    outcome,
                )
                .unwrap();
                let row = crate::entry_pending::Queued::from_event(&event, Some(u64::MAX), None);
                assert!(
                    row.is_ok(),
                    "{} bytes against {}",
                    event.details_len,
                    crate::entry_pending::ROW_DETAILS_MAX
                );
            }
        }
    }
}

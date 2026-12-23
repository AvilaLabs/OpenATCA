//! Inhibition objects (**core**, B1, B2), M5 design rule 2: an inhibition is an object, never a
//! setting. It has an area, an altitude band, a start, an end no later than the maximum the
//! configuration allows for its net, a reason and the name of whoever set it. It is logged when
//! made, when it expires and when it is removed early, and every alert it suppresses is recorded
//! so a replay can show what it hid. There is no permanent inhibition and no way to switch a net
//! off for an area except by such an object. (Guam, 1997: the MSAW inhibition and its poor
//! management were named by the NTSB.)
//!
//! Rules of the table:
//! * In force at `t` means `start <= t < end`: the start instant is in, the end instant is out.
//! * The band is inclusive at both ends. An alert candidate whose altitude is unknown is never
//!   suppressed: a band cannot be checked against a missing altitude (rule 4).
//! * A request that is not valid, or that finds the table full, is refused and counted; no
//!   inhibition is ever evicted to make room.
//! * An expired inhibition leaves the table once its "expired, review" event is in the event log.
//!   If the log is full the inhibition stays (not in force, counted by [`inhibits_expired_waiting`])
//!   until the shell drains the log, so no expiry is ever unreported.
//! * The suppressed-alert log is bounded; an entry that does not fit is counted in
//!   [`suppressed_overflow`], never silently lost.

use crate::geom::{polygon_contains, polygon_extent, polygon_new, Polygon, Vertex, POLYGON_EMPTY};
use crate::net::{net_index, NetId, NET_COUNT};

mod terrain;
pub use terrain::{
    function_inhibit_create, function_inhibits_slice, inhibits_set_volumes, is_open_ended,
    volume_inhibit_create, volumes_slice, AdaptedVolume, FunctionInhibit, VolumeError,
    MAX_ADAPTED_VOLUMES,
};

/// Most inhibitions retained at once, all nets. C2: a facility runs a few deliberate inhibitions at a
/// time (a closed range, a helicopter route, a noisy approach); 64 is more than 15 per net, so
/// reaching it means the inhibitions themselves need review. A request past it is refused.
pub const INHIBIT_CAP: usize = 64;
/// Bytes of the reason text. 32 holds a plain sentence fragment ("RANGE 3 TEST FIRING"); longer
/// text is refused, not cut.
pub const REASON_BYTES: usize = 32;
/// Bytes of the author text: a controller or supervisor identifier.
pub const AUTHOR_BYTES: usize = 24;
/// Entries of the suppressed-alert log. C2: one entry per suppressed alert candidate per cycle;
/// 4096 is about 68 minutes of one persistently suppressed pair at 1 Hz (40 bytes each, 160 KiB),
/// and the shell drains the log into the replay record far sooner. Full means counted overflow.
pub const SUPPRESSED_CAP: usize = 4096;
/// Exact-aircraft controls retained in the facility table. A request past this bound is refused.
pub const PAIR_SUPPRESS_CAP: usize = 128;
/// Set-of-aircraft controls retained in the facility table.
pub const GROUP_SUPPRESS_CAP: usize = 16;
/// Maximum aircraft in one group control. Membership is checked as a set; duplicates are refused.
pub const GROUP_TRACK_CAP: usize = 64;
/// Maximum work needed to check every pair and group control once.
pub const CONTROL_LOOKUP_WORK_MAX: u32 =
    (PAIR_SUPPRESS_CAP + GROUP_SUPPRESS_CAP * GROUP_TRACK_CAP) as u32;
/// Entries of the event log. C2: about four events per inhibition over its life (made, expired
/// or removed) for the whole table.
pub const EVENT_CAP: usize = 256;

/// Per-track inhibitions retained at once, all nets (a track is inhibited for a stated case, a
/// handful at a time; a request past the bound is refused).
pub const TRACK_INHIBIT_CAP: usize = 32;

/// Emergency-code acknowledgments retained at once (one for each aircraft whose emergency alert a
/// controller has acknowledged). A controller acknowledges by hand, so a sector has few: 16 is the
/// number of group controls the table holds ([`GROUP_SUPPRESS_CAP`]) and more than the emergencies
/// any position has at one time. The table is held by value in the inhibit table, and the demo
/// engine's debug stack (2 MiB) has little room left, so the bound is kept small: 16 x 80 bytes.
/// A request past the bound is refused.
pub const EMERGENCY_ACK_CAP: usize = 16;

/// The configured maximum duration of a net that has no clock limit: an inhibition on it may be
/// open-ended (`end_ns` = [`OPEN_END`]) and then ends only by removal or its own end condition. A
/// net with any other maximum keeps its cap exactly.
pub const NO_DURATION_LIMIT: i64 = i64::MAX;
/// The end of an open-ended inhibition: never reached by a clock.
pub const OPEN_END: TimeNs = i64::MAX;

/// Time in nanoseconds since the epoch.
pub type TimeNs = i64;

/// One inhibition. Plain data; only [`inhibit_create`] makes a valid one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Inhibition {
    pub start_ns: TimeNs,
    pub end_ns: TimeNs,
    pub id: u32,
    pub alt_low_ft: i32,
    pub alt_high_ft: i32,
    pub area: Polygon,
    /// ASCII, zero padded.
    pub reason: [u8; REASON_BYTES],
    pub author: [u8; AUTHOR_BYTES],
    pub net: NetId,
    /// The adapted volume this inhibition covers ([`AdaptedVolume::id`]); 0 for an area that is
    /// not an adapted volume.
    pub volume: u32,
}
// Budget: scanned for every alert candidate; the polygon (260), two times (16), id and band (12),
// the two texts (56), the net and the volume id, padded to the 8-byte alignment of the times.
const _: () = assert!(core::mem::size_of::<Inhibition>() == 352);

const EMPTY: Inhibition = Inhibition {
    start_ns: 0,
    end_ns: 0,
    id: 0,
    alt_low_ft: 0,
    alt_high_ft: 0,
    area: POLYGON_EMPTY,
    reason: [0; REASON_BYTES],
    author: [0; AUTHOR_BYTES],
    net: NetId::ConflictAlert,
    volume: 0,
};

/// Why one track is inhibited: a closed list. (JO 7110.65BB 5-13-2.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TrackCase {
    /// A VFR flight the pilot has not asked alerts for.
    Vfr = 1,
    /// An IFR flight whose clearance is cancelled, the pilot not asking for alerts.
    IfrCancelled = 2,
    /// A flight known to be below the minimum altitude (a low-level military route, say).
    BelowMinKnown = 3,
}

impl TrackCase {
    /// The word an operator types and a log shows.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Vfr => "VFR",
            Self::IfrCancelled => "IFR_CANCELLED",
            Self::BelowMinKnown => "BELOW_MIN_KNOWN",
        }
    }

    /// The number a log writes for the case.
    pub const fn tag(self) -> u8 {
        self as u8
    }

    /// The case a number names; any other number is `None`.
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Vfr),
            2 => Some(Self::IfrCancelled),
            3 => Some(Self::BelowMinKnown),
            _ => None,
        }
    }

    /// The case a word names; any other text is `None`.
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "VFR" => Some(Self::Vfr),
            "IFR_CANCELLED" => Some(Self::IfrCancelled),
            "BELOW_MIN_KNOWN" => Some(Self::BelowMinKnown),
            _ => None,
        }
    }
}

/// One inhibition of one track. It has no end time: it ends by removal, by the track dropping or
/// by the flight's active status ending. Only [`track_inhibit_create`] makes a valid one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct TrackInhibit {
    pub start_ns: TimeNs,
    pub id: u32,
    /// The track's address.
    pub addr: u32,
    pub reason: [u8; REASON_BYTES],
    pub author: [u8; AUTHOR_BYTES],
    pub net: NetId,
    pub case: TrackCase,
    /// True once a sweep has seen the flight's status active. The status ends the inhibition only
    /// after it was seen active: a flight whose clearance was already cancelled when the inhibition
    /// was made (the case [`TrackCase::IfrCancelled`]) never had an active status to end.
    pub seen_active: bool,
}
// Budget: scanned once per violating track per cycle; times and ids (16), two texts (56), three
// bytes, padded to the 8-byte alignment.
const _: () = assert!(core::mem::size_of::<TrackInhibit>() == 80);

const TRACK_EMPTY: TrackInhibit = TrackInhibit {
    start_ns: 0,
    id: 0,
    addr: 0,
    reason: [0; REASON_BYTES],
    author: [0; AUTHOR_BYTES],
    net: NetId::ConflictAlert,
    case: TrackCase::Vfr,
    seen_active: false,
};

/// What a per-track inhibition asks for. Plain data, borrowed.
// A7.2: cold struct, size guard waived (one per request).
#[derive(Clone, Copy, Debug)]
pub struct TrackInhibitRequest<'a> {
    pub net: NetId,
    pub addr: u32,
    pub case: TrackCase,
    pub start_ns: TimeNs,
    pub reason: &'a str,
    pub author: &'a str,
}

/// A track the shell holds now, and whether its flight is still active: the input of
/// [`track_inhibits_sweep`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackLive {
    pub addr: u32,
    pub active: bool,
}

/// How many per-track inhibitions ended each way since the table was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackEnds {
    pub dropped: u64,
    pub status_ended: u64,
}

/// The maximum duration of an inhibition on each net, from the configuration. There is no default:
/// a net without a maximum accepts no inhibition.
// A7.2: cold struct, size guard waived (one per facility).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InhibitConfig {
    pub max_duration_ns: [Option<i64>; NET_COUNT],
    /// An inhibition may start at most this far after the time of the request. No default.
    pub max_start_ahead_ns: Option<i64>,
    /// The latitude and the longitude extent of an inhibition area, 1e-7 degree, at most. No
    /// default: an area is as large as the facility says and no larger.
    pub max_extent_e7: Option<i32>,
    /// Maximum finite duration for exact-pair/group CA alert controls. No default.
    pub max_alert_suppression_ns: Option<i64>,
    /// Issued facility policy authorizing military special-operation group suppression.
    pub allow_military_group_suppression: bool,
}

/// A configuration that allows no inhibition on any net.
pub const fn inhibit_config_none() -> InhibitConfig {
    InhibitConfig {
        max_duration_ns: [None; NET_COUNT],
        max_start_ahead_ns: None,
        max_extent_e7: None,
        max_alert_suppression_ns: None,
        allow_military_group_suppression: false,
    }
}

/// What a controller or supervisor asks for. Plain data, borrowed.
// A7.2: cold struct, size guard waived (one per request).
#[derive(Clone, Copy, Debug)]
pub struct InhibitRequest<'a> {
    pub net: NetId,
    pub vertices: &'a [Vertex],
    pub alt_low_ft: i32,
    pub alt_high_ft: i32,
    pub start_ns: TimeNs,
    pub end_ns: TimeNs,
    pub reason: &'a str,
    pub author: &'a str,
}

/// Why a request was refused. Each refusal is counted in the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InhibitError {
    /// The configuration has no maximum duration for the net (or not a positive one).
    NoMaxConfigured,
    /// The configuration has no start horizon (or not a non-negative one).
    NoStartHorizonConfigured,
    /// The configuration has no maximum extent (or not a positive one).
    NoExtentConfigured,
    EndNotAfterStart,
    /// The start is further ahead than the configured horizon.
    StartTooFar,
    /// The area is wider or taller than the configured maximum extent.
    AreaTooLarge,
    /// The event log has no room to record the creation: the request is refused, never made
    /// without its record.
    EventLogFull,
    /// Every id has been used.
    IdsExhausted,
    /// The end is already past at the time of the request.
    AlreadyExpired,
    TooLong,
    BadPolygon(&'static str),
    /// The band's low limit is above its high limit.
    BadBand,
    EmptyReason,
    EmptyAuthor,
    /// The text is longer than its field or has a character outside printable ASCII.
    BadText(&'static str),
    TableFull,
    /// Invalid explicit alert-control key, time window, member set, or text.
    BadAlertControl,
    /// Pair or group control table is full.
    AlertControlFull,
    /// Control IDs have been exhausted.
    AlertControlIdsExhausted,
    /// Lookup budget was too small to inspect all bounded control records.
    AlertControlWorkLimit,
    /// A per-track inhibition needs a net whose configuration has no duration limit
    /// ([`NO_DURATION_LIMIT`]); this net has a cap.
    NotOpenEnded,
    /// The track address is zero.
    BadTrackAddress,
    /// The track already has an inhibition in force on the net.
    TrackAlreadyInhibited,
    /// The per-track table is full.
    TrackTableFull,
    /// The volume id names no adapted volume of the facility.
    UnknownVolume,
    /// The adapted volume already has an inhibition in force on the net.
    VolumeAlreadyInhibited,
    /// The net already has a whole-function inhibition in force.
    FunctionAlreadyInhibited,
    /// The emergency code is not 7700, 7600, 7500 or 7400.
    BadEmergencyCode,
    /// The aircraft's emergency alert is already acknowledged.
    EmergencyAlreadyAcknowledged,
    /// The emergency acknowledgment table is full.
    EmergencyAckFull,
}

/// Why a removal was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoveError {
    NotFound,
    /// The event log has no room for the record of the removal (two slots for an expired
    /// inhibition still waiting): the inhibition stays, and stays visible.
    EventLogFull,
    /// The author text is empty, too long or not printable ASCII: a removal names who did it.
    BadAuthor,
}

/// What an event is about: the inhibition of a net's alerts, or the acknowledgment of an
/// aircraft's emergency alert (net 10, which is no [`NetId`]: a per-net table would grow by it).
/// A reader that counts or reports events by net sees the second as none of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Net(NetId),
    EmergencyCode,
}

impl Subject {
    /// The net an event is about, or `None` for an emergency acknowledgment.
    pub const fn net(self) -> Option<NetId> {
        match self {
            Self::Net(net) => Some(net),
            Self::EmergencyCode => None,
        }
    }
}

/// What happened to an inhibition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EventKind {
    Created = 0,
    /// The end passed: the inhibition left the table and must be reviewed.
    Expired = 1,
    /// Removed before its end by an explicit action; `by` names who.
    Removed = 2,
    /// A per-track inhibition ended because its track is no longer held.
    TrackDropped = 3,
    /// A per-track inhibition ended because the flight's active status ended.
    StatusEnded = 4,
    /// An emergency acknowledgment ended because its alert is gone (the code left the emergency
    /// value, or the track dropped).
    AlertEnded = 5,
}

/// One entry of the event log. For `Created` and `Expired`, `by` is the inhibition's author; for
/// `Removed`, whoever removed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Event {
    pub time_ns: TimeNs,
    pub id: u32,
    pub kind: EventKind,
    pub subject: Subject,
    pub by: [u8; AUTHOR_BYTES],
}
// Budget: held 256, written on a rare action; the time, id, two bytes and the author.
const _: () = assert!(core::mem::size_of::<Event>() == 40);

const EVENT_EMPTY: Event = Event {
    time_ns: 0,
    id: 0,
    kind: EventKind::Created,
    subject: Subject::Net(NetId::ConflictAlert),
    by: [0; AUTHOR_BYTES],
};

/// One alert candidate that an inhibition hid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Suppressed {
    pub time_ns: TimeNs,
    /// The exact alert instance; zero for legacy area-only callers without pair identity.
    pub alert_start_ns: TimeNs,
    /// Inhibition ID when `source == 0`, otherwise the explicit pair/group control ID.
    pub inhibition_id: u32,
    pub addr_a: u32,
    pub addr_b: u32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub net: NetId,
    /// 0 area inhibition, 1 pair control, 2 group control, 3 per-track inhibition, 4 whole-function
    /// inhibition.
    pub source: u8,
}
// Budget: one bounded acknowledgement/audit record per suppressed alert instance.
const _: () = assert!(core::mem::size_of::<Suppressed>() == 40);

const SUPPRESSED_EMPTY: Suppressed = Suppressed {
    time_ns: 0,
    alert_start_ns: 0,
    inhibition_id: 0,
    addr_a: 0,
    addr_b: 0,
    lat_e7: 0,
    lon_e7: 0,
    net: NetId::ConflictAlert,
    source: 0,
};

const PAIR_SUPPRESSION_EMPTY: PairSuppression = PairSuppression {
    start_ns: 0,
    end_ns: 0,
    alert_start_ns: 0,
    id: 0,
    addr_a: 0,
    addr_b: 0,
    reason: [0; REASON_BYTES],
    author: [0; AUTHOR_BYTES],
};

const GROUP_SUPPRESSION_EMPTY: GroupSuppression = GroupSuppression {
    start_ns: 0,
    end_ns: 0,
    id: 0,
    member_count: 0,
    members: [0; GROUP_TRACK_CAP],
    reason: [0; REASON_BYTES],
    author: [0; AUTHOR_BYTES],
};

/// A suppression for one currently identified alert instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct PairSuppression {
    pub start_ns: TimeNs,
    pub end_ns: TimeNs,
    pub alert_start_ns: TimeNs,
    pub id: u32,
    pub addr_a: u32,
    pub addr_b: u32,
    pub reason: [u8; REASON_BYTES],
    pub author: [u8; AUTHOR_BYTES],
}
// Budget: 128 active records, checked on each pair; exact size catches record growth.
const _: () = assert!(core::mem::size_of::<PairSuppression>() == 96);

/// A suppression among members of an explicit aircraft set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct GroupSuppression {
    pub start_ns: TimeNs,
    pub end_ns: TimeNs,
    pub id: u32,
    pub member_count: u8,
    pub members: [u32; GROUP_TRACK_CAP],
    pub reason: [u8; REASON_BYTES],
    pub author: [u8; AUTHOR_BYTES],
}
// Budget: 16 active records, checked on each pair; exact size catches record growth.
const _: () = assert!(core::mem::size_of::<GroupSuppression>() == 336);

/// Reason and author are required for every explicit alert suppression.
#[derive(Clone, Copy, Debug)]
pub struct AlertControlText<'a> {
    pub reason: &'a str,
    pub author: &'a str,
}

/// One specific pair alert to suppress for a finite window.
#[derive(Clone, Copy, Debug)]
pub struct PairSuppressRequest<'a> {
    pub addr_a: u32,
    pub addr_b: u32,
    pub alert_start_ns: TimeNs,
    pub start_ns: TimeNs,
    pub end_ns: TimeNs,
    pub text: AlertControlText<'a>,
}

/// Alerts between any two members of `members` are suppressed during this finite window.
#[derive(Clone, Copy, Debug)]
pub struct GroupSuppressRequest<'a> {
    pub members: &'a [u32],
    pub start_ns: TimeNs,
    pub end_ns: TimeNs,
    pub purpose: GroupSuppressPurpose,
    pub text: AlertControlText<'a>,
}

/// Group-suppression purpose. Only the FAA's specific military-special-operation case is
/// accepted; `Other` exists so a caller's wrong-purpose request is refused explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum GroupSuppressPurpose {
    MilitarySpecialOperation = 1,
    Other = 255,
}

/// A place an area inhibition is looked up at: latitude and longitude, 1e-7 degree, and altitude,
/// feet (`None` if it is unknown).
pub type InhibitPlace = (i32, i32, Option<i32>);

/// One alert candidate shared by the area and explicit pair/group control queries.
#[derive(Clone, Copy, Debug)]
pub struct AlertCandidate {
    pub net: NetId,
    pub addr_a: u32,
    pub addr_b: u32,
    pub alert_start_ns: TimeNs,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub alt_ft: Option<i32>,
    /// Where each aircraft is itself. `lat_e7`, `lon_e7` and `alt_ft` are the alert's own, the
    /// midpoint of the pair, and an area hides the pair only when it holds all three.
    pub own: [InhibitPlace; 2],
    pub now_ns: TimeNs,
    pub control_work_budget: u32,
}

/// The inhibitions in force at one position and time: `count` ids in `ids`, in table order.
// A7.2: cold struct, size guard waived (a result on the stack).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Suppressors {
    pub count: u32,
    pub ids: [u32; INHIBIT_CAP],
}

/// The table, its logs and its counters. Fixed arrays, allocated once (C1); fields are private,
/// the free functions below are the only way in.
/// The next control identifier: the one after the last issued, coming round to 1 after the last
/// before `u32::MAX` and passing over any identifier a control still holds, so the identifiers
/// are not a lifetime count. None only if every identifier tried is held, which the table's
/// capacities make impossible (it holds fewer controls than that).
fn free_id(t: &InhibitTable) -> Option<u32> {
    let held = |id: u32| {
        t.items.iter().take(t.len).any(|x| x.id == id)
            || t.pair_controls
                .iter()
                .take(t.pair_controls_len)
                .any(|x| x.id == id)
            || t.group_controls
                .iter()
                .take(t.group_controls_len)
                .any(|x| x.id == id)
            || t.tracks.iter().take(t.tracks_len).any(|x| x.id == id)
            || t.emergency_acks
                .iter()
                .take(t.emergency_acks_len)
                .any(|x| x.id == id)
            || t.functions.iter().any(|x| x.id == id)
    };
    let mut id = t.next_id;
    let tries = t
        .len
        .saturating_add(t.pair_controls_len)
        .saturating_add(t.group_controls_len)
        .saturating_add(t.tracks_len)
        .saturating_add(t.emergency_acks_len)
        .saturating_add(NET_COUNT)
        .saturating_add(1);
    for _ in 0..tries {
        if id == u32::MAX || id == 0 {
            id = 1;
        }
        if !held(id) {
            return Some(id);
        }
        id += 1;
    }
    None
}

// A7.2: cold struct, size guard waived (one per facility).
#[derive(Clone, Debug)]
pub struct InhibitTable {
    items: [Inhibition; INHIBIT_CAP],
    len: usize,
    next_id: u32,
    events: [Event; EVENT_CAP],
    events_len: usize,
    events_overflow: u64,
    suppressed: [Suppressed; SUPPRESSED_CAP],
    suppressed_len: usize,
    suppressed_overflow: u64,
    suppressed_overflow_net: [u64; NET_COUNT],
    pair_controls: [PairSuppression; PAIR_SUPPRESS_CAP],
    pair_controls_len: usize,
    group_controls: [GroupSuppression; GROUP_SUPPRESS_CAP],
    group_controls_len: usize,
    tracks: [TrackInhibit; TRACK_INHIBIT_CAP],
    tracks_len: usize,
    track_ends: TrackEnds,
    emergency_acks: [EmergencyAck; EMERGENCY_ACK_CAP],
    emergency_acks_len: usize,
    volumes: [AdaptedVolume; MAX_ADAPTED_VOLUMES],
    volumes_len: usize,
    functions: [FunctionInhibit; NET_COUNT],
    refused_control: u32,
    control_work_refused: u64,
    refused_full: u32,
    refused_event_full: u32,
    refused_invalid: u32,
}

/// An empty table. The one allocation of the subsystem is the caller's, for the value itself
/// (about 200 KiB with all bounded logs/control tables): box it once at start.
pub fn inhibits_new() -> InhibitTable {
    InhibitTable {
        items: [EMPTY; INHIBIT_CAP],
        len: 0,
        next_id: 1,
        events: [EVENT_EMPTY; EVENT_CAP],
        events_len: 0,
        events_overflow: 0,
        suppressed: [SUPPRESSED_EMPTY; SUPPRESSED_CAP],
        suppressed_len: 0,
        suppressed_overflow: 0,
        suppressed_overflow_net: [0; NET_COUNT],
        pair_controls: [PAIR_SUPPRESSION_EMPTY; PAIR_SUPPRESS_CAP],
        pair_controls_len: 0,
        group_controls: [GROUP_SUPPRESSION_EMPTY; GROUP_SUPPRESS_CAP],
        group_controls_len: 0,
        tracks: [TRACK_EMPTY; TRACK_INHIBIT_CAP],
        tracks_len: 0,
        track_ends: TrackEnds {
            dropped: 0,
            status_ended: 0,
        },
        emergency_acks: [EMERGENCY_ACK_EMPTY; EMERGENCY_ACK_CAP],
        emergency_acks_len: 0,
        volumes: [terrain::VOLUME_EMPTY; MAX_ADAPTED_VOLUMES],
        volumes_len: 0,
        functions: [terrain::FUNCTION_EMPTY; NET_COUNT],
        refused_control: 0,
        control_work_refused: 0,
        refused_full: 0,
        refused_event_full: 0,
        refused_invalid: 0,
    }
}

/// The text of a zero-padded field: the bytes before the first zero. Empty if it is not valid
/// UTF-8 (it is ASCII by construction).
pub fn text_of(field: &[u8]) -> &str {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    field
        .get(..end)
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("")
}

fn text_put<const N: usize>(s: &str, empty: InhibitError) -> Result<[u8; N], InhibitError> {
    if s.is_empty() {
        return Err(empty);
    }
    if s.len() > N {
        return Err(InhibitError::BadText("text longer than its field"));
    }
    if !s.bytes().all(|b| (0x20..0x7F).contains(&b)) {
        return Err(InhibitError::BadText("text is not printable ASCII"));
    }
    let mut out = [0u8; N];
    for (d, b) in out.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    Ok(out)
}

fn control_text_put(
    text: AlertControlText<'_>,
) -> Result<([u8; REASON_BYTES], [u8; AUTHOR_BYTES]), InhibitError> {
    let reason = text_put(text.reason, InhibitError::EmptyReason)?;
    let author = text_put(text.author, InhibitError::EmptyAuthor)?;
    Ok((reason, author))
}

fn control_window(start_ns: TimeNs, end_ns: TimeNs, now_ns: TimeNs, max_duration_ns: i64) -> bool {
    max_duration_ns > 0
        && start_ns < end_ns
        && end_ns > now_ns
        && end_ns
            .checked_sub(start_ns)
            .is_some_and(|span| span <= max_duration_ns)
}

/// Adds a finite control for one exact pair alert. The pair and alert start identify one instance;
/// a later alert between the same aircraft is unaffected. Expired controls remain bounded records
/// until the operator drains/rebuilds the facility table; capacity refusals are counted.
pub fn pair_suppress_create(
    t: &mut InhibitTable,
    cfg: &InhibitConfig,
    r: &PairSuppressRequest<'_>,
    now_ns: TimeNs,
) -> Result<u32, InhibitError> {
    let (addr_a, addr_b) = if r.addr_a < r.addr_b {
        (r.addr_a, r.addr_b)
    } else {
        (r.addr_b, r.addr_a)
    };
    let result = (|| {
        if addr_a == 0
            || addr_b == 0
            || addr_a == addr_b
            || r.alert_start_ns > now_ns
            || !cfg
                .max_alert_suppression_ns
                .is_some_and(|limit| control_window(r.start_ns, r.end_ns, now_ns, limit))
        {
            return Err(InhibitError::BadAlertControl);
        }
        let (reason, author) = control_text_put(r.text)?;
        if t.pair_controls_len >= PAIR_SUPPRESS_CAP {
            return Err(InhibitError::AlertControlFull);
        }
        let Some(id) = free_id(t) else {
            return Err(InhibitError::AlertControlIdsExhausted);
        };
        if t.pair_controls.iter().take(t.pair_controls_len).any(|old| {
            old.addr_a == addr_a
                && old.addr_b == addr_b
                && old.alert_start_ns == r.alert_start_ns
                && r.start_ns < old.end_ns
                && old.start_ns < r.end_ns
        }) {
            return Err(InhibitError::BadAlertControl);
        }
        let Some(slot) = t.pair_controls.get_mut(t.pair_controls_len) else {
            return Err(InhibitError::AlertControlFull);
        };
        *slot = PairSuppression {
            start_ns: r.start_ns,
            end_ns: r.end_ns,
            alert_start_ns: r.alert_start_ns,
            id,
            addr_a,
            addr_b,
            reason,
            author,
        };
        t.pair_controls_len += 1;
        t.next_id = id + 1;
        Ok(id)
    })();
    if result.is_err() {
        t.refused_control = t.refused_control.saturating_add(1);
    }
    result
}

/// Adds a finite group control. Members are stored in canonical address order and must be distinct.
pub fn group_suppress_create(
    t: &mut InhibitTable,
    cfg: &InhibitConfig,
    r: &GroupSuppressRequest<'_>,
    now_ns: TimeNs,
) -> Result<u32, InhibitError> {
    let result = (|| {
        if r.members.len() < 2
            || r.members.len() > GROUP_TRACK_CAP
            || r.purpose != GroupSuppressPurpose::MilitarySpecialOperation
            || !cfg.allow_military_group_suppression
            || !cfg
                .max_alert_suppression_ns
                .is_some_and(|limit| control_window(r.start_ns, r.end_ns, now_ns, limit))
        {
            return Err(InhibitError::BadAlertControl);
        }
        let (reason, author) = control_text_put(r.text)?;
        let mut members = [0u32; GROUP_TRACK_CAP];
        for (i, &addr) in r.members.iter().enumerate() {
            if addr == 0 {
                return Err(InhibitError::BadAlertControl);
            }
            let mut j = i;
            while j > 0 {
                let previous = members
                    .get(j - 1)
                    .copied()
                    .ok_or(InhibitError::BadAlertControl)?;
                if previous <= addr {
                    break;
                }
                *members.get_mut(j).ok_or(InhibitError::BadAlertControl)? = previous;
                j -= 1;
            }
            if j > 0 && members.get(j - 1).copied() == Some(addr) {
                return Err(InhibitError::BadAlertControl);
            }
            *members.get_mut(j).ok_or(InhibitError::BadAlertControl)? = addr;
        }
        if t.group_controls
            .iter()
            .take(t.group_controls_len)
            .any(|old| {
                let old_members = old
                    .members
                    .get(..usize::from(old.member_count))
                    .unwrap_or(&[]);
                old_members == members.get(..r.members.len()).unwrap_or(&[])
                    && r.start_ns < old.end_ns
                    && old.start_ns < r.end_ns
            })
        {
            return Err(InhibitError::BadAlertControl);
        }
        if t.group_controls_len >= GROUP_SUPPRESS_CAP {
            return Err(InhibitError::AlertControlFull);
        }
        let Some(id) = free_id(t) else {
            return Err(InhibitError::AlertControlIdsExhausted);
        };
        let Some(slot) = t.group_controls.get_mut(t.group_controls_len) else {
            return Err(InhibitError::AlertControlFull);
        };
        *slot = GroupSuppression {
            start_ns: r.start_ns,
            end_ns: r.end_ns,
            id,
            member_count: r.members.len() as u8,
            members,
            reason,
            author,
        };
        t.group_controls_len += 1;
        t.next_id = id + 1;
        Ok(id)
    })();
    if result.is_err() {
        t.refused_control = t.refused_control.saturating_add(1);
    }
    result
}

/// Reports whether a pair is explicitly controlled and records a suppression only for the actual
/// alert instance. Both aircraft must belong to a group; a single member does not suppress outsiders.
/// `work_budget` must cover the fixed worst case before any lookup begins.
pub fn alert_control_suppress(
    t: &mut InhibitTable,
    candidate: &AlertCandidate,
) -> Result<bool, InhibitError> {
    if candidate.control_work_budget < CONTROL_LOOKUP_WORK_MAX {
        t.control_work_refused = t.control_work_refused.saturating_add(1);
        return Err(InhibitError::AlertControlWorkLimit);
    }
    let (a, b) = if candidate.addr_a < candidate.addr_b {
        (candidate.addr_a, candidate.addr_b)
    } else {
        (candidate.addr_b, candidate.addr_a)
    };
    let mut matched = false;
    for i in 0..t.pair_controls_len {
        let Some(control) = t.pair_controls.get(i).copied() else {
            break;
        };
        if control.addr_a == a
            && control.addr_b == b
            && control.alert_start_ns == candidate.alert_start_ns
            && in_force(control.start_ns, control.end_ns, candidate.now_ns)
        {
            matched = true;
            log_control_suppression(t, candidate, a, b, control.id, 1);
        }
    }
    for i in 0..t.group_controls_len {
        let Some(control) = t.group_controls.get(i).copied() else {
            break;
        };
        if !in_force(control.start_ns, control.end_ns, candidate.now_ns) {
            continue;
        }
        let members = control
            .members
            .get(..usize::from(control.member_count))
            .unwrap_or(&[]);
        if members.contains(&a) && members.contains(&b) {
            matched = true;
            log_control_suppression(t, candidate, a, b, control.id, 2);
        }
    }
    Ok(matched)
}

fn log_control_suppression(
    t: &mut InhibitTable,
    candidate: &AlertCandidate,
    addr_a: u32,
    addr_b: u32,
    id: u32,
    source: u8,
) {
    let entry = Suppressed {
        time_ns: candidate.now_ns,
        alert_start_ns: candidate.alert_start_ns,
        inhibition_id: id,
        addr_a,
        addr_b,
        lat_e7: candidate.lat_e7,
        lon_e7: candidate.lon_e7,
        net: candidate.net,
        source,
    };
    if let Some(slot) = t.suppressed.get_mut(t.suppressed_len) {
        *slot = entry;
        t.suppressed_len += 1;
    } else {
        t.suppressed_overflow = t.suppressed_overflow.saturating_add(1);
        if let Some(n) = t.suppressed_overflow_net.get_mut(net_index(candidate.net)) {
            *n = n.saturating_add(1);
        }
    }
}

/// Number of refused explicit control requests.
pub fn alert_control_refused(t: &InhibitTable) -> u32 {
    t.refused_control
}

/// Number of control lookups refused because the caller supplied too little work budget.
pub fn alert_control_work_refused(t: &InhibitTable) -> u64 {
    t.control_work_refused
}

/// Pair-control records, creation order, including expired entries retained for audit.
pub fn pair_suppressions(t: &InhibitTable) -> &[PairSuppression] {
    t.pair_controls.get(..t.pair_controls_len).unwrap_or(&[])
}

/// Group-control records, creation order, including expired entries retained for audit.
pub fn group_suppressions(t: &InhibitTable) -> &[GroupSuppression] {
    t.group_controls.get(..t.group_controls_len).unwrap_or(&[])
}

/// Number of pair and group controls in force at `now_ns`.
pub fn alert_controls_in_force(t: &InhibitTable, now_ns: TimeNs) -> u32 {
    let pairs = pair_suppressions(t)
        .iter()
        .filter(|c| in_force(c.start_ns, c.end_ns, now_ns))
        .count();
    let groups = group_suppressions(t)
        .iter()
        .filter(|c| in_force(c.start_ns, c.end_ns, now_ns))
        .count();
    u32::try_from(pairs.saturating_add(groups)).unwrap_or(u32::MAX)
}

/// Ends the pair or group control `id` now, by an explicit action that names who did it. The
/// record stays in the table with its window cut at `now_ns`, so the alert is revealed from the
/// next cycle and the record still shows what was removed. A control already past its end, or an
/// unknown id, is `NotFound`. The caller's audit record is the durable account of the removal.
pub fn alert_control_remove(
    t: &mut InhibitTable,
    id: u32,
    by: &str,
    now_ns: TimeNs,
) -> Result<(), RemoveError> {
    text_put::<AUTHOR_BYTES>(by, InhibitError::EmptyAuthor).map_err(|_| RemoveError::BadAuthor)?;
    for control in t.pair_controls.iter_mut().take(t.pair_controls_len) {
        if control.id == id && control.end_ns > now_ns {
            control.start_ns = control.start_ns.min(now_ns);
            control.end_ns = now_ns;
            return Ok(());
        }
    }
    for control in t.group_controls.iter_mut().take(t.group_controls_len) {
        if control.id == id && control.end_ns > now_ns {
            control.start_ns = control.start_ns.min(now_ns);
            control.end_ns = now_ns;
            return Ok(());
        }
    }
    Err(RemoveError::NotFound)
}

/// What [`controls_rename_key`] did. Plain counts. A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControlsRenamed {
    /// Pair controls that named the old key and now name the new one.
    pub pairs: u32,
    /// Pair controls between the two keys themselves, in force and so ended (see
    /// [`controls_rename_key`]).
    pub pairs_removed: u32,
    /// Group controls that named the old key and now name the new one.
    pub groups: u32,
    /// Group controls that held both keys: the old member is gone and the group is one smaller.
    pub groups_joined: u32,
}

/// The most control changes one [`ControlChanges`] lists; one more is counted in `unlisted`.
pub const CONTROL_CHANGES_MAX: usize = 8;

/// [`ControlChange::kind`]: a pair control named the old key and names the new one.
pub const CONTROL_PAIR_CARRIED: u8 = 1;
/// [`ControlChange::kind`]: as [`CONTROL_PAIR_CARRIED`], and two open alerts of the pair became
/// one, so the control's alert start moved from the alert that went to the one that stands.
pub const CONTROL_PAIR_ON_JOINED_ALERT: u8 = 2;
/// [`ControlChange::kind`]: a pair control between the two keys themselves was ended.
pub const CONTROL_PAIR_REMOVED: u8 = 3;
/// [`ControlChange::kind`]: a group control named the old key and names the new one.
pub const CONTROL_GROUP_CARRIED: u8 = 4;
/// [`ControlChange::kind`]: a group control held both keys and lost the old member.
pub const CONTROL_GROUP_JOINED: u8 = 5;

/// One control a key change touched. Plain data. A7.2: cold, a few per key change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControlChange {
    pub id: u32,
    /// A `CONTROL_` kind; zero is an empty slot.
    pub kind: u8,
    /// The alert start the control named before and after (the same unless the alert joined
    /// another; zero for a group).
    pub alert_start_from_ns: i64,
    pub alert_start_to_ns: i64,
}

/// The controls a key change touched, in the order it touched them, bounded by
/// [`CONTROL_CHANGES_MAX`]. A7.2: cold, one per key change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControlChanges {
    pub items: [ControlChange; CONTROL_CHANGES_MAX],
    pub len: u8,
    /// Changes past the bound: counted, not listed.
    pub unlisted: u32,
}

impl ControlChanges {
    /// The listed changes.
    pub fn listed(&self) -> &[ControlChange] {
        self.items.get(..usize::from(self.len)).unwrap_or(&[])
    }

    fn push(&mut self, change: ControlChange) {
        match self.items.get_mut(usize::from(self.len)) {
            Some(slot) => {
                *slot = change;
                self.len += 1;
            }
            None => self.unlisted = self.unlisted.saturating_add(1),
        }
    }
}

/// Moves the pair and group controls of the key `old` to the key `new`, when the tracker gives an
/// aircraft another key (a radar-only track that takes an address), and lists each in `changes`.
/// A pair control keeps its alert start and stays in canonical order (`addr_a < addr_b`), which
/// the rename may reverse. A pair control between the two keys themselves would name one aircraft
/// twice: if it is in force at `now_ns` it is ended there, as [`alert_control_remove`] does (its
/// record stays, its window cut), counted in `pairs_removed` and listed; one already past its end
/// is left. A group that held both keys loses the old member. Windows (but for that end), ids,
/// reasons and authors are not touched, and the area inhibitions have no key.
pub fn controls_rename_key(
    t: &mut InhibitTable,
    old: u32,
    new: u32,
    now_ns: TimeNs,
    changes: &mut ControlChanges,
) -> ControlsRenamed {
    let mut out = ControlsRenamed::default();
    if old == new || new == 0 {
        return out;
    }
    for control in t.pair_controls.iter_mut().take(t.pair_controls_len) {
        let names_old = control.addr_a == old || control.addr_b == old;
        if !names_old {
            continue;
        }
        let other = if control.addr_a == old {
            control.addr_b
        } else {
            control.addr_a
        };
        if other == new {
            if control.end_ns > now_ns {
                control.start_ns = control.start_ns.min(now_ns);
                control.end_ns = now_ns;
                out.pairs_removed += 1;
                changes.push(ControlChange {
                    id: control.id,
                    kind: CONTROL_PAIR_REMOVED,
                    alert_start_from_ns: control.alert_start_ns,
                    alert_start_to_ns: control.alert_start_ns,
                });
            }
            continue;
        }
        control.addr_a = other.min(new);
        control.addr_b = other.max(new);
        out.pairs += 1;
        changes.push(ControlChange {
            id: control.id,
            kind: CONTROL_PAIR_CARRIED,
            alert_start_from_ns: control.alert_start_ns,
            alert_start_to_ns: control.alert_start_ns,
        });
    }
    for control in t.group_controls.iter_mut().take(t.group_controls_len) {
        let count = usize::from(control.member_count);
        let Some(members) = control.members.get_mut(..count) else {
            continue;
        };
        let Some(at) = members.iter().position(|m| *m == old) else {
            continue;
        };
        let kind = if members.contains(&new) {
            // The old member leaves: the last member takes its place, then the order is restored.
            let last = count - 1;
            members.swap(at, last);
            if let Some(slot) = control.members.get_mut(last) {
                *slot = 0;
            }
            control.member_count -= 1;
            out.groups_joined += 1;
            CONTROL_GROUP_JOINED
        } else if let Some(slot) = members.get_mut(at) {
            *slot = new;
            out.groups += 1;
            CONTROL_GROUP_CARRIED
        } else {
            continue;
        };
        changes.push(ControlChange {
            id: control.id,
            kind,
            alert_start_from_ns: 0,
            alert_start_to_ns: 0,
        });
        let count = usize::from(control.member_count);
        if let Some(members) = control.members.get_mut(..count) {
            members.sort_unstable();
        }
    }
    out
}

/// Gives the pair controls of the pair `(addr_a, addr_b)` that name the alert start `from_ns` the
/// alert start `to_ns`, and returns how many: two open alerts of one pair became one (the earlier
/// start stands) and the controls of the later one follow it. A control named for any other alert
/// start of the pair is not touched. Each control moved that `changes` lists as carried is listed
/// as [`CONTROL_PAIR_ON_JOINED_ALERT`] with both starts.
pub fn controls_move_alert_start(
    t: &mut InhibitTable,
    changes: &mut ControlChanges,
    addr_a: u32,
    addr_b: u32,
    from_ns: TimeNs,
    to_ns: TimeNs,
) -> u32 {
    let mut moved = 0u32;
    for control in t.pair_controls.iter_mut().take(t.pair_controls_len) {
        if control.addr_a == addr_a && control.addr_b == addr_b && control.alert_start_ns == from_ns
        {
            control.alert_start_ns = to_ns;
            moved += 1;
            let listed = changes
                .items
                .iter_mut()
                .take(usize::from(changes.len))
                .find(|c| c.id == control.id && c.kind == CONTROL_PAIR_CARRIED);
            match listed {
                Some(change) => {
                    change.kind = CONTROL_PAIR_ON_JOINED_ALERT;
                    change.alert_start_to_ns = to_ns;
                }
                None => changes.push(ControlChange {
                    id: control.id,
                    kind: CONTROL_PAIR_ON_JOINED_ALERT,
                    alert_start_from_ns: from_ns,
                    alert_start_to_ns: to_ns,
                }),
            }
        }
    }
    moved
}

/// Drops the pair and group controls whose end is at or before `now_ns` and returns how many, in
/// creation order, so a long session does not fill the fixed tables with spent records. The
/// caller keeps the audit record of each control before it is dropped.
pub fn alert_control_expire(t: &mut InhibitTable, now_ns: TimeNs) -> u32 {
    let mut kept = 0usize;
    for i in 0..t.pair_controls_len {
        if let Some(control) = t.pair_controls.get(i).copied() {
            if control.end_ns > now_ns {
                if let Some(slot) = t.pair_controls.get_mut(kept) {
                    *slot = control;
                }
                kept += 1;
            }
        }
    }
    let pairs_dropped = t.pair_controls_len - kept;
    for slot in t
        .pair_controls
        .iter_mut()
        .take(t.pair_controls_len)
        .skip(kept)
    {
        *slot = PAIR_SUPPRESSION_EMPTY;
    }
    t.pair_controls_len = kept;
    let mut kept = 0usize;
    for i in 0..t.group_controls_len {
        if let Some(control) = t.group_controls.get(i).copied() {
            if control.end_ns > now_ns {
                if let Some(slot) = t.group_controls.get_mut(kept) {
                    *slot = control;
                }
                kept += 1;
            }
        }
    }
    let groups_dropped = t.group_controls_len - kept;
    for slot in t
        .group_controls
        .iter_mut()
        .take(t.group_controls_len)
        .skip(kept)
    {
        *slot = GROUP_SUPPRESSION_EMPTY;
    }
    t.group_controls_len = kept;
    u32::try_from(pairs_dropped + groups_dropped).unwrap_or(u32::MAX)
}

/// True if the inhibition is in force at `t`: `start <= t < end`.
pub fn in_force(start_ns: TimeNs, end_ns: TimeNs, t: TimeNs) -> bool {
    start_ns <= t && t < end_ns
}

/// True if `alt_ft` is in the band, both limits included.
pub fn in_band(low_ft: i32, high_ft: i32, alt_ft: i32) -> bool {
    low_ft <= alt_ft && alt_ft <= high_ft
}

fn log_event(t: &mut InhibitTable, e: Event) -> bool {
    match t.events.get_mut(t.events_len) {
        Some(slot) => {
            *slot = e;
            t.events_len += 1;
            true
        }
        None => {
            t.events_overflow = t.events_overflow.saturating_add(1);
            false
        }
    }
}

fn validate(
    cfg: &InhibitConfig,
    r: &InhibitRequest<'_>,
    now_ns: TimeNs,
) -> Result<(Polygon, [u8; REASON_BYTES], [u8; AUTHOR_BYTES]), InhibitError> {
    let max = cfg
        .max_duration_ns
        .get(net_index(r.net))
        .copied()
        .flatten()
        .filter(|&m| m > 0)
        .ok_or(InhibitError::NoMaxConfigured)?;
    let ahead = cfg
        .max_start_ahead_ns
        .filter(|&a| a >= 0)
        .ok_or(InhibitError::NoStartHorizonConfigured)?;
    let extent = cfg
        .max_extent_e7
        .filter(|&e| e > 0)
        .ok_or(InhibitError::NoExtentConfigured)?;
    if r.end_ns <= r.start_ns {
        return Err(InhibitError::EndNotAfterStart);
    }
    if r.end_ns <= now_ns {
        return Err(InhibitError::AlreadyExpired);
    }
    if r.start_ns > now_ns.saturating_add(ahead) {
        return Err(InhibitError::StartTooFar);
    }
    // A span that overflows i64 is longer than any maximum.
    match r.end_ns.checked_sub(r.start_ns) {
        Some(d) if d <= max => {}
        _ => return Err(InhibitError::TooLong),
    }
    if r.alt_low_ft > r.alt_high_ft {
        return Err(InhibitError::BadBand);
    }
    let area = polygon_new(r.vertices).map_err(InhibitError::BadPolygon)?;
    if polygon_extent(&area) > i64::from(extent) {
        return Err(InhibitError::AreaTooLarge);
    }
    let reason = text_put::<REASON_BYTES>(r.reason, InhibitError::EmptyReason)?;
    let author = text_put::<AUTHOR_BYTES>(r.author, InhibitError::EmptyAuthor)?;
    Ok((area, reason, author))
}

/// Makes an inhibition and returns its id (ids start at 1 and are never reused). Checks, in
/// order: a maximum duration configured for the net (the configuration must supply one), end after
/// start, end after `now_ns`, duration within the maximum, band, polygon, texts, then room. A
/// refusal is counted and changes nothing else. The creation is logged at `now_ns`.
pub fn inhibit_create(
    t: &mut InhibitTable,
    cfg: &InhibitConfig,
    r: &InhibitRequest<'_>,
    now_ns: TimeNs,
) -> Result<u32, InhibitError> {
    let (area, reason, author) = match validate(cfg, r, now_ns) {
        Ok(v) => v,
        Err(e) => {
            t.refused_invalid = t.refused_invalid.saturating_add(1);
            return Err(e);
        }
    };
    if t.len >= INHIBIT_CAP {
        t.refused_full = t.refused_full.saturating_add(1);
        return Err(InhibitError::TableFull);
    }
    if t.events_len >= EVENT_CAP {
        t.refused_event_full = t.refused_event_full.saturating_add(1);
        return Err(InhibitError::EventLogFull);
    }
    let Some(id) = free_id(t) else {
        t.refused_invalid = t.refused_invalid.saturating_add(1);
        return Err(InhibitError::IdsExhausted);
    };
    let Some(slot) = t.items.get_mut(t.len) else {
        t.refused_full = t.refused_full.saturating_add(1);
        return Err(InhibitError::TableFull);
    };
    *slot = Inhibition {
        start_ns: r.start_ns,
        end_ns: r.end_ns,
        id,
        alt_low_ft: r.alt_low_ft,
        alt_high_ft: r.alt_high_ft,
        area,
        reason,
        author,
        net: r.net,
        volume: 0,
    };
    t.len += 1;
    t.next_id = id + 1;
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Created,
            subject: Subject::Net(r.net),
            by: author,
        },
    );
    Ok(id)
}

/// The inhibitions held, in creation order (including any that have expired and wait to be
/// reported).
pub fn inhibits_slice(t: &InhibitTable) -> &[Inhibition] {
    t.items.get(..t.len).unwrap_or(&[])
}

/// Number of inhibitions on `net` in force at `now_ns`.
pub fn inhibits_in_force(t: &InhibitTable, net: NetId, now_ns: TimeNs) -> u32 {
    let n = inhibits_slice(t)
        .iter()
        .filter(|i| i.net == net && in_force(i.start_ns, i.end_ns, now_ns))
        .count()
        + track_inhibits_slice(t)
            .iter()
            .filter(|i| i.net == net && i.start_ns <= now_ns)
            .count()
        + function_inhibits_slice(t)
            .filter(|i| i.net == net && i.start_ns <= now_ns)
            .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The inhibitions on `net` that hide an alert at the position, altitude and time: in force, the
/// point strictly inside the area, the altitude in the band. An unknown altitude (`None`) is
/// hidden by none. Pure: nothing is logged (see [`inhibit_suppress`]). Work: at most
/// [`INHIBIT_CAP`] inhibitions of at most 32 edges each.
pub fn inhibit_suppressors(
    t: &InhibitTable,
    net: NetId,
    lat_e7: i32,
    lon_e7: i32,
    alt_ft: Option<i32>,
    now_ns: TimeNs,
) -> Suppressors {
    suppressors_of_all(t, net, &[(lat_e7, lon_e7, alt_ft)], now_ns)
}

/// The inhibitions on `net` in force that hold every one of `places` (see [`inhibit_suppressors`]):
/// none when an altitude is unknown.
fn suppressors_of_all(
    t: &InhibitTable,
    net: NetId,
    places: &[InhibitPlace],
    now_ns: TimeNs,
) -> Suppressors {
    let mut out = Suppressors {
        count: 0,
        ids: [0; INHIBIT_CAP],
    };
    for i in inhibits_slice(t) {
        let holds = |&(lat_e7, lon_e7, alt_ft): &InhibitPlace| {
            alt_ft.is_some_and(|alt| in_band(i.alt_low_ft, i.alt_high_ft, alt))
                && polygon_contains(&i.area, lat_e7, lon_e7)
        };
        if i.net == net && in_force(i.start_ns, i.end_ns, now_ns) && places.iter().all(holds) {
            if let Some(slot) = out.ids.get_mut(out.count as usize) {
                *slot = i.id;
                out.count += 1;
            }
        }
    }
    out
}

/// [`inhibit_suppressors`], and every inhibition that hides the candidate is recorded in the
/// suppressed-alert log. Call it when an alert would be raised and the answer decides whether it
/// is. A full log counts the entry in [`suppressed_overflow`]; the suppression still happens (the
/// alternative, showing alerts a controller inhibited on purpose, would be the nuisance the
/// inhibition exists to remove), and the overflow is visible.
pub fn inhibit_suppress(
    t: &mut InhibitTable,
    net: NetId,
    lat_e7: i32,
    lon_e7: i32,
    alt_ft: Option<i32>,
    now_ns: TimeNs,
) -> Suppressors {
    let s = inhibit_suppressors(t, net, lat_e7, lon_e7, alt_ft, now_ns);
    for &id in s.ids.iter().take(s.count as usize) {
        let entry = Suppressed {
            time_ns: now_ns,
            alert_start_ns: 0,
            inhibition_id: id,
            addr_a: 0,
            addr_b: 0,
            lat_e7,
            lon_e7,
            net,
            source: 0,
        };
        match t.suppressed.get_mut(t.suppressed_len) {
            Some(slot) => {
                *slot = entry;
                t.suppressed_len += 1;
            }
            None => {
                t.suppressed_overflow = t.suppressed_overflow.saturating_add(1);
                if let Some(n) = t.suppressed_overflow_net.get_mut(net_index(net)) {
                    *n = n.saturating_add(1);
                }
            }
        }
    }
    s
}

/// The area inhibitions that hold a pair: each holds both aircraft, each at its own place, the
/// midpoint, and every place of `later`, where the caller predicts them (OA-CA-035). One place out of
/// an area, or of unknown altitude, and that area holds nothing. Pure. Work: that of one
/// [`inhibit_suppressors`] for each place.
pub fn inhibit_pair_holders(
    t: &InhibitTable,
    candidate: &AlertCandidate,
    later: &[InhibitPlace],
) -> Suppressors {
    let mid = (candidate.lat_e7, candidate.lon_e7, candidate.alt_ft);
    let [a, b] = candidate.own;
    let now = suppressors_of_all(t, candidate.net, &[mid, a, b], candidate.now_ns);
    if now.count == 0 || later.is_empty() {
        return now;
    }
    let then = suppressors_of_all(t, candidate.net, later, candidate.now_ns);
    let mut both = Suppressors {
        count: 0,
        ids: [0; INHIBIT_CAP],
    };
    for &id in now.ids.iter().take(now.count as usize) {
        if then.ids.iter().take(then.count as usize).any(|x| *x == id) {
            if let Some(slot) = both.ids.get_mut(both.count as usize) {
                *slot = id;
                both.count += 1;
            }
        }
    }
    both
}

/// Records that each of the inhibitions `s` hides the alert of the pair: one acknowledgement record
/// each, bound to the alert's canonical pair and start.
pub fn inhibit_log_pair(t: &mut InhibitTable, candidate: &AlertCandidate, s: &Suppressors) {
    let (a, b) = if candidate.addr_a < candidate.addr_b {
        (candidate.addr_a, candidate.addr_b)
    } else {
        (candidate.addr_b, candidate.addr_a)
    };
    for &id in s.ids.iter().take(s.count as usize) {
        let entry = Suppressed {
            time_ns: candidate.now_ns,
            alert_start_ns: candidate.alert_start_ns,
            inhibition_id: id,
            addr_a: a,
            addr_b: b,
            lat_e7: candidate.lat_e7,
            lon_e7: candidate.lon_e7,
            net: candidate.net,
            source: 0,
        };
        if let Some(slot) = t.suppressed.get_mut(t.suppressed_len) {
            *slot = entry;
            t.suppressed_len += 1;
        } else {
            t.suppressed_overflow = t.suppressed_overflow.saturating_add(1);
            if let Some(n) = t.suppressed_overflow_net.get_mut(net_index(candidate.net)) {
                *n = n.saturating_add(1);
            }
        }
    }
}

/// The suppressed-alert log, oldest first.
pub fn suppressed_log(t: &InhibitTable) -> &[Suppressed] {
    t.suppressed.get(..t.suppressed_len).unwrap_or(&[])
}

/// Suppressions that did not fit in the log.
pub fn suppressed_overflow(t: &InhibitTable) -> u64 {
    t.suppressed_overflow
}

/// Suppressions on `net` lost to a full log since the log was last cleared; while it is above
/// zero the net's status reads degraded (`SuppressionLogFull`).
pub fn suppressed_overflow_net(t: &InhibitTable, net: NetId) -> u64 {
    t.suppressed_overflow_net
        .get(net_index(net))
        .copied()
        .unwrap_or(0)
}

/// Empties the suppressed-alert log once the shell has recorded it, and the per-net marks that
/// made the nets read degraded. The total overflow count stays: the loss happened.
pub fn suppressed_clear(t: &mut InhibitTable) {
    t.suppressed_len = 0;
    t.suppressed_overflow_net = [0; NET_COUNT];
}

/// Removes an inhibition before its end, by an explicit action that names who did it. Logged.
pub fn inhibit_remove(
    t: &mut InhibitTable,
    id: u32,
    by: &str,
    now_ns: TimeNs,
) -> Result<(), RemoveError> {
    let by = text_put::<AUTHOR_BYTES>(by, InhibitError::EmptyAuthor)
        .map_err(|_| RemoveError::BadAuthor)?;
    let Some(at) = inhibits_slice(t).iter().position(|i| i.id == id) else {
        // A control with no end time, in one of three tables. One that is found there and cannot be
        // removed says why: only `NotFound` goes on to the next table.
        return open_ended_remove(t, id, by, now_ns);
    };
    let Some(it) = t.items.get(at).copied() else {
        return Err(RemoveError::NotFound);
    };
    // One slot for the removal; an inhibition already past its end that still waits for its
    // review event needs a second, for that event first.
    let waiting = it.end_ns <= now_ns;
    let need = if waiting { 2 } else { 1 };
    if t.events_len.saturating_add(need) > EVENT_CAP {
        return Err(RemoveError::EventLogFull);
    }
    let net = it.net;
    if waiting {
        log_event(
            t,
            Event {
                time_ns: now_ns,
                id,
                kind: EventKind::Expired,
                subject: Subject::Net(net),
                by: it.author,
            },
        );
    }
    remove_at(t, at);
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Removed,
            subject: Subject::Net(net),
            by,
        },
    );
    Ok(())
}

fn track_validate(
    t: &InhibitTable,
    cfg: &InhibitConfig,
    r: &TrackInhibitRequest<'_>,
    now_ns: TimeNs,
) -> Result<([u8; REASON_BYTES], [u8; AUTHOR_BYTES]), InhibitError> {
    match cfg.max_duration_ns.get(net_index(r.net)).copied().flatten() {
        None => return Err(InhibitError::NoMaxConfigured),
        Some(m) if m != NO_DURATION_LIMIT => return Err(InhibitError::NotOpenEnded),
        Some(_) => {}
    }
    if r.addr == 0 {
        return Err(InhibitError::BadTrackAddress);
    }
    if r.start_ns > now_ns {
        return Err(InhibitError::StartTooFar);
    }
    if track_inhibits_slice(t)
        .iter()
        .any(|i| i.net == r.net && i.addr == r.addr)
    {
        return Err(InhibitError::TrackAlreadyInhibited);
    }
    let reason = text_put::<REASON_BYTES>(r.reason, InhibitError::EmptyReason)?;
    let author = text_put::<AUTHOR_BYTES>(r.author, InhibitError::EmptyAuthor)?;
    Ok((reason, author))
}

/// Makes a per-track inhibition and returns its id (ids are shared with the area inhibitions).
/// The net's configured maximum must be [`NO_DURATION_LIMIT`]: a per-track inhibition has no end
/// but its own end condition, so a net with a cap refuses it ([`InhibitError::NotOpenEnded`]).
/// The start may not be in the future. A track holds one inhibition per net. A refusal is counted
/// and changes nothing else. The creation is logged at `now_ns`.
pub fn track_inhibit_create(
    t: &mut InhibitTable,
    cfg: &InhibitConfig,
    r: &TrackInhibitRequest<'_>,
    now_ns: TimeNs,
) -> Result<u32, InhibitError> {
    let checked = track_validate(t, cfg, r, now_ns);
    let (reason, author) = match checked {
        Ok(v) => v,
        Err(e) => {
            t.refused_invalid = t.refused_invalid.saturating_add(1);
            return Err(e);
        }
    };
    if t.tracks_len >= TRACK_INHIBIT_CAP {
        t.refused_full = t.refused_full.saturating_add(1);
        return Err(InhibitError::TrackTableFull);
    }
    if t.events_len >= EVENT_CAP {
        t.refused_event_full = t.refused_event_full.saturating_add(1);
        return Err(InhibitError::EventLogFull);
    }
    let Some(id) = free_id(t) else {
        t.refused_invalid = t.refused_invalid.saturating_add(1);
        return Err(InhibitError::IdsExhausted);
    };
    let Some(slot) = t.tracks.get_mut(t.tracks_len) else {
        t.refused_full = t.refused_full.saturating_add(1);
        return Err(InhibitError::TrackTableFull);
    };
    *slot = TrackInhibit {
        start_ns: r.start_ns,
        id,
        addr: r.addr,
        reason,
        author,
        net: r.net,
        case: r.case,
        seen_active: false,
    };
    t.tracks_len += 1;
    t.next_id = id + 1;
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Created,
            subject: Subject::Net(r.net),
            by: author,
        },
    );
    Ok(id)
}

/// The per-track inhibitions held, in creation order.
pub fn track_inhibits_slice(t: &InhibitTable) -> &[TrackInhibit] {
    t.tracks.get(..t.tracks_len).unwrap_or(&[])
}

/// How many per-track inhibitions ended by a dropped track and by an ended active status.
pub fn track_inhibit_ends(t: &InhibitTable) -> TrackEnds {
    t.track_ends
}

fn track_remove_at(t: &mut InhibitTable, at: usize) {
    if at >= t.tracks_len {
        return;
    }
    t.tracks.copy_within(at + 1..t.tracks_len, at);
    t.tracks_len -= 1;
    if let Some(last) = t.tracks.get_mut(t.tracks_len) {
        *last = TRACK_EMPTY;
    }
}

fn track_inhibit_remove(
    t: &mut InhibitTable,
    id: u32,
    by: [u8; AUTHOR_BYTES],
    now_ns: TimeNs,
) -> Result<(), RemoveError> {
    let Some(at) = track_inhibits_slice(t).iter().position(|i| i.id == id) else {
        return Err(RemoveError::NotFound);
    };
    let Some(it) = t.tracks.get(at).copied() else {
        return Err(RemoveError::NotFound);
    };
    if t.events_len >= EVENT_CAP {
        return Err(RemoveError::EventLogFull);
    }
    track_remove_at(t, at);
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Removed,
            subject: Subject::Net(it.net),
            by,
        },
    );
    Ok(())
}

/// One per-track inhibition the sweep ended: what the shell records on its audit chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackEnded {
    pub id: u32,
    pub addr: u32,
    pub net: NetId,
    pub case: TrackCase,
    /// The author of the inhibition.
    pub author: [u8; AUTHOR_BYTES],
    /// [`EventKind::TrackDropped`] or [`EventKind::StatusEnded`].
    pub why: EventKind,
}

/// The value to fill a sweep's output with.
pub const TRACK_ENDED_EMPTY: TrackEnded = TrackEnded {
    id: 0,
    addr: 0,
    net: NetId::ConflictAlert,
    case: TrackCase::Vfr,
    author: [0; AUTHOR_BYTES],
    why: EventKind::TrackDropped,
};

/// Ends the per-track inhibitions whose track the shell no longer holds ([`EventKind::TrackDropped`])
/// or whose flight's active status has ended ([`EventKind::StatusEnded`]: the status was seen
/// active by an earlier sweep and is not now), one event each, counted in [`track_inhibit_ends`].
/// `live` lists the tracks held now; a track not listed has dropped. Each end is written to `out`
/// and the count of those written is returned. An inhibition ends whatever the room in the event log
/// (it must never outlive its track, or an address that returns would inherit it); an end the full
/// log cannot hold is counted in [`events_overflow`]. One that does not fit `out` stays and is ended
/// on a later sweep. Work: the inhibitions times
/// `live`.
pub fn track_inhibits_sweep(
    t: &mut InhibitTable,
    now_ns: TimeNs,
    live: &[TrackLive],
    out: &mut [TrackEnded],
) -> usize {
    let mut ended = 0usize;
    let mut i = 0usize;
    while i < t.tracks_len {
        let Some(it) = t.tracks.get(i).copied() else {
            break;
        };
        let kind = match live.iter().find(|l| l.addr == it.addr) {
            None => Some(EventKind::TrackDropped),
            Some(l) if l.active => {
                if let Some(slot) = t.tracks.get_mut(i) {
                    slot.seen_active = true;
                }
                None
            }
            Some(_) if it.seen_active => Some(EventKind::StatusEnded),
            Some(_) => None,
        };
        let Some(kind) = kind else {
            i += 1;
            continue;
        };
        let Some(slot) = out.get_mut(ended) else {
            break;
        };
        *slot = TrackEnded {
            id: it.id,
            addr: it.addr,
            net: it.net,
            case: it.case,
            author: it.author,
            why: kind,
        };
        log_event(
            t,
            Event {
                time_ns: now_ns,
                id: it.id,
                kind,
                subject: Subject::Net(it.net),
                by: it.author,
            },
        );
        if kind == EventKind::TrackDropped {
            t.track_ends.dropped = t.track_ends.dropped.saturating_add(1);
        } else {
            t.track_ends.status_ended = t.track_ends.status_ended.saturating_add(1);
        }
        track_remove_at(t, i);
        ended += 1;
    }
    ended
}

/// One emergency alert a controller has acknowledged: the aircraft and the emergency code of the
/// alert, the principal that did it and why. It silences the alert's sound only; the alert and its
/// words stay (OA-CA-086). It has no end time: it ends by removal, or when the alert it
/// acknowledges is gone (the code left the emergency value, or the track dropped), so a new code
/// on the same aircraft sounds again. Only [`emergency_ack_create`] makes a valid one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct EmergencyAck {
    pub start_ns: TimeNs,
    pub id: u32,
    /// The aircraft's address.
    pub addr: u32,
    pub reason: [u8; REASON_BYTES],
    pub author: [u8; AUTHOR_BYTES],
    /// The emergency code of the acknowledged alert (octal 7700, 7600, 7500 or 7400).
    pub code: u16,
}
// Budget: scanned once per emergency alert per frame; times and ids (16), two texts (56), the code
// (2), padded to the 8-byte alignment.
const _: () = assert!(core::mem::size_of::<EmergencyAck>() == 80);

const EMERGENCY_ACK_EMPTY: EmergencyAck = EmergencyAck {
    start_ns: 0,
    id: 0,
    addr: 0,
    reason: [0; REASON_BYTES],
    author: [0; AUTHOR_BYTES],
    code: 0,
};

/// What an emergency acknowledgment asks for. Plain data, borrowed.
// A7.2: cold struct, size guard waived (one per request).
#[derive(Clone, Copy, Debug)]
pub struct EmergencyAckRequest<'a> {
    pub addr: u32,
    pub code: u16,
    pub start_ns: TimeNs,
    pub reason: &'a str,
    pub author: &'a str,
}

/// True for the four codes an emergency alert is made for.
const fn emergency_code(code: u16) -> bool {
    matches!(code, 0o7700 | 0o7600 | 0o7500 | 0o7400)
}

/// Acknowledges the emergency alert of `addr` for `code` and returns the id (shared with the other
/// controls). The address and the code must be valid and the start not in the future; an aircraft
/// holds one acknowledgment at a time. A refusal is counted and changes nothing else. The
/// creation is logged at `now_ns` with the subject [`Subject::EmergencyCode`], which is no net.
pub fn emergency_ack_create(
    t: &mut InhibitTable,
    r: &EmergencyAckRequest<'_>,
    now_ns: TimeNs,
) -> Result<u32, InhibitError> {
    let checked = (|| {
        if r.addr == 0 {
            return Err(InhibitError::BadTrackAddress);
        }
        if !emergency_code(r.code) {
            return Err(InhibitError::BadEmergencyCode);
        }
        if r.start_ns > now_ns {
            return Err(InhibitError::StartTooFar);
        }
        if emergency_acks_slice(t).iter().any(|a| a.addr == r.addr) {
            return Err(InhibitError::EmergencyAlreadyAcknowledged);
        }
        let reason = text_put::<REASON_BYTES>(r.reason, InhibitError::EmptyReason)?;
        let author = text_put::<AUTHOR_BYTES>(r.author, InhibitError::EmptyAuthor)?;
        Ok((reason, author))
    })();
    let (reason, author) = match checked {
        Ok(v) => v,
        Err(e) => {
            t.refused_invalid = t.refused_invalid.saturating_add(1);
            return Err(e);
        }
    };
    if t.emergency_acks_len >= EMERGENCY_ACK_CAP {
        t.refused_full = t.refused_full.saturating_add(1);
        return Err(InhibitError::EmergencyAckFull);
    }
    if t.events_len >= EVENT_CAP {
        t.refused_event_full = t.refused_event_full.saturating_add(1);
        return Err(InhibitError::EventLogFull);
    }
    let Some(id) = free_id(t) else {
        t.refused_invalid = t.refused_invalid.saturating_add(1);
        return Err(InhibitError::IdsExhausted);
    };
    let Some(slot) = t.emergency_acks.get_mut(t.emergency_acks_len) else {
        t.refused_full = t.refused_full.saturating_add(1);
        return Err(InhibitError::EmergencyAckFull);
    };
    *slot = EmergencyAck {
        start_ns: r.start_ns,
        id,
        addr: r.addr,
        reason,
        author,
        code: r.code,
    };
    t.emergency_acks_len += 1;
    t.next_id = id + 1;
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Created,
            subject: Subject::EmergencyCode,
            by: author,
        },
    );
    Ok(id)
}

/// The emergency acknowledgments held, in creation order.
pub fn emergency_acks_slice(t: &InhibitTable) -> &[EmergencyAck] {
    t.emergency_acks.get(..t.emergency_acks_len).unwrap_or(&[])
}

fn emergency_ack_remove_at(t: &mut InhibitTable, at: usize) {
    if at >= t.emergency_acks_len {
        return;
    }
    t.emergency_acks
        .copy_within(at + 1..t.emergency_acks_len, at);
    t.emergency_acks_len -= 1;
    if let Some(last) = t.emergency_acks.get_mut(t.emergency_acks_len) {
        *last = EMERGENCY_ACK_EMPTY;
    }
}

fn emergency_ack_remove(
    t: &mut InhibitTable,
    id: u32,
    by: [u8; AUTHOR_BYTES],
    now_ns: TimeNs,
) -> Result<(), RemoveError> {
    let Some(at) = emergency_acks_slice(t).iter().position(|a| a.id == id) else {
        return Err(RemoveError::NotFound);
    };
    if t.events_len >= EVENT_CAP {
        return Err(RemoveError::EventLogFull);
    }
    emergency_ack_remove_at(t, at);
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Removed,
            subject: Subject::EmergencyCode,
            by,
        },
    );
    Ok(())
}

/// One emergency acknowledgment the sweep ended: what the shell records on its audit chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmergencyAckEnded {
    pub id: u32,
    pub addr: u32,
    pub code: u16,
    /// The author of the acknowledgment.
    pub author: [u8; AUTHOR_BYTES],
    pub start_ns: TimeNs,
}

/// The value to fill a sweep's output with.
pub const EMERGENCY_ACK_ENDED_EMPTY: EmergencyAckEnded = EmergencyAckEnded {
    id: 0,
    addr: 0,
    code: 0,
    author: [0; AUTHOR_BYTES],
    start_ns: 0,
};

/// Ends the acknowledgments whose alert is no longer there: `live` lists the (address, code) of
/// every emergency alert of the frame, and an acknowledgment of an alert not listed ends (the code
/// left the emergency value, or the track dropped), so an address that returns, or the same
/// aircraft under another code, is not silenced by it. One event each; each end is written to
/// `out` and the count written is returned. An acknowledgment ends whatever the room in the event
/// log (an end the full log cannot hold is counted in [`events_overflow`]); one that does not fit
/// `out` stays and is ended on a later sweep. Work: the acknowledgments times `live`.
pub fn emergency_acks_sweep(
    t: &mut InhibitTable,
    now_ns: TimeNs,
    live: &[(u32, u16)],
    out: &mut [EmergencyAckEnded],
) -> usize {
    let mut ended = 0usize;
    let mut i = 0usize;
    while i < t.emergency_acks_len {
        let Some(it) = t.emergency_acks.get(i).copied() else {
            break;
        };
        if live
            .iter()
            .any(|&(addr, code)| addr == it.addr && code == it.code)
        {
            i += 1;
            continue;
        }
        let Some(slot) = out.get_mut(ended) else {
            break;
        };
        *slot = EmergencyAckEnded {
            id: it.id,
            addr: it.addr,
            code: it.code,
            author: it.author,
            start_ns: it.start_ns,
        };
        log_event(
            t,
            Event {
                time_ns: now_ns,
                id: it.id,
                kind: EventKind::AlertEnded,
                subject: Subject::EmergencyCode,
                by: it.author,
            },
        );
        emergency_ack_remove_at(t, i);
        ended += 1;
    }
    ended
}

/// [`inhibit_suppress`] for the alert of one track: the area inhibitions that cover the position
/// and altitude, the per-track inhibition of `addr` on the net and the net's whole-function
/// inhibition, each in force from its start. Every one that hides the candidate is recorded in the
/// suppressed-alert log (a per-track one with `source` 3 and the address in `addr_a`, a
/// whole-function one with `source` 4). The ids of the area inhibitions come first.
pub fn inhibit_suppress_track(
    t: &mut InhibitTable,
    net: NetId,
    addr: u32,
    lat_e7: i32,
    lon_e7: i32,
    alt_ft: Option<i32>,
    now_ns: TimeNs,
) -> Suppressors {
    let mut s = inhibit_suppress(t, net, lat_e7, lon_e7, alt_ft, now_ns);
    let track = track_inhibits_slice(t)
        .iter()
        .find(|i| i.net == net && i.addr == addr && i.start_ns <= now_ns)
        .map(|i| i.id);
    let function = function_inhibits_slice(t)
        .find(|i| i.net == net && i.start_ns <= now_ns)
        .map(|i| i.id);
    for (id, source) in [(track, 3u8), (function, 4u8)] {
        let Some(id) = id else { continue };
        if let Some(slot) = s.ids.get_mut(s.count as usize) {
            *slot = id;
            s.count += 1;
        }
        log_suppressed(
            t,
            Suppressed {
                time_ns: now_ns,
                alert_start_ns: 0,
                inhibition_id: id,
                addr_a: addr,
                addr_b: 0,
                lat_e7,
                lon_e7,
                net,
                source,
            },
        );
    }
    s
}

/// Records one suppressed alert; a full log counts the entry in the overflow of its net.
fn log_suppressed(t: &mut InhibitTable, entry: Suppressed) {
    match t.suppressed.get_mut(t.suppressed_len) {
        Some(slot) => {
            *slot = entry;
            t.suppressed_len += 1;
        }
        None => {
            t.suppressed_overflow = t.suppressed_overflow.saturating_add(1);
            if let Some(n) = t.suppressed_overflow_net.get_mut(net_index(entry.net)) {
                *n = n.saturating_add(1);
            }
        }
    }
}

/// Removes slot `at`, keeping the order of the rest (so replay is deterministic).
fn remove_at(t: &mut InhibitTable, at: usize) {
    if at >= t.len {
        return;
    }
    t.items.copy_within(at + 1..t.len, at);
    t.len -= 1;
    if let Some(last) = t.items.get_mut(t.len) {
        *last = EMPTY;
    }
}

/// Removes every inhibition whose end is at or before `now_ns`, each with one `Expired` event
/// ("inhibition expired, review"), and returns how many. An inhibition is reported once and
/// leaves the table. If the event log is full the inhibition stays, counted by
/// [`inhibits_expired_waiting`], and is reported on a later call after the log is drained.
pub fn inhibit_expire(t: &mut InhibitTable, now_ns: TimeNs) -> u32 {
    let mut removed = 0u32;
    let mut i = 0usize;
    while i < t.len {
        let Some(it) = t.items.get(i).copied() else {
            break;
        };
        if it.end_ns <= now_ns {
            if t.events_len >= EVENT_CAP {
                // Keep it: the review event cannot be recorded yet.
                i += 1;
                continue;
            }
            log_event(
                t,
                Event {
                    time_ns: now_ns,
                    id: it.id,
                    kind: EventKind::Expired,
                    subject: Subject::Net(it.net),
                    by: it.author,
                },
            );
            remove_at(t, i);
            removed += 1;
        } else {
            i += 1;
        }
    }
    removed
}

/// Inhibitions past their end that are still held because the event log was full.
pub fn inhibits_expired_waiting(t: &InhibitTable, now_ns: TimeNs) -> u32 {
    let n = inhibits_slice(t)
        .iter()
        .filter(|i| i.end_ns <= now_ns)
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Moves up to `out.len()` events, oldest first, out of the log and returns how many.
pub fn events_take(t: &mut InhibitTable, out: &mut [Event]) -> usize {
    let n = t.events_len.min(out.len());
    for (d, s) in out.iter_mut().zip(t.events.iter()).take(n) {
        *d = *s;
    }
    t.events.copy_within(n..t.events_len, 0);
    t.events_len -= n;
    n
}

/// Events waiting in the log.
pub fn events_len(t: &InhibitTable) -> usize {
    t.events_len
}

/// Events that did not fit in the log and were lost (an expiry is never lost this way: see
/// [`inhibit_expire`]; creation and removal events can be).
pub fn events_overflow(t: &InhibitTable) -> u64 {
    t.events_overflow
}

/// Counts `n` review events the caller had no room to keep, into the loss count the safety banner
/// shows (saturating).
pub fn events_overflow_add(t: &mut InhibitTable, n: u64) {
    t.events_overflow = t.events_overflow.saturating_add(n);
}

/// Requests refused as not valid.
pub fn inhibits_refused_invalid(t: &InhibitTable) -> u32 {
    t.refused_invalid
}

/// Requests refused because the event log had no room for their record.
pub fn inhibits_refused_event_full(t: &InhibitTable) -> u32 {
    t.refused_event_full
}

/// Requests refused because the table was full.
pub fn inhibits_refused_full(t: &InhibitTable) -> u32 {
    t.refused_full
}

/// Removes a track inhibition, an emergency acknowledgment or a whole-function inhibition by its
/// identifier, which no two controls share.
fn open_ended_remove(
    t: &mut InhibitTable,
    id: u32,
    by: [u8; AUTHOR_BYTES],
    now_ns: TimeNs,
) -> Result<(), RemoveError> {
    let mut done = track_inhibit_remove(t, id, by, now_ns);
    if done == Err(RemoveError::NotFound) {
        done = emergency_ack_remove(t, id, by, now_ns);
    }
    if done == Err(RemoveError::NotFound) {
        done = terrain::function_inhibit_remove(t, id, by, now_ns);
    }
    done
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod id_tests {
    use super::*;

    const S: i64 = 1_000_000_000;
    const SQUARE: [Vertex; 4] = [
        (419_000_000, -881_000_000),
        (421_000_000, -881_000_000),
        (421_000_000, -879_000_000),
        (419_000_000, -879_000_000),
    ];

    fn create(t: &mut InhibitTable) -> u32 {
        let cfg = InhibitConfig {
            max_duration_ns: [Some(8 * 3600 * S); NET_COUNT],
            max_start_ahead_ns: Some(24 * 3600 * S),
            max_extent_e7: Some(20_000_000),
            max_alert_suppression_ns: Some(8 * 3600 * S),
            allow_military_group_suppression: true,
        };
        let r = InhibitRequest {
            net: NetId::Msaw,
            vertices: &SQUARE,
            alt_low_ft: 1000,
            alt_high_ft: 5000,
            start_ns: 100 * S,
            end_ns: 100 * S + 3600 * S,
            reason: "RANGE 3 TEST FIRING",
            author: "SUP J SMITH",
        };
        inhibit_create(t, &cfg, &r, 100 * S).unwrap()
    }

    // The identifiers are not a lifetime count: after the last one before `u32::MAX` they
    // come round to 1, and an identifier a control still holds is passed over.
    // REQ: OA-SAF-011
    #[test]
    fn control_identifiers_come_round_and_pass_over_a_held_one() {
        let mut t = inhibits_new();
        assert_eq!(create(&mut t), 1);
        t.next_id = u32::MAX - 1;
        assert_eq!(create(&mut t), u32::MAX - 1);
        assert_eq!(t.next_id, u32::MAX);
        // Round to 1, which a control holds, so 2.
        assert_eq!(create(&mut t), 2);
        assert_eq!(create(&mut t), 3);
    }

    fn config() -> InhibitConfig {
        InhibitConfig {
            max_duration_ns: [Some(8 * 3600 * S); NET_COUNT],
            max_start_ahead_ns: Some(24 * 3600 * S),
            max_extent_e7: Some(20_000_000),
            max_alert_suppression_ns: Some(8 * 3600 * S),
            allow_military_group_suppression: true,
        }
    }

    fn text() -> AlertControlText<'static> {
        AlertControlText {
            reason: "COORDINATED",
            author: "SUP A",
        }
    }

    /// A pair control ending at `end_ns`, made at 5 s.
    fn pair(t: &mut InhibitTable, end_ns: i64) -> u32 {
        let request = PairSuppressRequest {
            addr_a: 11,
            addr_b: 22,
            alert_start_ns: 4 * S,
            start_ns: 5 * S,
            end_ns,
            text: text(),
        };
        pair_suppress_create(t, &config(), &request, 5 * S).unwrap()
    }

    /// A group control ending at `end_ns`, made at 5 s.
    fn group(t: &mut InhibitTable, end_ns: i64) -> u32 {
        let request = GroupSuppressRequest {
            members: &[11, 22],
            start_ns: 5 * S,
            end_ns,
            purpose: GroupSuppressPurpose::MilitarySpecialOperation,
            text: text(),
        };
        group_suppress_create(t, &config(), &request, 5 * S).unwrap()
    }

    // Controls are made, spent and dropped one after another, so nothing holds an identifier and
    // the counter alone gives the next: each is the last plus one, never a reused one.
    // REQ: OA-SAF-011
    #[test]
    fn a_pair_control_takes_the_identifier_after_the_last_once_that_was_dropped() {
        let mut t = inhibits_new();
        for expected in 1..=4 {
            assert_eq!(pair(&mut t, 10 * S), expected);
            assert_eq!(alert_control_expire(&mut t, 10 * S), 1);
            assert!(pair_suppressions(&t).is_empty());
        }
    }

    // REQ: OA-SAF-011
    #[test]
    fn a_group_control_takes_the_identifier_after_the_last_once_that_was_dropped() {
        let mut t = inhibits_new();
        for expected in 1..=4 {
            assert_eq!(group(&mut t, 10 * S), expected);
            assert_eq!(alert_control_expire(&mut t, 10 * S), 1);
            assert!(group_suppressions(&t).is_empty());
        }
    }

    // After the wrap the first identifier is held by one kind of control only, and every kind of
    // request passes over it: the check looks in the inhibitions, the pair controls and the group
    // controls, each by itself.
    // REQ: OA-SAF-011
    #[test]
    fn the_identifier_after_the_wrap_is_passed_over_whichever_kind_of_control_holds_it() {
        // Held by an inhibition only.
        let mut t = inhibits_new();
        assert_eq!(create(&mut t), 1);
        t.next_id = u32::MAX;
        assert_eq!(group(&mut t, 10 * S), 2);
        // Held by a pair control only.
        let mut t = inhibits_new();
        assert_eq!(pair(&mut t, 10 * S), 1);
        t.next_id = u32::MAX;
        assert_eq!(create(&mut t), 2);
        // Held by a group control only.
        let mut t = inhibits_new();
        assert_eq!(group(&mut t, 10 * S), 1);
        t.next_id = u32::MAX;
        assert_eq!(pair(&mut t, 10 * S), 2);
    }

    // The same for the controls with no end time: an acknowledgment, a whole function and a track.
    // REQ: OA-SAF-011
    #[test]
    fn an_identifier_a_control_with_no_end_time_holds_is_passed_over() {
        let mut t = inhibits_new();
        let ack = EmergencyAckRequest {
            addr: 11,
            code: 0o7700,
            start_ns: 5 * S,
            reason: "SEEN",
            author: "SUP A",
        };
        assert_eq!(emergency_ack_create(&mut t, &ack, 5 * S), Ok(1));
        t.next_id = u32::MAX;
        assert_eq!(free_id(&t), Some(2));
        let mut open = config();
        open.max_duration_ns = [Some(NO_DURATION_LIMIT); NET_COUNT];
        let mut t = inhibits_new();
        let text = ("OUTAGE", "SUP A");
        assert_eq!(
            function_inhibit_create(&mut t, &open, NetId::Msaw, text, 5 * S),
            Ok(1)
        );
        t.next_id = u32::MAX;
        assert_eq!(free_id(&t), Some(2));
        let mut t = inhibits_new();
        let track = TrackInhibitRequest {
            net: NetId::Msaw,
            addr: 11,
            case: TrackCase::Vfr,
            start_ns: 5 * S,
            reason: "VFR",
            author: "SUP A",
        };
        assert_eq!(track_inhibit_create(&mut t, &open, &track, 5 * S), Ok(1));
        t.next_id = u32::MAX;
        assert_eq!(free_id(&t), Some(2));
    }

    const TEXT: AlertControlText<'static> = AlertControlText {
        reason: "COORDINATED",
        author: "SUP A",
    };

    // The pair 5, 9 for the alert that began at 4 s, in force from `start` to `end`, made at 10 s.
    fn pair_at(t: &mut InhibitTable, start: i64, end: i64) -> Result<u32, InhibitError> {
        pair_with(t, 5, 9, 4 * S, start * S, end * S)
    }

    fn pair_with(
        t: &mut InhibitTable,
        addr_a: u32,
        addr_b: u32,
        alert_start_ns: i64,
        start_ns: i64,
        end_ns: i64,
    ) -> Result<u32, InhibitError> {
        let r = PairSuppressRequest {
            addr_a,
            addr_b,
            alert_start_ns,
            start_ns,
            end_ns,
            text: TEXT,
        };
        pair_suppress_create(t, &config(), &r, 10 * S)
    }

    fn group_at(
        t: &mut InhibitTable,
        members: &[u32],
        start: i64,
        end: i64,
    ) -> Result<u32, InhibitError> {
        group_text(t, members, start * S, end * S, TEXT)
    }

    fn group_text(
        t: &mut InhibitTable,
        members: &[u32],
        start_ns: i64,
        end_ns: i64,
        text: AlertControlText<'_>,
    ) -> Result<u32, InhibitError> {
        let r = GroupSuppressRequest {
            members,
            start_ns,
            end_ns,
            purpose: GroupSuppressPurpose::MilitarySpecialOperation,
            text,
        };
        group_suppress_create(t, &config(), &r, 10 * S)
    }

    // The lookup budget a caller must supply is the whole of the bounded control tables.
    // REQ: OA-SAF-023
    #[test]
    fn the_control_lookup_budget_is_every_pair_and_group_slot() {
        assert_eq!(CONTROL_LOOKUP_WORK_MAX, 128 + 16 * 64);
    }

    // An identifier held only by a pair control, or only by a group control, is passed over.
    // REQ: OA-SAF-011
    #[test]
    fn an_identifier_held_by_one_kind_of_control_is_passed_over() {
        let mut t = inhibits_new();
        assert_eq!(pair_at(&mut t, 20, 30), Ok(1));
        t.next_id = 1;
        assert_eq!(free_id(&t), Some(2));
        let mut t = inhibits_new();
        assert_eq!(group_at(&mut t, &[5, 9], 20, 30), Ok(1));
        t.next_id = 1;
        assert_eq!(free_id(&t), Some(2));
    }

    // The next identifier after a control is the one after its own.
    // REQ: OA-SAF-011
    #[test]
    fn a_control_leaves_the_next_identifier_after_its_own() {
        let mut t = inhibits_new();
        t.next_id = 7;
        assert_eq!(pair_at(&mut t, 20, 30), Ok(7));
        assert_eq!(t.next_id, 8);
        assert_eq!(group_at(&mut t, &[5, 9], 20, 30), Ok(8));
        assert_eq!(t.next_id, 9);
    }

    // The reason and the author are kept as given, and a text exactly as long as its field is
    // accepted while one byte more is refused.
    // REQ: OA-SAF-021, OA-SAF-022
    #[test]
    fn control_texts_are_kept_and_the_field_length_is_exact() {
        let mut t = inhibits_new();
        assert_eq!(pair_at(&mut t, 20, 30), Ok(1));
        assert_eq!(text_of(&pair_suppressions(&t)[0].reason), "COORDINATED");
        assert_eq!(text_of(&pair_suppressions(&t)[0].author), "SUP A");
        assert_eq!(group_at(&mut t, &[5, 9], 20, 30), Ok(2));
        assert_eq!(text_of(&group_suppressions(&t)[0].reason), "COORDINATED");
        assert_eq!(text_of(&group_suppressions(&t)[0].author), "SUP A");
        let reason = "R".repeat(REASON_BYTES);
        let author = "A".repeat(AUTHOR_BYTES);
        let full = AlertControlText {
            reason: &reason,
            author: &author,
        };
        assert!(group_text(&mut t, &[6, 9], 20 * S, 30 * S, full).is_ok());
        assert_eq!(text_of(&group_suppressions(&t)[1].reason), reason.as_str());
        assert_eq!(text_of(&group_suppressions(&t)[1].author), author.as_str());
        let long_reason = "R".repeat(REASON_BYTES + 1);
        let long_author = "A".repeat(AUTHOR_BYTES + 1);
        for text in [
            AlertControlText {
                reason: &long_reason,
                author: "SUP A",
            },
            AlertControlText {
                reason: "COORDINATED",
                author: &long_author,
            },
        ] {
            assert!(matches!(
                group_text(&mut t, &[7, 9], 20 * S, 30 * S, text),
                Err(InhibitError::BadText(_))
            ));
        }
    }

    // A control is refused unless its window is finite, ends after now and is within the limit,
    // and each condition alone refuses it.
    // REQ: OA-SAF-021
    #[test]
    fn a_control_window_must_be_non_empty_end_after_now_and_fit_the_limit() {
        let mut t = inhibits_new();
        let bad = InhibitError::BadAlertControl;
        // End at or before the start, the end before now, the end at now.
        assert_eq!(pair_at(&mut t, 30, 20), Err(bad.clone()));
        assert_eq!(pair_at(&mut t, 20, 20), Err(bad.clone()));
        assert_eq!(pair_at(&mut t, 2, 5), Err(bad.clone()));
        assert_eq!(pair_at(&mut t, 2, 10), Err(bad.clone()));
        // Longer than the limit by one nanosecond, and no limit configured, or none above zero.
        let limit = 8 * 3600 * S;
        assert_eq!(
            pair_with(&mut t, 5, 9, 4 * S, 20 * S, 20 * S + limit + 1),
            Err(bad.clone())
        );
        assert_eq!(
            pair_with(&mut t, 5, 9, 4 * S, 20 * S, 20 * S + limit),
            Ok(1)
        );
        let r = PairSuppressRequest {
            addr_a: 6,
            addr_b: 9,
            alert_start_ns: 4 * S,
            start_ns: 20 * S,
            end_ns: 30 * S,
            text: TEXT,
        };
        let mut none = config();
        none.max_alert_suppression_ns = None;
        assert_eq!(
            pair_suppress_create(&mut t, &none, &r, 10 * S),
            Err(bad.clone())
        );
        none.max_alert_suppression_ns = Some(0);
        assert_eq!(pair_suppress_create(&mut t, &none, &r, 10 * S), Err(bad));
        // A window that ends just after now is accepted.
        assert_eq!(pair_with(&mut t, 6, 9, 4 * S, 2 * S, 11 * S), Ok(2));
        assert_eq!(alert_control_refused(&t), 7);
    }

    // A pair is two distinct non-zero aircraft, the alert cannot begin after now, and the same
    // alert may not be controlled twice over overlapping windows.
    // REQ: OA-SAF-021
    #[test]
    fn a_pair_control_names_two_aircraft_and_an_alert_that_has_begun() {
        let mut t = inhibits_new();
        let bad = InhibitError::BadAlertControl;
        assert_eq!(
            pair_with(&mut t, 0, 9, 4 * S, 20 * S, 30 * S),
            Err(bad.clone())
        );
        assert_eq!(
            pair_with(&mut t, 9, 0, 4 * S, 20 * S, 30 * S),
            Err(bad.clone())
        );
        assert_eq!(
            pair_with(&mut t, 0, 0, 4 * S, 20 * S, 30 * S),
            Err(bad.clone())
        );
        assert_eq!(
            pair_with(&mut t, 9, 9, 4 * S, 20 * S, 30 * S),
            Err(bad.clone())
        );
        // The alert begins after now, with a valid window, and an invalid window with an alert
        // that has begun.
        assert_eq!(
            pair_with(&mut t, 5, 9, 11 * S, 20 * S, 30 * S),
            Err(bad.clone())
        );
        assert_eq!(pair_with(&mut t, 5, 9, 4 * S, 30 * S, 20 * S), Err(bad));
        // Beginning exactly now is a begun alert; given in either order, the pair is one pair.
        assert_eq!(pair_with(&mut t, 9, 5, 10 * S, 20 * S, 30 * S), Ok(1));
        assert_eq!(
            (
                pair_suppressions(&t)[0].addr_a,
                pair_suppressions(&t)[0].addr_b
            ),
            (5, 9)
        );
        assert_eq!(alert_control_refused(&t), 6);
    }

    // Windows that only touch do not overlap; any that share time do, for one pair and alert.
    // REQ: OA-SAF-021
    #[test]
    fn pair_control_windows_overlap_only_when_they_share_time() {
        let mut t = inhibits_new();
        assert_eq!(pair_at(&mut t, 20, 30), Ok(1));
        let bad = InhibitError::BadAlertControl;
        assert_eq!(pair_at(&mut t, 25, 35), Err(bad.clone()));
        assert_eq!(pair_at(&mut t, 15, 25), Err(bad.clone()));
        assert_eq!(pair_at(&mut t, 15, 35), Err(bad.clone()));
        assert_eq!(pair_at(&mut t, 22, 28), Err(bad));
        assert_eq!(pair_at(&mut t, 30, 40), Ok(2));
        assert_eq!(pair_at(&mut t, 12, 20), Ok(3));
        // Another alert start or another pair is no overlap.
        assert_eq!(pair_with(&mut t, 5, 9, 5 * S, 20 * S, 30 * S), Ok(4));
        assert_eq!(pair_with(&mut t, 5, 8, 4 * S, 20 * S, 30 * S), Ok(5));
    }

    // A group is two to 64 distinct non-zero aircraft, kept in address order.
    // REQ: OA-SAF-022
    #[test]
    fn a_group_control_keeps_its_members_sorted_and_refuses_bad_sets() {
        let mut t = inhibits_new();
        let bad = InhibitError::BadAlertControl;
        assert_eq!(group_at(&mut t, &[30, 10, 20, 25], 20, 30), Ok(1));
        assert_eq!(&group_suppressions(&t)[0].members[..4], &[10, 20, 25, 30]);
        assert_eq!(group_suppressions(&t)[0].member_count, 4);
        assert_eq!(group_at(&mut t, &[], 20, 30), Err(bad.clone()));
        assert_eq!(group_at(&mut t, &[7], 20, 30), Err(bad.clone()));
        assert_eq!(group_at(&mut t, &[7, 0], 20, 30), Err(bad.clone()));
        assert_eq!(group_at(&mut t, &[7, 7], 20, 30), Err(bad.clone()));
        assert_eq!(group_at(&mut t, &[7, 9, 7], 20, 30), Err(bad.clone()));
        assert_eq!(group_at(&mut t, &[9, 7, 8, 9], 20, 30), Err(bad.clone()));
        // The largest set is accepted, and one more is refused as too large before its text.
        let max: Vec<u32> = (1..=GROUP_TRACK_CAP as u32).rev().collect();
        assert_eq!(group_at(&mut t, &max, 20, 30), Ok(2));
        assert_eq!(
            &group_suppressions(&t)[1].members[..],
            &(1..=GROUP_TRACK_CAP as u32).collect::<Vec<_>>()[..]
        );
        let over: Vec<u32> = (1..=GROUP_TRACK_CAP as u32 + 1).collect();
        let empty_reason = AlertControlText {
            reason: "",
            author: "SUP A",
        };
        assert_eq!(
            group_text(&mut t, &over, 20 * S, 30 * S, empty_reason),
            Err(bad.clone())
        );
        assert_eq!(alert_control_refused(&t), 7);
    }

    // Windows that only touch do not overlap; any that share time do, for one member set.
    // REQ: OA-SAF-022
    #[test]
    fn group_control_windows_overlap_only_when_they_share_time() {
        let mut t = inhibits_new();
        assert_eq!(group_at(&mut t, &[5, 9], 20, 30), Ok(1));
        let bad = InhibitError::BadAlertControl;
        assert_eq!(group_at(&mut t, &[9, 5], 25, 35), Err(bad.clone()));
        assert_eq!(group_at(&mut t, &[5, 9], 15, 25), Err(bad.clone()));
        assert_eq!(group_at(&mut t, &[5, 9], 15, 35), Err(bad.clone()));
        assert_eq!(group_at(&mut t, &[5, 9], 22, 28), Err(bad));
        assert_eq!(group_at(&mut t, &[5, 9], 30, 40), Ok(2));
        assert_eq!(group_at(&mut t, &[5, 9], 12, 20), Ok(3));
        // Another set, a larger one or a smaller one, is no overlap.
        assert_eq!(group_at(&mut t, &[5, 8], 20, 30), Ok(4));
        assert_eq!(group_at(&mut t, &[5, 9, 11], 20, 30), Ok(5));
    }

    // The lookup refusals start at none, and so do the refusals of the area table.
    // REQ: OA-SAF-011
    #[test]
    fn the_refusal_counters_start_at_zero_and_count_their_own_cause() {
        let mut t = inhibits_new();
        assert_eq!(alert_control_work_refused(&t), 0);
        assert_eq!(inhibits_refused_invalid(&t), 0);
        assert_eq!(inhibits_refused_full(&t), 0);
        assert_eq!(inhibits_refused_event_full(&t), 0);
        let mut bad = config();
        bad.max_extent_e7 = None;
        let r = request(1000, 5000);
        assert_eq!(
            inhibit_create(&mut t, &bad, &r, 100 * S),
            Err(InhibitError::NoExtentConfigured)
        );
        assert_eq!(inhibits_refused_invalid(&t), 1);
        assert_eq!(inhibits_refused_full(&t), 0);
        assert_eq!(inhibits_refused_event_full(&t), 0);
    }

    fn request<'a>(alt_low_ft: i32, alt_high_ft: i32) -> InhibitRequest<'a> {
        InhibitRequest {
            net: NetId::Msaw,
            vertices: &SQUARE,
            alt_low_ft,
            alt_high_ft,
            start_ns: 100 * S,
            end_ns: 100 * S + 3600 * S,
            reason: "RANGE 3 TEST FIRING",
            author: "SUP J SMITH",
        }
    }

    // A band of one altitude is a band, an extent of zero is no extent configured, and an area
    // exactly as large as the extent is allowed.
    // REQ: OA-SAF-011
    #[test]
    fn a_one_altitude_band_is_valid_and_a_zero_extent_is_not_configured() {
        let mut t = inhibits_new();
        assert!(inhibit_create(&mut t, &config(), &request(3000, 3000), 100 * S).is_ok());
        assert_eq!(
            inhibit_create(&mut t, &config(), &request(3001, 3000), 100 * S),
            Err(InhibitError::BadBand)
        );
        let mut zero = config();
        zero.max_extent_e7 = Some(0);
        assert_eq!(
            inhibit_create(&mut t, &zero, &request(1000, 5000), 100 * S),
            Err(InhibitError::NoExtentConfigured)
        );
        let mut exact = config();
        exact.max_extent_e7 = Some(2_000_000);
        assert!(inhibit_create(&mut t, &exact, &request(1000, 5000), 100 * S).is_ok());
    }

    fn candidate(addr_a: u32, addr_b: u32) -> AlertCandidate {
        AlertCandidate {
            net: NetId::Msaw,
            addr_a,
            addr_b,
            alert_start_ns: 7 * S,
            lat_e7: 420_000_000,
            lon_e7: -880_000_000,
            alt_ft: Some(2000),
            own: [(420_000_000, -880_000_000, Some(2000)); 2],
            now_ns: 200 * S,
            control_work_budget: CONTROL_LOOKUP_WORK_MAX,
        }
    }

    // An area inhibition that hides a pair records the pair in address order, once for each
    // inhibition in force, in the log.
    // REQ: OA-SAF-011
    #[test]
    fn an_area_inhibition_hiding_a_pair_logs_one_record_each_in_address_order() {
        let mut t = inhibits_new();
        let first = inhibit_create(&mut t, &config(), &request(1000, 5000), 100 * S).unwrap();
        let second = inhibit_create(&mut t, &config(), &request(0, 9000), 100 * S).unwrap();
        for (a, b) in [(11, 22), (22, 11)] {
            suppressed_clear(&mut t);
            let s = inhibit_pair_holders(&t, &candidate(a, b), &[]);
            assert_eq!(s.count, 2);
            inhibit_log_pair(&mut t, &candidate(a, b), &s);
            let log = suppressed_log(&t);
            assert_eq!(log.len(), 2);
            for (entry, id) in log.iter().zip([first, second]) {
                assert_eq!(
                    (
                        entry.inhibition_id,
                        entry.addr_a,
                        entry.addr_b,
                        entry.source
                    ),
                    (id, 11, 22, 0)
                );
                assert_eq!(entry.alert_start_ns, 7 * S);
            }
        }
    }

    // The candidate is hidden by an inhibition only while all three of its places are in it: each
    // is moved out in turn, by position and by altitude, and one of unknown altitude is in none.
    // REQ: OA-CA-035, OA-SAF-009
    #[test]
    fn an_area_inhibition_hides_no_pair_with_an_aircraft_or_the_midpoint_out_of_it() {
        let mut t = inhibits_new();
        inhibit_create(&mut t, &config(), &request(1000, 5000), 100 * S).unwrap();
        let here = (420_000_000, -880_000_000, Some(2000));
        for out in [
            (520_000_000, -880_000_000, Some(2000)),
            (420_000_000, -980_000_000, Some(2000)),
            (420_000_000, -880_000_000, Some(5001)),
            (420_000_000, -880_000_000, None),
        ] {
            for (moved, places) in [[out, here, here], [here, out, here], [here, here, out]]
                .into_iter()
                .enumerate()
            {
                let [(lat_e7, lon_e7, alt_ft), a, b] = places;
                let c = AlertCandidate {
                    lat_e7,
                    lon_e7,
                    alt_ft,
                    own: [a, b],
                    ..candidate(11, 22)
                };
                assert_eq!(
                    inhibit_pair_holders(&t, &c, &[here]).count,
                    0,
                    "{moved} {out:?}"
                );
            }
            // And with the pair in it now, no place it is predicted at may be out.
            let later = [here, out, here];
            assert_eq!(
                inhibit_pair_holders(&t, &candidate(11, 22), &later).count,
                0,
                "{out:?}"
            );
        }
        for later in [&[][..], &[here, here]] {
            assert_eq!(inhibit_pair_holders(&t, &candidate(11, 22), later).count, 1);
        }
        // Two areas that hold the pair now, of which one holds it later: that one hides it.
        let wide = inhibit_create(&mut t, &config(), &request(1000, 9000), 100 * S).unwrap();
        let above = (420_000_000, -880_000_000, Some(7000));
        assert_eq!(inhibit_pair_holders(&t, &candidate(11, 22), &[]).count, 2);
        let s = inhibit_pair_holders(&t, &candidate(11, 22), &[above]);
        assert_eq!((s.count, s.ids[0]), (1, wide));
    }
}

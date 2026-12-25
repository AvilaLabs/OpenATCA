//! The in-trail wake check and its spacing cue in the regional session (OA-DSP-155 to OA-DSP-158).
//! An option, off everywhere: without a config the session holds nothing, evaluates nothing and no
//! frame byte changes.
//!
//! The config is a strict text file in the form of the CRDA config (OA-DSP-130): one line
//! `caution_margin_m N`, then up to [`MAX_FINALS`] lines
//! `final NAME lat_e7=N lon_e7=N course_mdeg=N length_m=N half_width_m=N floor_ft=N ceiling_ft=N`,
//! every number an integer in the unit its key names, nothing with a default, every line a reader
//! would have to guess at refused with its line number. The reference point of a final is its
//! threshold and the course is the direction of flight on final, degrees TRUE.
//!
//! Each frame, for each final, the aircraft inside its region are ordered by distance to the
//! threshold ([`oa_terminal_aids::in_trail`]) and each is compared with every aircraft ahead of
//! it, against the wake minimum the table gives for the two types ([`oa_terminal_aids::wake`]).
//! The binding leader is the one with the largest shortfall (the minimum less the gap along the
//! final), the nearer on a tie and then the lower address; the cue is drawn for that pair. The
//! adjacent pair that cannot be checked is counted, by one reason. The type of an aircraft is the
//! type of its flight (OA-FLT-072) and never anything else; one that is missing or not in the
//! table is never read as small. An aircraft whose position the tracker does not vouch for stays
//! in the order, but is never the leader or the follower of a checked pair. A pair's state is
//! held (OA-DSP-170): entered at its bound, left only past the bound plus a release margin. A pair
//! is paired only inside the lateral and vertical gate of 5-5-4g (OA-DSP-172), and also raises an
//! alert when the gap predicted at the leader's threshold crossing is under the minimum, 5-5-4h
//! (OA-DSP-171). The caution margin, the release margin and every limit here are our own, not FAA
//! values, unless a paragraph is named.

use crate::crda_session::{
    approach_line, clip, degrees_e7, integer, refusal_name, stopped_for, ApproachSpec, Stopped,
};
use crate::sectors::name_text;
use crate::surveillance::ObservedTrack;
use oa_display::core::wake_cue::CueState;
use oa_runway::plane::{
    plane_new, to_geo, to_local, true_velocity_to_local, Geo, Local, Plane, EXTENT_M,
};
use oa_terminal_aids::crda::{self, Approach, Mode, Outcome, Point, REFUSALS};
use oa_terminal_aids::in_trail::{self, Aircraft, Required, MAX_AIRCRAFT};
use oa_terminal_aids::wake::{
    self, category_of, pair_wake, Category, PairWake, TypeUnknown, METRES_PER_NM,
};
use oa_track_core::{to_e7, NONE_I32};

/// The largest config file, bytes: the CRDA config's.
pub const MAX_CONFIG_BYTES: usize = crate::crda_session::MAX_CONFIG_BYTES;
/// The most finals a config holds. Our own choice, as the CRDA config's pairs.
pub const MAX_FINALS: usize = 8;
/// The most cues one frame keeps: every pair of every final at capacity.
pub const MAX_CUES: usize = MAX_FINALS * (MAX_AIRCRAFT - 1);
/// The most pairs a frame can gate: every aircraft with every one ahead of it on every final.
pub(crate) const MAX_PAIRS: usize = MAX_FINALS * (MAX_AIRCRAFT * (MAX_AIRCRAFT - 1) / 2);
const _: () = assert!(MAX_CUES <= oa_display::core::wake_cue::MAX_CUES);
/// The most alert starts and ends the log holds. Our own choice; the rest are counted and the
/// status row says so.
pub const MAX_LOG: usize = 65_536;
/// The largest caution margin a config may state, metres.
pub const MAX_MARGIN_M: u32 = 20_000;
/// The release margin of a held state, metres: one tenth of a nautical mile, the step of the
/// figure the cue shows (OA-DSP-157), so a state is never given up before the figure has moved by
/// one step. Our own choice, not an FAA value.
pub const RELEASE_M: f64 = 185.2;
/// The lateral gate, metres: 2,500 ft (JO 7110.65BB 5-5-4g subparagraphs 1 and 2, "within 2,500
/// feet"; the note to TBL 5-5-2 makes parallel runways under that apart one runway). A follower
/// whose lateral offset from the leader differs by more than this is not paired with it.
pub const LATERAL_GATE_M: f64 = 762.0;
/// The vertical gate, feet, for a leader of category A to D: a follower this far or further below
/// the leader's altitude is not paired with it (5-5-4g1, "less than 1,000 feet below").
pub const VERTICAL_GATE_FT: i32 = 1_000;
/// The vertical gate for a leader of category E, feet (5-5-4g2, "less than 500 feet below").
pub const VERTICAL_GATE_E_FT: i32 = 500;
/// How far past the lateral gate a pair that was paired on the last scan stays paired, metres. Ours
/// (OA-DSP-172): the tracker's lateral scatter on one aircraft is of this order, so a pair at the
/// edge does not enter and leave with it.
pub const GATE_HOLD_LATERAL_M: f64 = 100.0;
/// How far past the vertical gate a pair that was paired on the last scan stays paired, feet. Ours
/// (OA-DSP-172): one step of Mode C altitude.
pub const GATE_HOLD_VERTICAL_FT: i32 = 100;
/// The slowest leader a crossing is predicted for, metres per second. Ours.
pub const MIN_LEADER_SPEED_MPS: f64 = 20.0;
/// The longest time to the leader's crossing a gap is predicted over, seconds. Ours.
pub const PREDICTION_HORIZON_S: f64 = 120.0;
/// The least caution margin a config may state, metres: the least whole number not under
/// [`RELEASE_M`]. The release bound of an alert (the required distance plus [`RELEASE_M`]) then
/// lies under the caution bound (the required distance plus the margin), so a gap that opens by
/// less than a scan's step leaves an alert for caution and not for normal (OA-DSP-170). A gap that
/// opens past both bounds in one scan still goes to normal.
pub const MIN_MARGIN_M: u32 = 186;
const _: () = assert!(MIN_MARGIN_M as f64 >= RELEASE_M && ((MIN_MARGIN_M - 1) as f64) < RELEASE_M);

/// The config file, read and checked. Fixed capacity, so the option is plain `Copy` data in the
/// session options and costs nothing when absent.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeConfig {
    sha256: [u8; 32],
    margin_m: u32,
    count: u8,
    finals: [ApproachSpec; MAX_FINALS],
}

impl WakeConfig {
    /// SHA-256 of the exact config bytes.
    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// The caution margin the file states, metres.
    pub fn margin_m(&self) -> u32 {
        self.margin_m
    }

    /// The finals the file states, in file order.
    pub fn finals(&self) -> &[ApproachSpec] {
        self.finals.get(..usize::from(self.count)).unwrap_or(&[])
    }
}

/// Reads a wake config. Blank lines and lines starting `#` are skipped. The first line is
/// `caution_margin_m N` ([`MIN_MARGIN_M`] to [`MAX_MARGIN_M`]) and each later line is
/// `final NAME lat_e7=N lon_e7=N course_mdeg=N length_m=N half_width_m=N floor_ft=N ceiling_ft=N`,
/// as the CRDA config's approach (the course in thousandths of a degree TRUE; the floor and
/// ceiling in feet of the frame's own pressure altitude). A repeated, missing, unknown or out of
/// order line, a repeated name, more than [`MAX_FINALS`] finals and a file over
/// [`MAX_CONFIG_BYTES`] are refused with the line number, and a file with no final is refused.
pub fn parse_config(bytes: &[u8]) -> Result<WakeConfig, String> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "wake config is {} bytes, over the {MAX_CONFIG_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "wake config line {}: not UTF-8",
            crate::input::utf8_error_line(bytes, &e)
        )
    })?;
    let blank = ApproachSpec {
        name: [0; 8],
        lat_e7: 0,
        lon_e7: 0,
        course_mdeg: 0,
        length_m: 1,
        half_width_m: 1,
        floor_ft: 0,
        ceiling_ft: 1,
    };
    let mut config = WakeConfig {
        sha256: oa_sha256::sha256(bytes),
        margin_m: 0,
        count: 0,
        finals: [blank; MAX_FINALS],
    };
    let mut margin: Option<u32> = None;
    for (index, line) in text.lines().enumerate() {
        let number = index.saturating_add(1);
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.first().is_none_or(|first| first.starts_with('#')) {
            continue;
        }
        let fail = |reason: String| format!("wake config line {number}: {reason}");
        match fields.as_slice() {
            ["caution_margin_m", metres] => {
                if margin.is_some() {
                    return Err(fail("caution_margin_m is repeated; give it once".into()));
                }
                let value = integer(metres)
                    .filter(|v| (i64::from(MIN_MARGIN_M)..=i64::from(MAX_MARGIN_M)).contains(v))
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| {
                        fail(format!(
                            "caution_margin_m {} is not a whole number of metres from {MIN_MARGIN_M} to {MAX_MARGIN_M}",
                            clip(metres)
                        ))
                    })?;
                margin = Some(value);
            }
            ["final", ..] => {
                if margin.is_none() {
                    return Err(fail(
                        "final before caution_margin_m; give the margin first".into(),
                    ));
                }
                let spec = approach_line(&fields).map_err(fail)?;
                if config.finals().iter().any(|f| f.name == spec.name) {
                    return Err(fail(format!(
                        "final {} is repeated; name each final once",
                        name_text(&spec.name)
                    )));
                }
                let slot = config
                    .finals
                    .get_mut(usize::from(config.count))
                    .ok_or_else(|| fail(format!("more than {MAX_FINALS} finals; remove finals")))?;
                *slot = spec;
                config.count += 1;
            }
            _ => {
                return Err(fail(
                    "not caution_margin_m METRES or final NAME lat_e7=N lon_e7=N course_mdeg=N \
                     length_m=N half_width_m=N floor_ft=N ceiling_ft=N"
                        .into(),
                ))
            }
        }
    }
    config.margin_m =
        margin.ok_or("wake config has no caution_margin_m; add it and start again")?;
    if config.count == 0 {
        return Err("wake config names no final; add a final and start again".into());
    }
    Ok(config)
}

/// Why a pair on final has no cue on this frame. Each has a slot in [`WakeFrame::not_checked`] and
/// a name in the status row. A pair is counted under exactly one.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotChecked {
    /// An aircraft of the pair has no type (its flight states none, or no flight has its address).
    NoType,
    /// An aircraft of the pair has a type the wake table gives no category (UK-010).
    TypeNotInTable,
    /// Both categories are known and the table gives no wake minimum for the pair.
    NoWakeMinimum,
    /// An aircraft of the pair is coasting (`O_COAST`).
    Coasting,
    /// An aircraft of the pair has a 95% radius past the coast limit (`O_UNCERTAIN`).
    Uncertain,
    /// An aircraft of the pair jumped and no second report confirms it (`O_MOVE_UNCONFIRMED`).
    MoveUnconfirmed,
    /// A radar contradicts an aircraft of the pair (`O_RADAR_DISAGREES`).
    RadarDisagrees,
    /// The frame has no flag for an aircraft of the pair.
    FlagsUnknown,
    /// An aircraft of the pair is inside the region on the map and the frame has no altitude for it.
    NoAltitude,
    /// The cue's far end has no plane or does not fit the coordinates the session keeps.
    NotPlaced,
    /// The final has more than [`MAX_AIRCRAFT`] aircraft inside it, so none of its pairs is
    /// checked; or the frame holds more than [`MAX_CUES`] cues.
    OverCapacity,
    /// An aircraft inside the region on the map is outside the final's altitude limits. It is
    /// not on the final and is left out of every pair; this counts aircraft, not pairs.
    OutOfAltBand,
    /// An aircraft inside the region on the map reports on the ground (OA-CA-079). It has landed
    /// or has not left, is not on the final and is left out of every pair; this counts aircraft,
    /// not pairs.
    OnGround,
}

/// Every [`NotChecked`], in the order of [`WakeFrame::not_checked`] and of the status row.
pub const NOT_CHECKED: [NotChecked; 13] = [
    NotChecked::NoType,
    NotChecked::TypeNotInTable,
    NotChecked::NoWakeMinimum,
    NotChecked::Coasting,
    NotChecked::Uncertain,
    NotChecked::MoveUnconfirmed,
    NotChecked::RadarDisagrees,
    NotChecked::FlagsUnknown,
    NotChecked::NoAltitude,
    NotChecked::NotPlaced,
    NotChecked::OverCapacity,
    NotChecked::OutOfAltBand,
    NotChecked::OnGround,
];

fn not_checked_index(why: NotChecked) -> usize {
    match why {
        NotChecked::NoType => 0,
        NotChecked::TypeNotInTable => 1,
        NotChecked::NoWakeMinimum => 2,
        NotChecked::Coasting => 3,
        NotChecked::Uncertain => 4,
        NotChecked::MoveUnconfirmed => 5,
        NotChecked::RadarDisagrees => 6,
        NotChecked::FlagsUnknown => 7,
        NotChecked::NoAltitude => 8,
        NotChecked::NotPlaced => 9,
        NotChecked::OverCapacity => 10,
        NotChecked::OutOfAltBand => 11,
        NotChecked::OnGround => 12,
    }
}

/// The name in the status row.
pub fn not_checked_name(why: NotChecked) -> &'static str {
    match why {
        NotChecked::NoType => "NO TYPE",
        NotChecked::TypeNotInTable => "TYPE NOT IN TABLE",
        NotChecked::NoWakeMinimum => "NO WAKE MINIMUM",
        NotChecked::Coasting => "COASTING",
        NotChecked::Uncertain => "UNCERTAIN",
        NotChecked::MoveUnconfirmed => "MOVE UNCONFIRMED",
        NotChecked::RadarDisagrees => "RADAR DISAGREES",
        NotChecked::FlagsUnknown => "FLAGS UNKNOWN",
        NotChecked::NoAltitude => "NO ALTITUDE",
        NotChecked::NotPlaced => "NOT PLACED",
        NotChecked::OverCapacity => "OVER CAPACITY",
        NotChecked::OutOfAltBand => "OUT OF ALT BAND",
        NotChecked::OnGround => "ON GROUND",
    }
}

fn from_stopped(why: Stopped) -> NotChecked {
    match why {
        Stopped::Coasting => NotChecked::Coasting,
        Stopped::Uncertain => NotChecked::Uncertain,
        Stopped::MoveUnconfirmed => NotChecked::MoveUnconfirmed,
        Stopped::RadarDisagrees => NotChecked::RadarDisagrees,
        Stopped::FlagsUnknown => NotChecked::FlagsUnknown,
        Stopped::NoAltitude => NotChecked::NoAltitude,
        Stopped::NotPlaced => NotChecked::NotPlaced,
        Stopped::OnGround => NotChecked::OnGround,
    }
}

/// The name of a refusal of the in-trail check in the status row.
pub fn trail_refusal_name(why: in_trail::Refusal) -> &'static str {
    match why {
        in_trail::Refusal::OverCapacity => "CHECK OVER CAPACITY",
        in_trail::Refusal::DuplicateKey => "DUPLICATE ADDRESS",
        in_trail::Refusal::DistanceNotFinite => "DISTANCE NOT FINITE",
        in_trail::Refusal::DistanceOutOfRange => "DISTANCE OUT OF RANGE",
        in_trail::Refusal::SpeedNotFinite => "SPEED NOT FINITE",
        in_trail::Refusal::SpeedOutOfRange => "SPEED OUT OF RANGE",
        in_trail::Refusal::RequiredNotFinite => "REQUIRED NOT FINITE",
        in_trail::Refusal::RequiredOutOfRange => "REQUIRED OUT OF RANGE",
        in_trail::Refusal::HorizonNotFinite => "HORIZON NOT FINITE",
        in_trail::Refusal::HorizonOutOfRange => "HORIZON OUT OF RANGE",
    }
}

/// The state of a pair from its gap, its required wake distance and the caution margin, metres.
/// Under the required distance is an alert; at it, or under it plus the margin, a caution; at that
/// or more, normal. Reaching a bound exactly is not under it.
pub fn cue_state(gap_m: f64, required_m: f64, margin_m: f64) -> CueState {
    if gap_m < required_m {
        CueState::Alert
    } else if gap_m < required_m + margin_m {
        CueState::Caution
    } else {
        CueState::Normal
    }
}

/// The state of a pair given the state it held on the last scan (OA-DSP-170). A state is entered
/// at its bound exactly as [`cue_state`] gives it. An alert is left only at or past the required
/// distance plus the release margin [`RELEASE_M`], and a caution only at or past the required
/// distance plus the caution margin plus the release margin; reaching a release bound is leaving.
pub fn cue_state_held(held: CueState, gap_m: f64, required_m: f64, margin_m: f64) -> CueState {
    let entered = cue_state(gap_m, required_m, margin_m);
    match held {
        CueState::Alert if gap_m < required_m + RELEASE_M => CueState::Alert,
        CueState::Caution
            if entered == CueState::Normal && gap_m < required_m + margin_m + RELEASE_M =>
        {
            CueState::Caution
        }
        _ => entered,
    }
}

/// The SHA-256 of the wake table's text (OA-DSP-148): the order's digest and every minimum, so a
/// log records which table it was written under.
pub fn table_sha256() -> [u8; 32] {
    let mut text = [0u8; wake::TABLE_TEXT_MAX];
    let n = wake::table_text(&mut text).unwrap_or(0);
    oa_sha256::sha256(text.get(..n).unwrap_or(&[]))
}

/// A count of tenths as a `u16`. The cast saturates: zero for a negative or NaN, the largest for
/// one too large.
fn clamp_tenths(tenths: f64) -> u16 {
    tenths as u16
}

/// Tenths of a nautical mile, rounded down. The metres are multiplied by ten first, so a gap of
/// exactly 2 NM is exactly 20 and a shortfall of a metre is never shown as the requirement.
pub fn tenths_nm_floor(metres: f64) -> u16 {
    clamp_tenths((metres * 10.0 / METRES_PER_NM).floor())
}

/// Tenths of a nautical mile, to the nearest. The wake table's distances are whole tenths, so this
/// gives back the tenths of the table.
pub fn tenths_nm_round(metres: f64) -> u16 {
    clamp_tenths((metres * 10.0 / METRES_PER_NM).round())
}

/// What a cue's state is on.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The gap now.
    Now,
    /// An alert from the gap predicted at the leader's crossing of the threshold alone.
    Predicted,
}

impl Basis {
    /// The name in the alert log.
    pub fn name(self) -> &'static str {
        match self {
            Basis::Now => "NOW",
            Basis::Predicted => "PREDICTED",
        }
    }
}

/// Pairs the gate refused and crossings not predicted, over one frame, each pair of a follower
/// and an aircraft ahead of it counted once.
// A7.2: cold struct, size guard waived; one per frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// Pairs refused for a lateral offset over [`LATERAL_GATE_M`].
    pub gated_lateral: u32,
    /// Pairs refused for a follower [`VERTICAL_GATE_FT`] (or [`VERTICAL_GATE_E_FT`]) or more below.
    pub gated_vertical: u32,
    /// Crossings not predicted: an aircraft of the pair has no velocity.
    pub no_velocity: u32,
    /// Crossings not predicted: the leader is under [`MIN_LEADER_SPEED_MPS`] or moving away.
    pub slow_leader: u32,
    /// Crossings not predicted: the leader is more than [`PREDICTION_HORIZON_S`] from it.
    pub over_horizon: u32,
}

/// One cue kept: a trailing aircraft, the aircraft ahead of it and where the pair stands.
// A7.2: cold struct, size guard waived; at most MAX_CUES per frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeCue {
    /// The final, in file order from 0.
    pub final_index: u8,
    /// The trailing aircraft's and the leader's addresses.
    pub follower: u32,
    pub leader: u32,
    pub state: CueState,
    /// What the state is on: the gap now, or the predicted gap for an alert from it alone.
    pub basis: Basis,
    /// The distance between them along the final, metres, and the wake distance required.
    pub gap_m: f64,
    /// The gap the state is on: [`Self::gap_m`], or for [`Basis::Predicted`] the predicted gap.
    pub basis_gap_m: f64,
    pub required_m: f64,
    /// The trailing aircraft's position.
    pub from_lat_e7: i32,
    pub from_lon_e7: i32,
    /// The point ahead of it at the required distance, along the final.
    pub to_lat_e7: i32,
    pub to_lon_e7: i32,
}

/// What one frame gave. The cue vector is reserved once for [`MAX_CUES`].
// A7.2: cold struct, size guard waived; one per run.
#[derive(Debug, PartialEq)]
pub struct WakeFrame {
    /// The kept cues: by final in file order, nearest follower first.
    pub cues: Vec<WakeCue>,
    /// Pairs with no cue, by [`not_checked_index`].
    pub not_checked: [u32; NOT_CHECKED.len()],
    /// What the region test counted: aircraft inside and outside a region, and each refusal.
    pub region: crda::RefusalCounts,
    /// What the in-trail check counted: calls accepted and each refusal.
    pub trail: in_trail::RefusalCounts,
    /// Alert starts and ends the log had no room for, over the run.
    pub log_lost: u32,
    /// Cues whose binding leader is not the aircraft next ahead (OA-DSP-156).
    pub non_adjacent: u32,
    /// Pairs the gate refused and crossings not predicted (OA-DSP-171, OA-DSP-172).
    pub tally: Tally,
    /// The frame had no track product, so no aircraft was looked at.
    pub tracks_unavailable: bool,
}

impl Clone for WakeFrame {
    fn clone(&self) -> Self {
        let mut cues = Vec::with_capacity(MAX_CUES);
        cues.extend_from_slice(&self.cues);
        Self {
            cues,
            not_checked: self.not_checked,
            region: self.region,
            trail: self.trail,
            log_lost: self.log_lost,
            non_adjacent: self.non_adjacent,
            tally: self.tally,
            tracks_unavailable: self.tracks_unavailable,
        }
    }
}

impl WakeFrame {
    pub(crate) fn new() -> Self {
        Self {
            cues: Vec::with_capacity(MAX_CUES),
            not_checked: [0; NOT_CHECKED.len()],
            region: crda::RefusalCounts::default(),
            trail: in_trail::RefusalCounts::default(),
            log_lost: 0,
            non_adjacent: 0,
            tally: Tally::default(),
            tracks_unavailable: false,
        }
    }

    fn clear(&mut self) {
        self.cues.clear();
        self.not_checked = [0; NOT_CHECKED.len()];
        self.region = crda::RefusalCounts::default();
        self.trail = in_trail::RefusalCounts::default();
        self.non_adjacent = 0;
        self.tally = Tally::default();
        self.tracks_unavailable = false;
    }

    /// Whether the frame can keep one more cue: it keeps at most [`MAX_CUES`].
    pub(crate) fn has_room(&self) -> bool {
        self.cues.len() < MAX_CUES
    }

    fn count(&mut self, why: NotChecked, pairs: u32) {
        if let Some(slot) = self.not_checked.get_mut(not_checked_index(why)) {
            *slot = slot.saturating_add(pairs);
        }
    }

    /// How many pairs had no cue and how many checks or tests were refused, for any reason.
    pub fn not_drawn(&self) -> u32 {
        let refused = |counts: &[u32]| counts.iter().fold(0u32, |s, n| s.saturating_add(*n));
        refused(&self.not_checked)
            .saturating_add(refused(&self.region.refused))
            .saturating_add(refused(&self.trail.refused))
    }

    /// The text for the track-loss row, only when something is wrong: a pair had no cue, a check
    /// was refused, the log is full, a cue kept was outside the picture, or the tracks were
    /// unavailable, or a crossing was not predicted for want of a velocity (a degradation; the
    /// gate's refusals and a slow or distant leader are normal and are on the status row alone,
    /// OA-DSP-158). It is [`Self::status_text`] and, for cues outside the picture, ` OFF PICTURE
    /// n`. `None` otherwise: when every cue is drawn the cues are the status.
    pub fn strip_text(&self, off_picture: u32) -> Option<String> {
        if !self.tracks_unavailable
            && self.not_drawn() == 0
            && self.log_lost == 0
            && self.tally.no_velocity == 0
            && off_picture == 0
        {
            return None;
        }
        let mut text = self.status_text();
        if off_picture > 0 {
            text.push_str(&format!(" OFF PICTURE {off_picture}"));
        }
        Some(text)
    }

    /// The status row: the cues kept, the pairs not, and each reason by name with its count.
    pub fn status_text(&self) -> String {
        if self.tracks_unavailable {
            return "WAKE NO TRACK PRODUCT, NO CUES".to_owned();
        }
        let mut text = format!(
            "WAKE {} CUES, {} NOT DRAWN",
            self.cues.len(),
            self.not_drawn()
        );
        let mut add = |name: &str, count: u32| {
            if count > 0 {
                text.push_str(&format!(" {name} {count}"));
            }
        };
        for why in NOT_CHECKED {
            add(
                not_checked_name(why),
                self.not_checked
                    .get(not_checked_index(why))
                    .copied()
                    .unwrap_or(0),
            );
        }
        for why in REFUSALS {
            add(refusal_name(why), crda::refusal_count(&self.region, why));
        }
        for why in in_trail::REFUSALS {
            add(
                trail_refusal_name(why),
                in_trail::refusal_count(&self.trail, why),
            );
        }
        add("ALERT LOG FULL", self.log_lost);
        add("BINDING NOT ADJACENT", self.non_adjacent);
        add("GATED LATERAL", self.tally.gated_lateral);
        add("GATED VERTICAL", self.tally.gated_vertical);
        add("PREDICTION NO VELOCITY", self.tally.no_velocity);
        add("PREDICTION LEADER SLOW", self.tally.slow_leader);
        add("PREDICTION OVER HORIZON", self.tally.over_horizon);
        text
    }
}

/// How an alert ended.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// The pair is no longer under its required distance, or the follower has another leader.
    Cleared,
    /// The pair has no cue: an aircraft left the region, the pair cannot be checked, or the
    /// frame had no tracks.
    NoCue,
}

/// An alert starting or ending.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeEvent {
    Start,
    End(EndReason),
}

/// One record of the alert log. A start holds the gap and the required distance of the scan it
/// began on; an end holds those of the last scan the alert was in force.
// A7.2: cold struct, size guard waived; at most MAX_LOG per run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeLogEntry {
    pub time_ns: i64,
    pub final_index: u8,
    pub follower: u32,
    pub leader: u32,
    pub event: WakeEvent,
    /// The gap the alert was on (the predicted gap for a predicted alert) and the distance required.
    pub gap_m: f64,
    pub required_m: f64,
    pub basis: Basis,
}

/// An alert in force.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OpenAlert {
    final_index: u8,
    follower: u32,
    leader: u32,
    gap_m: f64,
    required_m: f64,
    basis: Basis,
}

impl OpenAlert {
    fn key(&self) -> (u8, u32, u32) {
        (self.final_index, self.follower, self.leader)
    }
}

/// An alert in force, made for the tests of the log.
#[cfg(test)]
pub(crate) struct OpenAlertForTests(pub(crate) OpenAlert);

#[cfg(test)]
impl OpenAlertForTests {
    pub(crate) fn new() -> Self {
        Self(OpenAlert {
            final_index: 0,
            follower: 2,
            leader: 1,
            gap_m: 1.0,
            required_m: 2.0,
            basis: Basis::Now,
        })
    }
}

/// A pair with a cue on the last scan, with its state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HeldPair {
    final_index: u8,
    follower: u32,
    leader: u32,
    state: CueState,
    /// What the state was on, so that an alert held on the gap now is not held on the prediction.
    basis: Basis,
}

/// A pair that passed the gate on a scan (OA-DSP-172).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PairKey {
    final_index: u8,
    follower: u32,
    leader: u32,
}

/// The pairs that passed the gate on the last scan and on this one, each reserved at [`MAX_PAIRS`].
struct Paired {
    last: Vec<PairKey>,
    now: Vec<PairKey>,
}

impl Paired {
    fn new() -> Self {
        Self {
            last: Vec::with_capacity(MAX_PAIRS),
            now: Vec::with_capacity(MAX_PAIRS),
        }
    }
}

/// The leader a follower was held to on the last scan, if it had a cue.
fn held_leader(held: &[HeldPair], final_index: u8, follower: u32) -> Option<u32> {
    held.iter()
        .find(|h| (h.final_index, h.follower) == (final_index, follower))
        .map(|h| h.leader)
}

/// The state a pair held on the last scan and what it was on: normal on the gap now for a pair that
/// held none, which includes one that has just formed.
fn held_state(held: &[HeldPair], final_index: u8, follower: u32, leader: u32) -> (CueState, Basis) {
    held.iter()
        .find(|h| (h.final_index, h.follower, h.leader) == (final_index, follower, leader))
        .map_or((CueState::Normal, Basis::Now), |h| (h.state, h.basis))
}

/// One final with its plane (about the threshold) and the library's inputs, made once.
#[derive(Clone, Copy)]
pub(crate) struct FinalGeometry {
    plane: Plane,
    approach: Approach,
    floor_ft: i32,
    ceiling_ft: i32,
    sin: f64,
    cos: f64,
}

pub(crate) fn geometry(index: usize, spec: &ApproachSpec) -> Result<FinalGeometry, String> {
    let label = format!("wake final {} ({})", index + 1, name_text(&spec.name));
    let plane = plane_new(degrees_e7(spec.lat_e7), degrees_e7(spec.lon_e7))
        .ok_or_else(|| format!("{label} has no local plane at its threshold"))?;
    // Every point of the region must have a plane, so that an aircraft with none is known to be
    // outside it and is not a count.
    let reach = oa_ieee::sqrt(
        f64::from(spec.length_m) * f64::from(spec.length_m)
            + f64::from(spec.half_width_m) * f64::from(spec.half_width_m),
    );
    if reach > EXTENT_M {
        return Err(format!(
            "{label} reaches {reach} m from its threshold, past the plane's {EXTENT_M} m; shorten the final"
        ));
    }
    let course_deg = f64::from(spec.course_mdeg) / 1000.0;
    let (sin, cos) = oa_math::sin_cos(course_deg.to_radians());
    Ok(FinalGeometry {
        plane,
        approach: Approach {
            reference: Point {
                east_m: 0.0,
                north_m: 0.0,
            },
            course_deg,
            max_distance_m: f64::from(spec.length_m),
            half_width_m: f64::from(spec.half_width_m),
        },
        floor_ft: spec.floor_ft,
        ceiling_ft: spec.ceiling_ft,
        sin,
        cos,
    })
}

/// One aircraft inside a final.
#[derive(Clone, Copy)]
pub(crate) struct Member {
    pub(crate) address: u32,
    pub(crate) distance_m: f64,
    pub(crate) lateral_m: f64,
    pub(crate) lat_e7: i32,
    pub(crate) lon_e7: i32,
    pub(crate) ty: [u8; 4],
    /// The pressure altitude, feet; only read where the aircraft has one (`trouble` says when not).
    pub(crate) altitude_ft: i32,
    /// The speed toward the threshold along the final, metres per second: the tracker's filtered
    /// ground velocity along the course. `None` when the track has no velocity (exactly zero).
    pub(crate) speed_mps: Option<f64>,
    /// Why a pair holding this aircraft cannot be checked, if it cannot.
    pub(crate) trouble: Option<NotChecked>,
}

pub(crate) const EMPTY_MEMBER: Member = Member {
    address: 0,
    distance_m: 0.0,
    lateral_m: 0.0,
    lat_e7: 0,
    lon_e7: 0,
    ty: [0; 4],
    altitude_ft: 0,
    speed_mps: None,
    trouble: None,
};

/// The type of the flight with an address, all zero when none states one.
fn type_of(types: &[(u32, [u8; 4])], address: u32) -> [u8; 4] {
    types
        .binary_search_by_key(&address, |(a, _)| *a)
        .ok()
        .and_then(|i| types.get(i))
        .map_or([0; 4], |&(_, ty)| ty)
}

/// Why the pair has no wake distance, or the distance.
fn wake_of(leader: &Member, follower: &Member) -> Result<(), NotChecked> {
    if let Some(why) = leader.trouble.or(follower.trouble) {
        return Err(why);
    }
    match pair_wake(&leader.ty, &follower.ty) {
        PairWake::Minimum(_) => Ok(()),
        PairWake::NoMinimum => Err(NotChecked::NoWakeMinimum),
        PairWake::Unknown(TypeUnknown::NoType) => Err(NotChecked::NoType),
        PairWake::Unknown(TypeUnknown::NotInTable) => Err(NotChecked::TypeNotInTable),
    }
}

mod bytes;

/// The session's cues: the config's finals, the last frame's result and the alert log.
pub struct WakeSession {
    sha256: [u8; 32],
    /// The SHA-256 of the wake table's text ([`table_sha256`]), logged with the config's.
    table_sha256: [u8; 32],
    margin_m: f64,
    /// The name of each final, for the log's text.
    names: Vec<[u8; 8]>,
    finals: Vec<FinalGeometry>,
    frame: WakeFrame,
    /// The pairs with a cue after the last frame, reserved at [`MAX_CUES`].
    held: Vec<HeldPair>,
    /// The pairs that passed the gate on the last scan, and the scan being made (OA-DSP-172).
    paired: Paired,
    open: Vec<OpenAlert>,
    scratch: Vec<OpenAlert>,
    log: Vec<WakeLogEntry>,
    /// The type of each flight live at the centre, sorted by address, reserved at the flight
    /// table's capacity so a frame allocates nothing.
    types: Vec<(u32, [u8; 4])>,
}

impl Clone for WakeSession {
    fn clone(&self) -> Self {
        let mut finals = Vec::with_capacity(MAX_FINALS);
        finals.extend_from_slice(&self.finals);
        let mut held = Vec::with_capacity(MAX_CUES);
        held.extend_from_slice(&self.held);
        let mut paired = Paired::new();
        paired.last.extend_from_slice(&self.paired.last);
        let mut open = Vec::with_capacity(MAX_CUES);
        open.extend_from_slice(&self.open);
        let mut log = Vec::with_capacity(MAX_LOG);
        log.extend_from_slice(&self.log);
        Self {
            sha256: self.sha256,
            table_sha256: self.table_sha256,
            margin_m: self.margin_m,
            names: self.names.clone(),
            finals,
            frame: self.frame.clone(),
            held,
            paired,
            open,
            scratch: Vec::with_capacity(MAX_CUES),
            log,
            types: Vec::new(),
        }
    }
}

impl WakeSession {
    /// The session for a config, or the final it refuses and why. Reserves what the config can
    /// use, and room for `types_reserve` flights' types; nothing at all when the run gave no
    /// config.
    pub fn new(config: &WakeConfig, types_reserve: usize) -> Result<Box<Self>, String> {
        let mut finals = Vec::with_capacity(MAX_FINALS);
        for (index, spec) in config.finals().iter().enumerate() {
            finals.push(geometry(index, spec)?);
        }
        Ok(Box::new(Self {
            sha256: config.sha256(),
            table_sha256: table_sha256(),
            margin_m: f64::from(config.margin_m()),
            names: config.finals().iter().map(|f| f.name).collect(),
            finals,
            frame: WakeFrame::new(),
            held: Vec::with_capacity(MAX_CUES),
            paired: Paired::new(),
            open: Vec::with_capacity(MAX_CUES),
            scratch: Vec::with_capacity(MAX_CUES),
            log: Vec::with_capacity(MAX_LOG),
            types: Vec::with_capacity(types_reserve),
        }))
    }

    /// Hands out the reserved types buffer to be filled; `put_types` gives it back.
    pub(crate) fn take_types(&mut self) -> Vec<(u32, [u8; 4])> {
        std::mem::take(&mut self.types)
    }

    pub(crate) fn put_types(&mut self, types: Vec<(u32, [u8; 4])>) {
        self.types = types;
    }

    /// The address and room of every buffer a frame writes, for the tests: a frame that
    /// allocated would move one or grow it.
    #[cfg(test)]
    pub(crate) fn buffers(&self) -> [(usize, usize); 6] {
        #[allow(clippy::ptr_arg)]
        fn of<T>(v: &Vec<T>) -> (usize, usize) {
            (v.as_ptr() as usize, v.capacity())
        }
        // The two alert lists swap places each frame, so they are given in order of address.
        let mut lists = [of(&self.open), of(&self.scratch)];
        lists.sort_unstable();
        // The two pair lists swap places each frame, too.
        let mut pairs = [of(&self.paired.last), of(&self.paired.now)];
        pairs.sort_unstable();
        [
            of(&self.frame.cues),
            of(&self.held),
            lists[0],
            lists[1],
            pairs[0],
            pairs[1],
        ]
    }

    /// The room of the reserved types buffer, for the tests.
    #[cfg(test)]
    pub(crate) fn types_capacity(&self) -> usize {
        self.types.capacity()
    }

    /// The digest of the config file this session runs under.
    pub fn config_sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// Checks the digests of the config and of the wake table a log was written under against
    /// this session's: a replay under another config file or another table is refused, naming
    /// both digests.
    pub(crate) fn check_config(
        &self,
        logged: &[u8; 32],
        logged_table: &[u8; 32],
    ) -> Result<(), String> {
        if *logged != self.sha256 {
            return Err(format!(
                "wake config {} is not the one the log was written under, {}; start with the config the log was written under",
                oa_sha256::to_hex(&self.sha256),
                oa_sha256::to_hex(logged)
            ));
        }
        if *logged_table != self.table_sha256 {
            return Err(format!(
                "wake table {} is not the one the log was written under, {}; replay with the build the log was written under",
                oa_sha256::to_hex(&self.table_sha256),
                oa_sha256::to_hex(logged_table)
            ));
        }
        Ok(())
    }

    /// The digest of the wake table this session runs under.
    pub fn table_sha256(&self) -> [u8; 32] {
        self.table_sha256
    }

    /// The last frame's result.
    pub fn frame(&self) -> &WakeFrame {
        &self.frame
    }

    /// The alert log: every alert start and end so far, in the order they happened.
    pub fn log(&self) -> &[WakeLogEntry] {
        &self.log
    }

    /// The alert log as the run's `wake-alerts.tsv`: a header, then one line for each start and
    /// end in the order they happened. The time is the frame's, nanoseconds; the addresses are hex;
    /// the gap and the required distance are metres to a decimetre; the basis is `NOW` or
    /// `PREDICTED` (OA-DSP-171).
    pub fn log_tsv(&self) -> String {
        let mut text = String::from(
            "OA_REGIONAL_WAKE_ALERTS\t2\ntime_ns\tfinal\tfollower\tleader\tevent\tend_reason\tgap_m\trequired_m\tbasis\n",
        );
        for entry in &self.log {
            let name = self
                .names
                .get(usize::from(entry.final_index))
                .map_or_else(String::new, name_text);
            let (event, reason) = match entry.event {
                WakeEvent::Start => ("START", "-"),
                WakeEvent::End(EndReason::Cleared) => ("END", "CLEARED"),
                WakeEvent::End(EndReason::NoCue) => ("END", "NO CUE"),
            };
            text.push_str(&format!(
                "{}\t{name}\t{:06X}\t{:06X}\t{event}\t{reason}\t{:.1}\t{:.1}\t{}\n",
                entry.time_ns,
                entry.follower,
                entry.leader,
                entry.gap_m,
                entry.required_m,
                entry.basis.name()
            ));
        }
        text
    }

    /// Evaluates one tracker frame (the frame's time, whether the tracker product is available,
    /// the tracks, the tracker's flag for each, and the type of each flight live at the centre,
    /// sorted by address): for each final, each pair of neighbours, kept as a cue or counted by
    /// name; then the alert log.
    #[cfg(test)]
    pub(crate) fn evaluate_rows(
        &mut self,
        time_ns: i64,
        available: bool,
        tracks: &[ObservedTrack],
        flags: &[u16],
        types: &[(u32, [u8; 4])],
    ) {
        self.evaluate_rows_with_ground(time_ns, available, (tracks, flags, &[]), types);
    }

    /// [`Self::evaluate_rows`] with the frame's ground column, one byte for each track in its
    /// order (`rows` are the tracks, their flags and that column; OA-CA-079).
    pub(crate) fn evaluate_rows_with_ground(
        &mut self,
        time_ns: i64,
        available: bool,
        rows: (&[ObservedTrack], &[u16], &[u8]),
        types: &[(u32, [u8; 4])],
    ) {
        let (tracks, flags, ground) = rows;
        self.frame.clear();
        self.paired.now.clear();
        if !available {
            self.frame.tracks_unavailable = true;
        } else {
            for (index, fin) in self.finals.iter().enumerate() {
                evaluate_final(
                    index,
                    fin,
                    self.margin_m,
                    Inputs {
                        tracks,
                        flags,
                        ground,
                        types,
                    },
                    &self.held,
                    &mut self.paired,
                    &mut self.frame,
                );
            }
        }
        // A pair with no cue this scan has dissolved and holds nothing on the next.
        self.held.clear();
        self.held.extend(self.frame.cues.iter().map(|cue| HeldPair {
            final_index: cue.final_index,
            follower: cue.follower,
            leader: cue.leader,
            state: cue.state,
            basis: cue.basis,
        }));
        std::mem::swap(&mut self.paired.last, &mut self.paired.now);
        self.update_log(time_ns);
    }

    /// Opens a record for each alert that began and closes each that ended.
    fn update_log(&mut self, time_ns: i64) {
        let mut now = std::mem::take(&mut self.scratch);
        now.clear();
        now.extend(
            self.frame
                .cues
                .iter()
                .filter(|cue| cue.state == CueState::Alert)
                .map(|cue| OpenAlert {
                    final_index: cue.final_index,
                    follower: cue.follower,
                    leader: cue.leader,
                    gap_m: cue.basis_gap_m,
                    required_m: cue.required_m,
                    basis: cue.basis,
                }),
        );
        now.sort_unstable_by_key(OpenAlert::key);
        for held in &self.open {
            if now.iter().any(|a| a.key() == held.key()) {
                continue;
            }
            // The follower still has a cue behind this leader or another one: the alert cleared;
            // with no cue at all, the pair is gone.
            let reason = if self
                .frame
                .cues
                .iter()
                .any(|cue| (cue.final_index, cue.follower) == (held.final_index, held.follower))
            {
                EndReason::Cleared
            } else {
                EndReason::NoCue
            };
            push_log(
                &mut self.log,
                &mut self.frame,
                time_ns,
                held,
                WakeEvent::End(reason),
            );
        }
        for fresh in &now {
            if !self.open.iter().any(|a| a.key() == fresh.key()) {
                push_log(
                    &mut self.log,
                    &mut self.frame,
                    time_ns,
                    fresh,
                    WakeEvent::Start,
                );
            }
        }
        std::mem::swap(&mut self.open, &mut now);
        self.scratch = now;
    }

    /// The run-settings lines: the digest, the margin and each final as the file stated it.
    pub fn settings_text(config: &WakeConfig) -> String {
        let mut text = format!(
            "wake_config_sha256\t{}\nwake_caution_margin_m\t{}\nwake_finals\t{}\n",
            oa_sha256::to_hex(&config.sha256()),
            config.margin_m(),
            config.finals().len()
        );
        for (index, a) in config.finals().iter().enumerate() {
            text.push_str(&format!(
                "wake_final_{}\t{} lat_e7={} lon_e7={} course_mdeg={} (true) length_m={} half_width_m={} floor_ft={} ceiling_ft={} (pressure altitude)\n",
                index + 1,
                name_text(&a.name),
                a.lat_e7,
                a.lon_e7,
                a.course_mdeg,
                a.length_m,
                a.half_width_m,
                a.floor_ft,
                a.ceiling_ft
            ));
        }
        text
    }
}

/// Appends a record to the log, or counts it lost when the log is full.
pub(crate) fn push_log(
    log: &mut Vec<WakeLogEntry>,
    frame: &mut WakeFrame,
    time_ns: i64,
    alert: &OpenAlert,
    event: WakeEvent,
) {
    if log.len() >= MAX_LOG {
        frame.log_lost = frame.log_lost.saturating_add(1);
        return;
    }
    log.push(WakeLogEntry {
        time_ns,
        final_index: alert.final_index,
        follower: alert.follower,
        leader: alert.leader,
        event,
        gap_m: alert.gap_m,
        required_m: alert.required_m,
        basis: alert.basis,
    });
}

/// The aircraft inside one final, in track order. A position outside the region, or outside its
/// altitude limits, is not a member. An aircraft past [`MAX_AIRCRAFT`] is counted in the second
/// value.
fn members_of(
    fin: &FinalGeometry,
    inputs: Inputs<'_>,
    frame: &mut WakeFrame,
) -> ([Member; MAX_AIRCRAFT], usize, usize) {
    let mut members = [EMPTY_MEMBER; MAX_AIRCRAFT];
    let (mut n, mut extra) = (0usize, 0usize);
    for (row, track) in inputs.tracks.iter().enumerate() {
        let geo = Geo {
            lat_deg: degrees_e7(track.lat_e7),
            lon_deg: degrees_e7(track.lon_e7),
        };
        // A position with no plane is outside the final's region.
        let Some(local) = to_local(&fin.plane, geo) else {
            continue;
        };
        let position = Point {
            east_m: local.east_m,
            north_m: local.north_m,
        };
        // The aircraft's own frame on its own approach: the tie ghost is at its own distance and
        // lateral offset, and exists only inside the region.
        let Some(Outcome::Ghost(own)) = crda::ghost_counted(
            position,
            &fin.approach,
            &fin.approach,
            Mode::Tie,
            &mut frame.region,
        ) else {
            continue;
        };
        if crate::surveillance::on_ground_at(inputs.ground, row) {
            frame.count(NotChecked::OnGround, 1);
            continue;
        }
        let trouble = if track.altitude_ft == NONE_I32 {
            Some(NotChecked::NoAltitude)
        } else if track.altitude_ft < fin.floor_ft || track.altitude_ft > fin.ceiling_ft {
            // Inside the region on the map and not on the final: said, not silently dropped.
            frame.count(NotChecked::OutOfAltBand, 1);
            continue;
        } else {
            match inputs.flags.get(row) {
                None => Some(NotChecked::FlagsUnknown),
                Some(flag) => stopped_for(*flag).map(from_stopped),
            }
        };
        let Some(slot) = members.get_mut(n) else {
            extra += 1;
            continue;
        };
        *slot = Member {
            address: track.address,
            distance_m: own.distance_m,
            lateral_m: own.lateral_m,
            lat_e7: track.lat_e7,
            lon_e7: track.lon_e7,
            ty: type_of(inputs.types, track.address),
            altitude_ft: track.altitude_ft,
            speed_mps: along_speed(fin, geo, track.east_mmps, track.north_mmps),
            trouble,
        };
        n += 1;
    }
    (members, n, extra)
}

/// The speed toward the threshold along the final, metres per second, from the tracker's filtered
/// ground velocity in millimetres per second at `geo`, mapped to the final's plane as the final
/// monitor does (`true_velocity_to_local`) so that both read one velocity. A velocity of exactly
/// zero east and north is no velocity, and so is one the plane cannot map.
pub(crate) fn along_speed(
    fin: &FinalGeometry,
    geo: Geo,
    east_mmps: i32,
    north_mmps: i32,
) -> Option<f64> {
    if east_mmps == 0 && north_mmps == 0 {
        return None;
    }
    let local = true_velocity_to_local(
        &fin.plane,
        geo,
        f64::from(east_mmps) / 1000.0,
        f64::from(north_mmps) / 1000.0,
    )?;
    Some(project_speed(fin.sin, fin.cos, local.east_m, local.north_m))
}

/// A local velocity along the course: east times the sine of the course plus north times its cosine.
pub(crate) fn project_speed(sin: f64, cos: f64, east_mps: f64, north_mps: f64) -> f64 {
    east_mps * sin + north_mps * cos
}

/// The required wake distance of every ordered pair, by position in `members`; zero where there is
/// none (such a pair is never read).
fn required_matrix(members: &[Member]) -> Required {
    let mut required = [[0.0; MAX_AIRCRAFT]; MAX_AIRCRAFT];
    for (l, leader) in members.iter().enumerate() {
        for (f, follower) in members.iter().enumerate() {
            if let PairWake::Minimum(metres) = pair_wake(&leader.ty, &follower.ty) {
                if let Some(cell) = required.get_mut(l).and_then(|row| row.get_mut(f)) {
                    *cell = metres;
                }
            }
        }
    }
    required
}

/// The point ahead of `follower` along the final at
/// `required_m`, at the follower's own lateral offset, as a position in 1e-7 degrees.
fn far_end(fin: &FinalGeometry, follower: &Member, required_m: f64) -> Option<(i32, i32)> {
    let ahead = follower.distance_m - required_m;
    let local = Local {
        east_m: -ahead * fin.sin + follower.lateral_m * fin.cos,
        north_m: -ahead * fin.cos - follower.lateral_m * fin.sin,
    };
    let geo = to_geo(&fin.plane, local)?;
    Some((to_e7(geo.lat_deg)?, to_e7(geo.lon_deg)?))
}

/// What a frame is evaluated from.
#[derive(Clone, Copy)]
struct Inputs<'a> {
    tracks: &'a [ObservedTrack],
    flags: &'a [u16],
    /// The ground state of each track, in its order (empty: none known).
    ground: &'a [u8],
    /// The type of each flight live at the centre, sorted by address.
    types: &'a [(u32, [u8; 4])],
}

/// The leader a follower is held to: the aircraft ahead with the largest shortfall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Binding {
    /// The leader's position in the members.
    pub(crate) leader: usize,
    pub(crate) gap_m: f64,
    pub(crate) required_m: f64,
    /// Whether the leader is the aircraft next ahead.
    pub(crate) adjacent: bool,
    /// The gap predicted at the leader's crossing of the threshold, when it is predicted.
    pub(crate) predicted_m: Option<f64>,
}

/// Why a pair is refused by the gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gated {
    Lateral,
    Vertical,
}

/// Whether the follower is outside the gate of the leader's flight path (OA-DSP-172): lateral
/// offsets more than [`LATERAL_GATE_M`] apart, or the follower [`VERTICAL_GATE_FT`] (a category E
/// leader, [`VERTICAL_GATE_E_FT`]) or more below the leader's altitude. A pair paired on the last
/// scan (`was_paired`) is refused only past the gate by [`GATE_HOLD_LATERAL_M`] or
/// [`GATE_HOLD_VERTICAL_FT`]. The lateral reason comes first.
pub(crate) fn gate(leader: &Member, follower: &Member, was_paired: bool) -> Option<Gated> {
    let (hold_m, hold_ft) = if was_paired {
        (GATE_HOLD_LATERAL_M, GATE_HOLD_VERTICAL_FT)
    } else {
        (0.0, 0)
    };
    if (follower.lateral_m - leader.lateral_m).abs() > LATERAL_GATE_M + hold_m {
        return Some(Gated::Lateral);
    }
    let limit = match category_of(&leader.ty) {
        Ok(Category::E) => VERTICAL_GATE_E_FT,
        _ => VERTICAL_GATE_FT,
    } + hold_ft;
    if i64::from(leader.altitude_ft) - i64::from(follower.altitude_ft) >= i64::from(limit) {
        return Some(Gated::Vertical);
    }
    None
}

/// What the gap at the leader's crossing of the threshold is, or why it is not predicted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Prediction {
    /// The predicted gap, metres.
    Gap(f64),
    NoVelocity,
    LeaderSlow,
    OverHorizon,
}

/// The gap at the moment the leader crosses the threshold (JO 7110.65BB 5-5-4h), from both
/// aircraft's speeds along the final, held constant (OA-DSP-171). A leader at the threshold has
/// crossed: the gap is the gap now. Otherwise the crossing is `leader_m / leader_mps` seconds away
/// and the follower, at its speed (taken as zero when it is moving away), is that much nearer.
/// Not predicted when either has no velocity, when the leader is under [`MIN_LEADER_SPEED_MPS`]
/// (or moving away), or when the crossing is more than [`PREDICTION_HORIZON_S`] seconds away.
pub(crate) fn predicted_gap(
    leader_m: f64,
    leader_mps: Option<f64>,
    follower_m: f64,
    follower_mps: Option<f64>,
) -> Prediction {
    if leader_m <= 0.0 {
        return Prediction::Gap(follower_m - leader_m);
    }
    let (Some(vl), Some(vf)) = (leader_mps, follower_mps) else {
        return Prediction::NoVelocity;
    };
    if vl < MIN_LEADER_SPEED_MPS {
        return Prediction::LeaderSlow;
    }
    if leader_m > PREDICTION_HORIZON_S * vl {
        return Prediction::OverHorizon;
    }
    Prediction::Gap(follower_m - vf.max(0.0) * (leader_m / vl))
}

/// The state of a pair and what it is on: [`cue_state_held`] from the gap now, raised to an alert
/// when the predicted gap is under the required distance (entered), or while it is under the
/// required distance plus [`RELEASE_M`] with an alert held (OA-DSP-171). The state from the gap
/// now is never lowered by the prediction.
pub fn cue_state_predicted(
    held: CueState,
    held_basis: Basis,
    gap_m: f64,
    predicted_m: Option<f64>,
    required_m: f64,
    margin_m: f64,
) -> (CueState, Basis) {
    let now = cue_state_held(held, gap_m, required_m, margin_m);
    // Only an alert that entered or was last raised on the prediction is held on it.
    let kept_on_prediction = held == CueState::Alert && held_basis == Basis::Predicted;
    if now == CueState::Alert {
        return (now, Basis::Now);
    }
    let raised = predicted_m
        .is_some_and(|p| p < required_m || (kept_on_prediction && p < required_m + RELEASE_M));
    if raised {
        (CueState::Alert, Basis::Predicted)
    } else {
        (now, Basis::Now)
    }
}

/// What `binding_leader` reads: the members of a final, the required distance of each ordered
/// pair, the positions of the aircraft ahead of `follower` from nearest the threshold to nearest
/// the follower, whether the pair with the nearest can be checked, the address of the leader the
/// follower was held to on the last scan and the caution margin.
#[derive(Clone, Copy)]
pub(crate) struct Ahead<'a> {
    pub(crate) members: &'a [Member],
    pub(crate) required: &'a Required,
    pub(crate) order: &'a [usize],
    pub(crate) follower: usize,
    pub(crate) adjacent_ok: bool,
    pub(crate) held: Option<u32>,
    pub(crate) margin_m: f64,
    /// The final, and the pairs that passed the gate on the last scan (OA-DSP-172).
    pub(crate) final_index: u8,
    pub(crate) paired: &'a [PairKey],
}

/// How severe a pair is on its own, from nothing to an alert.
fn severity(state: CueState) -> u8 {
    match state {
        CueState::Normal => 0,
        CueState::Caution => 1,
        CueState::Alert => 2,
    }
}

/// The binding leader of a follower among the aircraft ahead of it (OA-DSP-156, OA-DSP-170). An
/// aircraft ahead is a candidate when the pair can be checked (the adjacent one only when
/// `adjacent_ok`), the follower is inside the leader's gate ([`gate`]; a pair refused is counted in
/// `tally`) and its minimum is a distance the check takes; one whose minimum is not is left
/// out and counted in `trail`, by the library's own reason. A predicted gap under the minimum (OA-DSP-171)
/// makes a candidate an alert and its shortfall the greater of the two; a crossing not predicted is
/// counted in `tally`. The most severe candidate binds (alert
/// over caution over normal, each as [`cue_state`] gives it from the pair alone), and among
/// candidates of that severity the largest shortfall, the minimum less the gap, the nearer leader
/// on a tie and then the lower address. The leader the follower was held to on the last scan stays
/// binding only while it is as severe as the most severe candidate and no other candidate's
/// shortfall is [`RELEASE_M`] or more past its own. `None` when no aircraft ahead is a candidate.
pub(crate) fn binding_leader(
    a: &Ahead<'_>,
    trail: &mut in_trail::RefusalCounts,
    tally: &mut Tally,
    now: &mut Vec<PairKey>,
) -> Option<Binding> {
    let f = a.members.get(a.follower)?;
    // The binding candidate, its shortfall and its severity; and the held leader's.
    let mut best: Option<(Binding, f64, u8)> = None;
    let mut kept: Option<(Binding, f64, u8)> = None;
    for (place, &index) in a.order.iter().rev().enumerate() {
        let adjacent = place == 0;
        let l = a.members.get(index)?;
        if (adjacent && !a.adjacent_ok) || (!adjacent && wake_of(l, f).is_err()) {
            continue;
        }
        let key = PairKey {
            final_index: a.final_index,
            follower: f.address,
            leader: l.address,
        };
        // A pair paired on the last scan stays paired a little past the gate (OA-DSP-172).
        let was = gate(l, f, false).is_some() && a.paired.contains(&key);
        match gate(l, f, was) {
            Some(Gated::Lateral) => {
                tally.gated_lateral = tally.gated_lateral.saturating_add(1);
                continue;
            }
            Some(Gated::Vertical) => {
                tally.gated_vertical = tally.gated_vertical.saturating_add(1);
                continue;
            }
            None => {
                // Within the reserve, so that a frame allocates nothing; a pair with no room is
                // gated afresh on the next scan.
                if now.len() < now.capacity() {
                    now.push(key);
                }
            }
        }
        let required_m = a
            .required
            .get(index)
            .and_then(|row| row.get(a.follower))
            .copied()
            .unwrap_or(f64::NAN);
        if !(0.0..=in_trail::MAX_REQUIRED_M).contains(&required_m) {
            let why = if required_m.is_finite() {
                in_trail::Refusal::RequiredOutOfRange
            } else {
                in_trail::Refusal::RequiredNotFinite
            };
            if let Some(slot) = trail.refused.get_mut(in_trail::refusal_index(why)) {
                *slot = slot.saturating_add(1);
            }
            continue;
        }
        let gap_m = f.distance_m - l.distance_m;
        let predicted_m = match predicted_gap(l.distance_m, l.speed_mps, f.distance_m, f.speed_mps)
        {
            Prediction::Gap(g) => Some(g),
            Prediction::NoVelocity => {
                tally.no_velocity = tally.no_velocity.saturating_add(1);
                None
            }
            Prediction::LeaderSlow => {
                tally.slow_leader = tally.slow_leader.saturating_add(1);
                None
            }
            Prediction::OverHorizon => {
                tally.over_horizon = tally.over_horizon.saturating_add(1);
                None
            }
        };
        // The prediction only adds: the shortfall and the severity are those of the gap now, raised
        // by the predicted gap when that is the shorter.
        let mut shortfall = required_m - gap_m;
        let mut rank = severity(cue_state(gap_m, required_m, a.margin_m));
        if let Some(p) = predicted_m.filter(|p| *p < required_m) {
            rank = rank.max(severity(CueState::Alert));
            shortfall = shortfall.max(required_m - p);
        }
        let this = Binding {
            leader: index,
            gap_m,
            required_m,
            adjacent,
            predicted_m,
        };
        if kept.is_none() && a.held == Some(l.address) {
            kept = Some((this, shortfall, rank));
        }
        let takes = best.is_none_or(|(b, short, held_rank)| {
            let at = a.members.get(b.leader);
            rank > held_rank
                || (rank == held_rank
                    && (shortfall > short
                        || (shortfall == short
                            && at.is_some_and(|h| {
                                h.distance_m == l.distance_m && l.address < h.address
                            }))))
        });
        if takes {
            best = Some((this, shortfall, rank));
        }
    }
    match (best, kept) {
        (Some((b, short, rank)), Some((k, held_short, held_rank)))
            if b.leader != k.leader && held_rank >= rank && short < held_short + RELEASE_M =>
        {
            Some(k)
        }
        (b, _) => b.map(|(b, _, _)| b),
    }
}

fn evaluate_final(
    index: usize,
    fin: &FinalGeometry,
    margin_m: f64,
    inputs: Inputs<'_>,
    held: &[HeldPair],
    paired: &mut Paired,
    frame: &mut WakeFrame,
) {
    let (members, n, extra) = members_of(fin, inputs, frame);
    let pairs = |aircraft: usize| u32::try_from(aircraft.saturating_sub(1)).unwrap_or(u32::MAX);
    if extra > 0 {
        // Leaving an aircraft out would compare another with the wrong leader.
        frame.count(NotChecked::OverCapacity, pairs(n + extra));
        return;
    }
    // One aircraft, or none, has nothing ahead of it to be compared with.
    let Some(members) = members.get(..n).filter(|m| m.len() >= 2) else {
        return;
    };
    let mut aircraft = [Aircraft {
        key: 0,
        distance_m: 0.0,
        speed_mps: 0.0,
    }; MAX_AIRCRAFT];
    for (slot, m) in aircraft.iter_mut().zip(members) {
        *slot = Aircraft {
            key: m.address,
            distance_m: m.distance_m,
            // The cue has no look-ahead: the gap now against the requirement now.
            speed_mps: 0.0,
        };
    }
    let Some(aircraft) = aircraft.get(..members.len()) else {
        return;
    };
    let required = required_matrix(members);
    let Some(report) = in_trail::assess_counted(aircraft, &required, 0.0, &mut frame.trail) else {
        return;
    };
    // The members from nearest the threshold: the rows are in that order, each row's leader the
    // aircraft before its follower.
    let mut order = [0usize; MAX_AIRCRAFT];
    for (rank, row) in report.rows().iter().enumerate() {
        if let (0, Some(slot)) = (rank, order.get_mut(0)) {
            *slot = row.leader;
        }
        if let Some(slot) = order.get_mut(rank + 1) {
            *slot = row.follower;
        }
    }
    for (rank, row) in report.rows().iter().enumerate() {
        let (Some(adjacent), Some(follower)) = (members.get(row.leader), members.get(row.follower))
        else {
            continue;
        };
        // The adjacent pair is the one counted when it cannot be checked, once under one reason;
        // an aircraft ahead of it that can be checked still binds.
        let adjacent_ok = match wake_of(adjacent, follower) {
            Ok(()) => true,
            Err(why) => {
                frame.count(why, 1);
                false
            }
        };
        let before = u8::try_from(index)
            .ok()
            .and_then(|final_index| held_leader(held, final_index, follower.address));
        let Some(bound) = order.get(..=rank).and_then(|ahead| {
            let search = Ahead {
                members,
                required: &required,
                order: ahead,
                follower: row.follower,
                adjacent_ok,
                held: before,
                margin_m,
                final_index: u8::try_from(index).unwrap_or(u8::MAX),
                paired: &paired.last,
            };
            binding_leader(&search, &mut frame.trail, &mut frame.tally, &mut paired.now)
        }) else {
            continue;
        };
        let Some(leader) = members.get(bound.leader) else {
            continue;
        };
        let Some((to_lat_e7, to_lon_e7)) = far_end(fin, follower, bound.required_m) else {
            frame.count(NotChecked::NotPlaced, 1);
            continue;
        };
        let (Ok(final_index), true) = (u8::try_from(index), frame.has_room()) else {
            frame.count(NotChecked::OverCapacity, 1);
            continue;
        };
        if !bound.adjacent {
            frame.non_adjacent = frame.non_adjacent.saturating_add(1);
        }
        let (before, held_basis) = held_state(held, final_index, follower.address, leader.address);
        let (state, basis) = cue_state_predicted(
            before,
            held_basis,
            bound.gap_m,
            bound.predicted_m,
            bound.required_m,
            margin_m,
        );
        frame.cues.push(WakeCue {
            final_index,
            follower: follower.address,
            leader: leader.address,
            state,
            basis,
            gap_m: bound.gap_m,
            basis_gap_m: match (basis, bound.predicted_m) {
                (Basis::Predicted, Some(p)) => p,
                _ => bound.gap_m,
            },
            required_m: bound.required_m,
            from_lat_e7: follower.lat_e7,
            from_lon_e7: follower.lon_e7,
            to_lat_e7,
            to_lon_e7,
        });
    }
}

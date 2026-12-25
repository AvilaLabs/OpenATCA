//! The work of a frame, each piece labelled safety or non-safety in one list, and what the engine
//! sheds of the non-safety work when the host loses mains power or its frames run late (row w5-13,
//! OA-REG-117 to OA-REG-124, `docs/design/POWER_SHED.md`). Class: engine, pure (RULESET B4, B6): it
//! reads no clock and no power state; the shell tells it by log records.
//!
//! - [`FrameWork`] is the list: one entry for each piece of work the frame and the shell around it
//!   do. A piece is [`WorkClass::Safety`] (never shed, never slowed by shedding) or
//!   [`WorkClass::NonSafety`], and a non-safety piece has a shed rank. A piece that is in neither
//!   list is safety until it is put on one.
//! - Each piece runs only after [`FrameWorkState::admit`] has been asked about it. A safety piece is
//!   always admitted. A non-safety piece is skipped while the host is on battery (every one of them) or
//!   while late frames shed its rank, and the skip is counted.
//! - The state is changed only by the log: [`FrameWorkState::set_power`] by a `Power` record,
//!   [`FrameWorkState::set_late`] by the late-frame `HostNotice`, and [`FrameWorkState::begin_frame`]
//!   once per frame. A replay of the log therefore skips the same pieces in the same frames.

use oa_field_codec::{CodecError, Dec, Enc};

/// Whether a piece of the frame's work may be shed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkClass {
    /// Never shed: it is the picture, an alert or a record the controller or the audit relies on.
    Safety,
    /// Shed first when the host cannot afford it; the picture and every alert are unchanged by it.
    NonSafety,
}

/// The ranks of the non-safety work, first shed first.
pub const SHED_RANKS: usize = 4;

/// The short name of each rank, as the status says it (MSG-743 to MSG-746).
pub const RANK_NAMES: [&str; SHED_RANKS] = ["STATS", "ADSB", "QUAR", "PROBE"];

/// The names with a node configured (row w5-13, part 2): the rank of the node's comparison lane and
/// its link to its peers (OA-NOD-048) goes first, and the pieces' ranks are one later. It has no
/// piece in the list, since it runs outside the frame. A session with no node keeps the four ranks
/// above and says nothing of this one.
pub const RANK_NAMES_WITH_NODE: [&str; SHED_RANKS + 1] = ["NODE", "STATS", "ADSB", "QUAR", "PROBE"];

/// One piece of work of a frame (or of the shell, round it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum FrameWork {
    // Safety.
    /// A source's excess over its share of the cutoff is refused and counted (OA-TRK-451).
    SourceShares,
    /// The refusals before anything is changed, and the set-aside of what is refused.
    Refusals,
    /// The cutoff's events applied to the flight, route and surveillance state.
    ApplyEvents,
    /// The cutoff's closing: notices, holds, sectors, point-outs, coasts, the plan join.
    FrameSetup,
    /// The feed and host notice statuses.
    FeedStatuses,
    /// Tracking, and the decision that it failed (OA-DSP-146).
    Tracking,
    /// The 3 NM separation mode's verdicts on the tracks.
    SeparationClassify,
    /// The conflict alert.
    ConflictAlert,
    /// The minimum safe altitude warning.
    Msaw,
    /// The area proximity net. It is not provided in this engine (the status strip says so), so
    /// no work runs under it; the entry is here so the list is the brief's.
    AreaProximity,
    /// The approach path monitor of parallel finals.
    FinalMonitor,
    /// The converging runway display aid.
    Crda,
    /// The wake turbulence cue, which helps the controller apply a separation.
    WakeCue,
    /// The mode C intruder alert: not on the brief's list, so safety until it is put on one.
    ModeCIntruder,
    /// The altitude and route deviation marks.
    AlertMarks,
    /// The emergency code alerts.
    Emergencies,
    /// The aural alert events.
    AuralAlerts,
    /// The flight rows and their trajectories: not on the brief's list, safety by default.
    FlightRows,
    /// The controller views: not on the brief's list, safety by default.
    ControllerViews,
    /// The flight-data views and estimates: not on the brief's list, safety by default.
    FlightData,
    /// The special use area clock and its expiry: not on the brief's list, safety by default.
    SuaStatus,
    /// The scope build and the controls redraw the display needs.
    ScopeBuild,
    /// The assembly and the publication of the frame.
    FrameAssembly,
    /// The input log and its durable commit.
    InputLog,
    /// The archive of the frames the record needs.
    FrameArchive,
    /// The range, centre and viewing profile commands of the console: a controller must be able to
    /// change the range and the centre on battery.
    LiveView,
    // Non-safety, in the order they are shed.
    /// The histograms of the reported vertical rate (rank 0).
    RateStats,
    /// The tracker counters published as columns of the recorded run (rank 0; offline).
    TrackCounts,
    /// The conflict alert onset ledger of a recorded hour (rank 0).
    CaOnset,
    /// The scale tools' measurement (rank 0; offline).
    ScaleMeasure,
    /// The first-report and identity measurement of a recorded hour (rank 0; offline).
    IdentityMeasure,
    /// The description of the ADS-B position check the frame carries (rank 1).
    AdsbCheck,
    /// The description of the inputs set aside, in the frame (rank 2).
    QuarantineRecords,
    /// The conflict probe: a planning tool, not a net (rank 3).
    ConflictProbe,
    // Safety, put after the list so no piece's bit moves. A controller sees them, so they are
    // never shed; they run after the frame's tracking and alerts.
    /// The making of the weather layer (OA-WX-021).
    WeatherLayer,
    /// The drawing of it with the frame.
    WeatherDraw,
}

/// Every piece, in the order of the list.
pub const ALL: [FrameWork; WORK_COUNT] = [
    FrameWork::SourceShares,
    FrameWork::Refusals,
    FrameWork::ApplyEvents,
    FrameWork::FrameSetup,
    FrameWork::FeedStatuses,
    FrameWork::Tracking,
    FrameWork::SeparationClassify,
    FrameWork::ConflictAlert,
    FrameWork::Msaw,
    FrameWork::AreaProximity,
    FrameWork::FinalMonitor,
    FrameWork::Crda,
    FrameWork::WakeCue,
    FrameWork::ModeCIntruder,
    FrameWork::AlertMarks,
    FrameWork::Emergencies,
    FrameWork::AuralAlerts,
    FrameWork::FlightRows,
    FrameWork::ControllerViews,
    FrameWork::FlightData,
    FrameWork::SuaStatus,
    FrameWork::ScopeBuild,
    FrameWork::FrameAssembly,
    FrameWork::InputLog,
    FrameWork::FrameArchive,
    FrameWork::LiveView,
    FrameWork::RateStats,
    FrameWork::TrackCounts,
    FrameWork::CaOnset,
    FrameWork::ScaleMeasure,
    FrameWork::IdentityMeasure,
    FrameWork::AdsbCheck,
    FrameWork::QuarantineRecords,
    FrameWork::ConflictProbe,
    FrameWork::WeatherLayer,
    FrameWork::WeatherDraw,
];

/// The number of pieces.
pub const WORK_COUNT: usize = 36;

impl FrameWork {
    /// Whether the piece may be shed. The one place a class is decided.
    #[must_use]
    pub const fn class(self) -> WorkClass {
        match self {
            Self::RateStats
            | Self::TrackCounts
            | Self::CaOnset
            | Self::ScaleMeasure
            | Self::IdentityMeasure
            | Self::AdsbCheck
            | Self::QuarantineRecords
            | Self::ConflictProbe => WorkClass::NonSafety,
            Self::SourceShares
            | Self::Refusals
            | Self::ApplyEvents
            | Self::FrameSetup
            | Self::FeedStatuses
            | Self::Tracking
            | Self::SeparationClassify
            | Self::ConflictAlert
            | Self::Msaw
            | Self::AreaProximity
            | Self::FinalMonitor
            | Self::Crda
            | Self::WakeCue
            | Self::ModeCIntruder
            | Self::AlertMarks
            | Self::Emergencies
            | Self::AuralAlerts
            | Self::FlightRows
            | Self::ControllerViews
            | Self::FlightData
            | Self::SuaStatus
            | Self::ScopeBuild
            | Self::FrameAssembly
            | Self::InputLog
            | Self::FrameArchive
            | Self::LiveView
            | Self::WeatherLayer
            | Self::WeatherDraw => WorkClass::Safety,
        }
    }

    /// The rank a non-safety piece is shed at, 0 first; none for a safety piece.
    #[must_use]
    pub const fn rank(self) -> Option<u8> {
        match self {
            Self::RateStats
            | Self::TrackCounts
            | Self::CaOnset
            | Self::ScaleMeasure
            | Self::IdentityMeasure => Some(0),
            Self::AdsbCheck => Some(1),
            Self::QuarantineRecords => Some(2),
            Self::ConflictProbe => Some(3),
            _ => None,
        }
    }

    /// Whether the piece runs in the engine's frame loop and begins by asking the list; the
    /// others run only in the tools that measure a recorded run, or (the area proximity net) are
    /// not provided, or (the input log and the frame archive) run in the shell, which the test of
    /// OA-REG-077 forbids from lending the runtime to anything but the logged input function. The
    /// last two are safety and never shed, and are in the list for the class alone.
    #[must_use]
    pub const fn in_frame(self) -> bool {
        !matches!(
            self,
            Self::TrackCounts
                | Self::ScaleMeasure
                | Self::IdentityMeasure
                | Self::AreaProximity
                | Self::InputLog
                | Self::FrameArchive
        )
    }

    /// The place of the piece in [`ALL`], and its bit in a [`FrameShed`] set.
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// The bit of `work` in a set of pieces.
const fn bit(work: FrameWork) -> u64 {
    1u64 << work.index()
}

/// The room of the order a frame's pieces began in: each piece once.
const ORDER_ROOM: usize = WORK_COUNT;

/// What the engine was told of the host's power.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Power {
    pub on_mains: bool,
    /// Seconds of battery the host says are left, 0 when it does not say.
    pub runtime_left_s: u32,
}

/// Mains, with no figure.
pub const MAINS: Power = Power {
    on_mains: true,
    runtime_left_s: 0,
};

/// What a frame skipped, as published with it (a bit set of [`FrameWork::index`]) and the count
/// of frames each piece has been skipped in since the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameShed {
    pub skipped: u64,
    pub totals: [u64; WORK_COUNT],
}

impl FrameShed {
    /// Nothing skipped, nothing counted.
    pub const NONE: Self = Self {
        skipped: 0,
        totals: [0; WORK_COUNT],
    };

    /// Whether this frame skipped `work`.
    #[must_use]
    pub const fn was_skipped(&self, work: FrameWork) -> bool {
        self.skipped & bit(work) != 0
    }

    /// How many frames, up to this one, skipped `work`.
    #[must_use]
    pub fn total(&self, work: FrameWork) -> u64 {
        self.totals.get(work.index()).copied().unwrap_or(0)
    }
}

/// The shed state of a session.
// A7.2: cold struct, size guard waived; one per session, in the surveillance state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameWorkState {
    power: Power,
    late: bool,
    /// How many ranks late frames have shed.
    level: u8,
    skipped_frame: u64,
    /// The pieces that have begun in the frame, so each is in the order once.
    begun_frame: u64,
    totals: [u64; WORK_COUNT],
    ran_total: [u64; WORK_COUNT],
    order: [u8; ORDER_ROOM],
    order_len: usize,
    /// A node is configured: the rank `NODE` is shed first and the pieces' ranks are one later.
    node: bool,
}

impl Default for FrameWorkState {
    fn default() -> Self {
        Self {
            power: MAINS,
            late: false,
            level: 0,
            skipped_frame: 0,
            begun_frame: 0,
            totals: [0; WORK_COUNT],
            ran_total: [0; WORK_COUNT],
            order: [0; ORDER_ROOM],
            order_len: 0,
            node: false,
        }
    }
}

impl FrameWorkState {
    /// Appends the shed state (a session's state).
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let FrameWorkState {
            power,
            late,
            level,
            skipped_frame,
            begun_frame,
            totals,
            ran_total,
            order,
            order_len,
            node,
        } = self;
        let Power {
            on_mains,
            runtime_left_s,
        } = power;
        enc.bool(*on_mains);
        enc.u32(*runtime_left_s);
        enc.bool(*late);
        enc.u8(*level);
        enc.u64(*skipped_frame);
        enc.u64(*begun_frame);
        for count in totals.iter().chain(ran_total) {
            enc.u64(*count);
        }
        enc.raw(order);
        enc.usize(*order_len);
        enc.bool(*node);
    }

    /// Reads what [`FrameWorkState::encode`] wrote.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.power = Power {
            on_mains: dec.bool()?,
            runtime_left_s: dec.u32()?,
        };
        self.late = dec.bool()?;
        self.level = dec.u8()?;
        self.skipped_frame = dec.u64()?;
        self.begun_frame = dec.u64()?;
        self.totals = dec.u64s()?;
        self.ran_total = dec.u64s()?;
        self.order = dec.arr()?;
        self.order_len = dec.len(ORDER_ROOM, "work.order")?;
        self.node = dec.bool()?;
        Ok(())
    }

    /// Takes the host's power from the log.
    pub fn set_power(&mut self, power: Power) {
        self.power = power;
    }

    /// Takes the late-frame notice from the log: it stands, or it is cleared.
    pub fn set_late(&mut self, standing: bool) {
        self.late = standing;
    }

    /// Says whether the host runs a node (OA-REG-131). It changes the ranks the status names and
    /// the frames that shed, and no frame of a session that never says so.
    pub fn set_node(&mut self, configured: bool) {
        self.node = configured;
    }

    /// Whether a node is configured.
    #[must_use]
    pub const fn node(&self) -> bool {
        self.node
    }

    /// The ranks there are: the pieces', and the node's when one is configured.
    #[must_use]
    pub const fn ranks(&self) -> usize {
        SHED_RANKS + self.node as usize
    }

    /// The power the log last gave.
    #[must_use]
    pub const fn power(&self) -> Power {
        self.power
    }

    /// How many ranks late frames shed now.
    #[must_use]
    pub const fn late_level(&self) -> u8 {
        self.level
    }

    /// Starts a frame. A late frame sheds one more rank, to all of them, and a frame after the
    /// notice is cleared (three on-time frames in a row, `LATE_CLEAR_FRAMES`) restores one rank.
    pub fn begin_frame(&mut self) {
        if self.late {
            self.level = self
                .level
                .saturating_add(1)
                .min(u8::try_from(self.ranks()).unwrap_or(u8::MAX));
        } else {
            self.level = self.level.saturating_sub(1);
        }
        self.skipped_frame = 0;
        self.begun_frame = 0;
        self.order_len = 0;
    }

    /// Whether the rank of the pieces `rank` (as [`FrameWork::rank`] gives it) is shed now: every
    /// rank on battery, the first `level` ranks for late frames, of which the node's is the first
    /// when one is configured.
    #[must_use]
    pub fn rank_shed(&self, rank: u8) -> bool {
        !self.power.on_mains || rank.saturating_add(u8::from(self.node)) < self.level
    }

    /// Whether the node's rank is shed now: on battery, or from the first late frame. False with no
    /// node configured. The shell tells its node (`oa-node-check`, `Event::Power` and
    /// `Event::LateFrame`) from this and from [`Self::power`] (OA-REG-132).
    #[must_use]
    pub fn node_shed(&self) -> bool {
        self.node && (!self.power.on_mains || self.level > 0)
    }

    /// Whether `work` is skipped now. A safety piece never is.
    #[must_use]
    pub fn skips(&self, work: FrameWork) -> bool {
        work.rank().is_some_and(|rank| self.rank_shed(rank))
    }

    /// The one question each piece asks before it runs: whether to run. A skip is recorded in the
    /// frame and counted; a piece that runs is counted and its place in the frame is kept.
    pub fn admit(&mut self, work: FrameWork) -> bool {
        if self.skips(work) {
            self.skipped_frame |= bit(work);
            if let Some(total) = self.totals.get_mut(work.index()) {
                *total = total.saturating_add(1);
            }
            return false;
        }
        if let Some(total) = self.ran_total.get_mut(work.index()) {
            *total = total.saturating_add(1);
        }
        if self.begun_frame & bit(work) == 0 {
            self.begun_frame |= bit(work);
            if let Some(slot) = self.order.get_mut(self.order_len) {
                *slot = u8::try_from(work.index()).unwrap_or(u8::MAX);
                self.order_len += 1;
            }
        }
        true
    }

    /// What the frame just made skipped, and the counts so far.
    #[must_use]
    pub fn frame_record(&self) -> FrameShed {
        FrameShed {
            skipped: self.skipped_frame,
            totals: self.totals,
        }
    }

    /// How many times `work` has run, over all frames.
    #[must_use]
    pub fn ran(&self, work: FrameWork) -> u64 {
        self.ran_total.get(work.index()).copied().unwrap_or(0)
    }

    /// The pieces that began in the frame, in order, for the tests.
    #[must_use]
    pub fn frame_order(&self) -> Vec<FrameWork> {
        self.order
            .iter()
            .take(self.order_len)
            .filter_map(|&at| ALL.get(usize::from(at)).copied())
            .collect()
    }

    /// The non-safety pieces that began before the last safety piece of the frame, with the
    /// reason each is not after them (the same list as `docs/design/POWER_SHED.md`).
    #[must_use]
    pub fn early_non_safety(&self) -> Vec<FrameWork> {
        let order = self.frame_order();
        let last_safety = order
            .iter()
            .rposition(|work| work.class() == WorkClass::Safety);
        let mut early: Vec<FrameWork> = order
            .iter()
            .take(last_safety.map_or(0, |at| at + 1))
            .copied()
            .filter(|work| work.class() == WorkClass::NonSafety)
            .collect();
        early.dedup();
        early
    }

    /// The names of the ranks shed now, in rank order, as the status says them.
    #[must_use]
    pub fn shed_names(&self) -> String {
        let mut text = String::new();
        if self.node_shed() {
            text.push_str(RANK_NAMES_WITH_NODE.first().copied().unwrap_or_default());
        }
        for (rank, name) in RANK_NAMES.iter().enumerate() {
            if u8::try_from(rank).is_ok_and(|rank| self.rank_shed(rank)) {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(name);
            }
        }
        text
    }

    /// The status of kind 25 now, if any: its subject and its words (MSG-743 to MSG-746).
    #[must_use]
    pub fn status(&self) -> Option<(u8, String)> {
        if !self.power.on_mains {
            let names = self.shed_names();
            let left = self.power.runtime_left_s;
            let text = match left {
                0 => format!("{ON_BATTERY_UNKNOWN}{names}"),
                1..=59 => format!("{ON_BATTERY_UNDER}{names}"),
                _ => format!("ON BATTERY {}{ON_BATTERY_MIN}{names}", left / 60),
            };
            return Some((SUBJECT_BATTERY, text));
        }
        // Late frames shed the first ranks silently (the skip is in the frame's record and its
        // counts); the controller is told only when a piece the controller can see, the probe, goes.
        if usize::from(self.level) > LATE_VISIBLE_RANK + usize::from(self.node) {
            let names = RANK_NAMES
                .get(LATE_VISIBLE_RANK..)
                .unwrap_or_default()
                .join(" ");
            return Some((SUBJECT_LATE, format!("{SHED_LATE}{names}")));
        }
        None
    }

    /// Whether any non-safety piece is shed now.
    #[must_use]
    pub fn shedding(&self) -> bool {
        !self.power.on_mains || self.level > 0
    }
}

/// The rank of the first piece a controller can see go: the conflict probe's alerts. Late frames say
/// they are shedding only from this rank.
pub const LATE_VISIBLE_RANK: usize = 3;

/// `StatusRecord::subject` of the battery status of kind 25.
pub const SUBJECT_BATTERY: u8 = 0;
/// The shed of late frames.
pub const SUBJECT_LATE: u8 = 1;

/// The ends of the four texts, in `docs/operations/messages.toml` as MSG-743 to MSG-746; the words
/// before the number are in the template of each row.
const ON_BATTERY_MIN: &str = " MIN, SHED: ";
const ON_BATTERY_UNKNOWN: &str = "ON BATTERY, RUNTIME UNKNOWN, SHED: ";
const SHED_LATE: &str = "SHED: ";
const ON_BATTERY_UNDER: &str = "ON BATTERY, UNDER 1 MIN, SHED: ";

/// The late notice's value as a notice that stands.
#[must_use]
pub const fn late_standing(value: i64) -> bool {
    value > 0
}

#[cfg(test)]
#[path = "frame_work_tests.rs"]
mod tests;

//! The join of flight plans to tracks by aircraft address and by assigned beacon code
//! (OA-FLT-083). Shell, no clock and no random choice: the join of a frame is a function of the
//! plans the flight table holds, the tracks and the code each reports at the frame, and the
//! previous frame's code joins (which only the ended-join counts read).
//!
//! A plan is live in the facility when its plan view of the runtime's centre is proposed, active
//! or departed. A track reports a code it holds, given within [`CODE_AGE_NS`] of the frame, and
//! not in doubt between two sources. Both lists are reserved once; a frame sorts them in place and
//! allocates nothing (OA-REG-081).
//!
//! The question the conflict alert asks, "does this track have a joined plan", is
//! [`PlanJoin::joined`]. Whether a code join may also draw the plan and enable route and level
//! conformance is the position check of [`crate::plan_confirm`] (OA-FLT-084).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use oa_flight::{Claimants, Flight};

use crate::flight::Silence;
use crate::flight::{
    live_plans_into, FlightDriver, FlightViewResult, FlightViewStatus, SharedFlightView,
};

/// How old the last report of a track's code may be, at a frame, for it to count as what the
/// aircraft reports now: three scans of 12 s, the age a code may have to count in the radar
/// fusion's decisions.
pub const CODE_AGE_NS: i64 = oa_track::fusion_params::ADOPT_CODE_AGE_NS;

/// How much feed time a plan under way may be quiet and still count beside one heard since
/// (OA-FLT-092). The longest silence measured in a plan a center was controlling is 1,130 s.
pub const PLAN_QUIET_MS: i64 = 20 * 60 * 1000;

/// The place of no plan.
pub const NO_SLOT: u32 = u32::MAX;

/// The most wrong joins the tally lists with their reasons.
pub const LIST_MAX: usize = 20;

/// Two cutoffs further apart than this end one span and begin the next.
const SPAN_GAP_NS: i64 = 2_500_000_000;

/// The cutoffs at which each plan (GUFI) stood on each track (key), as spans of run time: what a
/// run's record says of which aircraft carried which flight's data (row w5-03).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spans(pub BTreeMap<(u128, u32), Vec<(i64, i64)>>);

impl Spans {
    /// Notes that the plan stood on the track at the cutoff `now_ns`.
    pub fn add(&mut self, gufi: u128, key: u32, now_ns: i64) {
        let spans = self.0.entry((gufi, key)).or_default();
        match spans.last_mut() {
            Some(last) if now_ns - last.1 <= SPAN_GAP_NS => last.1 = now_ns,
            _ => spans.push((now_ns, now_ns)),
        }
    }
}

/// What a track says of its Mode 3/A code at a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeState {
    /// The track holds no code.
    None,
    /// A code given within [`CODE_AGE_NS`] of the frame, with no disagreement between sources.
    Current,
    /// A code, last given longer ago than [`CODE_AGE_NS`] (or at a time after the frame).
    Stale,
    /// Two sources gave codes at odds at one time: no code is held as known.
    Conflict,
}

/// One live track, the Mode 3/A code it holds and the callsign it says. 16 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackCode {
    pub key: u32,
    /// The held code as a number (octal 1200 is 0o1200); 0 with [`CodeState::None`].
    pub code: u16,
    pub state: CodeState,
    /// All zero for none.
    pub callsign: [u8; 8],
}

/// One live plan of the facility. 24 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LivePlan {
    /// The plan's place in the flight table.
    pub slot: u32,
    /// The ICAO address the plan states; 0 when none, or anonymous (above 24 bits).
    pub address: u32,
    /// The assigned beacon code; 0 when none.
    pub code: u16,
    /// The code it replaced, while that still counts (OA-FLT-095); else 0.
    pub code_before: u16,
    pub callsign: [u8; 8],
    /// Active or departed in the facility; a plan not under way is proposed.
    pub underway: bool,
    /// Whether it was heard within [`PLAN_QUIET_MS`], or counts all the same (OA-FLT-092).
    pub silence: Silence,
}

/// What one track is joined to. 12 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackJoin {
    pub key: u32,
    /// The plan the track's address names (OA-FLT-090), or [`NO_SLOT`].
    pub by_address: u32,
    /// The plan the track's code joins it to, or [`NO_SLOT`].
    pub by_code: u32,
    /// How many live plans state the address, in any live state.
    pub address_claims: u8,
}

impl TrackJoin {
    /// Whether several plans state the address and none of them is the one it names.
    pub fn open(&self) -> bool {
        self.address_claims > 1 && self.by_address == NO_SLOT
    }
}

/// The plan the track's address names among those that state it (OA-FLT-090): the one under way,
/// whatever is proposed beside it; with none under way the only one, when the track reports now the
/// discrete code that plan was assigned.
fn address_plan(plans: &[LivePlan], track: &TrackCode) -> u32 {
    let heard = plans
        .iter()
        .any(|plan| plan.underway && plan.silence == Silence::Heard);
    let mut under = plans
        .iter()
        .filter(|plan| plan.underway && !(heard && plan.silence == Silence::Quiet));
    match (under.next(), under.next(), plans) {
        (Some(plan), None, _) => plan.slot,
        (None, _, [only])
            if track.state == CodeState::Current
                && track.code == only.code
                && oa_flight::code_is_discrete(only.code) =>
        {
            only.slot
        }
        _ => NO_SLOT,
    }
}

/// Whether the track at the plan's address is another flight's aircraft (OA-FLT-095): it says
/// another flight's callsign and reports a discrete code the plan has not lately had. One alone is
/// not enough: a name is set wrong and a code set late.
fn another_flight(track: &TrackCode, plan: &LivePlan) -> bool {
    plan.code != 0
        && matches!(track.state, CodeState::Current | CodeState::Stale)
        && oa_flight::code_is_discrete(track.code)
        && track.code != plan.code
        && track.code != plan.code_before
        && crate::callsign::other_flight(&plan.callsign, &track.callsign)
}

/// Whether the facility holds the flight under way: its plan view is active or departed.
pub(crate) fn underway(flight: &Flight, centre: &[u8; 4]) -> bool {
    oa_flight::view_of(flight, centre)
        .is_some_and(|view| matches!(view.state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED))
}

/// How many of the claimants of an address decide which plan it names, `claimed` keeping them:
/// those under way when any is, as a proposed plan beside them does not count (OA-FLT-090), else
/// as [`Claimants::deciding`] says. Of those under way, a quiet one does not count beside one heard
/// since (OA-FLT-092).
pub(crate) fn deciding_claimants(
    claimed: &mut Vec<Flight>,
    found: Claimants,
    centre: &[u8; 4],
    driver: &FlightDriver,
) -> usize {
    let underway = |f: &Flight| underway(f, &driver.source_of(f.key.gufi, *centre));
    if !claimed.iter().any(underway) {
        return found.deciding();
    }
    claimed.retain(underway);
    let of = |f: &Flight| driver.silence(f, *centre);
    if claimed.iter().any(|f| of(f) == Silence::Heard) {
        claimed.retain(|f| of(f) != Silence::Quiet);
    }
    claimed.len()
}

/// A join made by code: kept between frames so that its end can be counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeJoin {
    pub key: u32,
    pub slot: u32,
    pub code: u16,
    /// Whether the plan's own address names this same track (the code and the address agree).
    pub agrees: bool,
    pub gufi: u128,
}

/// What became of a flying plan that states a track's address: drawn on it, or the first
/// condition of the drawing that failed.
pub const STATED_KINDS: [&str; 7] = [
    "stated-drawn",
    "stated-no-name",
    "stated-other-name",
    "stated-old-message",
    "stated-key-shared",
    "stated-several-plans",
    "stated-other",
];

/// What a flight under way has of its block on the scope, as the frame made it: the full block
/// with its data, a block without them, or none. `own-` are the flights the session's center
/// owns or is offered, `rest-` the others.
pub const BLOCK_KINDS: [&str; 6] = [
    "own-full",
    "own-limited",
    "own-none",
    "rest-full",
    "rest-limited",
    "rest-none",
];

/// What one frame found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JoinFrame {
    pub plans_live: u32,
    pub plans_with_code: u32,
    pub tracks: u32,
    pub tracks_with_code: u32,
    /// Tracks joined to a plan by the address.
    pub by_address: u32,
    /// Tracks joined to a plan by the code.
    pub by_code: u32,
    /// Tracks whose address join and code join are the one plan.
    pub by_both: u32,
    /// Tracks with a joined plan by either (or an address several plans state).
    pub joined: u32,
    /// Codes two plans hold or two tracks report, with the other side present: they join nothing.
    pub ambiguous_codes: u32,
    /// Live plans holding a code that is not discrete.
    pub refused_plans: u32,
    /// Tracks reporting a non-discrete code that a live plan holds.
    pub refused_tracks: u32,
    /// Code joins a different address join (the track's or the plan's) refused.
    pub conflicts: u32,
    /// Plans stating both an address and a code.
    pub plans_with_both: u32,
    /// Of those, plans whose code alone picks the track the address picks.
    pub both_agree: u32,
    /// Of those, plans whose code alone picks another track than the address.
    pub both_disagree: u32,
    /// Of those, plans whose code alone picks a track but the address has none to compare.
    pub both_unverifiable: u32,
    /// Code joins that ended this frame, by cause.
    pub ended_plan_dropped: u32,
    pub ended_code_changed: u32,
    pub ended_stale: u32,
    pub ended_track_gone: u32,
    pub ended_other: u32,
}

/// A plan whose code alone picked another track than its address. A7.2: cold record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disagreement {
    pub gufi: u128,
    pub address: u32,
    pub code: u16,
    pub code_track: u32,
    pub reason: String,
}

/// What a run joined, distinct plans and codes over the run, and joins ended by cause. A7.2: cold
/// record, kept only when the run asks for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JoinTally {
    pub frames: u64,
    pub plans: BTreeSet<u128>,
    pub plans_with_code: BTreeSet<u128>,
    pub by_address: BTreeSet<u128>,
    pub by_code: BTreeSet<u128>,
    pub by_both: BTreeSet<u128>,
    pub ambiguous_codes: BTreeSet<u16>,
    pub refused_plans: BTreeSet<u128>,
    pub refused_codes: BTreeSet<u16>,
    pub conflicts: BTreeSet<(u128, u32)>,
    pub plans_with_both: BTreeSet<u128>,
    pub both_agree: BTreeSet<u128>,
    pub both_unverifiable: BTreeSet<u128>,
    pub both_disagree: BTreeSet<(u128, u32)>,
    /// The first [`LIST_MAX`] disagreements, in the order they first appeared.
    pub disagreements: Vec<Disagreement>,
    pub code_joins_made: u64,
    pub ended_plan_dropped: u64,
    pub ended_code_changed: u64,
    pub ended_stale: u64,
    pub ended_track_gone: u64,
    pub ended_other: u64,
    /// Where a plan was drawn (the corroborated plan of the frame) and where the interface gave
    /// it as joined: what a wrong aircraft is counted on (OA-FLT-083).
    pub drawn_spans: Spans,
    pub published_spans: Spans,
    /// Where the interface gave a plan as a code join the position check has not confirmed.
    pub unconfirmed_spans: Spans,
    /// The block of each flight under way, by [`BLOCK_KINDS`].
    pub block_spans: [Spans; BLOCK_KINDS.len()],
    /// Where a flying plan stated a track's address, by what became of it: see [`STATED_KINDS`].
    pub stated_spans: [Spans; STATED_KINDS.len()],
    /// Where the address join put each plan, and where its code alone picked (refused picks too).
    pub by_address_spans: Spans,
    pub pick_spans: Spans,
    /// What the position check made of the code joins (OA-FLT-084).
    pub confirm: crate::plan_confirm::ConfirmTally,
}

/// The join and the buffers a frame fills. Reserved once by [`PlanJoin::new`].
pub struct PlanJoin {
    plans: Vec<LivePlan>,
    tracks: Vec<TrackCode>,
    plan_codes: Vec<(u16, u32, u32)>,
    /// A held code, the track's key and whether the report is current; sorted.
    track_codes: Vec<(u16, u32, bool)>,
    rows: Vec<TrackJoin>,
    /// The addresses of the frame at which a plan's address did not join (OA-FLT-095), ascending.
    refused: Vec<u32>,
    joins: Vec<CodeJoin>,
    /// The picks the plan's own address refused (the code named another track than the address),
    /// kept only when the run asks for a tally, for the measurement of the position check.
    picks: Vec<CodeJoin>,
    previous: Vec<CodeJoin>,
    last: JoinFrame,
    /// The time of the cutoff whose tracks are held.
    now_ns: i64,
    /// The rules before 10 drew something else at least once: a proposed plan was passed over for
    /// a code or stood beside the plan drawn, or a full block was made at a center that had none.
    differs_before_10: AtomicBool,
    /// A code join where the plan expects the track was not confirmed for the track's callsign,
    /// which the rules before 16 confirmed.
    name_vetoed: AtomicBool,
    /// A code join that is not confirmed was of a track saying another flight's callsign, which the
    /// rules before 18 offered on the interface.
    offer_withheld: AtomicBool,
    /// An address did not join that the rules before 17 joined.
    differs_before_17: AtomicBool,
}

impl PlanJoin {
    /// A join with room for `max_flights` plans and `max_tracks` tracks.
    pub fn new(max_flights: usize, max_tracks: usize) -> Self {
        Self {
            plans: Vec::with_capacity(max_flights),
            tracks: Vec::with_capacity(max_tracks),
            plan_codes: Vec::with_capacity(max_flights),
            track_codes: Vec::with_capacity(max_tracks),
            rows: Vec::with_capacity(max_tracks),
            refused: Vec::with_capacity(max_flights),
            joins: Vec::with_capacity(max_tracks),
            picks: Vec::with_capacity(max_tracks),
            previous: Vec::with_capacity(max_tracks),
            last: JoinFrame::default(),
            now_ns: 0,
            differs_before_10: AtomicBool::new(false),
            name_vetoed: AtomicBool::new(false),
            offer_withheld: AtomicBool::new(false),
            differs_before_17: AtomicBool::new(false),
        }
    }

    /// Bytes the join reserves.
    pub fn reserved_bytes(&self) -> usize {
        fn bytes<T>(v: &Vec<T>) -> usize {
            v.capacity().saturating_mul(core::mem::size_of::<T>())
        }
        bytes(&self.plans)
            + bytes(&self.tracks)
            + bytes(&self.plan_codes)
            + bytes(&self.track_codes)
            + bytes(&self.rows)
            + bytes(&self.refused)
            + bytes(&self.joins)
            + bytes(&self.picks)
            + bytes(&self.previous)
    }

    /// The buffer the caller fills with the tracks of the frame, emptied first.
    pub fn tracks_at(&mut self, now_ns: i64) -> &mut Vec<TrackCode> {
        self.now_ns = now_ns;
        self.tracks.clear();
        &mut self.tracks
    }

    /// What the newest frame found.
    pub fn last(&self) -> JoinFrame {
        self.last
    }

    /// The join rows of the newest frame, by track key.
    pub fn rows(&self) -> &[TrackJoin] {
        &self.rows
    }

    /// The rows as a session state gives them, for a join that has made no frame.
    pub(crate) fn rows_mut(&mut self) -> &mut Vec<TrackJoin> {
        &mut self.rows
    }

    /// The join row of a track of the newest frame.
    pub fn row(&self, key: u32) -> Option<TrackJoin> {
        let at = self.rows.binary_search_by_key(&key, |row| row.key).ok()?;
        self.rows.get(at).copied()
    }

    /// Whether the track has a joined plan: one live plan states its address or several do (the
    /// aircraft has a plan, which of them is open), or its code joins it to one. This is the
    /// question the conflict alert asks of a track (OA-FLT-083).
    pub fn joined(&self, key: u32) -> bool {
        self.row(key)
            .is_some_and(|row| row.address_claims > 0 || row.by_code != NO_SLOT)
    }

    /// Whether a flight view found by address keeps a code join's plan off the track: it does,
    /// but for a proposed plan the join does not take as the address's (OA-FLT-090).
    pub(crate) fn address_holds(
        &self,
        address: u32,
        result: &FlightViewResult,
        views: &[SharedFlightView],
    ) -> bool {
        let proposed = views
            .first()
            .is_some_and(|view| view.plan_state == oa_flight::ST_PROPOSED);
        let found = result.status == FlightViewStatus::Found;
        let unnamed = self
            .row(address)
            .is_some_and(|row| row.by_address == NO_SLOT);
        let passed = found && proposed && unnamed;
        self.differs_before_10.fetch_or(passed, Relaxed);
        found && !passed
    }

    /// Notes a full block made at a center whose flights the rules before 10 gave none.
    pub(crate) fn note_full_block(&self, centre: [u8; 4]) {
        let new = centre != crate::session_rules::FULL_BLOCK_CENTRE_BEFORE_10;
        self.differs_before_10.fetch_or(new, Relaxed);
    }

    /// Notes a plan drawn on the track of `address` while another plan states it, which can only
    /// be a proposed one: the rules before 10 left that open.
    pub(crate) fn note_drawn(&self, address: u32) {
        let beside = self
            .row(address)
            .is_some_and(|row| row.by_address != NO_SLOT && row.address_claims > 1);
        self.differs_before_10.fetch_or(beside, Relaxed);
    }

    pub(crate) fn differs_before_17(&self) -> bool {
        self.differs_before_17.load(Relaxed)
    }

    /// Whether every plan that states the address was refused it at this frame (OA-FLT-095): the
    /// track is then one with no plan by its address.
    pub(crate) fn address_refused(&self, address: u32) -> bool {
        self.refused.binary_search(&address).is_ok()
            && self.row(address).is_none_or(|row| row.address_claims == 0)
    }

    /// [`claimed_addresses`](crate::flight::claimed_addresses), less those refused.
    pub(crate) fn claimed_addresses(&self, driver: &FlightDriver, out: &mut Vec<u32>) {
        crate::flight::claimed_addresses(driver, out);
        out.retain(|&address| !self.address_refused(address));
    }

    /// Takes its address from each plan whose address is another flight's aircraft at this frame,
    /// so that it joins as a plan that states none. The tracks are sorted by key.
    fn refuse_addresses(&mut self) {
        self.refused.clear();
        for plan in &mut self.plans {
            let held = self
                .tracks
                .binary_search_by_key(&plan.address, |t| t.key)
                .ok()
                .and_then(|at| self.tracks.get(at));
            if plan.address != 0 && held.is_some_and(|track| another_flight(track, plan)) {
                self.refused.push(plan.address);
                plan.address = 0;
            }
        }
        self.refused.sort_unstable();
        if !self.refused.is_empty() {
            self.differs_before_17.store(true, Relaxed);
        }
    }

    /// Notes a flight's block drawn on a track that says its callsign in another form, which the
    /// rules before 17 did not take for it.
    pub(crate) fn note_matched_name(&self, said: Option<[u8; 8]>, plan: Option<[u8; 8]>) {
        if let (Some(said), Some(plan)) = (said, plan) {
            if !crate::callsign::written_alike(&said, &plan) {
                self.differs_before_17.store(true, Relaxed);
            }
        }
    }

    /// Notes a code join not confirmed for the callsign the track says (OA-FLT-093).
    pub(crate) fn note_name_veto(&self) {
        self.name_vetoed.store(true, Relaxed);
    }

    pub(crate) fn name_vetoed(&self) -> bool {
        self.name_vetoed.load(Relaxed)
    }

    /// Notes a code join that is not offered for the callsign the track says (OA-FLT-097).
    pub(crate) fn note_offer_withheld(&self) {
        self.offer_withheld.store(true, Relaxed);
    }

    pub(crate) fn offer_withheld(&self) -> bool {
        self.offer_withheld.load(Relaxed)
    }

    pub(crate) fn differs_before_10(&self) -> bool {
        self.differs_before_10.load(Relaxed)
    }

    /// The plan the track is joined to, by address first: its place in the flight table.
    pub fn plan_of(&self, key: u32) -> Option<u32> {
        let row = self.row(key)?;
        [row.by_address, row.by_code]
            .into_iter()
            .find(|&slot| slot != NO_SLOT)
    }

    /// The code joins of the newest frame, by track.
    pub fn code_joins(&self) -> &[CodeJoin] {
        &self.joins
    }

    /// The picks of the newest frame that the plan's own address refused, by track; empty unless
    /// the frame was computed with a tally.
    pub fn refused_picks(&self) -> &[CodeJoin] {
        &self.picks
    }

    /// Joins the plans of `driver` at `centre` to the tracks the caller put in
    /// [`Self::tracks_at`]. With a tally, the distinct plans and codes of the run are kept too.
    pub fn compute(
        &mut self,
        driver: &FlightDriver,
        centre: [u8; 4],
        mut tally: Option<&mut JoinTally>,
    ) -> JoinFrame {
        let mut f = JoinFrame::default();
        let now_ms = self.now_ns / 1_000_000;
        live_plans_into(driver, centre, now_ms, &mut self.plans);
        self.tracks.sort_unstable_by_key(|t| t.key);
        self.refuse_addresses();
        f.plans_live = count(self.plans.len());
        f.tracks = count(self.tracks.len());

        self.plan_codes.clear();
        for p in &self.plans {
            if p.code != 0 {
                self.plan_codes.push((p.code, p.slot, p.address));
            }
            if p.code != 0 && p.address != 0 {
                f.plans_with_both += 1;
            }
        }
        self.plan_codes.sort_unstable();
        f.plans_with_code = count(self.plan_codes.len());
        self.track_codes.clear();
        // A track that last gave a code longer ago than the bound still holds it: it counts
        // against a second track reporting the code, though it never joins by it.
        for t in &self.tracks {
            if matches!(t.state, CodeState::Current | CodeState::Stale) && t.code != 0 {
                self.track_codes
                    .push((t.code, t.key, t.state == CodeState::Current));
            }
        }
        self.track_codes.sort_unstable();
        f.tracks_with_code = count(self.track_codes.iter().filter(|t| t.2).count());

        // The address join: exactly one live plan states the track's address.
        self.plans.sort_unstable_by_key(|p| (p.address, p.slot));
        self.rows.clear();
        for t in &self.tracks {
            let (first, end) = if t.key == 0 || t.key > ICAO_ADDRESS_MAX {
                (0, 0)
            } else {
                (
                    self.plans.partition_point(|p| p.address < t.key),
                    self.plans.partition_point(|p| p.address <= t.key),
                )
            };
            let claims = end - first;
            let by_address = address_plan(self.plans.get(first..end).unwrap_or_default(), t);
            self.rows.push(TrackJoin {
                key: t.key,
                by_address,
                by_code: NO_SLOT,
                address_claims: u8::try_from(claims).unwrap_or(u8::MAX),
            });
        }

        // The code join: a discrete code held by one live plan and reported by one track.
        self.joins.clear();
        self.picks.clear();
        let (mut i, mut j) = (0, 0);
        while let Some(&(code, ..)) = self.plan_codes.get(i) {
            let plans_end = group_end(&self.plan_codes, i, |p| p.0 == code);
            while self.track_codes.get(j).is_some_and(|t| t.0 < code) {
                j += 1;
            }
            let tracks_end = group_end(&self.track_codes, j, |t| t.0 == code);
            let (np, nt) = (plans_end - i, tracks_end - j);
            let current = self
                .track_codes
                .get(j..tracks_end)
                .map_or(0, |held| held.iter().filter(|t| t.2).count());
            if !oa_flight::code_is_discrete(code) {
                f.refused_plans += count(np);
                f.refused_tracks += count(current);
                if let Some(t) = tally.as_deref_mut() {
                    t.refused_codes.insert(code);
                    for &(_, slot, _) in self.plan_codes.get(i..plans_end).unwrap_or_default() {
                        if let Some(gufi) = crate::flight::plan_gufi(driver, slot) {
                            t.refused_plans.insert(gufi);
                        }
                    }
                }
            } else if current > 0 {
                if np > 1 || nt > 1 {
                    f.ambiguous_codes += 1;
                    if let Some(t) = tally.as_deref_mut() {
                        t.ambiguous_codes.insert(code);
                    }
                } else if let (Some(&(_, slot, address)), Some(&(_, key, _))) =
                    (self.plan_codes.get(i), self.track_codes.get(j))
                {
                    let pick = Pick {
                        slot,
                        address,
                        key,
                        code,
                    };
                    self.candidate(driver, pick, &mut f, &mut tally);
                }
            }
            i = plans_end;
            j = tracks_end;
        }
        self.joins.sort_unstable_by_key(|join| join.key);
        self.picks.sort_unstable_by_key(|join| join.key);
        for join in &self.joins {
            if let Ok(at) = self.rows.binary_search_by_key(&join.key, |row| row.key) {
                if let Some(row) = self.rows.get_mut(at) {
                    row.by_code = join.slot;
                }
            }
        }
        for row in &self.rows {
            f.by_address += u32::from(row.by_address != NO_SLOT);
            f.by_code += u32::from(row.by_code != NO_SLOT);
            f.by_both += u32::from(row.by_address != NO_SLOT && row.by_address == row.by_code);
            f.joined += u32::from(row.address_claims > 0 || row.by_code != NO_SLOT);
        }
        self.count_ended(driver, centre, &mut f);
        if let Some(t) = tally {
            self.note(driver, &f, t);
        }
        self.previous.clear();
        self.previous.extend_from_slice(&self.joins);
        self.last = f;
        f
    }

    /// One discrete code held by one plan and reported by one track. Compares the code's pick with
    /// the address's, then joins unless an address join says otherwise (the address join wins).
    fn candidate(
        &mut self,
        driver: &FlightDriver,
        pick: Pick,
        f: &mut JoinFrame,
        tally: &mut Option<&mut JoinTally>,
    ) {
        let Pick {
            slot,
            address,
            key,
            code,
        } = pick;
        let gufi = crate::flight::plan_gufi(driver, slot).unwrap_or(0);
        // The plan's own address names a track: the code must name the same one.
        let address_track = (address != 0)
            .then(|| {
                self.tracks
                    .binary_search_by_key(&address, |t| t.key)
                    .ok()
                    .and_then(|at| self.tracks.get(at).copied())
            })
            .flatten();
        if let Some(t) = tally.as_deref_mut() {
            t.pick_spans.add(gufi, key, self.now_ns);
        }
        let mut vetoed = false;
        let mut agrees = false;
        if address != 0 {
            match address_track {
                Some(held) if held.key == key => {
                    agrees = true;
                    f.both_agree += 1;
                    if let Some(t) = tally.as_deref_mut() {
                        t.both_agree.insert(gufi);
                    }
                }
                Some(held) => {
                    f.both_disagree += 1;
                    vetoed = true;
                    if tally.is_some() {
                        self.picks.push(CodeJoin {
                            key,
                            slot,
                            code,
                            agrees: false,
                            gufi,
                        });
                    }
                    if let Some(t) = tally.as_deref_mut() {
                        if t.both_disagree.insert((gufi, key)) && t.disagreements.len() < LIST_MAX {
                            t.disagreements.push(Disagreement {
                                gufi,
                                address,
                                code,
                                code_track: key,
                                reason: disagreement_reason(held, key, code),
                            });
                        }
                    }
                }
                None => {
                    f.both_unverifiable += 1;
                    if let Some(t) = tally.as_deref_mut() {
                        t.both_unverifiable.insert(gufi);
                    }
                }
            }
        }
        let by_address = self
            .tracks
            .binary_search_by_key(&key, |t| t.key)
            .ok()
            .and_then(|at| self.rows.get(at))
            .map_or(NO_SLOT, |row| row.by_address);
        if by_address != NO_SLOT && by_address != slot {
            vetoed = true;
        }
        if vetoed {
            f.conflicts += 1;
            if let Some(t) = tally.as_deref_mut() {
                t.conflicts.insert((gufi, key));
            }
            return;
        }
        self.joins.push(CodeJoin {
            key,
            slot,
            code,
            agrees,
            gufi,
        });
    }

    /// Counts the code joins of the previous frame that this frame does not have, by cause.
    fn count_ended(&self, driver: &FlightDriver, centre: [u8; 4], f: &mut JoinFrame) {
        for old in &self.previous {
            let kept = self
                .joins
                .binary_search_by_key(&old.key, |join| join.key)
                .ok()
                .and_then(|at| self.joins.get(at))
                .is_some_and(|join| join.gufi == old.gufi);
            if kept {
                continue;
            }
            let track = self
                .tracks
                .binary_search_by_key(&old.key, |t| t.key)
                .ok()
                .and_then(|at| self.tracks.get(at).copied());
            let cause = if !crate::flight::plan_alive(driver, old.slot, old.gufi, centre) {
                &mut f.ended_plan_dropped
            } else {
                match track {
                    None => &mut f.ended_track_gone,
                    Some(t) if t.state == CodeState::Current && t.code == old.code => {
                        &mut f.ended_other
                    }
                    Some(t) if t.state == CodeState::Stale && t.code == old.code => {
                        &mut f.ended_stale
                    }
                    Some(_) => &mut f.ended_code_changed,
                }
            };
            *cause += 1;
        }
    }

    /// Adds what the frame found to the run's tally.
    fn note(&self, driver: &FlightDriver, f: &JoinFrame, t: &mut JoinTally) {
        t.frames += 1;
        t.confirm.now_ns = self.now_ns;
        for row in &self.rows {
            if let Some(gufi) = (row.by_address != NO_SLOT)
                .then(|| crate::flight::plan_gufi(driver, row.by_address))
                .flatten()
            {
                t.by_address_spans.add(gufi, row.key, self.now_ns);
            }
        }
        for p in &self.plans {
            let Some(gufi) = crate::flight::plan_gufi(driver, p.slot) else {
                continue;
            };
            t.plans.insert(gufi);
            if p.code != 0 {
                t.plans_with_code.insert(gufi);
            }
            if p.code != 0 && p.address != 0 {
                t.plans_with_both.insert(gufi);
            }
        }
        for row in &self.rows {
            for (slot, set) in [
                (row.by_address, &mut t.by_address),
                (row.by_code, &mut t.by_code),
            ] {
                if let Some(gufi) = (slot != NO_SLOT)
                    .then(|| crate::flight::plan_gufi(driver, slot))
                    .flatten()
                {
                    set.insert(gufi);
                }
            }
            if row.by_address != NO_SLOT && row.by_address == row.by_code {
                if let Some(gufi) = crate::flight::plan_gufi(driver, row.by_address) {
                    t.by_both.insert(gufi);
                }
            }
        }
        for join in &self.joins {
            if !self
                .previous
                .iter()
                .any(|old| old.key == join.key && old.gufi == join.gufi)
            {
                t.code_joins_made += 1;
            }
        }
        t.ended_plan_dropped += u64::from(f.ended_plan_dropped);
        t.ended_code_changed += u64::from(f.ended_code_changed);
        t.ended_stale += u64::from(f.ended_stale);
        t.ended_track_gone += u64::from(f.ended_track_gone);
        t.ended_other += u64::from(f.ended_other);
    }
}

/// A plan and a track a discrete code picks for each other, and the plan's own address.
#[derive(Clone, Copy)]
struct Pick {
    slot: u32,
    address: u32,
    key: u32,
    code: u16,
}

/// The largest ICAO (24-bit) address.
const ICAO_ADDRESS_MAX: u32 = 0x00ff_ffff;

/// The end of the run of items from `from` that `same` holds for.
fn group_end<T>(items: &[T], from: usize, same: impl Fn(&T) -> bool) -> usize {
    from + items
        .get(from..)
        .map_or(0, |rest| rest.iter().take_while(|item| same(item)).count())
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Why a code picked another track than the plan's address did.
fn disagreement_reason(address_track: TrackCode, code_track: u32, code: u16) -> String {
    let held = match address_track.state {
        CodeState::None => "no code".to_string(),
        CodeState::Current => format!("current code {:04o}", address_track.code),
        CodeState::Stale => format!("stale code {:04o}", address_track.code),
        CodeState::Conflict => "codes at odds".to_string(),
    };
    format!(
        "the plan's address track {:06X} reports {held}; track {:06X} reports its code {:04o}",
        address_track.key, code_track, code
    )
}

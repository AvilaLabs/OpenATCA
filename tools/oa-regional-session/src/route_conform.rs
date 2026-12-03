//! The session's route conformance (OA-FLT-062): whether each aircraft keeps to the route it was
//! cleared on, run once for each track update and shown as `RTE` on the data block (OA-DSP-126).
//! Display only: nothing here reaches an alert decision. Class: shell.
//!
//! Off unless the run gives every value of the library's policy and the work cap
//! ([`RouteConformSetup`]); with none of them nothing is reserved and no frame byte moves.
//!
//! * A track belongs to a flight only through the association the level bust alert uses (the
//!   corroborated flight view), never by callsign text or proximity. A track with none, a flight
//!   with no route or a doubtful one, and a track with an unknown position or accuracy are not
//!   judged, each with the library's reason, counted by reason. They never raise an alert and
//!   never end one.
//! * The 95 percent radius is the track's own estimate. The tracker gives every track one, so
//!   the library's "unknown" path is reached only for a radius it refuses (over its own bound).
//! * Work. The library costs about 15 us near a route and up to about 1 ms in the worst case, so
//!   each cutoff judges at most `work_cap` flights, the one longest without a judgement first
//!   (ties by address). A flight put off keeps its place at the front, so no flight is put off
//!   for ever: with the cap at 1 and 3 flights each is judged every third cutoff. The number put
//!   off is shown on the status strip. A track with no association needs no search and is not
//!   counted against the cap.
//! * Gap. A judged update follows the flight's previous judged one by up to one round-robin
//!   period, so the policy's gap must cover that period for the most tracks the session holds;
//!   a setup where it does not is refused by name ([`SetupRefusal::GapBelowPeriod`]).
//!
//! Memory: one [`Slot`] (about 64 bytes) for each track the profile allows, one candidate entry
//! (24 bytes) for each, and one route scratch of 256 points (4 KiB), all reserved when the
//! feature is enabled. Work for each cutoff: one pass over the tracks, a sort of the candidates,
//! and at most `work_cap` library updates (each at most [`oa_route_conform::max_solutions`]
//! geodesic solutions) plus one constant-cost update for each unassociated track.

use crate::flight::SharedFlightView;
use crate::route::{
    flight_key, route_history_expired, route_refusal_blocks, RouteRevision, RouteStore,
};
use crate::surveillance::ObservedTrack;
use oa_airspace::core::route::RouteFailure;
use oa_display::core::traffic::{AlertState, BlockAlertMark};
use oa_route_conform::{
    ConformMem, Input, LatLon, Policy, PolicyError, Reason, RouteConformer, UpdateError, Verdict,
    MAX_ROUTE_POINTS,
};
use std::collections::BTreeMap;

/// The most points a converted route can hold; the scratch is this long. A route over the
/// library's own limit is refused there by name and counted.
pub const SCRATCH_POINTS: usize = 256;

/// The number of [`Reason`] values; see [`reason_index`].
pub const REASONS: usize = 11;

/// Frames are one second apart, the unit the round-robin period is counted in.
const CUTOFF_NS: i64 = 1_000_000_000;

/// Every value the run must give. No default for any of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteConformSetup {
    /// The lateral limit in millimetres.
    pub limit_mm: u32,
    /// Consecutive off-route updates that raise the alert.
    pub raise_after: u8,
    /// Consecutive on-route updates that end it.
    pub clear_after: u8,
    /// The longest gap between judged updates, seconds.
    pub gap_s: u32,
    /// The most flights judged in one cutoff.
    pub work_cap: u16,
}

/// Why a setup was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupRefusal {
    /// The library refused the policy.
    Policy(PolicyError),
    /// The work cap is zero.
    WorkCapZero,
    /// The gap is shorter than one round-robin period at the profile's most tracks.
    GapBelowPeriod { period_s: u64, gap_s: u32 },
}

impl SetupRefusal {
    pub fn text(&self) -> String {
        match self {
            Self::Policy(error) => format!("route conformance policy refused: {error:?}"),
            Self::WorkCapZero => "route conformance work cap refused: it is zero".into(),
            Self::GapBelowPeriod { period_s, gap_s } => format!(
                "route conformance gap refused: --route-max-gap-s {gap_s} is below the \
                 round-robin period of {period_s} s (most tracks over --route-work-cap)"
            ),
        }
    }
}

impl RouteConformSetup {
    /// The library's policy for this setup.
    pub fn policy(&self) -> Policy {
        Policy {
            lateral_limit_m: f64::from(self.limit_mm) / 1000.0,
            raise_after: self.raise_after,
            clear_after: self.clear_after,
            max_gap_ns: i64::from(self.gap_s).saturating_mul(CUTOFF_NS),
        }
    }

    /// The round-robin period in seconds when `max_tracks` tracks each want judging.
    pub fn period_s(&self, max_tracks: usize) -> u64 {
        let cap = u64::from(self.work_cap).max(1);
        let tracks = u64::try_from(max_tracks).unwrap_or(u64::MAX);
        tracks.div_ceil(cap)
    }

    /// Checks the setup for a profile that holds at most `max_tracks` tracks.
    pub fn check(&self, max_tracks: usize) -> Result<RouteConformer, SetupRefusal> {
        if self.work_cap == 0 {
            return Err(SetupRefusal::WorkCapZero);
        }
        let conformer = RouteConformer::new(self.policy()).map_err(SetupRefusal::Policy)?;
        let period_s = self.period_s(max_tracks);
        if u64::from(self.gap_s) < period_s {
            return Err(SetupRefusal::GapBelowPeriod {
                period_s,
                gap_s: self.gap_s,
            });
        }
        Ok(conformer)
    }
}

/// What the session knows of a track's flight and its route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteAssoc {
    /// The route is in the scratch, `version` is its number.
    Route { version: u64 },
    /// The flight has a route the session doubts (refused, unconverted or not the cleared one).
    Doubtful,
    /// The flight has no route.
    NoRoute,
}

/// Where the session answers the two questions the judge asks.
pub trait RouteSource {
    /// Whether the track belongs to a flight through the session's association. Cheap.
    fn associated(&mut self, address: u32) -> bool;
    /// The flight's cleared route, written into `scratch`.
    fn route(&mut self, address: u32, scratch: &mut Vec<LatLon>) -> RouteAssoc;
}

/// The flight's cleared route from the route store at `cutoff_ms`, written into `scratch`.
///
/// The cleared route is the newest revision of the flight's full key available at the cutoff.
/// It is doubtful, and so not judged against, when its history was reclaimed, two revisions of
/// the newest source time disagree, a refused amendment fences it, its conversion failed or a
/// point is not a position. No revision at all is [`RouteAssoc::NoRoute`]. The route's number is
/// the first 8 bytes of the filed text's digest, so an amended route restarts the judgement.
pub fn lookup_route(
    store: &RouteStore,
    view: &SharedFlightView,
    cutoff_ms: i64,
    scratch: &mut Vec<LatLon>,
) -> RouteAssoc {
    let key = flight_key(view);
    if !matches!(route_history_expired(store, key, cutoff_ms), Ok(false)) {
        return RouteAssoc::Doubtful;
    }
    let mut newest: Option<&RouteRevision> = None;
    let mut conflict = false;
    for revision in &store.revisions {
        let evidence = &revision.evidence;
        if evidence.key != key || evidence.available_ms > cutoff_ms {
            continue;
        }
        match newest {
            Some(best)
                if (evidence.source_ms, evidence.message_id)
                    <= (best.evidence.source_ms, best.evidence.message_id) =>
            {
                conflict |= evidence.source_ms == best.evidence.source_ms
                    && revision.text_sha256 != best.text_sha256;
            }
            Some(best) => {
                conflict = evidence.source_ms == best.evidence.source_ms
                    && revision.text_sha256 != best.text_sha256;
                newest = Some(revision);
            }
            None => newest = Some(revision),
        }
    }
    let Some(revision) = newest else {
        return RouteAssoc::NoRoute;
    };
    if conflict
        || !matches!(
            route_refusal_blocks(store, revision.evidence, cutoff_ms),
            Ok(false)
        )
        || revision.report.failure != RouteFailure::None
    {
        return RouteAssoc::Doubtful;
    }
    let route = &revision.converted;
    let count = usize::from(route.len);
    for (lat, lon) in route.lat_e7.iter().zip(&route.lon_e7).take(count) {
        match LatLon::new(f64::from(*lat) / 1e7, f64::from(*lon) / 1e7) {
            Ok(point) if scratch.len() < SCRATCH_POINTS => scratch.push(point),
            _ => {
                scratch.clear();
                return RouteAssoc::Doubtful;
            }
        }
    }
    let digest = revision.text_sha256;
    let mut head = [0u8; 8];
    head.iter_mut()
        .zip(digest.iter())
        .for_each(|(to, from)| *to = *from);
    RouteAssoc::Route {
        version: u64::from_be_bytes(head),
    }
}

/// One track's memory.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Slot {
    mem: ConformMem,
    /// The newest update folded in; `has_seen` says whether any was.
    seen_ns: i64,
    has_seen: bool,
    /// The cutoff on which the flight was last judged; 0 for never.
    turn: u64,
    /// The number of the route last judged against. An update with no route to judge against
    /// carries it, so that lacking a route is not read as the route having changed.
    version: u64,
    alert: bool,
}

/// One cutoff's work and what it found, for the status strip and the tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CutoffWork {
    /// Flights judged against a route this cutoff (counted against the cap).
    pub judged: u32,
    /// Flights with an unjudged update that the cap put off.
    pub put_off: u32,
    /// Tracks with no association, decided without a search.
    pub unassociated: u32,
    /// Tracks with an alert raised.
    pub alerts: u32,
}

/// The session's route conformance.
#[derive(Clone)]
// A7.2: one per session, size guard waived.
pub struct RouteConform {
    setup: RouteConformSetup,
    conformer: RouteConformer,
    max_tracks: usize,
    slots: BTreeMap<u32, Slot>,
    candidates: Vec<(u64, u32, usize)>,
    scratch: Vec<LatLon>,
    cutoff: u64,
    last: CutoffWork,
    /// Updates not judged, by the library's reason (see [`reason_index`]), since the start.
    not_judged: [u64; REASONS],
    /// Tracks with no association, since the start (also counted under `NoRoute`).
    no_association: u64,
    /// Updates the library refused for a route over its limit.
    refused_too_long: u64,
    /// Flights put off, since the start.
    put_off_total: u64,
    /// Tracks the slot table had no room for.
    table_full: u64,
}

/// The place of `reason` in the counts.
pub fn reason_index(reason: Reason) -> usize {
    match reason {
        Reason::NoRoute => 0,
        Reason::FewerThanTwoPoints => 1,
        Reason::RouteDoubtful => 2,
        Reason::PositionUnknown => 3,
        Reason::R95Unknown => 4,
        Reason::BeforeFirstPoint => 5,
        Reason::PastLastPoint => 6,
        Reason::TimeWentBackwards => 7,
        Reason::DuplicateTime => 8,
        Reason::GapTooLong => 9,
        Reason::GeometryFailed => 10,
    }
}

impl RouteConform {
    /// Checks `setup` against `max_tracks` and reserves everything the feature uses.
    pub fn new(setup: RouteConformSetup, max_tracks: usize) -> Result<RouteConform, SetupRefusal> {
        let conformer = setup.check(max_tracks)?;
        Ok(RouteConform {
            setup,
            conformer,
            max_tracks,
            slots: BTreeMap::new(),
            candidates: Vec::with_capacity(max_tracks),
            scratch: Vec::with_capacity(SCRATCH_POINTS),
            cutoff: 0,
            last: CutoffWork::default(),
            not_judged: [0; REASONS],
            no_association: 0,
            refused_too_long: 0,
            put_off_total: 0,
            table_full: 0,
        })
    }

    pub fn setup(&self) -> RouteConformSetup {
        self.setup
    }

    /// The work and findings of the newest cutoff.
    pub fn last(&self) -> CutoffWork {
        self.last
    }

    /// Updates not judged for `reason`, since the start.
    pub fn not_judged(&self, reason: Reason) -> u64 {
        self.not_judged
            .get(reason_index(reason))
            .copied()
            .unwrap_or(0)
    }

    pub fn no_association(&self) -> u64 {
        self.no_association
    }

    pub fn refused_too_long(&self) -> u64 {
        self.refused_too_long
    }

    pub fn put_off_total(&self) -> u64 {
        self.put_off_total
    }

    pub fn table_full(&self) -> u64 {
        self.table_full
    }

    /// The bytes reserved: the slot table's entries at their most, the candidate list and the
    /// scratch.
    pub fn reserved_bytes(&self) -> usize {
        let slot = core::mem::size_of::<Slot>().saturating_add(core::mem::size_of::<u32>());
        self.max_tracks
            .saturating_mul(slot)
            .saturating_add(
                self.candidates
                    .capacity()
                    .saturating_mul(core::mem::size_of::<(u64, u32, usize)>()),
            )
            .saturating_add(
                self.scratch
                    .capacity()
                    .saturating_mul(core::mem::size_of::<LatLon>()),
            )
    }

    /// The status lines of the newest cutoff: the alert count, and the flights put off when any
    /// were.
    pub fn status_lines(&self) -> Vec<String> {
        let mut lines = vec![format!("ROUTE ALERTS {}", self.last.alerts)];
        if self.last.put_off > 0 {
            lines.push(format!("ROUTE CHECK {} PUT OFF", self.last.put_off));
        }
        lines
    }

    fn count(&mut self, reason: Reason) {
        if let Some(count) = self.not_judged.get_mut(reason_index(reason)) {
            *count = count.saturating_add(1);
        }
    }

    /// Folds one track update into its slot's memory.
    fn fold(
        &mut self,
        track: &ObservedTrack,
        assoc: Option<RouteAssoc>,
    ) -> Result<(), UpdateError> {
        let position =
            LatLon::new(f64::from(track.lat_e7) / 1e7, f64::from(track.lon_e7) / 1e7).ok();
        // The library names an empty route before it names a doubtful one, so a doubtful route is
        // given two points to be named by its own reason; it reads none of them.
        let doubt_points = LatLon::new(0.0, 0.0).map(|point| [point, point]).ok();
        let held = self
            .slots
            .get(&track.address)
            .map_or(0, |slot| slot.version);
        let (route, version, doubtful): (&[LatLon], u64, bool) = match (assoc, &doubt_points) {
            (Some(RouteAssoc::Route { version }), _) => (&self.scratch, version, false),
            (Some(RouteAssoc::Doubtful), Some(points)) => (points, held, true),
            _ => (&[], held, false),
        };
        let input = Input {
            time_ns: track.newest_source_ns,
            position,
            r95_m: Some(f64::from(track.r95_mm) / 1000.0),
            route,
            route_version: version,
            route_doubtful: doubtful,
        };
        let Some(slot) = self.slots.get_mut(&track.address) else {
            return Ok(());
        };
        let result = self.conformer.update(&mut slot.mem, &input);
        slot.seen_ns = track.newest_source_ns;
        slot.has_seen = true;
        slot.turn = self.cutoff;
        if let Some(RouteAssoc::Route { version }) = assoc {
            slot.version = version;
        }
        let update = result?;
        slot.alert = update.raised;
        if let Verdict::NotJudged(reason) = update.verdict {
            self.count(reason);
        }
        Ok(())
    }

    /// Forgets every track: the frame has no flights to judge against.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.last = CutoffWork::default();
    }

    /// Runs one cutoff over `tracks` (strictly increasing by address) and returns the `RTE`
    /// mark of each track with an alert, in address order. A track that has left the list takes
    /// its memory with it.
    pub fn run(
        &mut self,
        tracks: &[ObservedTrack],
        source: &mut dyn RouteSource,
    ) -> Vec<BlockAlertMark> {
        self.cutoff = self.cutoff.saturating_add(1);
        self.slots
            .retain(|address, _| tracks.binary_search_by_key(address, |t| t.address).is_ok());
        self.candidates.clear();
        let mut work = CutoffWork::default();
        for (index, track) in tracks.iter().enumerate() {
            if !self.slots.contains_key(&track.address) {
                if self.slots.len() >= self.max_tracks {
                    self.table_full = self.table_full.saturating_add(1);
                    continue;
                }
                self.slots.insert(track.address, Slot::default());
            }
            let Some(slot) = self.slots.get(&track.address) else {
                continue;
            };
            if slot.has_seen && slot.seen_ns == track.newest_source_ns {
                continue;
            }
            if source.associated(track.address) {
                self.candidates.push((slot.turn, track.address, index));
            } else {
                self.no_association = self.no_association.saturating_add(1);
                work.unassociated = work.unassociated.saturating_add(1);
                // Never raised and never ended: a library call with no route changes neither.
                let _ = self.fold(track, None);
            }
        }
        self.candidates.sort_unstable();
        let cap = usize::from(self.setup.work_cap);
        let put_off = self.candidates.len().saturating_sub(cap);
        work.put_off = u32::try_from(put_off).unwrap_or(u32::MAX);
        self.put_off_total = self.put_off_total.saturating_add(put_off as u64);
        for at in 0..self.candidates.len().min(cap) {
            let Some(&(_, address, index)) = self.candidates.get(at) else {
                break;
            };
            let Some(track) = tracks.get(index) else {
                continue;
            };
            self.scratch.clear();
            let assoc = source.route(address, &mut self.scratch);
            if self.scratch.len() > MAX_ROUTE_POINTS && matches!(assoc, RouteAssoc::Route { .. }) {
                self.refused_too_long = self.refused_too_long.saturating_add(1);
            }
            if self.fold(track, Some(assoc)).is_err() {
                // Counted by the library and here; the memory keeps what it had.
            }
            work.judged = work.judged.saturating_add(1);
        }
        let mut marks = Vec::new();
        for track in tracks {
            if self
                .slots
                .get(&track.address)
                .is_some_and(|slot| slot.alert)
            {
                work.alerts = work.alerts.saturating_add(1);
                marks.push(BlockAlertMark {
                    address: track.address,
                    conflict: AlertState::None,
                    terrain: AlertState::None,
                    altitude: AlertState::None,
                    // The decision has no acknowledge input: the tag is solid.
                    route: AlertState::Acknowledged,
                });
            }
        }
        self.last = work;
        marks
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn setup() -> RouteConformSetup {
        RouteConformSetup {
            limit_mm: 1_000_000,
            raise_after: 2,
            clear_after: 2,
            gap_s: 60,
            work_cap: 2,
        }
    }

    fn track(address: u32, second: i64, lon_e7: i32) -> ObservedTrack {
        ObservedTrack {
            state_ns: second * CUTOFF_NS,
            newest_source_ns: second * CUTOFF_NS,
            address,
            lat_e7: 0,
            lon_e7,
            altitude_ft: i32::MIN,
            vertical_rate_fpm: i32::MIN,
            east_mmps: 0,
            north_mmps: 0,
            r95_mm: 0,
        }
    }

    /// Every flight is associated with the same route along the equator from 0 to 1 degree.
    struct Equator {
        associated: BTreeSet<u32>,
        routed: Vec<u32>,
    }

    impl RouteSource for Equator {
        fn associated(&mut self, address: u32) -> bool {
            self.associated.contains(&address)
        }
        fn route(&mut self, address: u32, scratch: &mut Vec<LatLon>) -> RouteAssoc {
            self.routed.push(address);
            scratch.push(LatLon::new(0.0, 0.0).unwrap());
            scratch.push(LatLon::new(0.0, 1.0).unwrap());
            RouteAssoc::Route { version: 1 }
        }
    }

    fn all(addresses: &[u32]) -> Equator {
        Equator {
            associated: addresses.iter().copied().collect(),
            routed: Vec::new(),
        }
    }

    // 0.5 degrees along the equator is on the route; 0.1 degree of latitude is off by 11 km.
    fn off(address: u32, second: i64) -> ObservedTrack {
        ObservedTrack {
            lat_e7: 1_000_000,
            ..track(address, second, 5_000_000)
        }
    }

    // REQ: OA-FLT-062
    #[test]
    fn with_a_cap_of_one_and_three_flights_each_is_judged_every_third_cutoff() {
        let mut c = RouteConform::new(
            RouteConformSetup {
                work_cap: 1,
                ..setup()
            },
            3,
        )
        .unwrap();
        let mut source = all(&[10, 20, 30]);
        let mut judged = Vec::new();
        for second in 1..=9 {
            let tracks = [
                track(10, second, 5_000_000),
                track(20, second, 5_000_000),
                track(30, second, 5_000_000),
            ];
            source.routed.clear();
            c.run(&tracks, &mut source);
            assert_eq!(c.last().judged, 1);
            assert_eq!(c.last().put_off, 2);
            judged.push(source.routed[0]);
        }
        assert_eq!(judged, [10, 20, 30, 10, 20, 30, 10, 20, 30]);
        assert_eq!(c.put_off_total(), 18);
    }

    // REQ: OA-FLT-062
    #[test]
    fn the_flights_judged_in_a_cutoff_are_exactly_the_cap_and_the_rest_are_counted() {
        for (cap, flights) in [(1u16, 5u32), (2, 5), (4, 5), (5, 5), (6, 5)] {
            let mut c = RouteConform::new(
                RouteConformSetup {
                    work_cap: cap,
                    gap_s: 600,
                    ..setup()
                },
                8,
            )
            .unwrap();
            let addresses: Vec<u32> = (1..=flights).collect();
            let mut source = all(&addresses);
            let tracks: Vec<_> = addresses.iter().map(|&a| track(a, 1, 5_000_000)).collect();
            c.run(&tracks, &mut source);
            let want = flights.min(u32::from(cap));
            assert_eq!(c.last().judged, want, "cap {cap}");
            assert_eq!(c.last().put_off, flights - want, "cap {cap}");
            assert_eq!(source.routed.len() as u32, want);
        }
    }

    // REQ: OA-FLT-062
    #[test]
    fn a_track_with_no_association_is_never_searched_nor_counted_against_the_cap() {
        let mut c = RouteConform::new(setup(), 8).unwrap();
        let mut source = all(&[3]);
        let tracks = [off(1, 1), off(2, 1), off(3, 1)];
        let marks = c.run(&tracks, &mut source);
        assert!(marks.is_empty());
        assert_eq!(source.routed, [3]);
        let work = c.last();
        assert_eq!((work.judged, work.put_off, work.unassociated), (1, 0, 2));
        assert_eq!(c.no_association(), 2);
        // Counted under the library's reason for a missing route, once for each of the two and
        // none for the associated flight, which was judged.
        assert_eq!(c.not_judged(Reason::NoRoute), 2);
    }

    // REQ: OA-FLT-062, OA-DSP-126
    #[test]
    fn two_off_route_updates_raise_a_solid_mark_and_two_on_route_clear_it() {
        let mut c = RouteConform::new(setup(), 4).unwrap();
        let mut source = all(&[7]);
        let mut shown = Vec::new();
        for second in 1..=8 {
            let t = if (3..=4).contains(&second) || second == 1 || second == 2 {
                off(7, second)
            } else {
                track(7, second, 5_000_000)
            };
            let marks = c.run(&[t], &mut source);
            shown.push(marks.first().map(|m| (m.address, m.route, m.altitude)));
        }
        let solid = Some((7, AlertState::Acknowledged, AlertState::None));
        assert_eq!(
            shown,
            [None, solid, solid, solid, solid, None, None, None],
            "{shown:?}"
        );
    }

    // REQ: OA-FLT-062
    #[test]
    fn an_update_that_is_not_judged_never_ends_an_alert() {
        let mut c = RouteConform::new(setup(), 4).unwrap();
        let mut source = all(&[7]);
        for second in 1..=2 {
            c.run(&[off(7, second)], &mut source);
        }
        assert_eq!(c.last().alerts, 1);
        // The association is lost: the track is not judged and the alert stands.
        let mut none = all(&[]);
        let marks = c.run(&[track(7, 3, 5_000_000)], &mut none);
        assert_eq!(marks.len(), 1);
        assert_eq!(c.last().alerts, 1);
        assert_eq!(c.not_judged(Reason::NoRoute), 1);
    }

    // REQ: OA-FLT-062
    #[test]
    fn a_track_that_leaves_takes_its_memory_and_an_update_seen_twice_is_judged_once() {
        let mut c = RouteConform::new(setup(), 4).unwrap();
        let mut source = all(&[7]);
        c.run(&[off(7, 1)], &mut source);
        c.run(&[off(7, 1)], &mut source);
        assert_eq!(
            source.routed.len(),
            1,
            "the same update is not judged twice"
        );
        c.run(&[], &mut source);
        assert!(c.slots.is_empty());
    }

    // REQ: OA-FLT-062
    #[test]
    fn the_slot_table_holds_no_more_than_the_profile_allows() {
        let mut c = RouteConform::new(setup(), 2).unwrap();
        let mut source = all(&[1, 2, 3]);
        c.run(&[off(1, 1), off(2, 1), off(3, 1)], &mut source);
        assert_eq!(c.table_full(), 1);
        assert_eq!(c.slots.len(), 2);
    }

    // REQ: OA-FLT-062
    #[test]
    fn a_setup_is_refused_by_name_and_the_gap_boundary_is_exact() {
        let ok = RouteConformSetup {
            work_cap: 4,
            gap_s: 5,
            ..setup()
        };
        // 20 tracks over a cap of 4 is a period of 5 s: the gap of 5 holds, 4 does not.
        assert!(ok.check(20).is_ok());
        assert_eq!(ok.period_s(20), 5);
        assert_eq!(ok.period_s(21), 6);
        assert_eq!(
            RouteConformSetup { gap_s: 4, ..ok }.check(20).unwrap_err(),
            SetupRefusal::GapBelowPeriod {
                period_s: 5,
                gap_s: 4
            }
        );
        assert_eq!(
            RouteConformSetup { work_cap: 0, ..ok }
                .check(20)
                .unwrap_err(),
            SetupRefusal::WorkCapZero
        );
        assert_eq!(
            RouteConformSetup { limit_mm: 0, ..ok }
                .check(20)
                .unwrap_err(),
            SetupRefusal::Policy(PolicyError::LimitNotPositive)
        );
        assert_eq!(
            RouteConformSetup {
                raise_after: 0,
                ..ok
            }
            .check(20)
            .unwrap_err(),
            SetupRefusal::Policy(PolicyError::RaiseCountZero)
        );
        assert!(SetupRefusal::GapBelowPeriod {
            period_s: 5,
            gap_s: 4
        }
        .text()
        .contains("--route-max-gap-s 4"));
        assert!(SetupRefusal::WorkCapZero.text().contains("work cap"));
    }

    // REQ: OA-FLT-062
    #[test]
    fn the_status_lines_name_the_alerts_and_the_flights_put_off_only_when_there_are_any() {
        let mut c = RouteConform::new(
            RouteConformSetup {
                work_cap: 1,
                ..setup()
            },
            3,
        )
        .unwrap();
        let mut source = all(&[1, 2, 3]);
        assert_eq!(c.status_lines(), ["ROUTE ALERTS 0"]);
        c.run(&[off(1, 1), off(2, 1), off(3, 1)], &mut source);
        assert_eq!(
            c.status_lines(),
            ["ROUTE ALERTS 0", "ROUTE CHECK 2 PUT OFF"]
        );
        let mut roomy = RouteConform::new(setup(), 3).unwrap();
        roomy.run(&[off(1, 1)], &mut source);
        assert_eq!(roomy.status_lines(), ["ROUTE ALERTS 0"]);
    }

    // REQ: OA-FLT-062
    #[test]
    fn a_doubtful_route_is_not_judged_with_its_reason_and_a_long_route_is_refused() {
        struct Doubt(RouteAssoc, usize);
        impl RouteSource for Doubt {
            fn associated(&mut self, _: u32) -> bool {
                true
            }
            fn route(&mut self, _: u32, scratch: &mut Vec<LatLon>) -> RouteAssoc {
                for _ in 0..self.1 {
                    scratch.push(LatLon::new(0.0, 0.0).unwrap());
                }
                self.0
            }
        }
        let mut c = RouteConform::new(setup(), 4).unwrap();
        c.run(&[off(1, 1)], &mut Doubt(RouteAssoc::Doubtful, 0));
        c.run(&[off(1, 2)], &mut Doubt(RouteAssoc::NoRoute, 0));
        assert_eq!(c.not_judged(Reason::RouteDoubtful), 1);
        assert_eq!(c.not_judged(Reason::NoRoute), 1);
        c.run(
            &[off(1, 3)],
            &mut Doubt(RouteAssoc::Route { version: 1 }, MAX_ROUTE_POINTS + 1),
        );
        assert_eq!(c.refused_too_long(), 1);
        c.run(
            &[off(1, 4)],
            &mut Doubt(RouteAssoc::Route { version: 1 }, MAX_ROUTE_POINTS),
        );
        assert_eq!(c.refused_too_long(), 1);
        assert_eq!(c.last().alerts, 0);
    }

    // REQ: OA-FLT-062
    #[test]
    fn reserved_bytes_cover_the_slots_candidates_and_scratch() {
        let c = RouteConform::new(setup(), 10).unwrap();
        let slot = core::mem::size_of::<Slot>() + 4;
        let floor = 10 * slot + 10 * 24 + SCRATCH_POINTS * core::mem::size_of::<LatLon>();
        assert!(c.reserved_bytes() >= floor);
        assert_eq!(reason_index(Reason::GeometryFailed), REASONS - 1);
    }

    // REQ: OA-FLT-062
    #[test]
    fn the_settings_are_logged_as_record_24_with_exact_bytes() {
        let (tag, body) = crate::input_log::encode_input(
            &crate::input_log::LogInput::EnableRouteConform(RouteConformSetup {
                limit_mm: 0x0102_0304,
                raise_after: 5,
                clear_after: 6,
                gap_s: 0x0A0B_0C0D,
                work_cap: 0x0E0F,
            }),
        )
        .unwrap();
        assert_eq!(tag, 24);
        let mut want = Vec::new();
        want.extend_from_slice(&0x0102_0304u32.to_le_bytes());
        want.extend_from_slice(&[5, 6]);
        want.extend_from_slice(&0x0A0B_0C0Du32.to_le_bytes());
        want.extend_from_slice(&0x0E0Fu16.to_le_bytes());
        assert_eq!(body, want);
    }
}

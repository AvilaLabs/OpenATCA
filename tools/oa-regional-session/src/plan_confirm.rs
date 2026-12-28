//! The position check of a code join (OA-FLT-084). A flight plan joined to a track by its assigned
//! beacon code (OA-FLT-083) is CONFIRMED only when the track is where the plan expects it: on the
//! plan's resolved route within [`CORRIDOR_M`], or, when the route is not resolved, within
//! [`AIRPORT_M`] of the departure or the arrival airport as the flight's phase allows, and, where
//! the plan states a level, at that level or moving toward it. A confirmed join makes the plan the
//! track's drawn plan and lets route and level conformance judge it, as an address join does; an
//! unconfirmed one only keeps the conflict alert's question answered.
//!
//! Shell, no clock and no random choice: a confirmation is a function of the plan, its route, the
//! airports and the track at one cutoff, and is made again at each cutoff, so a join that leaves
//! the corridor is unconfirmed at once. Every table is reserved once; a cutoff allocates nothing
//! (OA-REG-081).

use std::collections::{BTreeMap, BTreeSet};

use oa_airspace::core::model::{self, Model};
use oa_geo::LatLon;

use crate::plan_join::CodeJoin;

/// The half-width of the corridor about a resolved route inside which a track counts as on it,
/// metres: 10 NM. Ours. No public ERAM or STARS description or order gives a distance for it:
/// JO 7110.65BB's radar separation minima are about two aircraft, not about an aircraft and its
/// filed route, and the lateral limit of the route conformance (OA-FLT-059) is a number the run
/// gives and may be as tight as one mile. The corridor is wide on purpose: aircraft are cleared
/// direct and vectored off the filed line all the time, and the check is to tell the plan's aircraft
/// from a stranger, not to judge conformance (which a confirmed join then enables with its own
/// limit). 10 NM was chosen with the measurement of OA-FLT-084.
pub const CORRIDOR_M: f64 = 18_520.0;

/// How near the departure or arrival airport a track must be, metres, when the plan has no
/// resolved route: 30 NM. Ours, for the same reason as [`CORRIDOR_M`] and chosen with the same
/// measurement; it is the reach of a terminal area, so a track climbing out or descending in is
/// inside it.
pub const AIRPORT_M: f64 = 55_560.0;

/// A vertical rate of at least this many feet a minute, up or down, is a climb or a descent that
/// the level check lets move toward the plan's level. Ours: the 300 ft tolerance of the level
/// (ICAO Doc 4444 8.5.5.2.1, as OA-DSP-118 has it) in one minute.
pub const MOVING_FPM: i32 = 300;

/// The altitude and rate of a track the surveillance does not know.
const UNKNOWN: i32 = i32::MIN;

/// The lateral distance buckets of the measurement, upper edges in metres (2, 5, 10, 20, 40 and 80
/// NM), then one for farther and one for a plan with no resolved route to measure from.
pub const BUCKET_EDGES_M: [f64; 6] = [3_704.0, 9_260.0, 18_520.0, 37_040.0, 74_080.0, 148_160.0];
pub const BUCKETS: usize = 8;

/// What the check found of a code join at one cutoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Confirmed: within the corridor of the resolved route.
    OnRoute,
    /// Confirmed: no resolved route, within reach of the departure or the arrival airport.
    NearAirport,
    /// The plan is not active or departed, or is no longer the plan of the join.
    NotFlying,
    /// The plan's own flight data is too old for the plan to be drawn (as for an address join).
    NotFresh,
    /// The track has no position the check can use.
    NoPosition,
    /// No resolved route and no airport of the plan has a known position.
    NoReference,
    /// Outside the corridor of the resolved route.
    Outside,
    /// No resolved route, and too far from every airport the phase allows.
    Far,
    /// Where the plan expects the track, but not at a level the plan states.
    Altitude,
    /// Where the plan expects the track, but the track says another flight's name (OA-FLT-093).
    OtherName,
    /// Where the plan expects the track, which has said no name for too short a time to be taken
    /// for one that says none (OA-FLT-093).
    NoNameYet,
}

/// The number of [`Outcome`] values.
pub const OUTCOMES: usize = 11;

impl Outcome {
    pub const ALL: [Outcome; OUTCOMES] = [
        Outcome::OnRoute,
        Outcome::NearAirport,
        Outcome::NotFlying,
        Outcome::NotFresh,
        Outcome::NoPosition,
        Outcome::NoReference,
        Outcome::Outside,
        Outcome::Far,
        Outcome::Altitude,
        Outcome::OtherName,
        Outcome::NoNameYet,
    ];

    /// Whether the code join is confirmed.
    pub fn confirmed(self) -> bool {
        matches!(self, Outcome::OnRoute | Outcome::NearAirport)
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&o| o == self).unwrap_or(0)
    }

    pub fn name(self) -> &'static str {
        match self {
            Outcome::OnRoute => "on the route",
            Outcome::NearAirport => "near an airport",
            Outcome::NotFlying => "plan not flying",
            Outcome::NotFresh => "plan not fresh",
            Outcome::NoPosition => "no position",
            Outcome::NoReference => "no route or airport",
            Outcome::Outside => "outside the corridor",
            Outcome::Far => "far from the airports",
            Outcome::Altitude => "level not the plan's",
            Outcome::OtherName => "another name",
            Outcome::NoNameYet => "no name yet",
        }
    }
}

/// What the track shows. `altitude_ft` and `rate_fpm` are `i32::MIN` when unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub altitude_ft: i32,
    pub rate_fpm: i32,
}

/// What the plan expects.
#[derive(Clone, Copy, Debug)]
pub struct Expect<'a> {
    /// The plan's resolved route, when it has one the session trusts.
    pub route: Option<&'a [LatLon]>,
    pub departure: Option<LatLon>,
    pub arrival: Option<LatLon>,
    /// The plan's state (`oa_flight::ST_*`).
    pub state: u8,
    /// The assigned and the interim level the plan states as one level each, feet.
    pub levels: (Option<i32>, Option<i32>),
}

/// The check's answer: the outcome, and the track's distance from the resolved route in metres
/// when one was measured (saturating).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Judged {
    pub outcome: Outcome,
    pub route_m: Option<u32>,
}

/// Where the track is against what the plan expects, and whether it is at a level the plan allows.
/// The order is the order of the outcomes: the plan is flying, the track has a position, the
/// position is on the route or near an airport, the level fits.
pub fn judge(seen: Seen, expect: &Expect<'_>) -> Judged {
    let said = |outcome, route_m| Judged { outcome, route_m };
    if !matches!(expect.state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED) {
        return said(Outcome::NotFlying, None);
    }
    let Some(at) = LatLon::new(f64::from(seen.lat_e7) / 1e7, f64::from(seen.lon_e7) / 1e7).ok()
    else {
        return said(Outcome::NoPosition, None);
    };
    let ell = oa_geo::wgs84();
    let mut route_m = None;
    let airport = |ell: &oa_geo::Ellipsoid| {
        // The airports the phase allows. A flight not known to have departed is by its departure
        // airport; one that has, by either end.
        let airports = match expect.state {
            oa_flight::ST_ACTIVE => [expect.departure, None],
            _ => [expect.departure, expect.arrival],
        };
        let mut known = false;
        let mut near = false;
        for point in airports.into_iter().flatten() {
            known = true;
            near |= ell
                .inverse(at, point)
                .is_ok_and(|inv| inv.distance_m <= AIRPORT_M);
        }
        (known, near)
    };
    let place = match expect
        .route
        .and_then(|route| oa_route_conform::nearest_on_route(&ell, route, at))
    {
        Some(near) => {
            route_m = Some(metres(near.distance_m));
            if near.distance_m <= CORRIDOR_M {
                Outcome::OnRoute
            } else if near.place != oa_route_conform::Place::Along && airport(&ell).1 {
                // The route is the part of the filed route between the SID and STAR the snapshot
                // lacks and the legs from and to the airports (the route, a prefix or suffix of the
                // filed one): a track beyond either end of it is by the airport it is leaving or
                // approaching, and nowhere else is judged.
                Outcome::NearAirport
            } else {
                Outcome::Outside
            }
        }
        // The route is not resolved (none, doubtful, or one the library will not measure): the
        // airports the phase allows.
        None => match airport(&ell) {
            (false, _) => Outcome::NoReference,
            (true, true) => Outcome::NearAirport,
            (true, false) => Outcome::Far,
        },
    };
    if place.confirmed() && !level_fits(seen.altitude_ft, seen.rate_fpm, expect.levels) {
        return said(Outcome::Altitude, route_m);
    }
    said(place, route_m)
}

/// Whether a track at `altitude_ft` with vertical rate `rate_fpm` fits the levels the plan states:
/// at one within the tolerance of ICAO Doc 4444 8.5.5.2.1 (200 ft from FL290 to FL410, 300 ft
/// elsewhere, as OA-DSP-118 has it), or climbing from below one or descending from above one. A
/// plan that states no level, or a track with no altitude, is not contradicted.
fn level_fits(altitude_ft: i32, rate_fpm: i32, levels: (Option<i32>, Option<i32>)) -> bool {
    if altitude_ft == UNKNOWN {
        return true;
    }
    let mut stated = false;
    for level in [levels.0, levels.1].into_iter().flatten() {
        stated = true;
        if altitude_ft.abs_diff(level)
            <= oa_track_core::alt_conform::alt_conform_tolerance_ft(level)
        {
            return true;
        }
        if rate_fpm != UNKNOWN
            && ((rate_fpm >= MOVING_FPM && altitude_ft < level)
                || (rate_fpm <= -MOVING_FPM && altitude_ft > level))
        {
            return true;
        }
    }
    !stated
}

/// How long a track says no callsign before it is taken for one that says none (OA-FLT-093).
pub const NAME_WAIT_NS: i64 = 30_000_000_000;

fn metres(distance_m: f64) -> u32 {
    if distance_m.is_finite() && distance_m >= 0.0 {
        // Saturating by the cast: a distance past `u32::MAX` metres is no nearer than that.
        distance_m as u32
    } else {
        u32::MAX
    }
}

/// The distance bucket of a lateral distance (see [`BUCKET_EDGES_M`]); the last is no distance.
pub fn bucket_of(route_m: Option<u32>) -> usize {
    match route_m {
        None => BUCKETS - 1,
        Some(m) => BUCKET_EDGES_M
            .iter()
            .position(|&edge| f64::from(m) <= edge)
            .unwrap_or(BUCKETS - 2),
    }
}

/// The airports of the adaptation by the identifier a flight plan names them with (the ICAO
/// identifier and the FAA one), sorted, built once. An identifier two airports of different
/// position share is left out: it names no airport.
pub struct AirportIndex {
    rows: Vec<([u8; 12], i32, i32)>,
}

impl AirportIndex {
    pub fn from_model(model: &Model) -> Self {
        let points = &model.points;
        let mut rows: Vec<([u8; 12], i32, i32)> = Vec::new();
        for row in 0..points.kind.len() {
            if points.kind.get(row) != Some(&model::point_kind::AIRPORT) {
                continue;
            }
            let (Some(&lat), Some(&lon)) = (points.lat.get(row), points.lon.get(row)) else {
                continue;
            };
            if lat == model::POS_NONE || lon == model::POS_NONE {
                continue;
            }
            for names in [&points.ident, &points.alt_ident] {
                let Some(text) = names
                    .get(row)
                    .and_then(|&ix| model::str_at(&model.strings, ix))
                else {
                    continue;
                };
                if let Some(key) = label(text.as_bytes()) {
                    rows.push((key, lat, lon));
                }
            }
        }
        rows.sort_unstable();
        rows.dedup();
        // An identifier left with two positions names no airport.
        let mut keep: Vec<([u8; 12], i32, i32)> = Vec::with_capacity(rows.len());
        let mut at = 0;
        while let Some(&(key, ..)) = rows.get(at) {
            let end = at
                + rows
                    .get(at..)
                    .map_or(0, |rest| rest.iter().take_while(|r| r.0 == key).count());
            if end - at == 1 {
                keep.extend(rows.get(at..end).unwrap_or_default());
            }
            at = end;
        }
        Self { rows: keep }
    }

    /// Bytes the index holds.
    pub fn reserved_bytes(&self) -> usize {
        self.rows
            .capacity()
            .saturating_mul(core::mem::size_of::<([u8; 12], i32, i32)>())
    }

    /// The place of the airport a plan names with `name` (12 bytes, zero padded); none when the
    /// adaptation does not hold it or holds two.
    pub fn find(&self, name: &[u8; 12]) -> Option<LatLon> {
        let at = self.rows.binary_search_by_key(name, |r| r.0).ok()?;
        let &(_, lat, lon) = self.rows.get(at)?;
        LatLon::new(f64::from(lat) / 1e7, f64::from(lon) / 1e7).ok()
    }
}

/// An identifier as the 12 zero-padded bytes of a flight plan's airport field; none for an empty or
/// longer text.
fn label(text: &[u8]) -> Option<[u8; 12]> {
    if text.is_empty() || text.len() > 12 {
        return None;
    }
    let mut out = [0u8; 12];
    out.get_mut(..text.len())?.copy_from_slice(text);
    Some(out)
}

/// One row of the cutoff's table: a code join, or (for the measurement) a pick the plan's own
/// address refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: u32,
    pub slot: u32,
    pub gufi: u128,
    /// The plan's own address names this track.
    pub agrees: bool,
    /// A refused pick, never a join.
    pub pick: bool,
    /// What the check found at this cutoff; none until the track is looked at.
    pub judged: Option<Judged>,
    /// Where an agreeing join stood against its resolved route, noted only for a run that tallies.
    pub far: Option<FarNote>,
}

/// Where a track stood against the resolved route of the plan its address agrees with, noted for
/// the agreeing joins that sit outside the corridor (a run's tally only: the diagnosis of why).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FarNote {
    /// The route's points, its number (the first 8 bytes of the text's digest), its first and last
    /// point as degrees times 1e7.
    pub points: u16,
    pub version: u64,
    pub first: (i32, i32),
    pub last: (i32, i32),
    /// The track as degrees times 1e7, and its level.
    pub track: (i32, i32),
    pub altitude_ft: i32,
    /// Where on the route the nearest point is: 0 behind the first leg, 1 along, 2 beyond the last;
    /// and its candidate (`2 j` point `j`, `2 i + 1` inside leg `i`).
    pub place: u8,
    pub candidate: u16,
    pub distance_m: u32,
}

/// What a run saw of one agreeing plan that sat outside the corridor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FarPlan {
    /// Track-cutoffs outside the corridor.
    pub frames: u32,
    /// The track (its address) and the note at the largest distance.
    pub address: u32,
    pub farthest: FarNote,
    /// The smallest distance, metres.
    pub nearest_m: u32,
}

/// What one cutoff found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConfirmFrame {
    /// Code joins at the cutoff.
    pub code_joins: u32,
    /// Of them, confirmed.
    pub confirmed: u32,
    /// Of them, not confirmed (the ones not looked at included).
    pub unconfirmed: u32,
    /// Code joins not looked at (no row for the track this cutoff).
    pub not_checked: u32,
    /// Joins confirmed at the cutoff before and unconfirmed now: the track left the corridor, or
    /// the plan or the level stopped fitting.
    pub left: u32,
    /// Joins by outcome ([`Outcome::index`]).
    pub by_outcome: [u32; OUTCOMES],
}

/// What a run's cutoffs found, over the run. A7.2: cold record, kept only when the run asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmTally {
    /// Cutoffs with at least one code join looked at.
    pub frames: u64,
    /// Plans confirmed at some cutoff, and plans not confirmed at some cutoff.
    pub confirmed_plans: BTreeSet<u128>,
    pub unconfirmed_plans: BTreeSet<u128>,
    /// Plans whose join left the corridor (was confirmed, then not, with the join standing).
    pub left_plans: BTreeSet<u128>,
    pub left: u64,
    /// Track-cutoffs by outcome.
    pub by_outcome: [u64; OUTCOMES],
    /// Plans whose address and code agree, confirmed at some cutoff.
    pub agree_confirmed: BTreeSet<u128>,
    /// Track-cutoffs of agreeing joins: confirmed, all.
    pub agree_frames: [u64; 2],
    /// Picks the plan's own address refused (plan, track) that the check would have confirmed at
    /// some cutoff, and their track-cutoffs: confirmed, all.
    pub disagree_confirmed: BTreeSet<(u128, u32)>,
    pub disagree_frames: [u64; 2],
    /// Distance of the track from the resolved route, in [`BUCKETS`] buckets, for agreeing joins
    /// and for refused picks.
    pub agree_buckets: [u64; BUCKETS],
    pub disagree_buckets: [u64; BUCKETS],
    /// Each plan's code-join track-cutoffs by outcome, to say why a plan was never confirmed.
    pub plan_outcomes: BTreeMap<u128, [u32; OUTCOMES]>,
    /// Each agreeing plan that sat outside the corridor, for the diagnosis of why.
    pub far_plans: BTreeMap<u128, FarPlan>,
    /// The time of the cutoff being counted, set by the join of the same cutoff.
    pub now_ns: i64,
    /// Where a confirmed code join put each plan, and where the check confirmed a refused pick.
    pub joined_spans: crate::plan_join::Spans,
    pub refused_spans: crate::plan_join::Spans,
}

impl Default for ConfirmTally {
    fn default() -> Self {
        Self {
            frames: 0,
            confirmed_plans: BTreeSet::new(),
            unconfirmed_plans: BTreeSet::new(),
            left_plans: BTreeSet::new(),
            left: 0,
            by_outcome: [0; OUTCOMES],
            agree_confirmed: BTreeSet::new(),
            agree_frames: [0; 2],
            disagree_confirmed: BTreeSet::new(),
            disagree_frames: [0; 2],
            agree_buckets: [0; BUCKETS],
            disagree_buckets: [0; BUCKETS],
            plan_outcomes: BTreeMap::new(),
            far_plans: BTreeMap::new(),
            now_ns: 0,
            joined_spans: crate::plan_join::Spans::default(),
            refused_spans: crate::plan_join::Spans::default(),
        }
    }
}

/// The table of a cutoff's code joins and what the check made of each, and the memory of which were
/// confirmed at the cutoff before. Reserved at the track capacity.
pub struct CodeConfirm {
    rows: Vec<Row>,
    /// The joins (track, plan) confirmed at the last cutoff that looked at the tracks, sorted.
    previous: Vec<(u32, u128)>,
    /// The points of the plan's route being checked, reserved once.
    scratch: Vec<LatLon>,
    last: ConfirmFrame,
}

impl CodeConfirm {
    /// A table with room for `max_tracks` rows and the route conformance's scratch.
    pub fn new(max_tracks: usize) -> Self {
        Self {
            rows: Vec::with_capacity(max_tracks),
            previous: Vec::with_capacity(max_tracks),
            scratch: Vec::with_capacity(crate::route_conform::SCRATCH_POINTS),
            last: ConfirmFrame::default(),
        }
    }

    /// Bytes the table reserves.
    pub fn reserved_bytes(&self) -> usize {
        self.rows
            .capacity()
            .saturating_mul(core::mem::size_of::<Row>())
            + self
                .previous
                .capacity()
                .saturating_mul(core::mem::size_of::<(u32, u128)>())
            + self
                .scratch
                .capacity()
                .saturating_mul(core::mem::size_of::<LatLon>())
    }

    /// What the newest cutoff found.
    pub fn last(&self) -> ConfirmFrame {
        self.last
    }

    /// Starts a cutoff: one row for each code join and each refused pick, in track order. Both
    /// lists come sorted by track.
    pub fn begin(&mut self, joins: &[CodeJoin], refused: &[CodeJoin]) {
        self.rows.clear();
        self.rows.extend(joins.iter().map(|j| row_of(j, false)));
        self.rows.extend(refused.iter().map(|j| row_of(j, true)));
        self.rows.sort_unstable_by_key(|r| (r.key, r.pick));
    }

    /// The row of the track, if it has a join or a pick; its place for [`Self::record`].
    pub fn find(&self, key: u32) -> Option<(usize, Row)> {
        let at = self.rows.partition_point(|r| r.key < key);
        let row = *self.rows.get(at)?;
        (row.key == key).then_some((at, row))
    }

    /// Takes the route scratch for a check; hand it back with [`Self::put_scratch`].
    pub fn take_scratch(&mut self) -> Vec<LatLon> {
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        scratch
    }

    pub fn put_scratch(&mut self, scratch: Vec<LatLon>) {
        self.scratch = scratch;
    }

    /// Records what the check found for the row at `at`.
    pub fn record(&mut self, at: usize, judged: Judged) {
        if let Some(row) = self.rows.get_mut(at) {
            row.judged = Some(judged);
        }
    }

    /// Notes where the agreeing join of the row at `at` stood against its route.
    pub fn record_far(&mut self, at: usize, note: FarNote) {
        if let Some(row) = self.rows.get_mut(at) {
            row.far = Some(note);
        }
    }

    /// Ends the cutoff: counts the joins by outcome, the confirmed ones that are not any more, and
    /// remembers the confirmed ones. A cutoff that looked at no track (the frame had none to show)
    /// leaves the memory and the run's tally as they were.
    pub fn finish(&mut self, tally: Option<&mut ConfirmTally>) -> ConfirmFrame {
        let mut f = ConfirmFrame::default();
        let looked = self.rows.iter().any(|r| r.judged.is_some());
        for row in self.rows.iter().filter(|r| !r.pick) {
            f.code_joins += 1;
            match row.judged {
                Some(judged) if judged.outcome.confirmed() => {
                    f.confirmed += 1;
                    if let Some(n) = f.by_outcome.get_mut(judged.outcome.index()) {
                        *n += 1;
                    }
                }
                Some(judged) => {
                    f.unconfirmed += 1;
                    if let Some(n) = f.by_outcome.get_mut(judged.outcome.index()) {
                        *n += 1;
                    }
                    let was = self.previous.binary_search(&(row.key, row.gufi)).is_ok();
                    f.left += u32::from(was);
                }
                None => {
                    f.not_checked += 1;
                    f.unconfirmed += 1;
                }
            }
        }
        if looked {
            if let Some(t) = tally {
                self.note(&f, t);
            }
            self.previous.clear();
            self.previous.extend(
                self.rows
                    .iter()
                    .filter(|r| !r.pick && r.judged.is_some_and(|j| j.outcome.confirmed()))
                    .map(|r| (r.key, r.gufi)),
            );
            self.previous.sort_unstable();
        }
        self.last = f;
        f
    }

    /// Adds the cutoff to the run's tally.
    fn note(&self, f: &ConfirmFrame, t: &mut ConfirmTally) {
        t.frames += 1;
        t.left += u64::from(f.left);
        for row in &self.rows {
            let Some(judged) = row.judged else { continue };
            let confirmed = judged.outcome.confirmed();
            let bucket = bucket_of(judged.route_m);
            if confirmed {
                let spans = if row.pick {
                    &mut t.refused_spans
                } else {
                    &mut t.joined_spans
                };
                spans.add(row.gufi, row.key, t.now_ns);
            }
            if row.pick {
                t.disagree_frames[0] += u64::from(confirmed);
                t.disagree_frames[1] += 1;
                if let Some(at) = t.disagree_buckets.get_mut(bucket) {
                    *at += 1;
                }
                if confirmed {
                    t.disagree_confirmed.insert((row.gufi, row.key));
                }
                continue;
            }
            if let Some(at) = t.by_outcome.get_mut(judged.outcome.index()) {
                *at += 1;
            }
            if let Some(at) = t
                .plan_outcomes
                .entry(row.gufi)
                .or_default()
                .get_mut(judged.outcome.index())
            {
                *at += 1;
            }
            if confirmed {
                t.confirmed_plans.insert(row.gufi);
            } else {
                t.unconfirmed_plans.insert(row.gufi);
                if self.previous.binary_search(&(row.key, row.gufi)).is_ok() {
                    t.left_plans.insert(row.gufi);
                }
            }
            if let (true, Some(note)) = (row.agrees, row.far) {
                t.far_plans
                    .entry(row.gufi)
                    .and_modify(|p| {
                        p.frames += 1;
                        p.nearest_m = p.nearest_m.min(note.distance_m);
                        if note.distance_m > p.farthest.distance_m {
                            p.farthest = note;
                            p.address = row.key;
                        }
                    })
                    .or_insert(FarPlan {
                        frames: 1,
                        address: row.key,
                        farthest: note,
                        nearest_m: note.distance_m,
                    });
            }
            if row.agrees {
                t.agree_frames[0] += u64::from(confirmed);
                t.agree_frames[1] += 1;
                if let Some(at) = t.agree_buckets.get_mut(bucket) {
                    *at += 1;
                }
                if confirmed {
                    t.agree_confirmed.insert(row.gufi);
                }
            }
        }
    }
}

fn row_of(join: &CodeJoin, pick: bool) -> Row {
    Row {
        key: join.key,
        slot: join.slot,
        gufi: join.gufi,
        agrees: join.agrees,
        pick,
        judged: None,
        far: None,
    }
}

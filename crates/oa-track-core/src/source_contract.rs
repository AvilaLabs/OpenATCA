//! The contract every surveillance source keeps before the tracker's [`crate::types::Measurement`]
//! (`docs/core-api/SOURCE_CONTRACT.md`, OA-TRK-461 to OA-TRK-469). Core (pure): counters, a feed
//! state machine and the conformance check; no clock of its own, no I/O.
//!
//! A source decodes its input within stated bounds, and every input it receives is either admitted
//! (it gives a time of applicability and a sensor identity) or refused with one named reason; the
//! counts are kept per sensor and `received == admitted + the sum of the refusals` holds for every
//! sensor. Each sensor has a feed state ([`SourceFeed`]) moved by a stated rule ([`FeedRule`]).
//! [`conform`] is the one test every source's own tests call with their own cases.
//!
//! **Sensor identities.** Radar sites are numbered from 0 by their place in the site table (at
//! most 4,096 sites). ADS-B reports take an identity by the kind of source that sent them
//! ([`ReportKind`]), from [`SENSOR_ADSB_BASE`] up, so no report shares an identity (and with it a
//! pool, a confirmation bucket or a share) with a radar. Multilateration target reports of a
//! wide area multilateration system (CAT020) are the last kind, [`ReportKind::Wam`].

use alloc::vec::Vec;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

/// The sensor of an input that names none (a record from a site not in the table, a row too short
/// to read). Counted under this identity, never under a real sensor's.
pub const NO_SENSOR: u16 = u16::MAX;

/// The first sensor identity of an ADS-B kind. Radar site tables hold at most 4,096 sites, numbered
/// from 0, so every identity from here up is clear of them.
pub const SENSOR_ADSB_BASE: u16 = 4096;

/// How many kinds of position-report source there are (the ADS-B kinds and the multilateration
/// system).
pub const REPORT_KINDS: usize = 6;

/// The kind of source a position report came from: for an ADS-B report, read from the readsb
/// source byte (`oa_track::report_kind_of_source`); a multilateration system's report (CAT020)
/// is [`ReportKind::Wam`]. Each kind is its own sensor to the tracker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReportKind {
    /// Received from the aircraft's own ADS-B transmission (`adsb_icao`, `adsb_icao_nt`,
    /// `adsb_other`), and a file with no source column.
    Direct = 0,
    /// Rebroadcast by ADS-R (`adsr_icao`, `adsr_other`).
    Adsr = 1,
    /// Rebroadcast by TIS-B (`tisb_icao`, `tisb_trackfile`, `tisb_other`).
    Tisb = 2,
    /// Multilateration (`mlat`).
    Mlat = 3,
    /// Any other source type (ADS-C, Mode S, Mode A/C, other, unknown): tracked, never as ADS-B.
    Other = 4,
    /// A wide area multilateration system's target report (CAT020), with its own status
    /// messages (CAT019) for the feed state.
    Wam = 5,
}

impl ReportKind {
    /// Every kind, in index order.
    pub const ALL: [ReportKind; REPORT_KINDS] = [
        ReportKind::Direct,
        ReportKind::Adsr,
        ReportKind::Tisb,
        ReportKind::Mlat,
        ReportKind::Other,
        ReportKind::Wam,
    ];

    /// The place of the kind in a table of kinds.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The kind at `index`, or `None` past the last.
    pub const fn from_index(index: u8) -> Option<ReportKind> {
        match index {
            0 => Some(ReportKind::Direct),
            1 => Some(ReportKind::Adsr),
            2 => Some(ReportKind::Tisb),
            3 => Some(ReportKind::Mlat),
            4 => Some(ReportKind::Other),
            5 => Some(ReportKind::Wam),
            _ => None,
        }
    }

    /// The sensor identity the tracker is given for reports of this kind.
    pub const fn sensor(self) -> u16 {
        SENSOR_ADSB_BASE + self as u16
    }

    /// The kind whose sensor identity is `sensor`.
    pub const fn of_sensor(sensor: u16) -> Option<ReportKind> {
        if sensor < SENSOR_ADSB_BASE {
            return None;
        }
        // The difference is below 6 or the index is refused.
        let d = sensor - SENSOR_ADSB_BASE;
        if d > 255 {
            return None;
        }
        ReportKind::from_index(d as u8)
    }

    /// The short name of the kind, as the counts and the contract document spell it.
    pub const fn name(self) -> &'static str {
        match self {
            ReportKind::Direct => "adsb",
            ReportKind::Adsr => "adsr",
            ReportKind::Tisb => "tisb",
            ReportKind::Mlat => "mlat",
            ReportKind::Other => "other",
            ReportKind::Wam => "wam",
        }
    }
}

/// The feed state of one sensor or receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFeed {
    /// Nothing has been received from it.
    Unseen,
    /// It delivers, and the last judged window did not refuse too much of it.
    Up,
    /// It delivers, but the last judged window refused more than [`FeedRule::degraded_percent`]
    /// of what it sent (or inputs arrive and none has been admitted yet).
    Degraded,
    /// Nothing admitted for more than [`FeedRule::loss_ns`].
    Lost,
}

impl SourceFeed {
    /// The word a feed line and a report use.
    pub const fn name(self) -> &'static str {
        match self {
            SourceFeed::Unseen => "UNSEEN",
            SourceFeed::Up => "UP",
            SourceFeed::Degraded => "DEGRADED",
            SourceFeed::Lost => "LOST",
        }
    }
}

/// The rule that moves a [`SourceFeed`]. Plain record (A1); A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedRule {
    /// Lost when more than this long has passed since the last admitted input (or, with none
    /// admitted yet, since the first received), ns.
    pub loss_ns: i64,
    /// Length of a judged window, ns; windows follow one another from the sensor's first input.
    pub window_ns: i64,
    /// A window is degraded when more than this percent of its inputs were refused.
    pub degraded_percent: u8,
    /// A window with fewer inputs than this is not judged (it keeps the last judgement).
    pub min_window: u32,
}

#[derive(Clone, Copy, Debug)]
struct FeedRow {
    sensor: u16,
    first_ns: i64,
    /// The newest admitted input's time, or `i64::MIN`.
    admitted_ns: i64,
    window_start_ns: i64,
    window_received: u32,
    window_refused: u32,
    degraded: bool,
}

/// Feed states of the sensors of one source, by [`FeedRule`].
#[derive(Clone, Debug)]
pub struct FeedTracker {
    rule: FeedRule,
    rows: Vec<FeedRow>,
}

impl FeedTracker {
    /// A tracker with no sensor seen.
    pub fn new(rule: FeedRule) -> Self {
        FeedTracker {
            rule,
            rows: Vec::new(),
        }
    }

    /// The rule.
    pub fn rule(&self) -> FeedRule {
        self.rule
    }

    /// Notes one input of `sensor` at `at_ns` (the time the source received it), admitted or
    /// refused. Windows that have ended are judged first.
    pub fn note(&mut self, sensor: u16, at_ns: i64, admitted: bool) {
        let rule = self.rule;
        if !self.rows.iter().any(|r| r.sensor == sensor) {
            self.rows.push(FeedRow {
                sensor,
                first_ns: at_ns,
                admitted_ns: i64::MIN,
                window_start_ns: at_ns,
                window_received: 0,
                window_refused: 0,
                degraded: false,
            });
        }
        let Some(row) = self.rows.iter_mut().find(|r| r.sensor == sensor) else {
            return;
        };
        roll(row, &rule, at_ns);
        row.window_received = row.window_received.saturating_add(1);
        if admitted {
            row.admitted_ns = row.admitted_ns.max(at_ns);
        } else {
            row.window_refused = row.window_refused.saturating_add(1);
        }
    }

    /// The state of `sensor` at `now_ns`.
    pub fn state(&self, sensor: u16, now_ns: i64) -> SourceFeed {
        let Some(row) = self.rows.iter().find(|r| r.sensor == sensor) else {
            return SourceFeed::Unseen;
        };
        let last = if row.admitted_ns == i64::MIN {
            row.first_ns
        } else {
            row.admitted_ns
        };
        if now_ns.saturating_sub(last) > self.rule.loss_ns {
            SourceFeed::Lost
        } else if row.admitted_ns == i64::MIN || row.degraded {
            SourceFeed::Degraded
        } else {
            SourceFeed::Up
        }
    }

    /// The sensors seen, in the order first seen.
    pub fn sensors(&self) -> impl Iterator<Item = u16> + '_ {
        self.rows.iter().map(|r| r.sensor)
    }
}

/// Appends what `feeds` has seen of each sensor; the rule is the holder's.
pub fn feed_tracker_encode(feeds: &FeedTracker, enc: &mut Enc) {
    let FeedTracker { rule: _, rows } = feeds;
    enc.usize(rows.len());
    for row in rows {
        let FeedRow {
            sensor,
            first_ns,
            admitted_ns,
            window_start_ns,
            window_received,
            window_refused,
            degraded,
        } = *row;
        enc.u16(sensor);
        enc.i64(first_ns);
        enc.i64(admitted_ns);
        enc.i64(window_start_ns);
        enc.u32(window_received);
        enc.u32(window_refused);
        enc.bool(degraded);
    }
}

/// Reads into `feeds` what [`feed_tracker_encode`] wrote: at most `max` sensors, none twice.
pub fn feed_tracker_decode(
    feeds: &mut FeedTracker,
    max: usize,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let count = dec.len(max, "feeds")?;
    feeds.rows.clear();
    for _ in 0..count {
        let row = FeedRow {
            sensor: dec.u16()?,
            first_ns: dec.i64()?,
            admitted_ns: dec.i64()?,
            window_start_ns: dec.i64()?,
            window_received: dec.u32()?,
            window_refused: dec.u32()?,
            degraded: dec.bool()?,
        };
        for held in &feeds.rows {
            refuse_unless(held.sensor != row.sensor, "feeds")?;
        }
        feeds.rows.push(row);
    }
    Ok(())
}

/// Judges the windows of `row` that have ended by `at_ns` and starts the one `at_ns` is in.
fn roll(row: &mut FeedRow, rule: &FeedRule, at_ns: i64) {
    if rule.window_ns <= 0 || at_ns.saturating_sub(row.window_start_ns) < rule.window_ns {
        return;
    }
    if row.window_received >= rule.min_window && row.window_received > 0 {
        let refused = u64::from(row.window_refused) * 100;
        let limit = u64::from(row.window_received) * u64::from(rule.degraded_percent);
        row.degraded = refused > limit;
    }
    // A gap of whole windows with no input is one judged window and a fresh start.
    let periods = at_ns.saturating_sub(row.window_start_ns) / rule.window_ns;
    row.window_start_ns = row
        .window_start_ns
        .saturating_add(periods.saturating_mul(rule.window_ns));
    row.window_received = 0;
    row.window_refused = 0;
}

/// What one sensor received, admitted and refused, the refusals by reason (the index into the
/// source's [`SourceCounts::names`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SensorTally {
    pub sensor: u16,
    pub received: u64,
    pub admitted: u64,
    pub refused: Vec<u64>,
}

impl SensorTally {
    /// All refusals of the sensor.
    pub fn refused_total(&self) -> u64 {
        self.refused.iter().fold(0u64, |a, &c| a.saturating_add(c))
    }

    /// `received == admitted + the sum of the refusals`.
    pub fn balanced(&self) -> bool {
        self.received == self.admitted.saturating_add(self.refused_total())
    }
}

/// The counts of one source, per sensor. A source keeps its own counters under their own names
/// and offers them as this (`contract_counts`), so the invariant is checked the same way for all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceCounts {
    names: &'static [&'static str],
    rows: Vec<SensorTally>,
}

impl SourceCounts {
    /// Counts with no sensor, for a source whose refusal reasons are `names`.
    pub fn new(names: &'static [&'static str]) -> Self {
        SourceCounts {
            names,
            rows: Vec::new(),
        }
    }

    /// The refusal reasons, in index order.
    pub fn names(&self) -> &'static [&'static str] {
        self.names
    }

    /// Applies `f` to the tally of `sensor`, which is made first if it is new.
    fn with_row(&mut self, sensor: u16, f: impl FnOnce(&mut SensorTally)) {
        if !self.rows.iter().any(|r| r.sensor == sensor) {
            self.rows.push(SensorTally {
                sensor,
                received: 0,
                admitted: 0,
                refused: alloc::vec![0; self.names.len()],
            });
        }
        if let Some(row) = self.rows.iter_mut().find(|r| r.sensor == sensor) {
            f(row);
        }
    }

    /// Counts one input of `sensor` received and admitted.
    pub fn note_admitted(&mut self, sensor: u16) {
        self.with_row(sensor, |row| {
            row.received = row.received.saturating_add(1);
            row.admitted = row.admitted.saturating_add(1);
        });
    }

    /// Counts one input of `sensor` received and refused for `reason` (an index into
    /// [`Self::names`]). A reason past the last is counted under the last, so no input is lost
    /// from the balance.
    pub fn note_refused(&mut self, sensor: u16, reason: usize) {
        let last = self.names.len().saturating_sub(1);
        self.with_row(sensor, |row| {
            row.received = row.received.saturating_add(1);
            if let Some(c) = row.refused.get_mut(reason.min(last)) {
                *c = c.saturating_add(1);
            }
        });
    }

    /// Adds a sensor's counts as a source keeps them: `refused` is by reason in the order of
    /// [`Self::names`] (a shorter slice is padded with zeros, extra entries are ignored).
    pub fn add_tally(&mut self, sensor: u16, received: u64, admitted: u64, refused: &[u64]) {
        let n = self.names.len();
        self.with_row(sensor, |row| {
            row.received = row.received.saturating_add(received);
            row.admitted = row.admitted.saturating_add(admitted);
            for (slot, &c) in row.refused.iter_mut().zip(refused.iter().take(n)) {
                *slot = slot.saturating_add(c);
            }
        });
    }

    /// Adds every count of `other` (a source with the same refusal reasons) into these.
    pub fn merge(&mut self, other: &SourceCounts) {
        for t in &other.rows {
            self.add_tally(t.sensor, t.received, t.admitted, &t.refused);
        }
    }

    /// The counts of `sensor`.
    pub fn sensor(&self, sensor: u16) -> Option<&SensorTally> {
        self.rows.iter().find(|r| r.sensor == sensor)
    }

    /// Every sensor's counts, in the order first seen.
    pub fn sensors(&self) -> &[SensorTally] {
        &self.rows
    }

    /// The refusals of `sensor` for the reason named `name` (0 for none or an unknown name).
    pub fn refused_named(&self, sensor: u16, name: &str) -> u64 {
        let Some(at) = self.names.iter().position(|&n| n == name) else {
            return 0;
        };
        self.sensor(sensor)
            .and_then(|r| r.refused.get(at).copied())
            .unwrap_or(0)
    }

    /// Received, admitted and refused over every sensor.
    pub fn totals(&self) -> (u64, u64, u64) {
        self.rows.iter().fold((0, 0, 0), |(r, a, f), t| {
            (
                r.saturating_add(t.received),
                a.saturating_add(t.admitted),
                f.saturating_add(t.refused_total()),
            )
        })
    }

    /// Every sensor keeps `received == admitted + the sum of the refusals`.
    pub fn balanced(&self) -> bool {
        self.rows.iter().all(SensorTally::balanced)
    }
}

/// What a source gives the tracker for an admitted input: the time of applicability it set (Unix
/// ns, never the arrival time) and the sensor identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admission {
    pub toa_ns: i64,
    pub sensor: u16,
}

/// What a source did with one input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Admitted(Admission),
    /// Refused for the reason at index `reason` of the source's names; `sensor` is the sensor the
    /// input named, or [`NO_SENSOR`].
    Refused {
        sensor: u16,
        reason: usize,
    },
}

/// A source as [`conform`] drives it: the source's own decode and counting, behind this surface.
pub trait ContractSource {
    /// One input as the source receives it (a row, a record's fields, a block).
    type Input;

    /// The refusal reasons the source can give, in the order of its counts.
    fn names(&self) -> &'static [&'static str];

    /// Offers one input and says what became of it. The source counts it.
    fn offer(&mut self, input: &Self::Input) -> Verdict;

    /// The source's counts as the contract states them.
    fn counts(&self) -> SourceCounts;

    /// The feed state of `sensor` at `now_ns`.
    fn feed(&self, sensor: u16, now_ns: i64) -> SourceFeed;
}

/// An input at the edge of a bound (admitted) and the next one past it (refused).
#[derive(Clone, Debug)]
pub struct Bound<I> {
    pub name: &'static str,
    pub edge: I,
    pub edge_admits: Admission,
    pub past: I,
    pub past_refuses: usize,
}

/// One step of a feed script: offer the inputs, then ask `sensor`'s state at `now_ns`.
#[derive(Clone, Debug)]
pub struct FeedStep<I> {
    pub offer: Vec<I>,
    pub now_ns: i64,
    pub sensor: u16,
    pub expect: SourceFeed,
}

/// The cases a source's tests give [`conform`].
#[derive(Clone, Debug)]
pub struct Cases<I> {
    /// Valid inputs and what each is admitted as (the time of applicability and the sensor).
    pub exact: Vec<(I, Admission)>,
    /// One input for each refusal reason (every name must appear) and the reason's index.
    pub refusals: Vec<(I, usize)>,
    /// Arbitrary inputs (random, and real ones): the counts must balance over them.
    pub random: Vec<I>,
    /// Each bound at its edge and one past it.
    pub bounds: Vec<Bound<I>>,
    /// A script that takes a sensor from Unseen to Up, to Degraded or Lost, and back to Up. Empty
    /// only for a source with no feed state of its own.
    pub feed: Vec<FeedStep<I>>,
}

/// Which rule of the contract a source broke, and where. Plain data, so a test of any layer can
/// print it and the core formats nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// An exact input was not admitted as stated.
    ExactVerdict {
        case: usize,
        expected: Admission,
        got: Verdict,
    },
    /// An exact input was admitted but not counted as one admitted input.
    ExactCount { case: usize },
    /// A refusal input was not refused for the stated reason.
    RefusalVerdict {
        case: usize,
        expected: usize,
        got: Verdict,
    },
    /// A refusal was not counted once under its reason and sensor.
    RefusalCount {
        case: usize,
        reason: usize,
        sensor: u16,
    },
    /// No refusal case reaches this reason.
    RefusalNeverReached { reason: usize, name: &'static str },
    /// The input at a bound's edge was not admitted as stated.
    BoundEdge {
        name: &'static str,
        expected: Admission,
        got: Verdict,
    },
    /// The input one past a bound was not refused for the stated reason.
    BoundPast {
        name: &'static str,
        expected: usize,
        got: Verdict,
    },
    /// The counts after a bound's two inputs do not balance.
    BoundBalance { name: &'static str },
    /// A verdict gave a reason index that is not one of the source's names.
    RandomNotAName { reason: usize },
    /// Over the random inputs, received != admitted + the refusals.
    RandomUnbalanced,
    /// Over the random inputs, the source received a different number than it was given.
    RandomReceived { received: u64, inputs: usize },
    /// The source's tally for a sensor differs from what the verdicts say.
    RandomSensor {
        sensor: u16,
        counted: Option<SensorTally>,
        verdicts: SensorTally,
    },
    /// The source counts a sensor that no verdict names.
    RandomExtraSensor,
    /// A feed step's state was not the one the script states.
    FeedStep {
        step: usize,
        expected: SourceFeed,
        got: SourceFeed,
    },
    /// The feed script does not walk Unseen, Up, Degraded or Lost, and Up again.
    FeedWalk,
}

impl Failure {
    /// The part of the contract that failed: `exact`, `refusal`, `random`, `bound` or `feed`.
    pub const fn check(&self) -> &'static str {
        match self {
            Self::ExactVerdict { .. } | Self::ExactCount { .. } => "exact",
            Self::RefusalVerdict { .. }
            | Self::RefusalCount { .. }
            | Self::RefusalNeverReached { .. } => "refusal",
            Self::BoundEdge { .. } | Self::BoundPast { .. } | Self::BoundBalance { .. } => "bound",
            Self::RandomNotAName { .. }
            | Self::RandomUnbalanced
            | Self::RandomReceived { .. }
            | Self::RandomSensor { .. }
            | Self::RandomExtraSensor => "random",
            Self::FeedStep { .. } | Self::FeedWalk => "feed",
        }
    }
}

/// Checks one source against the contract with its own cases; the error says which case broke
/// which rule. `make` builds a fresh source for each check.
///
/// 1. Each exact input is admitted with the stated time of applicability and sensor, and counted
///    as received and admitted.
/// 2. Each refusal reason is reached by an input, refused with that reason and counted under it
///    (and every name is reached).
/// 3. Over the random inputs the source's counts are those of the verdicts, per sensor, and
///    `received == admitted + the sum of the refusals`.
/// 4. Each bound's edge is admitted and the input one past it refused with the stated reason.
/// 5. The feed script's states hold, and it passes through Unseen, Up, Degraded or Lost, and Up
///    (an empty script is skipped: the source has no feed state of its own).
pub fn conform<S: ContractSource>(
    make: impl Fn() -> S,
    cases: &Cases<S::Input>,
) -> Result<(), Failure> {
    let names = make().names();
    for (n, (input, expected)) in cases.exact.iter().enumerate() {
        let mut s = make();
        match s.offer(input) {
            Verdict::Admitted(got) if got == *expected => {}
            other => {
                return Err(Failure::ExactVerdict {
                    case: n,
                    expected: *expected,
                    got: other,
                })
            }
        }
        let counts = s.counts();
        let ok = counts
            .sensor(expected.sensor)
            .is_some_and(|t| t.received == 1 && t.admitted == 1 && t.refused_total() == 0);
        if !ok || !counts.balanced() {
            return Err(Failure::ExactCount { case: n });
        }
    }
    let mut reached = alloc::vec![false; names.len()];
    for (n, (input, reason)) in cases.refusals.iter().enumerate() {
        let mut s = make();
        let sensor = match s.offer(input) {
            Verdict::Refused {
                sensor,
                reason: got,
            } if got == *reason => sensor,
            other => {
                return Err(Failure::RefusalVerdict {
                    case: n,
                    expected: *reason,
                    got: other,
                })
            }
        };
        let counts = s.counts();
        let ok = counts.sensor(sensor).is_some_and(|t| {
            t.received == 1 && t.admitted == 0 && t.refused.get(*reason) == Some(&1)
        });
        if !ok || !counts.balanced() {
            return Err(Failure::RefusalCount {
                case: n,
                reason: *reason,
                sensor,
            });
        }
        if let Some(r) = reached.get_mut(*reason) {
            *r = true;
        }
    }
    if let Some(at) = reached.iter().position(|&r| !r) {
        let name = names.get(at).copied().unwrap_or("?");
        return Err(Failure::RefusalNeverReached { reason: at, name });
    }
    check_random(&make, names, &cases.random)?;
    for b in &cases.bounds {
        let mut s = make();
        match s.offer(&b.edge) {
            Verdict::Admitted(got) if got == b.edge_admits => {}
            other => {
                return Err(Failure::BoundEdge {
                    name: b.name,
                    expected: b.edge_admits,
                    got: other,
                })
            }
        }
        match s.offer(&b.past) {
            Verdict::Refused { reason, .. } if reason == b.past_refuses => {}
            other => {
                return Err(Failure::BoundPast {
                    name: b.name,
                    expected: b.past_refuses,
                    got: other,
                })
            }
        }
        if !s.counts().balanced() {
            return Err(Failure::BoundBalance { name: b.name });
        }
    }
    // A source whose feed state belongs to another layer (the CAT048 decoder sees one block at a
    // time and knows no clock) gives no script, and that layer's own test walks its states.
    if cases.feed.is_empty() {
        return Ok(());
    }
    check_feed(&make, &cases.feed)
}

fn check_random<S: ContractSource>(
    make: &impl Fn() -> S,
    names: &'static [&'static str],
    inputs: &[S::Input],
) -> Result<(), Failure> {
    let mut s = make();
    let mut expect = SourceCounts::new(names);
    for input in inputs {
        match s.offer(input) {
            Verdict::Admitted(a) => expect.note_admitted(a.sensor),
            Verdict::Refused { sensor, reason } => {
                if reason >= names.len() {
                    return Err(Failure::RandomNotAName { reason });
                }
                expect.note_refused(sensor, reason);
            }
        }
    }
    let got = s.counts();
    if !got.balanced() {
        return Err(Failure::RandomUnbalanced);
    }
    let (received, _, _) = got.totals();
    if received != inputs.len() as u64 {
        return Err(Failure::RandomReceived {
            received,
            inputs: inputs.len(),
        });
    }
    for want in expect.sensors() {
        if got.sensor(want.sensor) != Some(want) {
            return Err(Failure::RandomSensor {
                sensor: want.sensor,
                counted: got.sensor(want.sensor).cloned(),
                verdicts: want.clone(),
            });
        }
    }
    if got.sensors().len() != expect.sensors().len() {
        return Err(Failure::RandomExtraSensor);
    }
    Ok(())
}

fn check_feed<S: ContractSource>(
    make: &impl Fn() -> S,
    script: &[FeedStep<S::Input>],
) -> Result<(), Failure> {
    let mut s = make();
    // Phases of the walk: 0 want Unseen, 1 want Up, 2 want Degraded or Lost, 3 want Up again.
    let mut phase = 0u8;
    for (n, step) in script.iter().enumerate() {
        for input in &step.offer {
            s.offer(input);
        }
        let got = s.feed(step.sensor, step.now_ns);
        if got != step.expect {
            return Err(Failure::FeedStep {
                step: n,
                expected: step.expect,
                got,
            });
        }
        phase = match (phase, got) {
            (0, SourceFeed::Unseen) => 1,
            (1, SourceFeed::Up) => 2,
            (2, SourceFeed::Degraded | SourceFeed::Lost) => 3,
            (3, SourceFeed::Up) => 4,
            (p, _) => p,
        };
    }
    if phase < 4 {
        return Err(Failure::FeedWalk);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    const NAMES: &[&str] = &["too_old", "too_new"];
    const S1: u16 = 7;
    const S2: u16 = 9;

    /// An input of the toy source: the sensor, the report's time (valid from 0 to 100, inclusive)
    /// and the time it arrived.
    type In = (u16, i64, i64);

    struct Toy {
        counts: SourceCounts,
        feed: FeedTracker,
        broken: bool,
    }

    impl Toy {
        fn new(broken: bool) -> Self {
            Toy {
                counts: SourceCounts::new(NAMES),
                feed: FeedTracker::new(FeedRule {
                    loss_ns: 10,
                    window_ns: 20,
                    degraded_percent: 50,
                    min_window: 2,
                }),
                broken,
            }
        }
    }

    impl ContractSource for Toy {
        type Input = In;

        fn names(&self) -> &'static [&'static str] {
            NAMES
        }

        fn offer(&mut self, &(sensor, t, at): &In) -> Verdict {
            let reason = if t < 0 {
                Some(0)
            } else if t > 100 {
                Some(1)
            } else {
                None
            };
            match reason {
                None => {
                    self.counts.note_admitted(sensor);
                    self.feed.note(sensor, at, true);
                    Verdict::Admitted(Admission { toa_ns: t, sensor })
                }
                Some(r) => {
                    // A broken source forgets to count a refusal of the second kind.
                    if !(self.broken && r == 1) {
                        self.counts.note_refused(sensor, r);
                    }
                    self.feed.note(sensor, at, false);
                    Verdict::Refused { sensor, reason: r }
                }
            }
        }

        fn counts(&self) -> SourceCounts {
            self.counts.clone()
        }

        fn feed(&self, sensor: u16, now_ns: i64) -> SourceFeed {
            self.feed.state(sensor, now_ns)
        }
    }

    fn good(at: i64) -> In {
        (S1, 50, at)
    }

    fn old(at: i64) -> In {
        (S1, -1, at)
    }

    fn cases() -> Cases<In> {
        let adm = |sensor, toa_ns| Admission { toa_ns, sensor };
        let mut random = Vec::new();
        let mut x = 12345u64;
        for at in 0..500 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let sensor = if x >> 62 == 0 { S1 } else { S2 };
            random.push((sensor, ((x >> 20) % 160) as i64 - 30, at));
        }
        let step = |offer: Vec<In>, now_ns, expect| FeedStep {
            offer,
            now_ns,
            sensor: S1,
            expect,
        };
        Cases {
            exact: vec![((S1, 5, 9), adm(S1, 5)), ((S2, 77, 9), adm(S2, 77))],
            refusals: vec![((S1, -1, 0), 0), ((S2, 101, 0), 1)],
            random,
            bounds: vec![
                Bound {
                    name: "low",
                    edge: (S1, 0, 0),
                    edge_admits: adm(S1, 0),
                    past: (S1, -1, 0),
                    past_refuses: 0,
                },
                Bound {
                    name: "high",
                    edge: (S1, 100, 0),
                    edge_admits: adm(S1, 100),
                    past: (S1, 101, 0),
                    past_refuses: 1,
                },
            ],
            feed: vec![
                step(vec![], 0, SourceFeed::Unseen),
                step(vec![good(1), good(2), good(3)], 4, SourceFeed::Up),
                // Three refusals in the window that opens at 21: not judged until it ends.
                step(
                    vec![good(25), old(26), old(27), old(28)],
                    28,
                    SourceFeed::Up,
                ),
                // The window ends: more than half of it was refused.
                step(vec![good(41)], 42, SourceFeed::Degraded),
                step(vec![], 52, SourceFeed::Lost),
                step(vec![good(53), good(54), good(55)], 55, SourceFeed::Degraded),
                // The next window is clean.
                step(vec![good(62), good(63)], 63, SourceFeed::Up),
            ],
        }
    }

    // REQ: OA-TRK-462
    #[test]
    fn a_source_that_keeps_the_contract_passes_every_check() {
        conform(|| Toy::new(false), &cases()).unwrap();
    }

    // REQ: OA-TRK-462
    #[test]
    fn a_source_that_forgets_to_count_a_refusal_is_caught() {
        let err = conform(|| Toy::new(true), &cases()).unwrap_err();
        assert_eq!(err.check(), "refusal", "{err:?}");
    }

    // REQ: OA-TRK-462
    #[test]
    fn a_wrong_time_of_applicability_a_missing_reason_and_a_flat_feed_script_are_caught() {
        let mut c = cases();
        c.exact[0].1.toa_ns += 1;
        assert_eq!(
            conform(|| Toy::new(false), &c).unwrap_err().check(),
            "exact"
        );

        let mut c = cases();
        c.refusals.pop();
        assert!(matches!(
            conform(|| Toy::new(false), &c).unwrap_err(),
            Failure::RefusalNeverReached { .. }
        ));

        let mut c = cases();
        c.bounds[1].past = (S1, 100, 0);
        assert_eq!(
            conform(|| Toy::new(false), &c).unwrap_err().check(),
            "bound"
        );

        let mut c = cases();
        c.feed.truncate(2);
        assert_eq!(
            conform(|| Toy::new(false), &c).unwrap_err(),
            Failure::FeedWalk
        );

        let mut c = cases();
        c.feed[1].expect = SourceFeed::Lost;
        assert_eq!(conform(|| Toy::new(false), &c).unwrap_err().check(), "feed");
    }

    // REQ: OA-TRK-462
    #[test]
    fn a_source_with_no_feed_state_gives_no_script_and_every_other_check_still_runs() {
        let mut c = cases();
        c.feed.clear();
        conform(|| Toy::new(false), &c).unwrap();
        // The other checks are not skipped with it.
        let mut c = cases();
        c.feed.clear();
        c.refusals.pop();
        assert!(conform(|| Toy::new(false), &c).is_err());
    }

    // REQ: OA-TRK-461
    #[test]
    fn counts_balance_per_sensor_and_a_reason_past_the_last_is_still_counted() {
        let mut c = SourceCounts::new(NAMES);
        c.note_admitted(1);
        c.note_refused(1, 0);
        c.note_refused(2, 99);
        assert!(c.balanced());
        assert_eq!(c.totals(), (3, 1, 2));
        assert_eq!(c.refused_named(1, "too_old"), 1);
        assert_eq!(c.refused_named(2, "too_new"), 1);
        assert_eq!(c.refused_named(2, "no_such"), 0);
        c.add_tally(3, 5, 2, &[1, 2]);
        assert!(c.balanced());
        c.add_tally(4, 5, 2, &[1, 1]);
        assert!(!c.balanced());
    }

    // REQ: OA-TRK-463, OA-TRK-473
    #[test]
    fn the_adsb_kinds_have_their_own_sensors_clear_of_every_radar_site() {
        let mut seen = Vec::new();
        for kind in ReportKind::ALL {
            assert!(kind.sensor() >= SENSOR_ADSB_BASE);
            assert!(kind.sensor() < NO_SENSOR);
            assert_eq!(ReportKind::of_sensor(kind.sensor()), Some(kind));
            assert_eq!(ReportKind::from_index(kind.index() as u8), Some(kind));
            assert!(!seen.contains(&kind.sensor()));
            seen.push(kind.sensor());
        }
        assert_eq!(ReportKind::of_sensor(SENSOR_ADSB_BASE - 1), None);
        assert_eq!(ReportKind::of_sensor(SENSOR_ADSB_BASE + 6), None);
        assert_eq!(ReportKind::from_index(6), None);
        assert_eq!(SENSOR_ADSB_BASE, 4096);
    }

    // REQ: OA-TRK-464
    #[test]
    fn a_feed_with_inputs_and_none_admitted_is_degraded_then_lost() {
        let mut f = FeedTracker::new(FeedRule {
            loss_ns: 10,
            window_ns: 100,
            degraded_percent: 50,
            min_window: 1,
        });
        assert_eq!(f.state(1, 0), SourceFeed::Unseen);
        f.note(1, 0, false);
        assert_eq!(f.state(1, 5), SourceFeed::Degraded);
        assert_eq!(f.state(1, 11), SourceFeed::Lost);
        f.note(1, 12, true);
        assert_eq!(f.state(1, 12), SourceFeed::Up);
        assert_eq!(f.state(1, 23), SourceFeed::Lost);
        // Another sensor is its own.
        assert_eq!(f.state(2, 12), SourceFeed::Unseen);
        assert_eq!(f.sensors().collect::<Vec<_>>(), vec![1]);
    }
}

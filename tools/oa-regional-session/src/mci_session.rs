//! The Mode C intruder alert in the regional session (OA-DSP-134). An option, off everywhere:
//! without a config the session holds nothing, evaluates nothing and no frame byte, log byte or
//! digest changes. With one it checks every pair of one controlled track and one untracked Mode C
//! target ([`oa_terminal_aids::mci`], which predicts with conflict alert's own solver) and keeps
//! the alerts and a count of every untracked target not judged, by reason. It draws nothing yet:
//! the result is read through [`MciSession::frame`] and the totals, and no safety net reads it.
//!
//! The config is a strict text file of four lines, `look_ahead_s N`, `base_ft N`, `horizontal_m N`
//! and `vertical_ft N`, every number a whole number in the unit its key names; the file states all
//! of them, so nothing has a default. The base altitude is a pressure altitude (1013.25 hPa,
//! uncorrected): the frame holds no corrected altitude.
//!
//! A track is controlled when the flight table holds a controlled flight for it
//! (`flight::controlled_addresses`, asked directly so the alert runs in every automation mode):
//! its address is not anonymous and a plan keyed by a GUFI is active or departed in this centre's
//! own view. A view of another centre, a proposed plan and an ended plan do not control. Two such
//! plans on one address make the claim ambiguous: the track is still controlled, so its intruders
//! are alerted, and is counted `AmbiguousFlight` on the controlled side in place of its outcome.
//! Tracks carry no beacon code in this session, so the library's VFR-code rule is never used here.
//!
//! Every track is counted on its side, controlled or untracked, as judged (clear, inside or
//! entering, by the worst of its pairs) or by the reason it was not: `TrackUnreliable` for a
//! track the tracker marks as moved without confirmation or contradicted by a radar, `NoFlags`
//! for a track with no flag row, `PairBudget` for a controlled track the frame's pair budget did
//! not reach (an ambiguous one included: the budget is why it was not looked at), `AmbiguousFlight`, and the library's reasons. A coasting or uncertain track is judged and its limits are
//! widened as conflict alert widens them. So `Counts::total` of the two sides is the tracks seen.
//!
//! A pair is formed only when the untracked target can reach the controlled one: its offsets now
//! are within the horizontal limit plus the controlled track's 95 % radius and the frame's largest
//! untracked one, plus the distance both can travel in the look-ahead (the controlled track's
//! speed and the fastest untracked speed of the frame, and a metre of margin), held to the library's coordinate range, so
//! a pair is never formed beyond it (the reach is shorter than the travel for the fastest aircraft
//! at the longest look-ahead, a limit of the search that is ours). A formed pair is then screened
//! on its own: when its distance now exceeds the limit plus its two radii plus its relative speed
//! times the look-ahead plus a metre of margin it cannot come inside, and is counted screened out and not predicted. Untracked targets are sorted by latitude once a frame and each controlled track looks at
//! the band of latitudes it can reach, so the work is the controlled tracks times the targets in
//! their bands, not every track against every volume, and alerts come in controlled-track order
//! then latitude order of the untracked targets. A frame stops forming pairs at
//! [`MAX_PAIRS_PER_FRAME`], counted. The plane of a pair is east and north at the pair's midpoint
//! latitude (equirectangular on a 6,371,008.8 m sphere), the longitude difference wrapped across
//! 180 degrees; the poles are out of scope (the east scale is held at 0.05 of its equator value). The
//! error grows with the square of the separation and has not been measured beyond 100 km; our own
//! choice. Every number and rule is our own; no FAA value is claimed.

use crate::surveillance::ObservedTrack;
use oa_terminal_aids::mci::{
    self, Alert, Counts, Judgement, Params, Point, Reason, State, Target, REASONS,
};
use oa_track_core::{NONE_I32, O_COAST, O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES, O_UNCERTAIN};

/// The largest config file, bytes.
pub const MAX_CONFIG_BYTES: usize = 4096;
/// The most alerts one frame keeps; the rest are counted. Our own choice.
pub const MAX_ALERTS: usize = 256;
const EARTH_RADIUS_M: f64 = 6_371_008.8;
const MAX_LOOK_AHEAD: i64 = 600;
const RAD_PER_DEG: f64 = std::f64::consts::PI / 180.0;
const M_PER_DEG: f64 = EARTH_RADIUS_M * RAD_PER_DEG;
/// The most pairs one frame forms. Our own choice: the 70-minute measurement predicted 951 a frame
/// on average. Past it the controlled tracks not yet reached are counted `PairBudget`.
pub const MAX_PAIRS_PER_FRAME: u32 = 200_000;
/// The smallest east scale of the plane, as a share of its value at the equator: the poles are out
/// of scope and this keeps a pair near one from dividing by nothing.
const MIN_EAST_SCALE: f64 = 0.05;

/// The config, read and checked.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Debug, PartialEq)]
pub struct MciData {
    sha256: [u8; 32],
    look_ahead_s: u32,
    base_ft: i32,
    horizontal_m: u32,
    vertical_ft: u32,
}

/// A handle on a config. The data is leaked once per run so the handle is plain `Copy` data in
/// the session options, as the other configs are.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug)]
pub struct MciConfig {
    data: &'static MciData,
}

impl PartialEq for MciConfig {
    fn eq(&self, other: &Self) -> bool {
        self.data.sha256 == other.data.sha256
    }
}
impl Eq for MciConfig {}

impl MciConfig {
    pub fn sha256(&self) -> [u8; 32] {
        self.data.sha256
    }

    pub fn look_ahead_s(&self) -> u32 {
        self.data.look_ahead_s
    }

    pub fn base_ft(&self) -> i32 {
        self.data.base_ft
    }

    pub fn horizontal_m(&self) -> u32 {
        self.data.horizontal_m
    }

    pub fn vertical_ft(&self) -> u32 {
        self.data.vertical_ft
    }

    fn params(&self) -> Params {
        Params {
            look_ahead_s: f64::from(self.data.look_ahead_s),
            base_ft: self.data.base_ft,
            h_m: f64::from(self.data.horizontal_m),
            v_ft: f64::from(self.data.vertical_ft),
        }
    }
}

fn integer(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || digits.len() > 11 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

fn clip(text: &str) -> String {
    text.chars()
        .take(16)
        .map(|c| if c.is_ascii_graphic() { c } else { '?' })
        .collect()
}

#[allow(dead_code)]
fn single(fields: &[&str], key: &str, lo: i64, hi: i64) -> Result<i64, String> {
    match fields {
        [_, value] => {
            let number = integer(value)
                .ok_or_else(|| format!("{key} {} is not a whole number", clip(value)))?;
            if (lo..=hi).contains(&number) {
                Ok(number)
            } else {
                Err(format!("{key} {number} is outside {lo} to {hi}"))
            }
        }
        _ => Err(format!("{key} takes one whole number")),
    }
}

pub fn parse_config(bytes: &[u8]) -> Result<MciConfig, String> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "mci config is {} bytes, over the {MAX_CONFIG_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "mci config is not text".to_owned())?;
    let mut look: Option<i64> = None;
    let mut base: Option<i64> = None;
    let mut horizontal: Option<i64> = None;
    let mut vertical: Option<i64> = None;
    for (index, line) in text.lines().enumerate() {
        let number = index.saturating_add(1);
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        let Some(&key) = fields.first() else { continue };
        if key.starts_with('#') {
            continue;
        }
        let fail = |reason: String| format!("mci config line {number}: {reason}");
        let (slot, lo, hi) = match key {
            "look_ahead_s" => (&mut look, 0, MAX_LOOK_AHEAD),
            "base_ft" => (
                &mut base,
                i64::from(mci::MIN_ALT_FT),
                i64::from(mci::MAX_ALT_FT),
            ),
            "horizontal_m" => (&mut horizontal, 1, mci::MAX_H_M as i64),
            "vertical_ft" => (&mut vertical, 1, mci::MAX_V_FT as i64),
            _ => {
                return Err(fail(
                    "not look_ahead_s N, base_ft N, horizontal_m N or vertical_ft N".into(),
                ))
            }
        };
        if slot.is_some() {
            return Err(fail(format!("{key} is repeated; give each key once")));
        }
        *slot = Some(single(&fields, key, lo, hi).map_err(fail)?);
    }
    let need = |value: Option<i64>, key: &str| value.ok_or(format!("mci config has no {key}"));
    let width = |value: i64| u32::try_from(value).map_err(|_| "config value width".to_owned());
    let data = MciData {
        sha256: oa_sha256::sha256(bytes),
        look_ahead_s: width(need(look, "look_ahead_s")?)?,
        base_ft: i32::try_from(need(base, "base_ft")?).map_err(|_| "base width".to_owned())?,
        horizontal_m: width(need(horizontal, "horizontal_m")?)?,
        vertical_ft: width(need(vertical, "vertical_ft")?)?,
    };
    Ok(MciConfig {
        data: Box::leak(Box::new(data)),
    })
}

/// One alert of a frame: a controlled track and an untracked target.
// A7.2: cold struct, size guard waived; at most [`MAX_ALERTS`] per frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MciAlert {
    pub controlled: u32,
    pub untracked: u32,
    pub state: State,
    pub h_miss_m: f64,
}

/// What one frame came to.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MciFrame {
    /// The alerts, in controlled-track order then latitude order of the untracked targets, at
    /// most [`MAX_ALERTS`].
    pub alerts: Vec<MciAlert>,
    /// Alerts past [`MAX_ALERTS`], counted.
    pub alerts_dropped: u32,
    /// Controlled tracks by what they came to: the worst of their pairs, or the reason.
    pub controlled: Counts,
    /// Untracked targets by what they came to: the worst of their pairs, or the reason.
    pub untracked: Counts,
    /// Pairs formed: the untracked target within reach of the controlled track. The budget counts
    /// these.
    pub pairs_formed: u32,
    /// Formed pairs that cannot come inside the limits in the look-ahead, so were not predicted.
    pub pairs_screened_out: u32,
    /// Pairs the solver was run on: formed and not screened out.
    pub pairs: u32,
    /// Pairs the library refused, by reason.
    pub pairs_not_judged: Counts,
    /// The frame stopped forming pairs at [`MAX_PAIRS_PER_FRAME`].
    pub budget_hit: bool,
    /// Controlled track-frames by the plan's state and whether the track reports an altitude above
    /// the base altitude: active airborne, active not, departed airborne, departed not.
    pub plan_mix: [u32; 4],
    /// Controlled track-frames the tracker marks coasting or uncertain: judged, with the limits
    /// widened.
    pub controlled_poor: u32,
    /// Tracks whose velocity is not known: judged as standing still.
    pub velocity_unknown: u32,
    /// Pairs judged horizontally only because an altitude or climb rate is unknown.
    pub pairs_horizontal_only: u32,
    /// The tracker product was not available: no track judged.
    pub tracks_unavailable: bool,
    /// Untracked targets marked not judged because a controlled track near them was not judged
    /// (one per skipped track and target; a target near several counts for each).
    pub skipped_neighbour_marks: u32,
    /// Controlled tracks judged on a 95 % radius over the cap (or not a number, taken as the cap):
    /// judged on all of the radius, never on less than the cap, so their alerts are those of the cap
    /// and more.
    pub over_cap_judged: u32,
    /// Of the alert pairs, those of such a track, and of those the ones the cap's radius would not
    /// have alerted (the extra).
    pub over_cap_alerts: u32,
    pub over_cap_extra_alerts: u32,
}

/// The run's totals, over every frame evaluated.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MciTotals {
    pub frames: u64,
    /// Controlled tracks, summed over frames: judged or not, by reason.
    pub controlled: Counts,
    /// The most controlled tracks judged in one frame.
    pub controlled_peak: u32,
    pub pairs_formed: u64,
    pub pairs_screened_out: u64,
    pub pairs: u64,
    pub pairs_not_judged: Counts,
    pub pairs_horizontal_only: u64,
    pub frames_budget_hit: u64,
    /// Untracked targets, summed over frames: judged or not, by reason.
    pub untracked: Counts,
    /// [`MciFrame::plan_mix`] summed over frames.
    pub plan_mix: [u64; 4],
    pub controlled_poor: u64,
    pub velocity_unknown: u64,
    pub alerts_dropped: u64,
    pub unavailable_frames: u64,
    /// Alert pair-frames inside and entering, summed over frames.
    pub inside_frames: u64,
    pub entering_frames: u64,
    /// Distinct episodes: a pair newly in alert (not in alert in the frame before). A pair that
    /// leaves and returns is a new episode, as conflict alert's hysteresis would not make it.
    pub episodes: u64,
    pub episodes_inside: u64,
    pub peak_alerts: u32,
    pub peak_second: u64,
    /// [`MciFrame::skipped_neighbour_marks`], [`MciFrame::over_cap_judged`],
    /// [`MciFrame::over_cap_alerts`] and [`MciFrame::over_cap_extra_alerts`], summed.
    pub skipped_neighbour_marks: u64,
    pub over_cap_judged: u64,
    pub over_cap_alerts: u64,
    pub over_cap_extra_alerts: u64,
    /// The 95 % radius of every track seen, controlled then untracked, in bins of
    /// [`R95_BIN_M`] metres, the last bin everything from [`R95_BINS`] - 1 bins up
    /// (the real hour's distribution for the cap of [`mci::MAX_R95_M`]).
    pub r95_bins: [Vec<u64>; 2],
    /// The largest radius seen, controlled then untracked, metres.
    pub r95_max_m: [f64; 2],
}

impl MciTotals {
    /// The target-updates left out because the track's own report puts it on the ground
    /// (OA-CA-079): the controlled side and the untracked side.
    pub fn on_ground(&self) -> (u64, u64) {
        (
            u64::from(self.controlled.count(Reason::OnGround)),
            u64::from(self.untracked.count(Reason::OnGround)),
        )
    }
}

/// The width of a bin of the radius distribution, metres.
pub const R95_BIN_M: f64 = 100.0;
/// The bins of the radius distribution: up to 200 km, then one more for the rest.
pub const R95_BINS: usize = 2001;

impl MciTotals {
    fn note_r95(&mut self, side: usize, r95_m: f64) {
        let Some(bins) = self.r95_bins.get_mut(side) else {
            return;
        };
        if bins.is_empty() {
            bins.resize(R95_BINS, 0);
        }
        let bin = if r95_m.is_finite() && r95_m >= 0.0 {
            ((r95_m / R95_BIN_M) as usize).min(R95_BINS - 1)
        } else {
            R95_BINS - 1
        };
        if let Some(n) = bins.get_mut(bin) {
            *n += 1;
        }
        if let Some(max) = self.r95_max_m.get_mut(side) {
            if r95_m > *max {
                *max = r95_m;
            }
        }
    }

    /// Tracks of a side (0 controlled, 1 untracked) whose radius is above `limit_m`, counted by
    /// whole bins above the bin that holds it (a limit on a bin edge is exact).
    pub fn r95_above(&self, side: usize, limit_m: f64) -> u64 {
        let first = (limit_m / R95_BIN_M) as usize;
        self.r95_bins
            .get(side)
            .map_or(0, |b| b.iter().skip(first + 1).sum())
    }

    /// The radius, metres, that a fraction `q` of the tracks of a side are at or under, as the upper
    /// edge of the bin that holds it (the largest seen if it is in the last bin); `None` for no track.
    pub fn r95_quantile_m(&self, side: usize, q: f64) -> Option<f64> {
        let bins = self.r95_bins.get(side)?;
        let n: u64 = bins.iter().sum();
        if n == 0 {
            return None;
        }
        let need = ((q * n as f64).ceil() as u64).clamp(1, n);
        let mut seen = 0;
        for (k, count) in bins.iter().enumerate() {
            seen += count;
            if seen >= need {
                return Some(if k == R95_BINS - 1 {
                    self.r95_max_m.get(side).copied().unwrap_or(f64::NAN)
                } else {
                    (k + 1) as f64 * R95_BIN_M
                });
            }
        }
        None
    }
}

mod bytes;

// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug)]
pub struct MciSession {
    config: MciConfig,
    frame: MciFrame,
    totals: MciTotals,
    /// The (controlled, untracked) pairs alerted in the frame before, sorted.
    previous: Vec<(u32, u32)>,
    current: Vec<(u32, u32)>,
    /// Scratch kept between frames so a frame allocates nothing once it has grown.
    controlled: Vec<Mover>,
    untracked: Vec<Mover>,
    worst: Vec<Outcome>,
    /// The sorted address of every controlled flight, reserved at the flight table's capacity so
    /// the walk of the table that fills it allocates nothing.
    claims: Vec<u64>,
    /// Controlled tracks not judged, placed so the untracked targets near them are not read clear.
    skipped: Vec<Mover>,
    /// Per controlled track: its reach, and the untracked targets of its latitude band.
    bands: Vec<Band>,
    /// The order the controlled tracks are judged in (indexes of `controlled`).
    order: Vec<usize>,
    /// The pairs a frame may form (OA-DSP-134); [`MAX_PAIRS_PER_FRAME`] unless a test lowers it.
    pair_budget: u32,
}

/// The reach and the band of untracked targets, as index range, of one controlled track.
#[derive(Clone, Copy, Debug)]
struct Band {
    reach_m: f64,
    /// The reach before it is held to the range of the solver.
    full_m: f64,
    start: usize,
    end: usize,
}

/// What the pairs of one target came to: the alert that outranks the rest, else a refusal, else
/// clear.
#[derive(Clone, Copy, Debug, Default)]
struct Outcome {
    alert: Option<Alert>,
    refused: Option<Reason>,
}

impl Outcome {
    fn alert(&mut self, alert: &Alert) {
        if self.alert.is_none_or(|held| outranks(alert, &held)) {
            self.alert = Some(*alert);
        }
    }

    fn refuse(&mut self, why: Reason) {
        self.refused.get_or_insert(why);
    }

    fn judgement(&self) -> Judgement {
        match (self.alert, self.refused) {
            (Some(alert), _) => Judgement::Alert(alert),
            (None, Some(why)) => Judgement::NotJudged(why),
            (None, None) => Judgement::Clear,
        }
    }
}

fn add_counts(total: &mut Counts, frame: &Counts) {
    for (slot, n) in total.not_judged.iter_mut().zip(frame.not_judged) {
        *slot = slot.saturating_add(n);
    }
    total.clear = total.clear.saturating_add(frame.clear);
    total.inside = total.inside.saturating_add(frame.inside);
    total.entering = total.entering.saturating_add(frame.entering);
}

/// The 95 % radius the library widens a pair by, from the library's own rule.
fn held_r95(t: &Target) -> f64 {
    mci::held_r95(t.r95_m)
}

/// Metres added to the reach box and to the screen's bound so that no pair the solver would alert
/// on is dropped by rounding between this plane's offsets and the solver's own arithmetic.
const SCREEN_MARGIN_M: f64 = 1.0;

fn speed_of(t: &Target) -> f64 {
    oa_math::hypot(t.vx_mps, t.vy_mps)
}

// The calls of `offsets_m` (each costs a sine and cosine), counted in tests: the work a
// rejection before it saves.
#[cfg(test)]
thread_local! {
    pub(crate) static OFFSET_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// East and north of `u` from `c`, metres: the longitude difference wrapped to the shorter way
/// round, scaled by the cosine of the midpoint latitude.
fn offsets_m(c: &Mover, u: &Mover) -> (f64, f64) {
    #[cfg(test)]
    OFFSET_CALLS.with(|n| n.set(n.get() + 1));
    let mut dlon = u.lon - c.lon;
    if dlon > 180.0 {
        dlon -= 360.0;
    } else if dlon < -180.0 {
        dlon += 360.0;
    }
    let (_, cos) = oa_math::sin_cos((c.lat + u.lat) / 2.0 * RAD_PER_DEG);
    let scale = if cos.abs() < MIN_EAST_SCALE {
        MIN_EAST_SCALE
    } else {
        cos.abs()
    };
    (dlon * scale * M_PER_DEG, (u.lat - c.lat) * M_PER_DEG)
}

/// One track made ready: where, how fast, and what it is.
#[derive(Clone, Copy, Debug)]
struct Mover {
    address: u32,
    lat_e7: i32,
    lat: f64,
    lon: f64,
    target: Target,
    /// More than one plan claims the address: counted `AmbiguousFlight` whatever its pairs came to.
    ambiguous: bool,
}

/// The smallest east scale any pair of a band can have, from the cosine at the band's highest
/// latitude, held to [`MIN_EAST_SCALE`].
fn east_scale_floor(lat: f64, reach_m: f64) -> f64 {
    let top_lat = (lat.abs() + reach_m / M_PER_DEG).min(90.0);
    let (_, cos_top) = oa_math::sin_cos(top_lat * RAD_PER_DEG);
    if cos_top.abs() < MIN_EAST_SCALE {
        MIN_EAST_SCALE
    } else {
        cos_top.abs()
    }
}

fn degrees(e7: i32) -> f64 {
    f64::from(e7) / 1.0e7
}

impl MciSession {
    pub fn new(config: &MciConfig, claims_reserve: usize) -> Box<Self> {
        Box::new(Self {
            config: *config,
            frame: MciFrame::default(),
            totals: MciTotals::default(),
            previous: Vec::new(),
            current: Vec::new(),
            controlled: Vec::new(),
            untracked: Vec::new(),
            worst: Vec::new(),
            claims: Vec::with_capacity(claims_reserve),
            skipped: Vec::new(),
            bands: Vec::new(),
            order: Vec::new(),
            pair_budget: MAX_PAIRS_PER_FRAME,
        })
    }

    /// Lowers the frame's pair budget, for the test that the budget binds.
    #[cfg(test)]
    pub(crate) fn set_pair_budget(&mut self, budget: u32) {
        self.pair_budget = budget;
    }

    /// Hands out the reserved claims buffer to be filled; `put_claims` gives it back.
    pub(crate) fn take_claims(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.claims)
    }

    pub(crate) fn put_claims(&mut self, claims: Vec<u64>) {
        self.claims = claims;
    }

    pub fn config_sha256(&self) -> [u8; 32] {
        self.config.sha256()
    }

    pub fn frame(&self) -> &MciFrame {
        &self.frame
    }

    pub fn totals(&self) -> &MciTotals {
        &self.totals
    }

    /// Judges every pair of the frame. `claims` is the entry of every controlled flight, sorted
    /// (`flight::controlled_addresses`): an address twice is an ambiguous claim.
    #[cfg(test)]
    pub(crate) fn evaluate_rows(
        &mut self,
        available: bool,
        tracks: &[ObservedTrack],
        flags: &[u16],
        claims: &[u64],
    ) {
        self.evaluate_rows_with_ground(available, (tracks, flags, &[]), claims);
    }

    /// [`Self::evaluate_rows`] with the frame's ground column, one byte for each track in its
    /// order (`rows` are the tracks, their flags and that column; OA-CA-079).
    pub(crate) fn evaluate_rows_with_ground(
        &mut self,
        available: bool,
        rows: (&[ObservedTrack], &[u16], &[u8]),
        claims: &[u64],
    ) {
        let (tracks, flags, ground) = rows;
        self.frame = MciFrame::default();
        self.current.clear();
        if available {
            self.sort_tracks(tracks, flags, ground, claims);
            self.judge_pairs();
        } else {
            self.frame.tracks_unavailable = true;
        }
        self.current.sort_unstable();
        let new = self
            .current
            .iter()
            .filter(|key| self.previous.binary_search(key).is_err())
            .count() as u64;
        let inside = self
            .frame
            .alerts
            .iter()
            .filter(|a| a.state == State::Inside)
            .count() as u64;
        let held = self.frame.alerts.len() as u64 + u64::from(self.frame.alerts_dropped);
        self.add_totals(new, inside, held);
        std::mem::swap(&mut self.previous, &mut self.current);
    }

    fn add_totals(&mut self, new: u64, inside: u64, held: u64) {
        let (t, f) = (&mut self.totals, &self.frame);
        t.frames += 1;
        t.controlled_peak = t
            .controlled_peak
            .max(u32::try_from(f.controlled.judged()).unwrap_or(u32::MAX));
        t.pairs_formed += u64::from(f.pairs_formed);
        t.pairs_screened_out += u64::from(f.pairs_screened_out);
        t.pairs += u64::from(f.pairs);
        t.pairs_horizontal_only += u64::from(f.pairs_horizontal_only);
        t.frames_budget_hit += u64::from(f.budget_hit);
        add_counts(&mut t.controlled, &f.controlled);
        add_counts(&mut t.untracked, &f.untracked);
        add_counts(&mut t.pairs_not_judged, &f.pairs_not_judged);
        for (total, n) in t.plan_mix.iter_mut().zip(f.plan_mix) {
            *total += u64::from(n);
        }
        t.controlled_poor += u64::from(f.controlled_poor);
        t.velocity_unknown += u64::from(f.velocity_unknown);
        t.alerts_dropped += u64::from(f.alerts_dropped);
        t.unavailable_frames += u64::from(f.tracks_unavailable);
        t.skipped_neighbour_marks += u64::from(f.skipped_neighbour_marks);
        t.over_cap_judged += u64::from(f.over_cap_judged);
        t.over_cap_alerts += u64::from(f.over_cap_alerts);
        t.over_cap_extra_alerts += u64::from(f.over_cap_extra_alerts);
        t.inside_frames += inside;
        t.entering_frames += held.saturating_sub(inside);
        t.episodes += new;
        t.episodes_inside += inside.min(new);
        let now = u32::try_from(held).unwrap_or(u32::MAX);
        if now > t.peak_alerts {
            t.peak_alerts = now;
            t.peak_second = t.frames;
        }
    }

    /// Splits the frame's tracks into the controlled and the untracked, counting each track not
    /// judged on its side before any pair is made. The untracked are sorted by latitude.
    /// `claims` is the sorted address of every controlled flight; a track is looked up by binary
    /// search.
    fn sort_tracks(
        &mut self,
        tracks: &[ObservedTrack],
        flags: &[u16],
        ground: &[u8],
        claims: &[u64],
    ) {
        self.controlled.clear();
        self.untracked.clear();
        self.skipped.clear();
        let params = self.config.params();
        for (row, track) in tracks.iter().enumerate() {
            let first = claims.partition_point(|c| (c >> 8) < u64::from(track.address));
            let claimed = claims
                .get(first..)
                .unwrap_or_default()
                .iter()
                .take(2)
                .take_while(|c| (**c >> 8) == u64::from(track.address))
                .count();
            let is_controlled = claimed > 0;
            let ambiguous = claimed > 1;
            if let Some(claim) = claims.get(first).filter(|_| is_controlled) {
                // By the plan's state and whether the track reports an altitude above the base.
                let departed = claim & crate::flight::CLAIM_DEPARTED != 0;
                let airborne = track.altitude_ft != NONE_I32 && track.altitude_ft > params.base_ft;
                if let Some(slot) = self
                    .frame
                    .plan_mix
                    .get_mut(usize::from(departed) * 2 + usize::from(!airborne))
                {
                    *slot += 1;
                }
            }
            self.totals.note_r95(
                usize::from(!is_controlled),
                f64::from(track.r95_mm) / 1000.0,
            );
            let side = if is_controlled {
                &mut self.frame.controlled
            } else {
                &mut self.frame.untracked
            };
            // An ambiguous track that cannot be judged is counted by its ambiguity.
            let unjudged = |why: Reason| {
                if ambiguous {
                    Reason::AmbiguousFlight
                } else {
                    why
                }
            };
            // An aircraft on the ground is neither a controlled track in the air nor an intruder.
            // It is not kept placed either: nothing near it is read as not clear (OA-CA-079).
            if crate::surveillance::on_ground_at(ground, row) {
                side.add(&Judgement::NotJudged(Reason::OnGround));
                continue;
            }
            let flag_bits = flags.get(row).copied();
            let poor = flag_bits.is_some_and(|f| f & (O_COAST | O_UNCERTAIN) != 0);
            let (vx, vy, still) = if track.east_mmps == NONE_I32 || track.north_mmps == NONE_I32 {
                (0.0, 0.0, true)
            } else {
                (
                    f64::from(track.east_mmps) / 1000.0,
                    f64::from(track.north_mmps) / 1000.0,
                    false,
                )
            };
            let target = Target {
                key: track.address,
                position: Point { x_m: 0.0, y_m: 0.0 },
                altitude_ft: (track.altitude_ft != NONE_I32).then_some(track.altitude_ft),
                vx_mps: vx,
                vy_mps: vy,
                rate_fpm: (track.vertical_rate_fpm != NONE_I32)
                    .then_some(f64::from(track.vertical_rate_fpm)),
                has_plan: is_controlled,
                code_vfr: false,
                r95_m: f64::from(track.r95_mm) / 1000.0,
                poor,
            };
            let mover = Mover {
                address: track.address,
                lat_e7: track.lat_e7,
                lat: degrees(track.lat_e7),
                lon: degrees(track.lon_e7),
                target,
                ambiguous,
            };
            // A controlled track that is not judged is kept placed: the untracked targets near it
            // are then not read as clear.
            let Some(flag_bits) = flag_bits else {
                side.add(&Judgement::NotJudged(unjudged(Reason::NoFlags)));
                if is_controlled {
                    self.skipped.push(mover);
                }
                continue;
            };
            self.frame.controlled_poor += u32::from(is_controlled && poor);
            if flag_bits & (O_MOVE_UNCONFIRMED | O_RADAR_DISAGREES) != 0 {
                side.add(&Judgement::NotJudged(unjudged(Reason::TrackUnreliable)));
                if is_controlled {
                    self.skipped.push(mover);
                }
                continue;
            }
            self.frame.velocity_unknown += u32::from(still);
            if is_controlled {
                match mci::screen_controlled(&target, &params) {
                    Ok(()) => {
                        self.frame.over_cap_judged += u32::from(mci::r95_over_cap(target.r95_m));
                        self.controlled.push(mover);
                    }
                    Err(why) => {
                        self.frame
                            .controlled
                            .add(&Judgement::NotJudged(unjudged(why)));
                        self.skipped.push(mover);
                    }
                }
            } else {
                match mci::screen_untracked(&target, &params) {
                    Ok(()) => self.untracked.push(mover),
                    Err(why) => self.frame.untracked.add(&Judgement::NotJudged(why)),
                }
            }
        }
        self.untracked.sort_by_key(|u| u.lat_e7);
    }

    /// The reach of a controlled track, metres: the horizontal limit plus its radius and the
    /// widest untracked radius, plus what both can travel in the look-ahead and a metre. Not held
    /// to the range of the solver: the part of it within `MAX_COORD_M` is judged, the rest marked.
    fn reach_of(params: &Params, radius_m: f64, speed_mps: f64, widest: f64, fastest: f64) -> f64 {
        params.h_m
            + radius_m
            + widest
            + (speed_mps + fastest) * params.look_ahead_s
            + SCREEN_MARGIN_M
    }

    /// Counts an alert of a controlled track whose radius is over the cap, and whether the cap's
    /// radius, which is what the pair was judged on before a large radius was judged whole, would
    /// have alerted on the pair too (if not, the alert is an extra one).
    fn count_over_cap_alert(&mut self, c: &Mover, target: &Target, params: &Params) {
        if !mci::r95_over_cap(c.target.r95_m) {
            return;
        }
        let mut clipped = c.target;
        clipped.r95_m = held_r95(&c.target);
        self.frame.over_cap_alerts += 1;
        self.frame.over_cap_extra_alerts += u32::from(!matches!(
            mci::judge_pair(&clipped, target, params),
            Judgement::Alert(_)
        ));
    }

    fn judge_pairs(&mut self) {
        let params = self.config.params();
        let controlled = std::mem::take(&mut self.controlled);
        let untracked = std::mem::take(&mut self.untracked);
        let skipped = std::mem::take(&mut self.skipped);
        self.worst.clear();
        self.worst.resize(untracked.len(), Outcome::default());
        let fastest = untracked
            .iter()
            .map(|u| speed_of(&u.target))
            .fold(0.0, f64::max);
        let widest = untracked
            .iter()
            .map(|u| held_r95(&u.target))
            .fold(0.0, f64::max);
        // The reach and the band of each controlled track, and how many untracked targets are in
        // the band: the most pairs the track can form (its exposure).
        self.bands.clear();
        let mut exposure = 0u64;
        for c in &controlled {
            let radius_m = mci::controlled_r95(c.target.r95_m);
            let full_m = Self::reach_of(&params, radius_m, speed_of(&c.target), widest, fastest);
            let reach_m = full_m.min(mci::MAX_COORD_M);
            let dlat = reach_m / M_PER_DEG;
            let start = untracked.partition_point(|u| u.lat < c.lat - dlat);
            let end = untracked
                .partition_point(|u| u.lat <= c.lat + dlat)
                .max(start);
            exposure += (end - start) as u64;
            self.bands.push(Band {
                reach_m,
                full_m,
                start,
                end,
            });
        }
        // In table order, unless the frame's pairs could pass the budget: then the tracks with the
        // most untracked targets in reach are judged first, ties to the lower address, so the
        // budget is spent where the exposure is.
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        order.extend(0..controlled.len());
        if exposure > u64::from(self.pair_budget) {
            let bands = &self.bands;
            order.sort_by(|&a, &b| {
                let size = |k: usize| bands.get(k).map_or(0, |band| band.end - band.start);
                let addr = |k: usize| controlled.get(k).map_or(0, |c| c.address);
                size(b).cmp(&size(a)).then(addr(a).cmp(&addr(b)))
            });
        }
        let mut unreached = order.len();
        for (place, &index) in order.iter().enumerate() {
            if self.frame.pairs_formed >= self.pair_budget {
                // The rest are counted, so every controlled track is on one line of the counts.
                self.frame.budget_hit = true;
                unreached = place;
                for _ in place..order.len() {
                    self.frame
                        .controlled
                        .add(&Judgement::NotJudged(Reason::PairBudget));
                }
                break;
            }
            let (Some(c), Some(band)) = (controlled.get(index), self.bands.get(index).copied())
            else {
                continue;
            };
            let reach_m = band.reach_m;
            // The smallest east scale any pair of the band can have, from the cosine at the
            // band's highest latitude: a pair whose longitude difference, at that scale, is
            // already beyond the reach cannot pass the exact test, and costs no trigonometry.
            let scale_floor = east_scale_floor(c.lat, reach_m);
            let mut best = Outcome::default();
            for (offset, u) in untracked.iter().enumerate().take(band.end).skip(band.start) {
                let mut dlon = u.lon - c.lon;
                if dlon > 180.0 {
                    dlon -= 360.0;
                } else if dlon < -180.0 {
                    dlon += 360.0;
                }
                if dlon.abs() * scale_floor * M_PER_DEG > reach_m + SCREEN_MARGIN_M {
                    continue;
                }
                let mut target = u.target;
                let (east_m, north_m) = offsets_m(c, u);
                if east_m.abs() > reach_m || north_m.abs() > reach_m {
                    continue;
                }
                self.frame.pairs_formed += 1;
                // The pair cannot close to the limit within the look-ahead: not predicted.
                let closing_m = oa_math::hypot(
                    u.target.vx_mps - c.target.vx_mps,
                    u.target.vy_mps - c.target.vy_mps,
                ) * params.look_ahead_s;
                if oa_math::hypot(east_m, north_m)
                    > params.h_m
                        + mci::controlled_r95(c.target.r95_m)
                        + held_r95(&u.target)
                        + closing_m
                        + SCREEN_MARGIN_M
                {
                    self.frame.pairs_screened_out += 1;
                    continue;
                }
                target.position = Point {
                    x_m: east_m,
                    y_m: north_m,
                };
                self.frame.pairs += 1;
                let horizontal_only = c.target.altitude_ft.is_none()
                    || c.target.rate_fpm.is_none()
                    || target.rate_fpm.is_none();
                self.frame.pairs_horizontal_only += u32::from(horizontal_only);
                match mci::judge_pair(&c.target, &target, &params) {
                    Judgement::Clear => {}
                    Judgement::NotJudged(why) => {
                        self.frame.pairs_not_judged.add(&Judgement::NotJudged(why));
                        best.refuse(why);
                        if let Some(slot) = self.worst.get_mut(offset) {
                            slot.refuse(why);
                        }
                    }
                    Judgement::Alert(alert) => {
                        self.count_over_cap_alert(c, &target, &params);
                        self.keep_alert(c.address, u.address, &alert);
                        best.alert(&alert);
                        if let Some(slot) = self.worst.get_mut(offset) {
                            slot.alert(&alert);
                        }
                    }
                }
            }
            // A track whose reach is held to the range of the solver: the untracked targets in the
            // part of the reach beyond it cannot be judged, and are not clear.
            if band.full_m > reach_m {
                self.mark_beyond_range(&untracked, c, band.full_m);
            }
            if c.ambiguous {
                self.frame
                    .controlled
                    .add(&Judgement::NotJudged(Reason::AmbiguousFlight));
            } else {
                self.frame.controlled.add(&best.judgement());
            }
        }
        // The untracked targets within reach of a controlled track that was not judged (skipped
        // by the tracker's flags, a refusal of the library, or the budget) are not read as clear.
        let budget_skipped = order
            .get(unreached..)
            .unwrap_or_default()
            .iter()
            .filter_map(|&k| controlled.get(k));
        for s in skipped.iter().chain(budget_skipped) {
            self.mark_neighbours(&params, &untracked, s, widest, fastest);
        }
        for slot in &self.worst {
            self.frame.untracked.add(&slot.judgement());
        }
        self.order = order;
        self.controlled = controlled;
        self.untracked = untracked;
        self.skipped = skipped;
    }

    /// Marks every untracked target in the reach box of `s` not judged, [`Reason::SkippedNeighbour`]:
    /// it is judged against the other tracks only. The reach is the one a judged track has, with the
    /// skipped track's own radius (not held to the cap) and speed.
    fn mark_neighbours(
        &mut self,
        params: &Params,
        untracked: &[Mover],
        s: &Mover,
        widest: f64,
        fastest: f64,
    ) {
        let radius = if s.target.r95_m.is_finite() && s.target.r95_m >= 0.0 {
            s.target.r95_m
        } else {
            // An unknown radius is as large as conflict alert's own cap.
            oa_ca::R95_CAP_M
        };
        let reach_m = Self::reach_of(params, radius, speed_of(&s.target), widest, fastest);
        let dlat = reach_m / M_PER_DEG;
        let start = untracked.partition_point(|u| u.lat < s.lat - dlat);
        let end = untracked
            .partition_point(|u| u.lat <= s.lat + dlat)
            .max(start);
        // As in `judge_pairs`: a target whose longitude difference, at the smallest east scale of
        // the band, is already beyond the reach cannot pass the exact test, and costs no
        // trigonometry.
        let scale_floor = east_scale_floor(s.lat, reach_m);
        for (offset, u) in untracked.iter().enumerate().take(end).skip(start) {
            let mut dlon = u.lon - s.lon;
            if dlon > 180.0 {
                dlon -= 360.0;
            } else if dlon < -180.0 {
                dlon += 360.0;
            }
            if dlon.abs() * scale_floor * M_PER_DEG > reach_m + SCREEN_MARGIN_M {
                continue;
            }
            let (east_m, north_m) = offsets_m(s, u);
            if east_m.abs() > reach_m || north_m.abs() > reach_m {
                continue;
            }
            if let Some(slot) = self.worst.get_mut(offset) {
                slot.refuse(Reason::SkippedNeighbour);
            }
            self.frame.skipped_neighbour_marks += 1;
        }
    }

    /// Marks every untracked target in the reach `full_m` of `c` that is outside the range of the
    /// solver (`MAX_COORD_M` either way) not judged, [`Reason::PositionOutOfRange`]: it is within what
    /// the track's radius and motion can reach, and cannot be judged, so it is never read as clear.
    fn mark_beyond_range(&mut self, untracked: &[Mover], c: &Mover, full_m: f64) {
        let dlat = full_m / M_PER_DEG;
        let start = untracked.partition_point(|u| u.lat < c.lat - dlat);
        let end = untracked
            .partition_point(|u| u.lat <= c.lat + dlat)
            .max(start);
        let scale_floor = east_scale_floor(c.lat, full_m);
        for (offset, u) in untracked.iter().enumerate().take(end).skip(start) {
            let mut dlon = u.lon - c.lon;
            if dlon > 180.0 {
                dlon -= 360.0;
            } else if dlon < -180.0 {
                dlon += 360.0;
            }
            if dlon.abs() * scale_floor * M_PER_DEG > full_m + SCREEN_MARGIN_M {
                continue;
            }
            let (east_m, north_m) = offsets_m(c, u);
            if east_m.abs() > full_m || north_m.abs() > full_m {
                continue;
            }
            if east_m.abs() <= mci::MAX_COORD_M && north_m.abs() <= mci::MAX_COORD_M {
                continue;
            }
            if let Some(slot) = self.worst.get_mut(offset) {
                slot.refuse(Reason::PositionOutOfRange);
            }
        }
    }

    fn keep_alert(&mut self, controlled: u32, untracked: u32, alert: &Alert) {
        self.current.push((controlled, untracked));
        if self.frame.alerts.len() < MAX_ALERTS {
            self.frame.alerts.push(MciAlert {
                controlled,
                untracked,
                state: alert.state,
                h_miss_m: alert.h_miss_m,
            });
        } else {
            self.frame.alerts_dropped = self.frame.alerts_dropped.saturating_add(1);
        }
    }

    /// The settings lines, only for a run that has a config.
    pub fn settings_text(config: &MciConfig) -> String {
        format!(
            "mci_config_sha256\t{}\nmci_look_ahead_s\t{}\nmci_base_ft\t{} (pressure altitude)\n\
             mci_horizontal_m\t{}\nmci_vertical_ft\t{}\n",
            oa_sha256::to_hex(&config.sha256()),
            config.look_ahead_s(),
            config.base_ft(),
            config.horizontal_m(),
            config.vertical_ft()
        )
    }
}

/// The report of a run: the totals, every reason named, nothing hidden.
pub fn report(totals: &MciTotals) -> String {
    let seen = totals.controlled.total();
    let per_controlled = |n: u64| {
        if seen == 0 {
            0.0
        } else {
            n as f64 / seen as f64
        }
    };
    let mut text = format!(
        "MCI: {} frames; alert episodes {} ({} first seen inside); peak simultaneous alerts {} (frame {}); \
         pair-frames inside {} entering {}; alerts past the per-frame cap {}\n",
        totals.frames,
        totals.episodes,
        totals.episodes_inside,
        totals.peak_alerts,
        totals.peak_second,
        totals.inside_frames,
        totals.entering_frames,
        totals.alerts_dropped
    );
    text.push_str(&format!(
        "MCI: controlled track-frames {} (judged {}, peak {} in a frame); pairs formed {}, screened out {}, predicted {} ({:.2} per controlled track-frame), \
         of them horizontal only {}; alert pair-frames per controlled track-frame {:.4}; frames at the pair budget {}\n",
        seen,
        totals.controlled.judged(),
        totals.controlled_peak,
        totals.pairs_formed,
        totals.pairs_screened_out,
        totals.pairs,
        per_controlled(totals.pairs),
        totals.pairs_horizontal_only,
        per_controlled(totals.inside_frames + totals.entering_frames),
        totals.frames_budget_hit
    ));
    let [active_air, active_ground, departed_air, departed_ground] = totals.plan_mix;
    text.push_str(&format!(
        "MCI: controlled track-frames by plan state: active airborne {active_air}, active not airborne {active_ground}, \
         departed airborne {departed_air}, departed not airborne {departed_ground} (airborne is an altitude above the base); coasting or uncertain {}\n",
        totals.controlled_poor
    ));
    for (side, counts) in [
        ("controlled", &totals.controlled),
        ("untracked", &totals.untracked),
    ] {
        text.push_str(&format!(
            "MCI: {side} target-frames clear {} inside {} entering {}; not judged, by reason:",
            counts.clear, counts.inside, counts.entering
        ));
        for reason in REASONS {
            text.push_str(&format!(" {reason:?} {}", counts.count(reason)));
        }
        text.push('\n');
    }
    text.push_str(&format!(
        "MCI: pairs not judged, by reason:{}; assumed still {}; product unavailable frames {}\n",
        REASONS
            .iter()
            .map(|r| format!(" {r:?} {}", totals.pairs_not_judged.count(*r)))
            .collect::<String>(),
        totals.velocity_unknown,
        totals.unavailable_frames
    ));
    text.push_str(&radius_lines(totals));
    text
}

/// The lines of the report about tracks near a track not judged and the radii of the tracks.
fn radius_lines(totals: &MciTotals) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "MCI: untracked target-frames not judged for a controlled track near them that was not judged (never clear) {}; \
         controlled radius over the cap of {} m {}, untracked {}\n\
         MCI: controlled tracks judged on a radius over the cap (the whole radius, never less than the cap) {}; alert pairs of them {}, of which the cap's radius would not have alerted {}\n",
        totals.skipped_neighbour_marks,
        mci::MAX_R95_M,
        totals.r95_above(0, mci::MAX_R95_M),
        totals.r95_above(1, mci::MAX_R95_M),
        totals.over_cap_judged,
        totals.over_cap_alerts,
        totals.over_cap_extra_alerts
    ));
    for (side, name) in [(0, "controlled"), (1, "untracked")] {
        let at = |q: f64| {
            totals
                .r95_quantile_m(side, q)
                .map_or_else(|| "none".to_string(), |m| format!("{m:.0}"))
        };
        text.push_str(&format!(
            "MCI: {name} 95 % radius, metres (bins of {R95_BIN_M:.0}): p99 {} p99.9 {} max {:.0}\n",
            at(0.99),
            at(0.999),
            totals.r95_max_m.get(side).copied().unwrap_or(0.0)
        ));
    }
    text
}

/// Whether alert `a` outranks `b`: inside over entering, the sooner entry (the caller keeps the
/// first of equals).
fn outranks(a: &Alert, b: &Alert) -> bool {
    match (a.state, b.state) {
        (State::Inside, State::Entering { .. }) => true,
        (State::Entering { in_s: x }, State::Entering { in_s: y }) => x < y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;

    // REQ: OA-DSP-134
    #[test]
    fn a_radius_that_is_not_a_distance_is_counted_in_the_last_bin_and_the_edge_of_a_bin_is_exact() {
        let mut t = MciTotals::default();
        for r in [f64::NAN, f64::INFINITY, -5.0, -0.001] {
            t.note_r95(0, r);
        }
        assert_eq!(t.r95_bins[0][R95_BINS - 1], 4);
        assert_eq!(t.r95_bins[0].iter().sum::<u64>(), 4);
        // 0 is the first bin, 99.9 too, 100 the second.
        for r in [0.0, 99.9, 100.0, 250.0, 350.0, 450.0] {
            t.note_r95(1, r);
        }
        assert_eq!(&t.r95_bins[1][..5], &[2, 1, 1, 1, 1]);
        // Above a limit on a bin edge counts whole bins past the bin that holds it.
        assert_eq!(t.r95_above(1, 300.0), 1);
        assert_eq!(t.r95_above(1, 299.9), 2);
        assert_eq!(t.r95_above(1, 200.0), 2);
        assert_eq!(t.r95_above(1, 0.0), 4);
        assert_eq!(t.r95_above(1, 100.0), 3);
        assert_eq!(t.r95_above(7, 0.0), 0);
        assert_eq!(t.r95_max_m[1], 450.0);
    }

    // REQ: OA-DSP-134
    #[test]
    fn the_smallest_east_scale_of_a_band_is_the_cosine_at_its_highest_latitude_held_to_a_floor() {
        let cos_deg = |d: f64| (d * RAD_PER_DEG).cos();
        for (lat, reach_deg) in [(0.0, 0.0), (60.0, 2.0), (-60.0, 2.0), (30.0, 10.0)] {
            let got = east_scale_floor(lat, reach_deg * M_PER_DEG);
            let want = cos_deg(f64::abs(lat) + reach_deg);
            assert!((got - want).abs() < 1e-12, "{lat} {reach_deg} {got} {want}");
        }
        // Past the pole the band is held to 90 degrees, and a cosine under 0.05 to 0.05.
        assert_eq!(east_scale_floor(89.0, 5.0 * M_PER_DEG), MIN_EAST_SCALE);
        assert_eq!(east_scale_floor(87.0, 0.5 * M_PER_DEG), MIN_EAST_SCALE);
        // Just over the floor it is the cosine: 87.1 degrees is 0.0506.
        let got = east_scale_floor(87.0, 0.1 * M_PER_DEG);
        assert!(
            (got - cos_deg(87.1)).abs() < 1e-12 && got > MIN_EAST_SCALE,
            "{got}"
        );
    }
}

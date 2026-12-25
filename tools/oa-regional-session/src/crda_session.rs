//! The converging-runway ghost in the regional session (OA-DSP-130). An option, off everywhere:
//! without a config the session holds nothing, evaluates nothing and no frame byte changes.
//!
//! The config is a strict text file of at most [`MAX_PAIRS`] pairs. A pair is two approaches and a
//! mode. Every number is an integer in the unit its key names (degrees as `_e7`, the course in
//! thousandths of a degree TRUE, not magnetic, lengths in whole metres) and the file states all of
//! them: nothing has a default. Every line a reader would have to guess at (repeated, missing,
//! unknown, out of order, out of range) is refused with its line number.
//!
//! Each frame, for each aircraft inside an approach's region, [`oa_terminal_aids::crda`] gives the
//! ghost on the other approach. A ghost is a position, nothing more: it has no data block, no
//! track number, no selection, no alert, and it is not in any list of aircraft; no safety net is
//! given it. An aircraft whose position the tracker flags as coasting, uncertain, jumped without a
//! second report or contradicted by radar gets no ghost, because a ghost of a position nobody
//! trusts would show a runway conflict nobody can check. Every ghost not kept is counted by name
//! in the status row. The geometry and limits are our own, not FAA values.

use crate::sectors::{name_text, parse_name};
use crate::surveillance::{ObservedTrack, ProductAvailability, SurveillanceFrame};
use oa_runway::plane::{plane_new, to_geo, to_local, Geo, Local, Plane, EXTENT_M};
use oa_terminal_aids::crda::{
    self, Approach, Mode, Outcome, Point, Refusal, RefusalCounts, REFUSALS,
};
use oa_track_core::{to_e7, NONE_I32, O_COAST, O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES, O_UNCERTAIN};

/// The most pairs a config holds. Our own choice.
pub const MAX_PAIRS: usize = 8;
/// The most ghosts kept on one frame. Our own choice; the lowest keys are kept and the rest are
/// counted in the status row. A key is the aircraft address, then the pair, then the approach the
/// ghost is on.
pub const MAX_GHOSTS: usize = 32;
/// The largest config file, bytes.
pub const MAX_CONFIG_BYTES: usize = 4 * 1024;
/// The longest region, metres: the local plane's reach, past which a position has no plane.
pub const MAX_LENGTH_M: u32 = 20_000;
/// The widest half-width, metres.
pub const MAX_HALF_WIDTH_M: u32 = 20_000;
/// The largest stagger, metres.
pub const MAX_STAGGER_M: u32 = 20_000;

const MAX_LAT_E7: i64 = 800_000_000;
const MAX_LON_E7: i64 = 1_800_000_000;
const COURSE_LIMIT_MDEG: i64 = 360_000;
/// The altitude limits a config may state, feet.
pub const MIN_LIMIT_FT: i64 = -2_000;
/// The highest altitude limit a config may state, feet.
pub const MAX_LIMIT_FT: i64 = 60_000;

/// One approach as the file states it.
// A7.2: cold struct, size guard waived; at most 16 per run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApproachSpec {
    pub name: [u8; 8],
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// Degrees TRUE clockwise from north, in thousandths, in `[0, 360000)`.
    pub course_mdeg: u32,
    pub length_m: u32,
    pub half_width_m: u32,
    /// The lowest pressure altitude, feet, at which an aircraft is inside the region.
    pub floor_ft: i32,
    /// The highest pressure altitude, feet, at which an aircraft is inside the region.
    pub ceiling_ft: i32,
}

/// How a pair adapts the ghost's distance.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairMode {
    Tie,
    Stagger { distance_m: u32 },
}

/// Two approaches and the mode between them.
// A7.2: cold struct, size guard waived; at most 8 per run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairSpec {
    pub approaches: [ApproachSpec; 2],
    pub mode: PairMode,
}

/// The config file, read and checked. Fixed capacity, so the option is plain `Copy` data in the
/// session options and costs nothing when absent.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrdaConfig {
    sha256: [u8; 32],
    count: u8,
    pairs: [PairSpec; MAX_PAIRS],
}

impl CrdaConfig {
    /// SHA-256 of the exact config bytes.
    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// The pairs the file states, in file order.
    pub fn pairs(&self) -> &[PairSpec] {
        self.pairs.get(..usize::from(self.count)).unwrap_or(&[])
    }
}

/// A whole number written as digits with an optional leading minus: no plus sign, no space, no
/// other character.
pub(crate) fn integer(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || digits.len() > 11 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

/// The value of `key=value` in a token, checked against `lo..=hi`.
fn keyed(token: Option<&&str>, key: &str, lo: i64, hi: i64) -> Result<i64, String> {
    let token = token.ok_or_else(|| format!("{key}= is missing"))?;
    let value = token
        .strip_prefix(key)
        .and_then(|rest| rest.strip_prefix('='))
        .ok_or_else(|| format!("expected {key}=NUMBER, found {}", clip(token)))?;
    let number =
        integer(value).ok_or_else(|| format!("{key}={} is not a whole number", clip(value)))?;
    if (lo..=hi).contains(&number) {
        Ok(number)
    } else {
        Err(format!("{key}={number} is outside {lo} to {hi}"))
    }
}

/// A token shown in a refusal: at most 16 characters, nothing that is not printable ASCII.
pub(crate) fn clip(text: &str) -> String {
    text.chars()
        .take(16)
        .map(|c| if c.is_ascii_graphic() { c } else { '?' })
        .collect()
}

pub(crate) fn approach_line(fields: &[&str]) -> Result<ApproachSpec, String> {
    let name = fields.get(1).ok_or("approach has no name")?;
    let name = parse_name(name)?;
    let value = |index: usize, key: &str, lo: i64, hi: i64| keyed(fields.get(index), key, lo, hi);
    let lat_e7 = value(2, "lat_e7", -MAX_LAT_E7, MAX_LAT_E7)?;
    let lon_e7 = value(3, "lon_e7", -MAX_LON_E7, MAX_LON_E7)?;
    let course = value(4, "course_mdeg", 0, COURSE_LIMIT_MDEG - 1)?;
    let length = value(5, "length_m", 1, i64::from(MAX_LENGTH_M))?;
    let half_width = value(6, "half_width_m", 1, i64::from(MAX_HALF_WIDTH_M))?;
    let floor = value(7, "floor_ft", MIN_LIMIT_FT, MAX_LIMIT_FT)?;
    let ceiling = value(8, "ceiling_ft", MIN_LIMIT_FT, MAX_LIMIT_FT)?;
    if floor >= ceiling {
        return Err(format!(
            "floor_ft={floor} is not below ceiling_ft={ceiling}; give a floor below the ceiling"
        ));
    }
    if fields.len() > 9 {
        return Err(
            "approach has more than lat_e7 lon_e7 course_mdeg length_m half_width_m \
                    floor_ft ceiling_ft"
                .into(),
        );
    }
    Ok(ApproachSpec {
        name,
        lat_e7: i32::try_from(lat_e7).map_err(|_| "lat_e7 width")?,
        lon_e7: i32::try_from(lon_e7).map_err(|_| "lon_e7 width")?,
        course_mdeg: u32::try_from(course).map_err(|_| "course width")?,
        length_m: u32::try_from(length).map_err(|_| "length width")?,
        half_width_m: u32::try_from(half_width).map_err(|_| "half width")?,
        floor_ft: i32::try_from(floor).map_err(|_| "floor width")?,
        ceiling_ft: i32::try_from(ceiling).map_err(|_| "ceiling width")?,
    })
}

fn mode_line(fields: &[&str]) -> Result<PairMode, String> {
    match fields {
        ["mode", "tie"] => Ok(PairMode::Tie),
        ["mode", "stagger", metres] => {
            let value = integer(metres)
                .filter(|v| (1..=i64::from(MAX_STAGGER_M)).contains(v))
                .ok_or_else(|| {
                    format!(
                        "stagger {} is not a whole number of metres from 1 to {MAX_STAGGER_M}",
                        clip(metres)
                    )
                })?;
            Ok(PairMode::Stagger {
                distance_m: u32::try_from(value).map_err(|_| "stagger width")?,
            })
        }
        _ => Err("mode is not `mode tie` or `mode stagger METRES`".into()),
    }
}

/// A pair being read: the line its `pair` header is on, and what it holds so far.
struct Open {
    header: usize,
    mode: Option<PairMode>,
    approaches: [Option<ApproachSpec>; 2],
}

impl Open {
    fn close(self) -> Result<PairSpec, String> {
        let line = self.header;
        let mode = self
            .mode
            .ok_or_else(|| format!("crda config line {line}: the pair has no mode"))?;
        match self.approaches {
            [Some(a), Some(b)] => Ok(PairSpec {
                approaches: [a, b],
                mode,
            }),
            [Some(_), None] => Err(format!(
                "crda config line {line}: the pair has one approach, not two"
            )),
            _ => Err(format!(
                "crda config line {line}: the pair has no approach, not two"
            )),
        }
    }
}

/// Reads a CRDA config. Blank lines and lines starting `#` are skipped. A pair is a line `pair`,
/// one line `mode tie` or `mode stagger METRES`, and two lines
/// `approach NAME lat_e7=N lon_e7=N course_mdeg=N length_m=N half_width_m=N floor_ft=N
/// ceiling_ft=N`, in that order of keys. The course is degrees TRUE in thousandths. The floor and
/// ceiling are feet of the frame's own altitude, which is pressure altitude (1013.25 hPa),
/// uncorrected: the frame holds no corrected altitude. A repeated line, a missing one, an unknown
/// one, a repeated approach name, more than [`MAX_PAIRS`] pairs and a file over
/// [`MAX_CONFIG_BYTES`] are refused with the line number, and a file with no pair is refused.
pub fn parse_config(bytes: &[u8]) -> Result<CrdaConfig, String> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "crda config is {} bytes, over the {MAX_CONFIG_BYTES} allowed; shorten the file and start again",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "crda config line {}: not UTF-8",
            crate::input::utf8_error_line(bytes, &e)
        )
    })?;
    let blank = PairSpec {
        approaches: [ApproachSpec {
            name: [0; 8],
            lat_e7: 0,
            lon_e7: 0,
            course_mdeg: 0,
            length_m: 1,
            half_width_m: 1,
            floor_ft: 0,
            ceiling_ft: 1,
        }; 2],
        mode: PairMode::Tie,
    };
    let mut config = CrdaConfig {
        sha256: oa_sha256::sha256(bytes),
        count: 0,
        pairs: [blank; MAX_PAIRS],
    };
    let mut open: Option<Open> = None;
    let push = |config: &mut CrdaConfig, pair: PairSpec| -> Result<(), String> {
        let slot = config
            .pairs
            .get_mut(usize::from(config.count))
            .ok_or_else(|| format!("crda config holds more than {MAX_PAIRS} pairs"))?;
        *slot = pair;
        config.count += 1;
        Ok(())
    };
    for (index, line) in text.lines().enumerate() {
        let number = index.saturating_add(1);
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.first().is_none_or(|first| first.starts_with('#')) {
            continue;
        }
        let fail = |reason: String| format!("crda config line {number}: {reason}");
        match fields.as_slice() {
            ["pair"] => {
                if let Some(done) = open.take() {
                    push(&mut config, done.close()?)?;
                }
                if usize::from(config.count) >= MAX_PAIRS {
                    return Err(fail(format!("more than {MAX_PAIRS} pairs; remove pairs")));
                }
                open = Some(Open {
                    header: number,
                    mode: None,
                    approaches: [None, None],
                });
            }
            ["mode", ..] => {
                let pair = open.as_mut().ok_or_else(|| {
                    fail("mode before any pair; put the mode after its pair".into())
                })?;
                if pair.mode.is_some() {
                    return Err(fail("the pair's mode is repeated; give it once".into()));
                }
                pair.mode = Some(mode_line(&fields).map_err(fail)?);
            }
            ["approach", ..] => {
                let pair = open.as_mut().ok_or_else(|| {
                    fail("approach before any pair; put the approach after its pair".into())
                })?;
                let spec = approach_line(&fields).map_err(fail)?;
                let repeated = config
                    .pairs()
                    .iter()
                    .flat_map(|p| p.approaches.iter())
                    .chain(pair.approaches.iter().flatten())
                    .any(|a| a.name == spec.name);
                if repeated {
                    return Err(fail(format!(
                        "approach {} is repeated; name each approach once",
                        name_text(&spec.name)
                    )));
                }
                match pair.approaches.iter_mut().find(|slot| slot.is_none()) {
                    Some(slot) => *slot = Some(spec),
                    None => return Err(fail("the pair has a third approach; name two".into())),
                }
            }
            _ => {
                return Err(fail(
                    "not pair, mode tie, mode stagger METRES or approach NAME lat_e7=N lon_e7=N \
                     course_mdeg=N length_m=N half_width_m=N floor_ft=N ceiling_ft=N"
                        .into(),
                ))
            }
        }
    }
    if let Some(done) = open.take() {
        push(&mut config, done.close()?)?;
    }
    if config.count == 0 {
        return Err("crda config names no pair; add a pair and start again".into());
    }
    Ok(config)
}

/// Why an aircraft inside an approach's region has no ghost on this frame. Each has a slot in
/// [`CrdaFrame::stopped`] and a name in the status row.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The track is coasting (`O_COAST`): its position is a prediction, not a measurement.
    Coasting,
    /// The track's 95% radius is past the coast limit (`O_UNCERTAIN`), which includes a report
    /// that fails the 91.227 bar: the position is shown, not known well.
    Uncertain,
    /// The last position jumped and no second report confirms it (`O_MOVE_UNCONFIRMED`).
    MoveUnconfirmed,
    /// A radar contradicts the track's position (`O_RADAR_DISAGREES`).
    RadarDisagrees,
    /// The frame has no flag for the track, so nothing can say its position is good.
    FlagsUnknown,
    /// The aircraft is inside the region on the map but the frame has no altitude for it, so the
    /// altitude limits cannot say whether it is inside.
    NoAltitude,
    /// The ghost's position has no plane or does not fit the coordinates the session keeps.
    NotPlaced,
    /// The aircraft's own report puts it on the ground (OA-CA-079): a held track on the ground is
    /// no traffic on the approach.
    OnGround,
}

/// Every [`Stopped`], in the order of [`CrdaFrame::stopped`] and of the status row.
pub const STOPPED: [Stopped; 8] = [
    Stopped::Coasting,
    Stopped::Uncertain,
    Stopped::MoveUnconfirmed,
    Stopped::RadarDisagrees,
    Stopped::FlagsUnknown,
    Stopped::NoAltitude,
    Stopped::NotPlaced,
    Stopped::OnGround,
];

fn stopped_index(why: Stopped) -> usize {
    match why {
        Stopped::Coasting => 0,
        Stopped::Uncertain => 1,
        Stopped::MoveUnconfirmed => 2,
        Stopped::RadarDisagrees => 3,
        Stopped::FlagsUnknown => 4,
        Stopped::NoAltitude => 5,
        Stopped::NotPlaced => 6,
        Stopped::OnGround => 7,
    }
}

/// The name in the status row.
pub fn stopped_name(why: Stopped) -> &'static str {
    match why {
        Stopped::Coasting => "COASTING",
        Stopped::Uncertain => "UNCERTAIN",
        Stopped::MoveUnconfirmed => "MOVE UNCONFIRMED",
        Stopped::RadarDisagrees => "RADAR DISAGREES",
        Stopped::FlagsUnknown => "FLAGS UNKNOWN",
        Stopped::NoAltitude => "NO ALTITUDE",
        Stopped::NotPlaced => "NOT PLACED",
        Stopped::OnGround => "ON GROUND",
    }
}

/// The name of a library refusal in the status row.
pub fn refusal_name(why: Refusal) -> &'static str {
    match why {
        Refusal::PositionNotFinite => "POSITION NOT FINITE",
        Refusal::PositionOutOfRange => "POSITION OUT OF RANGE",
        Refusal::ReferenceNotFinite => "REFERENCE NOT FINITE",
        Refusal::ReferenceOutOfRange => "REFERENCE OUT OF RANGE",
        Refusal::CourseNotFinite => "COURSE NOT FINITE",
        Refusal::CourseOutOfRange => "COURSE OUT OF RANGE",
        Refusal::MaxDistanceNotFinite => "LENGTH NOT FINITE",
        Refusal::MaxDistanceOutOfRange => "LENGTH OUT OF RANGE",
        Refusal::HalfWidthNotFinite => "HALF WIDTH NOT FINITE",
        Refusal::HalfWidthOutOfRange => "HALF WIDTH OUT OF RANGE",
        Refusal::StaggerNotFinite => "STAGGER NOT FINITE",
        Refusal::StaggerOutOfRange => "STAGGER OUT OF RANGE",
    }
}

pub(crate) fn stopped_for(flags: u16) -> Option<Stopped> {
    if flags & O_COAST != 0 {
        Some(Stopped::Coasting)
    } else if flags & O_UNCERTAIN != 0 {
        Some(Stopped::Uncertain)
    } else if flags & O_MOVE_UNCONFIRMED != 0 {
        Some(Stopped::MoveUnconfirmed)
    } else if flags & O_RADAR_DISAGREES != 0 {
        Some(Stopped::RadarDisagrees)
    } else {
        None
    }
}

/// One kept ghost. Plain data: it names the aircraft it came from for the label, and nothing
/// else about it.
// A7.2: cold struct, size guard waived; at most MAX_GHOSTS per frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrdaGhost {
    /// The aircraft the ghost is of.
    pub address: u32,
    /// The pair, in file order from 0.
    pub pair: u8,
    /// The approach of the pair the ghost is on, 0 or 1.
    pub on_approach: u8,
    pub lat_e7: i32,
    pub lon_e7: i32,
}

impl CrdaGhost {
    fn key(&self) -> (u32, u8, u8) {
        (self.address, self.pair, self.on_approach)
    }
}

/// What one frame gave. The ghosts vector is reserved once for [`MAX_GHOSTS`].
// A7.2: cold struct, size guard waived; one per run.
#[derive(Debug, PartialEq, Eq)]
pub struct CrdaFrame {
    /// The kept ghosts, lowest key first.
    pub ghosts: Vec<CrdaGhost>,
    /// Ghosts stopped by a track flag or a missing position, by [`stopped_index`].
    pub stopped: [u32; STOPPED.len()],
    /// Ghosts left out because [`MAX_GHOSTS`] were already kept with lower keys.
    pub over_capacity: u32,
    /// What the library counted: ghosts, no ghosts, and each refusal.
    pub counts: RefusalCounts,
    /// The frame had no track product, so no aircraft was looked at.
    pub tracks_unavailable: bool,
}

impl Clone for CrdaFrame {
    fn clone(&self) -> Self {
        let mut ghosts = Vec::with_capacity(MAX_GHOSTS);
        ghosts.extend_from_slice(&self.ghosts);
        Self {
            ghosts,
            stopped: self.stopped,
            over_capacity: self.over_capacity,
            counts: self.counts,
            tracks_unavailable: self.tracks_unavailable,
        }
    }
}

impl CrdaFrame {
    pub(crate) fn new() -> Self {
        Self {
            ghosts: Vec::with_capacity(MAX_GHOSTS),
            stopped: [0; STOPPED.len()],
            over_capacity: 0,
            counts: RefusalCounts::default(),
            tracks_unavailable: false,
        }
    }

    fn clear(&mut self) {
        self.ghosts.clear();
        self.stopped = [0; STOPPED.len()];
        self.over_capacity = 0;
        self.counts = RefusalCounts::default();
        self.tracks_unavailable = false;
    }

    /// The text for the track-loss row, only when something is wrong: a ghost was not drawn (stopped,
    /// refused or over capacity), a ghost kept was outside the picture, or the tracks were
    /// unavailable. It is [`Self::status_text`] and, for ghosts outside the picture, ` OFF PICTURE
    /// n`. `None` otherwise: when every ghost is drawn the ghosts are the status, and the row (red
    /// is for alerts only) shows nothing.
    pub fn strip_text(&self, off_picture: u32) -> Option<String> {
        if !self.tracks_unavailable && self.not_drawn() == 0 && off_picture == 0 {
            return None;
        }
        let mut text = self.status_text();
        if off_picture > 0 {
            text.push_str(&format!(" OFF PICTURE {off_picture}"));
        }
        Some(text)
    }

    /// How many ghosts were not kept, for any reason.
    pub fn not_drawn(&self) -> u32 {
        let refused = self
            .counts
            .refused
            .iter()
            .fold(0u32, |s, n| s.saturating_add(*n));
        let stopped = self.stopped.iter().fold(0u32, |s, n| s.saturating_add(*n));
        refused
            .saturating_add(stopped)
            .saturating_add(self.over_capacity)
    }

    /// Keeps a ghost if it is among the [`MAX_GHOSTS`] lowest keys, else counts it. No allocation:
    /// the vector was reserved for the most it holds.
    fn keep(&mut self, ghost: CrdaGhost) {
        if self.ghosts.len() >= MAX_GHOSTS {
            self.over_capacity = self.over_capacity.saturating_add(1);
            match self.ghosts.last() {
                Some(last) if ghost.key() < last.key() => {
                    self.ghosts.pop();
                }
                _ => return,
            }
        }
        let at = self
            .ghosts
            .partition_point(|held| held.key() <= ghost.key());
        self.ghosts.insert(at, ghost);
    }

    fn stop(&mut self, why: Stopped) {
        if let Some(slot) = self.stopped.get_mut(stopped_index(why)) {
            *slot = slot.saturating_add(1);
        }
    }

    /// The status row: the ghosts kept, the ones not, and each reason by name with its count.
    /// `CRDA 33 GHOSTS` never appears: at most [`MAX_GHOSTS`] are kept and the rest are named
    /// `OVER CAPACITY`.
    pub fn status_text(&self) -> String {
        if self.tracks_unavailable {
            return "CRDA NO TRACK PRODUCT, NO GHOSTS".to_owned();
        }
        let mut text = format!(
            "CRDA {} GHOSTS, {} NOT DRAWN",
            self.ghosts.len(),
            self.not_drawn()
        );
        let mut add = |name: &str, count: u32| {
            if count > 0 {
                text.push_str(&format!(" {name} {count}"));
            }
        };
        for why in STOPPED {
            add(
                stopped_name(why),
                self.stopped.get(stopped_index(why)).copied().unwrap_or(0),
            );
        }
        add("OVER CAPACITY", self.over_capacity);
        for why in REFUSALS {
            add(refusal_name(why), crda::refusal_count(&self.counts, why));
        }
        text
    }
}

/// One pair with its plane and the library's inputs, made once.
#[derive(Clone, Copy)]
struct PairGeometry {
    plane: Plane,
    approaches: [Approach; 2],
    /// Each approach's floor and ceiling, feet.
    limits: [(i32, i32); 2],
    mode: Mode,
}

/// The session's ghosts: the config's pairs and the last frame's result.
pub struct CrdaSession {
    sha256: [u8; 32],
    pairs: Vec<PairGeometry>,
    frame: CrdaFrame,
}

impl Clone for CrdaSession {
    fn clone(&self) -> Self {
        let mut pairs = Vec::with_capacity(MAX_PAIRS);
        pairs.extend_from_slice(&self.pairs);
        Self {
            sha256: self.sha256,
            pairs,
            frame: self.frame.clone(),
        }
    }
}

#[path = "crda_session_state.rs"]
pub(crate) mod state;

pub(crate) fn degrees_e7(value: i32) -> f64 {
    f64::from(value) / 1.0e7
}

pub(crate) fn distance(local: Local) -> f64 {
    oa_ieee::sqrt(local.east_m * local.east_m + local.north_m * local.north_m)
}

fn geometry(index: usize, pair: &PairSpec) -> Result<PairGeometry, String> {
    let label =
        |a: &ApproachSpec| format!("crda pair {} approach {}", index + 1, name_text(&a.name));
    let [first, second] = &pair.approaches;
    // The plane is about the midpoint of the two reference points, so each reaches the most.
    let mid = |a: i32, b: i32| -> Result<f64, String> {
        let mid = (i64::from(a) + i64::from(b)) / 2;
        Ok(degrees_e7(
            i32::try_from(mid).map_err(|_| "midpoint width")?,
        ))
    };
    let plane = plane_new(
        mid(first.lat_e7, second.lat_e7)?,
        mid(first.lon_e7, second.lon_e7)?,
    )
    .ok_or_else(|| format!("crda pair {} has no local plane at its midpoint", index + 1))?;
    let mut built = [Approach {
        reference: Point {
            east_m: 0.0,
            north_m: 0.0,
        },
        course_deg: 0.0,
        max_distance_m: 1.0,
        half_width_m: 1.0,
    }; 2];
    for (slot, spec) in built.iter_mut().zip(&pair.approaches) {
        let geo = Geo {
            lat_deg: degrees_e7(spec.lat_e7),
            lon_deg: degrees_e7(spec.lon_e7),
        };
        let local = to_local(&plane, geo).ok_or_else(|| {
            format!(
                "{} is more than {EXTENT_M} m from the pair's midpoint",
                label(spec)
            )
        })?;
        // Every point of the region must have a plane: an aircraft with none is then known to be
        // outside every region of the pair, and is not a count.
        let reach = distance(local) + f64::from(spec.length_m) + f64::from(spec.half_width_m);
        if reach > EXTENT_M {
            return Err(format!(
                "{} reaches {reach} m from the pair's midpoint, past the plane's {EXTENT_M} m; shorten or move the approach",
                label(spec)
            ));
        }
        *slot = Approach {
            reference: Point {
                east_m: local.east_m,
                north_m: local.north_m,
            },
            course_deg: f64::from(spec.course_mdeg) / 1000.0,
            max_distance_m: f64::from(spec.length_m),
            half_width_m: f64::from(spec.half_width_m),
        };
    }
    Ok(PairGeometry {
        plane,
        approaches: built,
        limits: [
            (first.floor_ft, first.ceiling_ft),
            (second.floor_ft, second.ceiling_ft),
        ],
        mode: match pair.mode {
            PairMode::Tie => Mode::Tie,
            PairMode::Stagger { distance_m } => Mode::Stagger {
                distance_m: f64::from(distance_m),
            },
        },
    })
}

impl CrdaSession {
    /// The session for a config, or the pair it refuses and why. Reserves what the config can use:
    /// [`MAX_PAIRS`] pair rows and [`MAX_GHOSTS`] ghost rows, about 2 KiB; nothing at all when the
    /// run gave no config.
    pub fn new(config: &CrdaConfig) -> Result<Box<Self>, String> {
        let mut pairs = Vec::with_capacity(MAX_PAIRS);
        for (index, pair) in config.pairs().iter().enumerate() {
            pairs.push(geometry(index, pair)?);
        }
        Ok(Box::new(Self {
            sha256: config.sha256(),
            pairs,
            frame: CrdaFrame::new(),
        }))
    }

    /// The digest of the config file this session runs under.
    pub fn config_sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// Checks the digest of the config a log was written under against this session's.
    pub(crate) fn check_config(&self, logged: &[u8; 32]) -> Result<(), String> {
        if *logged == self.sha256 {
            Ok(())
        } else {
            Err(format!(
                "crda config {} is not the one the log was written under, {}; start with the config the log was written under",
                oa_sha256::to_hex(&self.sha256),
                oa_sha256::to_hex(logged)
            ))
        }
    }

    /// The last frame's result.
    pub fn frame(&self) -> &CrdaFrame {
        &self.frame
    }

    /// Evaluates one tracker frame: for each track that is inside an approach's region, the ghost
    /// on the other approach, kept or counted by name. Work is at most tracks times
    /// `2 * MAX_PAIRS` library calls and [`MAX_GHOSTS`] moves per kept ghost; nothing is
    /// allocated.
    pub fn evaluate(&mut self, frame: &SurveillanceFrame, ground: &[u8]) {
        let available = frame.track_product == ProductAvailability::Available;
        self.evaluate_rows_with_ground(available, (&frame.tracks, &frame.flags, ground));
    }

    /// [`Self::evaluate`] on the frame's own columns: whether the tracker product is available,
    /// the tracks and the tracker's flag for each (a track with no flag is counted, not shown).
    #[cfg(test)]
    pub(crate) fn evaluate_rows(
        &mut self,
        available: bool,
        tracks: &[ObservedTrack],
        flags: &[u16],
    ) {
        self.evaluate_rows_with_ground(available, (tracks, flags, &[]));
    }

    /// [`Self::evaluate_rows`] with the frame's ground column, one byte for each track in its
    /// order (`rows` are the tracks, their flags and that column; OA-CA-079).
    pub(crate) fn evaluate_rows_with_ground(
        &mut self,
        available: bool,
        rows: (&[ObservedTrack], &[u16], &[u8]),
    ) {
        let (tracks, flags, ground) = rows;
        self.frame.clear();
        if !available {
            self.frame.tracks_unavailable = true;
            return;
        }
        for (row, track) in tracks.iter().enumerate() {
            let flags = flags.get(row).copied();
            let geo = Geo {
                lat_deg: degrees_e7(track.lat_e7),
                lon_deg: degrees_e7(track.lon_e7),
            };
            for (pair_index, pair) in self.pairs.iter().enumerate() {
                // A position with no plane is outside every region of the pair.
                let Some(local) = to_local(&pair.plane, geo) else {
                    continue;
                };
                let position = Point {
                    east_m: local.east_m,
                    north_m: local.north_m,
                };
                for own in 0..2usize {
                    let on = 1 - own;
                    let (Some(own_approach), Some(other)) =
                        (pair.approaches.get(own), pair.approaches.get(on))
                    else {
                        continue;
                    };
                    let outcome = crda::ghost_counted(
                        position,
                        own_approach,
                        other,
                        pair.mode,
                        &mut self.frame.counts,
                    );
                    let Some(Outcome::Ghost(ghost)) = outcome else {
                        continue;
                    };
                    // The altitude is the frame's own, pressure altitude, uncorrected. Outside
                    // the limits the aircraft is outside the region: no ghost and no count.
                    let Some(&(floor_ft, ceiling_ft)) = pair.limits.get(own) else {
                        continue;
                    };
                    if track.altitude_ft == NONE_I32 {
                        self.frame.stop(Stopped::NoAltitude);
                        continue;
                    }
                    if track.altitude_ft < floor_ft || track.altitude_ft > ceiling_ft {
                        continue;
                    }
                    // An aircraft reporting on the ground is no traffic on the approach (OA-CA-079).
                    if crate::surveillance::on_ground_at(ground, row) {
                        self.frame.stop(Stopped::OnGround);
                        continue;
                    }
                    let Some(flags) = flags else {
                        self.frame.stop(Stopped::FlagsUnknown);
                        continue;
                    };
                    if let Some(why) = stopped_for(flags) {
                        self.frame.stop(why);
                        continue;
                    }
                    let placed = to_geo(
                        &pair.plane,
                        Local {
                            east_m: ghost.position.east_m,
                            north_m: ghost.position.north_m,
                        },
                    )
                    .and_then(|g| Some((to_e7(g.lat_deg)?, to_e7(g.lon_deg)?)));
                    let (Some((lat_e7, lon_e7)), Ok(pair_id), Ok(on_approach)) =
                        (placed, u8::try_from(pair_index), u8::try_from(on))
                    else {
                        self.frame.stop(Stopped::NotPlaced);
                        continue;
                    };
                    self.frame.keep(CrdaGhost {
                        address: track.address,
                        pair: pair_id,
                        on_approach,
                        lat_e7,
                        lon_e7,
                    });
                }
            }
        }
    }

    /// The run-settings lines: the digest and each pair as the file stated it.
    pub fn settings_text(config: &CrdaConfig) -> String {
        let mut text = format!(
            "crda_config_sha256\t{}\ncrda_pairs\t{}\n",
            oa_sha256::to_hex(&config.sha256()),
            config.pairs().len()
        );
        for (index, pair) in config.pairs().iter().enumerate() {
            let mode = match pair.mode {
                PairMode::Tie => "tie".to_owned(),
                PairMode::Stagger { distance_m } => format!("stagger {distance_m} m"),
            };
            text.push_str(&format!("crda_pair_{}\tmode {mode}", index + 1));
            for a in &pair.approaches {
                text.push_str(&format!(
                    " | {} lat_e7={} lon_e7={} course_mdeg={} (true) length_m={} half_width_m={} floor_ft={} ceiling_ft={} (pressure altitude)",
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
            text.push('\n');
        }
        text
    }
}

#[cfg(test)]
#[path = "crda_session_seventh_tests.rs"]
mod seventh_tests;

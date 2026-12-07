//! The keys of an MSAW configuration (**core**): what each is, the range `msaw_check` allows and
//! what it does. `msaw_check` reads these rows, and `tools/gen_handbook_ref.py` writes the
//! handbook's adaptation table from them, so neither can differ from the other. Rows are kept in
//! the shape that script reads: one `KeyDoc` literal per const, bounds as a number, a const name,
//! a product of those, or `Field("other_key")`, and strings on one line.

use crate::state::MAX_POINTS_LIMIT;
use crate::types::{
    MAX_CLEARANCE_FT, MAX_CORRIDORS, MAX_LOOK_AHEAD_S, MAX_OPEN_LIMIT, MAX_SAMPLES,
    MAX_SPEED_LIMIT_MPS, MAX_TRACKS_LIMIT,
};
use oa_safety::keys::{Bound, KeyDoc};

pub const MSAW_MAX_TRACKS: KeyDoc = KeyDoc {
    name: "max_tracks",
    ty: "usize",
    unit: "tracks",
    min: Bound::Incl(1.0),
    max: Bound::Incl(MAX_TRACKS_LIMIT as f64),
    purpose: "Tracks per cycle: the capacity of every per-track table, allocated whole at start.",
    also: "",
};
pub const MSAW_MAX_OPEN: KeyDoc = KeyDoc {
    name: "max_open",
    ty: "usize",
    unit: "alerts",
    min: Bound::Incl(1.0),
    max: Bound::Incl(MAX_OPEN_LIMIT as f64),
    purpose: "Open alerts at once.",
    also: "",
};
pub const MSAW_TRACK_BUDGET: KeyDoc = KeyDoc {
    name: "track_budget",
    ty: "usize",
    unit: "tracks",
    min: Bound::Incl(1.0),
    max: Bound::Unbounded,
    purpose: "Tracks evaluated per cycle; above it the lowest predicted altitudes are evaluated first and the rest are counted.",
    also: "",
};
pub const MSAW_LOOK_AHEAD_S: KeyDoc = KeyDoc {
    name: "look_ahead_s",
    ty: "f64",
    unit: "s",
    min: Bound::Excl(0.0),
    max: Bound::Incl(MAX_LOOK_AHEAD_S),
    purpose: "How far ahead a track's path is tested against the floor.",
    also: "The query radius of a sample point (largest track radius plus velocity_uncertainty_mps times look_ahead_s plus half a sample step at max_speed_mps) must stay inside the lookup bound (refused as look_ahead_s and samples: query radius beyond the bound).",
};
pub const MSAW_WARNING_S: KeyDoc = KeyDoc {
    name: "warning_s",
    ty: "f64",
    unit: "s",
    min: Bound::Incl(0.0),
    max: Bound::Field("look_ahead_s"),
    purpose: "A violation within this many seconds is a warning, otherwise a caution.",
    also: "",
};
pub const MSAW_SAMPLES: KeyDoc = KeyDoc {
    name: "samples",
    ty: "usize",
    unit: "samples",
    min: Bound::Incl(2.0),
    max: Bound::Incl(MAX_SAMPLES as f64),
    purpose: "Sample points per track along the predicted path.",
    also: "",
};
pub const MSAW_TRACKS_TIMES_SAMPLES: KeyDoc = KeyDoc {
    name: "max_tracks times samples",
    ty: "usize",
    unit: "points",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_POINTS_LIMIT as f64),
    purpose: "Sample points of one cycle, allocated whole.",
    also: "Derived: max_tracks times samples.",
};
pub const MSAW_HYSTERESIS_NS: KeyDoc = KeyDoc {
    name: "hysteresis_ns",
    ty: "i64",
    unit: "ns",
    min: Bound::Excl(0.0),
    max: Bound::Unbounded,
    purpose: "An alert whose track has been clear this long ends.",
    also: "",
};
pub const MSAW_TERRAIN_CLEARANCE_FT: KeyDoc = KeyDoc {
    name: "terrain_clearance_ft",
    ty: "i32",
    unit: "ft",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_CLEARANCE_FT as f64),
    purpose: "Clearance required above terrain.",
    also: "",
};
pub const MSAW_OBSTACLE_CLEARANCE_FT: KeyDoc = KeyDoc {
    name: "obstacle_clearance_ft",
    ty: "i32",
    unit: "ft",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_CLEARANCE_FT as f64),
    purpose: "Clearance required above an obstacle top.",
    also: "",
};
pub const MSAW_APPROACH_ALLOWANCE_FT: KeyDoc = KeyDoc {
    name: "approach_allowance_ft",
    ty: "i32",
    unit: "ft",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_CLEARANCE_FT as f64),
    purpose:
        "Inside a corridor the surface is held this far below the published altitude at the fix.",
    also: "",
};
pub const MSAW_APPROACH_MIN_CLEARANCE_FT: KeyDoc = KeyDoc {
    name: "approach_min_clearance_ft",
    ty: "i32",
    unit: "ft",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_CLEARANCE_FT as f64),
    purpose: "Clearance above terrain and obstacle tops inside an approach or runway corridor.",
    also: "",
};
pub const MSAW_DEPARTURE_MIN_CLEARANCE_FT: KeyDoc = KeyDoc {
    name: "departure_min_clearance_ft",
    ty: "i32",
    unit: "ft",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_CLEARANCE_FT as f64),
    purpose: "Clearance above terrain and obstacle tops inside a departure corridor.",
    also: "",
};
pub const MSAW_MAX_SPEED_MPS: KeyDoc = KeyDoc {
    name: "max_speed_mps",
    ty: "f64",
    unit: "m/s",
    min: Bound::Excl(0.0),
    max: Bound::Incl(MAX_SPEED_LIMIT_MPS),
    purpose: "A row faster than this is refused as bad.",
    also: "",
};
pub const MSAW_WIDE_DEGRADE_SHARE: KeyDoc = KeyDoc {
    name: "wide_degrade_share",
    ty: "f64",
    unit: "share",
    min: Bound::Incl(0.0),
    max: Bound::Incl(1.0),
    purpose: "The net reads degraded when more than this share of a cycle's airborne tracks have a 95 % radius above WIDE_R95_M.",
    also: "",
};
pub const MSAW_MAX_ALTITUDE_AGE_S: KeyDoc = KeyDoc {
    name: "max_altitude_age_s",
    ty: "f64",
    unit: "s",
    min: Bound::Excl(0.0),
    max: Bound::Unbounded,
    purpose: "A track whose latest barometric altitude is older than this is judged at an extrapolated altitude until stale_hold_s.",
    also: "",
};
pub const MSAW_STALE_HOLD_S: KeyDoc = KeyDoc {
    name: "stale_hold_s",
    ty: "f64",
    unit: "s",
    min: Bound::Field("max_altitude_age_s"),
    max: Bound::Incl(MAX_LOOK_AHEAD_S),
    purpose: "Past this age of the altitude a track is not monitored.",
    also: "",
};
pub const MSAW_ALTITUDE_LOSS_DEGRADE_SHARE: KeyDoc = KeyDoc {
    name: "altitude_loss_degrade_share",
    ty: "f64",
    unit: "share",
    min: Bound::Incl(0.0),
    max: Bound::Incl(1.0),
    purpose: "The net degrades when more than this share of the airborne tracks of a cycle are not monitored for altitude.",
    also: "",
};
pub const MSAW_TERMINAL_LOOKAHEAD_S: KeyDoc = KeyDoc {
    name: "terminal_lookahead_s",
    ty: "f64",
    unit: "s",
    min: Bound::Excl(0.0),
    max: Bound::Field("look_ahead_s"),
    purpose: "The prediction time inside an approach corridor with no departure corridor, and in a terminal area below its ceiling.",
    also: "",
};
pub const MSAW_CAPTURE_HEADING_DEG: KeyDoc = KeyDoc {
    name: "capture_heading_deg",
    ty: "f64",
    unit: "degrees",
    min: Bound::Excl(0.0),
    max: Bound::Incl(90.0),
    purpose: "An approach corridor holds a track whose ground track is within this of its inbound course, a runway strip one within this of either direction of the runway.",
    also: "",
};
pub const MSAW_VELOCITY_UNCERTAINTY_MPS: KeyDoc = KeyDoc {
    name: "velocity_uncertainty_mps",
    ty: "f64",
    unit: "m/s",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_SPEED_LIMIT_MPS),
    purpose: "Growth of a sample point's radius with the prediction time.",
    also: "",
};
pub const MSAW_CORRIDORS: KeyDoc = KeyDoc {
    name: "corridors",
    ty: "usize",
    unit: "corridors",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_CORRIDORS as f64),
    purpose: "Approach, runway and departure corridors, held on the heap and allocated once at load.",
    also: "Each corridor's kind, lengths, bearing, threshold position, path angle, crossing height and elevations are checked too (refused as corridor geometry, corridor path, corridor runway or corridor elevation).",
};

/// Every key of [`crate::MsawConfig`], in the order `msaw_check` tests them.
pub const MSAW_KEYS: [KeyDoc; 22] = [
    MSAW_MAX_TRACKS,
    MSAW_MAX_OPEN,
    MSAW_TRACK_BUDGET,
    MSAW_LOOK_AHEAD_S,
    MSAW_WARNING_S,
    MSAW_SAMPLES,
    MSAW_TRACKS_TIMES_SAMPLES,
    MSAW_HYSTERESIS_NS,
    MSAW_TERRAIN_CLEARANCE_FT,
    MSAW_OBSTACLE_CLEARANCE_FT,
    MSAW_APPROACH_ALLOWANCE_FT,
    MSAW_APPROACH_MIN_CLEARANCE_FT,
    MSAW_DEPARTURE_MIN_CLEARANCE_FT,
    MSAW_MAX_SPEED_MPS,
    MSAW_WIDE_DEGRADE_SHARE,
    MSAW_MAX_ALTITUDE_AGE_S,
    MSAW_STALE_HOLD_S,
    MSAW_ALTITUDE_LOSS_DEGRADE_SHARE,
    MSAW_TERMINAL_LOOKAHEAD_S,
    MSAW_CAPTURE_HEADING_DEG,
    MSAW_VELOCITY_UNCERTAINTY_MPS,
    MSAW_CORRIDORS,
];

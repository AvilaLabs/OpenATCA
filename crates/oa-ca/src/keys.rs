//! The keys of a conflict-alert configuration and of a facility's preset (**core**): what each is,
//! the range its check allows and what it does. `ca_check` reads the rows of [`CA_KEYS`] and
//! `ca_preset_parse` those of [`CA_PRESET_KEYS`], and `tools/gen_handbook_ref.py` writes the
//! handbook's adaptation table from them, so neither can differ from the other. Rows are
//! kept in the shape that script reads: one `KeyDoc` literal per const, bounds as a number, a
//! const name, a product of those, or `Field("other_key")`, and strings on one line.

use crate::preset::FACILITY_BYTES;
use crate::solve::{MAX_COORD_M, MAX_LOOK_AHEAD_S};
use crate::state::{
    MAX_CANDIDATES_LIMIT, MAX_OPEN_LIMIT, MAX_SPEED_LIMIT_MPS, MAX_TRACKS_LIMIT, MAX_VOLUME_H_M,
    MAX_VOLUME_V_FT, MIN_VOLUME_H_M, MIN_VOLUME_V_FT, NS_PER_S, R95_CAP_M,
};
use crate::types::{MAX_ABS_VRATE_FPM, MAX_VOLUMES, MIN_VRATE_BOUND_FPM};
use oa_safety::geom::MAX_VERTICES;
use oa_safety::keys::{Bound, KeyDoc};

pub const CA_MAX_TRACKS: KeyDoc = KeyDoc {
    name: "max_tracks",
    ty: "usize",
    unit: "tracks",
    min: Bound::Incl(1.0),
    max: Bound::Incl(MAX_TRACKS_LIMIT as f64),
    purpose: "Tracks per cycle: the capacity of every per-track table, allocated whole at start.",
    also: "",
};
pub const CA_MAX_OPEN: KeyDoc = KeyDoc {
    name: "max_open",
    ty: "usize",
    unit: "alerts",
    min: Bound::Incl(1.0),
    max: Bound::Incl(MAX_OPEN_LIMIT as f64),
    purpose: "Most alerts open at once.",
    also: "",
};
pub const CA_MAX_CANDIDATES: KeyDoc = KeyDoc {
    name: "max_candidates",
    ty: "usize",
    unit: "pairs",
    min: Bound::Incl(1.0),
    max: Bound::Incl(MAX_CANDIDATES_LIMIT as f64),
    purpose: "Pairs kept between the grid scan and the exact evaluation in one cycle.",
    also: "",
};
pub const CA_LOOK_AHEAD_NS: KeyDoc = KeyDoc {
    name: "look_ahead_ns",
    ty: "i64",
    unit: "ns",
    min: Bound::Excl(0.0),
    max: Bound::Incl(MAX_LOOK_AHEAD_S * NS_PER_S),
    purpose: "How far ahead a pair is tested for loss of separation.",
    also: "Twice max_speed_mps times the look-ahead, plus the largest volume horizontal minimum and two r95_cap_m, must stay inside the solver's distance bound (refused as look-ahead reach beyond the solver bound).",
};
pub const CA_HYSTERESIS_NS: KeyDoc = KeyDoc {
    name: "hysteresis_ns",
    ty: "i64",
    unit: "ns",
    min: Bound::Excl(0.0),
    max: Bound::Unbounded,
    purpose: "An alert whose pair has been out of conflict this long ends.",
    also: "",
};
pub const CA_VRATE_BOUND_FPM: KeyDoc = KeyDoc {
    name: "vrate_bound_fpm",
    ty: "f64",
    unit: "ft/min",
    min: Bound::Incl(MIN_VRATE_BOUND_FPM),
    max: Bound::Excl(MAX_ABS_VRATE_FPM),
    purpose: "Vertical rate assumed either way for a track whose rate is unknown (OA-CA-064).",
    also: "",
};
pub const CA_WORK_BUDGET: KeyDoc = KeyDoc {
    name: "work_budget",
    ty: "u64",
    unit: "work units",
    min: Bound::Incl(1.0),
    max: Bound::Unbounded,
    purpose: "Grid work per cycle: band steps, searches for the first track of a run of cells, and tracks visited in a cell.",
    also: "",
};
pub const CA_EVAL_BUDGET: KeyDoc = KeyDoc {
    name: "eval_budget",
    ty: "usize",
    unit: "pairs",
    min: Bound::Incl(1.0),
    max: Bound::Unbounded,
    purpose:
        "Exact pair evaluations per cycle; pairs over it are counted and the net reads degraded.",
    also: "",
};
pub const CA_MAX_SPEED_MPS: KeyDoc = KeyDoc {
    name: "max_speed_mps",
    ty: "f64",
    unit: "m/s",
    min: Bound::Excl(0.0),
    max: Bound::Incl(MAX_SPEED_LIMIT_MPS),
    purpose: "A row faster than this is refused as bad.",
    also: "",
};
pub const CA_R95_CAP_M: KeyDoc = KeyDoc {
    name: "r95_cap_m",
    ty: "f64",
    unit: "m",
    min: Bound::Excl(0.0),
    max: Bound::Incl(R95_CAP_M),
    purpose: "A track's 95 % radius is held to this; a row without a usable radius takes it.",
    also: "",
};
pub const CA_GRID_BAND_M: KeyDoc = KeyDoc {
    name: "grid_band_m",
    ty: "f64",
    unit: "m",
    min: Bound::Incl(1000.0),
    max: Bound::Incl(MAX_COORD_M),
    purpose: "Height of a band of the candidate grid.",
    also: "",
};
pub const CA_N_VOLUMES: KeyDoc = KeyDoc {
    name: "n_volumes",
    ty: "usize",
    unit: "volumes",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_VOLUMES as f64),
    purpose: "How many of the listed volumes are used; they are tried in order and the default volume applies outside them all.",
    also: "",
};
pub const CA_VOLUME_H_M: KeyDoc = KeyDoc {
    name: "volume h_m",
    ty: "f64",
    unit: "m",
    min: Bound::Incl(MIN_VOLUME_H_M),
    max: Bound::Incl(MAX_VOLUME_H_M),
    purpose: "Horizontal minimum of the default volume and of each listed volume.",
    also: "Above the maximum it is refused as volume h_m, below the minimum as volume h_m below 0.5 NM; the minimum catches feet or nautical miles entered as metres.",
};
pub const CA_VOLUME_V_FT: KeyDoc = KeyDoc {
    name: "volume v_ft",
    ty: "f64",
    unit: "ft",
    min: Bound::Incl(MIN_VOLUME_V_FT),
    max: Bound::Incl(MAX_VOLUME_V_FT),
    purpose: "Vertical minimum of the default volume and of each listed volume.",
    also: "Above the maximum it is refused as volume v_ft, below the minimum as volume v_ft below 200 ft.",
};
pub const CA_VOLUME_ALT_LO_FT: KeyDoc = KeyDoc {
    name: "volume alt_lo_ft",
    ty: "i32",
    unit: "ft",
    min: Bound::Unbounded,
    max: Bound::Field("volume alt_hi_ft"),
    purpose: "Bottom of the altitude band the volume covers, both ends included.",
    also: "A reversed band is refused as volume altitude band reversed.",
};
pub const CA_VOLUME_ALT_HI_FT: KeyDoc = KeyDoc {
    name: "volume alt_hi_ft",
    ty: "i32",
    unit: "ft",
    min: Bound::Field("volume alt_lo_ft"),
    max: Bound::Unbounded,
    purpose: "Top of the altitude band the volume covers, both ends included.",
    also: "",
};
pub const CA_VOLUME_LAT_E7: KeyDoc = KeyDoc {
    name: "volume lat_e7",
    ty: "i32",
    unit: "1e-7 degree",
    min: Bound::Incl(-900_000_000.0),
    max: Bound::Incl(900_000_000.0),
    purpose: "Both latitude edges of a box volume.",
    also: "The minimum edge must be below the maximum edge; an empty or reversed box is refused as volume box empty or reversed, one off the globe as volume box off the globe.",
};
pub const CA_VOLUME_LON_E7: KeyDoc = KeyDoc {
    name: "volume lon_e7",
    ty: "i32",
    unit: "1e-7 degree",
    min: Bound::Incl(-1_800_000_000.0),
    max: Bound::Incl(1_800_000_000.0),
    purpose: "Both longitude edges of a box volume.",
    also: "The minimum edge must be below the maximum edge.",
};
pub const CA_VOLUME_VERTICES: KeyDoc = KeyDoc {
    name: "volume polygon vertices",
    ty: "u8",
    unit: "vertices",
    min: Bound::Incl(3.0),
    max: Bound::Incl(MAX_VERTICES as f64),
    purpose: "Vertices of a polygon volume.",
    also: "Refused as volume polygon vertex count.",
};

/// Every key of [`crate::CaConfig`], in the order `ca_check` tests them.
pub const CA_KEYS: [KeyDoc; 19] = [
    CA_MAX_TRACKS,
    CA_MAX_OPEN,
    CA_MAX_CANDIDATES,
    CA_LOOK_AHEAD_NS,
    CA_HYSTERESIS_NS,
    CA_VRATE_BOUND_FPM,
    CA_WORK_BUDGET,
    CA_EVAL_BUDGET,
    CA_MAX_SPEED_MPS,
    CA_R95_CAP_M,
    CA_GRID_BAND_M,
    CA_N_VOLUMES,
    CA_VOLUME_H_M,
    CA_VOLUME_V_FT,
    CA_VOLUME_ALT_LO_FT,
    CA_VOLUME_ALT_HI_FT,
    CA_VOLUME_LAT_E7,
    CA_VOLUME_LON_E7,
    CA_VOLUME_VERTICES,
];

pub const PRESET_FACILITY: KeyDoc = KeyDoc {
    name: "facility",
    ty: "text",
    unit: "characters",
    min: Bound::Incl(1.0),
    max: Bound::Incl(FACILITY_BYTES as f64),
    purpose: "The facility the preset is issued for; it must equal the facility the package names.",
    also: "Upper-case letters and digits only. Refused as preset facility mismatch or invalid identifier.",
};
pub const PRESET_DEFAULT: KeyDoc = KeyDoc {
    name: "default",
    ty: "volume line",
    unit: "",
    min: Bound::Unbounded,
    max: Bound::Unbounded,
    purpose: "The default volume, the one that applies outside every listed volume.",
    also: "A box or polygon line, checked as the volume keys of the conflict-alert settings are.",
};
pub const PRESET_MAX_ALERT_SUPPRESSION_NS: KeyDoc = KeyDoc {
    name: "max_alert_suppression_ns",
    ty: "i64 or none",
    unit: "ns",
    min: Bound::Excl(0.0),
    max: Bound::Unbounded,
    purpose: "Longest pair or group suppression; none means suppression is not admitted.",
    also: "Refused as preset suppression duration.",
};
pub const PRESET_ALLOW_MILITARY_GROUP_SUPPRESSION: KeyDoc = KeyDoc {
    name: "allow_military_group_suppression",
    ty: "bool",
    unit: "",
    min: Bound::Unbounded,
    max: Bound::Unbounded,
    purpose: "Whether a military group may be suppressed.",
    also: "Written true or false; anything else is refused as preset group policy.",
};
pub const PRESET_INHIBIT_MAX_DURATION_NS: KeyDoc = KeyDoc {
    name: "inhibit_max_duration_ns",
    ty: "i64 or none",
    unit: "ns",
    min: Bound::Incl(1.0),
    max: Bound::Unbounded,
    purpose:
        "Optional. Longest area inhibit, from its start; absent or none admits no area inhibit.",
    also: "The three inhibit lines keep this order. Refused as preset inhibit policy.",
};
pub const PRESET_INHIBIT_MAX_START_AHEAD_NS: KeyDoc = KeyDoc {
    name: "inhibit_max_start_ahead_ns",
    ty: "i64 or none",
    unit: "ns",
    min: Bound::Incl(0.0),
    max: Bound::Unbounded,
    purpose: "Optional. Furthest an area inhibit may start after the command; absent or none admits no area inhibit.",
    also: "Refused as preset inhibit policy.",
};
pub const PRESET_INHIBIT_MAX_EXTENT_E7: KeyDoc = KeyDoc {
    name: "inhibit_max_extent_e7",
    ty: "i32 or none",
    unit: "1e-7 degree",
    min: Bound::Incl(1.0),
    max: Bound::Incl(2_147_483_647.0),
    purpose: "Optional. Widest area inhibit in latitude or longitude; absent or none admits no area inhibit.",
    also: "Refused as preset inhibit policy.",
};
pub const PRESET_VOLUME: KeyDoc = KeyDoc {
    name: "volume",
    ty: "volume line",
    unit: "volumes",
    min: Bound::Incl(0.0),
    max: Bound::Incl(MAX_VOLUMES as f64),
    purpose: "Listed volumes, one line each, tried in order; the default volume applies outside them all.",
    also: "One more than the maximum is refused as preset volume count. Each line is checked as the volume keys of the conflict-alert settings are.",
};

/// Every key of a preset, in the order the body lists them.
pub const CA_PRESET_KEYS: [KeyDoc; 8] = [
    PRESET_FACILITY,
    PRESET_DEFAULT,
    PRESET_MAX_ALERT_SUPPRESSION_NS,
    PRESET_ALLOW_MILITARY_GROUP_SUPPRESSION,
    PRESET_INHIBIT_MAX_DURATION_NS,
    PRESET_INHIBIT_MAX_START_AHEAD_NS,
    PRESET_INHIBIT_MAX_EXTENT_E7,
    PRESET_VOLUME,
];

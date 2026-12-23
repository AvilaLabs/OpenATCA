//! Class: core (RULESET B1, B7). Pure owner of demonstration tracker, flight, workstation and
//! raster state. Time and normalized input events are supplied as values by the shell.

mod ord_map;

pub mod bar;
pub mod desk;
pub mod drill;
pub mod flyout;
pub mod guide;
pub mod handoff;
pub mod jobs;
pub mod script;
pub mod select;
pub mod terrain;
pub mod textsize;

extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use oa_demo_scenario::core::{SyntheticReport, MAX_DURATION_MS, NORMAL_ORD_AIRCRAFT};
use oa_display::core::{
    block_places,
    eram::{self, AltitudeFilter, Look},
    interaction::{self, FlightIdentity, InteractionResult, InteractionState, TargetView},
    list::{
        list_clear, list_new, push_circle, push_line, push_rect, push_text, DisplayError,
        DisplayList, ListCaps, ALIGN_LEFT, ALIGN_RIGHT,
    },
    project::{project, projection_new, Projection},
    raster::{
        frame_digest, frame_len, rasterize_in, rasterize_over_in, render_in, FrameSpec, RenderError,
    },
    traffic::{
        caps_add, targets_clear, targets_new, targets_push, traffic_caps, BlockDestination,
        BlockOwnership, Target, TargetSet, TrafficError, TrafficStats, DEFAULT_STYLE,
        IDENT_UNKNOWN, MAX_TRAIL, NO_ALT, NO_IDENT, NO_REACQ, NO_VRATE, T_COAST,
        T_IDENTITY_UNCONFIRMED, T_LOW_QUALITY, T_MOVE_UNCONFIRMED, T_TWO_AIRCRAFT, T_UNCERTAIN,
    },
    workstation::{build_r_side, r_side_overlay_caps, RSideFrame},
};

use handoff::{Handoff, HandoffTable};
use oa_display::core::console::{DemoUnit, HandoffEntry};
use oa_display::core::entry_line::EntryLine;
use oa_display::core::profile::{TextSizes, TEXT_SIZES_TODAY};
use oa_flight::{
    flight_get, flights_apply, flights_new, key_gufi, op_new, Alt, FlightConfig, FlightKey,
    FlightTable, Outcome, ALT_SIMPLE, OP_ADDRESS, OP_IDENTITY, OP_REQUEST, OP_SET_PLAN, ST_ACTIVE,
};
use oa_geo::Ellipsoid;
use oa_pilot_sim::{Clearance, Pilot, Sector, Start};
use oa_safety::{
    inhibit::{inhibits_new, InhibitTable},
    net::{state_table_new, StateTable},
};
use oa_track_core::{
    output_clear, output_new, r95_m_of, tracker_advance, tracker_live_iter, tracker_new,
    tracker_predict, tracker_retire, Measurement, TrackOutput, Tracker, TrackerConfig,
    DEFAULT_CONFIG, M_HAS_VEL, O_COAST, O_CODE_CONFLICT, O_HAS_ALT, O_IDENTITY_UNCONFIRMED,
    O_LOW_QUALITY, O_MOVE_UNCONFIRMED, O_RADARS_SPLIT, O_UNCERTAIN, RATE_KNOWN_MAX_STD_FPS,
};
use oa_workstation::{
    execute_prototype_entry, position_new, Context, Coordination, EntryReceipt, Position, R_SIDE,
};

/// Browser/native presentation frame dimensions. The raster format is B,G,R,unused-byte.
/// The frame of the ORD preview and its packet.
pub const DEMO_FRAME_WIDTH: u32 = 1280;
pub const DEMO_FRAME_HEIGHT: u32 = 720;
pub const DEMO_FRAME_STRIDE: u32 = DEMO_FRAME_WIDTH * 4;
/// The frame of the recorded demo is square, as the R-side display is (2,048 by 2,048, FEWS II 2.3.3.1; TC-10/06
/// 2.4.2), and holds as many pixels as the 1280 by 720 frame it replaced (921,600), so the memory and the drawing
/// time keep their budgets.
pub const SCOPE_FRAME_PX: u32 = 960;
pub const SCOPE_FRAME_STRIDE: u32 = SCOPE_FRAME_PX * 4;
pub const FRAME_PACKET_HEADER_LEN: usize = 24;
pub const FRAME_PACKET_FORMAT_BGRX8_LE: u16 = 1;
pub const MAX_SCENARIO_REPORTS: usize = 360_000;
pub const MAX_AIRCRAFT: usize = NORMAL_ORD_AIRCRAFT as usize;
pub const DEFAULT_SCENARIO_DURATION_MS: u64 = MAX_DURATION_MS;
pub const NORMAL_SAMPLE_INTERVAL_MS: u32 = 5_000;
pub const SYNTHETIC_POSITION_SIGMA_M: f32 = 25.0;
pub const SYNTHETIC_SENSOR_ID: u16 = 0xF201;
/// Positive, unique 24-bit synthetic address range; bit 24 remains clear (ICAO namespace).
pub const SYNTHETIC_ADDRESS_BASE: u32 = 0x0001_0000;
/// Rows of the conflict-alert list below its heading, the product's (`alert_list::ROWS`).
const CA_LIST_ROWS: usize = oa_display::core::alert_list::ROWS;
/// Texts it adds to the frame: the heading and its rows. The pair's own mark is the `CA` tag of
/// each aircraft's data block.
const CA_LIST_TEXTS: usize = 1 + CA_LIST_ROWS;
/// Bytes of those texts: a heading `CA 4294967295 (+4294967295 NOT LISTED)`, rows of up to 38 (the
/// grade word, a space and the 33 of an unseen pair's row).
const CA_LIST_TEXT_BYTES: usize = 40 + CA_LIST_ROWS * (38 + 2);
/// The first pixel row of the scope, under the status text (the projection's top inset).
const SCOPE_TOP_PX: i32 = 104;
/// The first pixel row of the conflict-alert list, under the range text.
const CA_LIST_TOP_PX: i32 = 48;
pub const POINTER_MOVE: u32 = 0;
pub const POINTER_DOWN: u32 = 1;
pub const POINTER_UP: u32 = 2;
pub const POINTER_CANCEL: u32 = 3;

/// Convert browser/F2TRACE1 modifier bits (Ctrl, Alt, Shift, Meta) into this engine's HID
/// convention (Shift, Ctrl, Alt, Meta). Callers validate that no bits above the low nibble are set.
pub const fn normalize_host_key_modifiers(modifiers: u32) -> u32 {
    ((modifiers & 0x04) >> 2)
        | ((modifiers & 0x01) << 1)
        | ((modifiers & 0x02) << 1)
        | (modifiers & 0x08)
}

/// The demo has no ownership data, so its blocks carry no unknown-ownership mark.
const DEMO_STYLE: oa_display::core::traffic::TrafficStyle =
    oa_display::core::traffic::TrafficStyle {
        unknown_mark: false,
        ..DEFAULT_STYLE
    };
const DEMO_RANGE_NM: u16 = 60;
use oa_display::core::toolbar::RANGE_STEPS_NM;
const DEMO_CENTRE: [u8; 4] = *b"ORD ";
const HISTORY_LIMIT: usize = MAX_TRAIL;
const TARGET_PICK_RADIUS_PX: i32 = 12;
const TRACK_OUTPUT_CAPACITY: usize = MAX_AIRCRAFT;
/// The most aircraft indices any engine takes: 128 tracks at once, the recorded demo's capacity.
/// The analysis behind it: the busiest hour of the recorded cut holds 76 aircraft at once, so 128
/// leaves the margin of two thirds; the pair tables grow with its square (8,128 pairs).
pub const ENGINE_CAPACITY: usize = 128;
// A demo table under 256 places is a toy table: the flood rules of OA-TRK-450 (pool, reserve) do not
// apply to it. A larger one would need its aircraft backed, so the capacity is held under 256.
const _: () = assert!(ENGINE_CAPACITY < 256);
/// The scan interval of a recorded demo, milliseconds.
pub const RECORDED_TICK_MS: u32 = 1_000;
/// The report cadence the tracker is told to expect for recorded traffic, milliseconds (the
/// recorded hour is 3 to 7 s per aircraft, so 8 s confirms a track from the slowest).
const RECORDED_EXPECTED_REPORT_MS: i64 = 8_000;
const FLIGHT_LOG_CAPACITY: usize = 128;
const SAFETY_STALE_LIMIT_NS: i64 = 10_000_000_000;
/// The scenario materializer allows routes to begin at most six hours before T0.
const MAX_PRE_SCENARIO_MS: i64 = 6 * 60 * 60 * 1_000;
/// Maximum work is derived from the scenario's six-hour pre-roll and one-hour duration caps at 5 s cadence.
const MAX_CATCHUP_TICKS: u64 =
    ((MAX_PRE_SCENARIO_MS as u64 + MAX_DURATION_MS) / NORMAL_SAMPLE_INTERVAL_MS as u64) + 2;

/// Caller-selected deterministic settings. `seed` and `duration_ms` are taken from the validated
/// prepared scenario bundle, not from browser randomness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DemoEngineConfig {
    pub seed: u64,
    pub duration_ms: u64,
    pub epoch_unix_ns: i64,
    pub sample_interval_ms: u32,
    pub centre_lat_e7: i32,
    pub centre_lon_e7: i32,
    pub position_sigma_m: f32,
    pub tracker: TrackerConfig,
    /// Aircraft indices the engine accepts, 1 to [`ENGINE_CAPACITY`]; it also sizes the tracker,
    /// the flight table and the alert tables. 60 for the ORD push.
    pub aircraft_limit: u16,
    /// The conflict alert's volume and look-ahead, an explicit demo setting (OA-DEMO-006).
    pub ca_h_m: f64,
    pub ca_v_ft: f64,
    pub ca_look_ahead_ns: i64,
    /// The lowest altitude a recorded report may have, feet; the screen states it, so a report below it is
    /// refused (OA-DEMO-006). Unused for the ORD push.
    pub floor_ft: i32,
    /// True for recorded traffic: real addresses and callsigns come from the identity table, the
    /// map is the caller's, and no ORD geometry is used (OA-DEMO-006).
    pub recorded: bool,
}

impl DemoEngineConfig {
    /// Settings for a recorded-traffic demo: scans every second over reports of any cadence, the
    /// conflict alert at 5 NM and 1,000 ft with a 60 s look-ahead (a labelled demo setting).
    pub fn recorded(
        seed: u64,
        duration_ms: u64,
        epoch_unix_ns: i64,
        centre_lat_e7: i32,
        centre_lon_e7: i32,
    ) -> Self {
        let mut tracker = DEFAULT_CONFIG;
        tracker.max_tracks = ENGINE_CAPACITY;
        tracker.out_capacity = ENGINE_CAPACITY;
        tracker.log_capacity = FLIGHT_LOG_CAPACITY;
        let expected_ns = RECORDED_EXPECTED_REPORT_MS * 1_000_000;
        tracker.expected_interval_ns = expected_ns;
        tracker.init_interval_ns = expected_ns;
        tracker.init_confirm_window_ns = i64::from(tracker.init_n).saturating_mul(expected_ns);
        tracker.tick_ns = i64::from(RECORDED_TICK_MS) * 1_000_000;
        tracker.drop_after_ns = 90_000_000_000;
        Self {
            seed,
            duration_ms,
            epoch_unix_ns,
            sample_interval_ms: RECORDED_TICK_MS,
            centre_lat_e7,
            centre_lon_e7,
            position_sigma_m: SYNTHETIC_POSITION_SIGMA_M,
            tracker,
            aircraft_limit: ENGINE_CAPACITY as u16,
            ca_h_m: 5.0 * 1852.0,
            ca_v_ft: 1000.0,
            ca_look_ahead_ns: 60_000_000_000,
            floor_ft: 9_000,
            recorded: true,
        }
    }

    pub fn normal_ord(
        seed: u64,
        duration_ms: u64,
        epoch_unix_ns: i64,
        sample_interval_ms: u32,
        centre_lat_e7: i32,
        centre_lon_e7: i32,
    ) -> Self {
        let mut tracker = DEFAULT_CONFIG;
        tracker.max_tracks = MAX_AIRCRAFT;
        tracker.out_capacity = TRACK_OUTPUT_CAPACITY;
        tracker.log_capacity = FLIGHT_LOG_CAPACITY;
        let interval_ns = i64::from(sample_interval_ms) * 1_000_000;
        tracker.expected_interval_ns = interval_ns;
        tracker.init_interval_ns = interval_ns;
        tracker.init_confirm_window_ns = i64::from(tracker.init_n).saturating_mul(interval_ns);
        tracker.tick_ns = interval_ns;
        tracker.drop_after_ns = 60_000_000_000;
        Self {
            seed,
            duration_ms,
            epoch_unix_ns,
            sample_interval_ms,
            centre_lat_e7,
            centre_lon_e7,
            position_sigma_m: SYNTHETIC_POSITION_SIGMA_M,
            tracker,
            aircraft_limit: MAX_AIRCRAFT as u16,
            ca_h_m: 3.0 * 1852.0,
            ca_v_ft: 1000.0,
            ca_look_ahead_ns: 60_000_000_000,
            floor_ft: 0,
            recorded: false,
        }
    }
}

/// One aircraft slot taking a real identity from `from_ms` on (recorded traffic only). A slot is
/// reused by a later aircraft only after the earlier one has left, with a gap longer than the
/// tracker's drop time; the cut tool keeps that gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotIdentity {
    pub index: u16,
    pub from_ms: i64,
    pub address: u32,
    pub callsign: [u8; 8],
}

/// The base map of a recorded demo: lines and named points, in 1e-7 degree. The caller states its
/// source (OA-DEMO-006); the web demo's own sector draws NASR fixes and airways, which are public
/// (OA-DEMO-012).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapData {
    pub polylines: Vec<Vec<(i32, i32)>>,
    /// A point with a name of at most 8 ASCII characters (an airport, for instance).
    pub points: Vec<(i32, i32, String)>,
    /// A closed ring (the first point is repeated at the end): the demo's own sector.
    pub sector: Vec<(i32, i32)>,
    /// A fix or navaid: a small mark and its name.
    pub fixes: Vec<(i32, i32, String)>,
    /// A name with no mark of its own (an airway or a neighbour).
    pub notes: Vec<(i32, i32, String)>,
    /// The name of the other half of the ring, once, at a point inside it. It is on a layer the map-name placement does
    /// not clear, so a crowded scope does not drop it; it is drawn quietly under the blocks.
    pub neighbour: Option<(i32, i32, String)>,
    /// The rest of the whole ring, the other half of it: drawn dim, so a controller sees where the next position is.
    pub other: Vec<(i32, i32)>,
    /// Airway segments, drawn dashed and dimmer than a leader.
    pub airways: Vec<Vec<(i32, i32)>>,
    /// A handoff boundary point of our own sector: a marked point and the neighbour's name beside it, and whether it
    /// lies on the boundary of the position worked (bright) or of the other half (dim). Names on the west side of the
    /// centre are drawn to the left of the mark.
    pub boundary: Vec<(i32, i32, String, bool)>,
    /// One line fixed on the screen, saying whose the sector is.
    pub label: Option<String>,
}

/// Dashes drawn in each airway segment.
const AIRWAY_DASHES: usize = 8;
/// Rows at the top of the recorded demo's screen kept for its status lines and the workstation's read-out.
const DEMO_HEADER_PX: u32 = 120;
/// The status block's rows start here and are this far apart, pixels: a row of 10 px text takes 16 with the clearance
/// the label placement keeps, so a row never meets the next.
/// Where the job's counts start on the position line, pixels from the left.
const JOB_STATUS_X_PX: i32 = 500;
const STATUS_ROWS_PX: [i32; 6] = [18, 32, 50, 70, 86, 102];
/// Where the recorded demo's console band starts: the flight data, the response lines and the entry line, rows kept
/// clear of the map and of every data block.
const DEMO_CONSOLE_TOP_PX: u32 = 842;
/// The rows of the console band are this far apart, pixels: a row of 10 px text takes 16 with its clearance.
const CONSOLE_ROW_PITCH_PX: i32 = 16;
/// The top of the console band's first row, pixels.
const CONSOLE_FIRST_ROW_PX: i32 = DEMO_CONSOLE_TOP_PX as i32 + 4;
/// The four rows of flight data come first, then the earlier answer, the last answer and the entry being typed.
const CONSOLE_FLIGHT_ROWS: i32 = 4;

impl MapData {
    fn caps(&self) -> ListCaps {
        let segments: usize = self
            .polylines
            .iter()
            .map(|p| p.len().saturating_sub(1))
            .sum::<usize>()
            + self.sector.len().saturating_sub(1)
            + self.other.len().saturating_sub(1)
            + AIRWAY_DASHES
                * self
                    .airways
                    .iter()
                    .map(|p| p.len().saturating_sub(1))
                    .sum::<usize>();
        let named = self.points.len()
            + self.fixes.len()
            + self.notes.len()
            + self.boundary.len()
            + usize::from(self.neighbour.is_some());
        let name_bytes: usize = self
            .points
            .iter()
            .map(|p| p.2.len() + 1)
            .chain(self.fixes.iter().map(|p| p.2.len() + 1))
            .chain(self.notes.iter().map(|p| p.2.len() + 1))
            .chain(self.boundary.iter().map(|p| p.2.len() + 1))
            .chain(self.neighbour.iter().map(|p| p.2.len() + 1))
            .sum::<usize>()
            + self.label.as_ref().map_or(0, |l| l.len() + 1);
        ListCaps {
            lines: segments,
            circles: self.points.len() + self.fixes.len() + self.boundary.len(),
            texts: named + usize::from(self.label.is_some()),
            text_bytes: name_bytes,
            rects: 0,
            polylines: 0,
            poly_vertices: 0,
        }
    }
}

/// A synthetic flight plan of the demo (OA-DEMO-012). It is made from the recorded track, never
/// filed by anyone, and `mark` says how: [`PLAN_DIRECT`], [`PLAN_PFR`] or [`PLAN_CDR`]. The flight
/// table holds the identity, the filed altitude and the address; the route text, the mark and
/// where each end came from are held beside it, since the table has no route field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlightPlan {
    pub address: u32,
    pub mark: u8,
    /// [`ENDS_DEP_SEEN`] and the other `ENDS_*` bits.
    pub ends: u8,
    /// How many routes fitted the recorded track equally well; for a direct plan, how many fitted and
    /// disagreed on the end that was not seen (0 when none fitted).
    pub fits: u8,
    /// Departure and arrival, at most 4 ASCII characters each; empty when not known.
    pub dep: String,
    pub arr: String,
    /// The aircraft type, empty when the standing data is not available.
    pub aircraft_type: String,
    /// The filed altitude, in flight levels.
    pub filed_fl: u16,
    /// The published code of the route (a CDR code, or the PFR pair), or `DIRECT`.
    pub code: String,
    pub route: String,
}

/// The position of our own sector the controller works. The sector is split in two by altitude, and each of those
/// in two by a line between two of the ring's own corner fixes (see `DemoSector::map`), so that no position works
/// more than 25 aircraft at once (`crates/oa-demo-engine/tests/sector.rs` measures it over the recorded hour).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectorPosition {
    /// 9,000 ft up to below FL240, north-west of the dividing line.
    LowNw,
    /// 9,000 ft up to below FL240, south-east of the dividing line.
    LowSe,
    /// FL240 to FL450, north-west of the dividing line.
    HighNw,
    /// FL240 to FL450, south-east of the dividing line.
    HighSe,
}

impl SectorPosition {
    /// The four positions in unit order: the console's unit 1 is LOW NW, unit 4 HIGH SE (OA-DEMO-013).
    pub const ALL: [Self; 4] = [Self::LowNw, Self::LowSe, Self::HighNw, Self::HighSe];

    /// The unit number of the position in the sign-in entries, 1 to 4.
    pub const fn unit(self) -> u32 {
        match self {
            Self::LowNw => 1,
            Self::LowSe => 2,
            Self::HighNw => 3,
            Self::HighSe => 4,
        }
    }

    /// The altitude band, feet, both ends inclusive.
    pub const fn band_ft(self) -> (i32, i32) {
        match self {
            Self::LowNw | Self::LowSe => (9_000, 23_999),
            Self::HighNw | Self::HighSe => (24_000, 45_000),
        }
    }

    /// Whether the position is the north-west half of the ring.
    pub const fn north_west(self) -> bool {
        matches!(self, Self::LowNw | Self::HighNw)
    }

    /// The position of the same band on the other half of the ring.
    pub const fn other_half(self) -> Self {
        match self {
            Self::LowNw => Self::LowSe,
            Self::LowSe => Self::LowNw,
            Self::HighNw => Self::HighSe,
            Self::HighSe => Self::HighNw,
        }
    }

    /// The name on the page and the screen.
    pub const fn name(self) -> &'static str {
        match self {
            Self::LowNw => "LOW NW",
            Self::LowSe => "LOW SE",
            Self::HighNw => "HIGH NW",
            Self::HighSe => "HIGH SE",
        }
    }

    /// The band as the screen says it.
    pub const fn band_text(self) -> &'static str {
        match self {
            Self::LowNw | Self::LowSe => "9000 FT TO BELOW FL240",
            Self::HighNw | Self::HighSe => "FL240 TO FL450",
        }
    }
}

/// The plan was made from a recorded track alone.
pub const PLAN_DIRECT: u8 = 0;
/// The plan is a published preferred route of the FAA that the recorded track fits.
pub const PLAN_PFR: u8 = 1;
/// The plan is a published coded departure route of the FAA that the recorded track fits.
pub const PLAN_CDR: u8 = 2;
/// The departure airport was seen: the flight's first report is on or near it.
pub const ENDS_DEP_SEEN: u8 = 1;
/// The arrival airport was seen: the flight's last report is on or near it.
pub const ENDS_ARR_SEEN: u8 = 2;
/// The departure airport is the route's, not seen.
pub const ENDS_DEP_ROUTE: u8 = 4;
/// The arrival airport is the route's, not seen.
pub const ENDS_ARR_ROUTE: u8 = 8;
/// The departure airport is the callsign's, from the Virtual Radar Server standing data.
pub const ENDS_DEP_VRS: u8 = 16;
/// The arrival airport is the callsign's, from the Virtual Radar Server standing data.
pub const ENDS_ARR_VRS: u8 = 32;

enum MapKind {
    Ord,
    Custom(Box<MapData>),
}

/// Cumulative, named loss/refusal counts; fields saturate rather than wrap.
// A7.2: cold diagnostic snapshot, one per engine rather than one per tracked aircraft.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EngineCounters {
    /// Aircraft of the last frame that the altitude filter kept off the scope.
    pub altitude_filtered: u64,
    pub labels_placed: u64,
    pub label_overlap_pairs: u64,
    pub label_overlap_pairs_outside_terminal: u64,
    pub label_overlap_pairs_inside_terminal: u64,
    pub arrivals_completed: u64,
    pub ca_cycles: u64,
    pub ca_open_alerts: u64,
    pub ca_work_short: u64,
    pub ca_input_short: u64,
    pub reports_supplied: u64,
    pub reports_processed: u64,
    pub prediction_unavailable: u64,
    pub targets_refused: u64,
    pub report_order_ties: u64,
    pub scenario_start_virtual_ms: u64,
    pub earliest_report_virtual_ms: i64,
    pub preroll_ms: u64,
    pub scenario_duration_ms: u64,
    pub sample_interval_ms: u32,
    pub max_catchup_ticks: u64,
    pub tracker_output_overflow: u64,
    pub input_keys_unmapped: u64,
    pub input_buffer_full: u64,
    pub input_commands: u64,
    pub input_command_refused: u64,
    pub pointer_misses: u64,
    pub frames_rendered: u64,
    /// Clearances the simulated pilots took (OA-DEMO-008).
    pub pilot_clearances: u64,
    /// Fixes of simulated aircraft given to the tracker.
    pub pilot_fixes: u64,
    /// Recorded reports dropped because the aircraft is flown by a simulated pilot.
    pub recorded_reports_replaced: u64,
}

/// Error class for an engine operation. Refusals are explicit and do not expose partial frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    Config(&'static str),
    Scenario(&'static str),
    Time(&'static str),
    Display(DisplayError),
    Render(RenderError),
    Tracker(&'static str),
    Flight(&'static str),
    Workstation(&'static str),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(s) => write!(f, "demo engine configuration: {s}"),
            Self::Scenario(s) => write!(f, "demo scenario: {s}"),
            Self::Time(s) => write!(f, "demo virtual time: {s}"),
            Self::Display(e) => write!(f, "demo display: {e}"),
            Self::Render(e) => write!(f, "demo raster: {e}"),
            Self::Tracker(s) => write!(f, "demo tracker: {s}"),
            Self::Flight(s) => write!(f, "demo flight state: {s}"),
            Self::Workstation(s) => write!(f, "demo workstation: {s}"),
        }
    }
}

impl ::core::error::Error for EngineError {}

impl EngineError {
    /// Stable native/WASM status codes for F2TRACE1 comparison.
    pub const fn status_code(&self) -> i32 {
        match self {
            Self::Config(_) => -1,
            Self::Scenario(_) => -2,
            Self::Time(_) => -3,
            Self::Display(_) => -4,
            Self::Render(_) => -5,
            Self::Tracker(_) => -6,
            Self::Flight(_) => -7,
            Self::Workstation(_) => -8,
        }
    }
}

impl From<DisplayError> for EngineError {
    fn from(value: DisplayError) -> Self {
        Self::Display(value)
    }
}

impl From<RenderError> for EngineError {
    fn from(value: RenderError) -> Self {
        Self::Render(value)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct AircraftHistory {
    address: u32,
    callsign: [u8; 8],
    len: u8,
    lat: [i32; HISTORY_LIMIT],
    lon: [i32; HISTORY_LIMIT],
    gs_dkt: u16,
    track_ddeg: u16,
    generation: u32,
    present: bool,
    flight_registered: bool,
    /// The identity-table row this slot holds now (recorded traffic); 0 for the synthetic push.
    identity_row: u32,
}

/// A borrowed stable view of the most recently rendered bytes. It is valid until the next engine
/// call that mutates or renders the engine.
#[derive(Clone, Copy, Debug)]
pub struct FrameView<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixels: &'a [u8],
    /// SHA-256 of visible raster pixels only; use [`encode_frame_packet`] for the canonical packet hash.
    pub pixel_digest: [u8; 32],
    pub counters: EngineCounters,
    /// Actual CA availability; the terrain-warning adaptation is not configured.
    pub ca_available: bool,
    pub msaw_available: bool,
}

/// Stateful synthetic demonstration. The report vector is bounded, validated, and sorted once
/// at construction; Rust owns all tracker, flight, workstation, and render state thereafter.
pub struct DemoEngine {
    config: DemoEngineConfig,
    reports: Vec<SyntheticReport>,
    next_report: usize,
    tracker: Tracker,
    tracker_output: TrackOutput,
    flights: FlightTable,
    /// The synthetic plans, in address order (OA-DEMO-012); empty for the ORD push.
    plans: Vec<FlightPlan>,
    position: Position,
    coordination: Coordination,
    interaction: InteractionState,
    receipt: Option<EntryReceipt>,
    target_set: TargetSet,
    target_views: Vec<TargetView>,
    target_positions: Vec<(i32, i32)>,
    /// The altitude of each target of the frame, feet, or `NO_ALT`.
    target_alts: Vec<i32>,
    /// The ring of our own sector, 1e-7 degree, closed; empty when the demo has none.
    sector_ring: Vec<(i32, i32)>,
    /// The position whose aircraft are owned: those inside the ring and its band.
    sector_position: SectorPosition,
    /// Who holds each of the four positions and the relief briefings offered (OA-DEMO-013).
    desk: desk::PositionDesk,
    display_list: DisplayList,
    projection: Projection,
    view_centre_lat_e7: i32,
    view_centre_lon_e7: i32,
    ellipsoid: Ellipsoid,
    frame_spec: FrameSpec,
    pixels: Vec<u8>,
    digest: [u8; 32],
    /// Whether a drawn frame is hashed: the page has no use for the hash, a replay check does.
    frame_digests: bool,
    histories: Vec<AircraftHistory>,
    cap: usize,
    identities: Vec<SlotIdentity>,
    map: MapKind,
    safety_states: StateTable,
    exited_aircraft_mask: u128,
    ca_state: oa_ca::CaState,
    /// The terrain warning, when the build carries the baked terrain (OA-DEMO-018).
    terrain: Option<terrain::TerrainWarning>,
    ca_rows: Vec<oa_ca::CaTrack>,
    ca_closed: oa_ca::AlertLog,
    ca_events: oa_ca::EventLog,
    safety_inhibits: InhibitTable,
    /// The entry line: what is typed and not yet entered, its cursor and mode, and the line to recall.
    line: EntryLine,
    /// The flyout open on an aircraft's block, if one is, and the entries the fourth line and the reported altitude hold.
    flyout: flyout::FlyoutState,
    /// The flyout and the notes under the blocks, drawn over the frame from a list of their own.
    overlay: DisplayList,
    /// What the toolbar's controls have set, the band as the last frame laid it out, and the lists of the map groups
    /// whose brightness is not full, each drawn on a pass of its own (OA-UI-039 to OA-UI-044).
    toolbar: oa_display::core::toolbar::ToolbarState,
    bar: oa_display::core::toolbar::Layout,
    group_lists: Vec<DisplayList>,
    /// How the position draws: the ERAM look for the recorded demo, whose sector is in an en route centre.
    look: Look,
    /// The scope's text size, percent of today's (OA-DEMO-031), and every size it draws at.
    text_percent: u16,
    sizes: TextSizes,
    /// The room of the display list at 100 percent; larger text adds [`HEADER_LINES_MAX`] lines of header text to it.
    base_caps: ListCaps,
    /// The area of the sector's interior the conflict alert banner covered in the last frame, pixels.
    banner_cover: u32,
    /// The height of the header band in the last frame, pixels.
    header_height: u32,
    /// The destination each aircraft's full block names, in address order, from the flight plans.
    destinations: Vec<BlockDestination>,
    /// The view that fits the position worked: the centre of its ring and the range that holds it.
    fit_centre: (i32, i32),
    fit_range_nm: u16,
    /// The box of the conflict alert banner in the last frame, when one was drawn.
    banner_box: Option<[i32; 4]>,
    /// The simulated pilot of each slot the controller has cleared (recorded traffic only).
    pilots: Vec<Option<Pilot>>,
    /// The line under the scope that answers the last entry or carries a pilot's readback or what a
    /// neighbour said.
    response: String,
    /// The line before it, kept so that two things said in one second are both on the screen.
    earlier_response: String,
    /// Who holds each flight a handoff has touched (recorded traffic only, OA-DEMO-009).
    handoffs: HandoffTable,
    /// Where each aircraft and its block was drawn in the last frame, for a click and the marks.
    drawn_aircraft: Vec<select::DrawnAircraft>,
    /// The job of the worked position in free play.
    job: jobs::JobState,
    /// The aircraft the pointer is on, and where the last click was (page state, never logged).
    hover: Option<u32>,
    last_click: Option<(i32, i32)>,
    /// The owner of each such flight in address order, rebuilt for each frame.
    ownership: Vec<BlockOwnership>,
    /// What the last frame drew of the traffic: its ownership counts are public.
    last_traffic: TrafficStats,
    /// Where each block went in the last frame.
    current_virtual_ms: Option<u64>,
    current_ns: i64,
    last_tick_ns: i64,
    view_sequence: u32,
    input_sequence: u32,
    counters: EngineCounters,
    noted_output_overflow: u64,
    /// The failure drills switched on and what they leave of the picture.
    drill: drill::DrillState,
}

impl DemoEngine {
    /// Constructs the pure engine from bounded synthetic rows and explicit time/config values.
    /// The artifact shell validates the source bundle before calling this constructor.
    pub fn from_reports(
        config: DemoEngineConfig,
        reports: Vec<SyntheticReport>,
    ) -> Result<Self, EngineError> {
        if config.recorded {
            return Err(EngineError::Config(
                "recorded traffic needs an identity table and a map",
            ));
        }
        Self::build(config, reports, Vec::new(), MapKind::Ord)
    }

    /// Constructs the engine for recorded traffic. `reports` carry slot indices below
    /// `config.aircraft_limit`; `identities` give each slot its address and callsign from a
    /// time on, every used slot at least once; `map` is the public base map.
    pub fn from_recorded(
        config: DemoEngineConfig,
        reports: Vec<SyntheticReport>,
        mut identities: Vec<SlotIdentity>,
        map: MapData,
    ) -> Result<Self, EngineError> {
        if !config.recorded {
            return Err(EngineError::Config(
                "recorded traffic needs the recorded settings",
            ));
        }
        identities.sort_by_key(|row| (row.from_ms, row.index));
        Self::build(config, reports, identities, MapKind::Custom(Box::new(map)))
    }

    fn build(
        config: DemoEngineConfig,
        mut reports: Vec<SyntheticReport>,
        identities: Vec<SlotIdentity>,
        map: MapKind,
    ) -> Result<Self, EngineError> {
        let cap = usize::from(config.aircraft_limit);
        if cap == 0 || cap > ENGINE_CAPACITY || (!config.recorded && cap > MAX_AIRCRAFT) {
            return Err(EngineError::Config("aircraft_limit is outside the engine"));
        }
        if config.duration_ms == 0 || config.duration_ms > MAX_DURATION_MS {
            return Err(EngineError::Config(
                "duration_ms must be within the prepared scenario limit",
            ));
        }
        let interval_ok = if config.recorded {
            config.sample_interval_ms == RECORDED_TICK_MS
        } else {
            config.sample_interval_ms == NORMAL_SAMPLE_INTERVAL_MS
        };
        if i64::rem_euclid(config.epoch_unix_ns, 1_000_000) != 0 || !interval_ok {
            return Err(EngineError::Config(
                "epoch must align to milliseconds and cadence must match the prepared demo",
            ));
        }
        if !config.ca_h_m.is_finite()
            || config.ca_h_m <= 0.0
            || !config.ca_v_ft.is_finite()
            || config.ca_v_ft <= 0.0
            || config.ca_look_ahead_ns <= 0
        {
            return Err(EngineError::Config(
                "conflict alert volume and look-ahead must be positive",
            ));
        }
        check_ca_setting(&config)?;
        if config.recorded {
            if identities.is_empty() {
                return Err(EngineError::Scenario("identity table is empty"));
            }
            if identities.iter().any(|row| usize::from(row.index) >= cap) {
                return Err(EngineError::Scenario(
                    "identity slot exceeds the aircraft limit",
                ));
            }
        }
        if !config.position_sigma_m.is_finite() || config.position_sigma_m <= 0.0 {
            return Err(EngineError::Config(
                "position_sigma_m must be positive and finite",
            ));
        }
        if !(-900_000_000..=900_000_000).contains(&config.centre_lat_e7)
            || !(-1_800_000_000..=1_800_000_000).contains(&config.centre_lon_e7)
        {
            return Err(EngineError::Config(
                "prepared center is not a valid coordinate",
            ));
        }
        if reports.is_empty() {
            return Err(EngineError::Scenario("prepared report set is empty"));
        }
        if reports.len() > MAX_SCENARIO_REPORTS {
            return Err(EngineError::Scenario(
                "prepared report set exceeds 360000 rows",
            ));
        }
        let earliest_ms = -MAX_PRE_SCENARIO_MS;
        for report in &reports {
            if usize::from(report.aircraft_index) >= cap {
                return Err(EngineError::Scenario("aircraft index exceeds scenario cap"));
            }
            if report.virtual_time_ms < earliest_ms
                || report.virtual_time_ms > i64::try_from(config.duration_ms).unwrap_or(i64::MAX)
            {
                return Err(EngineError::Scenario(
                    "report time is outside the scenario window",
                ));
            }
            if report.flags & !3 != 0
                || !(-900_000_000..=900_000_000).contains(&report.lat_e7)
                || !(-1_800_000_000..=1_800_000_000).contains(&report.lon_e7)
                || report.altitude_ft < -2_000
                || report.altitude_ft > 100_000
                || report.ground_speed_dkt > if config.recorded { 8_000 } else { 4_000 }
                || report.track_ddeg >= 3_600
            {
                return Err(EngineError::Scenario(
                    "report fields are outside the engine contract",
                ));
            }
        }
        let mut indexed: Vec<(i64, u16, usize, SyntheticReport)> = reports
            .drain(..)
            .enumerate()
            .map(|(ordinal, row)| (row.virtual_time_ms, row.aircraft_index, ordinal, row))
            .collect();
        indexed.sort_by_key(|entry| (entry.0, entry.1, entry.2));
        let tie_count = indexed
            .windows(2)
            .filter(|pair| {
                pair.first()
                    .zip(pair.get(1))
                    .is_some_and(|(first, second)| first.0 == second.0 && first.1 == second.1)
            })
            .count() as u64;
        let reports: Vec<SyntheticReport> = indexed.into_iter().map(|entry| entry.3).collect();
        if config.recorded {
            check_recorded(&config, cap, &identities, &reports)?;
        }
        let earliest_report_virtual_ms = reports
            .first()
            .map(|row| row.virtual_time_ms)
            .ok_or(EngineError::Scenario("prepared report set is empty"))?;
        let preroll_ms = if earliest_report_virtual_ms < 0 {
            u64::try_from(-earliest_report_virtual_ms).unwrap_or(u64::MAX)
        } else {
            0
        };
        let tick_ms = u64::from(config.sample_interval_ms);
        let horizon_ms = config.duration_ms.saturating_add(preroll_ms);
        let max_catchup_ticks = horizon_ms
            .checked_add(tick_ms.saturating_sub(1))
            .map(|n| n / tick_ms)
            .and_then(|n| n.checked_add(1))
            .ok_or(EngineError::Config("catch-up work bound overflow"))?;
        if max_catchup_ticks > MAX_CATCHUP_TICKS {
            return Err(EngineError::Scenario(
                "pre-roll plus duration exceeds bounded tracker work",
            ));
        }

        let mut tracker_config = config.tracker;
        tracker_config.max_tracks = cap;
        tracker_config.out_capacity = cap;
        tracker_config.log_capacity = FLIGHT_LOG_CAPACITY;
        let tracker = tracker_new(&tracker_config)
            .map_err(|_| EngineError::Tracker("configuration refused"))?;
        let tracker_output = output_new(cap);
        let flight_config = FlightConfig {
            // A recorded slot is reused by a later flight, so the table holds every flight of the
            // hour, not only the live ones.
            capacity: if config.recorded { cap * 4 } else { cap },
            lag_floor_ms: 0,
            max_future_ms: 0,
            refusal_log: FLIGHT_LOG_CAPACITY,
            conflict_log: FLIGHT_LOG_CAPACITY,
            removal_log: FLIGHT_LOG_CAPACITY,
        };
        let flights = flights_new(&flight_config)
            .map_err(|_| EngineError::Flight("configuration refused"))?;
        let mut histories = vec![AircraftHistory::default(); cap];
        for report in &reports {
            let ix = usize::from(report.aircraft_index);
            if let Some(history) = histories.get_mut(ix) {
                if !history.present {
                    if config.recorded {
                        let first = identities
                            .iter()
                            .position(|row| usize::from(row.index) == ix)
                            .ok_or(EngineError::Scenario(
                                "a report names a slot with no identity",
                            ))?;
                        let row = identities.get(first).copied().unwrap_or(SlotIdentity {
                            index: 0,
                            from_ms: 0,
                            address: 0,
                            callsign: [0; 8],
                        });
                        history.address = row.address;
                        history.callsign = row.callsign;
                        history.identity_row = first as u32;
                    } else {
                        history.address = synthetic_address(report.aircraft_index);
                        history.callsign = synthetic_callsign(report.aircraft_index);
                    }
                    history.generation = 1;
                    history.present = true;
                }
            }
        }
        let mut position = position_new(
            if config.recorded {
                *b"EVAL1   "
            } else {
                *b"ORD     "
            },
            R_SIDE,
            DEMO_RANGE_NM,
        )
        .map_err(|_| EngineError::Workstation("position configuration refused"))?;
        // The engine starts at LOW NW: the altitude filter of its stratum (JO 7110.65BB 5-13-5) and the view that fits it.
        let (floor, ceiling) = SectorPosition::LowNw.band_ft();
        let filter = AltitudeFilter::for_stratum(floor, ceiling);
        position.floor_ft = filter.lower_ft();
        position.ceiling_ft = filter.upper_ft();
        let (fit_centre, fit_range_nm) = fit_ring(
            match &map {
                MapKind::Custom(data) => &data.sector,
                MapKind::Ord => &[],
            },
            config.centre_lat_e7,
            config.centre_lon_e7,
        );
        position.range_nm = fit_range_nm;
        let projection = demo_projection(
            config.recorded,
            fit_centre.0,
            fit_centre.1,
            f64::from(position.range_nm),
            DEMO_HEADER_PX,
        )?;
        let style = DEMO_STYLE;
        let t_caps = traffic_caps(cap, &style)?;
        let r_caps = caps_add(&t_caps, &r_side_overlay_caps())?;
        let safety = r_caps;
        let caps = caps_add(
            &safety,
            &ListCaps {
                // The conflict-alert list: a heading and its rows.
                texts: (if config.recorded { 26 } else { 5 })
                    + CA_LIST_TEXTS
                    + eram::banner_graded_caps(eram::BANNER_ROWS).texts,
                text_bytes: (if config.recorded {
                    2048 + select::SELECTION_TEXT_BYTES
                } else {
                    512
                }) + CA_LIST_TEXT_BYTES
                    + eram::banner_graded_caps(eram::BANNER_ROWS).text_bytes,
                lines: cap
                    + eram::banner_graded_caps(eram::BANNER_ROWS).lines
                    + if config.recorded {
                        select::MARK_LINES
                    } else {
                        0
                    },
                // The recorded demo draws the header band, the console band and the banner as rectangles.
                rects: if config.recorded { 3 } else { 0 },
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
            },
        )?;
        let map_caps = match &map {
            MapKind::Ord => {
                let points: usize = ord_map::ROUTES.iter().map(|route| route.len()).sum();
                ListCaps {
                    lines: points * 8 + ord_map::RUNWAYS.len(),
                    circles: points + 1,
                    texts: points + ord_map::RUNWAYS.len() + 1,
                    text_bytes: (points + ord_map::RUNWAYS.len() + 1) * 16,
                    rects: 0,
                    polylines: 0,
                    poly_vertices: 0,
                }
            }
            MapKind::Custom(data) => data.caps(),
        };
        let list_caps = caps_add(&caps_add(&caps, &map_caps)?, &drill::notice_caps())?;
        let display_list = list_new(list_caps)?;
        let target_set = targets_new(cap)?;
        let target_views = Vec::with_capacity(cap);
        let target_positions = Vec::with_capacity(cap);
        let target_alts = Vec::with_capacity(cap);
        let sector_ring = match &map {
            MapKind::Custom(data) => data.sector.clone(),
            MapKind::Ord => Vec::new(),
        };
        let frame_spec = if config.recorded {
            FrameSpec {
                width: SCOPE_FRAME_PX,
                height: SCOPE_FRAME_PX,
                stride: SCOPE_FRAME_STRIDE,
            }
        } else {
            FrameSpec {
                width: DEMO_FRAME_WIDTH,
                height: DEMO_FRAME_HEIGHT,
                stride: DEMO_FRAME_STRIDE,
            }
        };
        let pixels = vec![0; frame_len(&frame_spec)];
        let first_report_ms = reports
            .first()
            .map(|row| row.virtual_time_ms)
            .ok_or(EngineError::Scenario("prepared report set is empty"))?;
        let first_report_ns = first_report_ms
            .checked_mul(1_000_000)
            .and_then(|relative_ns| config.epoch_unix_ns.checked_add(relative_ns))
            .ok_or(EngineError::Config("first report timestamp overflow"))?;
        let initial_time_ns = first_report_ns.min(config.epoch_unix_ns);
        let safety_states = state_table_new(SAFETY_STALE_LIMIT_NS, 0)
            .map_err(|_| EngineError::Config("safety state table configuration refused"))?;
        Ok(Self {
            config,
            counters: EngineCounters {
                reports_supplied: reports.len() as u64,
                report_order_ties: tie_count,
                earliest_report_virtual_ms,
                preroll_ms,
                scenario_duration_ms: config.duration_ms,
                sample_interval_ms: config.sample_interval_ms,
                max_catchup_ticks,
                ..EngineCounters::default()
            },
            reports,
            next_report: 0,
            tracker,
            tracker_output,
            flights,
            plans: Vec::new(),
            position,
            coordination: oa_workstation::EMPTY_COORDINATION,
            interaction: interaction::interaction_new(),
            receipt: None,
            target_set,
            target_views,
            target_positions,
            target_alts,
            sector_ring,
            sector_position: SectorPosition::LowNw,
            desk: desk::PositionDesk::new(SectorPosition::LowNw),
            display_list,
            projection,
            view_centre_lat_e7: fit_centre.0,
            view_centre_lon_e7: fit_centre.1,
            ellipsoid: oa_geo::wgs84(),
            frame_spec,
            pixels,
            digest: [0; 32],
            frame_digests: true,
            histories,
            cap,
            identities,
            map,
            safety_states,
            exited_aircraft_mask: 0,
            ca_state: oa_ca::ca_new(&demo_ca_config(&config, cap)).map_err(EngineError::Config)?,
            terrain: None,
            ca_rows: Vec::with_capacity(cap),
            ca_closed: oa_ca::alert_log_new(cap * (cap - 1) / 2).map_err(EngineError::Config)?,
            ca_events: oa_ca::event_log_new(cap).map_err(EngineError::Config)?,
            safety_inhibits: inhibits_new(),
            line: EntryLine::new(),
            flyout: flyout::FlyoutState::new(),
            overlay: list_new(flyout::overlay_caps())?,
            toolbar: oa_display::core::toolbar::ToolbarState::new(
                oa_display::core::toolbar::Mode::Off,
            ),
            bar: oa_display::core::toolbar::layout(
                &oa_display::core::toolbar::ToolbarState::new(oa_display::core::toolbar::Mode::Off),
                0,
                0,
                0,
                9,
            ),
            group_lists: Vec::new(),
            look: if config.recorded {
                Look::Eram
            } else {
                Look::Product
            },
            text_percent: 100,
            sizes: TEXT_SIZES_TODAY,
            base_caps: list_caps,
            banner_cover: 0,
            header_height: DEMO_HEADER_PX,
            destinations: Vec::new(),
            fit_centre,
            fit_range_nm,
            banner_box: None,
            pilots: vec![None; cap],
            response: String::new(),
            earlier_response: String::new(),
            handoffs: HandoffTable::new(),
            drawn_aircraft: Vec::with_capacity(cap),
            hover: None,
            job: jobs::JobState::default(),
            last_click: None,
            ownership: Vec::with_capacity(handoff::MAX_HANDOFFS),
            last_traffic: TrafficStats::default(),
            current_virtual_ms: None,
            current_ns: initial_time_ns,
            last_tick_ns: initial_time_ns,
            view_sequence: 0,
            input_sequence: 0,
            noted_output_overflow: 0,
            drill: drill::DrillState::new(cap)?,
        })
    }

    /// Advances monotonically in virtual milliseconds from scenario T0. All due reports are
    /// applied in deterministic timestamp/aircraft/input order before a final tracker advance.
    pub fn advance_to(&mut self, virtual_ms: u64) -> Result<(), EngineError> {
        if virtual_ms > self.config.duration_ms {
            return Err(EngineError::Time("target exceeds scenario duration"));
        }
        if self
            .current_virtual_ms
            .is_some_and(|current| virtual_ms < current)
        {
            return Err(EngineError::Time("time cannot move backwards"));
        }
        let target_ns = self.virtual_to_unix_ns(virtual_ms as i64)?;
        let mut processed = 0u64;
        while let Some(report) = self.reports.get(self.next_report).copied() {
            if report.virtual_time_ms > virtual_ms as i64 {
                break;
            }
            let report_ns = self.virtual_to_unix_ns(report.virtual_time_ms)?;
            if report_ns < self.current_ns {
                return Err(EngineError::Time(
                    "prepared report is older than current engine state",
                ));
            }
            self.advance_tracker_until(report_ns, false)?;
            if self.replaced_by_pilot(&report) {
                self.next_report += 1;
                continue;
            }
            let measurement = measurement_of(report, report_ns, self.config.position_sigma_m);
            if self.offer_to_tracker(&measurement, report.aircraft_index, report_ns) {
                self.record_report(report)?;
            }
            self.next_report += 1;
            processed = processed.saturating_add(1);
        }
        self.advance_tracker_until(target_ns, true)?;
        self.counters.reports_processed = self.counters.reports_processed.saturating_add(processed);
        self.current_virtual_ms = Some(virtual_ms);
        self.neighbours_take_due(virtual_ms);
        self.job_tick(virtual_ms);
        Ok(())
    }

    /// Applies one USB HID keyboard event. Text mapping and command execution remain Rust-owned.
    pub fn handle_key(
        &mut self,
        hid_usage: u32,
        modifiers: u32,
        down: bool,
        repeat: bool,
    ) -> Result<(), EngineError> {
        if !down || repeat {
            return Ok(());
        }
        if self.apply_entry_key(hid_usage, modifiers) {
            return Ok(());
        }
        if modifiers == 0 && self.apply_view_key(hid_usage)? {
            return Ok(());
        }
        if hid_usage == 0x28 {
            return self.submit_entry();
        }
        if hid_usage == 0x2A {
            self.line.backspace();
            return Ok(());
        }
        let Some(ch) = hid_ascii(hid_usage, modifiers) else {
            self.counters.input_keys_unmapped = self.counters.input_keys_unmapped.saturating_add(1);
            return Ok(());
        };
        if self.line.type_char(ch).is_err() {
            self.counters.input_buffer_full = self.counters.input_buffer_full.saturating_add(1);
        }
        Ok(())
    }

    /// Preview navigation is explicit engine state, independent of host drawing or time.
    fn apply_view_key(&mut self, hid_usage: u32) -> Result<bool, EngineError> {
        match hid_usage {
            0x2d => {
                self.position.range_nm = RANGE_STEPS_NM
                    .iter()
                    .copied()
                    .find(|&range| range > self.position.range_nm)
                    .unwrap_or(250)
            }
            0x2e => {
                self.position.range_nm = RANGE_STEPS_NM
                    .iter()
                    .rev()
                    .copied()
                    .find(|&range| range < self.position.range_nm)
                    .unwrap_or(20)
            }
            0x4a => {
                self.view_centre_lat_e7 = self.fit_centre.0;
                self.view_centre_lon_e7 = self.fit_centre.1;
                self.position.range_nm = self.fit_range_nm;
            }
            0x4f..=0x52 => {
                let bearing = match hid_usage {
                    0x4f => 90.0,
                    0x50 => -90.0,
                    0x51 => 180.0,
                    _ => 0.0,
                };
                let point = oa_geo::LatLon::new(
                    f64::from(self.view_centre_lat_e7) * 1e-7,
                    f64::from(self.view_centre_lon_e7) * 1e-7,
                )
                .map_err(|_| EngineError::Workstation("view center invalid"))?;
                let moved = self
                    .ellipsoid
                    .direct(point, bearing, f64::from(self.position.range_nm) * 185.2)
                    .map_err(|_| EngineError::Workstation("view pan failed"))?;
                // View-only E7 quantization truncates by less than0.012m; no platform math call.
                self.view_centre_lat_e7 = (moved.position.lat() * 1e7) as i32;
                self.view_centre_lon_e7 = (moved.position.lon() * 1e7) as i32;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Applies a normalized pointer event. `kind` uses [`POINTER_MOVE`], [`POINTER_DOWN`],
    /// [`POINTER_UP`] or [`POINTER_CANCEL`]; bit zero of `buttons` is the primary button.
    pub fn handle_pointer(
        &mut self,
        x: i32,
        y: i32,
        buttons: u32,
        kind: u32,
    ) -> Result<(), EngineError> {
        if kind > POINTER_CANCEL {
            return Err(EngineError::Workstation("unknown pointer event kind"));
        }
        if kind == POINTER_CANCEL || (kind == POINTER_DOWN && buttons & 1 == 0) {
            interaction::clear_selection(&mut self.interaction);
            self.coordination = oa_workstation::EMPTY_COORDINATION;
            return Ok(());
        }
        if kind != POINTER_DOWN || buttons & 1 == 0 {
            return Ok(());
        }
        let best = self.pick_index(x, y);
        let Some(best_ix) = best else {
            self.counters.pointer_misses = self.counters.pointer_misses.saturating_add(1);
            interaction::clear_selection(&mut self.interaction);
            self.coordination = oa_workstation::EMPTY_COORDINATION;
            return Ok(());
        };
        let view = self
            .target_views
            .get(best_ix)
            .copied()
            .ok_or(EngineError::Workstation("selected view disappeared"))?;
        let identity = if view.identity_present == 1 {
            Some(view.identity)
        } else {
            None
        };
        let result = interaction::select_target(
            &mut self.interaction,
            &self.target_views,
            self.view_sequence,
            view.address,
            view.generation,
            identity,
        );
        if result == InteractionResult::Applied {
            let history_index = self.index_of_address(view.address);
            if let Some(h) = history_index.and_then(|index| self.histories.get(index)) {
                self.coordination.id = h.callsign;
            }
        }
        Ok(())
    }

    /// The index of the drawn target nearest to a pixel, within the pick radius.
    fn pick_index(&self, x: i32, y: i32) -> Option<usize> {
        let mut best: Option<(i64, usize)> = None;
        for (ix, (_view, position)) in self
            .target_views
            .iter()
            .zip(&self.target_positions)
            .enumerate()
        {
            let Some((x16, y16)) = project(&self.projection, position.0, position.1) else {
                continue;
            };
            let dx = i64::from(x) - i64::from(x16 / 16);
            let dy = i64::from(y) - i64::from(y16 / 16);
            let radius = i64::from(TARGET_PICK_RADIUS_PX);
            // E8: widened i32 deltas are safe; bound both axes before squaring input values.
            // A point beyond either radius cannot hit, and the remaining squares sum to <=288.
            if dx < -radius || dx > radius || dy < -radius || dy > radius {
                continue;
            }
            let d2 = dx * dx + dy * dy;
            if d2 <= i64::from(TARGET_PICK_RADIUS_PX * TARGET_PICK_RADIUS_PX)
                && best.is_none_or(|(old, _)| d2 < old)
            {
                best = Some((d2, ix));
            }
        }
        best.map(|(_, ix)| ix)
    }

    /// Turns the hash of each drawn frame on or off. It is on in a new engine; off, a frame's
    /// `pixel_digest` is all zero and its pixels are the same.
    pub fn set_frame_digests(&mut self, on: bool) {
        self.frame_digests = on;
    }

    /// What has been typed in the entry line and not yet entered.
    pub fn entry_text(&self) -> &str {
        self.line.text()
    }

    /// Empties the entry line. The line to recall is kept.
    pub fn clear_entry(&mut self) {
        self.line.clear();
    }

    /// The traffic style of the scope at the text size chosen: the demo's own, with the data block at its size.
    pub(super) fn demo_style(&self) -> oa_display::core::traffic::TrafficStyle {
        oa_display::core::traffic::TrafficStyle {
            block_px: self.sizes.block,
            vector_min: f64::from(self.toolbar.vector_min),
            ..DEMO_STYLE
        }
    }

    /// Draws the display list, and the overlay over it when there is one, into the pixels; the digest of the frame.
    fn rasterize_frame(&mut self, overlaid: bool) -> Result<[u8; 32], EngineError> {
        if self.toolbar_passes() {
            return self.rasterize_passes(overlaid);
        }
        Ok(if self.frame_digests && !overlaid {
            render_in(
                &self.display_list,
                &self.frame_spec,
                &mut self.pixels,
                eram::palette_of(self.look),
            )?
        } else {
            rasterize_in(
                &self.display_list,
                &self.frame_spec,
                &mut self.pixels,
                eram::palette_of(self.look),
            )?;
            // The flyout and the notes under the blocks come from a list of their own, over the frame of the scope.
            if overlaid {
                rasterize_over_in(
                    &self.overlay,
                    &self.frame_spec,
                    &mut self.pixels,
                    eram::palette_of(self.look),
                )?;
            }
            if self.frame_digests {
                frame_digest(&self.frame_spec, &self.pixels)?
            } else {
                [0; 32]
            }
        })
    }

    /// Builds the workstation frame with the actual CA state and explicit unconfigured nets.
    pub fn render_frame(&mut self) -> Result<FrameView<'_>, EngineError> {
        // Who is handed what comes first: the altitude filter always draws those aircraft.
        self.handoffs.ownership(&mut self.ownership);
        self.rebuild_targets()?;
        self.own_sector_blocks();
        list_clear(&mut self.display_list);
        // Above 100 percent the header band takes the height its rows need; at 100 it is today's constant.
        let plan = (self.config.recorded && self.text_percent > 100)
            .then(|| self.header_plan(self.text_percent));
        // The toolbar's band sits under it, and the map starts under the band, so the band covers nothing of the scope.
        let header_px = self.lay_out_toolbar(plan.as_ref().map_or(DEMO_HEADER_PX, |p| p.height));
        self.header_height = header_px;
        self.projection = demo_projection(
            self.config.recorded,
            self.view_centre_lat_e7,
            self.view_centre_lon_e7,
            f64::from(self.position.range_nm),
            header_px,
        )?;
        self.draw_map_groups()?;
        let alert_marks = self.ca_block_marks();
        let demo_style = self.demo_style();
        let interaction_frame = &self.interaction;
        let drawn = build_r_side(
            &mut self.display_list,
            &RSideFrame {
                projection: &self.projection,
                ellipsoid: &self.ellipsoid,
                position: &self.position,
                targets: &self.target_set,
                traffic_style: &demo_style,
                interaction: interaction_frame,
                entry_receipt: self.receipt.as_ref(),
                ownership: &self.ownership,
                alerts: &alert_marks,
                look: self.look,
                destinations: &self.destinations,
                text_percent: self.text_percent,
                status_percent: self.text_percent.min(textsize::HEADER_CAP_PERCENT),
            },
        )?;
        self.last_traffic = drawn.traffic;
        self.draw_raw_picture()?;
        if let Some(plan) = &plan {
            textsize::place_interaction_rows(&mut self.display_list, plan);
        } else if self.config.recorded {
            lift_interaction_text(&mut self.display_list);
        }
        let mut block_boxes = Vec::with_capacity(self.target_positions.len());
        let (labels, overlaps, outside_overlaps, inside_overlaps) = declutter_labels(
            &mut self.display_list,
            &self.projection,
            &self.target_positions,
            oa_display::core::traffic::targets_columns(&self.target_set).callsign,
            !self.config.recorded,
            self.sizes.block,
            &mut block_boxes,
        )?;
        self.note_drawn(&block_boxes);
        self.counters.labels_placed = labels as u64;
        self.counters.label_overlap_pairs = overlaps as u64;
        self.counters.label_overlap_pairs_outside_terminal = outside_overlaps as u64;
        self.counters.label_overlap_pairs_inside_terminal = inside_overlaps as u64;
        if let Some(plan) = &plan {
            self.draw_status_rows_scaled(plan)?;
        } else if self.config.recorded {
            self.draw_recorded_status()?;
        } else {
            draw_demo_safety_status(
                &mut self.display_list,
                &self.safety_states,
                &self.safety_inhibits,
                self.current_ns,
                (
                    self.counters.ca_open_alerts,
                    self.counters.ca_cycles,
                    self.config.ca_h_m,
                ),
                &self.sizes,
            )?;
        }
        self.draw_drill_notices()?;
        self.draw_ca_list()?;
        let mut range_text = oa_display::core::text::text_new();
        oa_display::core::text::text_push_str(&mut range_text, "RANGE ");
        oa_display::core::text::text_push_dec(
            &mut range_text,
            u64::from(self.position.range_nm),
            1,
        );
        oa_display::core::text::text_push_str(&mut range_text, " NM");
        if !self.config.recorded {
            push_text(
                &mut self.display_list,
                (900 * 16, 28 * 16),
                self.sizes.legend,
                ALIGN_LEFT,
                oa_display::core::palette::DIM_TEXT,
                15,
                oa_display::core::text::text_str(&range_text),
            )?;
        }
        let mut overlaid = false;
        if self.config.recorded {
            self.draw_entry_lines()?;
            self.retitle_selection()?;
            self.draw_selection_marks()?;
            overlaid = self.draw_overlay()?;
        }
        self.digest = self.rasterize_frame(overlaid)?;
        self.counters.frames_rendered = self.counters.frames_rendered.saturating_add(1);
        self.view_sequence = self
            .view_sequence
            .checked_add(1)
            .ok_or(EngineError::Workstation("view sequence exhausted"))?;
        Ok(FrameView {
            width: self.frame_spec.width,
            height: self.frame_spec.height,
            stride: self.frame_spec.stride,
            pixels: &self.pixels,
            pixel_digest: self.digest,
            counters: self.counters,
            ca_available: matches!(
                oa_safety::net::net_status(
                    &self.safety_states,
                    &self.safety_inhibits,
                    oa_safety::net::NetId::ConflictAlert,
                    self.current_ns
                )
                .state,
                oa_safety::net::NetState::Running | oa_safety::net::NetState::Degraded { .. }
            ),
            msaw_available: self.terrain.is_some(),
        })
    }

    /// The `CA` tag of each aircraft of an open conflict alert and the `LA` tag of each of an open terrain warning,
    /// by the address its block carries, strictly increasing. An alert is conflict state, so the tag stays until
    /// the alert closes.
    fn ca_block_marks(&self) -> Vec<oa_display::core::traffic::BlockAlertMark> {
        use oa_display::core::traffic::{AlertState, BlockAlertMark};
        let shown = |key: u32| {
            key.checked_sub(SYNTHETIC_ADDRESS_BASE)
                .and_then(|n| self.histories.get(usize::try_from(n).ok()?))
                .filter(|h| h.present)
                .map(|h| h.address)
        };
        // Address, whether a conflict alert and whether a terrain warning holds it.
        let mut marks: Vec<(u32, bool, bool)> = Vec::new();
        // With the conflict alert unavailable (a drill) no conflict tag is drawn; the terrain warning is its own net.
        if self.ca_running() {
            for alert in oa_ca::ca_open(&self.ca_state) {
                for key in [alert.addr_a, alert.addr_b] {
                    marks.extend(shown(key).map(|address| (address, true, false)));
                }
            }
        }
        for alert in self.terrain.as_ref().map_or(&[][..], |w| w.open()) {
            marks.extend(shown(alert.addr).map(|address| (address, false, true)));
        }
        let merged = terrain::merge_marks(marks);
        // The highest grade of the open conflict alerts that hold an aircraft (OA-DSP-174).
        let grade_of = |address: u32| -> u8 {
            if !self.ca_running() {
                return 0;
            }
            oa_ca::ca_open(&self.ca_state)
                .iter()
                .filter(|alert| {
                    [alert.addr_a, alert.addr_b]
                        .into_iter()
                        .any(|key| shown(key) == Some(address))
                })
                .map(|alert| oa_ca::grade::grade_now(alert).rank())
                .max()
                .unwrap_or(0)
        };
        let state = |held: bool| {
            if held {
                AlertState::Unacknowledged
            } else {
                AlertState::None
            }
        };
        merged
            .into_iter()
            .map(|(address, conflict, terrain)| BlockAlertMark {
                address,
                conflict: state(conflict),
                terrain: state(terrain),
                altitude: AlertState::None,
                route: AlertState::None,
                sua: AlertState::None,
                conflict_grade: if conflict { grade_of(address) } else { 0 },
            })
            .collect()
    }

    /// What each open conflict alert is on the scope, in alert order: the callsigns of the pair, where
    /// the two aircraft are on the frame (1/16 pixel) when both can be seen, and how it stands.
    fn ca_pairs(&self) -> Vec<(String, CaPair, oa_ca::Alert)> {
        if !self.ca_running() {
            return Vec::new();
        }
        let at_ns = self.current_ns;
        let place = |address: u32| {
            let (row, _, _) = tracker_predict(&self.tracker, address, at_ns)?;
            project(&self.projection, row.lat_e7, row.lon_e7)
        };
        let name = |address: u32| {
            let callsign = address
                .checked_sub(SYNTHETIC_ADDRESS_BASE)
                .and_then(|n| self.histories.get(usize::try_from(n).ok()?))
                .map_or([0; 8], |h| h.callsign);
            let label = oa_display::core::alert_markers::identity_label(&callsign, address);
            String::from(oa_display::core::text::text_str(&label))
        };
        let (w, h) = (self.frame_spec.width as i32, self.frame_spec.height as i32);
        let top = if self.config.recorded {
            self.header_px() as i32
        } else {
            SCOPE_TOP_PX
        };
        let on_scope =
            |(x, y): (i32, i32)| (0..w * 16).contains(&x) && (top * 16..h * 16).contains(&y);
        oa_ca::ca_open(&self.ca_state)
            .iter()
            .map(|alert| {
                let mut row = name(alert.addr_a);
                row.push('/');
                row.push_str(&name(alert.addr_b));
                let state = match (place(alert.addr_a), place(alert.addr_b)) {
                    (Some(a), Some(b)) if on_scope(a) && on_scope(b) => CaPair::Drawn,
                    (Some(_), Some(_)) => CaPair::OffScreen,
                    _ => CaPair::NoPosition,
                };
                (row, state, *alert)
            })
            .collect()
    }

    /// The conflict-alert list at the top right, as the product's: `CA <n>` and a row for each pair, each
    /// beginning with its grade word, in the order of `oa_ca::grade::list_order_cmp` (grade, time to loss, time
    /// open) and, of pairs alike in those, the ones that cannot be seen on the scope first.
    fn draw_ca_list(&mut self) -> Result<(), DisplayError> {
        use oa_display::core::{alert_list, list::ALIGN_RIGHT, palette};
        let pairs = self.ca_pairs();
        self.banner_box = None;
        if pairs.is_empty() {
            return Ok(());
        }
        if self.look == Look::Eram {
            return self.draw_ca_banner(&pairs);
        }
        let mut order: Vec<&(String, CaPair, oa_ca::Alert)> = pairs.iter().collect();
        order.sort_by(|(_, a_state, a), (_, b_state, b)| {
            oa_ca::grade::list_order_cmp(a, b).then_with(|| {
                matches!(a_state, CaPair::Drawn).cmp(&matches!(b_state, CaPair::Drawn))
            })
        });
        let listed = if self
            .toolbar
            .view_shown(oa_display::core::toolbar::View::CaList)
        {
            order.len().min(CA_LIST_ROWS)
        } else {
            0
        };
        let mut lines = Vec::with_capacity(1 + listed);
        let mut heading = String::from("CA ");
        heading.push_str(&count_text(pairs.len()));
        if order.len() != listed {
            heading.push_str(" (+");
            heading.push_str(&count_text(order.len() - listed));
            heading.push_str(" NOT LISTED)");
        }
        lines.push(heading);
        for (row, state, alert) in order.iter().take(listed) {
            let mut line = String::from(oa_ca::grade::grade_now(alert).word());
            while line.len() < 4 {
                line.push(' ');
            }
            line.push(' ');
            line.push_str(row);
            line.push_str(match state {
                CaPair::Drawn => "",
                CaPair::OffScreen => " OFF MAP",
                CaPair::NoPosition => " NO POSITION",
            });
            lines.push(line);
        }
        let size = self.sizes.alert_list;
        let pitch = i32::try_from(alert_list::pitch_px(size).unwrap_or(16)).unwrap_or(16);
        let x = (self.frame_spec.width as i32 - alert_list::MARGIN_PX) * 16;
        // Under the header band when the text is larger, which grows; at 100 percent where it always stood.
        let top = if self.text_percent > 100 && self.config.recorded {
            self.header_px() as i32 + 8
        } else {
            CA_LIST_TOP_PX
        };
        for (n, line) in lines.iter().enumerate() {
            let y = (top + n as i32 * pitch) * 16;
            push_text(
                &mut self.display_list,
                (x, y),
                size,
                ALIGN_RIGHT,
                palette::ALERT,
                oa_display::core::safety::LAYER_BANNER,
                line,
            )?;
        }
        Ok(())
    }

    /// The conflict alert banner of the ERAM look in place of the corner list: a framed `CONFLICT ALERT` and a row for
    /// each pair naming both aircraft, under the status block at the left of the scope. Every open pair is named,
    /// in the written order (OA-CA-074), each row with the marks of its grade (`!`, `!!`) between the two names.
    fn draw_ca_banner(
        &mut self,
        pairs: &[(String, CaPair, oa_ca::Alert)],
    ) -> Result<(), DisplayError> {
        let mut order: Vec<&(String, CaPair, oa_ca::Alert)> = pairs.iter().collect();
        // The written order (OA-CA-074), as the product lists them, the ones that cannot be seen first of those
        // alike in it.
        order.sort_by(|(_, a_state, a), (_, b_state, b)| {
            oa_ca::grade::list_order_cmp(a, b).then_with(|| {
                matches!(a_state, CaPair::Drawn).cmp(&matches!(b_state, CaPair::Drawn))
            })
        });
        // A list that is hidden keeps the banner's title and the count of the pairs: an alert is never taken off the scope.
        let shown = self
            .toolbar
            .view_shown(oa_display::core::toolbar::View::CaList);
        let rows: Vec<(&str, &str, &str)> = order
            .iter()
            .take(if shown { eram::BANNER_ROWS } else { 0 })
            .map(|(row, _, alert)| {
                let (a, b) = row.split_once('/').unwrap_or((row.as_str(), ""));
                (a, b, oa_ca::grade::grade_now(alert).marks())
            })
            .collect();
        let more = order.len().saturating_sub(rows.len());
        let mut origin = (BANNER_LEFT_PX, self.header_px() as i32 + BANNER_GAP_PX);
        self.banner_cover = 0;
        if self.text_percent > 100 && self.config.recorded {
            let (spot, cover) = self.banner_spot(rows.len(), more);
            origin = spot;
            self.banner_cover = cover;
        }
        self.banner_box = Some(eram::push_conflict_banner_graded_at(
            &mut self.display_list,
            origin,
            &rows,
            more,
            oa_display::core::safety::LAYER_BANNER_BG - 1,
            self.sizes.banner,
        )?);
        Ok(())
    }

    /// The status block of the recorded demo, small and at the top left over the opaque header band: the position's
    /// labels, the conflict alert and terrain warning status, the sign-in line, and one dim line of what is not in
    /// the demo. The readout of the time, the altimeter, the range and the altitude filter is at the top right of
    /// the band. Each row is its own text, 14 px apart.
    fn draw_recorded_status(&mut self) -> Result<(), DisplayError> {
        use oa_display::core::palette;
        use oa_display::core::text::{text_new, text_push_dec, text_push_str, text_str};
        let row_y = |n: usize| STATUS_ROWS_PX.get(n).copied().unwrap_or(0) * 16;
        let starting = self.counters.ca_cycles == 0
            && matches!(
                oa_safety::net::net_status(
                    &self.safety_states,
                    &self.safety_inhibits,
                    oa_safety::net::NetId::ConflictAlert,
                    self.current_ns
                )
                .state,
                oa_safety::net::NetState::Unavailable {
                    reason: oa_safety::net::Reason::NeverReported
                }
            );
        let at = (8 * 16, row_y(2));
        if starting {
            oa_display::core::safety::build_ca_starting(&mut self.display_list, at, ALIGN_LEFT)?;
        } else {
            oa_display::core::safety::build_ca_status(
                &mut self.display_list,
                &self.safety_states,
                &self.safety_inhibits,
                self.current_ns,
                self.counters.ca_open_alerts,
                at,
                ALIGN_LEFT,
            )?;
        }
        let terrain = self.terrain_status_line();
        let desk = self
            .desk
            .status_text(self.sector_position, self.last_tick_ns);
        for (n, text) in [(3, terrain.as_str()), (4, desk.as_str()), (5, NOT_IN_DEMO)] {
            push_text(
                &mut self.display_list,
                (8 * 16, row_y(n)),
                if n == 5 { 9 } else { 10 },
                ALIGN_LEFT,
                palette::DIM_TEXT,
                15,
                text,
            )?;
        }
        // What the job has come to, at the right of the position line.
        let job = self.job_status_text();
        if !job.is_empty() {
            push_text(
                &mut self.display_list,
                (JOB_STATUS_X_PX * 16, row_y(1)),
                10,
                ALIGN_LEFT,
                palette::DIM_TEXT,
                15,
                &job,
            )?;
        }
        // The setting of the conflict alert, as the demo's own, at the right of the dim line.
        let mut setting = text_new();
        text_push_str(&mut setting, "CA DEMO SETTING ");
        text_push_dec(&mut setting, (self.config.ca_h_m / 1852.0) as u64, 1);
        text_push_str(&mut setting, " NM ");
        text_push_dec(&mut setting, self.config.ca_v_ft as u64, 1);
        text_push_str(&mut setting, " FT ");
        text_push_dec(
            &mut setting,
            (self.config.ca_look_ahead_ns / 1_000_000_000) as u64,
            1,
        );
        text_push_str(&mut setting, " S");
        if self.config.ca_h_m < FIVE_NM_M {
            text_push_str(&mut setting, " NO ELIGIBILITY CHECK");
        }
        push_text(
            &mut self.display_list,
            ((self.frame_spec.width as i32 - 8) * 16, row_y(5)),
            9,
            ALIGN_RIGHT,
            palette::DIM_TEXT,
            15,
            text_str(&setting),
        )?;
        // The readout: the time, the altimeter setting, the range and the altitude filter.
        let secs = i64::rem_euclid(i64::div_euclid(self.current_ns, 1_000_000_000), 86_400);
        let mut readout = text_new();
        text_push_dec(
            &mut readout,
            (secs / 3_600 * 100 + secs / 60 % 60) as u64,
            4,
        );
        text_push_str(&mut readout, " ");
        text_push_dec(&mut readout, (secs % 60) as u64, 2);
        text_push_str(&mut readout, "Z  ALTIM --.--  RNG ");
        text_push_dec(&mut readout, u64::from(self.position.range_nm), 1);
        text_push_str(&mut readout, " NM  ");
        self.altitude_filter().status_text(&mut readout);
        push_text(
            &mut self.display_list,
            ((self.frame_spec.width as i32 - 8) * 16, 4 * 16),
            10,
            ALIGN_RIGHT,
            palette::DIM_TEXT,
            15,
            text_str(&readout),
        )?;
        Ok(())
    }

    /// The entry being typed and the answer to the last one, under the scope.
    fn draw_entry_lines(&mut self) -> Result<(), EngineError> {
        use oa_display::core::palette;
        use oa_display::core::toolbar::View;
        let response_shown = self.toolbar.view_shown(View::Response);
        let typed = self.line.text().to_ascii_uppercase();
        let mut entry = String::from("> ");
        // The font has no underscore glyph, so the cursor is a bar, where the next character goes.
        let (before, after) = typed.split_at(self.line.cursor().min(typed.len()));
        entry.push_str(before);
        entry.push('|');
        entry.push_str(after);
        // Insert is the mode that is not the default, and says so.
        if !self.line.overstrike() {
            entry.push_str("  INS");
        }
        push_text(
            &mut self.display_list,
            (
                8 * 16,
                (CONSOLE_FIRST_ROW_PX + (CONSOLE_FLIGHT_ROWS + 2) * CONSOLE_ROW_PITCH_PX) * 16,
            ),
            10,
            ALIGN_LEFT,
            palette::DIM_TEXT,
            15,
            &clipped(&entry),
        )?;
        push_text(
            &mut self.display_list,
            (
                8 * 16,
                (CONSOLE_FIRST_ROW_PX + (CONSOLE_FLIGHT_ROWS + 1) * CONSOLE_ROW_PITCH_PX) * 16,
            ),
            10,
            ALIGN_LEFT,
            palette::DIM_TEXT,
            15,
            &clipped(if response_shown {
                &self.response
            } else {
                "RESPONSE AREA OFF"
            }),
        )?;
        // The header band is opaque and above the map, as the console band is below it: the status rows and the
        // readout stand on it, and no map line that runs out of the map area is seen through them.
        let header_bottom = self.header_px() as i32 * 16;
        push_rect(
            &mut self.display_list,
            (0, 0),
            (self.frame_spec.width as i32 * 16, header_bottom),
            palette::BACKGROUND,
            14,
        )?;
        // The console band is opaque and below the map: no data block or map line runs through it.
        push_rect(
            &mut self.display_list,
            (0, DEMO_CONSOLE_TOP_PX as i32 * 16),
            (
                self.frame_spec.width as i32 * 16,
                self.frame_spec.height as i32 * 16,
            ),
            palette::BACKGROUND,
            14,
        )?;
        let flight_data = interaction::selected_address(&self.interaction)
            .and_then(|address| self.flight_data(address));
        let flight_data = if self.toolbar.view_shown(View::FlightData) {
            flight_data
        } else {
            flight_data.map(|_| {
                [
                    String::from("FLIGHT DATA OFF"),
                    String::new(),
                    String::new(),
                    String::new(),
                ]
            })
        };
        if let Some(lines) = flight_data {
            for (n, line) in lines.iter().enumerate() {
                push_text(
                    &mut self.display_list,
                    (
                        8 * 16,
                        (CONSOLE_FIRST_ROW_PX + n as i32 * CONSOLE_ROW_PITCH_PX) * 16,
                    ),
                    10,
                    ALIGN_LEFT,
                    palette::DIM_TEXT,
                    15,
                    &clipped(line),
                )?;
            }
        }
        if response_shown && !self.earlier_response.is_empty() {
            push_text(
                &mut self.display_list,
                (
                    8 * 16,
                    (CONSOLE_FIRST_ROW_PX + CONSOLE_FLIGHT_ROWS * CONSOLE_ROW_PITCH_PX) * 16,
                ),
                10,
                ALIGN_LEFT,
                palette::DIM_TEXT,
                15,
                &clipped(&self.earlier_response),
            )?;
        }
        Ok(())
    }

    /// The list the last frame was drawn from, for the tests of where things are on the screen.
    #[cfg(test)]
    pub(crate) const fn drawn(&self) -> &DisplayList {
        &self.display_list
    }

    /// Synthetic-preview diagnostic view of the actual bounded CA pair table.
    pub fn active_ca_alerts(&self) -> &[oa_ca::Alert] {
        oa_ca::ca_open(&self.ca_state)
    }

    /// Current virtual time, if the host has advanced the engine.
    pub fn current_virtual_ms(&self) -> Option<u64> {
        self.current_virtual_ms
    }

    /// Snapshot of bounded cumulative counters.
    pub fn counters(&self) -> EngineCounters {
        self.counters
    }

    /// Number of target centers drawn in the last rendered map area, using the display's
    /// own clipping rule. Overlapping labels still count as separate aircraft.
    pub fn frame_target_count(&self) -> usize {
        self.target_positions
            .iter()
            .filter(|&&(lat, lon)| oa_display::core::traffic::on_map(&self.projection, lat, lon))
            .count()
    }

    /// The flight-data centre name of this demo.
    fn centre(&self) -> [u8; 4] {
        if self.config.recorded {
            *b"EV1 "
        } else {
            DEMO_CENTRE
        }
    }

    /// The position worked from now on. The sector's own aircraft are those of its band, so this changes which
    /// blocks are full and which are limited, and nothing about the traffic or the alerts.
    pub fn set_position(&mut self, position: SectorPosition) {
        self.sector_position = position;
        // The position starts with the altitude filter of its stratum (JO 7110.65BB 5-13-5), and a view that fits it.
        let (floor, ceiling) = position.band_ft();
        let filter = AltitudeFilter::for_stratum(floor, ceiling);
        self.position.floor_ft = filter.lower_ft();
        self.position.ceiling_ft = filter.upper_ft();
        self.fit_view();
        // The desk starts again with the first controller of the roster at the position worked.
        self.desk = desk::PositionDesk::new(position);
    }

    /// The way the position draws: the ERAM look for the recorded demo, the product's for the ORD preview.
    pub const fn look(&self) -> Look {
        self.look
    }

    /// Chooses how the position draws. The pixels change and nothing else does.
    pub fn set_look(&mut self, look: Look) {
        self.look = look;
    }

    /// The altitude filter of the position, the limits traffic is drawn between.
    pub fn altitude_filter(&self) -> AltitudeFilter {
        AltitudeFilter::new(self.position.floor_ft, self.position.ceiling_ft)
            .unwrap_or_else(|| AltitudeFilter::for_stratum(0, 60_000))
    }

    /// The view that fits the ring of the position worked: the centre of the ring's box and the whole nautical miles
    /// of range that hold the ring with a margin of 6 percent in the map area of the frame. A frame with no ring keeps
    /// the cut's centre and the default range. The view is taken as the position's own: its range and centre.
    fn fit_view(&mut self) {
        let (centre, range) = fit_ring_below(
            &self.sector_ring,
            self.config.centre_lat_e7,
            self.config.centre_lon_e7,
            DEMO_HEADER_PX + self.bar_height_px(self.text_percent),
        );
        self.fit_centre = centre;
        self.fit_range_nm = range;
        self.view_centre_lat_e7 = centre.0;
        self.view_centre_lon_e7 = centre.1;
        self.position.range_nm = range;
    }

    /// The position worked.
    pub const fn sector_position(&self) -> SectorPosition {
        self.sector_position
    }

    /// How many aircraft of the last frame are inside the ring and the band of the position worked.
    pub fn sector_aircraft(&self) -> usize {
        if self.sector_ring.is_empty() {
            return 0;
        }
        let (floor, ceiling) = self.sector_position.band_ft();
        self.target_positions
            .iter()
            .zip(&self.target_alts)
            .filter(|&(&(lat, lon), &alt)| {
                alt != NO_ALT
                    && (floor..=ceiling).contains(&alt)
                    && point_in_ring(&self.sector_ring, lat, lon)
            })
            .count()
    }

    /// Aircraft that no handoff has touched are owned when they are inside our own sector, its ring and its altitude
    /// band, and not owned outside it, so the product draws the full block for ours and the limited, other-position
    /// block for the rest. A selected aircraft keeps the block it had, so that a click moves nothing.
    fn own_sector_blocks(&mut self) {
        if self.sector_ring.is_empty() {
            return;
        }
        for ((view, &(lat, lon)), &alt) in self
            .target_views
            .iter()
            .zip(&self.target_positions)
            .zip(&self.target_alts)
        {
            if self
                .ownership
                .iter()
                .any(|entry| entry.address == view.address)
            {
                continue;
            }
            let (floor, ceiling) = self.sector_position.band_ft();
            let inside = alt != NO_ALT
                && (floor..=ceiling).contains(&alt)
                && point_in_ring(&self.sector_ring, lat, lon);
            self.ownership.push(BlockOwnership {
                address: view.address,
                owner: if inside {
                    oa_display::core::traffic::Ownership::Owned
                } else {
                    oa_display::core::traffic::Ownership::NotOwned
                },
            });
        }
        self.ownership.sort_unstable_by_key(|entry| entry.address);
    }

    /// Gives the demo its synthetic flight plans (OA-DEMO-012). They are applied to the flight table as each
    /// recorded flight registers, so call this before the first report is due.
    pub fn set_plans(&mut self, mut plans: Vec<FlightPlan>) {
        plans.sort_by_key(|plan| plan.address);
        self.destinations = plans
            .iter()
            .filter(|plan| plan.arr.is_ascii() && !plan.arr.is_empty() && plan.arr.len() <= 4)
            .map(|plan| {
                let mut text = [0u8; 4];
                for (to, from) in text.iter_mut().zip(plan.arr.bytes()) {
                    *to = from;
                }
                BlockDestination {
                    address: plan.address,
                    text,
                }
            })
            .collect();
        self.destinations.dedup_by_key(|d| d.address);
        self.plans = plans;
    }

    /// The flight data of an aircraft on the scope, as three lines of text: the flight table's own identity,
    /// address and filed altitude, then the route, then how the plan was made. None when the aircraft has no
    /// plan or the table has no such flight.
    pub fn flight_data(&self, address: u32) -> Option<[String; 4]> {
        let ix = self.index_of_address(address)?;
        let plan = self
            .plans
            .binary_search_by_key(&address, |p| p.address)
            .ok()
            .and_then(|n| self.plans.get(n))?;
        let flight = flight_get(&self.flights, &self.flight_key_of(ix))?;
        let text = |bytes: &[u8]| {
            let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
            String::from_utf8_lossy(bytes.get(..end).unwrap_or_default()).into_owned()
        };
        let or_dashes = |t: String| if t.is_empty() { "----".to_owned() } else { t };
        let mut first = text(&flight.callsign);
        first.push_str("  FROM ");
        first.push_str(&or_dashes(text(&flight.dep)));
        first.push_str(" TO ");
        first.push_str(&or_dashes(text(&flight.arr)));
        first.push_str("  TYPE ");
        first.push_str(&or_dashes(plan.aircraft_type.clone()));
        if flight.requested.form == ALT_SIMPLE {
            first.push_str("  RECORDED LEVEL FL");
            first.push_str(&alloc::format!("{}", flight.requested.a_ft / 100));
        } else {
            first.push_str("  REQUESTED ALT NOT KNOWN");
        }
        let mut route = String::from("ROUTE ");
        route.push_str(&plan.route);
        let mut kind = String::from("SYNTHETIC PLAN, NOT FILED: ");
        kind.push_str(match plan.mark {
            PLAN_PFR => "FAA PREFERRED ROUTE ",
            PLAN_CDR => "FAA CODED DEPARTURE ROUTE ",
            _ => "DIRECT, NASR FIXES ALONG THE TRACK",
        });
        if plan.mark != PLAN_DIRECT {
            kind.push_str(&plan.code);
        }
        let end = |seen: u8, vrs: u8, route: u8, name: &str| {
            if plan.ends & seen != 0 {
                alloc::format!("{name} SEEN")
            } else if plan.ends & vrs != 0 {
                alloc::format!("{name} FROM VRS")
            } else if plan.ends & route != 0 {
                alloc::format!("{name} FROM ROUTE")
            } else {
                alloc::format!("{name} UNKNOWN")
            }
        };
        let mut ends = alloc::format!(
            "{}  {}",
            end(ENDS_DEP_SEEN, ENDS_DEP_VRS, ENDS_DEP_ROUTE, "DEP"),
            end(ENDS_ARR_SEEN, ENDS_ARR_VRS, ENDS_ARR_ROUTE, "ARR")
        );
        if plan.ends & (ENDS_DEP_VRS | ENDS_ARR_VRS) != 0 {
            ends.push_str("  ROUTE FROM VRS STANDING DATA");
        }
        if plan.mark == PLAN_DIRECT && plan.fits > 0 {
            ends.push_str(&alloc::format!(
                "  {} ROUTES FIT, OTHER END UNKNOWN",
                plan.fits
            ));
        } else if plan.fits > 1 {
            ends.push_str(&alloc::format!("  {} ROUTES FIT", plan.fits));
        }
        Some([first, route, kind, ends])
    }

    /// The slot that shows this address now: a live one before an exited one, and among those the latest
    /// aircraft of the slots (one address can sit in two slots over an hour).
    fn index_of_address(&self, address: u32) -> Option<usize> {
        self.histories
            .iter()
            .enumerate()
            .filter(|(_, h)| h.present && h.address == address)
            .max_by_key(|(ix, h)| {
                let live = h.len > 0 && self.exited_aircraft_mask & (1_u128 << *ix) == 0;
                (live, h.identity_row)
            })
            .map(|(ix, _)| ix)
    }

    /// The flight key of a slot's current flight: a reused slot is a new flight, so its key moves
    /// by a whole capacity for each generation (the first generation is the slot index itself).
    fn flight_key_of(&self, ix: usize) -> FlightKey {
        let generation = self.histories.get(ix).map_or(1, |h| h.generation.max(1));
        let step = (generation - 1).saturating_mul(self.cap as u32);
        flight_key(
            self.config.seed,
            u16::try_from(ix as u32 + step).unwrap_or(u16::MAX),
        )
    }

    fn submit_entry(&mut self) -> Result<(), EngineError> {
        if self.config.recorded {
            return self.submit_recorded_entry();
        }
        self.input_sequence = self
            .input_sequence
            .checked_add(1)
            .ok_or(EngineError::Workstation("input sequence exhausted"))?;
        self.counters.input_commands = self.counters.input_commands.saturating_add(1);
        let typed = self.line.take();
        let input = typed.as_str();
        let selected = interaction::selected_address(&self.interaction)
            .and_then(|addr| self.index_of_address(addr));
        let key = selected.map_or_else(
            || flight_key(self.config.seed, 0),
            |ix| self.flight_key_of(ix),
        );
        let base_ms = i64::div_euclid(self.config.epoch_unix_ns, 1_000_000)
            .checked_add(i64::try_from(self.current_virtual_ms.unwrap_or(0)).unwrap_or(i64::MAX));
        let at_ms = base_ms.ok_or(EngineError::Time("entry timestamp overflow"))?;
        let centre = self.centre();
        let context = Context {
            key,
            centre,
            at_ms,
            message: u64::from(self.input_sequence),
        };
        self.receipt = Some(execute_prototype_entry(
            input,
            &mut self.position,
            &mut self.flights,
            &mut self.coordination,
            &context,
        ));
        if self
            .receipt
            .is_some_and(|receipt| receipt.outcome == oa_workstation::EntryOutcome::Refused)
        {
            self.counters.input_command_refused =
                self.counters.input_command_refused.saturating_add(1);
        }
        Ok(())
    }

    /// The identity row a slot holds at a time (recorded traffic): the latest row of the slot
    /// whose time has come.
    fn due_identity(&self, ix: usize, at_ms: i64) -> Option<usize> {
        self.identities
            .iter()
            .enumerate()
            .filter(|(_, row)| usize::from(row.index) == ix && row.from_ms <= at_ms)
            .map(|(n, _)| n)
            .next_back()
    }

    /// True when the slot's aircraft is flown by a simulated pilot, so that the recorded report is
    /// not used. A report of the slot's next aircraft ends the simulated flight instead: its track
    /// is retired and the report is used as any other (OA-DEMO-008).
    fn replaced_by_pilot(&mut self, report: &SyntheticReport) -> bool {
        let ix = usize::from(report.aircraft_index);
        if !self.pilots.get(ix).is_some_and(Option::is_some) {
            return false;
        }
        let current = self.histories.get(ix).map(|h| h.identity_row as usize);
        if self.due_identity(ix, report.virtual_time_ms) != current {
            self.end_pilot(ix);
            return false;
        }
        self.counters.recorded_reports_replaced =
            self.counters.recorded_reports_replaced.saturating_add(1);
        true
    }

    fn end_pilot(&mut self, ix: usize) {
        if let Some(slot) = self.pilots.get_mut(ix) {
            *slot = None;
        }
        tracker_retire(&mut self.tracker, synthetic_address(ix as u16));
    }

    /// One second of every simulated aircraft: its fix goes to the tracker as a report at the tick,
    /// before the tracker and the alert run, and what the pilot says is shown.
    fn fly_pilots(&mut self, at_ns: i64) -> Result<(), EngineError> {
        if !self.config.recorded {
            return Ok(());
        }
        let at_ms = i64::div_euclid(at_ns - self.config.epoch_unix_ns, 1_000_000);
        for ix in 0..self.pilots.len() {
            if !self.pilots.get(ix).is_some_and(Option::is_some) {
                continue;
            }
            let current = self.histories.get(ix).map(|h| h.identity_row as usize);
            if self.due_identity(ix, at_ms) != current {
                self.end_pilot(ix);
                continue;
            }
            let Some(mut pilot) = self.pilots.get_mut(ix).and_then(Option::take) else {
                continue;
            };
            let (fix, said) = pilot.step();
            if let Some(slot) = self.pilots.get_mut(ix) {
                *slot = Some(pilot);
            }
            let report = SyntheticReport {
                virtual_time_ms: at_ms,
                aircraft_index: ix as u16,
                flags: 0,
                lat_e7: fix.lat_e7,
                lon_e7: fix.lon_e7,
                altitude_ft: fix.altitude_ft,
                ground_speed_dkt: fix.ground_speed_dkt,
                track_ddeg: fix.track_ddeg,
                vertical_rate_fpm: fix.vertical_rate_fpm,
            };
            let measurement = measurement_of(report, at_ns, self.config.position_sigma_m);
            if self.offer_to_tracker(&measurement, report.aircraft_index, at_ns) {
                self.record_report(report)?;
            }
            self.counters.pilot_fixes = self.counters.pilot_fixes.saturating_add(1);
            if !said.is_empty() {
                let callsign = self
                    .histories
                    .get(ix)
                    .map(|h| callsign_text(&h.callsign))
                    .unwrap_or_default();
                let mut line = String::new();
                for (n, readback) in said.iter().enumerate() {
                    if n > 0 {
                        line.push_str(", ");
                    }
                    let text = readback.text(&callsign);
                    // One callsign opens the line; the rest of the readbacks follow without it.
                    let part = if n == 0 {
                        text.as_str()
                    } else {
                        text.as_str().get(callsign.len() + 1..).unwrap_or_default()
                    };
                    line.push_str(part);
                }
                self.say(line);
            }
        }
        Ok(())
    }

    /// An entry of a recorded demo: the words of the console and the pilot words (OA-DEMO-004).
    fn submit_recorded_entry(&mut self) -> Result<(), EngineError> {
        self.input_sequence = self
            .input_sequence
            .checked_add(1)
            .ok_or(EngineError::Workstation("input sequence exhausted"))?;
        self.counters.input_commands = self.counters.input_commands.saturating_add(1);
        // The line entered is the one the recall key puts back, in capitals as the log keeps it.
        let line = self.line.take().to_ascii_uppercase();
        self.line.remember(&line);
        let answer = match self.apply_recorded_entry(&line) {
            Ok(text) => text,
            Err(text) => {
                self.counters.input_command_refused =
                    self.counters.input_command_refused.saturating_add(1);
                let mut refused = String::from("REFUSED: ");
                refused.push_str(&text.to_ascii_uppercase());
                refused
            }
        };
        self.say(answer);
        Ok(())
    }

    /// Puts a line on the response line; the line it replaces moves to the one before it, so the last
    /// two stay on the screen.
    fn say(&mut self, line: String) {
        self.earlier_response = ::core::mem::replace(&mut self.response, line);
    }

    fn apply_recorded_entry(&mut self, line: &str) -> Result<String, String> {
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        if let Some(parsed) =
            oa_relief::core::signin::parse_signin_for(&words, SectorPosition::ALL.len())
        {
            return self.apply_desk_entry(parsed?);
        }
        if words.first() == Some(&"FILTER") {
            return self.apply_filter_entry(line.trim());
        }
        if let Some(parsed) = oa_display::core::toolbar::parse(&words) {
            return self.apply_toolbar_entry(parsed?);
        }
        let entry = self.read_entry(&words)?;
        match entry.what {
            What::SelectAddress(address) => return self.select_by_address(address),
            What::Select => {
                let flid = entry.flid.ok_or("SELECT AN AIRCRAFT FIRST")?;
                let address = self.resolve_flid(flid)?;
                return self.select_by_address(address);
            }
            What::Bare => {
                // A flight identifier alone: it accepts the handoff offered to this position, and when none is
                // offered it selects, as a click on the aircraft does (TC-TN06/04 3.2.2.1).
                let flid = entry.flid.ok_or("SELECT AN AIRCRAFT FIRST")?;
                let address = self
                    .resolve_flid(flid)
                    .map_err(|named| alloc::format!("UNKNOWN ENTRY, AND {named}"))?;
                return match self.handoffs.get(address) {
                    Some(Handoff::OfferedToUs(_)) => self.accept_handoff(address, None),
                    _ => self.select_by_address(address),
                };
            }
            _ => {}
        }
        // The aircraft the entry is about: the one it names, or else the selected one.
        let address = match entry.flid {
            Some(flid) => self.resolve_flid(flid)?,
            None => interaction::selected_address(&self.interaction)
                .ok_or("SELECT AN AIRCRAFT FIRST")?,
        };
        match entry.what {
            What::Accept(unit) => self.accept_handoff(address, unit),
            What::Offer(unit) => {
                self.require_owned(address)?;
                self.free_text_blocks_handoff(address)?;
                self.offer_handoff(address, unit)
            }
            What::FreeText(text) => self.apply_free_text(address, Some(&text)),
            What::FreeTextClear => self.apply_free_text(address, None),
            What::ReportedAltitude(hundreds) => self.apply_reported_altitude(address, hundreds),
            What::Clearance(clearance) => {
                self.require_owned(address)?;
                self.clear_aircraft(address, clearance)
            }
            What::SelectAddress(_) | What::Select | What::Bare => Err(String::new()),
        }
    }

    /// Reads an entry that is not a sign-in or a filter: the product's words (`parse_demo`), and the forms that name
    /// the aircraft. A flight identifier is a callsign or the computer ID of the block, and follows the entry as
    /// ERAM's does: `QZ 110 UAL2064` (the assigned altitude in hundreds of feet), `WEST UAL2064` (a handoff to
    /// WEST), `UAL2064` alone (accept), and the product's `ASSIGNED 11000 UAL2064`, `HEADING`, `SPEED`, `RESUME`,
    /// `HO_OFFER` and `HO_ACCEPT` with the identifier last. Without one the entry is about the selected aircraft.
    fn read_entry<'a>(&self, words: &[&'a str]) -> Result<Entry<'a>, String> {
        use oa_display::core::console::{parse_demo, ConsoleAction, DemoAction, PilotEntry};
        use oa_display::core::interaction::Intent;
        let unit_word = unit_of;
        // How many words follow the verb before the identifier.
        let arity = |verb: &str| match verb {
            "ASSIGNED" | "QZ" | "HEADING" | "SPEED" | "HO_OFFER" | "HO_ACCEPT" | "HO" | "QS"
            | "REPORTED" => Some(1),
            "RESUME" | "ACCEPT" => Some(0),
            _ => None,
        };
        let (head, flid): (&[&str], Option<&'a str>) = match words {
            [verb, rest @ ..] if arity(verb).is_some_and(|n| rest.len() == n + 1) => {
                match words.split_last() {
                    Some((last, head)) => (head, Some(*last)),
                    None => (words, None),
                }
            }
            _ => (words, None),
        };
        if let Some(read) = Self::read_note_entry(head) {
            return read.map(|what| Entry::new(what, flid));
        }
        match head {
            ["SELECT", word] => {
                return Ok(match self.resolve_flid(word) {
                    Ok(_) => Entry::new(What::Select, words.get(1).copied()),
                    Err(named) => Entry::new(hex_select(word).map_err(|_| named)?, None),
                });
            }
            ["QZ", n] => {
                let hundreds = n
                    .parse::<u32>()
                    .ok()
                    .filter(|h| n.bytes().all(|b| b.is_ascii_digit()) && (10..=450).contains(h))
                    .ok_or("QZ TAKES 10 TO 450, HUNDREDS OF FEET")?;
                return Ok(Entry::new(
                    What::Clearance(Clearance::Altitude(hundreds as i32 * 100)),
                    flid,
                ));
            }
            ["HO", unit] => {
                let unit =
                    unit_word(unit).ok_or(oa_display::core::console::HANDOFF_UNIT_REFUSAL)?;
                return Ok(Entry::new(What::Offer(unit), flid));
            }
            ["ACCEPT"] => return Ok(Entry::new(What::Accept(None), flid)),
            [unit, name] if unit_word(unit).is_some() && flid.is_none() => {
                return Ok(Entry::new(
                    What::Offer(unit_of(unit).ok_or("")?),
                    Some(name),
                ));
            }
            _ => {}
        }
        match parse_demo(&head.join(" ")) {
            Ok(DemoAction::Handoff(HandoffEntry::Offer(unit))) => {
                Ok(Entry::new(What::Offer(unit), flid))
            }
            Ok(DemoAction::Handoff(HandoffEntry::Accept(unit))) => {
                Ok(Entry::new(What::Accept(Some(unit)), flid))
            }
            Ok(DemoAction::Pilot(PilotEntry::Heading(d))) => {
                Ok(Entry::new(What::Clearance(Clearance::Heading(d)), flid))
            }
            Ok(DemoAction::Pilot(PilotEntry::Speed(kt))) => {
                Ok(Entry::new(What::Clearance(Clearance::Speed(kt)), flid))
            }
            Ok(DemoAction::Pilot(PilotEntry::Resume)) => {
                Ok(Entry::new(What::Clearance(Clearance::Resume), flid))
            }
            Ok(DemoAction::Console(ConsoleAction::Intent(Intent::SetAssignedAltitude(ft)))) => {
                Ok(Entry::new(What::Clearance(Clearance::Altitude(ft)), flid))
            }
            Ok(DemoAction::Console(ConsoleAction::Select(address))) => {
                Ok(Entry::new(What::SelectAddress(address), None))
            }
            Ok(DemoAction::Console(_)) => Err("NOT IN THIS DEMO BUILD YET".into()),
            // A word that is no entry may be an aircraft: its identifier alone.
            Err(_) if words.len() == 1 && words.first().is_some_and(|w| is_flid(w)) => {
                Ok(Entry::new(What::Bare, words.first().copied()))
            }
            Err(refusal) => Err(refusal),
        }
    }

    /// Flies a clearance with the simulated pilot of an aircraft.
    fn clear_aircraft(&mut self, address: u32, clearance: Clearance) -> Result<String, String> {
        let selected = self
            .index_of_address(address)
            .ok_or("NO SUCH AIRCRAFT ON THE SCOPE")?;
        let tick_ms = i64::div_euclid(self.last_tick_ns - self.config.epoch_unix_ns, 1_000_000);
        // A refused clearance leaves the aircraft on its recording: the pilot is kept only once the
        // clearance has been taken.
        let existing = self.pilots.get_mut(selected).and_then(Option::take);
        let kept = existing.is_some();
        let mut pilot = match existing {
            Some(pilot) => pilot,
            None => {
                let start = self.pilot_start(selected, tick_ms)?;
                let sector = Sector {
                    floor_ft: self.config.floor_ft,
                    ceiling_ft: PILOT_CEILING_FT,
                };
                Pilot::new(start, sector)
            }
        };
        let result = pilot.clear(clearance, tick_ms);
        if kept || result.is_ok() {
            if let Some(slot) = self.pilots.get_mut(selected) {
                *slot = Some(pilot);
            }
        }
        if let Err(refusal) = result {
            return Err(refusal.text().into());
        }
        self.counters.pilot_clearances = self.counters.pilot_clearances.saturating_add(1);
        Ok("ACCEPTED".into())
    }

    /// `FILTER <low> <high>`, the product workstation's own entry for the altitude filter (`oa_workstation::parse`):
    /// the limits in hundreds of feet, `FILTER 078 250`. The console of the display has no filter entry; this is the
    /// workstation's prototype grammar, ours and not an ERAM entry (ERAM's is `QD`, community emulation).
    fn apply_filter_entry(&mut self, line: &str) -> Result<String, String> {
        let command = oa_workstation::parse(line).map_err(String::from)?;
        if command.kind != oa_workstation::Kind::Filter {
            return Err("NOT IN THIS DEMO BUILD YET".into());
        }
        let filter = AltitudeFilter::new(command.value, command.other)
            .ok_or_else(|| String::from("FILTER FLOOR ABOVE CEILING"))?;
        self.position.floor_ft = filter.lower_ft();
        self.position.ceiling_ft = filter.upper_ft();
        let mut text = oa_display::core::text::text_new();
        filter.status_text(&mut text);
        Ok(String::from(oa_display::core::text::text_str(&text)))
    }

    /// `SIGNIN`, `SIGNOUT`, `RELIEF`, `ACCEPT RELIEF`, `CANCEL RELIEF` and `BRIEF`, in the console's own words
    /// (OA-DEMO-013). A refusal is the console's line and counts as a refused entry.
    fn apply_desk_entry(
        &mut self,
        action: oa_relief::core::signin::SignInAction,
    ) -> Result<String, String> {
        use oa_relief::core::signin::SignInAction;
        let facts = match action {
            SignInAction::Relief { unit, controller } => Some(self.relief_facts(unit, controller)),
            _ => None,
        };
        let answer = self.desk.enter(action, self.last_tick_ns, facts);
        if answer.refused {
            self.counters.input_command_refused =
                self.counters.input_command_refused.saturating_add(1);
        }
        Ok(answer.line)
    }

    /// The facts of the relief briefing of the position worked, as of the last tick: the aircraft it owns, the
    /// handoffs to it, the conflict alerts open, and the nets that are off with their reasons. The demo works one
    /// position, so the briefing of another is refused.
    fn relief_facts(
        &mut self,
        unit: u32,
        incoming: oa_relief::core::signin::ControllerName,
    ) -> Result<oa_relief::core::brief::ReliefFacts, String> {
        use oa_relief::core::brief::{OwnedFlight, ReliefFacts};
        let worked = self.sector_position;
        let outgoing = self.desk.held_by(unit).ok_or_else(|| {
            alloc::format!("no controller is signed in at unit {unit} to relieve; use SIGNIN")
        })?;
        if unit != worked.unit() {
            return Err(alloc::format!(
                "this demo works {} (unit {}), and only its relief can be briefed",
                worked.name(),
                worked.unit()
            ));
        }
        self.rebuild_targets()
            .map_err(|_| String::from("the traffic of the scope could not be read"))?;
        let (floor, ceiling) = worked.band_ft();
        let mut owned = Vec::new();
        let mut incoming_handoffs = Vec::new();
        for ((view, &(lat, lon)), &alt) in self
            .target_views
            .iter()
            .zip(&self.target_positions)
            .zip(&self.target_alts)
        {
            let ident = self.ident_of(view.address);
            let flight = |to| OwnedFlight {
                ident,
                handoff_to: to,
                doubtful: false,
            };
            match self.handoffs.get(view.address) {
                Some(Handoff::Ours) => owned.push(flight(None)),
                Some(Handoff::OfferedBy { to, .. }) => {
                    owned.push(flight(Some(desk::controller(to.name()))));
                }
                Some(Handoff::OfferedToUs(_)) => incoming_handoffs.push(ident),
                Some(Handoff::Held(_) | Handoff::Given(_)) => {}
                None => {
                    if !self.sector_ring.is_empty()
                        && alt != NO_ALT
                        && (floor..=ceiling).contains(&alt)
                        && point_in_ring(&self.sector_ring, lat, lon)
                    {
                        owned.push(flight(None));
                    }
                }
            }
        }
        Ok(ReliefFacts {
            emergencies: Vec::new(),
            as_of_ns: self.last_tick_ns,
            unit,
            outgoing,
            incoming,
            staffing: self.desk.staffing(),
            labels: SectorPosition::ALL
                .iter()
                .map(|position| String::from(position.name()))
                .collect(),
            sectors_held: Some(vec![desk::controller("EVAL1")]),
            owned,
            incoming_handoffs,
            pointouts: Vec::new(),
            ca_open: u32::try_from(oa_ca::ca_open(&self.ca_state).len()).unwrap_or(u32::MAX),
            ca_running: self.counters.ca_cycles > 0,
            terrain_open: self.terrain.as_ref().map(|w| w.open().len() as u32),
            terrain_running: self.terrain.is_some(),
            holds: Ok(None),
            feeds: vec![(String::from("ADS-B RECORDED HOUR"), String::from("REPLAY"))],
            raw_active: false,
            raw_enters: 0,
            raw_exits: 0,
            not_shown: {
                let mut off = Vec::new();
                if self.terrain.is_none() {
                    off.push(String::from(TERRAIN_OFF));
                }
                off.push(final_monitor_off(self.config.floor_ft));
                off.push(String::from(ROUTE_OFF));
                off.push(String::from(AREA_OFF));
                off
            },
        })
    }

    /// An aircraft's callsign as the console's eight-byte name, or its address in hex when it has none.
    fn ident_of(&self, address: u32) -> [u8; 8] {
        let text = self
            .index_of_address(address)
            .and_then(|ix| self.histories.get(ix))
            .map(|h| callsign_text(&h.callsign))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| alloc::format!("{address:06X}"));
        let mut ident = [0u8; 8];
        for (slot, byte) in ident.iter_mut().zip(text.bytes()) {
            *slot = byte;
        }
        ident
    }

    /// The state the tracker holds for a slot's aircraft at the last tick, as the start of its
    /// simulated flight.
    fn pilot_start(&self, ix: usize, tick_ms: i64) -> Result<Start, String> {
        let key = synthetic_address(ix as u16);
        let (row, _, _) = tracker_predict(&self.tracker, key, self.last_tick_ns)
            .ok_or("NO TRACK FOR THAT AIRCRAFT")?;
        if row.flags & O_HAS_ALT == 0 || !row.alt_ft.is_finite() {
            return Err("NO ALTITUDE FOR THAT AIRCRAFT".into());
        }
        let east = f64::from(row.vel_east_mps);
        let north = f64::from(row.vel_north_mps);
        let speed_dkt = oa_math::hypot(east, north) * (3600.0 / 1852.0) * 10.0;
        let mut track = oa_math::atan2(east, north).to_degrees();
        if track < 0.0 {
            track += 360.0;
        }
        let rate_known = row.vrate_fpm.is_finite();
        Ok(Start {
            at_ms: tick_ms,
            lat_e7: row.lat_e7,
            lon_e7: row.lon_e7,
            altitude_ft: (row.alt_ft + if row.alt_ft >= 0.0 { 0.5 } else { -0.5 }) as i32,
            ground_speed_dkt: oa_math::clamp_f64(speed_dkt + 0.5, 0.0, 8000.0) as u16,
            track_ddeg: oa_math::clamp_f64(track * 10.0 + 0.5, 0.0, 3599.0) as u16,
            vertical_rate_fpm: if rate_known {
                oa_math::clamp_f32(row.vrate_fpm, -6000.0, 6000.0) as i32
            } else {
                0
            },
        })
    }

    /// `HO_OFFER unit`, `unit flight`: this position offers an aircraft it owns to a neighbour (OA-DEMO-009). An
    /// aircraft that no handoff has touched and is in our own sector is ours by the sector, and is entered in the
    /// table as ours before it is offered.
    fn offer_handoff(&mut self, address: u32, unit: DemoUnit) -> Result<String, String> {
        if self.handoffs.get(address).is_none() && !self.sector_ring.is_empty() {
            self.handoffs.claim(address)?;
        }
        let now_ms = self.current_virtual_ms.unwrap_or(0);
        self.handoffs.offer(address, unit, now_ms)?;
        // The demo's neighbours take a flight a fixed time after the offer; the controller is told how long.
        Ok(alloc::format!(
            "OFFERED TO {}. {} TAKES IT IN {} S",
            unit.name(),
            unit.name(),
            handoff::NEIGHBOUR_ACCEPT_MS / 1_000
        ))
    }

    /// `HO_ACCEPT unit`, `ACCEPT`, a flight identifier alone: the handoff a neighbour has offered to this position.
    /// With no unit named, the one that offered it.
    fn accept_handoff(&mut self, address: u32, unit: Option<DemoUnit>) -> Result<String, String> {
        let offered = match self.handoffs.get(address) {
            Some(Handoff::OfferedToUs(from)) => Some(from),
            _ => None,
        };
        let from = unit.or(offered).ok_or_else(|| {
            let mut text = String::from("NO HANDOFF IS OFFERED FOR ");
            text.push_str(&self.name_of(address));
            text
        })?;
        self.handoffs.accept(address, from)?;
        Ok("ACCEPTED".into())
    }

    /// The neighbours that take a flight offered to them by `virtual_ms` say so on the response line.
    fn neighbours_take_due(&mut self, virtual_ms: u64) {
        let mut taken = Vec::new();
        self.handoffs.take_due(virtual_ms, &mut taken);
        for (address, unit) in taken {
            self.job.counts.handoffs_out += 1;
            self.say_about(address, "HANDOFF ACCEPTED BY ", unit);
        }
    }

    /// Writes `CALLSIGN <what><unit>` on the response line.
    fn say_about(&mut self, address: u32, what: &str, unit: DemoUnit) {
        let callsign = self
            .index_of_address(address)
            .and_then(|ix| self.histories.get(ix))
            .map(|h| callsign_text(&h.callsign))
            .unwrap_or_default();
        let mut line = callsign;
        line.push(' ');
        line.push_str(what);
        line.push_str(unit.name());
        self.say(line);
    }

    /// A script puts a flight in the hands of a neighbour: its block is drawn as another position's
    /// until the controller takes it (OA-DEMO-009). The aircraft need not be on the scope yet.
    pub fn script_hold(&mut self, address: u32, unit: DemoUnit) -> Result<(), EngineError> {
        self.handoffs
            .hold(address, unit)
            .map_err(EngineError::Scenario)
    }

    /// A script makes the neighbour that holds a flight offer it to this position.
    pub fn script_offer(&mut self, address: u32) -> Result<(), EngineError> {
        let unit = self
            .handoffs
            .offered_by_neighbour(address)
            .map_err(EngineError::Scenario)?;
        self.say_about(address, "HANDOFF OFFERED BY ", unit);
        Ok(())
    }

    /// Where a flight is in a handoff, if one has touched it.
    pub fn handoff_of(&self, address: u32) -> Option<Handoff> {
        self.handoffs.get(address)
    }

    /// The open conflict alert between two aircraft, named by their real addresses, if there is one.
    pub fn pair_alert(&self, address_a: u32, address_b: u32) -> Option<&oa_ca::Alert> {
        let a = synthetic_address(u16::try_from(self.index_of_address(address_a)?).ok()?);
        let b = synthetic_address(u16::try_from(self.index_of_address(address_b)?).ok()?);
        self.active_ca_alerts().iter().find(|alert| {
            (alert.addr_a, alert.addr_b) == (a, b) || (alert.addr_a, alert.addr_b) == (b, a)
        })
    }

    /// Where a simulated pilot has put the aircraft with this address, if the controller cleared it.
    pub fn flown_fix(&self, address: u32) -> Option<oa_pilot_sim::Fix> {
        let ix = self.index_of_address(address)?;
        self.pilots
            .get(ix)
            .and_then(Option::as_ref)
            .map(oa_pilot_sim::Pilot::fix)
    }

    /// The tracks the last frame drew as owned by this position, as another position's and of unknown
    /// ownership: a flight that no handoff has touched is of unknown ownership.
    pub fn ownership_counts(&self) -> (u32, u32, u32) {
        (
            self.last_traffic.owned_tracks,
            self.last_traffic.not_owned_tracks,
            self.last_traffic.ownership_unknown_tracks,
        )
    }

    /// The line under the scope: the answer to the last entry or what a pilot or neighbour said.
    pub fn response(&self) -> &str {
        &self.response
    }

    /// The line said before [`DemoEngine::response`], also on the screen.
    pub fn earlier_response(&self) -> &str {
        &self.earlier_response
    }

    /// `SELECT address`: the same selection as a click on the aircraft's symbol.
    fn select_by_address(&mut self, address: u32) -> Result<String, String> {
        let view = self
            .target_views
            .iter()
            .find(|view| view.address == address)
            .copied()
            .ok_or("NO SUCH AIRCRAFT ON THE SCOPE")?;
        let identity = (view.identity_present == 1).then_some(view.identity);
        let result = interaction::select_target(
            &mut self.interaction,
            &self.target_views,
            self.view_sequence,
            view.address,
            view.generation,
            identity,
        );
        if result != InteractionResult::Applied {
            return Err("THE SCOPE HAS NOT BEEN DRAWN YET".into());
        }
        if let Some(h) = self
            .index_of_address(address)
            .and_then(|index| self.histories.get(index))
        {
            self.coordination.id = h.callsign;
        }
        Ok(self.selection_text(address))
    }

    fn virtual_to_unix_ns(&self, virtual_ms: i64) -> Result<i64, EngineError> {
        virtual_ms
            .checked_mul(1_000_000)
            .and_then(|relative_ns| self.config.epoch_unix_ns.checked_add(relative_ns))
            .ok_or(EngineError::Time("Unix timestamp overflow"))
    }

    fn advance_tracker_until(
        &mut self,
        target_ns: i64,
        include_endpoint: bool,
    ) -> Result<(), EngineError> {
        if target_ns < self.current_ns {
            return Err(EngineError::Time(
                "tracker target is earlier than current time",
            ));
        }
        let tick_ns = self.config.tracker.tick_ns;
        if tick_ns <= 0 {
            return Err(EngineError::Config("tracker tick must be positive"));
        }
        let delta = target_ns - self.last_tick_ns;
        // Ingest every report at a scan timestamp before that scan's CA evaluation.
        let steps = if include_endpoint {
            delta / tick_ns
        } else {
            delta.saturating_sub(1).max(0) / tick_ns
        };
        if u64::try_from(steps).unwrap_or(u64::MAX) > self.counters.max_catchup_ticks {
            return Err(EngineError::Time(
                "catch-up exceeds the one-hour tick bound",
            ));
        }
        let mut next = self.last_tick_ns;
        for _ in 0..steps {
            next = next
                .checked_add(tick_ns)
                .ok_or(EngineError::Time("tracker clock overflow"))?;
            self.drill_tick();
            self.fly_pilots(next)?;
            tracker_advance(&mut self.tracker, next, &mut self.tracker_output);
            self.run_ca_scan(next);
            self.note_output_overflow();
            output_clear(&mut self.tracker_output);
        }
        self.last_tick_ns = next;
        self.current_ns = target_ns;
        Ok(())
    }

    fn run_ca_scan(&mut self, at_ns: i64) {
        if self.skip_ca_scan(at_ns) {
            return;
        }
        self.ca_rows.clear();
        for (key, _) in tracker_live_iter(&self.tracker) {
            if key
                .checked_sub(SYNTHETIC_ADDRESS_BASE)
                .filter(|&n| n < self.cap as u32)
                .is_some_and(|n| self.exited_aircraft_mask & (1_u128 << n) != 0)
            {
                continue;
            }
            if let Some((row, _, _)) = tracker_predict(&self.tracker, key, at_ns) {
                self.ca_rows.push(oa_ca::CaTrack {
                    lat_deg: f64::from(row.lat_e7) * 1e-7,
                    lon_deg: f64::from(row.lon_e7) * 1e-7,
                    addr: key,
                    vel_east_mps: row.vel_east_mps,
                    vel_north_mps: row.vel_north_mps,
                    r95_m: r95_m_of(&row.pos_cov_m2) as f32,
                    alt_ft: if row.flags & O_HAS_ALT != 0 {
                        row.alt_ft
                    } else {
                        f32::NAN
                    },
                    vrate_fpm: if row.flags & O_HAS_ALT != 0 {
                        row.vrate_fpm
                    } else {
                        f32::NAN
                    },
                    flags: (if row.flags & O_COAST != 0 {
                        oa_ca::F_COAST
                    } else {
                        0
                    }) | (if row.flags & O_UNCERTAIN != 0 {
                        oa_ca::F_UNCERTAIN
                    } else {
                        0
                    }),
                    ground: oa_ca::AIRBORNE,
                    alt_age_ds: oa_ca::ALT_AGE_UNKNOWN_DS,
                    bound_fpm: 0,
                    report_rate_q4: oa_ca::NO_REPORT_RATE,
                    tracker_rate_q4: 0,
                    tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
                });
            }
        }
        oa_ca::alert_log_clear(&mut self.ca_closed);
        oa_ca::event_log_clear(&mut self.ca_events);
        let out = oa_ca::ca_cycle(
            &mut self.ca_state,
            at_ns,
            &self.ca_rows,
            &mut self.ca_closed,
            &mut self.ca_events,
            &mut self.safety_states,
        );
        self.counters.ca_cycles = self.counters.ca_cycles.saturating_add(1);
        self.counters.ca_work_short = self.counters.ca_work_short.saturating_add(out.work_short);
        self.counters.ca_input_short = self.counters.ca_input_short.saturating_add(out.input_short);
        self.counters.ca_open_alerts = oa_ca::ca_open_len(&self.ca_state) as u64;
        self.run_terrain_scan(at_ns);
    }

    fn note_output_overflow(&mut self) {
        self.counters.tracker_output_overflow =
            self.counters.tracker_output_overflow.saturating_add(
                self.tracker_output
                    .overflow
                    .saturating_sub(self.noted_output_overflow),
            );
        self.noted_output_overflow = self.tracker_output.overflow;
    }

    /// A recorded slot taking a new aircraft: the latest identity row of the slot that is due at
    /// the report's time replaces the old one, with a new generation and an empty trail.
    fn reassign_slot(&mut self, report: &SyntheticReport) {
        if !self.config.recorded {
            return;
        }
        let ix = usize::from(report.aircraft_index);
        let due = self.due_identity(ix, report.virtual_time_ms);
        let (Some(due), Some(history)) = (due, self.histories.get_mut(ix)) else {
            return;
        };
        if history.identity_row as usize == due {
            return;
        }
        if let Some(row) = self.identities.get(due) {
            history.address = row.address;
            history.callsign = row.callsign;
            history.identity_row = due as u32;
            history.generation = history.generation.saturating_add(1);
            history.len = 0;
            history.flight_registered = false;
            self.exited_aircraft_mask &= !(1_u128 << ix);
        }
    }

    fn record_report(&mut self, report: SyntheticReport) -> Result<(), EngineError> {
        self.reassign_slot(&report);
        if report.flags & 2 != 0 && usize::from(report.aircraft_index) < self.cap {
            let bit = 1_u128 << report.aircraft_index;
            if self.exited_aircraft_mask & bit == 0 {
                self.counters.arrivals_completed =
                    self.counters.arrivals_completed.saturating_add(1);
                self.exited_aircraft_mask |= bit;
            }
        }
        let key = self.flight_key_of(usize::from(report.aircraft_index));
        let centre = self.centre();
        if let Some(history) = self.histories.get_mut(usize::from(report.aircraft_index)) {
            if !history.flight_registered {
                let report_ms = i64::div_euclid(self.config.epoch_unix_ns, 1_000_000)
                    .checked_add(report.virtual_time_ms)
                    .ok_or(EngineError::Time("synthetic flight timestamp overflow"))?;
                let mut op = op_new(
                    OP_SET_PLAN,
                    key,
                    centre,
                    report_ms,
                    report_ms,
                    u64::from(report.aircraft_index) + 1,
                );
                op.state = ST_ACTIVE;
                op.callsign = history.callsign;
                op.plan_id = synthetic_plan_id(report.aircraft_index);
                if matches!(flights_apply(&mut self.flights, &op), Outcome::Refused(_)) {
                    return Err(EngineError::Flight("synthetic plan initialization refused"));
                }
                history.flight_registered = true;
                let plan = self
                    .plans
                    .binary_search_by_key(&history.address, |p| p.address)
                    .ok()
                    .and_then(|n| self.plans.get(n));
                if let Some(plan) = plan {
                    for op in plan_ops(
                        plan,
                        key,
                        centre,
                        report_ms,
                        report.aircraft_index,
                        history.callsign,
                    ) {
                        if matches!(flights_apply(&mut self.flights, &op), Outcome::Refused(_)) {
                            return Err(EngineError::Flight("synthetic plan data refused"));
                        }
                    }
                }
            }
            history.gs_dkt = report.ground_speed_dkt;
            history.track_ddeg = report.track_ddeg;
            if usize::from(history.len) == HISTORY_LIMIT {
                history.lat.copy_within(1..HISTORY_LIMIT, 0);
                history.lon.copy_within(1..HISTORY_LIMIT, 0);
                history.len = (HISTORY_LIMIT - 1) as u8;
            }
            let n = usize::from(history.len);
            if let (Some(lat), Some(lon)) = (history.lat.get_mut(n), history.lon.get_mut(n)) {
                *lat = report.lat_e7;
                *lon = report.lon_e7;
                history.len = history.len.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Whether an aircraft is drawn under the position's altitude filter. Inside the limits it is. Outside them it
    /// still is when the position owns it (inside its ring and its band), when a handoff to or from the position
    /// holds it, when it is the selected aircraft, and when it is one of an open conflict alert: a position must
    /// never lose an aircraft it is responsible for, is being handed, is working or is alerted on to a filter. An
    /// aircraft with no altitude is never filtered.
    fn drawn_by_altitude(&self, key: u32, address: u32, lat: i32, lon: i32, alt_ft: i32) -> bool {
        // A demo with no sector of its own has no position to filter for.
        if self.sector_ring.is_empty() || self.altitude_filter().admits(alt_ft, NO_ALT) {
            return true;
        }
        let (floor, ceiling) = self.sector_position.band_ft();
        (alt_ft != NO_ALT
            && (floor..=ceiling).contains(&alt_ft)
            && point_in_ring(&self.sector_ring, lat, lon))
            || self.ownership.iter().any(|entry| entry.address == address)
            || interaction::selected_address(&self.interaction) == Some(address)
            || (self.ca_running()
                && oa_ca::ca_open(&self.ca_state)
                    .iter()
                    .any(|alert| alert.addr_a == key || alert.addr_b == key))
    }

    fn rebuild_targets(&mut self) -> Result<(), EngineError> {
        targets_clear(&mut self.target_set);
        self.target_views.clear();
        self.target_positions.clear();
        self.target_alts.clear();
        if self.raw_picture() {
            self.fill_raw_targets();
            return Ok(());
        }
        let at_ns = self.current_ns;
        self.counters.altitude_filtered = 0;
        for (key, _) in tracker_live_iter(&self.tracker) {
            if key
                .checked_sub(SYNTHETIC_ADDRESS_BASE)
                .filter(|&n| n < self.cap as u32)
                .is_some_and(|n| self.exited_aircraft_mask & (1_u128 << n) != 0)
            {
                continue;
            }
            let Some((row, _, _last_ns)) = tracker_predict(&self.tracker, key, at_ns) else {
                self.counters.prediction_unavailable =
                    self.counters.prediction_unavailable.saturating_add(1);
                continue;
            };
            let index = key
                .checked_sub(SYNTHETIC_ADDRESS_BASE)
                .and_then(|value| usize::try_from(value).ok())
                .filter(|value| *value < self.cap)
                .unwrap_or(self.cap);
            let Some(history) = self.histories.get(index).copied().filter(|h| h.present) else {
                self.counters.prediction_unavailable =
                    self.counters.prediction_unavailable.saturating_add(1);
                continue;
            };
            let mut trail = [(0, 0); MAX_TRAIL];
            let n = usize::from(history.len).saturating_sub(1).min(MAX_TRAIL);
            for i in 0..n {
                let source = usize::from(history.len).saturating_sub(2 + i);
                if let (Some(la), Some(lo), Some(dst)) = (
                    history.lat.get(source),
                    history.lon.get(source),
                    trail.get_mut(i),
                ) {
                    *dst = (*la, *lo);
                }
            }
            let alt_ft = if row.flags & O_HAS_ALT != 0 && row.alt_ft.is_finite() {
                // Rounded down, toward lower altitude: the cast truncates toward zero.
                let whole = row.alt_ft as i32;
                if (whole as f32) > row.alt_ft {
                    whole.saturating_sub(1)
                } else {
                    whole
                }
            } else {
                NO_ALT
            };
            if self.config.recorded
                && !self.drawn_by_altitude(key, history.address, row.lat_e7, row.lon_e7, alt_ft)
            {
                self.counters.altitude_filtered = self.counters.altitude_filtered.saturating_add(1);
                continue;
            }
            let flags = target_flags(row.flags);
            // The rate is shown only when the tracker stands behind it; otherwise it is unknown.
            // The variance against the square of the limit: the same test as the replay adapter's, with no root.
            // A negative or NaN variance is unknown, as the adapter's root of it is.
            let rate_var_ok = (0.0..=RATE_KNOWN_MAX_STD_FPS * RATE_KNOWN_MAX_STD_FPS)
                .contains(&f64::from(row.vrate_var_fps2));
            let vrate_fpm =
                if row.flags & O_HAS_ALT != 0 && row.vrate_fpm.is_finite() && rate_var_ok {
                    oa_math::clamp_f32(row.vrate_fpm, -f32::from(i16::MAX), f32::from(i16::MAX))
                        as i16
                } else {
                    NO_VRATE
                };
            let target = Target {
                lat_e7: row.lat_e7,
                lon_e7: row.lon_e7,
                alt_ft,
                addr: history.address,
                ident: NO_IDENT,
                ident_age_s: u32::MAX,
                ident_state: IDENT_UNKNOWN,
                r95_m: r95_m_of(&row.pos_cov_m2) as f32,
                trail,
                callsign: history.callsign,
                track_ddeg: history.track_ddeg,
                gs_dkt: history.gs_dkt,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                flags,
                vrate_fpm,
                trail_len: n as u8,
            };
            match targets_push(&mut self.target_set, &target) {
                Ok(()) => {}
                Err(TrafficError::Malformed { .. } | TrafficError::Full { .. }) => {
                    self.counters.targets_refused = self.counters.targets_refused.saturating_add(1);
                    continue;
                }
            }
            let gufi = self.flight_key_of(index).gufi;
            let identity = FlightIdentity {
                gufi: u128::to_be_bytes(gufi),
                aircraft_address: history.address,
                centre: self.centre(),
                plan_id: synthetic_plan_id(index as u16),
            };
            self.target_views.push(TargetView {
                address: history.address,
                generation: history.generation,
                identity_claims: 1,
                identity_present: 1,
                reserved: 0,
                identity,
            });
            self.target_positions.push((row.lat_e7, row.lon_e7));
            self.target_alts.push(alt_ft);
        }
        Ok(())
    }
}

/// Writes the canonical 24-byte F2 OAF2 header and BGRX8 pixel payload into a caller-owned buffer,
/// then returns SHA-256 over the complete packet. Native and WASM hosts use this same encoder.
pub fn encode_frame_packet(frame: &FrameView<'_>, out: &mut [u8]) -> Result<[u8; 32], EngineError> {
    if frame.width != DEMO_FRAME_WIDTH
        || frame.height != DEMO_FRAME_HEIGHT
        || frame.stride != DEMO_FRAME_STRIDE
        || frame.pixels.len() != frame.stride as usize * frame.height as usize
    {
        return Err(EngineError::Render(RenderError::BadFrame(
            "F2 frame geometry mismatch",
        )));
    }
    let total = FRAME_PACKET_HEADER_LEN
        .checked_add(frame.pixels.len())
        .ok_or(EngineError::Render(RenderError::BadFrame(
            "F2 packet length overflow",
        )))?;
    if out.len() != total {
        return Err(EngineError::Render(RenderError::BadFrame(
            "F2 packet output has wrong length",
        )));
    }
    let header = out
        .get_mut(..FRAME_PACKET_HEADER_LEN)
        .ok_or(EngineError::Render(RenderError::BadFrame(
            "short F2 packet header",
        )))?;
    header
        .get_mut(..4)
        .ok_or(EngineError::Render(RenderError::BadFrame("short F2 magic")))?
        .copy_from_slice(b"OAF2");
    header
        .get_mut(4..6)
        .ok_or(EngineError::Render(RenderError::BadFrame(
            "short F2 version",
        )))?
        .copy_from_slice(&u16::to_le_bytes(1));
    header
        .get_mut(6..8)
        .ok_or(EngineError::Render(RenderError::BadFrame(
            "short F2 format",
        )))?
        .copy_from_slice(&u16::to_le_bytes(FRAME_PACKET_FORMAT_BGRX8_LE));
    header
        .get_mut(8..12)
        .ok_or(EngineError::Render(RenderError::BadFrame("short F2 width")))?
        .copy_from_slice(&u32::to_le_bytes(frame.width));
    header
        .get_mut(12..16)
        .ok_or(EngineError::Render(RenderError::BadFrame(
            "short F2 height",
        )))?
        .copy_from_slice(&u32::to_le_bytes(frame.height));
    header
        .get_mut(16..20)
        .ok_or(EngineError::Render(RenderError::BadFrame(
            "short F2 stride",
        )))?
        .copy_from_slice(&u32::to_le_bytes(frame.stride));
    let payload_len = u32::try_from(frame.pixels.len())
        .map_err(|_| EngineError::Render(RenderError::BadFrame("F2 pixels exceed u32 length")))?;
    header
        .get_mut(20..24)
        .ok_or(EngineError::Render(RenderError::BadFrame(
            "short F2 payload length",
        )))?
        .copy_from_slice(&u32::to_le_bytes(payload_len));
    out.get_mut(FRAME_PACKET_HEADER_LEN..)
        .ok_or(EngineError::Render(RenderError::BadFrame(
            "short F2 pixel payload",
        )))?
        .copy_from_slice(frame.pixels);
    Ok(oa_sha256::core::sha256::sha256(out))
}

/// The display target's `T_*` bits for a tracker row's `O_*` flags: every tracker doubt has a bit of
/// its own on the target (S3). A further doubt bit joins as one more pair.
fn target_flags(o: u16) -> u16 {
    let mut flags = 0;
    for (from, to) in [
        (O_COAST, T_COAST),
        (O_UNCERTAIN, T_UNCERTAIN),
        (O_MOVE_UNCONFIRMED, T_MOVE_UNCONFIRMED),
        (O_IDENTITY_UNCONFIRMED, T_IDENTITY_UNCONFIRMED),
        (O_CODE_CONFLICT, T_TWO_AIRCRAFT),
        (O_RADARS_SPLIT, T_TWO_AIRCRAFT),
        (O_LOW_QUALITY, T_LOW_QUALITY),
    ] {
        if o & from != 0 {
            flags |= to;
        }
    }
    flags
}

/// The highest altitude a simulated aircraft is cleared to: the top of the demo's flight levels.
const PILOT_CEILING_FT: i32 = 45_000;

/// Why terrain warning is off. The USGS 3DEP tiles of the sector are public, but they are not on the host that
/// builds the page, so none is baked into it (`docs/design/WEB_DEMO.md`, Position desk and nets).
const TERRAIN_OFF: &str = "TERRAIN WARNING OFF - USGS 3DEP NOT IN THIS BUILD";
/// Why route conformance is off.
const ROUTE_OFF: &str = "ROUTE CONFORMANCE OFF - NO PUBLIC FLIGHT PLANS";
/// Why the approach and area nets other than the final monitor are off.
const AREA_OFF: &str = "AREA NETS OFF - NO AIRSPACE DATA";

/// Why the parallel-final monitor is off: the finals of KDEN, which is in the sector's ring, end below the
/// floor of the traffic, so no aircraft of the cut is on one (measured over the recorded hour).
fn final_monitor_off(floor_ft: i32) -> String {
    alloc::format!("FINAL MONITOR OFF - KDEN FINALS BELOW THE {floor_ft} FT FLOOR")
}

/// A callsign as text: the bytes up to the first padding.
/// What an entry of the recorded demo asks for.
enum What {
    /// `SELECT` with a flight identifier.
    Select,
    /// `SELECT` with a hexadecimal address, the form the input log and the scenarios keep.
    SelectAddress(u32),
    /// A flight identifier alone.
    Bare,
    Clearance(Clearance),
    /// `QS` and a word: free text on the fourth line (OA-UI-036).
    FreeText(String),
    /// `QS CLEAR`: the text off the fourth line.
    FreeTextClear,
    /// `REPORTED` and hundreds of feet: a pilot-reported altitude for an aircraft with no Mode C (OA-UI-037).
    ReportedAltitude(u32),
    Offer(DemoUnit),
    Accept(Option<DemoUnit>),
}

/// An entry read: what it asks and the flight identifier it names, if it names one.
struct Entry<'a> {
    what: What,
    flid: Option<&'a str>,
}

impl<'a> Entry<'a> {
    const fn new(what: What, flid: Option<&'a str>) -> Self {
        Self { what, flid }
    }
}

/// The neighbour a word names.
fn unit_of(word: &str) -> Option<DemoUnit> {
    [
        DemoUnit::West,
        DemoUnit::East,
        DemoUnit::North,
        DemoUnit::South,
    ]
    .into_iter()
    .find(|unit| unit.name() == word)
}

/// A word that may be a flight identifier: a callsign or a computer ID, letters and digits.
fn is_flid(word: &str) -> bool {
    (1..=8).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `SELECT` with a hexadecimal address.
fn hex_select(word: &str) -> Result<What, String> {
    oa_display::core::console::parse_address(word, "SELECT").map(What::SelectAddress)
}

fn callsign_text(callsign: &[u8; 8]) -> String {
    callsign
        .iter()
        .take_while(|b| **b != 0 && **b != b' ')
        .map(|b| char::from(*b))
        .collect()
}

fn synthetic_address(index: u16) -> u32 {
    SYNTHETIC_ADDRESS_BASE.saturating_add(u32::from(index))
}

fn synthetic_callsign(index: u16) -> [u8; 8] {
    let mut out = [0; 8];
    let number = index.saturating_add(1);
    let digits = [
        b'0' + ((number / 1000) % 10) as u8,
        b'0' + ((number / 100) % 10) as u8,
        b'0' + ((number / 10) % 10) as u8,
        b'0' + (number % 10) as u8,
    ];
    out[..3].copy_from_slice(b"SYN");
    out[3..7].copy_from_slice(&digits);
    out
}

fn synthetic_plan_id(index: u16) -> [u8; 12] {
    let mut out = *b"SCN000000000";
    let digits = synthetic_callsign(index);
    out[3..7].copy_from_slice(&digits[3..7]);
    out
}

/// Explicit synthetic preview adaptation; these values are not ERAM/STARS facility settings.
/// The conflict alert setting is drawn on the screen in whole nautical miles, feet and seconds, so it must be
/// whole and inside the range the line can say and `oa-ca` takes (up to 100 km laterally, at least 200 ft).
fn check_ca_setting(config: &DemoEngineConfig) -> Result<(), EngineError> {
    let nm = config.ca_h_m / 1852.0;
    let whole_nm = (1.0..=53.0).contains(&nm) && nm == f64::from(nm as u32);
    let whole_ft = (200.0..=50_000.0).contains(&config.ca_v_ft)
        && config.ca_v_ft == f64::from(config.ca_v_ft as u32);
    let whole_s = config.ca_look_ahead_ns >= 1_000_000_000
        && config.ca_look_ahead_ns <= 240_000_000_000
        && config.ca_look_ahead_ns % 1_000_000_000 == 0;
    if whole_nm && whole_ft && whole_s {
        Ok(())
    } else {
        Err(EngineError::Config(
            "conflict alert setting must be whole NM (1 to 53), whole feet (200 to 50000) and whole seconds (1 to 240)",
        ))
    }
}

/// An airline callsign: three to six letters, one to four digits, up to two letters; the pattern of the
/// demo's cut rule, which the screen states.
fn airline_callsign(callsign: &[u8; 8]) -> bool {
    let len = callsign.iter().position(|b| *b == 0).unwrap_or(8);
    let (name, tail) = callsign.split_at(len);
    if tail.iter().any(|b| *b != 0) {
        return false;
    }
    let letters = name.iter().take_while(|b| b.is_ascii_uppercase()).count();
    let rest = name.get(letters..).unwrap_or(&[]);
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    let suffix = rest.get(digits..).unwrap_or(&[]);
    (3..=6).contains(&letters)
        && (1..=4).contains(&digits)
        && suffix.len() <= 2
        && suffix.iter().all(u8::is_ascii_uppercase)
}

/// What a recorded demo must hold for its screen to tell the truth and its tables to stay in bounds:
/// every report at or above the stated floor, every callsign an airline callsign, every report after the
/// first identity of its slot, a slot's next aircraft no sooner than the tracker's drop time after the last
/// report of the one before, and no address live in two slots at once.
fn check_recorded(
    config: &DemoEngineConfig,
    cap: usize,
    identities: &[SlotIdentity],
    reports: &[SyntheticReport],
) -> Result<(), EngineError> {
    // The flight table holds four flights per slot; that bound is also the 512-generation bound of the
    // flight key, which steps by the slot count for each new aircraft of a slot.
    if identities.len() > cap * 4 {
        return Err(EngineError::Scenario(
            "identity table exceeds four aircraft per slot",
        ));
    }
    if identities
        .iter()
        .any(|row| !airline_callsign(&row.callsign))
    {
        return Err(EngineError::Scenario(
            "identity callsign is not an airline callsign",
        ));
    }
    if reports.iter().any(|r| r.altitude_ft < config.floor_ft) {
        return Err(EngineError::Scenario(
            "a report is below the stated altitude floor",
        ));
    }
    let mut by_slot: Vec<Vec<usize>> = vec![Vec::new(); cap];
    for (n, row) in identities.iter().enumerate() {
        if let Some(list) = by_slot.get_mut(usize::from(row.index)) {
            list.push(n);
        }
    }
    let mut first = vec![i64::MAX; identities.len()];
    let mut last = vec![i64::MIN; identities.len()];
    for report in reports {
        let list = by_slot.get(usize::from(report.aircraft_index));
        let due = list.and_then(|list| {
            list.iter().copied().rfind(|n| {
                identities
                    .get(*n)
                    .is_some_and(|r| r.from_ms <= report.virtual_time_ms)
            })
        });
        let Some(due) = due else {
            return Err(EngineError::Scenario(
                "a report precedes the first identity of its slot",
            ));
        };
        if let (Some(a), Some(b)) = (first.get_mut(due), last.get_mut(due)) {
            *a = (*a).min(report.virtual_time_ms);
            *b = (*b).max(report.virtual_time_ms);
        }
    }
    let drop_ms = config.tracker.drop_after_ns / 1_000_000;
    for list in &by_slot {
        let used: Vec<usize> = list
            .iter()
            .copied()
            .filter(|n| last.get(*n).is_some_and(|l| *l != i64::MIN))
            .collect();
        for pair in used.windows(2) {
            let gap = pair
                .get(1)
                .and_then(|b| first.get(*b))
                .zip(pair.first().and_then(|a| last.get(*a)))
                .map(|(next_first, prev_last)| next_first - prev_last);
            if gap.is_none_or(|g| g < drop_ms) {
                return Err(EngineError::Scenario(
                    "a slot is reused sooner than the tracker drop time",
                ));
            }
        }
    }
    for (i, a) in identities.iter().enumerate() {
        for (j, b) in identities.iter().enumerate().skip(i + 1) {
            let (Some(fa), Some(la), Some(fb), Some(lb)) =
                (first.get(i), last.get(i), first.get(j), last.get(j))
            else {
                continue;
            };
            if a.address == b.address && *la != i64::MIN && *lb != i64::MIN && fa <= lb && fb <= la
            {
                return Err(EngineError::Scenario(
                    "an address is live in two slots at once",
                ));
            }
        }
    }
    Ok(())
}

fn demo_ca_config(config: &DemoEngineConfig, cap: usize) -> oa_ca::CaConfig {
    let volume = oa_ca::Volume {
        area: oa_ca::Area::Box {
            lat_min_e7: -900_000_000,
            lat_max_e7: 900_000_000,
            lon_min_e7: -1_800_000_000,
            lon_max_e7: 1_800_000_000,
        },
        alt_lo_ft: -2_000,
        alt_hi_ft: 100_000,
        h_m: config.ca_h_m,
        v_ft: config.ca_v_ft,
    };
    let pairs = cap * (cap - 1) / 2;
    oa_ca::CaConfig {
        max_tracks: cap,
        max_open: pairs,
        max_candidates: pairs,
        look_ahead_ns: config.ca_look_ahead_ns,
        hysteresis_ns: 5_000_000_000,
        vrate_bound_fpm: oa_ca::DEFAULT_VRATE_BOUND_FPM,
        work_budget: 1_000_000,
        eval_budget: pairs,
        max_speed_mps: 700.0,
        r95_cap_m: oa_ca::R95_CAP_M,
        grid_band_m: 20_000.0,
        default_volume: volume,
        volumes: [volume; oa_ca::MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
    }
}

/// A count as decimal text.
fn count_text(n: usize) -> String {
    let mut b = oa_display::core::text::text_new();
    oa_display::core::text::text_push_dec(&mut b, n as u64, 1);
    String::from(oa_display::core::text::text_str(&b))
}

/// What one open conflict alert is on the scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaPair {
    /// Both aircraft are on the scope, each with the `CA` tag on its block.
    Drawn,
    /// An aircraft is located but off the scope.
    OffScreen,
    /// An aircraft has no position on the scope.
    NoPosition,
}

/// The radar separation that needs no eligibility, metres. The demo judges under it with no check of the reports, and
/// says so where its conflict alert setting stands.
const FIVE_NM_M: f64 = 5.0 * 1852.0;

/// The status rows of the ORD preview: the conflict alert status and the notes of what the preview does not have.
/// The recorded demo draws its own (`draw_recorded_status`).
fn draw_demo_safety_status(
    list: &mut DisplayList,
    states: &StateTable,
    inhibits: &InhibitTable,
    now_ns: i64,
    (alerts, ca_cycles, ca_h_m): (u64, u64, f64),
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    use oa_display::core::palette;
    // Before the first scan the net has not reported, and that is a start, not a fault.
    let starting = ca_cycles == 0
        && matches!(
            oa_safety::net::net_status(
                states,
                inhibits,
                oa_safety::net::NetId::ConflictAlert,
                now_ns
            )
            .state,
            oa_safety::net::NetState::Unavailable {
                reason: oa_safety::net::Reason::NeverReported
            }
        );
    if starting {
        oa_display::core::safety::build_ca_starting_with(
            list,
            (8 * 16, 50 * 16),
            ALIGN_LEFT,
            sizes,
        )?;
    } else {
        oa_display::core::safety::build_ca_status_with(
            list,
            states,
            inhibits,
            now_ns,
            alerts,
            oa_display::core::safety::CaStatusPlace {
                at: (8 * 16, 50 * 16),
                align: ALIGN_LEFT,
            },
            sizes,
        )?;
    }
    let lines = [
        "MSAW NOT CONFIGURED IN THIS PREVIEW",
        "APPROACH-PATH MONITORING NOT IN THIS PREVIEW",
        "AREA PROXIMITY NOT IN THIS PREVIEW",
    ];
    let mut unchecked = oa_display::core::text::text_new();
    if ca_h_m < FIVE_NM_M {
        oa_display::core::text::text_push_str(&mut unchecked, "CA AT ");
        oa_display::core::text::text_push_dec(&mut unchecked, (ca_h_m / 1852.0) as u64, 1);
        oa_display::core::text::text_push_str(&mut unchecked, " NM, NO ELIGIBILITY CHECK");
    }
    let unchecked = oa_display::core::text::text_str(&unchecked);
    let notes = lines
        .into_iter()
        .chain((!unchecked.is_empty()).then_some(unchecked));
    for (n, text) in notes.enumerate() {
        push_text(
            list,
            (8 * 16, (68 + n as i32 * 14) * 16),
            sizes.status_area,
            ALIGN_LEFT,
            palette::DIM_TEXT,
            15,
            text,
        )?;
    }
    Ok(())
}

// Fixed scratch geometry uses sixteenths of canvas pixels; the font owns pixel bounds.
type LabelBounds = oa_display::core::font::TextBounds;
const EMPTY_LABEL: LabelBounds = LabelBounds {
    x0: 0,
    y0: 0,
    x1: 0,
    y1: 0,
};
const MAX_MAP_LABELS: usize = 256;

fn overlap_area(a: LabelBounds, b: LabelBounds) -> i64 {
    i64::from((a.x1.min(b.x1) - a.x0.max(b.x0)).max(0))
        * i64::from((a.y1.min(b.y1) - a.y0.max(b.y0)).max(0))
}

fn text_at(list: &DisplayList, n: usize) -> &str {
    list.texts
        .start
        .get(n)
        .zip(list.texts.len.get(n))
        .and_then(|(&start, &len)| list.text.get(start as usize..start as usize + len as usize))
        .unwrap_or("")
}

fn text_bounds(list: &DisplayList, start: usize, end: usize) -> LabelBounds {
    let size = list.texts.size.get(start).copied().unwrap_or(1);
    let chars = (start..end)
        .map(|n| text_at(list, n).chars().count())
        .max()
        .unwrap_or(0);
    oa_display::core::font::text_block_bounds_px(
        (
            list.texts.x.get(start).copied().unwrap_or(0),
            list.texts.y.get(start).copied().unwrap_or(0),
        ),
        size,
        list.texts.align.get(start).copied().unwrap_or(ALIGN_LEFT),
        chars,
        (end - start) as u32,
        if end - start > 1 {
            oa_display::core::traffic::block_pitch(size) as u32
        } else {
            u32::from(size) + 2
        },
    )
}

/// The box of a data block as the controller sees it: its rows, and the alert tag above them when it has one.
fn block_bounds(list: &DisplayList, start: usize, end: usize, tag: Option<usize>) -> LabelBounds {
    let rows = text_bounds(list, start, end);
    let Some(t) = tag else { return rows };
    let tag_box = text_bounds(list, t, t + 1);
    LabelBounds {
        x0: rows.x0.min(tag_box.x0),
        y0: rows.y0.min(tag_box.y0),
        x1: rows.x1.max(tag_box.x1),
        y1: rows.y1.max(tag_box.y1),
    }
}

fn target_bounds(center: (i32, i32)) -> LabelBounds {
    LabelBounds {
        x0: center.0 / 16 - 9,
        y0: center.1 / 16 - 9,
        x1: center.0 / 16 + 10,
        y1: center.1 / 16 + 10,
    }
}

/// A leader line, 1/16 pixel.
type Leader = ((i32, i32), (i32, i32));

/// What a block is placed among.
struct LabelScene<'a> {
    /// The blocks placed so far, and the leader lines drawn to them.
    placed: &'a [LabelBounds],
    leaders: &'a [Leader],
    /// The symbol centres, 1/16 pixel.
    targets: &'a [(i32, i32)],
    /// The map names, which yield to a block when they must.
    fixes: &'a [LabelBounds],
}

impl<'a> LabelScene<'a> {
    fn new(
        placed: &'a [LabelBounds],
        leaders: &'a [Leader],
        targets: &'a [(i32, i32)],
        fixes: &'a [LabelBounds],
    ) -> Self {
        Self {
            placed,
            leaders,
            targets,
            fixes,
        }
    }
}

/// How much a candidate place has to clear, from everything down to the old rule.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clear {
    /// No leader line crosses another block or another leader line.
    All,
    /// No leader line crosses another block.
    Blocks,
    /// Only the blocks and symbols themselves.
    Boxes,
}

/// Whether `candidate`, a block about the symbol at `center`, lies wholly in `view`, touches no
/// other block or symbol, and clears what `level` asks of its leader line.
fn label_place_clear(
    candidate: LabelBounds,
    center: (i32, i32),
    view: LabelBounds,
    scene: &LabelScene<'_>,
    level: Clear,
) -> bool {
    if overlap_area(candidate, candidate) != overlap_area(candidate, view)
        || scene.placed.iter().any(|&b| overlap_area(candidate, b) > 0)
        || scene
            .targets
            .iter()
            .any(|&at| overlap_area(candidate, target_bounds(at)) > 0)
    {
        return false;
    }
    if level == Clear::Boxes {
        return true;
    }
    let line = block_places::leader_line(center, bounds_array(candidate));
    !scene
        .placed
        .iter()
        .any(|&b| block_places::segment_crosses_box(line, bounds_array(b)))
        && !scene
            .leaders
            .iter()
            .any(|&l| block_places::segment_crosses_box(l, bounds_array(candidate)))
        && (level == Clear::Blocks
            || !scene
                .leaders
                .iter()
                .any(|&l| block_places::segments_cross(line, l)))
}

fn bounds_array(b: LabelBounds) -> [i32; 4] {
    [b.x0, b.y0, b.x1, b.y1]
}

/// The place of a block about `center` (1/16 pixel), as `ring * 8 + direction` with the box. The
/// standard place (east, 30 px out) when it is clear; otherwise the nearest clear one, ring by
/// ring, within a ring in [`block_places::DIRECTIONS`] order, which is the standard direction first. A place within the leader cap
/// whose leader line crosses nothing is looked for first, then one whose line crosses only other
/// lines, then any clear one; map names count only within a ring, where a place that covers none is
/// taken before one that does. A block with no clear place takes the cheapest of all of them.
fn choose_label_bounds(
    center: (i32, i32),
    (width, height): (i32, i32),
    scene: &LabelScene<'_>,
    projection: &Projection,
) -> (LabelBounds, usize) {
    let (x, y) = (center.0 / 16, center.1 / 16);
    let view = LabelBounds {
        x0: 2,
        y0: projection.top_inset as i32 + 2,
        x1: projection.width as i32 - 2,
        y1: projection.height as i32 - 2,
    };
    let at = |direction: usize, distance: i32| {
        let (dx, dy) = block_places::DIRECTIONS
            .get(direction)
            .copied()
            .unwrap_or((1, 0));
        let [x0, y0, x1, y1] = block_places::place_box((x, y), (dx, dy), distance, (width, height));
        LabelBounds { x0, y0, x1, y1 }
    };
    for level in [Clear::All, Clear::Blocks, Clear::Boxes] {
        for (ring, distance) in block_places::RINGS_PX.into_iter().enumerate() {
            let order = block_places::ring_order(ring, None);
            for names_clear in [true, false] {
                for direction in order {
                    let reach = block_places::DIRECTIONS
                        .get(direction)
                        .is_some_and(|&d| block_places::place_in_reach(d, distance));
                    let candidate = at(direction, distance);
                    if reach
                        && label_place_clear(candidate, center, view, scene, level)
                        && (!names_clear
                            || scene.fixes.iter().all(|&b| overlap_area(candidate, b) == 0))
                    {
                        return (candidate, ring * 8 + direction);
                    }
                }
            }
        }
    }
    // Nothing is clear: the place that costs least, the view weighted most, the first of equals.
    let mut best = (EMPTY_LABEL, 0);
    let mut best_cost = i64::MAX;
    for (ring, distance) in block_places::RINGS_PX.into_iter().enumerate() {
        for direction in 0..8 {
            let candidate = at(direction, distance);
            let outside = i64::from(width) * i64::from(height) - overlap_area(candidate, view);
            let cost = outside * 1000
                + scene
                    .placed
                    .iter()
                    .map(|&b| overlap_area(candidate, b))
                    .sum::<i64>()
                + scene
                    .targets
                    .iter()
                    .map(|&t| overlap_area(candidate, target_bounds(t)))
                    .sum::<i64>()
                + scene
                    .fixes
                    .iter()
                    .map(|&b| overlap_area(candidate, b))
                    .sum::<i64>();
            if cost < best_cost {
                best_cost = cost;
                best = (candidate, ring * 8 + direction);
            }
        }
    }
    best
}

fn declutter_labels(
    list: &mut DisplayList,
    projection: &Projection,
    positions: &[(i32, i32)],
    callsigns: &[[u8; 8]],
    ord: bool,
    block_px: u8,
    drawn: &mut Vec<(usize, LabelBounds)>,
) -> Result<(usize, usize, usize, usize), DisplayError> {
    // A block hangs 14 px right of its symbol and half its nominal height (30 px at size 10) above it, its rows a pitch
    // apart; the height and the pitch grow with the text.
    let (above, pitch) = (
        30 * i32::from(block_px) / i32::from(oa_display::core::traffic::BLOCK_SIZE),
        oa_display::core::traffic::block_pitch(block_px),
    );
    // The block of the ERAM look has a fourth row, the destination; the preview's has three.
    let max_rows = if ord { 3 } else { 4 };
    let mut origin = [0usize; ENGINE_CAPACITY];
    let mut targets = [(0, 0); ENGINE_CAPACITY];
    let mut keys = [[0u8; 8]; ENGINE_CAPACITY];
    let mut near_airport = [false; ENGINE_CAPACITY];
    let mut count = 0;
    for (source, &(lat, lon)) in positions.iter().enumerate() {
        if oa_display::core::traffic::on_map(projection, lat, lon) {
            if let (Some(at), Some(slot), Some(key), Some(near)) = (
                project(projection, lat, lon),
                targets.get_mut(count),
                keys.get_mut(count),
                near_airport.get_mut(count),
            ) {
                if let Some(o) = origin.get_mut(count) {
                    *o = source;
                }
                *slot = at;
                *key = callsigns.get(source).copied().unwrap_or([0; 8]);
                *near = ord && ord_distance_m(lat, lon).is_some_and(|d| d <= 5.0 * 1852.0);
                count += 1;
            }
        }
    }
    let targets = targets.get(..count).unwrap_or(&[]);
    let mut starts = [0usize; ENGINE_CAPACITY];
    let mut ends = [0usize; ENGINE_CAPACITY];
    let mut order = [0usize; ENGINE_CAPACITY];
    // The row of a block's alert tag, when it has one.
    let mut tag_rows = [None::<usize>; ENGINE_CAPACITY];
    let mut cursor = 0;
    let mut block_count = 0;
    for (source, &center) in targets.iter().enumerate() {
        let old_x = center.0 + 14 * 16;
        let old_y = center.1 - above * 16;
        let Some(start) = (cursor..list.texts.x.len()).find(|&n| {
            list.texts.layer.get(n) == Some(&10)
                && list.texts.x.get(n) == Some(&old_x)
                && list.texts.y.get(n) == Some(&old_y)
        }) else {
            continue;
        };
        let mut end = start;
        while end < start + max_rows
            && list.texts.layer.get(end) == Some(&10)
            && list.texts.x.get(end) == Some(&old_x)
            && list
                .texts
                .y
                .get(end)
                .is_some_and(|&y| y == old_y + (end - start) as i32 * pitch * 16)
        {
            end += 1;
        }
        let floor = cursor;
        cursor = end;
        // An alert tag row above the block moves with it, and takes no room in the placement, so a
        // tag changes no other block's place.
        if start > floor
            && list.texts.layer.get(start - 1) == Some(&10)
            && list.texts.x.get(start - 1) == Some(&old_x)
            && oa_display::core::traffic::is_alert_tag_line(text_at(list, start - 1))
        {
            if let Some(slot) = tag_rows.get_mut(source) {
                *slot = Some(start - 1);
            }
        }
        if let (Some(a), Some(b), Some(o)) = (
            starts.get_mut(source),
            ends.get_mut(source),
            order.get_mut(block_count),
        ) {
            *a = start;
            *b = end;
            *o = source;
            block_count += 1;
        }
    }
    if let Some(o) = order.get_mut(..block_count) {
        o.sort_unstable_by_key(|&i| (keys.get(i).copied().unwrap_or([0; 8]), i));
    }
    let mut fixes = [EMPTY_LABEL; MAX_MAP_LABELS];
    let mut fix_rows = [0usize; MAX_MAP_LABELS];
    let mut fix_count = 0;
    for n in 0..list.texts.x.len() {
        if matches!(list.texts.layer.get(n), Some(4 | 6)) && !text_at(list, n).is_empty() {
            let b = text_bounds(list, n, n + 1);
            if b.x1 > 0
                && b.y1 > projection.top_inset as i32
                && b.x0 < projection.width as i32
                && b.y0 < projection.height as i32
            {
                if let (Some(slot), Some(row)) =
                    (fixes.get_mut(fix_count), fix_rows.get_mut(fix_count))
                {
                    *slot = b;
                    *row = n;
                    fix_count += 1;
                }
            }
        }
    }
    let mut placed = [EMPTY_LABEL; ENGINE_CAPACITY];
    let mut placed_near = [false; ENGINE_CAPACITY];
    let mut placed_count = 0;
    let mut leaders = [((0, 0), (0, 0)); ENGINE_CAPACITY];
    let mut leader_count = 0;
    for &source in order.get(..block_count).unwrap_or(&[]) {
        let Some(&center) = targets.get(source) else {
            continue;
        };
        let start = starts.get(source).copied().unwrap_or(0);
        let end = ends.get(source).copied().unwrap_or(0);
        // The alert tag above the rows is part of what the controller reads, so it is placed with them: a tag that
        // took no room was drawn over the next block.
        let tag = tag_rows.get(source).copied().flatten();
        let old = block_bounds(list, start, end, tag);
        let size = (old.x1 - old.x0, old.y1 - old.y0);
        let (mut bounds, _) = choose_label_bounds(
            center,
            size,
            &LabelScene::new(
                placed.get(..placed_count).unwrap_or(&[]),
                leaders.get(..leader_count).unwrap_or(&[]),
                targets,
                fixes.get(..fix_count).unwrap_or(&[]),
            ),
            projection,
        );
        // Mandatory traffic wins over optional map names. A block with no clear place is
        // placed where it costs least; if that is on traffic, let only the names covering a
        // clear candidate yield, then place it again against the remaining obstacles.
        let traffic_collision = placed
            .get(..placed_count)
            .unwrap_or(&[])
            .iter()
            .any(|&p| overlap_area(bounds, p) > 0)
            || targets
                .iter()
                .any(|&t| overlap_area(bounds, target_bounds(t)) > 0);
        if traffic_collision {
            let (clear, _) = choose_label_bounds(
                center,
                size,
                &LabelScene::new(
                    placed.get(..placed_count).unwrap_or(&[]),
                    leaders.get(..leader_count).unwrap_or(&[]),
                    targets,
                    &[],
                ),
                projection,
            );
            for fix in fixes.get_mut(..fix_count).unwrap_or(&mut []) {
                if overlap_area(clear, *fix) > 0 {
                    *fix = EMPTY_LABEL;
                }
            }
            (bounds, _) = choose_label_bounds(
                center,
                size,
                &LabelScene::new(
                    placed.get(..placed_count).unwrap_or(&[]),
                    leaders.get(..leader_count).unwrap_or(&[]),
                    targets,
                    fixes.get(..fix_count).unwrap_or(&[]),
                ),
                projection,
            );
        }
        for n in tag.into_iter().chain(start..end) {
            if let Some(x) = list.texts.x.get_mut(n) {
                *x += (bounds.x0 - old.x0) * 16;
            }
            if let Some(y) = list.texts.y.get_mut(n) {
                *y += (bounds.y0 - old.y0) * 16;
            }
        }
        // Where a click on the block lands, and the room it takes: its rows and the alert tag above them.
        let hit = block_bounds(list, start, end, tag);
        drawn.push((origin.get(source).copied().unwrap_or(0), hit));
        if let (Some(slot), Some(near)) = (
            placed.get_mut(placed_count),
            placed_near.get_mut(placed_count),
        ) {
            *slot = hit;
            *near = near_airport.get(source).copied().unwrap_or(false);
            placed_count += 1;
        }
        let line = block_places::leader_line(center, bounds_array(bounds));
        if line.0 != line.1 {
            if let Some(slot) = leaders.get_mut(leader_count) {
                *slot = line;
                leader_count += 1;
            }
            push_line(list, line.0, line.1, oa_display::core::palette::DIM_TEXT, 8)?;
        }
    }
    // Fix names yield to aircraft blocks and symbols; KORD precedes active IAF/FAF, then other names.
    if let Some(rows) = fix_rows.get_mut(..fix_count) {
        rows.sort_unstable_by_key(|&n| {
            let name = text_at(list, n);
            (
                if name == "KORD" {
                    0
                } else if matches!(name, "JLOWW" | "SEIKA" | "WILLT") {
                    1
                } else {
                    2
                },
                n,
            )
        });
    }
    let mut kept = [EMPTY_LABEL; MAX_MAP_LABELS];
    let mut kept_count = 0;
    for &n in fix_rows.get(..fix_count).unwrap_or(&[]) {
        let b = text_bounds(list, n, n + 1);
        let collision = placed
            .get(..placed_count)
            .unwrap_or(&[])
            .iter()
            .any(|&p| overlap_area(b, p) > 0)
            || targets
                .iter()
                .any(|&t| overlap_area(b, target_bounds(t)) > 0)
            || kept
                .get(..kept_count)
                .unwrap_or(&[])
                .iter()
                .any(|&p| overlap_area(b, p) > 0);
        if collision {
            if let Some(len) = list.texts.len.get_mut(n) {
                *len = 0;
            }
        } else if let Some(slot) = kept.get_mut(kept_count) {
            *slot = b;
            kept_count += 1;
        }
    }
    let mut overlaps = 0;
    let mut outside = 0;
    let mut inside = 0;
    for a in 0..placed_count {
        for b in a + 1..placed_count {
            if placed
                .get(a)
                .zip(placed.get(b))
                .is_some_and(|(&a, &b)| overlap_area(a, b) > 0)
            {
                overlaps += 1;
                if placed_near.get(a) == Some(&true) && placed_near.get(b) == Some(&true) {
                    inside += 1;
                } else {
                    outside += 1;
                }
            }
        }
    }
    Ok((placed_count, overlaps, outside, inside))
}

fn ord_distance_m(lat: i32, lon: i32) -> Option<f64> {
    let origin = oa_geo::LatLon::new(
        f64::from(ord_map::KORD.0) * 1e-7,
        f64::from(ord_map::KORD.1) * 1e-7,
    )
    .ok()?;
    let point = oa_geo::LatLon::new(f64::from(lat) * 1e-7, f64::from(lon) * 1e-7).ok()?;
    oa_geo::wgs84()
        .inverse(origin, point)
        .ok()
        .map(|r| r.distance_m)
}

fn show_fix_name(lat: i32, lon: i32, name: &str) -> bool {
    // The selected public I27L/I28C/I28R final routes mark these fixes with the CIFP
    // description F (column43). No IAF transition is active in these selected final chains.
    matches!(name, "JLOWW" | "SEIKA" | "WILLT")
        || ord_distance_m(lat, lon).is_some_and(|distance| distance >= 12.0 * 1852.0)
}

/// The centre and range, whole nautical miles, that hold `ring` (1e-7 degree) in the map area of the demo frame with a
/// margin of 6 percent on each side. The projection scales both axes alike, so the ring's extent in pixels is
/// measured once at a probe range and the range is what makes the larger of its two extents fit. With no ring, or one
/// that cannot be projected, `fallback` and the default range.
fn fit_ring(ring: &[(i32, i32)], lat: i32, lon: i32) -> ((i32, i32), u16) {
    fit_ring_below(ring, lat, lon, DEMO_HEADER_PX)
}

/// [`fit_ring`] for a map that starts `top_px` pixels down the frame: under the header and, when it is drawn, the toolbar.
fn fit_ring_below(ring: &[(i32, i32)], lat: i32, lon: i32, top_px: u32) -> ((i32, i32), u16) {
    let fallback = ((lat, lon), DEMO_RANGE_NM);
    if ring.is_empty() {
        return fallback;
    }
    let (mut la0, mut la1, mut lo0, mut lo1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for &(la, lo) in ring {
        la0 = la0.min(la);
        la1 = la1.max(la);
        lo0 = lo0.min(lo);
        lo1 = lo1.max(lo);
    }
    let centre = (
        ((i64::from(la0) + i64::from(la1)) / 2) as i32,
        ((i64::from(lo0) + i64::from(lo1)) / 2) as i32,
    );
    const PROBE_NM: f64 = 100.0;
    let Ok(probe) = demo_projection(true, centre.0, centre.1, PROBE_NM, top_px) else {
        return fallback;
    };
    let (cx, cy) = (probe.cx16, probe.cy16);
    let (mut hx, mut hy) = (0.0_f64, 0.0_f64);
    for &(la, lo) in ring {
        let Some((x, y)) = project(&probe, la, lo) else {
            return fallback;
        };
        hx = oa_math::max_f64(hx, (f64::from(x) - cx).abs());
        hy = oa_math::max_f64(hy, (f64::from(y) - cy).abs());
    }
    // Half the map area, 1/16 pixel, along each axis; the range is 100 NM for half the shorter one.
    let half_w = f64::from(SCOPE_FRAME_PX) * 8.0;
    let half_h = f64::from(DEMO_CONSOLE_TOP_PX.saturating_sub(top_px)) * 8.0;
    let need = oa_math::max_f64(hx / half_w, hy / half_h) / FIT_FILL;
    let exact = PROBE_NM * need;
    if !exact.is_finite() {
        return fallback;
    }
    // Rounded up to a whole nautical mile: the cast truncates, so one is added unless it was exact.
    let whole = oa_math::clamp_f64(exact, 0.0, 250.0) as u16;
    let range = if f64::from(whole) < exact {
        whole.saturating_add(1)
    } else {
        whole
    };
    (centre, range.clamp(5, 250))
}

/// The share of the map area the fitted ring may take along its larger extent.
const FIT_FILL: f64 = 0.94;

/// Draws the demo's base map: the ORD table, or the caller's public lines and named points. A
/// line is drawn between two consecutive vertices that both project; a point is a small ring with
/// its name beside it, on the map-name layer so the label placement treats it as a map name.
/// The scope's projection. A recorded demo keeps the top rows for its status lines and the workstation read-out and
/// the bottom rows for the console band, so the map, the targets and every data block stay between them.
fn demo_projection(
    recorded: bool,
    lat_e7: i32,
    lon_e7: i32,
    range_nm: f64,
    header_px: u32,
) -> Result<Projection, DisplayError> {
    if recorded {
        projection_new(
            lat_e7,
            lon_e7,
            range_nm,
            SCOPE_FRAME_PX,
            DEMO_CONSOLE_TOP_PX,
            header_px,
        )
    } else {
        projection_new(
            lat_e7,
            lon_e7,
            range_nm,
            DEMO_FRAME_WIDTH,
            DEMO_FRAME_HEIGHT,
            104,
        )
    }
}

/// Where the selection and command status text of a recorded demo sits: the first row's top, in pixels, in the
/// header band under the range line, where no map line or data block is drawn.
const INTERACTION_TOP_PX: i32 = 22;

/// Where the same text starts across, pixels: right of the status lines at the left and left of the conflict-alert
/// list and the range text at the right.
const INTERACTION_LEFT_PX: i32 = 640;

/// Where the conflict alert banner of the ERAM look sits: its left edge, and its distance under the header band.
const BANNER_LEFT_PX: i32 = 8;
const BANNER_GAP_PX: i32 = 8;

/// The most characters a row of the console band holds at 10 px in the 960 px frame, with 8 px each side.
const CONSOLE_ROW_CHARS: usize = 94;

/// A console row cut to what the band holds.
fn clipped(text: &str) -> String {
    text.chars().take(CONSOLE_ROW_CHARS).collect()
}

/// What the recorded demo does not have, on one dim line of the status block. The reasons are in the relief briefing.
const NOT_IN_DEMO: &str = "NOT IN DEMO: ALTIMETER, FINAL MONITOR, ROUTE CONFORMANCE, AREA NETS";

/// Moves the product's selection and command status text up into the header band. The product puts it at the top
/// right of the map, where the data blocks of a busy sector are; the header band is reserved and empty there, between
/// the status lines and the conflict-alert list.
#[inline(never)]
fn lift_interaction_text(list: &mut DisplayList) {
    let rows: Vec<usize> = (0..list.texts.y.len())
        .filter(|&n| {
            list.texts.layer.get(n) == Some(&oa_display::core::interaction::LAYER_INTERACTION)
                && ["SELECT ", "CMD ", "REFUSED"]
                    .iter()
                    .any(|prefix| text_at(list, n).starts_with(prefix))
        })
        .collect();
    let top = rows
        .iter()
        .filter_map(|&n| list.texts.y.get(n).copied())
        .min();
    let Some(top) = top else {
        return;
    };
    let shift = top - INTERACTION_TOP_PX * 16;
    if shift <= 0 {
        return;
    }
    for n in rows {
        if let Some(y) = list.texts.y.get_mut(n) {
            *y -= shift;
        }
        if let Some(x) = list.texts.x.get_mut(n) {
            *x = INTERACTION_LEFT_PX * 16;
        }
    }
}

/// Whether a point is inside a closed ring, by the crossing count; positions in 1e-7 degree.
fn point_in_ring(ring: &[(i32, i32)], lat: i32, lon: i32) -> bool {
    let mut inside = false;
    for pair in ring.windows(2) {
        if let [(la1, lo1), (la2, lo2)] = *pair {
            if (lo1 > lon) != (lo2 > lon) {
                let at = i64::from(la1)
                    + (i64::from(lon) - i64::from(lo1)) * (i64::from(la2) - i64::from(la1))
                        / (i64::from(lo2) - i64::from(lo1));
                if at > i64::from(lat) {
                    inside = !inside;
                }
            }
        }
    }
    inside
}

/// The rows, in 1/16 pixel, between which dashes are drawn: the map area less a margin at each edge, so that a dash
/// the header band or the console band would cut is not drawn and no piece of one stands alone at the edge.
fn edges(projection: &Projection) -> (i32, i32) {
    let row = |n: u32| i32::try_from(n).unwrap_or(0) * 16;
    (
        row(projection.top_inset) + DASH_EDGE_PX * 16,
        row(projection.height) - DASH_EDGE_PX * 16,
    )
}

/// How far from the edge of the map area a dash stops, pixels.
const DASH_EDGE_PX: i32 = 10;

/// A dashed line: [`AIRWAY_DASHES`] dashes along it, each as long as the gap after it, those inside `rows` only.
fn push_dashes(
    list: &mut DisplayList,
    from: (i32, i32),
    to: (i32, i32),
    colour: u8,
    layer: u8,
    rows: (i32, i32),
) -> Result<(), DisplayError> {
    let steps = (AIRWAY_DASHES * 2) as i64;
    let at = |n: i64| {
        (
            from.0 + ((i64::from(to.0 - from.0) * n) / steps) as i32,
            from.1 + ((i64::from(to.1 - from.1) * n) / steps) as i32,
        )
    };
    for dash in 0..AIRWAY_DASHES as i64 {
        let (a, b) = (at(dash * 2), at(dash * 2 + 1));
        if [a, b].iter().all(|p| p.1 >= rows.0 && p.1 <= rows.1) {
            push_line(list, a, b, colour, layer)?;
        }
    }
    Ok(())
}

/// Our own sector's airways, handoff boundary points and the dim other half of its ring. Apart from [`draw_map`] so
/// that the stack of a frame stays within what a 2 MiB test thread has.
#[inline(never)]
fn draw_sector_overlay(
    list: &mut DisplayList,
    projection: &Projection,
    data: &MapData,
    percent: u16,
    mask: u8,
) -> Result<(), DisplayError> {
    let label_px = textsize::scaled(percent, 9);
    use oa_display::core::palette;
    use oa_display::core::toolbar::Group;
    let on = |g: Group| mask & (1 << g.index()) != 0;
    for line in data.airways.iter().filter(|_| on(Group::Airways)) {
        let mut previous = None;
        for &(lat, lon) in line {
            let at = project(projection, lat, lon);
            if let (Some(from), Some(to)) = (previous, at) {
                push_dashes(list, from, to, palette::DIM_TEXT, 2, edges(projection))?;
            }
            previous = at;
        }
    }
    for (lat, lon, name, ours) in data.boundary.iter().filter(|_| on(Group::Sector)) {
        if let Some(at) = project(projection, *lat, *lon) {
            let colour = if *ours {
                palette::HANDOFF_OFFERED
            } else {
                palette::DIM_TEXT
            };
            push_circle(list, at, 5 * 16, colour, 5)?;
            let west = *lon < projection.centre_lon_e7;
            push_text(
                list,
                (at.0 + if west { -9 * 16 } else { 9 * 16 }, at.1 - 4 * 16),
                label_px,
                if west { ALIGN_RIGHT } else { ALIGN_LEFT },
                colour,
                6,
                name,
            )?;
        }
    }
    if let Some((lat, lon, name)) = data.neighbour.as_ref().filter(|_| on(Group::Sector)) {
        if let Some(at) = project(projection, *lat, *lon) {
            // The name runs outward from its point, away from the middle of the scope where the traffic is.
            let west = *lon < projection.centre_lon_e7;
            push_text(
                list,
                at,
                label_px,
                if west { ALIGN_RIGHT } else { ALIGN_LEFT },
                palette::NEIGHBOUR_HIGH,
                7,
                name,
            )?;
        }
    }
    let mut dim = None;
    for &(lat, lon) in data.other.iter().filter(|_| on(Group::Sector)) {
        let at = project(projection, lat, lon);
        if let (Some(from), Some(to)) = (dim, at) {
            push_line(list, from, to, palette::NEIGHBOUR_HIGH, 3)?;
        }
        dim = at;
    }
    Ok(())
}

fn draw_map(
    list: &mut DisplayList,
    projection: &Projection,
    map: &MapKind,
    percent: u16,
    mask: u8,
) -> Result<(), DisplayError> {
    use oa_display::core::toolbar::Group;
    let on = |g: Group| mask & (1 << g.index()) != 0;
    use oa_display::core::palette;
    let label_px = textsize::scaled(percent, 9);
    match map {
        MapKind::Ord => draw_public_map(list, projection, percent),
        MapKind::Custom(data) => {
            for line in data.polylines.iter().filter(|_| on(Group::Airways)) {
                let mut previous = None;
                for &(lat, lon) in line {
                    let at = project(projection, lat, lon);
                    if let (Some(from), Some(to)) = (previous, at) {
                        push_line(list, from, to, palette::AIRWAY, 2)?;
                    }
                    previous = at;
                }
            }
            draw_sector_overlay(list, projection, data, percent, mask)?;
            let mut ring = None;
            for &(lat, lon) in data.sector.iter().filter(|_| on(Group::Sector)) {
                let at = project(projection, lat, lon);
                if let (Some(from), Some(to)) = (ring, at) {
                    push_line(list, from, to, palette::ARTCC_HIGH, 2)?;
                }
                ring = at;
            }
            for (lat, lon, name) in data.fixes.iter().filter(|_| on(Group::Fixes)) {
                if let Some(at) = project(projection, *lat, *lon) {
                    push_circle(list, at, 2 * 16, palette::FIX, 3)?;
                    push_text(
                        list,
                        (at.0 + 5 * 16, at.1 + 5 * 16),
                        label_px,
                        ALIGN_LEFT,
                        palette::DIM_TEXT,
                        6,
                        name,
                    )?;
                }
            }
            for (lat, lon, name) in data.notes.iter().filter(|_| on(Group::Airways)) {
                if let Some(at) = project(projection, *lat, *lon) {
                    push_text(list, at, label_px, ALIGN_LEFT, palette::DIM_TEXT, 6, name)?;
                }
            }
            if let Some(label) = data
                .label
                .as_ref()
                .filter(|_| percent == 100 && mask & bar::MAP_LABEL != 0)
            {
                // Two rows: whose the sector is, and the position and the centre it is inside.
                let (whose, position) = label.split_once("  POSITION ").unwrap_or((label, ""));
                let mut rows = [(whose, 0_usize), ("", 1)];
                let mut rest = String::new();
                if !position.is_empty() {
                    rest.push_str("POSITION ");
                    rest.push_str(position);
                }
                rows[1].0 = rest.as_str();
                for (text, n) in rows {
                    if text.is_empty() {
                        continue;
                    }
                    push_text(
                        list,
                        (8 * 16, STATUS_ROWS_PX.get(n).copied().unwrap_or(0) * 16),
                        label_px,
                        ALIGN_LEFT,
                        palette::DIM_TEXT,
                        15,
                        text,
                    )?;
                }
            }
            for (lat, lon, name) in data.points.iter().filter(|_| on(Group::Airports)) {
                if let Some(at) = project(projection, *lat, *lon) {
                    push_circle(list, at, 3 * 16, palette::AIRPORT, 5)?;
                    push_text(
                        list,
                        (at.0 + 6 * 16, at.1 + 6 * 16),
                        label_px,
                        ALIGN_LEFT,
                        palette::AIRPORT,
                        6,
                        name,
                    )?;
                }
            }
            Ok(())
        }
    }
}

/// Fixed map primitives use only the source-pinned public CIFP constant table.
fn draw_public_map(
    list: &mut DisplayList,
    projection: &Projection,
    percent: u16,
) -> Result<(), DisplayError> {
    use oa_display::core::palette;
    let (small, kord) = (textsize::scaled(percent, 9), textsize::scaled(percent, 10));
    for route in ord_map::ROUTES {
        let mut previous = None;
        for &(lat, lon, name, synthetic_direct) in *route {
            if let Some(at) = project(projection, lat, lon) {
                if let Some(from) = previous {
                    if synthetic_direct {
                        // Explicit synthetic DCT: eight separated dash segments.
                        let (x, y): (i32, i32) = from;
                        for dash in 0..8 {
                            let interpolate = |n: i32| {
                                (
                                    x + ((i64::from(at.0 - x) * i64::from(n)) / 16) as i32,
                                    y + ((i64::from(at.1 - y) * i64::from(n)) / 16) as i32,
                                )
                            };
                            push_line(
                                list,
                                interpolate(dash * 2),
                                interpolate(dash * 2 + 1),
                                palette::RING,
                                2,
                            )?;
                        }
                    } else {
                        push_line(list, from, at, palette::AIRWAY, 2)?;
                    }
                }
                push_circle(list, at, 2 * 16, palette::FIX, 3)?;
                if show_fix_name(lat, lon, name) {
                    push_text(
                        list,
                        (at.0 + 4 * 16, at.1 + 4 * 16),
                        small,
                        ALIGN_LEFT,
                        palette::DIM_TEXT,
                        4,
                        name,
                    )?;
                }
                previous = Some(at);
            } else {
                previous = None;
            }
        }
    }
    for &(a_lat, a_lon, b_lat, b_lon, name) in ord_map::RUNWAYS {
        if let (Some(a), Some(b)) = (
            project(projection, a_lat, a_lon),
            project(projection, b_lat, b_lon),
        ) {
            push_line(list, a, b, palette::AIRPORT, 5)?;
            if projection.range_nm < 60.0 {
                push_text(
                    list,
                    (a.0 + 4 * 16, a.1 - 14 * 16),
                    small,
                    ALIGN_LEFT,
                    palette::AIRPORT,
                    6,
                    name,
                )?;
            }
        }
    }
    if let Some(at) = project(projection, ord_map::KORD.0, ord_map::KORD.1) {
        push_circle(list, at, 4 * 16, palette::AIRPORT, 5)?;
        push_text(
            list,
            (at.0 + 7 * 16, at.1 + 7 * 16),
            kord,
            ALIGN_LEFT,
            palette::AIRPORT,
            6,
            "KORD",
        )?;
    }
    Ok(())
}

/// The flight operations that give a flight its plan data: the aircraft address, the identity (callsign,
/// departure, arrival) and the filed altitude. They are the product's own operations, applied as a
/// feed's would be.
fn plan_ops(
    plan: &FlightPlan,
    key: FlightKey,
    centre: [u8; 4],
    at_ms: i64,
    index: u16,
    callsign: [u8; 8],
) -> Vec<oa_flight::Op> {
    let msg = u64::from(index) + 1;
    let mut ops = Vec::new();
    let mut address = op_new(OP_ADDRESS, key, centre, at_ms, at_ms, msg);
    address.address = plan.address;
    ops.push(address);
    let mut identity = op_new(OP_IDENTITY, key, centre, at_ms, at_ms, msg);
    identity.callsign = callsign;
    for (field, text) in [
        (&mut identity.dep, &plan.dep),
        (&mut identity.arr, &plan.arr),
    ] {
        for (dst, byte) in field.iter_mut().zip(text.bytes()) {
            *dst = byte;
        }
    }
    ops.push(identity);
    if plan.filed_fl > 0 {
        let mut requested = op_new(OP_REQUEST, key, centre, at_ms, at_ms, msg);
        requested.alt = Alt {
            form: ALT_SIMPLE,
            a_ft: i32::from(plan.filed_fl) * 100,
            b_ft: 0,
        };
        ops.push(requested);
    }
    ops
}

fn flight_key(seed: u64, index: u16) -> FlightKey {
    let gufi = (u128::from(seed) << 64) | u128::from(index.saturating_add(1));
    key_gufi(gufi)
}

fn measurement_of(report: SyntheticReport, toa_ns: i64, position_sigma_m: f32) -> Measurement {
    let addr = synthetic_address(report.aircraft_index);
    let speed_mps = f64::from(report.ground_speed_dkt) * 0.1 * (1852.0 / 3600.0);
    let angle = f64::from(report.track_ddeg) * 0.1_f64.to_radians();
    let east = (speed_mps * oa_math::sin(angle)) as f32;
    let north = (speed_mps * oa_math::cos(angle)) as f32;
    let var = position_sigma_m * position_sigma_m;
    Measurement {
        toa_ns,
        pos_cov_m2: [var, 0.0, var],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: east,
        vel_north_mps: north,
        lat_e7: report.lat_e7,
        lon_e7: report.lon_e7,
        alt_ft: report.altitude_ft,
        vrate_fpm: report.vertical_rate_fpm,
        addr,
        alt_quant_ft: 100,
        sensor: SYNTHETIC_SENSOR_ID,
        ident: oa_track_core::NO_IDENT,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

fn hid_ascii(usage: u32, modifiers: u32) -> Option<u8> {
    let shifted = modifiers & 1 != 0;
    match usage {
        0x04..=0x1D => {
            let ch = b'a'.checked_add(u8::try_from(usage - 0x04).ok()?)?;
            Some(if shifted { ch.to_ascii_uppercase() } else { ch })
        }
        0x1E..=0x27 => {
            let digits = if shifted {
                *b"!@#$%^&*()"
            } else {
                *b"1234567890"
            };
            digits.get(usize::try_from(usage - 0x1E).ok()?).copied()
        }
        0x2C => Some(b' '),
        0x2D => Some(if shifted { b'_' } else { b'-' }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        hid_ascii, lift_interaction_text, normalize_host_key_modifiers, point_in_ring,
        target_flags, SectorPosition,
    };
    use oa_display::core::traffic::{
        T_COAST, T_IDENTITY_UNCONFIRMED, T_LOW_QUALITY, T_MOVE_UNCONFIRMED, T_TWO_AIRCRAFT,
        T_UNCERTAIN,
    };
    use oa_track_core::{
        O_COAST, O_CODE_CONFLICT, O_HAS_ALT, O_IDENTITY_UNCONFIRMED, O_LOW_QUALITY,
        O_MOVE_UNCONFIRMED, O_RADARS_SPLIT, O_TICK, O_UNCERTAIN,
    };

    // Every tracker doubt reaches the target as its own bit, `O_CODE_CONFLICT` (512, above the low
    // byte) and `O_RADARS_SPLIT` (1024) both as the two-aircraft bit; the tick and altitude bits
    // are no doubt.
    // REQ: OA-DSP-131
    #[test]
    fn each_tracker_doubt_flag_maps_to_its_own_target_bit() {
        let pairs = [
            (O_COAST, T_COAST),
            (O_UNCERTAIN, T_UNCERTAIN),
            (O_MOVE_UNCONFIRMED, T_MOVE_UNCONFIRMED),
            (O_IDENTITY_UNCONFIRMED, T_IDENTITY_UNCONFIRMED),
            (O_CODE_CONFLICT, T_TWO_AIRCRAFT),
            (O_RADARS_SPLIT, T_TWO_AIRCRAFT),
            (O_LOW_QUALITY, T_LOW_QUALITY),
        ];
        assert_eq!(O_CODE_CONFLICT, 512);
        let mut all_o = 0;
        let mut all_t = 0;
        for (o, t) in pairs {
            assert_eq!(target_flags(o), t);
            assert_eq!(target_flags(o | O_TICK | O_HAS_ALT), t);
            all_o |= o;
            all_t |= t;
        }
        assert_eq!(target_flags(all_o), all_t);
        assert_eq!(all_t.count_ones(), 6);
        assert_eq!(target_flags(O_TICK | O_HAS_ALT), 0);
    }

    #[test]
    fn host_modifier_mapping_preserves_all_sixteen_masks_and_shift_semantics() {
        for mask in 0..16_u32 {
            let normalized = normalize_host_key_modifiers(mask);
            let expected =
                ((mask & 0x04) >> 2) | ((mask & 0x01) << 1) | ((mask & 0x02) << 1) | (mask & 0x08);
            assert_eq!(normalized, expected, "host mask {mask:#06b}");

            let shifted = mask & 0x04 != 0;
            assert_eq!(
                hid_ascii(0x04, normalized),
                Some(if shifted { b'A' } else { b'a' }),
                "letter for host mask {mask:#06b}"
            );
            assert_eq!(
                hid_ascii(0x1E, normalized),
                Some(if shifted { b'!' } else { b'1' }),
                "digit for host mask {mask:#06b}"
            );
            assert_eq!(
                hid_ascii(0x2D, normalized),
                Some(if shifted { b'_' } else { b'-' }),
                "dash for host mask {mask:#06b}"
            );
        }
        assert_eq!(normalize_host_key_modifiers(0x01), 0x02);
        assert_eq!(
            hid_ascii(0x04, normalize_host_key_modifiers(0x01)),
            Some(b'a')
        );
    }
    // REQ: OA-DEMO-002
    #[test]
    fn extreme_pointer_coordinates_miss_without_overflow_and_normal_pick_still_selects(
    ) -> Result<(), super::EngineError> {
        let config =
            super::DemoEngineConfig::normal_ord(7, 2_700_000, 0, 5_000, 419_800_000, -878_000_000);
        let reports = [-10_000, -5_000, 0]
            .into_iter()
            .map(|virtual_time_ms| super::SyntheticReport {
                aircraft_index: 0,
                flags: 0,
                virtual_time_ms,
                lat_e7: 419_800_000,
                lon_e7: -878_000_000,
                altitude_ft: 10_000,
                ground_speed_dkt: 2_200,
                track_ddeg: 900,
                vertical_rate_fpm: 0,
            })
            .collect();
        let mut engine = super::DemoEngine::from_reports(config, reports)?;
        engine.advance_to(0)?;
        engine.render_frame()?;
        let target =
            engine
                .target_views
                .first()
                .copied()
                .ok_or(super::EngineError::Workstation(
                    "pointer regression requires a visible target",
                ))?;
        let position =
            engine
                .target_positions
                .first()
                .copied()
                .ok_or(super::EngineError::Workstation(
                    "pointer regression requires a target position",
                ))?;
        let (x16, y16) = super::project(&engine.projection, position.0, position.1).ok_or(
            super::EngineError::Workstation("pointer regression target must project"),
        )?;
        for (x, y) in [
            (i32::MIN, i32::MIN),
            (i32::MAX, i32::MAX),
            (i32::MIN, i32::MAX),
            (i32::MAX, i32::MIN),
        ] {
            let misses = engine.counters.pointer_misses;
            engine.handle_pointer(x, y, 1, super::POINTER_DOWN)?;
            assert_eq!(engine.counters.pointer_misses, misses + 1);
            assert_eq!(
                super::interaction::selected_address(&engine.interaction),
                None
            );
        }
        let misses = engine.counters.pointer_misses;
        engine.handle_pointer(x16 / 16, y16 / 16, 1, super::POINTER_DOWN)?;
        assert_eq!(engine.counters.pointer_misses, misses);
        assert_eq!(
            super::interaction::selected_address(&engine.interaction),
            Some(target.address)
        );
        Ok(())
    }

    #[test]
    fn engine_navigation_changes_the_frame_and_home_restores_center(
    ) -> Result<(), super::EngineError> {
        let config =
            super::DemoEngineConfig::normal_ord(7, 2_700_000, 0, 5_000, 419_800_000, -878_000_000);
        let reports = [-10_000, -5_000, 0]
            .into_iter()
            .map(|virtual_time_ms| super::SyntheticReport {
                aircraft_index: 0,
                flags: 0,
                virtual_time_ms,
                lat_e7: 419_800_000,
                lon_e7: -878_000_000,
                altitude_ft: 10_000,
                ground_speed_dkt: 2_200,
                track_ddeg: 900,
                vertical_rate_fpm: 0,
            })
            .collect();
        let mut engine = super::DemoEngine::from_reports(config, reports)?;
        engine.advance_to(0)?;
        let initial = engine.render_frame()?.pixel_digest;
        engine.handle_key(0x4f, 0, true, false)?;
        assert_ne!(engine.render_frame()?.pixel_digest, initial);
        engine.handle_key(0x4a, 0, true, false)?;
        assert_eq!(engine.render_frame()?.pixel_digest, initial);
        let range = engine.position.range_nm;
        engine.handle_key(0x2d, 0, true, false)?;
        assert!(engine.position.range_nm > range);
        let zoomed = engine.position.range_nm;
        engine.handle_key(0x2e, 0, true, false)?;
        assert!(engine.position.range_nm < zoomed);
        Ok(())
    }
    // REQ: OA-DSP-149
    #[test]
    fn label_placement_takes_the_standard_place_then_the_nearest_free_one(
    ) -> Result<(), super::DisplayError> {
        let projection = super::projection_new(419_800_000, -878_000_000, 80.0, 1280, 720, 104)?;
        let center = (640 * 16, 400 * 16);
        let size = (72, 32);
        let centres = [center];
        let choose = |placed: &[super::LabelBounds]| {
            let scene = super::LabelScene::new(placed, &[], &centres, &[]);
            super::choose_label_bounds(center, size, &scene, &projection)
        };
        // East, 30 px out, centred on the symbol's height.
        let (first, place) = choose(&[]);
        assert_eq!(place, 0);
        assert_eq!(
            (first.x0, first.y0),
            (center.0 / 16 + 30, center.1 / 16 - 16)
        );
        // With that place taken, the next in the same ring that is free: north east, which clears it.
        let (second, place) = choose(&[first]);
        assert_eq!(place, 1);
        assert_eq!(super::overlap_area(first, second), 0);
        assert_eq!(
            (second.x0, second.y1),
            (center.0 / 16 + 30, center.1 / 16 - 30)
        );
        // The same again, whatever was drawn before: the place is a function of the scene alone.
        assert_eq!(choose(&[first]), (second, 1));
        // With the whole first ring taken the block goes to the next ring.
        let ring: Vec<_> = super::block_places::DIRECTIONS
            .into_iter()
            .map(|(dx, dy)| {
                let [x0, y0, x1, y1] = super::block_places::place_box(
                    (center.0 / 16, center.1 / 16),
                    (dx, dy),
                    30,
                    size,
                );
                super::LabelBounds { x0, y0, x1, y1 }
            })
            .collect();
        let (outer, place) = choose(&ring);
        assert!(place >= 8 && ring.iter().all(|&b| super::overlap_area(outer, b) == 0));
        Ok(())
    }
    // The placement moves a block's rows and the alert tag above them together and no others: four rows of the ERAM look,
    // three of the product's preview, and a fifth text at the same place stays where it was. REQ: OA-DEMO-022
    #[test]
    #[allow(clippy::expect_used, clippy::indexing_slicing)]
    fn the_placement_moves_four_rows_of_a_recorded_block_and_three_of_the_preview(
    ) -> Result<(), super::DisplayError> {
        let projection = super::projection_new(419_800_000, -878_000_000, 80.0, 1280, 720, 104)?;
        let (cx, cy) = super::project(&projection, 419_800_000, -878_000_000).expect("the centre");
        for (ord, moved) in [(false, 4), (true, 3)] {
            let mut list = super::list_new(super::ListCaps {
                lines: 16,
                rects: 0,
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
                texts: 8,
                text_bytes: 128,
            })?;
            // An alert tag above the rows, as a conflict puts one, then the rows.
            super::push_text(
                &mut list,
                (cx + 14 * 16, cy - 30 * 16 - 14 * 16),
                10,
                0,
                1,
                10,
                "CA",
            )?;
            for row in 0..5 {
                super::push_text(
                    &mut list,
                    (cx + 14 * 16, cy - 30 * 16 + row * 14 * 16),
                    10,
                    0,
                    1,
                    10,
                    "ROW",
                )?;
            }
            let before = list.texts.y.clone();
            let mut drawn = Vec::new();
            let counts = super::declutter_labels(
                &mut list,
                &projection,
                &[(419_800_000, -878_000_000)],
                &[*b"ABC1\0\0\0\0"],
                ord,
                10,
                &mut drawn,
            )?;
            assert_eq!(counts.0, 1);
            // The first rows moved by one step together, and the rest did not move.
            let step: Vec<i32> = list
                .texts
                .y
                .iter()
                .zip(&before)
                .map(|(a, b)| a - b)
                .collect();
            assert!(
                step[0] != 0,
                "the block is placed away from the symbol: {step:?}"
            );
            assert!(
                step[..=moved].iter().all(|&d| d == step[0]),
                "{ord}: {step:?}"
            );
            assert!(step[moved + 1..].iter().all(|&d| d == 0), "{ord}: {step:?}");
            // And the box it reports is that of the rows it moved.
            assert_eq!(drawn.len(), 1);
            let rows = super::text_bounds(&list, 0, moved + 1);
            assert_eq!(drawn[0].1, rows);
            // The place is chosen for the tag and the rows together: the step is the same for every row, and is what
            // it is for their whole height (a block without the tag would sit lower).
            assert_eq!(step[0], if ord { 256 } else { 144 }, "{ord}");
            // It is the tag and the rows: the tag's top is the box's top.
            assert_eq!(drawn[0].1.y0, super::text_bounds(&list, 0, 1).y0);
        }
        Ok(())
    }
    // The box of a block is its rows and the tag above them: as wide as the wider, as high as both.
    // REQ: OA-DEMO-022
    #[test]
    #[allow(clippy::expect_used)]
    fn the_box_of_a_block_takes_in_the_tag_above_it() -> Result<(), super::DisplayError> {
        let mut list = super::list_new(super::ListCaps {
            lines: 4,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 4,
            text_bytes: 64,
        })?;
        super::push_text(&mut list, (1_600, 1_000), 10, 0, 1, 10, "CALLSIGN")?;
        super::push_text(&mut list, (1_600, 1_224), 10, 0, 1, 10, "R")?;
        super::push_text(&mut list, (1_600, 1_448), 10, 0, 1, 10, "R")?;
        let rows = super::text_bounds(&list, 1, 3);
        let tag = super::text_bounds(&list, 0, 1);
        assert!(
            tag.x1 > rows.x1 && tag.y0 < rows.y0,
            "the tag is wider and higher"
        );
        let whole = super::block_bounds(&list, 1, 3, Some(0));
        assert_eq!(
            (whole.x0, whole.y0, whole.x1, whole.y1),
            (rows.x0.min(tag.x0), tag.y0, tag.x1, rows.y1.max(tag.y1))
        );
        assert_eq!(super::block_bounds(&list, 1, 3, None), rows);
        Ok(())
    }
    // A place whose leader line would run through another block is not taken while another is
    // free. REQ: OA-DSP-149
    #[test]
    fn label_placement_keeps_a_leader_line_out_of_other_blocks() -> Result<(), super::DisplayError>
    {
        let projection = super::projection_new(419_800_000, -878_000_000, 80.0, 1280, 720, 104)?;
        let center = (640 * 16, 400 * 16);
        let size = (72, 32);
        // A thin block just off the symbol's east side, which no place's box touches but the
        // leader lines of the 30 px east place and nearer ones would.
        let wall = super::LabelBounds {
            x0: 640 + 10,
            y0: 400 - 3,
            x1: 640 + 13,
            y1: 400 + 3,
        };
        let (walls, centres) = ([wall], [center]);
        let choose = |leaders: &[super::Leader]| {
            let scene = super::LabelScene::new(&walls, leaders, &centres, &[]);
            super::choose_label_bounds(center, size, &scene, &projection).0
        };
        let at = choose(&[]);
        let line = super::block_places::leader_line(center, super::bounds_array(at));
        assert_eq!(super::overlap_area(at, wall), 0);
        assert!(!super::block_places::segment_crosses_box(
            line,
            super::bounds_array(wall)
        ));
        // Another leader line across the east place is avoided too.
        let across = (
            (640 * 16 + 30 * 16 + 20, 330 * 16),
            (640 * 16 + 30 * 16 + 20, 375 * 16),
        );
        let clear = choose(&[across]);
        assert!(!super::block_places::segment_crosses_box(
            across,
            super::bounds_array(clear)
        ));
        assert_ne!(clear, at);
        Ok(())
    }
    #[test]
    fn conflict_alert_runs_after_same_scan_reports_and_preserves_active_pair(
    ) -> Result<(), super::EngineError> {
        let config =
            super::DemoEngineConfig::normal_ord(7, 2_700_000, 0, 5_000, 419_800_000, -878_000_000);
        let mut reports = super::Vec::new();
        for virtual_time_ms in [-10_000, -5_000, 0] {
            for aircraft_index in 0..2 {
                reports.push(super::SyntheticReport {
                    aircraft_index,
                    flags: 0,
                    virtual_time_ms,
                    lat_e7: 419_800_000,
                    lon_e7: -878_000_000,
                    altitude_ft: 10_000,
                    ground_speed_dkt: 2_200,
                    track_ddeg: 900,
                    vertical_rate_fpm: 0,
                });
            }
        }
        let mut engine = super::DemoEngine::from_reports(config, reports)?;
        engine.advance_to(0)?;
        assert!(engine.counters.ca_cycles >= 2);
        assert_eq!(engine.counters.ca_open_alerts, 1);
        assert_eq!(engine.counters.ca_work_short, 0);
        assert!(engine.render_frame()?.ca_available);
        let cycles = engine.counters.ca_cycles;
        engine.advance_to(0)?;
        assert_eq!(engine.counters.ca_cycles, cycles);
        assert_eq!(engine.counters.ca_open_alerts, 1);
        Ok(())
    }
    /// An engine over the ORD view with two aircraft side by side at the given point, in conflict.
    fn conflict_pair_engine(
        lat_e7: i32,
        lon_e7: i32,
    ) -> Result<super::DemoEngine, super::EngineError> {
        let config =
            super::DemoEngineConfig::normal_ord(7, 2_700_000, 0, 5_000, 419_800_000, -878_000_000);
        let mut reports = super::Vec::new();
        for virtual_time_ms in [-10_000, -5_000, 0] {
            for aircraft_index in 0..2 {
                reports.push(super::SyntheticReport {
                    aircraft_index,
                    flags: 0,
                    virtual_time_ms,
                    lat_e7,
                    lon_e7,
                    altitude_ft: 10_000,
                    ground_speed_dkt: 2_200,
                    track_ddeg: 900,
                    vertical_rate_fpm: 0,
                });
            }
        }
        super::DemoEngine::from_reports(config, reports)
    }

    fn frame_texts(engine: &super::DemoEngine) -> Vec<String> {
        (0..engine.display_list.texts.x.len())
            .map(|n| super::String::from(super::text_at(&engine.display_list, n)))
            .collect()
    }

    // REQ: OA-DEMO-003
    #[test]
    fn before_the_first_scan_the_ca_line_says_starting_not_unavailable(
    ) -> Result<(), super::EngineError> {
        let mut engine = conflict_pair_engine(419_800_000, -878_000_000)?;
        assert_eq!(engine.counters.ca_cycles, 0);
        engine.render_frame()?;
        let texts = frame_texts(&engine);
        assert!(texts.iter().any(|t| t == "CA STARTING"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.starts_with("CA UNAVAILABLE")),
            "{texts:?}"
        );
        // The line is in the normal text colour, not the alert colour.
        let at = texts.iter().position(|t| t == "CA STARTING").unwrap_or(0);
        assert_eq!(
            engine.display_list.texts.colour.get(at).copied(),
            Some(oa_display::core::palette::TEXT)
        );
        // After the first scan the net has reported and the line is the net's own.
        engine.advance_to(0)?;
        engine.render_frame()?;
        let texts = frame_texts(&engine);
        assert!(texts.iter().any(|t| t == "CA ACTIVE, 1 ALERT"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "CA STARTING"), "{texts:?}");
        Ok(())
    }

    // REQ: OA-DEMO-003
    #[test]
    fn a_net_that_has_scanned_and_not_reported_still_says_unavailable(
    ) -> Result<(), super::EngineError> {
        let mut engine = conflict_pair_engine(419_800_000, -878_000_000)?;
        // A scan has run, yet the net has no report: a fault, not a start.
        engine.counters.ca_cycles = 1;
        engine.render_frame()?;
        let texts = frame_texts(&engine);
        assert!(
            texts
                .iter()
                .any(|t| t == "CA UNAVAILABLE - REPORT TO TECHNICIAN, 0 ALERTS"),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "CA STARTING"), "{texts:?}");
        let at = texts
            .iter()
            .position(|t| t.starts_with("CA UNAVAILABLE"))
            .unwrap_or(0);
        assert_eq!(
            engine.display_list.texts.colour.get(at).copied(),
            Some(oa_display::core::palette::ALERT)
        );
        Ok(())
    }

    // REQ: OA-DEMO-003
    #[test]
    fn an_alerted_pair_is_on_the_scope_or_named_in_the_ca_list() -> Result<(), super::EngineError> {
        // Under the range (60 NM), over each edge of the scope, and far off it.
        for (lat_e7, lon_e7, on_scope) in [
            (419_800_000, -878_000_000, true),
            (419_800_000, -878_000_000 + 150_000_000, false),
            (419_800_000 + 30_000_000, -878_000_000, false),
            (419_800_000 - 30_000_000, -878_000_000, false),
            (419_800_000, -878_000_000 - 150_000_000, false),
            (419_800_000 - 4_000_000, -878_000_000 + 1_000_000, true),
        ] {
            let mut engine = conflict_pair_engine(lat_e7, lon_e7)?;
            engine.advance_to(0)?;
            assert_eq!(engine.counters.ca_open_alerts, 1, "{lat_e7} {lon_e7}");
            engine.render_frame()?;
            let pairs = engine.ca_pairs();
            assert_eq!(pairs.len(), 1);
            let drawn = pairs
                .first()
                .is_some_and(|p| matches!(p.1, super::CaPair::Drawn));
            assert_eq!(drawn, on_scope, "{lat_e7} {lon_e7} {pairs:?}");
            let texts = frame_texts(&engine);
            // Either way the list names both callsigns; off the scope the row says so.
            assert!(texts.iter().any(|t| t == "CA 1"), "{texts:?}");
            // Each row begins with the word of its grade and a space.
            let row = texts.iter().find(|t| {
                t.split_once(' ').is_some_and(|(word, rest)| {
                    ["ADV", "CAUT", "WARN"].contains(&word) && rest.starts_with("SYN0001/SYN0002")
                })
            });
            assert_eq!(
                row.map(|t| t.contains("OFF MAP")),
                Some(!on_scope),
                "{texts:?}"
            );
            // A pair on the scope has the product's `CA` tag on both blocks, in the alert colour, and
            // after the blocks are moved apart each tag is still the row above its own block.
            let tags: Vec<usize> = (0..texts.len())
                .filter(|&n| {
                    texts
                        .get(n)
                        .is_some_and(|t| oa_display::core::traffic::CA_TAGS.contains(&t.as_str()))
                })
                .collect();
            assert_eq!(tags.len(), if on_scope { 2 } else { 0 }, "{texts:?}");
            assert_eq!(engine.last_traffic.alert_tags, if on_scope { 2 } else { 0 });
            for n in tags {
                let list = &engine.display_list.texts;
                assert_eq!(
                    list.colour.get(n).copied(),
                    Some(oa_display::core::palette::ALERT)
                );
                assert_eq!(list.x.get(n), list.x.get(n + 1), "{texts:?}");
                assert!(list.y.get(n) < list.y.get(n + 1), "{texts:?}");
            }
        }
        Ok(())
    }

    // REQ: OA-DEMO-003
    #[test]
    fn with_no_alert_the_ca_list_is_not_drawn() -> Result<(), super::EngineError> {
        let mut engine = conflict_pair_engine(419_800_000, -878_000_000)?;
        engine.advance_to(0)?;
        // Start the conflict state again, so no alert is open.
        oa_ca::alert_log_clear(&mut engine.ca_closed);
        engine.ca_state = oa_ca::ca_new(&super::demo_ca_config(&engine.config, 4))
            .map_err(super::EngineError::Config)?;
        engine.render_frame()?;
        let texts = frame_texts(&engine);
        assert!(
            !texts.iter().any(|t| t.starts_with("CA 0") || t == "CA 1"),
            "{texts:?}"
        );
        Ok(())
    }

    // REQ: OA-DEMO-003
    #[test]
    fn terminal_map_hides_inner_names_and_keeps_published_final_approach_fixes() {
        for name in ["JLOWW", "SEIKA", "WILLT"] {
            assert!(super::show_fix_name(
                super::ord_map::KORD.0,
                super::ord_map::KORD.1,
                name
            ));
        }
        assert!(!super::show_fix_name(
            super::ord_map::KORD.0,
            super::ord_map::KORD.1,
            "NONCRITICAL"
        ));
        assert!(super::show_fix_name(401350167, -925917139, "IRK"));
    }
    // REQ: OA-DEMO-003
    #[test]
    fn normal_push_full_hour_has_no_conflict_alerts() -> Result<(), super::EngineError> {
        // Compiled public-CIFP/synthetic fixture; no SWIM or external input is read.
        let bytes = include_bytes!("../../../oa-demo-scenario/tests/data/ord-normal-push-v1.oasd");
        let mut engine = crate::shell::from_oasd(bytes, oa_sha256::core::sha256::sha256(bytes))?;
        let mut conflicts = Vec::new();
        let mut conflict_cycles = 0;
        for time in (0..=3_600_000).step_by(5_000) {
            engine.advance_to(time)?;
            if engine.counters.ca_open_alerts != 0 {
                conflict_cycles += 1;
                for alert in engine.active_ca_alerts() {
                    if conflicts.len() < 12
                        && !conflicts
                            .iter()
                            .any(|&(_, a, b)| a == alert.addr_a && b == alert.addr_b)
                    {
                        if conflicts.len() < 3 {
                            eprintln!(
                                "normal_fixture_conflict t={time} alert={alert:?} rows={:?}",
                                engine
                                    .ca_rows
                                    .iter()
                                    .filter(|r| r.addr == alert.addr_a || r.addr == alert.addr_b)
                                    .collect::<Vec<_>>()
                            );
                        }
                        conflicts.push((time, alert.addr_a, alert.addr_b));
                    }
                }
            }
            assert_eq!(engine.counters.ca_work_short, 0);
            assert_eq!(engine.counters.ca_input_short, 0);
        }
        assert_eq!(
            conflict_cycles, 0,
            "synthetic normal push invalid; first pairs: {conflicts:?}"
        );
        assert_eq!(engine.counters.arrivals_completed, 60);
        Ok(())
    }
    // REQ: OA-DEMO-003
    #[test]
    fn e38_fifteen_minute_fixture_exposes_rendered_text_collisions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut rows = Vec::new();
        for line in include_str!("../../tests/data/e38d312-15m-layout.tsv")
            .lines()
            .filter(|l| !l.starts_with('#'))
        {
            let mut fields = line.split('\t');
            let name = fields.next().ok_or("missing name")?;
            let x = fields.next().ok_or("missing x")?.parse::<i32>()?;
            let y = fields.next().ok_or("missing y")?.parse::<i32>()?;
            let size = fields.next().ok_or("missing size")?.parse::<u8>()?;
            let lines = fields.next().ok_or("missing lines")?.parse::<u32>()?;
            assert!(fields.next().is_none());
            let b = oa_display::core::font::text_block_bounds_px(
                (x * 16, y * 16),
                size,
                0,
                name.len(),
                lines,
                14,
            );
            rows.push((name, b));
        }
        let mut conflicts = Vec::new();
        for (a, &(an, aa)) in rows.iter().enumerate() {
            for &(bn, bb) in rows.iter().skip(a + 1) {
                if super::overlap_area(aa, bb) > 0 {
                    conflicts.push((an, bn));
                }
            }
        }
        eprintln!("e38_frozen_overlap_pairs={} {conflicts:?}", conflicts.len());
        assert!(conflicts.len() >= 5);
        assert!(conflicts
            .iter()
            .any(|&(a, b)| (a == "TUBEZ" && b == "SYN0026") || (b == "TUBEZ" && a == "SYN0026")));
        assert!(conflicts
            .iter()
            .any(|&(a, b)| (a == "RW27L" && b == "RW28C") || (b == "RW27L" && a == "RW28C")));
        Ok(())
    }

    // REQ: OA-DEMO-003
    #[test]
    fn rendered_block_and_map_geometry_is_independently_collision_free(
    ) -> Result<(), super::EngineError> {
        let bytes = include_bytes!("../../../oa-demo-scenario/tests/data/ord-normal-push-v1.oasd");
        let mut engine = crate::shell::from_oasd(bytes, oa_sha256::core::sha256::sha256(bytes))?;
        for minute in [0, 5, 15, 30, 60] {
            engine.advance_to(minute * 60_000)?;
            engine.render_frame()?;
            let targets: Vec<_> = engine
                .target_positions
                .iter()
                .filter_map(|&(lat, lon)| {
                    if oa_display::core::traffic::on_map(&engine.projection, lat, lon) {
                        super::project(&engine.projection, lat, lon).map(super::target_bounds)
                    } else {
                        None
                    }
                })
                .collect();
            let l = &engine.display_list;
            let mut blocks = Vec::new();
            let mut fixes = Vec::new();
            let mut row = 0;
            while row < l.texts.x.len() {
                let text = super::text_at(l, row);
                if l.texts.layer.get(row) == Some(&10) && text.starts_with("SYN") {
                    let mut end = row + 1;
                    while end < row + 3
                        && l.texts.layer.get(end) == Some(&10)
                        && l.texts.x.get(end) == l.texts.x.get(row)
                        && l.texts.y.get(end)
                            == Some(
                                &(l.texts.y.get(row).copied().unwrap_or(0)
                                    + (end - row) as i32 * 14 * 16),
                            )
                    {
                        end += 1;
                    }
                    blocks.push((text, super::text_bounds(l, row, end)));
                    row = end;
                } else {
                    if matches!(l.texts.layer.get(row), Some(4 | 6)) && !text.is_empty() {
                        fixes.push((text, super::text_bounds(l, row, row + 1)));
                    }
                    row += 1;
                }
            }
            assert_eq!(blocks.len(), engine.frame_target_count());
            let mut collisions = Vec::new();
            for (a, &(an, aa)) in blocks.iter().enumerate() {
                for &(bn, bb) in blocks.iter().skip(a + 1) {
                    if super::overlap_area(aa, bb) > 0 {
                        collisions.push((an, bn));
                    }
                }
            }
            for &(a, aa) in &blocks {
                for &(b, bb) in &fixes {
                    if super::overlap_area(aa, bb) > 0 {
                        collisions.push((a, b));
                    }
                }
            }
            for (a, &(an, aa)) in fixes.iter().enumerate() {
                for &(bn, bb) in fixes.iter().skip(a + 1) {
                    if super::overlap_area(aa, bb) > 0 {
                        collisions.push((an, bn));
                    }
                }
            }
            for &(name, bounds) in blocks.iter().chain(fixes.iter()) {
                for &target in &targets {
                    if super::overlap_area(bounds, target) > 0 {
                        collisions.push((name, "target symbol"));
                    }
                }
            }
            eprintln!(
                "actual_frame minute={minute} blocks={} fix_labels={} collisions={collisions:?}",
                blocks.len(),
                fixes.len()
            );
            assert!(collisions.is_empty(), "minute {minute}: {collisions:?}");
        }
        Ok(())
    }
    // REQ: OA-DEMO-003
    #[test]
    fn normal_push_requested_frames_have_no_outer_terminal_label_overlap(
    ) -> Result<(), super::EngineError> {
        let bytes = include_bytes!("../../../oa-demo-scenario/tests/data/ord-normal-push-v1.oasd");
        let mut engine = crate::shell::from_oasd(bytes, oa_sha256::core::sha256::sha256(bytes))?;
        for minute in [0, 5, 15, 30, 60] {
            engine.advance_to(minute * 60_000)?;
            engine.render_frame()?;
            let count = engine.frame_target_count();
            assert!(count <= 30, "minute {minute}: {count} targets");
            assert_eq!(engine.counters.labels_placed, count as u64);
            eprintln!(
                "normal_frame minute={minute} targets={count} outer_overlaps={} inner_overlaps={}",
                engine.counters.label_overlap_pairs_outside_terminal,
                engine.counters.label_overlap_pairs_inside_terminal
            );
            assert_eq!(
                engine.counters.label_overlap_pairs_outside_terminal, 0,
                "minute {minute}: outer-terminal data blocks overlap"
            );
        }
        Ok(())
    }

    /// The frames of the frozen ORD push at the minutes below, folded into one SHA-256 (each frame's
    /// pixel digest and its alert count, in order). It pins the ORD path byte for byte across the
    /// generalisation of the engine for the recorded demo (OA-DEMO-006).
    fn ord_frame_fold() -> Result<String, super::EngineError> {
        let bytes = include_bytes!("../../../oa-demo-scenario/tests/data/ord-normal-push-v1.oasd");
        let mut engine = crate::shell::from_oasd(bytes, oa_sha256::core::sha256::sha256(bytes))?;
        let mut folded = Vec::new();
        for minute in [0u64, 1, 5, 15, 30, 45, 60] {
            engine.advance_to(minute * 60_000)?;
            let alerts = engine.counters.ca_open_alerts;
            let frame = engine.render_frame()?;
            folded.extend_from_slice(&frame.pixel_digest);
            folded.extend_from_slice(&alerts.to_le_bytes());
            folded.extend_from_slice(&frame.counters.labels_placed.to_le_bytes());
        }
        let digest = oa_sha256::core::sha256::sha256(&folded);
        Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
    }

    const DEN_LAT: i32 = 394_000_000;
    const DEN_LON: i32 = -1_049_000_000;

    fn callsign(text: &str) -> [u8; 8] {
        let mut out = [0u8; 8];
        for (slot, b) in out.iter_mut().zip(text.bytes()) {
            *slot = b;
        }
        out
    }

    fn report(
        index: u16,
        virtual_time_ms: i64,
        lat_e7: i32,
        lon_e7: i32,
        altitude_ft: i32,
        gs_dkt: u16,
        track_ddeg: u16,
    ) -> super::SyntheticReport {
        super::SyntheticReport {
            aircraft_index: index,
            flags: 0,
            virtual_time_ms,
            lat_e7,
            lon_e7,
            altitude_ft,
            ground_speed_dkt: gs_dkt,
            track_ddeg,
            vertical_rate_fpm: 0,
        }
    }

    fn recorded_engine(
        reports: Vec<super::SyntheticReport>,
        identities: Vec<super::SlotIdentity>,
        map: super::MapData,
    ) -> Result<super::DemoEngine, super::EngineError> {
        let config = super::DemoEngineConfig::recorded(9, 600_000, 0, DEN_LAT, DEN_LON);
        super::DemoEngine::from_recorded(config, reports, identities, map)
    }

    fn identity(index: u16, from_ms: i64, address: u32, name: &str) -> super::SlotIdentity {
        super::SlotIdentity {
            index,
            from_ms,
            address,
            callsign: callsign(name),
        }
    }

    // REQ: OA-DEMO-006
    #[test]
    fn a_recorded_engine_tracks_a_hundred_aircraft_at_once_with_reports_of_mixed_cadence(
    ) -> Result<(), super::EngineError> {
        let mut reports = Vec::new();
        let mut identities = Vec::new();
        for n in 0..100u16 {
            let row = i32::from(n / 10);
            let col = i32::from(n % 10);
            // A grid 12 NM by 14 NM, each aircraft heading east at 200 kt (12 in 1e-7 degree per ms).
            let (lat, lon) = (
                DEN_LAT - 9_000_000 + row * 2_000_000,
                DEN_LON - 13_500_000 + col * 3_000_000,
            );
            // Some aircraft report every 3 s, some every 7 s.
            let step = if n % 2 == 0 { 3_000 } else { 7_000 };
            let mut t = i64::from(n % 3) * 500;
            while t <= 120_000 {
                let lon_now = lon + (t as i32) * 12;
                reports.push(report(
                    n,
                    t,
                    lat,
                    lon_now,
                    20_000 + i32::from(n) * 100,
                    2_000,
                    900,
                ));
                t += step;
            }
            identities.push(identity(
                n,
                0,
                0xA0_0000 + u32::from(n),
                &format!("TST{n:03}"),
            ));
        }
        let mut engine = recorded_engine(reports, identities, super::MapData::default())?;
        engine.advance_to(120_000)?;
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 100);
        assert_eq!(engine.counters.ca_open_alerts, 0);
        assert_eq!(engine.counters.ca_work_short, 0);
        assert_eq!(engine.counters.targets_refused, 0);
        assert_eq!(engine.counters.tracker_output_overflow, 0);
        // The block of a recorded aircraft shows its own address and callsign, not a synthetic one.
        let view = engine
            .target_views
            .first()
            .copied()
            .ok_or(super::EngineError::Scenario("no view"))?;
        assert!(view.address >= 0xA0_0000 && view.address < 0xA0_0064);
        assert!(engine.render_frame()?.ca_available);
        Ok(())
    }

    // REQ: OA-DEMO-006
    #[test]
    fn the_recorded_alert_volume_is_five_nm_where_the_ord_volume_is_three(
    ) -> Result<(), super::EngineError> {
        // Two aircraft 4 NM apart side by side at one altitude, flying the same way at 200 kt:
        // inside the demo's 5 NM volume now, outside the ORD push's 3 NM volume.
        let lat_gap = 666_000; // 4 NM of latitude in 1e-7 degree (4 / 60 degree)
        let mut reports = Vec::new();
        for t in (0..=60_000).step_by(5_000) {
            reports.push(report(
                0,
                t,
                DEN_LAT,
                DEN_LON + t as i32 * 12,
                30_000,
                2_000,
                900,
            ));
            reports.push(report(
                1,
                t,
                DEN_LAT + lat_gap,
                DEN_LON + t as i32 * 12,
                30_000,
                2_000,
                900,
            ));
        }
        let identities = vec![
            identity(0, 0, 0xA1_0001, "ALPHA1"),
            identity(1, 0, 0xA1_0002, "BRAVO2"),
        ];
        let mut recorded = recorded_engine(reports.clone(), identities, super::MapData::default())?;
        recorded.advance_to(60_000)?;
        assert_eq!(recorded.counters.ca_open_alerts, 1, "5 NM volume");
        let mut ord_config =
            super::DemoEngineConfig::normal_ord(9, 600_000, 0, 5_000, DEN_LAT, DEN_LON);
        ord_config.ca_look_ahead_ns = 60_000_000_000;
        let mut ord = super::DemoEngine::from_reports(ord_config, reports)?;
        ord.advance_to(60_000)?;
        assert_eq!(ord.counters.ca_open_alerts, 0, "3 NM volume");
        // The 3 NM volume is judged with no check of the reports and the scope says it; the 5 NM
        // one needs none.
        ord.render_frame()?;
        recorded.render_frame()?;
        let note = "NO ELIGIBILITY CHECK";
        let says = |engine: &super::DemoEngine| {
            (0..engine.display_list.texts.x.len())
                .any(|n| super::text_at(&engine.display_list, n).contains(note))
        };
        assert!(says(&ord) && !says(&recorded));
        Ok(())
    }

    // REQ: OA-DEMO-006
    #[test]
    fn a_slot_left_by_one_aircraft_shows_the_next_one_and_the_old_one_does_not_return(
    ) -> Result<(), super::EngineError> {
        let mut reports = Vec::new();
        for t in (0..=100_000).step_by(5_000) {
            let mut r = report(0, t, DEN_LAT, DEN_LON + t as i32 * 12, 30_000, 2_000, 900);
            if t == 100_000 {
                r.flags = 2;
            }
            reports.push(r);
        }
        for t in (200_000..=260_000).step_by(5_000) {
            reports.push(report(
                0,
                t,
                DEN_LAT + 1_000_000,
                DEN_LON,
                25_000,
                2_500,
                1_800,
            ));
        }
        let identities = vec![
            identity(0, 0, 0xA2_0001, "FIRST1"),
            identity(0, 150_000, 0xA2_0002, "SECOND2"),
        ];
        let mut engine = recorded_engine(reports, identities, super::MapData::default())?;
        engine.advance_to(90_000)?;
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 1);
        assert_eq!(
            engine.target_views.first().map(|v| v.address),
            Some(0xA2_0001)
        );
        engine.advance_to(120_000)?;
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 0, "the first aircraft left");
        engine.advance_to(250_000)?;
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 1);
        let view = engine
            .target_views
            .first()
            .copied()
            .ok_or(super::EngineError::Scenario("no view"))?;
        assert_eq!(view.address, 0xA2_0002);
        assert_eq!(
            view.generation, 2,
            "a new aircraft in a slot is a new generation"
        );
        Ok(())
    }

    // REQ: OA-DEMO-006
    #[test]
    fn a_recorded_frame_draws_the_callers_map_and_says_which_nets_are_off(
    ) -> Result<(), super::EngineError> {
        let mut map = super::MapData::default();
        map.polylines.push(vec![
            (DEN_LAT - 500_000, DEN_LON - 500_000),
            (DEN_LAT + 500_000, DEN_LON + 500_000),
        ]);
        map.points.push((DEN_LAT, DEN_LON, "TESTPT".to_owned()));
        let reports = (0..=30_000)
            .step_by(5_000)
            .map(|t| {
                report(
                    0,
                    t,
                    DEN_LAT + 100_000,
                    DEN_LON + 100_000,
                    30_000,
                    2_000,
                    900,
                )
            })
            .collect();
        let mut engine = recorded_engine(reports, vec![identity(0, 0, 0xA3_0001, "MAPTST1")], map)?;
        engine.advance_to(30_000)?;
        engine.render_frame()?;
        let texts: Vec<&str> = (0..engine.display_list.texts.x.len())
            .map(|n| super::text_at(&engine.display_list, n))
            .collect();
        assert!(engine.display_list.text.contains("TESTPT"), "{texts:?}");
        for line in [
            "CA DEMO SETTING 5 NM 1000 FT 60 S",
            "TERRAIN WARNING OFF - USGS 3DEP NOT IN THIS BUILD",
            "SIGN-IN AND RELIEF ON - ALPHA AT LOW NW",
            super::NOT_IN_DEMO,
        ] {
            assert!(texts.contains(&line), "{line}");
        }
        assert!(!texts.iter().any(|t| t.contains("KORD")));
        assert!(
            engine.display_list.lines.x0.len() >= 2,
            "the map line and a leader"
        );
        Ok(())
    }

    // The reason the final monitor is off carries the floor of the traffic it is told, and the preview's three nets
    // keep their own words.
    // REQ: OA-DEMO-014
    #[test]
    fn the_final_monitor_says_it_is_off_and_names_the_floor_of_the_traffic() {
        assert_eq!(
            super::final_monitor_off(9_000),
            "FINAL MONITOR OFF - KDEN FINALS BELOW THE 9000 FT FLOOR"
        );
        assert_eq!(
            super::final_monitor_off(12_500),
            "FINAL MONITOR OFF - KDEN FINALS BELOW THE 12500 FT FLOOR"
        );
        assert_eq!(
            super::TERRAIN_OFF,
            "TERRAIN WARNING OFF - USGS 3DEP NOT IN THIS BUILD"
        );
        assert_eq!(
            super::ROUTE_OFF,
            "ROUTE CONFORMANCE OFF - NO PUBLIC FLIGHT PLANS"
        );
        assert_eq!(super::AREA_OFF, "AREA NETS OFF - NO AIRSPACE DATA");
    }

    // The status block of the recorded demo has its rows 14 px apart, small, under the prototype mark.
    // REQ: OA-DEMO-014
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn the_status_rows_of_the_recorded_demo_are_the_eram_ones_and_none_says_dev(
    ) -> Result<(), super::EngineError> {
        let mut engine = recorded_engine(
            (0..=30_000)
                .step_by(5_000)
                .map(|t| {
                    report(
                        0,
                        t,
                        DEN_LAT + 100_000,
                        DEN_LON + 100_000,
                        30_000,
                        2_000,
                        900,
                    )
                })
                .collect(),
            vec![identity(0, 0, 0xA3_0001, "MAPTST1")],
            super::MapData::default(),
        )?;
        engine.advance_to(30_000)?;
        engine.render_frame()?;
        let l = &engine.display_list.texts;
        let rows: Vec<(String, i32)> = (0..l.x.len())
            .map(|n| (super::text_at(&engine.display_list, n).to_owned(), l.y[n]))
            .filter(|(t, _)| {
                t.starts_with("CA ACTIVE")
                    || t.starts_with("TERRAIN WARNING")
                    || t.starts_with("SIGN-IN AND RELIEF ON")
                    || t.starts_with("NOT IN DEMO")
                    || t.contains("ALT FILTER")
            })
            .collect();
        let ys: Vec<(&str, i32)> = rows.iter().map(|r| (r.0.as_str(), r.1 / 16)).collect();
        // CA status, terrain, sign-in, the dim line, and the readout at the top right.
        assert_eq!(
            ys.iter().map(|r| r.1).collect::<Vec<_>>(),
            [50, 70, 86, 102, 4],
            "{rows:?}"
        );
        assert!(rows[0].0.starts_with("CA ACTIVE"));
        assert!(rows[1].0.starts_with("TERRAIN WARNING OFF"));
        assert!(rows[2].0.starts_with("SIGN-IN AND RELIEF ON"));
        assert_eq!(rows[3].0, super::NOT_IN_DEMO);
        assert!(rows[4].0.ends_with("ALT FILTER 078-252"), "{}", rows[4].0);
        // The readout is the time, the altimeter (not known here), the range and the filter.
        assert!(rows[4].0.contains("Z  ALTIM --.--  RNG 60 NM  "));
        // No row of the screen says it is a development build.
        assert!(super::text_at(&engine.display_list, 0).len() < 200);
        assert!(!engine.frame_texts().iter().any(|t| t.contains("(DEV)")));
        assert!(!super::terrain::TERRAIN_ON.contains("DEV"));
        Ok(())
    }

    // The four positions are units 1 to 4 in the order of the page, and a callsign is the console's name for its
    // aircraft, or its address in hex when it has none.
    // REQ: OA-DEMO-013
    #[test]
    fn the_positions_are_units_one_to_four_and_an_aircraft_is_named_by_its_callsign(
    ) -> Result<(), super::EngineError> {
        use super::SectorPosition as P;
        assert_eq!(P::ALL, [P::LowNw, P::LowSe, P::HighNw, P::HighSe]);
        assert_eq!(P::ALL.map(P::unit), [1, 2, 3, 4]);
        assert_eq!(
            P::ALL.map(P::band_text),
            [
                "9000 FT TO BELOW FL240",
                "9000 FT TO BELOW FL240",
                "FL240 TO FL450",
                "FL240 TO FL450"
            ]
        );
        let mut engine = recorded_engine(
            (0..=30_000)
                .step_by(5_000)
                .map(|t| {
                    report(
                        0,
                        t,
                        DEN_LAT + 100_000,
                        DEN_LON + 100_000,
                        30_000,
                        2_000,
                        900,
                    )
                })
                .collect(),
            vec![identity(0, 0, 0xA3_0001, "MAPTST1")],
            super::MapData::default(),
        )?;
        engine.advance_to(30_000)?;
        assert_eq!(engine.ident_of(0xA3_0001), *b"MAPTST1\0");
        assert_eq!(engine.ident_of(0x01_02_03), *b"010203\0\0");
        // Setting the position worked restarts the desk with the first controller there.
        engine.set_position(P::HighSe);
        assert_eq!(engine.desk.held_by(4).map(|c| c[0]), Some(b'A'));
        assert_eq!(engine.desk.held_by(1), None);
        engine.set_position(P::LowSe);
        assert_eq!(engine.desk.held_by(4), None);
        assert_eq!(engine.desk.held_by(2).map(|c| c[0]), Some(b'A'));
        Ok(())
    }

    // The counters of a built engine name its report set and its clock: the reports that tie, the earliest report
    // and the pre-roll it needs, the duration and the sample interval.
    // REQ: OA-DEMO-006
    #[test]
    fn a_built_engine_counts_its_report_set_and_names_its_clock() -> Result<(), super::EngineError>
    {
        let mut reports: Vec<super::SyntheticReport> = (-2..=6)
            .map(|k| {
                report(
                    0,
                    k * 5_000,
                    DEN_LAT + 100_000,
                    DEN_LON + 100_000,
                    30_000,
                    2_000,
                    900,
                )
            })
            .collect();
        reports.push(report(
            0,
            0,
            DEN_LAT + 100_000,
            DEN_LON + 100_000,
            30_000,
            2_000,
            900,
        ));
        let engine = recorded_engine(
            reports,
            vec![identity(0, -10_000, 0xA3_0001, "MAPTST1")],
            super::MapData::default(),
        )?;
        let c = engine.counters();
        assert_eq!(c.reports_supplied, 10);
        assert_eq!(c.report_order_ties, 1);
        assert_eq!(c.scenario_start_virtual_ms, 0);
        assert_eq!(c.earliest_report_virtual_ms, -10_000);
        assert_eq!(c.preroll_ms, 10_000);
        assert_eq!(c.scenario_duration_ms, 600_000);
        assert_eq!(c.sample_interval_ms, super::RECORDED_TICK_MS);
        Ok(())
    }

    // The pilot's clock is the session's time since its epoch: a clearance given at 65 s of a session whose epoch is
    // not zero is acted on at 70 s, as it is when the epoch is zero.
    // REQ: OA-DEMO-008
    #[test]
    fn a_clearance_is_acted_on_five_seconds_later_whatever_the_epoch(
    ) -> Result<(), super::EngineError> {
        let config = super::DemoEngineConfig::recorded(
            9,
            600_000,
            1_794_949_800_000_000_000,
            DEN_LAT,
            DEN_LON,
        );
        let mut engine = super::DemoEngine::from_recorded(
            config,
            westbound(40),
            vec![identity(0, 0, 0xA3_0001, "DAL530")],
            super::MapData::default(),
        )?;
        run_to(&mut engine, 1, 65)?;
        engine.render_frame()?;
        type_line(&mut engine, "select a30001")?;
        assert_eq!(engine.response(), "DAL530 120");
        type_line(&mut engine, "heading 180")?;
        assert_eq!(engine.response(), "ACCEPTED");
        run_to(&mut engine, 66, 69)?;
        assert_eq!(engine.response(), "ACCEPTED");
        run_to(&mut engine, 70, 70)?;
        assert_eq!(engine.response(), "DAL530 HEADING 180");
        Ok(())
    }

    // The briefing says the conflict alert runs only once it has run a cycle.
    // REQ: OA-DEMO-013
    #[test]
    fn the_briefing_says_the_conflict_alert_runs_only_after_its_first_cycle(
    ) -> Result<(), super::EngineError> {
        let mut engine = recorded_engine(
            (0..=30_000)
                .step_by(5_000)
                .map(|t| {
                    report(
                        0,
                        t,
                        DEN_LAT + 100_000,
                        DEN_LON + 100_000,
                        30_000,
                        2_000,
                        900,
                    )
                })
                .collect(),
            vec![identity(0, 0, 0xA3_0001, "MAPTST1")],
            super::MapData::default(),
        )?;
        let name = super::desk::controller("BRAVO");
        let before = engine
            .relief_facts(1, name)
            .map_err(|_| super::EngineError::Scenario("facts"))?;
        assert!(!before.ca_running);
        engine.advance_to(30_000)?;
        let after = engine
            .relief_facts(1, name)
            .map_err(|_| super::EngineError::Scenario("facts"))?;
        assert!(after.ca_running);
        assert!(!after.terrain_running);
        Ok(())
    }

    // Before its first cycle the conflict alert's row is the start notice at 8 px, 50 px of the page, and after it the
    // status row is at the same place.
    // REQ: OA-DEMO-014
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn the_conflict_alert_row_is_at_its_place_before_and_after_its_first_cycle(
    ) -> Result<(), super::EngineError> {
        let mut engine = recorded_engine(
            (0..=30_000)
                .step_by(5_000)
                .map(|t| {
                    report(
                        0,
                        t,
                        DEN_LAT + 100_000,
                        DEN_LON + 100_000,
                        30_000,
                        2_000,
                        900,
                    )
                })
                .collect(),
            vec![identity(0, 0, 0xA3_0001, "MAPTST1")],
            super::MapData::default(),
        )?;
        let at_row = |engine: &super::DemoEngine| {
            let l = &engine.display_list.texts;
            (0..l.x.len())
                .filter(|&n| l.x[n] == 8 * 16 && l.y[n] == 50 * 16)
                .count()
        };
        engine.render_frame()?;
        assert_eq!(at_row(&engine), 1);
        engine.advance_to(30_000)?;
        engine.render_frame()?;
        assert_eq!(at_row(&engine), 1);
        Ok(())
    }

    use super::EngineError as E;

    fn refused(
        config: super::DemoEngineConfig,
        reports: Vec<super::SyntheticReport>,
        identities: Vec<super::SlotIdentity>,
    ) -> Option<E> {
        super::DemoEngine::from_recorded(config, reports, identities, super::MapData::default())
            .err()
    }

    fn recorded_config() -> super::DemoEngineConfig {
        super::DemoEngineConfig::recorded(9, 600_000, 0, DEN_LAT, DEN_LON)
    }

    fn level(index: u16, from: i64, to: i64, altitude: i32) -> Vec<super::SyntheticReport> {
        (from..=to)
            .step_by(5_000)
            .map(|t| {
                report(
                    index,
                    t,
                    DEN_LAT + i32::from(index) * 400_000,
                    DEN_LON + t as i32 * 12,
                    altitude,
                    2_000,
                    900,
                )
            })
            .collect()
    }

    // REQ: OA-DEMO-006
    #[test]
    fn the_engine_refuses_recorded_and_ord_settings_that_do_not_belong_together() {
        let recorded = recorded_config();
        let one = level(0, 0, 10_000, 30_000);
        let who = vec![identity(0, 0, 1, "ABC1")];
        let ord = super::DemoEngineConfig::normal_ord(9, 600_000, 0, 5_000, DEN_LAT, DEN_LON);
        // A recorded setting needs the recorded constructor, an identity table and a known slot.
        assert_eq!(
            super::DemoEngine::from_reports(recorded, one.clone()).err(),
            Some(E::Config(
                "recorded traffic needs an identity table and a map"
            ))
        );
        assert_eq!(
            refused(ord, one.clone(), who.clone()),
            Some(E::Config("recorded traffic needs the recorded settings"))
        );
        assert_eq!(
            refused(recorded, one.clone(), vec![]),
            Some(E::Scenario("identity table is empty"))
        );
        assert_eq!(
            refused(recorded, one.clone(), vec![identity(200, 0, 1, "ABC1")]),
            Some(E::Scenario("identity slot exceeds the aircraft limit"))
        );
        assert_eq!(
            refused(recorded, one.clone(), vec![identity(1, 0, 1, "ABC1")]),
            Some(E::Scenario(
                "a report precedes the first identity of its slot"
            ))
        );
        // Limits: zero and over the engine are refused, the engine's own 128 is accepted; the ORD push takes 60 and
        // refuses 61.
        let outside = Some(E::Config("aircraft_limit is outside the engine"));
        let mut limit = recorded;
        limit.aircraft_limit = 0;
        assert_eq!(refused(limit, one.clone(), who.clone()), outside);
        limit.aircraft_limit = super::ENGINE_CAPACITY as u16 + 1;
        assert_eq!(refused(limit, one.clone(), who.clone()), outside);
        limit.aircraft_limit = super::ENGINE_CAPACITY as u16;
        assert_eq!(refused(limit, one.clone(), who.clone()), None);
        let mut ord_limit = ord;
        assert_eq!(ord_limit.aircraft_limit, 60);
        assert!(super::DemoEngine::from_reports(
            ord_limit,
            vec![report(0, 0, DEN_LAT, DEN_LON, 3_000, 2_000, 900)]
        )
        .is_ok());
        ord_limit.aircraft_limit = 61;
        assert_eq!(
            super::DemoEngine::from_reports(ord_limit, one.clone()).err(),
            outside
        );
        // The scan interval is the setting's own.
        let mut slow = recorded;
        slow.sample_interval_ms = 5_000;
        assert_eq!(
            refused(slow, one.clone(), who.clone()),
            Some(E::Config(
                "epoch must align to milliseconds and cadence must match the prepared demo"
            ))
        );
    }

    // REQ: OA-DEMO-006
    #[test]
    fn the_alert_setting_must_be_positive_whole_and_in_range() {
        let one = level(0, 0, 10_000, 30_000);
        let who = vec![identity(0, 0, 1, "ABC1")];
        let positive = Some(E::Config(
            "conflict alert volume and look-ahead must be positive",
        ));
        let whole = Some(E::Config(
            "conflict alert setting must be whole NM (1 to 53), whole feet (200 to 50000) and whole seconds (1 to 240)",
        ));
        let with = |edit: &dyn Fn(&mut super::DemoEngineConfig)| {
            let mut config = recorded_config();
            edit(&mut config);
            refused(config, one.clone(), who.clone())
        };
        assert_eq!(with(&|_| {}), None);
        assert_eq!(with(&|c| c.ca_h_m = 0.0), positive);
        assert_eq!(with(&|c| c.ca_h_m = -1852.0), positive);
        assert_eq!(with(&|c| c.ca_h_m = f64::NAN), positive);
        assert_eq!(with(&|c| c.ca_h_m = f64::INFINITY), positive);
        assert_eq!(with(&|c| c.ca_v_ft = 0.0), positive);
        assert_eq!(with(&|c| c.ca_v_ft = f64::NAN), positive);
        assert_eq!(with(&|c| c.ca_look_ahead_ns = 0), positive);
        assert_eq!(with(&|c| c.ca_look_ahead_ns = -1), positive);
        // Whole numbers only, since the screen says them in whole numbers.
        assert_eq!(with(&|c| c.ca_h_m = 4.5 * 1852.0), whole);
        assert_eq!(with(&|c| c.ca_h_m = 5.0 * 1852.0 + 1.0), whole);
        assert_eq!(with(&|c| c.ca_v_ft = 1000.5), whole);
        assert_eq!(with(&|c| c.ca_look_ahead_ns = 120_500_000_000), whole);
        assert_eq!(with(&|c| c.ca_look_ahead_ns = 500_000_000), whole);
        // The range the line can say and the alert takes: 1 to 53 NM, 200 to 50000 ft, 1 to 240 s, both ends in.
        assert_eq!(with(&|c| c.ca_h_m = 1852.0), None);
        assert_eq!(with(&|c| c.ca_h_m = 53.0 * 1852.0), None);
        assert_eq!(with(&|c| c.ca_h_m = 54.0 * 1852.0), whole);
        assert_eq!(with(&|c| c.ca_v_ft = 200.0), None);
        assert_eq!(with(&|c| c.ca_v_ft = 199.0), whole);
        assert_eq!(with(&|c| c.ca_v_ft = 50_000.0), None);
        assert_eq!(with(&|c| c.ca_v_ft = 50_001.0), whole);
        assert_eq!(with(&|c| c.ca_look_ahead_ns = 1_000_000_000), None);
        assert_eq!(with(&|c| c.ca_look_ahead_ns = 240_000_000_000), None);
        assert_eq!(with(&|c| c.ca_look_ahead_ns = 241_000_000_000), whole);
    }

    // REQ: OA-DEMO-006
    #[test]
    fn a_recorded_demo_that_would_say_what_is_untrue_is_refused() -> Result<(), E> {
        let who = vec![identity(0, 0, 1, "ABC1")];
        // The screen states the altitude floor, so a report below it is refused and one at it is not.
        assert_eq!(
            refused(recorded_config(), level(0, 0, 10_000, 8_975), who.clone()),
            Some(E::Scenario("a report is below the stated altitude floor"))
        );
        assert_eq!(
            refused(recorded_config(), level(0, 0, 10_000, 9_000), who.clone()),
            None
        );
        let mut high = recorded_config();
        high.floor_ft = 9_025;
        assert_eq!(
            refused(high, level(0, 0, 10_000, 9_000), who.clone()),
            Some(E::Scenario("a report is below the stated altitude floor"))
        );
        // It says airline traffic, so each callsign is an airline callsign.
        let text = Some(E::Scenario("identity callsign is not an airline callsign"));
        for bad in [
            "AB1", "ABCDEFG1", "ABC", "ABC12345", "ABC1DEF", "N123AB", "abc1", "ABC 1", "ABC1-2",
            "",
        ] {
            assert_eq!(
                refused(
                    recorded_config(),
                    level(0, 0, 10_000, 30_000),
                    vec![identity(0, 0, 1, bad)]
                ),
                text,
                "{bad:?}"
            );
        }
        for good in [
            "ABC1", "ABCDEF12", "UAL1305", "DAL530", "AAL1AB", "SWA4567X",
        ] {
            let want = if good.len() > 8 { text.clone() } else { None };
            assert_eq!(
                refused(
                    recorded_config(),
                    level(0, 0, 10_000, 30_000),
                    vec![identity(0, 0, 1, good)]
                ),
                want,
                "{good:?}"
            );
        }
        Ok(())
    }

    // REQ: OA-DEMO-006
    #[test]
    fn a_slot_is_reused_only_after_the_tracker_has_dropped_the_old_track() {
        let mut config = recorded_config();
        let drop_ms = config.tracker.drop_after_ns / 1_000_000;
        assert_eq!(drop_ms, 90_000);
        let two = |gap: i64| {
            let mut rows = level(0, 0, 20_000, 30_000);
            let next = 20_000 + gap;
            rows.extend(level(0, next, next + 10_000, 30_000));
            (
                rows,
                vec![identity(0, 0, 1, "ABC1"), identity(0, next, 2, "DEF2")],
            )
        };
        let (rows, who) = two(drop_ms - 1);
        assert_eq!(
            refused(config, rows, who),
            Some(E::Scenario(
                "a slot is reused sooner than the tracker drop time"
            ))
        );
        let (rows, who) = two(drop_ms);
        assert_eq!(refused(config, rows, who), None);
        // The drop time is the setting's own, so a longer one moves the limit.
        config.tracker.drop_after_ns = 120_000_000_000;
        let (rows, who) = two(drop_ms);
        assert!(refused(config, rows, who).is_some());
    }

    // REQ: OA-DEMO-006
    #[test]
    fn one_address_in_two_slots_at_once_is_refused_and_one_after_the_other_is_not() {
        let overlap = refused(
            recorded_config(),
            [
                level(0, 0, 30_000, 30_000),
                level(1, 10_000, 40_000, 30_000),
            ]
            .concat(),
            vec![identity(0, 0, 7, "ABC1"), identity(1, 0, 7, "ABC1")],
        );
        assert_eq!(
            overlap,
            Some(E::Scenario("an address is live in two slots at once"))
        );
        let apart = refused(
            recorded_config(),
            [
                level(0, 0, 30_000, 30_000),
                level(1, 200_000, 230_000, 30_000),
            ]
            .concat(),
            vec![identity(0, 0, 7, "ABC1"), identity(1, 0, 7, "ABC1")],
        );
        assert_eq!(apart, None);
    }

    // REQ: OA-DEMO-006
    #[test]
    fn the_address_lookup_prefers_the_aircraft_that_is_live_now() -> Result<(), E> {
        let mut rows = level(0, 0, 30_000, 30_000);
        if let Some(r) = rows.last_mut() {
            r.flags = 2;
        }
        rows.extend(level(1, 200_000, 260_000, 30_000));
        let mut engine = recorded_engine(
            rows,
            vec![identity(0, 0, 7, "ABC1"), identity(1, 0, 7, "ABC1")],
            super::MapData::default(),
        )?;
        engine.advance_to(20_000)?;
        assert_eq!(
            engine.index_of_address(7),
            Some(0),
            "the one that is reporting now"
        );
        engine.advance_to(250_000)?;
        engine.render_frame()?;
        assert_eq!(
            engine.index_of_address(7),
            Some(1),
            "the exited one is not preferred"
        );
        assert_eq!(engine.index_of_address(99), None);
        Ok(())
    }

    // REQ: OA-DEMO-006
    #[test]
    fn the_identity_table_holds_four_aircraft_per_slot_and_no_more() {
        let rows = |n: usize| {
            let who: Vec<_> = (0..n)
                .map(|k| identity((k % 128) as u16, k as i64 * 1_000, 100 + k as u32, "ABC1"))
                .collect();
            who
        };
        let one = level(0, 0, 10_000, 30_000);
        assert_eq!(
            refused(recorded_config(), one.clone(), rows(513)),
            Some(E::Scenario("identity table exceeds four aircraft per slot"))
        );
        assert_ne!(
            refused(recorded_config(), one, rows(512)),
            Some(E::Scenario("identity table exceeds four aircraft per slot"))
        );
    }

    // REQ: OA-DEMO-006
    #[test]
    fn the_tracker_is_told_eight_seconds_and_drops_after_ninety() -> Result<(), E> {
        let config = recorded_config();
        assert_eq!(config.tracker.expected_interval_ns, 8_000_000_000);
        assert_eq!(config.tracker.init_interval_ns, 8_000_000_000);
        assert_eq!(config.tracker.tick_ns, 1_000_000_000);
        assert_eq!(config.tracker.drop_after_ns, 90_000_000_000);
        assert_eq!(config.tracker.max_tracks, super::ENGINE_CAPACITY);
        // A track reporting every 8 s is confirmed and shown; 89 s after the last report it is still held and
        // 91 s after it is gone.
        let rows = (0..=40_000)
            .step_by(8_000)
            .map(|t| report(0, t, DEN_LAT, DEN_LON + t as i32 * 12, 30_000, 2_000, 900))
            .collect();
        let mut engine = recorded_engine(
            rows,
            vec![identity(0, 0, 5, "ABC1")],
            super::MapData::default(),
        )?;
        engine.advance_to(40_000)?;
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 1);
        engine.advance_to(129_000)?;
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 1, "89 s after the last report");
        engine.advance_to(131_000)?;
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 0, "91 s after the last report");
        Ok(())
    }

    // REQ: OA-DEMO-006
    #[test]
    fn the_last_slot_exits_and_the_third_aircraft_of_a_slot_is_generation_three() -> Result<(), E> {
        let mut rows = level(127, 0, 60_000, 30_000);
        if let Some(r) = rows.last_mut() {
            r.flags = 2;
        }
        rows.extend(level(5, 0, 20_000, 30_000));
        rows.extend(level(5, 150_000, 170_000, 30_000));
        rows.extend(level(5, 300_000, 320_000, 30_000));
        let who = vec![
            identity(127, 0, 0xB0_0127, "ABC127"),
            identity(5, 0, 0xB0_0001, "ABC1"),
            identity(5, 150_000, 0xB0_0002, "ABC2"),
            identity(5, 300_000, 0xB0_0003, "ABC3"),
        ];
        let mut engine = recorded_engine(rows, who, super::MapData::default())?;
        engine.advance_to(50_000)?;
        engine.render_frame()?;
        assert!(engine.target_views.iter().any(|v| v.address == 0xB0_0127));
        engine.advance_to(61_000)?;
        engine.render_frame()?;
        assert!(
            !engine.target_views.iter().any(|v| v.address == 0xB0_0127),
            "the exit flag hides it"
        );
        assert_ne!(engine.exited_aircraft_mask & (1_u128 << 127), 0);
        engine.advance_to(310_000)?;
        engine.render_frame()?;
        let third = engine
            .target_views
            .iter()
            .find(|v| v.address == 0xB0_0003)
            .copied()
            .ok_or(E::Scenario("no third aircraft"))?;
        assert_eq!(third.generation, 3);
        assert_eq!(engine.exited_aircraft_mask & (1_u128 << 5), 0);
        Ok(())
    }

    // REQ: OA-DEMO-006
    #[test]
    fn a_slot_can_be_reused_while_every_other_slot_is_in_use() -> Result<(), E> {
        let mut rows = Vec::new();
        let mut who = Vec::new();
        for slot in 0..128u16 {
            rows.extend(level(slot, 0, 400_000, 30_000 + i32::from(slot) * 25));
            who.push(identity(slot, 0, 0xC0_0000 + u32::from(slot), "ABC1"));
        }
        // Slot 0 is the one reused: its first aircraft leaves at 20 s and the next comes at 200 s.
        rows.retain(|r| r.aircraft_index != 0);
        rows.extend(level(0, 0, 20_000, 30_000));
        rows.extend(level(0, 200_000, 400_000, 30_000));
        who.push(identity(0, 200_000, 0xC0_0999, "DEF2"));
        let mut engine = recorded_engine(rows, who, super::MapData::default())?;
        engine.advance_to(300_000)?;
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 128);
        assert!(engine.target_views.iter().any(|v| v.address == 0xC0_0999));
        assert!(!engine.target_views.iter().any(|v| v.address == 0xC0_0000));
        assert_eq!(engine.counters.targets_refused, 0);
        assert_eq!(engine.counters.ca_work_short, 0);
        Ok(())
    }

    // REQ: OA-DEMO-006
    #[test]
    fn the_alert_volume_has_its_edges_at_five_nm_a_thousand_feet_and_sixty_seconds() -> Result<(), E>
    {
        // Two aircraft side by side at 200 kt, the lateral gap and the vertical gap chosen per case.
        let case = |gap_e7: i32, dz_ft: i32| -> Result<u64, E> {
            let mut rows = Vec::new();
            for t in (0..=60_000).step_by(5_000) {
                rows.push(report(
                    0,
                    t,
                    DEN_LAT,
                    DEN_LON + t as i32 * 12,
                    30_000,
                    2_000,
                    900,
                ));
                rows.push(report(
                    1,
                    t,
                    DEN_LAT + gap_e7,
                    DEN_LON + t as i32 * 12,
                    30_000 + dz_ft,
                    2_000,
                    900,
                ));
            }
            let who = vec![identity(0, 0, 1, "ABC1"), identity(1, 0, 2, "DEF2")];
            let mut engine = recorded_engine(rows, who, super::MapData::default())?;
            engine.advance_to(60_000)?;
            Ok(engine.counters.ca_open_alerts)
        };
        assert_eq!(case(666_000, 0)?, 1, "4 NM apart");
        assert_eq!(case(1_000_000, 0)?, 0, "6 NM apart");
        assert_eq!(case(666_000, 500)?, 1, "500 ft apart");
        assert_eq!(case(666_000, 1_500)?, 0, "1500 ft apart");
        // Closing head on at 400 kt each (about 0.22 NM a second together): the closest approach is a long way ahead
        // at the first look and inside 60 s of it later.
        let closing = |half_gap_e7: i32| -> Result<u64, E> {
            let mut rows = Vec::new();
            for t in (0..=20_000).step_by(5_000) {
                let dx = t as i32 * 24; // 400 kt east or west, in 1e-7 degree of longitude
                rows.push(report(
                    0,
                    t,
                    DEN_LAT,
                    DEN_LON - half_gap_e7 + dx,
                    30_000,
                    4_000,
                    900,
                ));
                rows.push(report(
                    1,
                    t,
                    DEN_LAT + 20_000,
                    DEN_LON + half_gap_e7 - dx,
                    30_000,
                    4_000,
                    2_700,
                ));
            }
            let who = vec![identity(0, 0, 1, "ABC1"), identity(1, 0, 2, "DEF2")];
            let mut engine = recorded_engine(rows, who, super::MapData::default())?;
            engine.advance_to(20_000)?;
            Ok(engine.counters.ca_open_alerts)
        };
        assert_eq!(closing(2_264_000)?, 1, "inside 5 NM in about 50 s");
        assert_eq!(closing(2_732_000)?, 0, "inside 5 NM in about 70 s");
        Ok(())
    }

    // Re-pinned (8 Dec 2026, OA-DSP-149) for block placement: the data blocks stand at the standard leader
    // length and the leader lines run from the symbol to them. The alert and label counts of all seven frames are
    // identical, the 60 minute frame is byte-identical, and in the other six the only pixels that differ are those
    // of block text, leader lines and the map names that yield to a block. Old digest 7be5c954...e9f0.
    // Re-pinned (22 Dec 2026, OA-CA-090): the frames now say that the demo's 3 NM is shown with no
    // eligibility check, in a note and on the setting's row. With neither written the old digest
    // 5a88f5cf...78c7 comes back.
    // REQ: OA-DEMO-006
    #[test]
    fn the_ord_push_frames_keep_their_digest() -> Result<(), super::EngineError> {
        assert_eq!(
            ord_frame_fold()?,
            "1e243c3dba7b8e103321026d58d5d7bceccf5cfb0475900e490a274dae601cd5"
        );
        Ok(())
    }

    /// Types a line and presses Enter, as the page does.
    fn type_line(engine: &mut super::DemoEngine, text: &str) -> Result<(), super::EngineError> {
        for ch in text.bytes() {
            let (usage, shift) = match ch {
                b'a'..=b'z' => (0x04 + u32::from(ch - b'a'), 0),
                b'1'..=b'9' => (0x1e + u32::from(ch - b'1'), 0),
                b'0' => (0x27, 0),
                b' ' => (0x2c, 0),
                b'_' => (0x2d, 1),
                _ => return Err(super::EngineError::Workstation("no key for that character")),
            };
            engine.handle_key(usage, shift, true, false)?;
        }
        engine.handle_key(0x28, 0, true, false)
    }

    /// One westbound airliner at 12,000 ft and 260 kt on a 5 s cadence, `n` reports.
    fn westbound(n: i64) -> Vec<super::SyntheticReport> {
        (0..n)
            .map(|k| {
                report(
                    0,
                    k * 5_000,
                    DEN_LAT,
                    DEN_LON - (k * 5_000) as i32 * 16,
                    12_000,
                    2_600,
                    2_700,
                )
            })
            .collect()
    }

    fn cleared_engine() -> Result<super::DemoEngine, super::EngineError> {
        let who = vec![identity(0, 0, 0xA3_0001, "DAL530")];
        let mut engine = recorded_engine(westbound(40), who, super::MapData::default())?;
        for t in (1..=60).map(|s| s * 1_000) {
            engine.advance_to(t)?;
        }
        engine.render_frame()?;
        Ok(engine)
    }

    fn run_to(
        engine: &mut super::DemoEngine,
        from_s: u64,
        to_s: u64,
    ) -> Result<(), super::EngineError> {
        for s in from_s..=to_s {
            engine.advance_to(s * 1_000)?;
        }
        Ok(())
    }

    // A pilot-reported altitude is taken for an aircraft the surveillance gives no altitude for, and for no other. The cut has
    // none of the first kind (every report has an altitude), so the altitude is taken off the frame's table here.
    // REQ: OA-UI-037
    #[test]
    #[allow(clippy::indexing_slicing, clippy::unwrap_used)]
    fn a_reported_altitude_is_taken_for_an_aircraft_with_no_mode_c_and_is_only_a_note(
    ) -> Result<(), super::EngineError> {
        let mut engine = cleared_engine()?;
        type_line(&mut engine, "select a30001")?;
        type_line(&mut engine, "reported 110")?;
        assert!(
            engine.response.contains("HAS A MODE C ALTITUDE"),
            "{}",
            engine.response
        );
        assert_eq!(engine.reported_altitude_of(0xA3_0001), None);
        // No Mode C: the aircraft's altitude is not known to the display.
        let ix = engine
            .target_views
            .iter()
            .position(|v| v.address == 0xA3_0001)
            .unwrap();
        engine.target_alts[ix] = super::NO_ALT;
        type_line(&mut engine, "reported 110")?;
        assert_eq!(engine.response, "ACCEPTED");
        assert_eq!(engine.reported_altitude_of(0xA3_0001), Some(11_000));
        // Entered again it is the new value, and `ASSIGNED` is the pilot's own clearance, left as it was.
        type_line(&mut engine, "reported 125 dal530")?;
        assert_eq!(engine.reported_altitude_of(0xA3_0001), Some(12_500));
        assert_eq!(engine.counters.pilot_clearances, 0);
        // The flyout of an aircraft with no Mode C offers assigned and reported altitudes, the reported first.
        engine.drawn_aircraft.iter_mut().for_each(|a| {
            a.block = a.block.or(Some([300, 300, 360, 340]));
            a.alt_row = a.block.map(|b| [b[0], b[1] + 10, b[2], b[1] + 20]);
        });
        assert!(engine.open_flyout(super::flyout::Kind::Altitude, 0xA3_0001));
        let view = engine.flyout_view().unwrap();
        let words: Vec<&str> = view.rows.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(&words[..2], ["ASG", "RPT"]);
        assert_eq!(words[2], "UP");
        assert_eq!(words[words.len() - 1], "DOWN");
        assert_eq!(
            engine.choice_entry(0xA3_0001, super::flyout::Choice::Reported(110)),
            "REPORTED 110 DAL530"
        );
        Ok(())
    }

    // REQ: OA-DEMO-008
    #[test]
    fn a_selected_aircraft_flies_the_clearance_and_the_pilot_reads_it_back(
    ) -> Result<(), super::EngineError> {
        let mut engine = cleared_engine()?;
        type_line(&mut engine, "select a30001")?;
        assert_eq!(engine.response, "DAL530 120");
        type_line(&mut engine, "assigned 11000")?;
        assert_eq!(engine.response, "ACCEPTED");
        assert_eq!(engine.counters.pilot_clearances, 1);
        // The pilot answers after its delay, and not before.
        run_to(&mut engine, 61, 64)?;
        assert_eq!(engine.response, "ACCEPTED");
        run_to(&mut engine, 65, 65)?;
        assert_eq!(engine.response, "DAL530 DESCENDING 11000");
        // 1,000 ft at 1,000 ft a minute, less the capture, takes under a minute and a half more.
        run_to(&mut engine, 66, 125)?;
        run_to(&mut engine, 126, 170)?;
        assert_eq!(engine.response, "DAL530 LEVEL 11000");
        let fix = engine
            .pilots
            .first()
            .and_then(Option::as_ref)
            .map(oa_pilot_sim::Pilot::fix);
        assert_eq!(
            fix.map(|f| (f.altitude_ft, f.vertical_rate_fpm)),
            Some((11_000, 0))
        );
        // From the entry on the recorded reports of that aircraft are not used, and the tracker holds
        // the simulated flight: the screen shows 11,000 ft.
        assert!(engine.counters.recorded_reports_replaced > 0);
        assert_eq!(engine.counters.pilot_fixes, 110);
        engine.render_frame()?;
        let (row, _, _) = oa_track_core::tracker_predict(
            &engine.tracker,
            super::synthetic_address(0),
            engine.current_ns,
        )
        .ok_or(super::EngineError::Tracker("no track"))?;
        assert!((row.alt_ft - 11_000.0).abs() < 20.0, "{}", row.alt_ft);
        Ok(())
    }

    // REQ: OA-DEMO-008
    #[test]
    fn heading_speed_and_resume_reach_the_pilot_and_a_refused_entry_says_why(
    ) -> Result<(), super::EngineError> {
        let mut engine = cleared_engine()?;
        type_line(&mut engine, "heading 270")?;
        assert_eq!(engine.response, "REFUSED: SELECT AN AIRCRAFT FIRST");
        type_line(&mut engine, "select a30002")?;
        assert_eq!(engine.response, "REFUSED: NO SUCH AIRCRAFT ON THE SCOPE");
        type_line(&mut engine, "select a30001")?;
        for (line, said) in [
            ("assigned 8999", "REFUSED: ALTITUDE OUTSIDE THE SECTOR"),
            ("assigned 45001", "REFUSED: ALTITUDE OUTSIDE THE SECTOR"),
            ("heading 361", "REFUSED: HEADING REQUIRES 1 TO 360 DEGREES"),
            ("speed 99", "REFUSED: SPEED REQUIRES 100 TO 500 KNOTS"),
            ("resume now", "REFUSED: NO AIRCRAFT NOW ON THE SCOPE"),
            (
                "fly",
                "REFUSED: UNKNOWN ENTRY, AND NO AIRCRAFT FLY ON THE SCOPE",
            ),
            ("fly 1 2", "REFUSED: UNKNOWN OR MALFORMED CONSOLE ACTION"),
            ("ho_offer 1", "REFUSED: NOT IN THIS DEMO BUILD YET"),
        ] {
            type_line(&mut engine, line)?;
            assert_eq!(engine.response, said, "{line}");
        }
        assert_eq!(engine.counters.pilot_clearances, 0);
        assert_eq!(engine.counters.input_command_refused, 10);
        assert!(
            engine.pilots.first().is_some_and(Option::is_none),
            "a refused entry does not take the aircraft off its recording"
        );
        type_line(&mut engine, "heading 180")?;
        type_line(&mut engine, "speed 240")?;
        assert_eq!(engine.counters.pilot_clearances, 2);
        run_to(&mut engine, 61, 70)?;
        assert_eq!(engine.response, "DAL530 HEADING 180, SPEED 240");
        type_line(&mut engine, "resume")?;
        run_to(&mut engine, 71, 76)?;
        assert_eq!(engine.response, "DAL530 PRESENT HEADING");
        assert_eq!(engine.counters.pilot_clearances, 3);
        Ok(())
    }

    // REQ: OA-DEMO-008
    #[test]
    fn the_entry_line_and_the_answer_are_drawn_under_the_scope() -> Result<(), super::EngineError> {
        let mut engine = cleared_engine()?;
        type_line(&mut engine, "select a30001")?;
        for ch in [0x0b, 0x08, 0x04] {
            engine.handle_key(ch, 0, true, false)?;
        }
        engine.render_frame()?;
        let texts: Vec<&str> = (0..engine.display_list.texts.x.len())
            .map(|n| super::text_at(&engine.display_list, n))
            .collect();
        assert!(texts.contains(&"> HEA|"), "{texts:?}");
        // The answer to the selection is the callsign, the altitude and no hex address, and the header says it too.
        assert!(texts.contains(&"DAL530 120"), "{texts:?}");
        assert!(texts.contains(&"SELECT DAL530 120"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.starts_with("SELECT FLT")),
            "{texts:?}"
        );
        Ok(())
    }

    // REQ: OA-DEMO-008
    #[test]
    fn the_same_entries_give_the_same_frames() -> Result<(), super::EngineError> {
        let fly = || -> Result<([u8; 32], super::EngineCounters), super::EngineError> {
            let mut engine = cleared_engine()?;
            type_line(&mut engine, "select a30001")?;
            type_line(&mut engine, "assigned 10500")?;
            run_to(&mut engine, 61, 90)?;
            type_line(&mut engine, "heading 200")?;
            run_to(&mut engine, 91, 130)?;
            let frame = engine.render_frame()?;
            Ok((frame.pixel_digest, frame.counters))
        };
        assert_eq!(fly()?, fly()?);
        Ok(())
    }

    // REQ: OA-DEMO-008
    #[test]
    fn a_slot_taken_by_the_next_aircraft_ends_the_simulated_flight(
    ) -> Result<(), super::EngineError> {
        let mut rows = westbound(13);
        // The next aircraft of the slot, 120 s after the first one's last report, 30 km away.
        rows.extend((0..8).map(|k| {
            report(
                0,
                180_000 + k * 5_000,
                DEN_LAT + 3_000_000,
                DEN_LON,
                20_000,
                2_000,
                900,
            )
        }));
        let who = vec![
            identity(0, 0, 0xA3_0001, "DAL530"),
            identity(0, 180_000, 0xA3_0002, "UAL77"),
        ];
        let mut engine = recorded_engine(rows, who, super::MapData::default())?;
        run_to(&mut engine, 1, 60)?;
        engine.render_frame()?;
        type_line(&mut engine, "select a30001")?;
        type_line(&mut engine, "heading 90")?;
        run_to(&mut engine, 61, 179)?;
        assert!(
            engine.pilots.first().is_some_and(Option::is_some),
            "it flies until the slot is taken"
        );
        run_to(&mut engine, 180, 200)?;
        assert!(engine.pilots.first().is_some_and(Option::is_none));
        engine.render_frame()?;
        assert_eq!(engine.target_views.len(), 1);
        assert_eq!(
            engine.target_views.first().map(|v| v.address),
            Some(0xA3_0002)
        );
        Ok(())
    }

    fn session_on_one_flight() -> Result<super::script::Session, super::EngineError> {
        let who = vec![identity(0, 0, 0xA3_0001, "DAL530")];
        let engine = recorded_engine(westbound(40), who, super::MapData::default())?;
        let mut session = super::script::Session::new(engine, None)?;
        session.run_to(60_000)?;
        Ok(session)
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_line_with_an_untypable_character_is_refused_whole_and_the_next_entry_works(
    ) -> Result<(), super::EngineError> {
        let mut session = session_on_one_flight()?;
        session.enter("select a30001")?;
        assert_eq!(session.engine().response, "DAL530 120");
        let before = session.engine().counters;
        for line in [
            "assigned 11000.",
            ".assigned 11000",
            "assigned. 11000",
            "assigned 11000;",
            "assigned 11000\u{e9}",
            "assigned\t11000",
            "-",
        ] {
            assert!(session.enter(line).is_err(), "{line}");
            // Nothing was typed, nothing was submitted, nothing was drawn and nothing was logged.
            let engine = session.engine();
            assert_eq!(engine.line.len(), 0, "{line}");
            assert_eq!(engine.counters, before, "{line}");
            assert_eq!(engine.response, "DAL530 120", "{line}");
            assert_eq!(session.log().entries.len(), 1, "{line}");
        }
        session.enter("assigned 11000")?;
        assert_eq!(session.engine().response, "ACCEPTED");
        assert_eq!(session.engine().counters.pilot_clearances, 1);
        assert_eq!(session.log().entries.len(), 2);
        Ok(())
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_session_keeps_the_most_entries_a_log_holds_and_refuses_one_more(
    ) -> Result<(), super::EngineError> {
        use super::script::MAX_LOG_ENTRIES;
        let mut session = session_on_one_flight()?;
        session.pad_log(MAX_LOG_ENTRIES - 2);
        session.enter("select a30001")?;
        assert_eq!(session.log().entries.len(), MAX_LOG_ENTRIES - 1);
        session.enter("")?;
        assert_eq!(session.log().entries.len(), MAX_LOG_ENTRIES);
        let frames = session.engine().counters.frames_rendered;
        assert_eq!(
            session.enter(""),
            Err(super::EngineError::Workstation(
                "input log has more entries than a session keeps"
            ))
        );
        assert_eq!(session.log().entries.len(), MAX_LOG_ENTRIES);
        assert_eq!(session.engine().counters.frames_rendered, frames);
        // The log it holds is one that encodes and reads back.
        let log = session.log();
        let bytes = log.encode().map_err(super::EngineError::Workstation)?;
        assert_eq!(super::script::InputLog::decode(&bytes), Ok(log));
        Ok(())
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_log_with_too_many_entries_is_refused_before_a_replay_starts(
    ) -> Result<(), super::EngineError> {
        use super::script::{InputLog, Session, MAX_LOG_ENTRIES};
        let who = vec![identity(0, 0, 0xA3_0001, "DAL530")];
        let log = |n: usize| InputLog {
            entries: (0..n).map(|_| (0, String::new())).collect(),
            end_ms: 0,
        };
        let engine = recorded_engine(westbound(40), who, super::MapData::default())?;
        assert!(matches!(
            Session::replay(engine, None, &log(MAX_LOG_ENTRIES + 1)),
            Err(super::EngineError::Workstation(
                "input log has more entries than a session keeps"
            ))
        ));
        Ok(())
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_flight_no_handoff_has_given_to_this_position_cannot_be_offered(
    ) -> Result<(), super::EngineError> {
        let mut engine = cleared_engine()?;
        type_line(&mut engine, "select a30001")?;
        // No entry: not held by this position, so not offered, and the refusal says so.
        type_line(&mut engine, "ho_offer west")?;
        assert_eq!(engine.response, "REFUSED: YOU DO NOT HOLD THAT FLIGHT");
        assert_eq!(engine.handoff_of(0xA3_0001), None);
        // A neighbour holds it and offers it: accepted, it is ours, and then it can be offered.
        engine.script_hold(0xA3_0001, super::DemoUnit::North)?;
        engine.script_offer(0xA3_0001)?;
        type_line(&mut engine, "ho_offer south")?;
        assert_eq!(
            engine.response,
            "REFUSED: DAL530 NOT OWNED BY THIS POSITION. NORTH OFFERED IT. ENTER DAL530 TO ACCEPT"
        );
        type_line(&mut engine, "ho_accept north")?;
        assert_eq!(engine.response, "ACCEPTED");
        type_line(&mut engine, "ho_offer south")?;
        assert_eq!(engine.response, "OFFERED TO SOUTH. SOUTH TAKES IT IN 10 S");
        Ok(())
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_handoff_to_a_unit_that_is_not_a_neighbour_is_refused_by_name_and_a_number_is_not_the_demos(
    ) -> Result<(), super::EngineError> {
        let mut engine = cleared_engine()?;
        type_line(&mut engine, "select a30001")?;
        engine.script_hold(0xA3_0001, super::DemoUnit::West)?;
        engine.script_offer(0xA3_0001)?;
        let refusals = engine.counters.input_command_refused;
        for line in [
            "ho_offer middle",
            "ho_accept middle",
            "ho_offer weste",
            "ho_accept 1x",
        ] {
            type_line(&mut engine, line)?;
            assert_eq!(
                engine.response, "REFUSED: HANDOFF UNIT MUST BE WEST, EAST, NORTH OR SOUTH",
                "{line}"
            );
        }
        assert_eq!(engine.counters.input_command_refused, refusals + 4);
        // Nothing changed: the flight is still offered by WEST, and the console's number is as it was.
        assert_eq!(
            engine.handoff_of(0xA3_0001),
            Some(super::Handoff::OfferedToUs(super::DemoUnit::West))
        );
        type_line(&mut engine, "ho_accept 2")?;
        assert_eq!(engine.response, "REFUSED: NOT IN THIS DEMO BUILD YET");
        type_line(&mut engine, "ho_accept west")?;
        assert_eq!(engine.response, "ACCEPTED");
        Ok(())
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_neighbours_acceptance_and_a_pilots_readback_in_one_second_are_both_kept(
    ) -> Result<(), super::EngineError> {
        let mut engine = cleared_engine()?;
        engine.script_hold(0xA3_0001, super::DemoUnit::West)?;
        engine.script_offer(0xA3_0001)?;
        assert_eq!(engine.response, "DAL530 HANDOFF OFFERED BY WEST");
        type_line(&mut engine, "select a30001")?;
        type_line(&mut engine, "ho_accept west")?;
        // Offered at 60 s, EAST takes it at 70 s.
        type_line(&mut engine, "ho_offer east")?;
        assert_eq!(
            (engine.earlier_response(), engine.response()),
            ("ACCEPTED", "OFFERED TO EAST. EAST TAKES IT IN 10 S")
        );
        run_to(&mut engine, 61, 65)?;
        // Cleared at 65 s, the pilot acts at 70 s: the same second.
        type_line(&mut engine, "heading 180")?;
        run_to(&mut engine, 66, 69)?;
        assert_eq!(engine.response(), "ACCEPTED");
        run_to(&mut engine, 70, 70)?;
        assert_eq!(engine.response(), "DAL530 HANDOFF ACCEPTED BY EAST");
        assert_eq!(engine.earlier_response(), "DAL530 HEADING 180");
        // Both are drawn.
        engine.render_frame()?;
        let texts: Vec<&str> = (0..engine.display_list.texts.x.len())
            .map(|n| super::text_at(&engine.display_list, n))
            .collect();
        assert!(
            texts.contains(&"DAL530 HANDOFF ACCEPTED BY EAST"),
            "{texts:?}"
        );
        assert!(texts.contains(&"DAL530 HEADING 180"), "{texts:?}");
        // Another line moves them up by one: the readback goes.
        type_line(&mut engine, "select a30001")?;
        assert_eq!(engine.earlier_response(), "DAL530 HANDOFF ACCEPTED BY EAST");
        assert_eq!(engine.response(), "DAL530 120");
        Ok(())
    }

    // The selection and command text of the product moves into the header band; other text on its layer stays.
    // REQ: OA-DEMO-012
    #[test]
    fn the_selection_text_moves_up_into_the_header_band_and_other_text_stays(
    ) -> Result<(), super::DisplayError> {
        use oa_display::core::interaction::LAYER_INTERACTION;
        use oa_display::core::list::{list_new, push_text, ListCaps, ALIGN_LEFT};
        let caps = ListCaps {
            lines: 0,
            circles: 0,
            texts: 4,
            text_bytes: 128,
            rects: 0,
            polylines: 0,
            poly_vertices: 0,
        };
        let mut list = list_new(caps)?;
        for (y, text) in [
            (60, "CA ACTIVE"),
            (200, "SELECT FLT A43B91"),
            (214, "CMD NONE"),
        ] {
            push_text(
                &mut list,
                (1100 * 16, y * 16),
                9,
                ALIGN_LEFT,
                1,
                LAYER_INTERACTION,
                text,
            )?;
        }
        lift_interaction_text(&mut list);
        assert_eq!(list.texts.y, [60 * 16, 22 * 16, 36 * 16]);
        assert_eq!(list.texts.x, [1100 * 16, 640 * 16, 640 * 16]);
        Ok(())
    }

    // A position owns the aircraft of its band inside its ring, and the two halves of the ring cover it between them.
    // REQ: OA-DEMO-012
    #[test]
    fn a_position_has_its_band_and_a_ring_decides_what_is_inside() {
        assert_eq!(SectorPosition::LowNw.band_ft(), (9_000, 23_999));
        assert_eq!(SectorPosition::HighSe.band_ft(), (24_000, 45_000));
        assert!(SectorPosition::LowNw.north_west() && !SectorPosition::HighSe.north_west());
        let square = [(0, 0), (0, 100), (100, 100), (100, 0), (0, 0)];
        assert!(point_in_ring(&square, 50, 50));
        assert!(!point_in_ring(&square, 150, 50));
        assert!(!point_in_ring(&square, 50, 150));
    }

    /// A ring of 0.02 degrees around the demo's centre, and a recorded engine with it and one aircraft outside it,
    /// level at `altitude_ft`, `n` aircraft in all.
    fn filtered_engine(altitudes: &[i32]) -> Result<super::DemoEngine, super::EngineError> {
        let ring = vec![
            (DEN_LAT - 200_000, DEN_LON - 200_000),
            (DEN_LAT - 200_000, DEN_LON + 200_000),
            (DEN_LAT + 200_000, DEN_LON + 200_000),
            (DEN_LAT + 200_000, DEN_LON - 200_000),
            (DEN_LAT - 200_000, DEN_LON - 200_000),
        ];
        let map = super::MapData {
            sector: ring,
            ..super::MapData::default()
        };
        let mut reports = Vec::new();
        let mut identities = Vec::new();
        for (n, &alt) in altitudes.iter().enumerate() {
            let index = n as u16;
            for t in (0..=30_000).step_by(5_000) {
                // Well outside the ring, to the north.
                reports.push(report(
                    index,
                    t,
                    DEN_LAT + 5_000_000,
                    DEN_LON + 2_000_000 * n as i32,
                    alt,
                    2_000,
                    0,
                ));
            }
            identities.push(identity(
                index,
                0,
                0xA3_0001 + u32::from(index),
                &format!("MAPTST{n}"),
            ));
        }
        recorded_engine(reports, identities, map)
    }

    // The filter admits its limits, and not a foot beyond them (JO 7110.65BB 5-13-5: stratum plus 1,200 ft).
    // REQ: OA-DSP-153
    #[test]
    fn the_altitude_filter_draws_one_foot_inside_its_limits_and_not_one_foot_outside(
    ) -> Result<(), super::EngineError> {
        let engine = filtered_engine(&[10_000])?;
        assert_eq!(engine.altitude_filter().lower_ft(), 7_800);
        assert_eq!(engine.altitude_filter().upper_ft(), 25_200);
        let far = (DEN_LAT + 5_000_000, DEN_LON);
        let drawn = |alt| engine.drawn_by_altitude(7, 0xFFFF, far.0, far.1, alt);
        assert!(drawn(7_800));
        assert!(!drawn(7_799));
        assert!(drawn(25_200));
        assert!(!drawn(25_201));
        // An aircraft with no altitude is never filtered.
        assert!(drawn(super::NO_ALT));
        Ok(())
    }

    // What an aircraft's position owns, is handed, has selected or is alerted on is drawn at any altitude.
    // REQ: OA-DSP-153
    #[test]
    fn an_owned_aircraft_is_drawn_whatever_the_filter_says() -> Result<(), super::EngineError> {
        let mut engine = filtered_engine(&[10_000])?;
        let far = (DEN_LAT + 5_000_000, DEN_LON);
        // Inside the ring and the band, at an altitude the entry has taken out of the filter.
        engine.position.floor_ft = 20_000;
        engine.position.ceiling_ft = 21_000;
        assert!(engine.drawn_by_altitude(1, 0xAAA, DEN_LAT, DEN_LON, 12_000));
        assert!(
            !engine.drawn_by_altitude(1, 0xAAA, DEN_LAT, DEN_LON, 30_000),
            "above the band"
        );
        assert!(
            !engine.drawn_by_altitude(1, 0xAAA, far.0, far.1, 12_000),
            "outside the ring"
        );
        // A handoff, owned or not, is in the list and is drawn.
        engine
            .ownership
            .push(oa_display::core::traffic::BlockOwnership {
                address: 0xAAA,
                owner: oa_display::core::traffic::Ownership::NotOwned,
            });
        assert!(engine.drawn_by_altitude(1, 0xAAA, far.0, far.1, 40_000));
        assert!(!engine.drawn_by_altitude(1, 0xBBB, far.0, far.1, 40_000));
        Ok(())
    }

    // The hidden aircraft are counted, and an entry changes the limits and the status says them.
    // REQ: OA-DSP-153
    #[test]
    fn hidden_aircraft_are_counted_and_the_filter_entry_changes_the_limits(
    ) -> Result<(), super::EngineError> {
        let mut engine = filtered_engine(&[10_000, 25_200, 25_300, 40_000])?;
        engine.advance_to(30_000)?;
        engine.render_frame()?;
        assert_eq!(engine.counters().altitude_filtered, 2);
        assert_eq!(engine.target_views.len(), 2);
        let said = engine.frame_texts();
        assert!(
            said.iter().any(|t| t.ends_with("ALT FILTER 078-252")),
            "{said:?}"
        );
        type_line(&mut engine, "filter 100 300")?;
        assert_eq!(engine.response, "ALT FILTER 100-300");
        engine.render_frame()?;
        assert_eq!(engine.counters().altitude_filtered, 1);
        assert_eq!(engine.target_views.len(), 3);
        assert!(engine
            .frame_texts()
            .iter()
            .any(|t| t.ends_with("ALT FILTER 100-300")));
        type_line(&mut engine, "filter 300 100")?;
        assert!(
            engine.response.starts_with("REFUSED"),
            "{}",
            engine.response
        );
        assert_eq!(engine.altitude_filter().lower_ft(), 10_000);
        Ok(())
    }

    // A position starts with the filter of its stratum, and a view that fits its half of the ring.
    // REQ: OA-DSP-153
    #[test]
    fn each_position_starts_with_the_filter_of_its_stratum() -> Result<(), super::EngineError> {
        let mut engine = filtered_engine(&[10_000])?;
        for (position, limits) in [
            (SectorPosition::LowNw, (7_800, 25_200)),
            (SectorPosition::LowSe, (7_800, 25_200)),
            (SectorPosition::HighNw, (22_800, 47_200)),
            (SectorPosition::HighSe, (22_800, 47_200)),
        ] {
            engine.set_position(position);
            let f = engine.altitude_filter();
            assert_eq!((f.lower_ft(), f.upper_ft()), limits, "{position:?}");
        }
        Ok(())
    }

    // The recorded demo's frame is square.
    // REQ: OA-DSP-154
    #[test]
    fn the_recorded_frame_is_square() -> Result<(), super::EngineError> {
        let engine = filtered_engine(&[10_000])?;
        assert_eq!(engine.frame_spec.width, engine.frame_spec.height);
        assert_eq!(engine.frame_spec.width, super::SCOPE_FRAME_PX);
        Ok(())
    }
}

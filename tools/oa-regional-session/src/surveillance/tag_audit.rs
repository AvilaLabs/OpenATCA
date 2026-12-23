//! Tag association audit (row w2-54, OA-REG-085). Shell (B1, B7).
//!
//! Measures, on the frames a session draws, whether every data block is on the aircraft it names.
//! The truth is the recorded report stream: an ADS-B report carries its ICAO address, so the
//! identity a block may show for an address is the address in hex or the callsign of that
//! address's own newest position report, never another address's. The rules, in the order they are
//! applied to each drawn block of each frame:
//!
//! * Misassociation. The identity row of the block names an aircraft other than the block's own
//!   address (it is neither the address in hex nor the callsign of the address's newest report and
//!   not one the address ever reported), or the target symbol lies more than the position
//!   tolerance from where the address's own newest report puts the aircraft at the frame time
//!   (the report moved on by its own velocity), or the address has no report at all.
//! * Swap. Two blocks of one frame exchange identities: each shows the other's identity, or each
//!   target lies where the other address's report puts the aircraft and not where its own does.
//!   Both blocks count once as a swap and not as misassociations.
//! * Drift. The block is detached from its symbol: its text lies more than [`ATTACH_PX`] from the
//!   symbol centre and no leader line runs from the symbol (starting inside the target's own
//!   symbol box) to the block (its far end within [`LEADER_END_PX`] of the text box); a block
//!   nearer than that is detached too when a leader line leaves its symbol and does not end at
//!   it. Or the block shows a stale identity: a callsign the address once reported but not its
//!   newest report's, which is what a track restart leaves behind; or it shows the address in hex
//!   while the address's report at the time of the track's last update carried a callsign.
//!   A block hidden by the declutter is drifted when its own leader line is still on the frame, the
//!   one the traffic build recorded or the one the declutter drew for it.
//!
//! A block that shows no identity row (an altitude-only block) is checked for drift and position
//! only. Nothing here changes a frame, a hash or a decision.
use super::{text_at, text_row_bounds, tracker_last_update_ns, Surveillance};
use crate::input::{EventKind, NormalizedEvent, SourceKind};
use oa_display::core::font::TextBounds;
use oa_display::core::project::project;
use oa_display::core::text::{text_new, text_str};
use oa_display::core::traffic::{
    block_alert, block_leader, block_span, ident_text, is_alert_tag, is_tag_line, targets_columns,
    without_more_mark, LAYER_LEADER, T_COAST, T_CS_CONFLICT, T_IDENTITY_UNCONFIRMED,
    T_MOVE_UNCONFIRMED, T_UNCERTAIN, UNKNOWN_OWNER_MARK,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

mod flash_split;
pub use flash_split::Altitude;
use flash_split::{altitude_drawn, FlashSplit};

const NS_PER_S: i64 = 1_000_000_000;
/// Nautical miles in one degree of latitude.
const NM_PER_DEG: f64 = 60.0;
/// Millimetres in a nautical mile.
const MM_PER_NM: f64 = 1_852_000.0;
/// How far a target symbol may lie from its address's newest report, carried to the frame time by
/// the report's velocity, nautical miles.
pub const POSITION_TOLERANCE_NM: f64 = 1.0;
/// What each second of the report's age adds to the tolerance (a turn or a speed change the
/// velocity did not carry), nautical miles.
pub const POSITION_AGE_GROWTH_NM_PER_S: f64 = 0.03;
/// What each second of age adds more when the report carries no velocity: the aircraft may have
/// flown on at up to 600 knots, nautical miles.
pub const NO_VELOCITY_GROWTH_NM_PER_S: f64 = 600.0 / 3600.0;
/// Reports of one address this far apart in speed cannot be one aircraft, knots.
pub const IMPOSSIBLE_KT: f64 = 1500.0;
/// ... and at least this far apart, nautical miles (nearer reports are noise in their times).
pub const IMPOSSIBLE_MIN_NM: f64 = 1.0;
/// A report older than this at the frame time is not used to check the position, seconds.
pub const POSITION_MAX_AGE_S: i64 = 20;
/// Text within this many pixels of the symbol centre is attached without a leader line (the
/// longest leader ends 30 px out).
pub const ATTACH_PX: i32 = 32;
/// A leader line ends within this many pixels of the block's text box.
pub const LEADER_END_PX: i32 = 8;
/// The target flags that mark a track in doubt on the display.
const DOUBT_FLAGS: u16 = T_COAST | T_UNCERTAIN | T_MOVE_UNCONFIRMED | T_IDENTITY_UNCONFIRMED;
/// Upper edges of the distance buckets, pixels; the last bucket is everything beyond.
pub const DISTANCE_EDGES_PX: [i32; 5] = [32, 60, 100, 170, 330];
/// The source time and callsign of one report.
type RecentReport = (i64, Option<[u8; 8]>);
/// Reports kept per address for the callsign its track had taken.
const RECENT_REPORTS: usize = 6;
/// Examples kept per class.
pub const EXAMPLES: usize = 5;

/// The newest position report of one address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Report {
    source_ns: i64,
    lat_e7: i32,
    lon_e7: i32,
    /// East and north velocity, mm/s, when the report carries one.
    velocity: Option<(i32, i32)>,
    callsign: Option<[u8; 8]>,
    /// The report this one replaced: its source time and position.
    prev: Option<(i64, i32, i32)>,
    /// The source time of the address's newest report that carried a callsign.
    call_ns: Option<i64>,
    /// The report's own position noise, one sigma per axis, metres.
    sigma_m: u32,
}

/// What the recorded reports say about every address so far.
#[derive(Debug, Default)]
pub struct Book {
    newest: BTreeMap<u32, Report>,
    /// The source time and callsign of each address's newest reports, oldest first, at most
    /// [`RECENT_REPORTS`]: what the address had reported when its track last took a report.
    recent: BTreeMap<u32, Vec<RecentReport>>,
    /// Every callsign an address has reported.
    history: BTreeMap<u32, BTreeSet<[u8; 8]>>,
    /// Reports of one address too far from its previous report to be one aircraft (more than
    /// [`IMPOSSIBLE_KT`] over a gap of up to a minute): the address, the receipt time of the
    /// later report, its source time, the distance and the speed that implies.
    jumps: Vec<(u32, i64, f64, f64)>,
    jump_addresses: BTreeSet<u32>,
    jump_total: u64,
    /// Surveillance position reports taken, and those carrying a callsign.
    reports: u64,
    with_callsign: u64,
}

impl Book {
    /// Takes one input event; only surveillance position reports count.
    pub fn note(&mut self, event: &NormalizedEvent) {
        let EventKind::Position {
            latitude_e7,
            longitude_e7,
            east_mmps,
            north_mmps,
            track_callsign,
            accuracy,
            ..
        } = event.kind
        else {
            return;
        };
        if event.source != SourceKind::Surveillance {
            return;
        }
        let address = event.identity.aircraft_address;
        self.reports += 1;
        self.with_callsign += u64::from(track_callsign.is_some());
        if let Some(callsign) = track_callsign {
            self.history.entry(address).or_default().insert(callsign);
        }
        let report = Report {
            source_ns: event.source_ns,
            lat_e7: latitude_e7,
            lon_e7: longitude_e7,
            velocity: accuracy.has_velocity.then_some((east_mmps, north_mmps)),
            callsign: track_callsign,
            prev: None,
            call_ns: track_callsign.map(|_| event.source_ns),
            sigma_m: accuracy.pos_sigma_mm / 1000,
        };
        let recent = self.recent.entry(address).or_default();
        match recent.iter_mut().find(|(ns, _)| *ns == event.source_ns) {
            Some((_, callsign)) => *callsign = callsign.or(track_callsign),
            None => {
                recent.push((event.source_ns, track_callsign));
                recent.sort_by_key(|&(ns, _)| ns);
                if recent.len() > RECENT_REPORTS {
                    recent.remove(0);
                }
            }
        }
        let held = self.newest.get(&address).copied();
        if held.is_some_and(|held| held.source_ns > report.source_ns) {
            return;
        }
        // Two reports of one instant are one fix: the callsign either carried is the address's.
        let report = match held {
            Some(held) if held.source_ns == report.source_ns => Report {
                callsign: report.callsign.or(held.callsign),
                call_ns: report.call_ns.or(held.call_ns),
                ..report
            },
            Some(held) => Report {
                call_ns: report.call_ns.or(held.call_ns),
                ..report
            },
            None => report,
        };
        if let Some(held) = held {
            self.note_jump(address, &held, &report, event.receipt_ns);
        }
        let prev = held.map(|h| (h.source_ns, h.lat_e7, h.lon_e7));
        self.newest.insert(address, Report { prev, ..report });
    }

    fn note_jump(&mut self, address: u32, was: &Report, now: &Report, receipt_ns: i64) {
        let dt_ns = now.source_ns - was.source_ns;
        if dt_ns <= 0 || dt_ns > 60 * NS_PER_S {
            return;
        }
        let (east, north) = offset_nm((was.lat_e7, was.lon_e7), (now.lat_e7, now.lon_e7));
        let nm = oa_math::hypot(east, north);
        let kt = nm / (dt_ns as f64 * 1e-9 / 3600.0);
        if kt > IMPOSSIBLE_KT && nm >= IMPOSSIBLE_MIN_NM {
            self.jump_addresses.insert(address);
            if self.jumps.len() < EXAMPLES {
                self.jumps.push((address, receipt_ns, nm, kt));
            }
            self.jump_total += 1;
        }
    }

    /// Reports that put one address two places no aircraft could have flown between, and the
    /// distinct addresses.
    pub fn jump_counts(&self) -> (u64, usize) {
        (self.jump_total, self.jump_addresses.len())
    }

    /// The callsign the newest report of `address` at or before `track_ns` carried (none when it
    /// carried none); `None` when no report that old is kept.
    fn callsign_at(&self, address: u32, track_ns: i64) -> Option<Option<[u8; 8]>> {
        self.recent
            .get(&address)?
            .iter()
            .rev()
            .find(|&&(ns, _)| ns <= track_ns)
            .map(|&(_, callsign)| callsign)
    }

    /// Addresses with a report.
    pub fn addresses(&self) -> usize {
        self.newest.len()
    }
}

/// What each class of finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// The identity row names another aircraft.
    WrongIdentity,
    /// The target is not where its address's report puts the aircraft.
    WrongPosition,
    /// The same, for a track the display already marks in doubt (coasting, uncertain, movement or
    /// identity unconfirmed).
    PositionInDoubt,
    /// The same, for an address whose own reports jump between places no aircraft could fly
    /// between: two aircraft appear to share the address.
    SharedAddress,
    /// The address has no report.
    NoReport,
    /// Two blocks exchanged identities or positions.
    Swap,
    /// The block is detached from its symbol.
    Detached,
    /// The block shows a callsign its address reported earlier but not in its newest report.
    Stale,
    /// The block lies farther from its symbol than the longest leader line allows.
    TooFar,
    /// A block the declutter hid still has a leader line on the frame.
    HiddenLeader,
    /// The block shows the address in hex, though the reports its track had taken carry a callsign.
    NoCallsign,
}

impl Class {
    const ALL: [Class; 11] = [
        Class::WrongIdentity,
        Class::WrongPosition,
        Class::PositionInDoubt,
        Class::SharedAddress,
        Class::NoReport,
        Class::Swap,
        Class::Detached,
        Class::Stale,
        Class::TooFar,
        Class::HiddenLeader,
        Class::NoCallsign,
    ];

    /// The measure the class belongs to.
    pub fn measure(self) -> &'static str {
        match self {
            Class::WrongIdentity
            | Class::WrongPosition
            | Class::PositionInDoubt
            | Class::SharedAddress
            | Class::NoReport => "misassociation",
            Class::Swap => "swap",
            Class::Detached
            | Class::Stale
            | Class::TooFar
            | Class::HiddenLeader
            | Class::NoCallsign => "drift",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Class::WrongIdentity => "identity names another aircraft",
            Class::WrongPosition => "target away from its address's report, not marked in doubt",
            Class::PositionInDoubt => "target away from its address's report, marked in doubt",
            Class::SharedAddress => "target away from its report, the address's reports jump",
            Class::NoReport => "address has no report",
            Class::Swap => "two blocks exchanged",
            Class::Detached => "block detached from its symbol",
            Class::Stale => "stale callsign",
            Class::TooFar => "block farther from its symbol than the leader cap",
            Class::HiddenLeader => "leader line of a hidden block",
            Class::NoCallsign => "address shown, the reports carry a callsign",
        }
    }
}

/// One finding kept as an example. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Example {
    pub second: i64,
    pub receipt_ns: i64,
    pub address: u32,
    pub text: String,
}

#[derive(Debug, Default)]
struct Tally {
    blocks: u64,
    addresses: BTreeSet<u32>,
    examples: Vec<Example>,
}

/// The counts of a run. A7.2: cold struct.
#[derive(Debug, Default)]
pub struct Audit {
    first_ns: Option<i64>,
    pub frames: u64,
    /// Targets looked at, those whose block drew an identity row, those whose track identity was
    /// checked and, of those, the ones that carry a callsign.
    pub targets: u64,
    pub identity_rows: u64,
    pub identity_columns: u64,
    pub columns_with_callsign: u64,
    /// Blocks drawn, hidden by the declutter, and symbol-only targets (no block rows at all).
    pub blocks_drawn: u64,
    pub blocks_hidden: u64,
    pub symbol_only: u64,
    /// Drawn blocks by the distance of their text from the symbol, in the buckets of
    /// [`DISTANCE_EDGES_PX`] and one beyond the last.
    distances: [u64; 6],
    /// Detached blocks whose symbol still has a leader line that does not end at them.
    detached_with_leader: u64,
    /// Leader lines drawn, those that run through another block's box and the pairs of leader
    /// lines that cross each other, counted on every frame.
    leaders_drawn: u64,
    pub crossings_block: u64,
    pub crossings_leader: u64,
    /// The same for each half of the flash, the aircraft in an alert apart from the others.
    split: FlashSplit,
    tallies: BTreeMap<Class, Tally>,
}

/// One displayed target as the frame drew it. A7.2: cold struct.
#[derive(Clone, Debug)]
pub struct Drawn {
    pub address: u32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// The symbol centre, 1/16 pixel.
    pub centre: (i32, i32),
    /// The text of the block's identity row ([`identity_row`]) and the box of all its visible rows;
    /// none when the block is not drawn.
    pub first_row: Option<String>,
    pub bounds: Option<TextBounds>,
    /// The callsign the track carries into the target columns, and whether two were heard at one
    /// instant (the block then shows the address). All zero when the track has none.
    pub column_callsign: [u8; 8],
    pub column_conflict: bool,
    /// The target's `T_*` flags, the age of its newest measurement, seconds, and its 95 % radius,
    /// metres (for the examples).
    pub flags: u16,
    pub meas_age_s: u16,
    pub r95_m: f32,
    /// The source time of the track's newest update: what the track has taken of its address's
    /// reports (the tracker holds the newest ones back a moment to put them in order).
    pub track_ns: i64,
    /// The leader line the traffic build recorded for this block, as it is now, and the rows of the
    /// block with their text lengths (for the examples).
    pub own_leader: Option<Leader>,
    pub rows_seen: String,
    /// The target has no block rows at all (a symbol-only target).
    pub no_rows: bool,
    /// The aircraft holds an alert, shown or out with the flash: the placer does not hold its block
    /// to the leader cap.
    pub alerted: bool,
    /// What the frame drew of its altitude.
    pub altitude: Altitude,
}

/// A leader line, 1/16 pixel.
pub type Leader = (i32, i32, i32, i32);

/// The nautical-mile offset of a point from a base, east and north.
fn offset_nm(from: (i32, i32), to: (i32, i32)) -> (f64, f64) {
    let north = f64::from(to.0.wrapping_sub(from.0)) * 1e-7 * NM_PER_DEG;
    let mid = (f64::from(from.0) + f64::from(to.0)) * 0.5e-7;
    let east =
        f64::from(to.1.wrapping_sub(from.1)) * 1e-7 * NM_PER_DEG * oa_math::cos(mid.to_radians());
    (east, north)
}

/// How far the target lies from where the report puts the aircraft at `time_ns`, nautical miles,
/// and the tolerance for that age; none when the report is too old or from the future to check.
pub fn position_error(
    report_ns: i64,
    time_ns: i64,
    report: (i32, i32, Option<(i32, i32)>),
    target: (i32, i32),
) -> Option<(f64, f64)> {
    let age_ns = time_ns.checked_sub(report_ns)?;
    if !(0..=POSITION_MAX_AGE_S * NS_PER_S).contains(&age_ns) {
        return None;
    }
    let age_s = age_ns as f64 * 1e-9;
    let (east, north) = offset_nm((report.0, report.1), target);
    let (ve, vn) = report.2.unwrap_or((0, 0));
    let east = east - f64::from(ve) / MM_PER_NM * age_s;
    let north = north - f64::from(vn) / MM_PER_NM * age_s;
    let growth = POSITION_AGE_GROWTH_NM_PER_S
        + if report.2.is_some() {
            0.0
        } else {
            NO_VELOCITY_GROWTH_NM_PER_S
        };
    Some((
        oa_math::hypot(east, north),
        POSITION_TOLERANCE_NM + growth * age_s,
    ))
}

/// True for a row of alert tags (the display's own list, [`is_alert_tag`]) or of doubt tags: not an
/// identity row. A tag the flash has out may have left blanks between two others, and the row may be
/// the last of a shortened block, which ends in a mark.
pub fn is_tag_row(text: &str) -> bool {
    let text = without_more_mark(text);
    is_tag_line(text)
        || (!text.trim().is_empty() && text.split_ascii_whitespace().all(is_alert_tag))
}

/// The identity row of a block from its visible rows, in order: the first row that is not a tag
/// row, when a second row that is not a tag row follows it (the altitude). A block with only the
/// altitude row (altitude-only detail) shows no identity.
pub fn identity_row<'a>(rows: &[&'a str]) -> Option<&'a str> {
    let mut plain = rows.iter().copied().filter(|row| !is_tag_row(row));
    let first = plain.next()?;
    plain.next().map(|_| first)
}

/// What a block's identity row shows for an address: the callsign, else the address in hex.
fn identity_of(callsign: Option<[u8; 8]>, address: u32) -> String {
    identity_text(callsign.unwrap_or([0; 8]), address, false)
}

fn identity_text(callsign: [u8; 8], address: u32, conflict: bool) -> String {
    let mut buf = text_new();
    ident_text(&mut buf, &callsign, address, conflict);
    text_str(&buf).to_owned()
}

fn hex_of(address: u32) -> String {
    identity_of(None, address)
}

fn gap(point: i32, lo: i32, hi: i32) -> i32 {
    (lo - point).max(point - hi).max(0)
}

/// A block the declutter hid whose own leader line is still on the frame: the line the traffic build
/// recorded for it, or the one the declutter drew for it ([`Drawn::own_leader`]).
fn hidden_leader_finding(t: &Drawn) -> Option<Finding> {
    if t.bounds.is_some() || t.no_rows || !t.own_leader.is_some_and(leader_on_frame) {
        return None;
    }
    Some(Finding {
        class: Class::HiddenLeader,
        address: t.address,
        other: None,
        text: format!(
            "no block text is drawn, a leader line {:?} px is",
            t.own_leader
                .map(|l| (l.0 / 16, l.1 / 16, l.2 / 16, l.3 / 16))
        ),
    })
}

/// Whether any end of the line lies on the frame (not off its top or left edge).
fn leader_on_frame(line: Leader) -> bool {
    (line.0 >= 0 && line.1 >= 0) || (line.2 >= 0 && line.3 >= 0)
}

/// A block farther from its symbol than the leader cap, however it is joined, unless it has alert
/// tags, which the placer does not hold to the cap.
fn too_far_finding(t: &Drawn, distance: f64) -> Option<Finding> {
    if t.alerted || distance <= f64::from(super::MAX_LEADER_PX) {
        return None;
    }
    Some(Finding {
        class: Class::TooFar,
        address: t.address,
        other: None,
        text: format!(
            "text {distance:.0} px from the symbol, over the {} px leader cap",
            super::MAX_LEADER_PX
        ),
    })
}

/// Whether the line (1/16 pixel) passes through the inside of the box.
fn block_crossed(line: ((i32, i32), (i32, i32)), b: TextBounds) -> bool {
    oa_display::core::block_places::segment_crosses_box(line, [b.x0, b.y0, b.x1, b.y1])
}

/// Pixels from the point (1/16 pixel) to the box.
fn distance_px(point: (i32, i32), b: TextBounds) -> f64 {
    let dx = f64::from(gap(point.0 / 16, b.x0, b.x1));
    let dy = f64::from(gap(point.1 / 16, b.y0, b.y1));
    oa_math::hypot(dx, dy)
}

/// Whether a leader line starting at `start` (1/16 pixel) starts inside the symbol box of the
/// target at `centre`, edges included: the box the placer reserves for a symbol.
fn starts_in_symbol(start: (i32, i32), centre: (i32, i32)) -> bool {
    let symbol = super::symbol_bounds(centre);
    (symbol.x0 * 16..=symbol.x1 * 16).contains(&start.0)
        && (symbol.y0 * 16..=symbol.y1 * 16).contains(&start.1)
}

fn near(a: (i32, i32), b: (i32, i32), px: i32) -> bool {
    let (dx, dy) = (i64::from(a.0 - b.0), i64::from(a.1 - b.1));
    dx * dx + dy * dy <= i64::from(px) * i64::from(px) * 256
}

/// The leader lines of a frame by the cell their start lies in, so that the lines leaving one
/// symbol are found without a pass over every line.
struct LeaderGrid {
    cells: BTreeMap<(i32, i32), Vec<Leader>>,
}

/// Cell side, 1/16 pixel (32 px, more than the symbol box).
const CELL: i32 = 16 * 32;

impl LeaderGrid {
    fn new(leaders: &[Leader]) -> Self {
        let mut cells: BTreeMap<(i32, i32), Vec<Leader>> = BTreeMap::new();
        // A line with no length (one parked off the frame) leads nowhere and is not kept.
        for &line in leaders
            .iter()
            .filter(|line| !near((line.0, line.1), (line.2, line.3), 1))
        {
            cells
                .entry((line.0.div_euclid(CELL), line.1.div_euclid(CELL)))
                .or_default()
                .push(line);
        }
        Self { cells }
    }

    /// The far ends of the lines that leave the symbol of `t`; none for a target with no block rows.
    fn ends_of(&self, t: &Drawn) -> Vec<(i32, i32)> {
        if t.no_rows {
            Vec::new()
        } else {
            self.ends_at(t.centre)
        }
    }

    /// The far ends of the lines that start inside the symbol of the target at `centre`.
    fn ends_at(&self, centre: (i32, i32)) -> Vec<(i32, i32)> {
        let (cx, cy) = (centre.0.div_euclid(CELL), centre.1.div_euclid(CELL));
        let mut ends = Vec::new();
        for x in cx - 1..=cx + 1 {
            for y in cy - 1..=cy + 1 {
                for &(x0, y0, x1, y1) in self.cells.get(&(x, y)).into_iter().flatten() {
                    if starts_in_symbol((x0, y0), centre) {
                        ends.push((x1, y1));
                    }
                }
            }
        }
        ends
    }
}

/// One finding before swaps are paired off.
struct Finding {
    class: Class,
    address: u32,
    /// The address whose identity or position it shows, when it is another.
    other: Option<u32>,
    text: String,
}

/// The target, its newest report and the book, as one identity check reads them.
#[derive(Clone, Copy)]
struct Context<'a> {
    t: &'a Drawn,
    report: &'a Report,
    book: &'a Book,
    time_ns: i64,
}

impl Audit {
    /// Checks one frame's displayed targets against the book.
    pub fn frame(&mut self, time_ns: i64, drawn: &[Drawn], leaders: &[Leader], book: &Book) {
        let first = *self.first_ns.get_or_insert(time_ns);
        let second = (time_ns - first) / NS_PER_S;
        self.frames += 1;
        let mut findings = Vec::new();
        let mut owners: Option<BTreeMap<String, u32>> = None;
        let grid = LeaderGrid::new(leaders);
        for t in drawn {
            self.targets += 1;
            if t.no_rows {
                self.symbol_only += 1;
            } else if t.bounds.is_none() {
                self.blocks_hidden += 1;
            } else {
                self.blocks_drawn += 1;
            }
            let Some(report) = book.newest.get(&t.address) else {
                findings.push(Finding {
                    class: Class::NoReport,
                    address: t.address,
                    other: None,
                    text: "no position report for this address".to_owned(),
                });
                continue;
            };
            let age_ns = time_ns - report.source_ns;
            if let Some((error, tolerance)) = position_error(
                report.source_ns,
                time_ns,
                (report.lat_e7, report.lon_e7, report.velocity),
                (t.lat_e7, t.lon_e7),
            ) {
                if error > tolerance {
                    let other = nearest_owner(book, time_ns, t, t.address);
                    let speed_kt = report.velocity.map(|(e, n)| {
                        oa_math::hypot(f64::from(e), f64::from(n)) / MM_PER_NM * 3600.0
                    });
                    let previous = report.prev.map(|(ns, lat, lon)| {
                        let (e, n) = offset_nm((lat, lon), (report.lat_e7, report.lon_e7));
                        format!(
                            ", previous report {:.1} s earlier {:.2} nm away",
                            (report.source_ns - ns) as f64 * 1e-9,
                            oa_math::hypot(e, n)
                        )
                    });
                    findings.push(Finding {
                        class: if book.jump_addresses.contains(&t.address) {
                            Class::SharedAddress
                        } else if t.flags & DOUBT_FLAGS != 0 {
                            Class::PositionInDoubt
                        } else {
                            Class::WrongPosition
                        },
                        address: t.address,
                        other,
                        text: format!(
                            "target {error:.2} nm from its report (limit {tolerance:.2}), report age {} ms, report noise {} m, target flags {:#06x} measurement age {} s radius {:.0} m, report velocity {}{}{}",
                            age_ns / 1_000_000,
                            report.sigma_m,
                            t.flags,
                            t.meas_age_s,
                            t.r95_m,
                            speed_kt.map_or("none".to_owned(), |kt| format!("{kt:.0} kt")),
                            previous.unwrap_or_default(),
                            other.map_or(String::new(), |o| format!(", where {o:06X} is"))
                        ),
                    });
                }
            }
            // The identity the track carries is what a full block would draw, so it is checked
            // whether or not this block shows it; a row that differs from it (a flight plan's
            // callsign in its place) is checked as well.
            let carried = identity_text(t.column_callsign, t.address, t.column_conflict);
            self.identity_columns += 1;
            self.columns_with_callsign += u64::from(t.column_callsign.iter().any(|&c| c > b' '));
            let mut seen = vec![carried.clone()];
            let context = Context {
                t,
                report,
                book,
                time_ns,
            };
            self.check_shown(
                &mut findings,
                (&carried, "the track's identity"),
                &context,
                &mut owners,
            );
            if let Some(row) = &t.first_row {
                self.identity_rows += 1;
                let row = row
                    .strip_suffix(char::from(UNKNOWN_OWNER_MARK))
                    .unwrap_or(row);
                if !seen.iter().any(|text| text == row) {
                    seen.push(row.to_owned());
                    self.check_shown(&mut findings, (row, "the block row"), &context, &mut owners);
                }
            }
            let ends = grid.ends_of(t);
            if let Some(finding) = hidden_leader_finding(t) {
                findings.push(finding);
            }
            if let Some(bounds) = t.bounds {
                let distance = distance_px(t.centre, bounds);
                let band = DISTANCE_EDGES_PX
                    .iter()
                    .position(|&edge| distance <= f64::from(edge))
                    .unwrap_or(DISTANCE_EDGES_PX.len());
                if let Some(count) = self.distances.get_mut(band) {
                    *count += 1;
                }
                if let Some(finding) = too_far_finding(t, distance) {
                    findings.push(finding);
                }
                // A block nearer than the attach distance needs no leader line, but when one leaves
                // its symbol it must end at it.
                if (distance > f64::from(ATTACH_PX) || !ends.is_empty())
                    && !ends
                        .iter()
                        .any(|&end| distance_px(end, bounds) <= f64::from(LEADER_END_PX))
                {
                    self.detached_with_leader += u64::from(!ends.is_empty());
                    findings.push(Finding {
                            class: Class::Detached,
                            address: t.address,
                            other: None,
                            text: format!(
                                "text {distance:.0} px from the symbol, {}",
                                if ends.is_empty() {
                                    "no leader line leaves the symbol".to_owned()
                                } else {
                                    format!(
                                        "a leader line leaves the symbol and does not end at the text ({} lines, nearest end {:.0} px from it; symbol {:?} px, text {:?}, leader ends {:?}; build's own leader {:?} in px; rows {})",
                                        ends.len(),
                                        ends.iter()
                                            .map(|&end| distance_px(end, bounds))
                                            .fold(f64::MAX, f64::min),
                                        (t.centre.0 / 16, t.centre.1 / 16),
                                        (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
                                        ends.iter()
                                            .take(3)
                                            .map(|e| (e.0 / 16, e.1 / 16))
                                            .collect::<Vec<_>>(),
                                        t.own_leader.map(|l| (l.0 / 16, l.1 / 16, l.2 / 16, l.3 / 16)),
                                        t.rows_seen
                                    )
                                }
                            ),
                        });
                }
            }
        }
        self.split.frame(time_ns, drawn);
        self.count_crossings(time_ns, drawn, leaders);
        self.settle(second, time_ns, findings);
    }

    /// Counts the leader lines of the frame that run through another block's box, and the pairs of
    /// lines that cross each other (row w2-54, OA-REG-085). A line ends on its own block's box and
    /// starts in its own symbol, so its own block is never counted; a line of no length (one parked
    /// off the frame) leads nowhere and is not counted.
    fn count_crossings(&mut self, time_ns: i64, drawn: &[Drawn], leaders: &[Leader]) {
        let lines: Vec<Leader> = leaders
            .iter()
            .copied()
            .filter(|l| !near((l.0, l.1), (l.2, l.3), 1))
            .collect();
        self.leaders_drawn += lines.len() as u64;
        let cell = |v: i32| v.div_euclid(CELL);
        let mut boxes: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        for (i, t) in drawn.iter().enumerate() {
            if let Some(b) = t.bounds {
                for x in cell(b.x0 * 16)..=cell(b.x1 * 16) {
                    for y in cell(b.y0 * 16)..=cell(b.y1 * 16) {
                        boxes.entry((x, y)).or_default().push(i);
                    }
                }
            }
        }
        let mut lines_in: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        let mut through = 0u64;
        // Whose line each is: that of an aircraft in an alert, or of another.
        let owners: BTreeMap<Leader, bool> = drawn
            .iter()
            .filter_map(|t| Some((t.own_leader?, t.alerted)))
            .collect();
        for (n, &(x0, y0, x1, y1)) in lines.iter().enumerate() {
            let line = ((x0, y0), (x1, y1));
            let owner = owners.get(&(x0, y0, x1, y1)).copied();
            self.split.line(time_ns, owner);
            let (cx, cy) = (
                cell(x0.min(x1))..=cell(x0.max(x1)),
                cell(y0.min(y1))..=cell(y0.max(y1)),
            );
            let mut seen = BTreeSet::new();
            for x in cx {
                for y in cy.clone() {
                    lines_in.entry((x, y)).or_default().push(n);
                    for &i in boxes.get(&(x, y)).into_iter().flatten() {
                        let Some((t, b)) = drawn.get(i).and_then(|t| Some((t, t.bounds?))) else {
                            continue;
                        };
                        if seen.insert(i)
                            && !starts_in_symbol((x0, y0), t.centre)
                            && block_crossed(line, b)
                        {
                            through += 1;
                            self.split.through(time_ns, owner, t.alerted);
                        }
                    }
                }
            }
        }
        self.crossings_block += through;
        let mut pairs = BTreeSet::new();
        for members in lines_in.values() {
            for (k, &a) in members.iter().enumerate() {
                for &b in members.iter().skip(k + 1) {
                    pairs.insert((a.min(b), a.max(b)));
                }
            }
        }
        let crossing = pairs
            .into_iter()
            .filter(|&(a, b)| {
                lines.get(a).zip(lines.get(b)).is_some_and(|(p, q)| {
                    oa_display::core::block_places::segments_cross(
                        ((p.0, p.1), (p.2, p.3)),
                        ((q.0, q.1), (q.2, q.3)),
                    )
                })
            })
            .count() as u64;
        self.crossings_leader += crossing;
        self.split.pairs(time_ns, crossing);
    }

    fn check_shown(
        &mut self,
        findings: &mut Vec<Finding>,
        (shown, what): (&str, &str),
        context: &Context<'_>,
        owners: &mut Option<BTreeMap<String, u32>>,
    ) {
        let Context {
            t,
            report,
            book,
            time_ns,
        } = *context;
        let own_hex = hex_of(t.address);
        // The block is judged against what the address had reported when its track last took a
        // report: the tracker holds the newest reports back a moment to put them in order.
        let carried = book
            .callsign_at(t.address, t.track_ns)
            .unwrap_or(report.callsign);
        let own_newest = carried.map(|c| identity_of(Some(c), t.address));
        if own_newest.as_deref() == Some(shown) {
            return;
        }
        if shown == own_hex {
            // The address in hex is right when no callsign was reported, or when two were heard at
            // one instant and the block shows the address because of it.
            if let (Some(callsign), false) = (own_newest.as_deref(), t.column_conflict) {
                if callsign != own_hex {
                    findings.push(Finding {
                        class: Class::NoCallsign,
                        address: t.address,
                        other: None,
                        text: format!(
                            "{what} is the address {shown}, the reports it had taken carry {callsign}"
                        ),
                    });
                }
            }
            return;
        }
        let was_reported = book.history.get(&t.address).is_some_and(|set| {
            set.iter()
                .any(|c| identity_of(Some(*c), t.address) == shown)
        });
        if was_reported {
            findings.push(Finding {
                class: Class::Stale,
                address: t.address,
                other: None,
                text: format!(
                    "{what} is {shown}, its track's newest update is {:.1} s behind its newest report ({:.1} s old), which carries {}{}",
                    (report.source_ns - t.track_ns).max(0) as f64 * 1e-9,
                    (time_ns - report.source_ns) as f64 * 1e-9,
                    own_newest.as_deref().unwrap_or("no callsign"),
                    report.call_ns.map_or(String::new(), |ns| format!(
                        ", the address last sent a callsign {:.1} s before it",
                        (report.source_ns - ns) as f64 * 1e-9
                    ))
                ),
            });
            return;
        }
        let owners = owners.get_or_insert_with(|| {
            let mut map = BTreeMap::new();
            for (&address, held) in &book.newest {
                map.insert(hex_of(address), address);
                if let Some(c) = held.callsign {
                    map.insert(identity_of(Some(c), address), address);
                }
            }
            map
        });
        let other = owners.get(shown).copied().filter(|&o| o != t.address);
        findings.push(Finding {
            class: Class::WrongIdentity,
            address: t.address,
            other,
            text: format!(
                "{what} is {shown}{}, its reports carry {}",
                other.map_or(String::new(), |o| format!(" (the identity of {o:06X})")),
                own_newest.as_deref().unwrap_or(&own_hex)
            ),
        });
    }

    /// Pairs off swaps, then tallies what is left.
    fn settle(&mut self, second: i64, receipt_ns: i64, findings: Vec<Finding>) {
        let mut pointing: BTreeMap<(Class, u32), u32> = BTreeMap::new();
        for f in &findings {
            if let Some(other) = f.other {
                pointing.insert((f.class, f.address), other);
            }
        }
        let mut swapped = BTreeSet::new();
        for (&(class, address), &other) in &pointing {
            if pointing.get(&(class, other)) == Some(&address) && address < other {
                swapped.insert((class, address));
                swapped.insert((class, other));
                self.add(
                    Class::Swap,
                    second,
                    receipt_ns,
                    address,
                    format!(
                        "{address:06X} and {other:06X} exchanged ({})",
                        if class == Class::WrongIdentity {
                            "identities"
                        } else {
                            "positions"
                        }
                    ),
                );
            }
        }
        for f in findings {
            if !swapped.contains(&(f.class, f.address)) {
                self.add(f.class, second, receipt_ns, f.address, f.text);
            }
        }
    }

    fn add(&mut self, class: Class, second: i64, receipt_ns: i64, address: u32, text: String) {
        let tally = self.tallies.entry(class).or_default();
        tally.blocks += 1;
        tally.addresses.insert(address);
        if tally.examples.len() < EXAMPLES {
            tally.examples.push(Example {
                second,
                receipt_ns,
                address,
                text,
            });
        }
    }

    /// Findings of one class: block-frames and distinct addresses.
    pub fn count(&self, class: Class) -> (u64, usize) {
        self.tallies
            .get(&class)
            .map_or((0, 0), |t| (t.blocks, t.addresses.len()))
    }

    /// Findings over every class.
    pub fn total(&self) -> u64 {
        self.tallies.values().map(|t| t.blocks).sum()
    }

    /// The examples kept for a class.
    pub fn examples(&self, class: Class) -> &[Example] {
        self.tallies
            .get(&class)
            .map_or(&[][..], |t| t.examples.as_slice())
    }

    /// The report: what was looked at, the count and examples of each class.
    pub fn report(&self, book: &Book) -> String {
        let addresses = book.addresses();
        let mut out = format!(
            "tag association: {} frames, {} targets checked ({} blocks drawn, {} hidden by the declutter, {} symbol-only), {} block identity rows drawn, {} track identities checked ({} with a callsign), {} addresses reported\n",
            self.frames, self.targets, self.blocks_drawn, self.blocks_hidden, self.symbol_only, self.identity_rows, self.identity_columns, self.columns_with_callsign, addresses
        );
        for measure in ["misassociation", "swap", "drift"] {
            let blocks: u64 = Class::ALL
                .iter()
                .filter(|c| c.measure() == measure)
                .map(|&c| self.count(c).0)
                .sum();
            let _ = writeln!(out, "{measure}: {blocks}");
        }
        for class in Class::ALL {
            let (blocks, addresses) = self.count(class);
            let _ = writeln!(
                out,
                "  {} / {}: {blocks} block-frames, {addresses} addresses",
                class.measure(),
                class.name()
            );
            for e in self.examples(class) {
                let _ = writeln!(
                    out,
                    "    address {:06X} at second {} (receipt {} ns): {}",
                    e.address, e.second, e.receipt_ns, e.text
                );
            }
        }
        let _ = writeln!(
            out,
            "block text distance from its symbol, pixels: up to 32 {}, 33-60 {}, 61-100 {}, 101-170 {}, 171-330 {}, over 330 {}; detached with a leader line leaving the symbol {}",
            self.distances[0],
            self.distances[1],
            self.distances[2],
            self.distances[3],
            self.distances[4],
            self.distances[5],
            self.detached_with_leader
        );
        let _ = writeln!(
            out,
            "recorded reports: {} position reports, {} with a callsign, {} addresses with a callsign",
            book.reports,
            book.with_callsign,
            book.history.len()
        );
        let _ = writeln!(
            out,
            "leader crossings: {} leader lines drawn, {} through another block's box, {} pairs of leader lines crossing",
            self.leaders_drawn, self.crossings_block, self.crossings_leader
        );
        self.split.write(&mut out);
        let (reports, jumped) = book.jump_counts();
        let _ = writeln!(
            out,
            "reports of one address too far from its previous report to be one aircraft (over {IMPOSSIBLE_KT} kt and {IMPOSSIBLE_MIN_NM} nm): {reports}, {jumped} addresses"
        );
        for (address, receipt_ns, nm, kt) in &book.jumps {
            let _ = writeln!(
                out,
                "    address {address:06X} (receipt {receipt_ns} ns): {nm:.1} nm from its previous report, {kt:.0} kt"
            );
        }
        out
    }
}

/// The address, other than `own`, whose newest report puts the aircraft at the target.
fn nearest_owner(book: &Book, time_ns: i64, t: &Drawn, own: u32) -> Option<u32> {
    book.newest
        .iter()
        .filter(|&(&address, _)| address != own)
        .filter(|(_, r)| {
            // Cheap bound first: a degree box around the target.
            (i64::from(r.lat_e7) - i64::from(t.lat_e7)).abs() < 20_000_000
        })
        .find_map(|(&address, r)| {
            let (error, tolerance) = position_error(
                r.source_ns,
                time_ns,
                (r.lat_e7, r.lon_e7, r.velocity),
                (t.lat_e7, t.lon_e7),
            )?;
            // Ties and near neighbours are not an exchange: the target must be much nearer.
            (error <= tolerance * 0.5).then_some(address)
        })
}

/// What the frame just stepped drew, read from the surveillance state.
pub fn drawn_blocks(s: &Surveillance) -> Option<(Vec<Drawn>, Vec<Leader>)> {
    if !s.profile.render_scope {
        return None;
    }
    let targets = targets_columns(&s.scope.set);
    let list = &s.scope.list;
    let projection = &s.scope.view.proj;
    let mut drawn = Vec::with_capacity(targets.addr.len());
    let pushed: BTreeMap<u32, u32> = s.block_grid.pushed_leaders.iter().copied().collect();
    for (i, &address) in targets.addr.iter().enumerate() {
        let (Some(&lat_e7), Some(&lon_e7)) = (targets.lat_e7.get(i), targets.lon_e7.get(i)) else {
            continue;
        };
        let Some(centre) = project(projection, lat_e7, lon_e7) else {
            continue;
        };
        let mut texts: Vec<&str> = Vec::new();
        let mut bounds: Option<TextBounds> = None;
        let span = block_span(&s.scope.spans, i);
        if let Some((start, rows)) = span {
            for row in start..start + rows {
                let text = text_at(list, row);
                // A row the declutter dropped has no text at all and takes no place; a tag the flash
                // has out is blanks in its place.
                if text.is_empty() {
                    continue;
                }
                // The mark a shortened block ends in says nothing of the aircraft.
                let text = without_more_mark(text).trim();
                if !text.is_empty() {
                    texts.push(text);
                }
                let Ok(b) = text_row_bounds(list, row) else {
                    continue;
                };
                bounds = Some(match bounds {
                    Some(p) => TextBounds {
                        x0: p.x0.min(b.x0),
                        y0: p.y0.min(b.y0),
                        x1: p.x1.max(b.x1),
                        y1: p.y1.max(b.y1),
                    },
                    None => b,
                });
            }
        }
        drawn.push(Drawn {
            address,
            lat_e7,
            lon_e7,
            centre,
            first_row: identity_row(&texts).map(str::to_owned),
            bounds,
            column_callsign: targets.callsign.get(i).copied().unwrap_or([0; 8]),
            column_conflict: targets
                .flags
                .get(i)
                .is_some_and(|&flags| flags & T_CS_CONFLICT != 0),
            flags: targets.flags.get(i).copied().unwrap_or(0),
            meas_age_s: targets.meas_age_s.get(i).copied().unwrap_or(0),
            r95_m: targets.r95_m.get(i).copied().unwrap_or(0.0),
            track_ns: tracker_last_update_ns(&s.tracker, address).unwrap_or(i64::MAX),
            alerted: block_alert(&s.scope.spans, i),
            altitude: altitude_drawn(
                targets.alt_ft.get(i).copied(),
                targets.vrate_fpm.get(i).copied(),
                s.scene_scratch
                    .assigned
                    .iter()
                    .find(|assigned| assigned.address == address),
                &texts,
            ),
            own_leader: block_leader(&s.scope.spans, i)
                .or_else(|| {
                    // A line the declutter drew for a block the build drew none for.
                    let (start, _) = span?;
                    pushed
                        .get(&u32::try_from(start).ok()?)
                        .map(|&line| line as usize)
                })
                .and_then(|row| {
                    Some((
                        *list.lines.x0.get(row)?,
                        *list.lines.y0.get(row)?,
                        *list.lines.x1.get(row)?,
                        *list.lines.y1.get(row)?,
                    ))
                }),
            rows_seen: span.map_or(String::new(), |(start, rows)| {
                (start..start + rows)
                    .map(|row| {
                        format!(
                            "{}@{},{}",
                            text_at(list, row),
                            list.texts.x.get(row).copied().unwrap_or(0) / 16,
                            list.texts.y.get(row).copied().unwrap_or(0) / 16
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            }),
            no_rows: span.is_none(),
        });
    }
    let lines = &list.lines;
    let leaders = (0..lines.x0.len())
        .filter(|&i| lines.layer.get(i) == Some(&LAYER_LEADER))
        .filter_map(|i| {
            Some((
                *lines.x0.get(i)?,
                *lines.y0.get(i)?,
                *lines.x1.get(i)?,
                *lines.y1.get(i)?,
            ))
        })
        .collect();
    Some((drawn, leaders))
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

    const T0: i64 = 1_000 * NS_PER_S;

    fn report(lat: i32, lon: i32, callsign: Option<&[u8; 8]>) -> Report {
        Report {
            source_ns: T0,
            lat_e7: lat,
            lon_e7: lon,
            velocity: None,
            callsign: callsign.copied(),
            prev: None,
            call_ns: None,
            sigma_m: 10,
        }
    }

    fn book(rows: &[(u32, Report)]) -> Book {
        let mut book = Book::default();
        for &(address, r) in rows {
            book.newest.insert(address, r);
            if let Some(c) = r.callsign {
                book.history.entry(address).or_default().insert(c);
            }
        }
        book
    }

    fn drawn(address: u32, lat: i32, lon: i32, row: Option<&str>) -> Drawn {
        Drawn {
            address,
            lat_e7: lat,
            lon_e7: lon,
            centre: (8000, 8000),
            first_row: row.map(str::to_owned),
            bounds: row.map(|_| TextBounds {
                x0: 520,
                y0: 480,
                x1: 580,
                y1: 520,
            }),
            no_rows: false,
            alerted: false,
            altitude: Altitude::Shown,
            // The track carries the callsign its row shows; a row that is an address has none.
            column_callsign: row.map_or([0; 8], |row| {
                let row = row.trim_end_matches('*');
                let mut callsign = [0; 8];
                if row != hex_of(address) {
                    callsign[..row.len().min(8)]
                        .copy_from_slice(&row.as_bytes()[..row.len().min(8)]);
                }
                callsign
            }),
            column_conflict: false,
            flags: 0,
            meas_age_s: 0,
            r95_m: 0.0,
            track_ns: i64::MAX,
            own_leader: None,
            rows_seen: String::new(),
        }
    }

    // A leader from the symbol centre (500, 500 px) to the block's left edge.
    const LEADER: Leader = (8100, 8000, 8300, 8000);

    fn run(drawn: &[Drawn], leaders: &[Leader], book: &Book) -> Audit {
        let mut audit = Audit::default();
        audit.frame(T0, drawn, leaders, book);
        audit
    }

    fn counts(audit: &Audit) -> Vec<u64> {
        Class::ALL.iter().map(|&c| audit.count(c).0).collect()
    }

    // The block of an aircraft that shows its own callsign, or its own address, is right.
    // REQ: OA-REG-085
    #[test]
    fn a_block_that_shows_its_own_identity_is_right() {
        let b = book(&[
            (
                0xABCDEF,
                report(410_000_000, -870_000_000, Some(b"UAL123  ")),
            ),
            (0x123456, report(420_000_000, -880_000_000, None)),
        ]);
        let frame = [
            drawn(0xABCDEF, 410_000_000, -870_000_000, Some("UAL123")),
            drawn(0x123456, 420_000_000, -880_000_000, Some("123456*")),
        ];
        let audit = run(&frame, &[LEADER], &b);
        assert_eq!(counts(&audit), vec![0; 11]);
        assert_eq!((audit.identity_rows, audit.targets), (2, 2));
    }

    // A block that shows another aircraft's callsign is a misassociation; its example names the
    // aircraft whose identity it shows.
    // REQ: OA-REG-085
    #[test]
    fn a_block_that_shows_another_aircrafts_callsign_is_a_misassociation() {
        let b = book(&[
            (
                0xABCDEF,
                report(410_000_000, -870_000_000, Some(b"UAL123  ")),
            ),
            (
                0x123456,
                report(420_000_000, -880_000_000, Some(b"DAL9    ")),
            ),
        ]);
        let frame = [
            drawn(0xABCDEF, 410_000_000, -870_000_000, Some("DAL9")),
            drawn(0x123456, 420_000_000, -880_000_000, Some("DAL9")),
        ];
        let audit = run(&frame, &[LEADER], &b);
        assert_eq!(audit.count(Class::WrongIdentity), (1, 1));
        let e = &audit.examples(Class::WrongIdentity)[0];
        assert_eq!(e.address, 0xABCDEF);
        assert!(e.text.contains("the identity of 123456"), "{}", e.text);
        assert_eq!(audit.total(), 1);
    }

    // Two blocks that show each other's identity are one swap, and neither is also a
    // misassociation.
    // REQ: OA-REG-085
    #[test]
    fn two_blocks_that_exchange_identities_are_one_swap() {
        let b = book(&[
            (
                0xABCDEF,
                report(410_000_000, -870_000_000, Some(b"UAL123  ")),
            ),
            (
                0x123456,
                report(420_000_000, -880_000_000, Some(b"DAL9    ")),
            ),
        ]);
        let frame = [
            drawn(0xABCDEF, 410_000_000, -870_000_000, Some("DAL9")),
            drawn(0x123456, 420_000_000, -880_000_000, Some("UAL123")),
        ];
        let audit = run(&frame, &[LEADER], &b);
        assert_eq!(counts(&audit), vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
        assert_eq!(audit.examples(Class::Swap)[0].address, 0x123456);
    }

    // Two targets that sit where the other address's report is are one swap of positions; a target
    // that sits at no report's place is a wrong position and not a swap.
    // REQ: OA-REG-085
    #[test]
    fn targets_at_each_others_reports_are_a_swap_and_a_stray_target_is_not() {
        let b = book(&[
            (1, report(410_000_000, -870_000_000, None)),
            (2, report(420_000_000, -880_000_000, None)),
            (3, report(430_000_000, -890_000_000, None)),
        ]);
        let frame = [
            drawn(1, 420_000_000, -880_000_000, Some("000001*")),
            drawn(2, 410_000_000, -870_000_000, Some("000002*")),
            drawn(3, 400_000_000, -800_000_000, Some("000003*")),
        ];
        let audit = run(&frame, &[LEADER], &b);
        assert_eq!(counts(&audit), vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
        assert_eq!(audit.count(Class::WrongPosition).1, 1);
        assert_eq!(audit.examples(Class::WrongPosition)[0].address, 3);
    }

    // The tolerance is exact: a target 1.0 nm from a fresh report is within it, 1.01 nm is not,
    // and the report's own velocity carries it forward before the comparison.
    // REQ: OA-REG-085
    #[test]
    fn the_position_tolerance_and_the_velocity_carry_are_exact() {
        // 1 nm north is 1/60 degree, 166_667 in 1e-7 degrees.
        let at = |north_e7: i32| position_error(T0, T0, (0, 0, None), (north_e7, 0)).unwrap();
        let (near_nm, tol) = at(166_666);
        assert!(
            near_nm < 1.0 && (tol - 1.0).abs() < 1e-12,
            "{near_nm} {tol}"
        );
        assert!(at(168_334).0 > 1.01);
        // 100 knots north for 10 s is 0.2778 nm; a target there is on the report.
        let kt100 = (100.0 * MM_PER_NM / 3600.0) as i32;
        let (e, tol) = position_error(
            T0,
            T0 + 10 * NS_PER_S,
            (0, 0, Some((0, kt100))),
            (46_300, 0),
        )
        .unwrap();
        assert!(e < 0.01, "{e}");
        assert!((tol - 1.3).abs() < 1e-12, "{tol}");
        // With no velocity the aircraft may have flown on, so the tolerance grows by 600 kt.
        let (_, tol) = position_error(T0, T0 + 10 * NS_PER_S, (0, 0, None), (0, 0)).unwrap();
        assert!(
            (tol - (1.0 + 0.03 * 10.0 + 600.0 / 3600.0 * 10.0)).abs() < 1e-9,
            "{tol}"
        );
        // Too old, and from the future, are not checked.
        assert!(position_error(T0, T0 + 21 * NS_PER_S, (0, 0, None), (0, 0)).is_none());
        assert!(position_error(T0, T0 + 20 * NS_PER_S, (0, 0, None), (0, 0)).is_some());
        assert!(position_error(T0 + 1, T0, (0, 0, None), (0, 0)).is_none());
    }

    // A block that shows a callsign its address reported before, not its newest, is stale, and an
    // address with no report at all is counted.
    // REQ: OA-REG-085
    #[test]
    fn a_callsign_from_before_a_restart_is_stale_and_an_unreported_address_is_counted() {
        let mut b = book(&[(
            0xABCDEF,
            report(410_000_000, -870_000_000, Some(b"UAL999  ")),
        )]);
        b.history.get_mut(&0xABCDEF).unwrap().insert(*b"UAL123  ");
        let frame = [
            drawn(0xABCDEF, 410_000_000, -870_000_000, Some("UAL123")),
            drawn(0x777777, 400_000_000, -870_000_000, Some("777777*")),
        ];
        let audit = run(&frame, &[LEADER], &b);
        assert_eq!(counts(&audit), vec![0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 0]);
        assert!(audit.examples(Class::Stale)[0].text.contains("UAL999"));
    }

    // The tracker holds the newest reports back a moment: a block that shows the callsign the
    // address had reported when its track last took a report is current, one that shows a callsign
    // the track had already moved past is stale.
    // REQ: OA-REG-085
    #[test]
    fn a_block_is_judged_by_the_report_its_track_last_took() {
        let mut newer = report(410_000_000, -870_000_000, None);
        newer.source_ns += 2 * NS_PER_S;
        let mut b = book(&[(1, newer)]);
        b.history.entry(1).or_default().insert(*b"UAL111\0\0");
        b.recent
            .insert(1, vec![(T0, Some(*b"UAL111\0\0")), (newer.source_ns, None)]);
        let shows = |track_ns: i64, text: &str| {
            let mut t = drawn(1, 410_000_000, -870_000_000, Some(text));
            t.track_ns = track_ns;
            t.column_callsign = *b"UAL111\0\0";
            run(&[t], &[], &b)
        };
        let before = T0;
        // The track has taken only the first report: UAL111 is right.
        assert_eq!(counts(&shows(before, "UAL111")), vec![0; 11]);
        // The track has taken the newer report, which carries no callsign: UAL111 is stale.
        let stale = shows(before + 2 * NS_PER_S, "UAL111");
        assert_eq!(counts(&stale), vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
        assert!(stale.examples(Class::Stale)[0].text.contains("UAL111"));
    }

    // A block more than the leader cap from its symbol is too far even with a leader line to it, and
    // a block the declutter hid with a leader line still on the frame is a dangling line; a line
    // parked off the frame is not one.
    // REQ: OA-REG-085
    #[test]
    fn a_block_over_the_leader_cap_and_a_leader_of_a_hidden_block_are_counted() {
        let b = book(&[(1, report(410_000_000, -870_000_000, None))]);
        let at = |x0: i32| {
            let mut t = drawn(1, 410_000_000, -870_000_000, Some("000001"));
            t.bounds = Some(TextBounds {
                x0,
                y0: 480,
                x1: x0 + 60,
                y1: 520,
            });
            t
        };
        // Centre (500, 500) px: boxes 160 and 161 px east, a leader to each.
        let led = |end: i32| [(8100, 8000, end * 16, 8000)];
        let on_cap = run(&[at(660)], &led(660), &b);
        assert_eq!(counts(&on_cap), vec![0; 11]);
        let over = run(&[at(661)], &led(661), &b);
        assert_eq!(counts(&over), vec![0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0]);
        assert!(over.examples(Class::TooFar)[0].text.contains("161 px"));
        // A hidden block is judged by its own leader line, the build's or the declutter's.
        let mut hidden = drawn(1, 410_000_000, -870_000_000, None);
        let hidden_count = |t: &Drawn| counts(&run(std::slice::from_ref(t), &[], &b))[9];
        hidden.own_leader = Some((8100, 8000, 8400, 8000));
        assert_eq!(hidden_count(&hidden), 1);
        // One parked off the frame is not on it; one with an end still on the frame is.
        hidden.own_leader = Some((-256, -256, -256, -256));
        assert_eq!(hidden_count(&hidden), 0);
        hidden.own_leader = Some((-256, -256, 0, 0));
        assert_eq!(hidden_count(&hidden), 1);
        hidden.own_leader = Some((0, 0, -256, -256));
        assert_eq!(hidden_count(&hidden), 1);
        hidden.own_leader = Some((-256, 0, -256, 0));
        assert_eq!(hidden_count(&hidden), 0);
        hidden.own_leader = Some((0, -256, 0, -256));
        assert_eq!(hidden_count(&hidden), 0);
        hidden.own_leader = None;
        assert_eq!(hidden_count(&hidden), 0);
        // A target with no block rows at all is not a hidden block, and a drawn one is not hidden.
        let mut tag_only = drawn(1, 410_000_000, -870_000_000, None);
        tag_only.no_rows = true;
        tag_only.own_leader = Some((8100, 8000, 8400, 8000));
        assert_eq!(hidden_count(&tag_only), 0);
        let mut shown = drawn(1, 410_000_000, -870_000_000, Some("000001"));
        shown.own_leader = Some((8100, 8000, 8300, 8000));
        assert_eq!(hidden_count(&shown), 0);
        // A block with alert tags is not held to the cap: 161 px out it is no finding, and 161 px
        // out without them it is.
        let mut alerted = at(661);
        alerted.alerted = true;
        assert_eq!(counts(&run(&[alerted], &led(661), &b)), vec![0; 11]);
    }

    // A leader line is the target's own only when it starts inside the target's symbol box, 9 px up
    // and left of the centre and 10 down and right, edges included.
    // REQ: OA-REG-085
    #[test]
    fn a_leader_is_a_targets_own_when_it_starts_inside_its_symbol_box() {
        let b = book(&[(1, report(410_000_000, -870_000_000, None))]);
        let far = {
            let mut t = drawn(1, 410_000_000, -870_000_000, Some("000001"));
            t.bounds = Some(TextBounds {
                x0: 600,
                y0: 480,
                x1: 660,
                y1: 520,
            });
            t
        };
        // Centre (500, 500) px. A line from each edge of the box, ending at the text.
        for (start, own) in [
            ((491 * 16, 500 * 16), true),
            ((491 * 16 - 1, 500 * 16), false),
            ((510 * 16, 500 * 16), true),
            ((510 * 16 + 1, 500 * 16), false),
            ((500 * 16, 491 * 16), true),
            ((500 * 16, 491 * 16 - 1), false),
            ((500 * 16, 510 * 16), true),
            ((500 * 16, 510 * 16 + 1), false),
        ] {
            let line = [(start.0, start.1, 600 * 16, 500 * 16)];
            let detached = counts(&run(std::slice::from_ref(&far), &line, &b))[6];
            assert_eq!(detached, u64::from(!own), "{start:?}");
        }
        // A line that has no length is no line, one pixel included; a longer one is.
        let line = |end: i32| [(500 * 16, 500 * 16, end, 500 * 16)];
        let near = {
            let mut t = far.clone();
            t.bounds = Some(TextBounds {
                x0: 520,
                y0: 480,
                x1: 580,
                y1: 520,
            });
            t
        };
        assert_eq!(
            counts(&run(std::slice::from_ref(&near), &line(500 * 16 + 16), &b))[6],
            0
        );
        assert_eq!(counts(&run(&[near], &line(500 * 16 + 17), &b))[6], 1);
    }

    // A block 100 px from its symbol with no leader line is detached; with a leader line from the
    // symbol that ends at the block it is attached, and a block next to the symbol needs none.
    // REQ: OA-REG-085
    #[test]
    fn a_block_with_no_leader_to_it_is_detached() {
        let b = book(&[(1, report(410_000_000, -870_000_000, None))]);
        let far = |x0: i32| {
            let mut t = drawn(1, 410_000_000, -870_000_000, Some("000001"));
            t.bounds = Some(TextBounds {
                x0,
                y0: 480,
                x1: x0 + 60,
                y1: 520,
            });
            t
        };
        // Symbol centre is (500, 500) px; the box starts 100 px east.
        let detached = run(&[far(600)], &[], &b);
        assert_eq!(counts(&detached), vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert!(detached.examples(Class::Detached)[0]
            .text
            .contains("no leader line leaves the symbol"));
        assert_eq!(detached.detached_with_leader, 0);
        assert_eq!(detached.distances, [0, 0, 1, 0, 0, 0]);
        // A leader that starts at the symbol and ends at the box.
        let led = run(&[far(600)], &[(8100, 8000, 9600, 8000)], &b);
        assert_eq!(counts(&led), vec![0; 11]);
        // A leader that ends 50 px short of the box does not join it.
        let short = run(&[far(600)], &[(8100, 8000, 8800, 8000)], &b);
        assert_eq!(counts(&short), vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(short.detached_with_leader, 1);
        assert!(short.examples(Class::Detached)[0]
            .text
            .contains("does not end at the text"));
        // A leader that does not start at the symbol does not either.
        let loose = run(&[far(600)], &[(4000, 4000, 9600, 8000)], &b);
        assert_eq!(counts(&loose), vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        // 32 px away is attached with no leader and 33 is not.
        assert_eq!(counts(&run(&[far(532)], &[], &b)), vec![0; 11]);
        assert_eq!(
            counts(&run(&[far(533)], &[], &b)),
            vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]
        );
    }

    // The identity a track carries is checked whether or not its block draws it: another
    // aircraft's callsign in the columns is a misassociation with no identity row on the block, a
    // callsign in doubt (shown as the address) is right, and a row that differs from the columns is
    // checked on its own.
    // REQ: OA-REG-085
    #[test]
    fn the_identity_a_track_carries_is_checked_when_its_block_draws_none() {
        let b = book(&[
            (
                0xABCDEF,
                report(410_000_000, -870_000_000, Some(b"UAL123  ")),
            ),
            (
                0x123456,
                report(420_000_000, -880_000_000, Some(b"DAL9    ")),
            ),
        ]);
        let mut wrong = drawn(0xABCDEF, 410_000_000, -870_000_000, None);
        wrong.bounds = None;
        wrong.column_callsign = *b"DAL9    ";
        let audit = run(&[wrong], &[LEADER], &b);
        assert_eq!(audit.count(Class::WrongIdentity), (1, 1));
        let text = &audit.examples(Class::WrongIdentity)[0].text;
        assert!(text.starts_with("the track's identity is DAL9"), "{text}");
        assert!(text.contains("the identity of 123456"), "{text}");
        assert_eq!((audit.identity_rows, audit.identity_columns), (0, 1));
        assert_eq!(audit.columns_with_callsign, 1);
        // The right callsign, and a conflict (the address is shown), are right.
        let mut right = drawn(0xABCDEF, 410_000_000, -870_000_000, Some("UAL123"));
        right.column_callsign = *b"UAL123  ";
        let mut doubt = drawn(0x123456, 420_000_000, -880_000_000, Some("123456"));
        doubt.column_callsign = *b"XXX1    ";
        doubt.column_conflict = true;
        assert_eq!(
            counts(&run(&[right.clone(), doubt], &[LEADER], &b)),
            vec![0; 11]
        );
        // A row that is not the columns' identity is its own finding.
        right.first_row = Some("DAL9*".to_owned());
        let audit = run(&[right], &[LEADER], &b);
        assert_eq!(audit.count(Class::WrongIdentity), (1, 1));
        assert!(audit.examples(Class::WrongIdentity)[0]
            .text
            .starts_with("the block row is DAL9"));
    }

    // A target away from a fresh report is a wrong position, unless the address's own reports
    // have jumped between places no aircraft could fly between; then it is a shared address, and
    // the example says what the report and its predecessor were.
    // REQ: OA-REG-085
    #[test]
    fn a_target_away_from_the_reports_of_a_shared_address_is_counted_apart() {
        let mut held = report(410_000_000, -870_000_000, None);
        held.prev = Some((T0 - 2 * NS_PER_S, 410_000_000, -870_000_000 + 400_000));
        held.velocity = Some((0, 0));
        let mut b = book(&[(1, held), (2, held), (3, held)]);
        b.jump_addresses.insert(2);
        let far = |address: u32| {
            let row = format!("{address:06X}");
            drawn(address, 410_000_000 + 400_000, -870_000_000, Some(&row))
        };
        let mut doubted = far(3);
        doubted.flags = T_COAST;
        let audit = run(&[far(1), far(2), doubted], &[LEADER], &b);
        assert_eq!(counts(&audit), vec![0, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(audit.examples(Class::PositionInDoubt)[0].address, 3);
        let text = &audit.examples(Class::SharedAddress)[0].text;
        assert!(
            text.contains("report velocity 0 kt, previous report 2.0 s earlier 1.8"),
            "{text}"
        );
        assert_eq!(audit.examples(Class::SharedAddress)[0].address, 2);
    }

    // The identity row is the first row that is not a tag row, and only a block with a second such
    // row (the altitude) has one; an altitude-only block, however its altitude reads, has none.
    // REQ: OA-REG-085
    #[test]
    fn a_block_has_an_identity_row_only_when_an_altitude_row_follows_it() {
        assert_eq!(identity_row(&["UAL123", "350\u{2191}"]), Some("UAL123"));
        assert_eq!(
            identity_row(&["CA LA", "UAL123", "350", "CST"]),
            Some("UAL123")
        );
        assert_eq!(
            identity_row(&["ABCDEF", "-02?", "CST OLD 45"]),
            Some("ABCDEF")
        );
        assert_eq!(identity_row(&["-02?"]), None);
        assert_eq!(identity_row(&["017?", "CST"]), None);
        assert_eq!(identity_row(&["CA", "100T253"]), None);
        assert_eq!(identity_row(&[]), None);
        assert!(is_tag_row("CA LA") && is_tag_row("CST") && is_tag_row("ALT"));
        // The tags of a graded conflict alert are the display's, and no callsign.
        for tag in oa_display::core::traffic::CA_TAGS {
            assert!(is_tag_row(tag), "{tag}");
            assert_eq!(identity_row(&[tag, "UAL123", "350"]), Some("UAL123"));
        }
        assert!(is_tag_row("CA!! LA SUA") && is_tag_row("CA    RTE") && !is_tag_row("  "));
        assert!(!is_tag_row("UAL123") && !is_tag_row("CAL1") && !is_tag_row(""));
        // The mark of a shortened block is no part of the row it ends.
        assert!(is_tag_row("CA\u{bb}") && is_tag_row("UNC LQ\u{bb}"));
        assert!(!is_tag_row("UAL1\u{bb}") && !is_tag_row("  \u{bb}") && !is_tag_row("\u{bb}"));
    }

    // The book keeps each address's newest report by source time and every callsign it carried.
    // REQ: OA-REG-085
    #[test]
    fn the_book_keeps_the_newest_report_and_every_callsign() {
        use crate::input::{Identity, PositionAccuracy};
        let event = |source_ns: i64, call: Option<[u8; 8]>, lat: i32| NormalizedEvent {
            input_receipt_ns: source_ns,
            receipt_ns: source_ns,
            source_ns,
            sequence: 0,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: 7,
            },
            centre: *b"ZAU1",
            kind: EventKind::Position {
                latitude_e7: lat,
                longitude_e7: 0,
                altitude_ft: None,
                east_mmps: 0,
                north_mmps: 0,
                vertical_rate_fpm: None,
                track_callsign: call,
                accuracy: PositionAccuracy::FIXED_10M,
                squawk: None,
            },
        };
        let mut b = Book::default();
        b.note(&event(10 * NS_PER_S, Some(*b"AAA1    "), 1));
        b.note(&event(30 * NS_PER_S, None, 3));
        b.note(&event(20 * NS_PER_S, Some(*b"BBB2    "), 2));
        let held = b.newest.get(&7).unwrap();
        assert_eq!(
            (held.source_ns, held.lat_e7, held.callsign),
            (30 * NS_PER_S, 3, None)
        );
        assert_eq!(b.history.get(&7).unwrap().len(), 2);
        assert_eq!(b.addresses(), 1);
        let mut other = event(45 * NS_PER_S, None, 4);
        other.source = SourceKind::Route;
        b.note(&other);
        assert_eq!(b.newest.get(&7).unwrap().source_ns, 30 * NS_PER_S);
        assert_eq!(b.jump_counts(), (0, 0));
        // 5 nm in 40 s is 450 kt, and 5 nm in 10 s is 1800 kt.
        b.note(&event(70 * NS_PER_S, None, 3 + 833_334));
        assert_eq!(b.jump_counts(), (0, 0));
        b.note(&event(80 * NS_PER_S, None, 3 + 833_334 + 833_334));
        assert_eq!(b.jump_counts(), (1, 1));
        assert!(b.jumps[0].3 > 1500.0 && b.jumps[0].2 > 4.9);
        b.note(&event(81 * NS_PER_S, None, 3 + 833_334 + 833_334 + 1_000));
        assert_eq!(b.jump_counts(), (1, 1));
    }

    // A block within the attach distance needs no leader line, but when one leaves its symbol it
    // must end at the block; and a line is the target's own only when it starts inside the
    // target's symbol box, not when it starts within a few pixels of it.
    // REQ: OA-REG-085
    #[test]
    fn a_near_block_with_a_leader_that_ends_elsewhere_is_detached() {
        let b = book(&[(1, report(410_000_000, -870_000_000, None))]);
        // Symbol centre (500, 500) px; the box starts 20 px east.
        let near = {
            let mut t = drawn(1, 410_000_000, -870_000_000, Some("000001"));
            t.bounds = Some(TextBounds {
                x0: 520,
                y0: 480,
                x1: 580,
                y1: 520,
            });
            t
        };
        assert_eq!(
            counts(&run(std::slice::from_ref(&near), &[], &b)),
            vec![0; 11]
        );
        // A line to the block, and one that ends at it from the symbol's edge.
        assert_eq!(
            counts(&run(
                std::slice::from_ref(&near),
                &[(8100, 8000, 8320, 8000)],
                &b
            )),
            vec![0; 11]
        );
        let detached = run(std::slice::from_ref(&near), &[(8100, 8000, 8100, 7000)], &b);
        assert_eq!(counts(&detached), vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(detached.detached_with_leader, 1);
        // The end is within 8 px of the box or it is not: 8 px short joins, 8.0625 does not.
        assert_eq!(
            counts(&run(
                std::slice::from_ref(&near),
                &[(8100, 8000, 8192, 8000)],
                &b
            )),
            vec![0; 11]
        );
        assert_eq!(
            counts(&run(
                std::slice::from_ref(&near),
                &[(8100, 8000, 8191, 8000)],
                &b
            )),
            vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]
        );
        // A line that starts 11 px from the centre (outside the symbol box, inside the old 12 px)
        // belongs to no symbol here: it neither joins nor counts as leaving.
        assert_eq!(
            counts(&run(
                std::slice::from_ref(&near),
                &[(8176, 8000, 8176, 7000)],
                &b
            )),
            vec![0; 11]
        );
        let far = {
            let mut t = near;
            t.bounds = Some(TextBounds {
                x0: 600,
                y0: 480,
                x1: 660,
                y1: 520,
            });
            t
        };
        let other = run(&[far], &[(8176, 8000, 9600, 8000)], &b);
        assert_eq!(counts(&other), vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(other.detached_with_leader, 0);
    }

    // A block that shows the address in hex while the reports its track had taken carry a callsign is
    // counted, unless two callsigns were heard at one instant (the block then shows the address) or
    // the address reported none.
    // REQ: OA-REG-085
    #[test]
    fn a_block_with_no_callsign_while_its_reports_carry_one_is_counted() {
        let with = book(&[(
            0xABCDEF,
            report(410_000_000, -870_000_000, Some(b"UAL123  ")),
        )]);
        let hex = |t: &mut Drawn| {
            t.first_row = Some("ABCDEF".to_owned());
            t.column_callsign = [0; 8];
        };
        let mut t = drawn(0xABCDEF, 410_000_000, -870_000_000, Some("UAL123"));
        hex(&mut t);
        let audit = run(std::slice::from_ref(&t), &[LEADER], &with);
        assert_eq!(counts(&audit), vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert!(audit.examples(Class::NoCallsign)[0].text.contains("UAL123"));
        assert_eq!(audit.count(Class::NoCallsign), (1, 1));
        // The track carries the callsign and the block row shows the address: one more.
        let mut row_only = drawn(0xABCDEF, 410_000_000, -870_000_000, Some("UAL123"));
        row_only.first_row = Some("ABCDEF".to_owned());
        assert_eq!(counts(&run(&[row_only], &[LEADER], &with))[10], 1);
        // Two callsigns heard at one instant: the address is right.
        t.column_conflict = true;
        assert_eq!(
            counts(&run(std::slice::from_ref(&t), &[LEADER], &with)),
            vec![0; 11]
        );
        t.column_conflict = false;
        // An address that reported no callsign shows its address rightly.
        let without = book(&[(0xABCDEF, report(410_000_000, -870_000_000, None))]);
        assert_eq!(
            counts(&run(std::slice::from_ref(&t), &[LEADER], &without)),
            vec![0; 11]
        );
        // Judged by what its track had taken: a callsign reported after the track's last update
        // does not count against the address.
        let mut late = Book::default();
        late.recent.insert(
            0xABCDEF,
            vec![(T0 - 10 * NS_PER_S, None), (T0, Some(*b"UAL123  "))],
        );
        late.newest.insert(
            0xABCDEF,
            report(410_000_000, -870_000_000, Some(b"UAL123  ")),
        );
        t.track_ns = T0 - 5 * NS_PER_S;
        assert_eq!(
            counts(&run(std::slice::from_ref(&t), &[LEADER], &late)),
            vec![0; 11]
        );
        t.track_ns = T0;
        assert_eq!(counts(&run(&[t], &[LEADER], &late))[10], 1);
    }

    // What an address had reported when its track last took a report is kept per address, newest
    // last, six deep: a report that arrives late is put in its place, and another aircraft's newer
    // report neither moves it nor ages it out.
    // REQ: OA-REG-085
    #[test]
    fn the_callsign_at_a_time_survives_a_late_report_and_another_aircrafts_newer_one() {
        use crate::input::{Identity, PositionAccuracy};
        let event = |address: u32, second: i64, call: Option<[u8; 8]>| NormalizedEvent {
            input_receipt_ns: second * NS_PER_S,
            receipt_ns: second * NS_PER_S,
            source_ns: second * NS_PER_S,
            sequence: 0,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: address,
            },
            centre: *b"ZAU1",
            kind: EventKind::Position {
                latitude_e7: 0,
                longitude_e7: 0,
                altitude_ft: None,
                east_mmps: 0,
                north_mmps: 0,
                vertical_rate_fpm: None,
                track_callsign: call,
                accuracy: PositionAccuracy::FIXED_10M,
                squawk: None,
            },
        };
        let at = |b: &Book, address: u32, second: i64| b.callsign_at(address, second * NS_PER_S);
        let mut b = Book::default();
        b.note(&event(7, 10, Some(*b"AAA1    ")));
        b.note(&event(8, 50, Some(*b"ZZZ9    ")));
        // A late report of 7, older than its newest, while 8 has a newer one.
        b.note(&event(7, 20, None));
        b.note(&event(7, 15, Some(*b"BBB2    ")));
        assert_eq!(at(&b, 7, 9), None, "no report that old is kept");
        assert_eq!(at(&b, 7, 10), Some(Some(*b"AAA1    ")));
        assert_eq!(at(&b, 7, 14), Some(Some(*b"AAA1    ")));
        assert_eq!(at(&b, 7, 15), Some(Some(*b"BBB2    ")));
        assert_eq!(at(&b, 7, 19), Some(Some(*b"BBB2    ")));
        assert_eq!(
            at(&b, 7, 20),
            Some(None),
            "the report without one is the newest"
        );
        assert_eq!(at(&b, 7, 99), Some(None));
        assert_eq!(b.newest.get(&7).unwrap().source_ns, 20 * NS_PER_S);
        assert_eq!(b.newest.get(&7).unwrap().callsign, None);
        // A late report does not change what the newest one holds, the callsign time included.
        assert_eq!(b.newest.get(&7).unwrap().call_ns, Some(10 * NS_PER_S));
        assert_eq!(at(&b, 8, 60), Some(Some(*b"ZZZ9    ")));
        assert_eq!(at(&b, 8, 49), None);
        assert_eq!(at(&b, 9, 60), None, "an address with no report");
        // Two reports at one instant are one: the callsign either carried is kept.
        b.note(&event(7, 30, None));
        b.note(&event(7, 30, Some(*b"CCC3    ")));
        assert_eq!(at(&b, 7, 30), Some(Some(*b"CCC3    ")));
        assert_eq!(b.newest.get(&7).unwrap().callsign, Some(*b"CCC3    "));
        // Six are kept: the seventh ages the oldest out, and a late one older than all six is
        // not kept at all.
        for second in 31..=34 {
            b.note(&event(7, second, None));
        }
        assert_eq!(b.recent.get(&7).unwrap().len(), RECENT_REPORTS);
        assert_eq!(at(&b, 7, 16), None);
        assert_eq!(at(&b, 7, 20), Some(None));
        b.note(&event(7, 5, Some(*b"DDD4    ")));
        assert_eq!(b.recent.get(&7).unwrap().len(), RECENT_REPORTS);
        assert_eq!(at(&b, 7, 5), None);
        assert!(b.history.get(&7).unwrap().contains(b"DDD4    "));
        assert_eq!(b.newest.get(&7).unwrap().source_ns, 34 * NS_PER_S);
    }

    // Each half of the flash has its own counts, the aircraft in an alert apart from the others: the
    // blocks with and without the altitude, those not placed and those beyond the leader cap, the
    // leader lines and whose box they run through. The even second is the on half.
    // Mutation killed: the halves exchanged, a line or a box given to the wrong side, a line of no
    // block counted as a leader line of one.
    // REQ: OA-REG-085, OA-DSP-149
    #[test]
    fn each_half_of_the_flash_is_counted_by_itself() {
        // In an alert, symbol at (500, 500) px, its block 120 px east and its line through the other's.
        let mut alerting = drawn(1, 0, 0, Some("AAA1"));
        alerting.alerted = true;
        alerting.altitude = Altitude::Left;
        alerting.bounds = Some(TextBounds {
            x0: 620,
            y0: 480,
            x1: 680,
            y1: 520,
        });
        alerting.own_leader = Some((8100, 8000, 9920, 8000));
        // The other, symbol at (560, 700) px, its block 190 px north.
        let mut other = drawn(2, 0, 0, Some("BBB2"));
        other.centre = (8960, 11200);
        other.bounds = Some(TextBounds {
            x0: 550,
            y0: 490,
            x1: 600,
            y1: 510,
        });
        other.own_leader = Some((8960, 11100, 8960, 8160));
        let lines = [(8100, 8000, 9920, 8000), (8960, 11100, 8960, 8160)];
        let mut audit = Audit::default();
        let none = Book::default();
        audit.frame(T0, &[alerting.clone(), other.clone()], &lines, &none);
        alerting.bounds = None;
        alerting.own_leader = None;
        alerting.altitude = Altitude::Unknown;
        let stray = (16_000, 16_000, 17_600, 16_000);
        audit.frame(T0 + NS_PER_S, &[alerting, other], &[lines[1], stray], &none);
        let text = audit.report(&none);
        for row in [
            "flash on half: 1 frames, 0 pairs of leader lines crossing",
            "  on half, in an alert, blocks: 0 with the altitude, 1 without it, 0 of aircraft with no altitude, 0 not placed, 0 with no row, 0 beyond the leader cap",
            "  on half, others, blocks: 1 with the altitude, 0 without it, 0 of aircraft with no altitude, 0 not placed, 0 with no row, 1 beyond the leader cap",
            "  on half, in an alert, leader lines: 1 drawn, 1 through another block's box (0 of one in an alert, 1 of another), rate 1.000000",
            "  on half, others, leader lines: 1 drawn, 0 through another block's box (0 of one in an alert, 0 of another), rate 0.000000",
            "  on half, of no block, leader lines: 0 drawn, 0 through another block's box (0 of one in an alert, 0 of another), rate none drawn",
            "  on half, every line, leader lines: 2 drawn, 1 through another block's box (0 of one in an alert, 1 of another), rate 0.500000",
            "flash off half: 1 frames, 0 pairs of leader lines crossing",
            "  off half, in an alert, blocks: 0 with the altitude, 0 without it, 0 of aircraft with no altitude, 1 not placed, 0 with no row, 0 beyond the leader cap",
            "  on half, in an alert, not placed and with no altitude: 0",
            "  off half, in an alert, not placed and with no altitude: 1",
            "  off half, of no block, leader lines: 1 drawn, 0 through another block's box (0 of one in an alert, 0 of another), rate 0.000000",
            "  off half, every line, leader lines: 2 drawn, 0 through another block's box (0 of one in an alert, 0 of another), rate 0.000000",
        ] {
            assert!(text.lines().any(|line| line == row), "{row}\n{text}");
        }
        assert_eq!((audit.leaders_drawn, audit.crossings_block), (4, 1));
    }

    // The report names every class with its count, addresses and the first five examples only.
    // REQ: OA-REG-085
    #[test]
    fn the_report_names_each_class_and_keeps_five_examples() {
        let mut audit = Audit::default();
        for i in 0..8 {
            audit.add(
                Class::Detached,
                i,
                i * NS_PER_S,
                0x100 + i as u32,
                "x".into(),
            );
        }
        let mut b = book(&[(1, report(0, 0, None))]);
        b.jump_total = 2;
        b.jump_addresses.insert(1);
        b.jumps.push((1, 5, 12.5, 2000.0));
        let text = audit.report(&b);
        assert!(text.contains("drift: 8\n"), "{text}");
        assert!(text.contains("misassociation: 0\nswap: 0\n"), "{text}");
        assert!(
            text.contains("drift / block detached from its symbol: 8 block-frames, 8 addresses")
        );
        assert_eq!(audit.examples(Class::Detached).len(), EXAMPLES);
        assert_eq!(text.matches("address 00010").count(), 5);
        assert!(text.contains("1 addresses reported"), "{text}");
        assert!(
            text.contains("(over 1500 kt and 1 nm): 2, 1 addresses"),
            "{text}"
        );
        assert!(text
            .contains("address 000001 (receipt 5 ns): 12.5 nm from its previous report, 2000 kt"));
        assert!(text.contains("up to 32 0, 33-60 0, 61-100 0, 101-170 0, 171-330 0, over 330 0"));
    }
}

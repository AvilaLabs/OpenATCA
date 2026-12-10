//! Class: shell (RULESET B1, B7). What the browser build of the web demo drives (OA-DEMO-009,
//! OA-DEMO-010): a session on the committed cut, one page choice (free play or a scenario), the
//! entry line, a click, and the scope as RGBA pixels. The wasm shell `tools/oa-web-demo` exports this
//! as scalars and embeds the cut; the native `tests/web_replay.rs` runs the same code, which is
//! how a log is shown to replay to the same frame digests in both. Nothing here reads a file or a
//! clock.

use crate::core::drill::Drill;
use crate::core::flyout::FlyoutView;
use crate::core::jobs::JobCounts;
use crate::core::script::{Input, InputLog, Scenario, Session, SCENARIOS};
use crate::core::select::AircraftMark;
use crate::core::{DemoEngine, EngineError, SectorPosition, SCOPE_FRAME_PX, SCOPE_FRAME_STRIDE};
use crate::shell::cut::from_demo_assets_at;
use crate::shell::sector::parse_demo_sector;
use oa_display::core::toolbar::{Item, Mode, ToolbarState};

/// How much of the toolbar is drawn, as the page sets it.
pub use oa_display::core::toolbar::Mode as ToolbarMode;
use std::string::String;
use std::vec::Vec;

/// Aircraft with their callsigns: the ones offered to this position, and the ones about to leave it.
pub type JobToDo = (Vec<(u32, String)>, Vec<(u32, String)>);

/// The end of free play: the recorded hour.
pub const FREE_END_MS: u64 = 3_600_000;
/// Where the reference log of free play stops: past the reference entries of the first scenario.
pub const FREE_LOG_END_MS: u64 = 1_300_000;
const FRAME_BYTES: usize = SCOPE_FRAME_STRIDE as usize * SCOPE_FRAME_PX as usize;

/// The page's name for free play.
pub const FREE_TITLE: &str = "Free play";
/// What the page says about free play.
pub const FREE_BRIEF: &str =
    "The recorded hour from its start. Click an aircraft to select it, type an entry and press Enter.";

/// A page choice is a code: the low two bits are the choice (0 is free play, 1 to 3 the scenarios in order) and the
/// next three the position of our own sector (0 the choice's own, 1 to 4 as [`SectorPosition`] in the order LOW NW,
/// LOW SE, HIGH NW, HIGH SE). Free play is LOW NW by default. The conflict
/// scenario, whose aircraft are at 9,000 to 12,000 ft over the south-east half, is LOW SE; the level-off clears UAL2050,
/// which LOW NW owns, and watches UAL1604, which LOW SE owns, so it is LOW NW; the handoff scenario's
/// aircraft is at FL350 and enters over the north-west half, where WEST offers it, so it is HIGH NW.
pub const POSITION_SHIFT: u32 = 2;

/// The scenario of a page choice: 0 is free play, 1 to 3 are the scenarios in order.
pub fn scenario_of(code: u32) -> Result<Option<&'static Scenario>, EngineError> {
    if code >> (POSITION_SHIFT + 3) != 0 {
        return Err(EngineError::Scenario("no such choice"));
    }
    match code & 3 {
        0 => Ok(None),
        n => SCENARIOS
            .get(usize::try_from(n - 1).map_err(|_| EngineError::Scenario("no such choice"))?)
            .map(Some)
            .ok_or(EngineError::Scenario("no such choice")),
    }
}

/// The position of our own sector that a page choice is worked from.
pub fn position_of(code: u32) -> Result<SectorPosition, EngineError> {
    match (code >> POSITION_SHIFT) & 7 {
        0 => Ok(match code & 3 {
            0 | 3 => SectorPosition::LowNw,
            2 => SectorPosition::HighNw,
            _ => SectorPosition::LowSe,
        }),
        1 => Ok(SectorPosition::LowNw),
        2 => Ok(SectorPosition::LowSe),
        3 => Ok(SectorPosition::HighNw),
        4 => Ok(SectorPosition::HighSe),
        _ => Err(EngineError::Scenario("no such position")),
    }
}

/// The name of the position of a page choice.
pub fn position_name(code: u32) -> &'static str {
    position_of(code).map_or("", SectorPosition::name)
}

/// The title of a page choice.
pub fn title(choice: u32) -> &'static str {
    scenario_of(choice)
        .ok()
        .flatten()
        .map_or(FREE_TITLE, |scenario| scenario.title)
}

/// The brief of a page choice.
pub fn brief(choice: u32) -> &'static str {
    scenario_of(choice)
        .ok()
        .flatten()
        .map_or(FREE_BRIEF, |scenario| scenario.brief)
}

/// The three pinned assets of the page: the traffic cut, the sector with its flight plans, and the baked terrain
/// of the terrain warning, each with its SHA-256.
#[derive(Clone, Copy, Debug)]
pub struct Assets<'a> {
    pub cut: &'a [u8],
    pub cut_sha256: [u8; 32],
    pub sector: &'a [u8],
    pub sector_sha256: [u8; 32],
    pub terrain: &'a [u8],
    pub terrain_sha256: [u8; 32],
}

/// A session on the cut for a page choice, and the cut's licence line. The engine is large (a debug build keeps a
/// few copies of it on the stack), so it is built and moved into its session here, apart from the callers.
#[inline(never)]
fn load(assets: &Assets<'_>, code: u32) -> Result<(Session, String), EngineError> {
    let (mut engine, info) = from_demo_assets_at(
        assets.cut,
        assets.cut_sha256,
        assets.sector,
        assets.sector_sha256,
        position_of(code)?,
    )?;
    enable_terrain(&mut engine, assets)?;
    Ok((Session::new(engine, scenario_of(code)?)?, info.licence))
}

/// The terrain warning of the page: the baked terrain after its hash is checked, with the airports of the sector
/// asset (OA-DEMO-018).
pub fn enable_terrain(engine: &mut DemoEngine, assets: &Assets<'_>) -> Result<(), EngineError> {
    if oa_sha256::core::sha256::sha256(assets.terrain) != assets.terrain_sha256 {
        return Err(EngineError::Scenario(
            "terrain asset does not match its pinned hash",
        ));
    }
    let sector = parse_demo_sector(assets.sector, assets.sector_sha256, assets.cut_sha256)?;
    engine.enable_terrain(assets.terrain, &sector.airports())
}

/// One page session: the engine behind a [`Session`], and the pixels the page paints.
pub struct WebDemo {
    session: Session,
    pixels: Vec<u8>,
    end_ms: u64,
    licence: String,
}

impl WebDemo {
    /// Starts a choice on the cut: free play at the start of the hour, or a scenario at its start.
    pub fn new(assets: &Assets<'_>, choice: u32) -> Result<Self, EngineError> {
        let scenario = scenario_of(choice)?;
        let (mut session, licence) = load(assets, choice)?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(FRAME_BYTES)
            .map_err(|_| EngineError::Scenario("no room for the frame"))?;
        pixels.resize(FRAME_BYTES, 0);
        // The page paints pixels and has no use for their hash.
        session.set_frame_digests(false);
        Ok(Self {
            session,
            pixels,
            end_ms: scenario.map_or(FREE_END_MS, Scenario::end_ms),
            licence,
        })
    }

    /// Sets how much of the toolbar is drawn. The page opens it at start, so a controller finds the controls in the first
    /// minutes; a session starts with it off, and the frames of a log do not depend on it. Page state: nothing is logged.
    pub fn set_toolbar_mode(&mut self, mode: Mode) {
        self.session.set_toolbar_mode(mode);
    }

    /// Runs one second. True when the choice has ended and nothing ran.
    pub fn step(&mut self) -> Result<bool, EngineError> {
        let now = self.session.now_ms();
        if now >= self.end_ms {
            return Ok(true);
        }
        self.session.run_to(now + crate::core::script::STEP_MS)?;
        Ok(false)
    }

    /// A key of the entry line or a view key; `modifiers` bit 0 is shift.
    pub fn key(&mut self, usage: u32, modifiers: u32) -> Result<(), EngineError> {
        self.session.type_key(usage, modifiers)
    }

    /// Enter: the typed line is entered and logged.
    pub fn submit(&mut self) -> Result<(), EngineError> {
        self.session.submit_typed()
    }

    /// A click at a frame pixel selects the aircraft under it.
    pub fn click(&mut self, x: i32, y: i32) -> Result<(), EngineError> {
        self.session.click(x, y)
    }

    /// The pointer is over this pixel of the frame (a pixel off the frame when it has left): the aircraft there is
    /// marked in the next frame. Nothing is logged.
    pub fn hover(&mut self, x: i32, y: i32) {
        self.session.hover(x, y);
    }

    /// Sets the scope's text size, percent of today's (100, 125, 150, 175 or 200); a step that does not fit the frame is
    /// refused. Page state: nothing is logged and the session's log replays at any size.
    pub fn set_text_percent(&mut self, percent: u16) -> Result<(), EngineError> {
        self.session.set_text_percent(percent)
    }

    /// The area of the sector's interior the conflict alert banner covered in the last frame, pixels.
    pub const fn banner_cover_px(&self) -> u32 {
        self.session.banner_cover_px()
    }

    /// The scope's text size, percent of today's.
    pub const fn text_percent(&self) -> u16 {
        self.session.text_percent()
    }

    /// Where each aircraft of the last frame was drawn, for the tests of the clicks: address, symbol, block box.
    pub fn aircraft_marks(&self) -> Vec<AircraftMark> {
        self.session.engine().drawn_aircraft()
    }

    /// Pairs of data blocks the placement left overlapping in the last frame, and how many blocks it placed.
    pub fn placement_overlaps(&self) -> (u64, u64) {
        let c = self.session.engine().counters();
        (c.label_overlap_pairs, c.labels_placed)
    }

    /// The room the frame's display list was made with: lines, rects, circles, polylines, vertices, texts, text bytes.
    pub fn list_caps(&self) -> [usize; 7] {
        let c = self.session.engine().list_caps();
        [
            c.lines,
            c.rects,
            c.circles,
            c.polylines,
            c.poly_vertices,
            c.texts,
            c.text_bytes,
        ]
    }

    /// The neighbour that has offered this aircraft to the position and not been answered, by name.
    pub fn offered_by(&self, address: u32) -> Option<&'static str> {
        match self.session.engine().handoff_of(address) {
            Some(crate::Handoff::OfferedToUs(unit)) => Some(unit.name()),
            _ => None,
        }
    }

    /// What the job of the position has come to: offers in, handoffs out, left with no handoff.
    pub fn job_counts(&self) -> JobCounts {
        self.session.engine().job_counts()
    }

    /// The aircraft offered to this position and not yet accepted, and the owned ones about to leave.
    pub fn job_to_do(&self) -> JobToDo {
        let engine = self.session.engine();
        let named = |list: Vec<u32>| {
            list.into_iter()
                .map(|a| (a, engine.callsign_of(a)))
                .collect()
        };
        (named(engine.offered_to_us()), named(engine.leaving_soon()))
    }

    /// Every aircraft under a pixel of the last frame, nearest first.
    pub fn aircraft_under(&self, x: i32, y: i32) -> Vec<u32> {
        self.session.engine().aircraft_under(x, y)
    }

    /// The selected aircraft.
    pub fn selected(&self) -> Option<u32> {
        self.session.engine().selected_address()
    }

    /// What the toolbar's controls have set.
    pub fn toolbar_state(&self) -> ToolbarState {
        *self.session.engine().toolbar()
    }

    /// The toolbar's band in the last frame, `[x0, y0, x1, y1]`: empty when it is off.
    pub fn toolbar_band(&self) -> [i32; 4] {
        self.session.engine().toolbar_layout().band()
    }

    /// The range of the view, nautical miles.
    pub fn range_nm(&self) -> u16 {
        self.session.engine().range_nm()
    }

    /// Every item of the toolbar in the last frame: its box, its text and the control it is, if it is one.
    pub fn toolbar_items(&self) -> Vec<Item> {
        self.session.engine().toolbar_layout().items.clone()
    }

    /// The line under the scope that answers the last entry.
    pub fn response(&self) -> &str {
        self.session.engine().response()
    }

    /// Switches a failure drill (1 feed, 2 tracker, 3 conflict alert) on or off; it is logged.
    pub fn drill(&mut self, code: u32, on: bool) -> Result<(), EngineError> {
        let drill = Drill::of_code(code).ok_or(EngineError::Workstation("no such drill"))?;
        self.session.drill(drill, on)
    }

    /// The drills switched on, one bit each: bit 0 the feed, bit 1 the tracker, bit 2 conflict alert.
    pub fn drills(&self) -> u8 {
        self.session.engine().drills()
    }

    /// The answer before [`WebDemo::response`], also on the screen.
    pub fn earlier_response(&self) -> &str {
        self.session.engine().earlier_response()
    }

    /// The four lines of the selected aircraft's flight data in the console band, one per line, or nothing when no
    /// aircraft with a flight plan is selected.
    pub fn flight_lines(&self) -> String {
        let engine = self.session.engine();
        engine
            .selected_address()
            .and_then(|address| engine.flight_data(address))
            .map(|lines| lines.join("\n"))
            .unwrap_or_default()
    }

    /// The flyout open on a block, as the last frame drew it: whose, where, and each row that can be pressed.
    pub fn flyout(&self) -> Option<FlyoutView> {
        self.session.engine().flyout_view()
    }

    /// The box of an aircraft's altitude field and of its fourth line in the last frame, when it has them.
    pub fn field_boxes(&self, address: u32) -> (Option<[i32; 4]>, Option<[i32; 4]>) {
        self.session.engine().field_boxes(address)
    }

    /// The fourth-line free text an aircraft holds, and the altitude a pilot reported for it, feet.
    pub fn notes_of(&self, address: u32) -> (Option<String>, Option<i32>) {
        let engine = self.session.engine();
        (
            engine.free_text_of(address),
            engine.reported_altitude_of(address),
        )
    }

    /// What a flyout keeps clear of in the last frame: every alert text and the conflict banner, and the blocks and symbols of
    /// the aircraft that hold an alert.
    pub fn alert_regions(&self) -> Vec<[i32; 4]> {
        self.session.engine().alert_regions()
    }

    /// The altitude of an aircraft of the last frame, feet, or the display crate's `NO_ALT` when it has no Mode C.
    pub fn altitude_of(&self, address: u32) -> i32 {
        self.session.engine().altitude_of(address)
    }

    /// The cursor of the entry line, and whether a typed character replaces the one under it (the default) or is
    /// inserted.
    pub fn entry_cursor(&self) -> (usize, bool) {
        self.session.engine().entry_cursor()
    }

    /// What the page shows of the entry line besides its text: `7` the mode (`INS` in insert mode, empty in overstrike), `8` the
    /// cursor's place as a decimal number, `9` the flyout that is open (its kind and the aircraft) or empty with none.
    pub fn entry_state(&self, kind: u32) -> String {
        let engine = self.session.engine();
        match kind {
            7 if !engine.entry_cursor().1 => String::from("INS"),
            8 => engine.entry_cursor().0.to_string(),
            9 => engine
                .flyout_open()
                .map(|(kind, address)| {
                    format!(
                        "{} {}",
                        match kind {
                            crate::Kind::Altitude => "ALTITUDE",
                            crate::Kind::Fourth => "FOURTH",
                        },
                        engine.callsign_of(address)
                    )
                })
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// The line the recall key puts back: the last one entered, or empty.
    pub fn recall_text(&self) -> &str {
        self.session.engine().recall_text()
    }

    /// The characters of the entry line typed and not yet entered.
    pub fn entry_text(&self) -> &str {
        self.session.engine().entry_text()
    }

    /// How many characters of the entry line are typed and not yet entered.
    pub fn entry_len(&self) -> usize {
        self.session.engine().entry_text().len()
    }

    /// How many aircraft the last frame drew on the scope.
    pub fn aircraft_drawn(&self) -> usize {
        self.session.engine().frame_target_count()
    }

    /// How many aircraft the altitude filter left off the last frame.
    pub fn aircraft_filtered(&self) -> u64 {
        self.session.engine().counters().altitude_filtered
    }

    /// The text of the last frame drawn, one string a row.
    pub fn scope_texts(&self) -> Vec<String> {
        self.session.engine().frame_texts()
    }

    /// The pixel place of each text of the last frame drawn, in the order of `scope_texts`.
    pub fn scope_text_places(&self) -> Vec<(i32, i32)> {
        self.session.engine().frame_text_places()
    }

    /// The height of the header band of the last frame drawn, pixels: the map starts under it.
    pub fn scope_header_px(&self) -> u32 {
        self.session.engine().frame_header_px()
    }

    /// The alignment of each text of the last frame drawn (0 left, 1 centre, 2 right), in the order of `scope_texts`.
    pub fn scope_text_aligns(&self) -> Vec<u8> {
        self.session.engine().frame_text_aligns()
    }

    /// The size of each text of the last frame drawn, pixels, in the order of `scope_texts`.
    pub fn scope_text_sizes(&self) -> Vec<u8> {
        self.session.engine().frame_text_sizes()
    }

    /// Where each part of the scope is in the last frame drawn, for the page's guide layer.
    pub fn guide(&self) -> String {
        self.session.engine().guide_marks()
    }

    /// Draws the scope and returns its pixels as RGBA, 960 by 960, every alpha opaque.
    pub fn render(&mut self) -> Result<&[u8], EngineError> {
        self.session.render_rgba(&mut self.pixels)?;
        Ok(&self.pixels)
    }

    /// The time the session has reached.
    pub const fn now_ms(&self) -> u64 {
        self.session.now_ms()
    }

    /// Where the choice ends.
    pub const fn end_ms(&self) -> u64 {
        self.end_ms
    }

    /// The input log so far.
    pub fn log(&self) -> InputLog {
        self.session.log()
    }

    /// The cut's licence line, shown on the page.
    pub fn licence(&self) -> &str {
        &self.licence
    }
}

/// The log of the reference controller for a choice: its entries at their times, to the end of the
/// scenario, or for free play the first scenario's entries to [`FREE_LOG_END_MS`].
pub fn reference_log(assets: &Assets<'_>, choice: u32) -> Result<InputLog, EngineError> {
    let scenario = scenario_of(choice)?;
    let (mut session, _) = load(assets, choice)?;
    let free: &[Input] = SCENARIOS.first().map_or(&[], |s| s.solution);
    let inputs = scenario.map_or(free, |s| s.solution);
    for input in inputs {
        session.run_to(input.at_ms)?;
        session.enter(input.line)?;
    }
    session.run_to(scenario.map_or(FREE_LOG_END_MS, Scenario::end_ms))?;
    Ok(session.log())
}

/// Replays a log on a fresh engine and returns the digest of the scope's pixels at the start, after
/// every `interval_ms` of session time, after every entry and at the log's end.
pub fn replay_digests(
    assets: &Assets<'_>,
    choice: u32,
    log: &InputLog,
    interval_ms: u64,
) -> Result<Vec<[u8; 32]>, EngineError> {
    if interval_ms == 0 || interval_ms % crate::core::script::STEP_MS != 0 {
        return Err(EngineError::Time(
            "the interval is a whole number of seconds",
        ));
    }
    let (mut session, _) = load(assets, choice)?;
    let mut digests = Vec::new();
    digests.push(session.frame_digest()?);
    let mut next = session.now_ms().saturating_add(interval_ms);
    for (at_ms, line) in &log.entries {
        while next <= *at_ms {
            session.run_to(next)?;
            digests.push(session.frame_digest()?);
            next = next.saturating_add(interval_ms);
        }
        session.run_to(*at_ms)?;
        session.enter(line)?;
        digests.push(session.frame_digest()?);
    }
    while next <= log.end_ms {
        session.run_to(next)?;
        digests.push(session.frame_digest()?);
        next = next.saturating_add(interval_ms);
    }
    session.run_to(log.end_ms)?;
    digests.push(session.frame_digest()?);
    Ok(digests)
}

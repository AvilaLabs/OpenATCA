//! Class: shell (RULESET B1, B7). What the browser build of the web demo drives (OA-DEMO-009,
//! OA-DEMO-010): a session on the committed cut, one page choice (free play or a scenario), the
//! entry line, a click, and the scope as RGBA pixels. The wasm shell `tools/oa-web-demo` exports this
//! as scalars and embeds the cut; the native `tests/web_replay.rs` runs the same code, which is
//! how a log is shown to replay to the same frame digests in both. Nothing here reads a file or a
//! clock.

use crate::core::script::{Input, InputLog, Scenario, Session, SCENARIOS};
use crate::core::{DemoEngine, EngineError, DEMO_FRAME_HEIGHT, DEMO_FRAME_STRIDE};
use crate::shell::cut::from_demo_cut;
use std::string::String;
use std::vec::Vec;

/// The end of free play: the recorded hour.
pub const FREE_END_MS: u64 = 3_600_000;
/// Where the reference log of free play stops: past the reference entries of the first scenario.
pub const FREE_LOG_END_MS: u64 = 1_300_000;
const FRAME_BYTES: usize = DEMO_FRAME_STRIDE as usize * DEMO_FRAME_HEIGHT as usize;

/// The page's name for free play.
pub const FREE_TITLE: &str = "Free play";
/// What the page says about free play.
pub const FREE_BRIEF: &str =
    "The recorded hour from its start. Click an aircraft to select it, type an entry and press Enter.";

/// The scenario of a page choice: 0 is free play, 1 to 3 are the scenarios in order.
pub fn scenario_of(choice: u32) -> Result<Option<&'static Scenario>, EngineError> {
    match choice {
        0 => Ok(None),
        n => SCENARIOS
            .get(usize::try_from(n - 1).map_err(|_| EngineError::Scenario("no such choice"))?)
            .map(Some)
            .ok_or(EngineError::Scenario("no such choice")),
    }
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

fn load(cut: &[u8], sha256: [u8; 32]) -> Result<(DemoEngine, String), EngineError> {
    let (engine, info) = from_demo_cut(cut, sha256)?;
    Ok((engine, info.licence))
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
    pub fn new(cut: &[u8], sha256: [u8; 32], choice: u32) -> Result<Self, EngineError> {
        let scenario = scenario_of(choice)?;
        let (engine, licence) = load(cut, sha256)?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(FRAME_BYTES)
            .map_err(|_| EngineError::Scenario("no room for the frame"))?;
        pixels.resize(FRAME_BYTES, 0);
        let mut session = Session::new(engine, scenario)?;
        // The page paints pixels and has no use for their hash.
        session.set_frame_digests(false);
        Ok(Self {
            session,
            pixels,
            end_ms: scenario.map_or(FREE_END_MS, Scenario::end_ms),
            licence,
        })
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

    /// Draws the scope and returns its pixels as RGBA, 1280 by 720, every alpha opaque.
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
pub fn reference_log(cut: &[u8], sha256: [u8; 32], choice: u32) -> Result<InputLog, EngineError> {
    let scenario = scenario_of(choice)?;
    let (engine, _) = load(cut, sha256)?;
    let mut session = Session::new(engine, scenario)?;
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
    cut: &[u8],
    sha256: [u8; 32],
    choice: u32,
    log: &InputLog,
    interval_ms: u64,
) -> Result<Vec<[u8; 32]>, EngineError> {
    if interval_ms == 0 || interval_ms % crate::core::script::STEP_MS != 0 {
        return Err(EngineError::Time(
            "the interval is a whole number of seconds",
        ));
    }
    let (engine, _) = load(cut, sha256)?;
    let mut session = Session::new(engine, scenario_of(choice)?)?;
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

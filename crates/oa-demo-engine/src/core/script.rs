//! Class: core (RULESET B1, B7). The three scripted scenarios of the web demo and the session that runs
//! them (OA-DEMO-009). A scenario is a window of the recorded hour, the neighbours' scripted actions in
//! it, and the entries a reference controller makes to reach its outcome. A [`Session`] steps the
//! engine one second at a time, applies the script and the controller's entries, and keeps every entry
//! in an [`InputLog`], which replays to the same frames. Nothing here reads a clock or a file, and
//! nothing is random.

extern crate alloc;
use super::bar::BarPress;
use super::drill::{self, Drill};
use super::flyout::{Kind, Press, Zone};
use super::handoff::Handoff;
use super::{DemoEngine, EngineError};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use oa_display::core::console::DemoUnit;

/// A scenario starts this long before its first event, so that the tracks are confirmed.
pub const LEAD_MS: u64 = 180_000;
/// A scenario ends this long after its last event.
pub const TAIL_MS: u64 = 120_000;
/// One session step, milliseconds.
pub const STEP_MS: u64 = 1_000;
/// The longest entry a session takes, bytes: the engine's entry line.
pub const MAX_ENTRY_BYTES: usize = 96;
/// The most entries a session keeps, and so the most a log holds.
pub const MAX_LOG_ENTRIES: usize = 4_096;
/// Whether a log of `entries` entries is within [`MAX_LOG_ENTRIES`].
pub const fn log_fits(entries: usize) -> bool {
    entries <= MAX_LOG_ENTRIES
}
/// The bytes of a log's header: the magic, the end time and the count.
const LOG_HEADER_BYTES: usize = 8 + 8 + 4;
/// The bytes of an entry besides its text: the time, the kind and the length.
const LOG_ENTRY_FIXED_BYTES: usize = 8 + 1 + 2;
/// The most bytes a log can take: the header and [`MAX_LOG_ENTRIES`] entries of the longest line.
pub const MAX_LOG_BYTES: usize =
    LOG_HEADER_BYTES + MAX_LOG_ENTRIES * (LOG_ENTRY_FIXED_BYTES + MAX_ENTRY_BYTES);

/// What a neighbour does in a scenario.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, a handful per scenario.
pub enum Action {
    /// The neighbour holds the flight with this address.
    Hold { address: u32, unit: DemoUnit },
    /// The neighbour that holds the flight offers it to this position.
    Offer { address: u32 },
}

/// A neighbour's action at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, a handful per scenario.
pub struct Event {
    pub at_ms: u64,
    pub action: Action,
}

/// An entry of the reference controller at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, a handful per scenario.
pub struct Input {
    pub at_ms: u64,
    pub line: &'static str,
}

/// One scripted scenario.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, three in all.
pub struct Scenario {
    pub id: &'static str,
    pub title: &'static str,
    /// What the controller is asked to do, as the page says it.
    pub brief: &'static str,
    /// The time of the first event the controller must see: the alert, the offer or the first entry.
    pub first_event_ms: u64,
    /// The time of the last event of the scenario's outcome.
    pub last_event_ms: u64,
    /// The two aircraft the scenario is about, when it is about a pair: the alert list names their alert first.
    pub pair: Option<(u32, u32)>,
    /// The neighbours' actions, in time order.
    pub events: &'static [Event],
    /// The reference controller's entries, in time order.
    pub solution: &'static [Input],
}

impl Scenario {
    /// Where the scenario starts: [`LEAD_MS`] before its first event.
    pub const fn start_ms(&self) -> u64 {
        self.first_event_ms.saturating_sub(LEAD_MS)
    }

    /// Where the scenario ends: [`TAIL_MS`] after its last event.
    pub const fn end_ms(&self) -> u64 {
        self.last_event_ms.saturating_add(TAIL_MS)
    }
}

/// The address of DAL530.
pub const DAL530: u32 = 0xA4_3B91;
/// The address of UAL1305.
pub const UAL1305: u32 = 0xA5_DCDE;
/// The address of UAL499.
pub const UAL499: u32 = 0xA1_272F;
/// The address of UAL2050.
pub const UAL2050: u32 = 0xA0_B867;
/// The address of UAL1604.
pub const UAL1604: u32 = 0xAD_22E1;

/// The three scenarios. Their times are not the design's straight-line estimates but what the
/// product's own conflict alert and the engine measured on the committed cut, with the reference
/// controller's entries (the tests in `tests/scenarios.rs` pin each of them).
pub const SCENARIOS: [Scenario; 3] = [
    Scenario {
        id: "conflict",
        title: "Conflict alert you can resolve",
        brief: "DAL530 descends toward UAL1305. Select DAL530 and enter ASSIGNED 11000.",
        // The alert of DAL530 and UAL1305 opens at 1178 s and stays open (an earlier one-scan alert
        // at 1124 s is outside the three minutes). The alert ends at 1193 s once DAL530 is level.
        first_event_ms: 1_178_000,
        last_event_ms: 1_193_000,
        pair: Some((DAL530, UAL1305)),
        events: &[],
        solution: &[
            Input {
                at_ms: 1_181_000,
                line: "SELECT A43B91",
            },
            Input {
                at_ms: 1_184_000,
                line: "ASSIGNED 11000",
            },
        ],
    },
    Scenario {
        id: "handoff",
        title: "Handoff",
        brief: "WEST offers UAL499 about 3 minutes in (4x gets there sooner). When the offer shows, enter UAL499 to accept it; later enter EAST UAL499 to hand it off. EAST takes it 10 s later.",
        // UAL499 is on the scope from 718 s. WEST offers it at 750 s; EAST takes it 10 s after the
        // controller's offer at 1830 s.
        first_event_ms: 750_000,
        last_event_ms: 1_840_000,
        pair: None,
        events: &[
            Event {
                at_ms: 0,
                action: Action::Hold {
                    address: UAL499,
                    unit: DemoUnit::West,
                },
            },
            Event {
                at_ms: 750_000,
                action: Action::Offer { address: UAL499 },
            },
        ],
        solution: &[
            Input {
                at_ms: 758_000,
                line: "UAL499",
            },
            Input {
                at_ms: 1_830_000,
                line: "EAST UAL499",
            },
        ],
    },
    Scenario {
        id: "level-off",
        title: "Level-off",
        brief: "Select UAL2050 and enter ASSIGNED 10000; watch UAL1604.",
        // The pair's first alert opens at 1546 s; the entries are at 1552 s and 1555 s, and UAL1604
        // alerts with UAL2050 again once it is level on 10,000 ft, at 1618 s.
        first_event_ms: 1_546_000,
        last_event_ms: 1_618_000,
        pair: Some((UAL2050, UAL1604)),
        events: &[],
        solution: &[
            Input {
                at_ms: 1_552_000,
                line: "SELECT A0B867",
            },
            Input {
                at_ms: 1_555_000,
                line: "ASSIGNED 10000",
            },
        ],
    },
];

/// The entries of an input log, with the time the session reached.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, one per session.
pub struct InputLog {
    pub entries: Vec<(u64, String)>,
    pub end_ms: u64,
}

const LOG_MAGIC: &[u8; 8] = b"OAIL1\0\0\0";
const KIND_ENTRY: u8 = 1;
/// An entry that switches a failure drill, see [`drill::parse_line`].
const KIND_DRILL: u8 = 2;
const TOO_MANY_ENTRIES: &str = "input log has more entries than a session keeps";
const ENTRY_TOO_LONG: &str = "input log entry is longer than the entry line";

impl InputLog {
    /// The log as bytes: the magic, the end time, the count, then each entry as its time, its kind
    /// (1, an entry), its length and its bytes. A log with more than [`MAX_LOG_ENTRIES`] entries or
    /// an entry longer than [`MAX_ENTRY_BYTES`] is refused: nothing is cut to fit.
    pub fn encode(&self) -> Result<Vec<u8>, &'static str> {
        if !log_fits(self.entries.len()) {
            return Err(TOO_MANY_ENTRIES);
        }
        let mut out = Vec::new();
        out.extend_from_slice(LOG_MAGIC);
        out.extend_from_slice(&u64::to_le_bytes(self.end_ms));
        out.extend_from_slice(&u32::to_le_bytes(
            u32::try_from(self.entries.len()).map_err(|_| TOO_MANY_ENTRIES)?,
        ));
        for (at_ms, line) in &self.entries {
            if line.len() > MAX_ENTRY_BYTES {
                return Err(ENTRY_TOO_LONG);
            }
            out.extend_from_slice(&u64::to_le_bytes(*at_ms));
            out.push(if drill::parse_line(line).is_some() {
                KIND_DRILL
            } else {
                KIND_ENTRY
            });
            out.extend_from_slice(&u16::to_le_bytes(
                u16::try_from(line.len()).map_err(|_| ENTRY_TOO_LONG)?,
            ));
            out.extend_from_slice(line.as_bytes());
        }
        Ok(out)
    }

    /// Reads a log. It is refused when it is longer than [`MAX_LOG_BYTES`] (before anything is read),
    /// the magic, a count or a length is wrong, the count is above [`MAX_LOG_ENTRIES`], a kind is
    /// unknown, times go backwards or past the end, an entry is longer than [`MAX_ENTRY_BYTES`], is
    /// not printable ASCII or has a character the entry line cannot type, or bytes are left over.
    pub fn decode(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > MAX_LOG_BYTES {
            return Err("input log is longer than any log can be");
        }
        let mut at = 0usize;
        let mut take = |n: usize| -> Result<&[u8], &'static str> {
            let end = at.checked_add(n).ok_or("log offset overflow")?;
            let part = bytes.get(at..end).ok_or("log is shorter than it says")?;
            at = end;
            Ok(part)
        };
        if take(8)? != LOG_MAGIC {
            return Err("not an input log");
        }
        let end_ms = u64::from_le_bytes(take(8)?.try_into().map_err(|_| "log end time")?);
        let count = u32::from_le_bytes(take(4)?.try_into().map_err(|_| "log count")?);
        if !usize::try_from(count).is_ok_and(log_fits) {
            return Err(TOO_MANY_ENTRIES);
        }
        let mut entries = Vec::new();
        let mut last = 0u64;
        for _ in 0..count {
            let at_ms = u64::from_le_bytes(take(8)?.try_into().map_err(|_| "log time")?);
            let kind = *take(1)?.first().ok_or("log kind")?;
            let len = usize::from(u16::from_le_bytes(
                take(2)?.try_into().map_err(|_| "log length")?,
            ));
            let text = take(len)?;
            let drill_line = core::str::from_utf8(text)
                .ok()
                .is_some_and(|line| drill::parse_line(line).is_some());
            if kind != KIND_ENTRY && kind != KIND_DRILL {
                return Err("input log kind is unknown");
            }
            if (kind == KIND_DRILL) != drill_line {
                return Err("input log kind does not match its entry");
            }
            if at_ms < last || at_ms > end_ms {
                return Err("input log times are out of order or past its end");
            }
            if len > MAX_ENTRY_BYTES || !text.iter().all(|b| (0x20..0x7f).contains(b)) {
                return Err("input log entry is not a short printable line");
            }
            if !text.iter().all(|&b| key_of(b).is_some()) {
                return Err("input log entry has a character the entry line cannot type");
            }
            last = at_ms;
            entries.push((
                at_ms,
                String::from_utf8(text.to_vec()).map_err(|_| "log entry text")?,
            ));
        }
        if at != bytes.len() {
            return Err("input log has bytes left over");
        }
        Ok(Self { entries, end_ms })
    }
}

/// One run of the engine, free play or a scenario, one second at a time.
pub struct Session {
    engine: alloc::boxed::Box<DemoEngine>,
    scenario: Option<&'static Scenario>,
    now_ms: u64,
    next_event: usize,
    entries: Vec<(u64, String)>,
}

/// The HID usage and modifier of a character of an entry, or none.
fn key_of(ch: u8) -> Option<(u32, u32)> {
    match ch {
        b'a'..=b'z' => Some((0x04 + u32::from(ch - b'a'), 0)),
        b'A'..=b'Z' => Some((0x04 + u32::from(ch - b'A'), 0)),
        b'1'..=b'9' => Some((0x1e + u32::from(ch - b'1'), 0)),
        b'0' => Some((0x27, 0)),
        b' ' => Some((0x2c, 0)),
        b'_' => Some((0x2d, 1)),
        _ => None,
    }
}

impl Session {
    /// Starts a session on an engine: free play at the start of the hour, or a scenario at its start.
    /// The engine is stepped to the start second by second, applying the script as it goes.
    pub fn new(
        engine: DemoEngine,
        scenario: Option<&'static Scenario>,
    ) -> Result<Self, EngineError> {
        let mut session = Self {
            // On the heap: the engine is a quarter of a megabyte, too much to move about a browser's stack.
            engine: alloc::boxed::Box::new(engine),
            scenario,
            now_ms: 0,
            next_event: 0,
            entries: Vec::new(),
        };
        session
            .engine
            .set_scenario_pair(scenario.and_then(|s| s.pair));
        session.engine.set_job_loop(scenario.is_none());
        session.apply_due_events()?;
        let start = scenario.map_or(0, Scenario::start_ms);
        session.run_to(start)?;
        Ok(session)
    }

    /// Replays a log on a fresh engine: the same entries at the same times, to the log's end.
    pub fn replay(
        engine: DemoEngine,
        scenario: Option<&'static Scenario>,
        log: &InputLog,
    ) -> Result<Self, EngineError> {
        if !log_fits(log.entries.len()) {
            return Err(EngineError::Workstation(TOO_MANY_ENTRIES));
        }
        let mut session = Self::new(engine, scenario)?;
        for (at_ms, line) in &log.entries {
            session.run_to(*at_ms)?;
            session.enter(line)?;
        }
        session.run_to(log.end_ms)?;
        Ok(session)
    }

    fn apply_due_events(&mut self) -> Result<(), EngineError> {
        let Some(scenario) = self.scenario else {
            return Ok(());
        };
        while let Some(event) = scenario.events.get(self.next_event) {
            if event.at_ms > self.now_ms {
                break;
            }
            match event.action {
                Action::Hold { address, unit } => self.engine.script_hold(address, unit)?,
                Action::Offer { address } => self.engine.script_offer(address)?,
            }
            self.next_event += 1;
        }
        Ok(())
    }

    /// Steps to `ms`, a whole number of seconds not before now: each second the script's due actions
    /// are applied, then the engine runs the second.
    pub fn run_to(&mut self, ms: u64) -> Result<(), EngineError> {
        if ms < self.now_ms || ms % STEP_MS != 0 {
            return Err(EngineError::Time(
                "a session runs forward to a whole second",
            ));
        }
        while self.now_ms < ms {
            self.now_ms += STEP_MS;
            self.apply_due_events()?;
            self.engine.advance_to(self.now_ms)?;
        }
        Ok(())
    }

    /// Types a line and presses Enter, as the page does, after drawing the scope so that a `SELECT`
    /// finds its aircraft. The entry is logged at the time of the last step.
    /// A line is taken whole or not at all: every character is checked before the first key is
    /// pressed, so a refused line leaves the entry buffer as it was.
    pub fn enter(&mut self, line: &str) -> Result<(), EngineError> {
        if !log_fits(self.entries.len().saturating_add(1)) {
            return Err(EngineError::Workstation(TOO_MANY_ENTRIES));
        }
        if line.len() > MAX_ENTRY_BYTES {
            return Err(EngineError::Workstation(
                "entry is longer than the entry line",
            ));
        }
        if let Some((drill, on)) = drill::parse_line(line) {
            self.engine.set_drill(drill, on);
            self.entries.push((self.now_ms, String::from(line)));
            return Ok(());
        }
        let keys = line
            .bytes()
            .map(key_of)
            .collect::<Option<Vec<(u32, u32)>>>()
            .ok_or(EngineError::Workstation(
                "no key for that character of the entry",
            ))?;
        self.engine.render_frame()?;
        for (usage, modifiers) in keys {
            self.engine.handle_key(usage, modifiers, true, false)?;
        }
        self.engine.handle_key(0x28, 0, true, false)?;
        self.entries.push((self.now_ms, String::from(line)));
        Ok(())
    }

    /// Fills the log with `n` empty entries at the present time, without stepping the engine, to test
    /// the bound on the log.
    #[cfg(test)]
    pub(super) fn pad_log(&mut self, n: usize) {
        for _ in 0..n {
            self.entries.push((self.now_ms, String::new()));
        }
    }

    /// Switches a failure drill on or off. It is logged as an entry and replays, and a typed line that names
    /// it does the same.
    pub fn drill(&mut self, drill: Drill, on: bool) -> Result<(), EngineError> {
        self.enter(&drill::line_of(drill, on))
    }

    /// Presses one key of the entry line, or a view key, as the page does. Nothing is logged until
    /// the line is entered with [`Session::submit_typed`].
    pub fn type_key(&mut self, usage: u32, modifiers: u32) -> Result<(), EngineError> {
        self.engine.handle_key(usage, modifiers, true, false)
    }

    /// Enters what has been typed: the line is emptied and then entered as [`Session::enter`] does,
    /// in capitals, so that it is logged and replays. An empty line does nothing.
    pub fn submit_typed(&mut self) -> Result<(), EngineError> {
        let line = self.engine.entry_text().to_ascii_uppercase();
        self.engine.clear_entry();
        if line.is_empty() {
            return Ok(());
        }
        let done = self.enter(&line);
        // The line is entered, and a flyout that offered it has done its work.
        self.engine.close_flyout();
        done
    }

    /// A click selects the aircraft under it as `SELECT address`, which is logged and replays; text
    /// already typed stays in the entry line. A click on nothing does nothing.
    pub fn click(&mut self, x: i32, y: i32) -> Result<(), EngineError> {
        self.engine.render_frame()?;
        // A press on a control of the toolbar is the entry that control stands for, entered as a typed line is; a press
        // in the band on no control does nothing (OA-UI-041).
        match self.engine.toolbar_press(x, y) {
            BarPress::Line(line) => {
                self.engine.close_flyout();
                return self.enter_pointed(&line);
            }
            BarPress::Band => {
                self.engine.close_flyout();
                return Ok(());
            }
            BarPress::Outside => {}
        }
        // A click on an open flyout is the flyout's; a second on the choice written on the entry line enters that line as
        // Enter would. A click off the flyout shuts it and then is a click like any other (OA-UI-031).
        match self.engine.flyout_press(x, y) {
            Press::Send => return self.submit_typed(),
            Press::Taken => return Ok(()),
            Press::Outside => self.engine.close_flyout(),
        }
        let Some(address) = self.engine.pick_for_click(x, y) else {
            return Ok(());
        };
        let zone = self.engine.zone_at(address, x, y);
        let typed = String::from(self.engine.entry_text());
        // The selecting entry is the click's own, not a line the controller typed, so it is not the one to recall.
        let recall = String::from(self.engine.line.last());
        self.engine.clear_entry();
        let mut done = self.enter(&format!("SELECT {address:06X}"));
        // A click on the block of an aircraft a neighbour has offered to this position accepts it: the entry is the
        // callsign alone, as typed (OA-UI-034).
        let accepts = zone != Zone::Symbol
            && matches!(
                self.engine.handoff_of(address),
                Some(Handoff::OfferedToUs(_))
            );
        if accepts && done.is_ok() {
            let flid = self.engine.flid_of(address);
            done = self.enter(&flid);
        }
        self.engine.clear_entry();
        for (usage, modifiers) in typed.bytes().filter_map(key_of) {
            self.engine.handle_key(usage, modifiers, true, false)?;
        }
        self.engine.line.restore_last(&recall);
        if done.is_ok() && !accepts {
            match zone {
                Zone::Altitude => {
                    self.engine.open_flyout(Kind::Altitude, address);
                }
                Zone::Fourth => {
                    self.engine.open_flyout(Kind::Fourth, address);
                }
                Zone::Symbol | Zone::Block => {}
            }
        }
        done
    }

    /// Enters a line a pointer wrote, as a typed one is, and leaves what was typed and not yet entered as it was.
    fn enter_pointed(&mut self, line: &str) -> Result<(), EngineError> {
        let typed = String::from(self.engine.entry_text());
        // The pointed entry is not a line the controller typed, so it is not the one to recall.
        let recall = String::from(self.engine.line.last());
        self.engine.clear_entry();
        let done = self.enter(line);
        self.engine.clear_entry();
        for (usage, modifiers) in typed.bytes().filter_map(key_of) {
            self.engine.handle_key(usage, modifiers, true, false)?;
        }
        self.engine.line.restore_last(&recall);
        done
    }

    /// The pointer is over a pixel of the frame: the aircraft there is marked. It is page state, never logged.
    pub fn hover(&mut self, x: i32, y: i32) {
        self.engine.set_hover(x, y);
    }

    /// How much of the toolbar is drawn, see [`DemoEngine::set_toolbar_mode`]. Page state, never logged.
    pub fn set_toolbar_mode(&mut self, mode: oa_display::core::toolbar::Mode) {
        self.engine.set_toolbar_mode(mode);
    }

    /// The scope's text size, see [`DemoEngine::set_text_percent`]. It is page state, never logged.
    pub fn set_text_percent(&mut self, percent: u16) -> Result<(), EngineError> {
        self.engine.set_text_percent(percent)
    }

    /// The area of the sector's interior the conflict alert banner covered in the last frame, pixels.
    pub const fn banner_cover_px(&self) -> u32 {
        self.engine.banner_cover_px()
    }

    /// The scope's text size, percent of today's.
    pub const fn text_percent(&self) -> u16 {
        self.engine.text_percent()
    }

    /// Turns the hash of each drawn frame on or off, see [`DemoEngine::set_frame_digests`].
    pub fn set_frame_digests(&mut self, on: bool) {
        self.engine.set_frame_digests(on);
    }

    /// Draws the scope into `out` as RGBA, opaque, one pass over the engine's BGRX pixels. `out` is
    /// exactly one frame long.
    pub fn render_rgba(&mut self, out: &mut [u8]) -> Result<(), EngineError> {
        let frame = self.engine.render_frame()?;
        if out.len() != frame.pixels.len() {
            return Err(EngineError::Scenario("the output is not one frame long"));
        }
        // A whole pixel at a time: the engine's little-endian word is 0xXXRRGGBB, the page's is
        // 0xFFBBGGRR, so red and blue swap and alpha is set. Four byte moves a pixel took about a fifth of a
        // frame's time natively and more in the browser.
        for (to, from) in out.chunks_exact_mut(4).zip(frame.pixels.chunks_exact(4)) {
            if let (Ok(to), Ok(from)) = (<&mut [u8; 4]>::try_from(to), <[u8; 4]>::try_from(from)) {
                let word = u32::from_le_bytes(from);
                let swapped =
                    (word & 0x0000_ff00) | (word << 16 & 0x00ff_0000) | (word >> 16 & 0x0000_00ff);
                *to = u32::to_le_bytes(swapped | 0xff00_0000);
            }
        }
        Ok(())
    }

    /// Draws the scope and returns the digest of its pixels.
    pub fn frame_digest(&mut self) -> Result<[u8; 32], EngineError> {
        Ok(self.engine.render_frame()?.pixel_digest)
    }

    /// The time the session has reached.
    pub const fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// The engine, for what it shows.
    pub const fn engine(&self) -> &DemoEngine {
        &self.engine
    }

    /// The scenario, if there is one.
    pub const fn scenario(&self) -> Option<&'static Scenario> {
        self.scenario
    }

    /// Every entry so far, and the time reached.
    pub fn log(&self) -> InputLog {
        InputLog {
            entries: self.entries.clone(),
            end_ms: self.now_ms,
        }
    }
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

    fn log() -> InputLog {
        InputLog {
            entries: alloc::vec![
                (1_000, String::from("SELECT A43B91")),
                (1_000, String::from("ASSIGNED 11000")),
                (7_000, String::new()),
            ],
            end_ms: 9_000,
        }
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_log_encodes_to_fixed_bytes_and_reads_back() {
        let bytes = log().encode().unwrap();
        let mut want = Vec::new();
        want.extend_from_slice(b"OAIL1\0\0\0");
        want.extend_from_slice(&9_000u64.to_le_bytes());
        want.extend_from_slice(&3u32.to_le_bytes());
        for (at, text) in [
            (1_000u64, "SELECT A43B91"),
            (1_000, "ASSIGNED 11000"),
            (7_000, ""),
        ] {
            want.extend_from_slice(&at.to_le_bytes());
            want.push(1);
            want.extend_from_slice(&(text.len() as u16).to_le_bytes());
            want.extend_from_slice(text.as_bytes());
        }
        assert_eq!(bytes, want);
        assert_eq!(InputLog::decode(&bytes), Ok(log()));
        let empty = InputLog::default();
        assert_eq!(InputLog::decode(&empty.encode().unwrap()), Ok(empty));
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_log_that_is_wrong_in_any_part_is_refused_with_its_reason() {
        let good = log().encode().unwrap();
        let with = |edit: &dyn Fn(&mut Vec<u8>)| {
            let mut b = good.clone();
            edit(&mut b);
            InputLog::decode(&b)
        };
        assert_eq!(with(&|b| b[0] = b'X'), Err("not an input log"));
        assert_eq!(
            InputLog::decode(&good[..7]),
            Err("log is shorter than it says")
        );
        assert_eq!(InputLog::decode(&[]), Err("log is shorter than it says"));
        // Every cut of the bytes is refused, and one more byte is refused.
        for n in 0..good.len() {
            assert!(InputLog::decode(&good[..n]).is_err(), "{n}");
        }
        assert_eq!(with(&|b| b.push(0)), Err("input log has bytes left over"));
        // The first entry's kind is at 8 + 8 + 4 + 8.
        assert_eq!(
            with(&|b| b[28] = 2),
            Err("input log kind does not match its entry")
        );
        assert_eq!(with(&|b| b[28] = 3), Err("input log kind is unknown"));
        assert_eq!(with(&|b| b[28] = 0), Err("input log kind is unknown"));
        // Times: the second entry before the first, and the last past the end.
        let second = 28 + 1 + 2 + 13;
        assert_eq!(
            with(&|b| b[second..second + 8].copy_from_slice(&999u64.to_le_bytes())),
            Err("input log times are out of order or past its end")
        );
        assert!(with(&|b| b[second..second + 8].copy_from_slice(&1_000u64.to_le_bytes())).is_ok());
        let third = second + 8 + 1 + 2 + 14;
        assert_eq!(
            with(&|b| b[third..third + 8].copy_from_slice(&9_001u64.to_le_bytes())),
            Err("input log times are out of order or past its end")
        );
        assert!(with(&|b| b[third..third + 8].copy_from_slice(&9_000u64.to_le_bytes())).is_ok());
        // Text: a control byte, a byte past ASCII, space and tilde are the ends of the printable range.
        let text = 28 + 1 + 2;
        assert_eq!(
            with(&|b| b[text] = 0x1f),
            Err("input log entry is not a short printable line")
        );
        assert_eq!(
            with(&|b| b[text] = 0x7f),
            Err("input log entry is not a short printable line")
        );
        assert!(with(&|b| b[text] = 0x20).is_ok());
        // Printable but with no key on the entry line (a tilde, a full stop): refused with its own reason.
        for ch in [b'~', b'.', b'-', b'/', b'@', b'`', b'{'] {
            assert_eq!(
                with(&|b| b[text] = ch),
                Err("input log entry has a character the entry line cannot type"),
                "{ch}"
            );
        }
        for ch in [b'a', b'Z', b'0', b'9', b'_', b' '] {
            assert!(with(&|b| b[text] = ch).is_ok(), "{ch}");
        }
        // An entry of exactly the entry line's length is taken; one more byte is not.
        let long = |n: usize| {
            // Built by hand: `encode` does not write an entry that is too long.
            let mut b = InputLog {
                entries: alloc::vec![(0, String::new())],
                end_ms: 0,
            }
            .encode()
            .unwrap();
            b[29..31].copy_from_slice(&(n as u16).to_le_bytes());
            b.resize(b.len() + n, b'A');
            b
        };
        assert!(InputLog::decode(&long(MAX_ENTRY_BYTES)).is_ok());
        assert_eq!(
            InputLog::decode(&long(MAX_ENTRY_BYTES + 1)),
            Err("input log entry is not a short printable line")
        );
        // A count that promises more than there is.
        assert_eq!(
            with(&|b| b[16..20].copy_from_slice(&4u32.to_le_bytes())),
            Err("log is shorter than it says")
        );
    }

    // REQ: OA-DEMO-009
    #[test]
    fn every_character_of_an_entry_has_its_key_and_no_other_has() {
        assert_eq!(key_of(b'a'), Some((0x04, 0)));
        assert_eq!(key_of(b'z'), Some((0x1d, 0)));
        assert_eq!(key_of(b'A'), Some((0x04, 0)));
        assert_eq!(key_of(b'Z'), Some((0x1d, 0)));
        assert_eq!(key_of(b'1'), Some((0x1e, 0)));
        assert_eq!(key_of(b'9'), Some((0x26, 0)));
        assert_eq!(key_of(b'0'), Some((0x27, 0)));
        assert_eq!(key_of(b' '), Some((0x2c, 0)));
        assert_eq!(key_of(b'_'), Some((0x2d, 1)));
        for ch in [
            b'`', b'{', b'@', b'[', b'/', b':', b'.', b';', b'-', 0, 0x7f,
        ] {
            assert_eq!(key_of(ch), None, "{ch}");
        }
    }

    // REQ: OA-DEMO-009
    #[test]
    fn the_scenario_times_follow_the_lead_and_the_tail() {
        let sc = Scenario {
            id: "x",
            title: "x",
            brief: "x",
            first_event_ms: 200_000,
            last_event_ms: 300_000,
            pair: None,
            events: &[],
            solution: &[],
        };
        assert_eq!((sc.start_ms(), sc.end_ms()), (20_000, 420_000));
        let early = Scenario {
            first_event_ms: 179_999,
            ..sc
        };
        assert_eq!(early.start_ms(), 0);
        let exact = Scenario {
            first_event_ms: 180_000,
            ..sc
        };
        assert_eq!(exact.start_ms(), 0);
        let after = Scenario {
            first_event_ms: 180_001,
            ..sc
        };
        assert_eq!(after.start_ms(), 1);
        let last = Scenario {
            last_event_ms: u64::MAX,
            ..sc
        };
        assert_eq!(last.end_ms(), u64::MAX);
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_log_fits_up_to_the_most_entries_and_not_one_more() {
        assert!(log_fits(0));
        assert!(log_fits(MAX_LOG_ENTRIES - 1));
        assert!(log_fits(MAX_LOG_ENTRIES));
        assert!(!log_fits(MAX_LOG_ENTRIES + 1));
        assert_eq!(MAX_LOG_ENTRIES, 4_096);
    }

    fn blank_log(n: usize) -> InputLog {
        InputLog {
            entries: (0..n).map(|_| (0, String::new())).collect(),
            end_ms: 0,
        }
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_log_of_the_most_entries_is_taken_and_one_more_is_refused_in_count() {
        let at_cap = blank_log(MAX_LOG_ENTRIES);
        let bytes = at_cap.encode().unwrap();
        assert_eq!(
            bytes.len(),
            LOG_HEADER_BYTES + MAX_LOG_ENTRIES * LOG_ENTRY_FIXED_BYTES
        );
        assert_eq!(InputLog::decode(&bytes), Ok(at_cap));
        // One more entry cannot be encoded, and bytes that say so are refused by their count before
        // any entry is read, though they are far below the longest a log can be.
        let over = blank_log(MAX_LOG_ENTRIES + 1);
        assert_eq!(
            over.encode(),
            Err("input log has more entries than a session keeps")
        );
        let mut b = bytes.clone();
        b[16..20].copy_from_slice(&(MAX_LOG_ENTRIES as u32 + 1).to_le_bytes());
        b.extend_from_slice(&[0; LOG_ENTRY_FIXED_BYTES]);
        assert!(b.len() < MAX_LOG_BYTES);
        assert_eq!(
            InputLog::decode(&b),
            Err("input log has more entries than a session keeps")
        );
        // The largest count a count field holds is refused the same way.
        b[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            InputLog::decode(&b),
            Err("input log has more entries than a session keeps")
        );
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_log_of_the_most_bytes_is_taken_and_one_more_byte_is_refused_before_it_is_read() {
        let full = InputLog {
            entries: (0..MAX_LOG_ENTRIES)
                .map(|_| (0, "A".repeat(MAX_ENTRY_BYTES)))
                .collect(),
            end_ms: 0,
        };
        let bytes = full.encode().unwrap();
        assert_eq!(bytes.len(), MAX_LOG_BYTES);
        assert_eq!(MAX_LOG_BYTES, 20 + 4_096 * (11 + 96));
        assert_eq!(InputLog::decode(&bytes), Ok(full));
        let mut longer = bytes;
        longer.push(0);
        assert_eq!(
            InputLog::decode(&longer),
            Err("input log is longer than any log can be")
        );
        // Bytes that are not even a log are refused for their length, not their content.
        assert_eq!(
            InputLog::decode(&alloc::vec![0u8; MAX_LOG_BYTES + 1]),
            Err("input log is longer than any log can be")
        );
        assert_eq!(
            InputLog::decode(&alloc::vec![0u8; MAX_LOG_BYTES]),
            Err("not an input log")
        );
    }

    // REQ: OA-DEMO-009
    #[test]
    fn a_log_that_would_be_cut_to_fit_is_not_encoded() {
        let long = InputLog {
            entries: alloc::vec![(0, "A".repeat(MAX_ENTRY_BYTES + 1))],
            end_ms: 0,
        };
        assert_eq!(
            long.encode(),
            Err("input log entry is longer than the entry line")
        );
        let exact = InputLog {
            entries: alloc::vec![(0, "A".repeat(MAX_ENTRY_BYTES))],
            end_ms: 0,
        };
        assert!(exact.encode().is_ok());
        // Past a 16-bit length as well.
        let huge = InputLog {
            entries: alloc::vec![(0, "A".repeat(70_000))],
            end_ms: 0,
        };
        assert_eq!(
            huge.encode(),
            Err("input log entry is longer than the entry line")
        );
    }
}

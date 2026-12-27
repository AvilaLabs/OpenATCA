//! One display at work: its connection, its picture and its entries, with the clock and the keys given to it.

use crate::entries::Entries;
use crate::screen::{Drawn, Screen};
use oa_display_interface as dif;
use oa_display_stream::choose::{generation, served_by_order, TWO_SERVE};
use oa_display_stream::{Came, FromEngine, Kind, Paths, Polled};
use oa_regional_session::operator::line_has_room;
use std::os::fd::RawFd;
use std::time::{Duration, Instant};

/// How often the notice of a silence is painted again, whose age is in tenths of a second.
const NOTICE_EVERY: Duration = Duration::from_millis(100);

/// A key the display knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Typed(char),
    Back,
    /// Clears the line, and the notices of entries not made and of an order when the line is empty.
    Escape,
    /// Keys were lost, so what was typed is not known: the line is cleared.
    Lost,
    Enter,
}

pub struct Desk {
    start: Instant,
    link: Polled,
    screen: Screen,
    entries: Entries,
    line: String,
    /// What is painted does not show the last frame, key or result.
    stale: bool,
    painted: Option<Instant>,
    /// The report of a frame that is not on the screen yet, when that frame came, and how long before that
    /// the engine had made it.
    drawn: Option<(Drawn, Instant, u64)>,
    /// Two engines serve, which the screen states.
    two: bool,
    /// What it states of an order past the rule, empty when there is none to state, and the generation of
    /// the newest one a person has taken away.
    order: String,
    order_seen: u64,
    /// Why the last frame was refused, until one is taken.
    refused: Option<String>,
    /// Frames taken.
    pub frames: u64,
}

impl Desk {
    /// The display numbered `display` on the engine at a path, or the engines at two; `start` is where its
    /// clock begins.
    pub fn new(
        paths: impl Into<Paths>,
        display: u32,
        screen: Screen,
        entries: Entries,
        start: Instant,
    ) -> Self {
        Self {
            start,
            link: Polled::new(paths, display),
            screen,
            entries,
            line: String::new(),
            stale: true,
            painted: None,
            drawn: None,
            two: false,
            order: String::new(),
            order_seen: 0,
            refused: None,
            frames: 0,
        }
    }

    /// What becomes readable when the engine has said something.
    pub fn raw_fd(&self) -> Option<RawFd> {
        self.link.raw_fd()
    }

    /// The size of the picture in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.screen.size()
    }

    pub fn connected(&self) -> bool {
        self.link.connected()
    }

    /// The words over the line being typed: why a frame was refused, else what came of the last entries.
    pub fn words(&self) -> &str {
        words(self.refused.as_deref(), &self.entries)
    }

    pub fn notice(&self) -> &str {
        self.screen.notice()
    }

    fn ns(&self, now: Instant) -> u64 {
        let since = now.saturating_duration_since(self.start);
        u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
    }

    /// Takes everything the engine has said by `now`. Each frame may hold the answer to an entry, so each is
    /// taken; only the newest is painted, and reported.
    pub fn look(&mut self, now: Instant) {
        while let Some(came) = self.link.look(now) {
            match came {
                Came::Up => {}
                Came::Down => {
                    self.entries.lost();
                    self.drawn = None;
                }
                Came::Said(FromEngine::Frame { skipped, frame }) => {
                    if let Some(drawn) = self.draw(now, None, &frame) {
                        self.entries.take(&drawn.frame, skipped);
                        self.drawn = Some((drawn, now, 0));
                    }
                }
                // Made before the display connected, so it says nothing of what is entered from now on.
                Came::Said(FromEngine::Newest { late_ns, frame }) => {
                    if let Some(drawn) = self.draw(now, Some(late_ns), &frame) {
                        self.entries.results(&drawn.frame);
                        self.drawn = Some((drawn, now, late_ns));
                    }
                }
                // The conformance kit's; an engine that serves a session sends none.
                Came::Said(_) => {}
            }
            self.stale = true;
        }
        let two = self.link.two_engines(now);
        self.stale |= two != self.two;
        self.two = two;
        let term = self.link.highest_term();
        let order = if generation(term) > self.order_seen {
            served_by_order(term)
        } else {
            String::new()
        };
        self.stale |= order != self.order;
        self.order = order;
    }

    /// What is stated of an order past the rule of two machines, empty when there is none.
    pub fn order(&self) -> &str {
        &self.order
    }

    /// What is stated of the engines; empty while at most one serves.
    pub fn engines(&self) -> &str {
        if self.two {
            TWO_SERVE
        } else {
            ""
        }
    }

    /// Draws a frame, or tells the engine why not.
    fn draw(&mut self, now: Instant, late_ns: Option<u64>, frame: &[u8]) -> Option<Drawn> {
        match self.screen.take(self.ns(now), late_ns, frame) {
            Ok(drawn) => {
                self.refused = None;
                self.frames += u64::from(drawn.is_some());
                drawn
            }
            Err(why) => {
                self.link.send(Kind::Refused, why.as_bytes());
                self.refused = Some(why);
                None
            }
        }
    }

    /// Takes a key. True when the line was QUIT, which closes this display and no session.
    pub fn key(&mut self, key: Key, now: Instant) -> Result<bool, String> {
        self.stale = true;
        match key {
            Key::Typed(typed) => {
                if line_has_room(&self.line) {
                    self.line.push(typed);
                }
            }
            Key::Back => {
                self.line.pop();
            }
            Key::Escape if self.line.is_empty() => {
                self.entries.clear_not_made();
                self.order_seen = generation(self.link.highest_term());
                self.order.clear();
            }
            Key::Escape | Key::Lost => self.line.clear(),
            Key::Enter => {
                let line = std::mem::take(&mut self.line);
                if line.trim() == "QUIT" {
                    return Ok(true);
                }
                let link = &mut self.link;
                let mut send = |request: &[u8]| link.send(Kind::Request, request);
                self.entries.enter(&line, &mut send);
                self.screen.entered(self.ns(now))?;
            }
        }
        Ok(false)
    }

    /// What was painted is no longer on the screen: another user had the terminal.
    pub fn repaint(&mut self) {
        self.stale = true;
    }

    /// The pixels when the screen is to be painted at `now`, and none while it shows all there is.
    pub fn paint(&mut self, now: Instant) -> Result<Option<&[u8]>, String> {
        let at = self.ns(now);
        let old = |painted: Instant| now.saturating_duration_since(painted) >= NOTICE_EVERY;
        let due = self.painted.is_none_or(old);
        let counts_on = due && self.screen.silent(at)?;
        if !self.stale && !counts_on {
            return Ok(None);
        }
        self.stale = false;
        self.painted = Some(now);
        let words = words(self.refused.as_deref(), &self.entries);
        let not_made = self.entries.not_made();
        let two = if self.two { TWO_SERVE } else { "" };
        self.screen
            .paint(at, [&not_made, &self.order, two], &self.line, words)
            .map(Some)
    }

    /// The painted pixels are on the screen since `now`: the frame in them is reported.
    pub fn shown(&mut self, now: Instant) -> Result<(), String> {
        let Some((mut drawn, came, late_ns)) = self.drawn.take() else {
            return Ok(());
        };
        let took = now.saturating_duration_since(came);
        let took = took
            .saturating_add(Duration::from_nanos(late_ns))
            .as_nanos();
        let took = i64::try_from(took).unwrap_or(i64::MAX);
        let made = drawn.frame.header.engine_time_ns;
        drawn.report.visible_ns = made.saturating_add(took);
        let mut bytes = Vec::new();
        dif::encode_report(&drawn.report, &mut bytes).map_err(|e| e.reason().to_owned())?;
        self.link.send(Kind::Report, &bytes);
        Ok(())
    }
}

fn words<'a>(refused: Option<&'a str>, entries: &'a Entries) -> &'a str {
    refused.unwrap_or_else(|| entries.words())
}

#[cfg(test)]
#[path = "desk_tests.rs"]
mod tests;

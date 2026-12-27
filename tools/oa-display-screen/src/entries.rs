//! The entries of one display: the claim each makes, and what became of it. Pure: it reads no clock and no
//! stream.
//!
//! The rule for an engine that is lost (`docs/interface/PRESENTATION_FRAME.md`, section 8): an entry whose
//! result the display was not given is said to be not confirmed, or, when an engine that went on from the
//! log has had its time to answer, not made. It is never sent again.

use oa_display_interface as dif;
use oa_regional_session::entry_request::request_for;
use oa_regional_session::operator::{parse_action, Action};
use oa_regional_session::signin::SignInAction;

/// The frames after a break in which the answer to an entry made before it can still come.
const FRAMES_TO_ANSWER: u32 = 2;

/// Where the display's own number stands in the numbers of its entries: above every millisecond of a clock
/// until the year 2500.
const DISPLAY_SHIFT: u32 = 44;

const NOT_SENT: &str = "ENTRY NOT SENT - NO ENGINE - ENTER IT AGAIN WHEN THE PICTURE RETURNS";
const NOT_CONFIRMED: &str = "NOT CONFIRMED - THE ENGINE CHANGED OR DROPPED A FRAME - CHECK IT, ENTER IT AGAIN IF IT IS NOT IN FORCE";

/// A view or a tool is drawn by the engine's own picture alone (OA-DIF-058, Limits).
const NOT_HERE: &str =
    "VIEWS AND TOOLS ARE NOT TAKEN AT THIS DISPLAY YET - THE PICTURE DOES NOT CHANGE";

/// An entry with no result yet.
struct Open {
    number: u64,
    line: String,
    action: Action,
    /// The connection ended, or frames were dropped, after it was sent.
    doubtful: bool,
    /// Sent to an engine that another has gone on for, which has not answered for it yet.
    before: bool,
    /// What the engine last said of it.
    state: Option<u8>,
}

/// The entries of one display.
pub struct Entries {
    display: u32,
    next: u64,
    /// The position entries are made from, 0 for none, and who is signed in at each.
    position: u32,
    holders: [[u8; 8]; 2],
    open: Vec<Open>,
    /// Frames taken since the last break, until the answers can no longer come.
    since_break: Option<u32>,
    words: String,
    switch: dif::SwitchWatch,
    /// The highest number whose result the words are, and that result's state.
    said: (u64, u8),
    /// The lines of the entries no engine took, until the controller clears them.
    not_made: Vec<String>,
}

impl Entries {
    /// The entries of display number `display`, started at `wall_ms`: its numbers are above those of every
    /// entry that a run of it before made, and apart from those of other displays.
    pub fn new(display: u32, wall_ms: u64) -> Result<Self, String> {
        if display >= 1 << (u64::BITS - DISPLAY_SHIFT) {
            return Err("the display's number is over 1048575; give a lower one".into());
        }
        Ok(Self {
            display,
            next: (u64::from(display) << DISPLAY_SHIFT) | wall_ms,
            position: 0,
            holders: [[0; 8]; 2],
            open: Vec::new(),
            since_break: None,
            words: String::new(),
            switch: dif::SwitchWatch::default(),
            said: (0, 0),
            not_made: Vec::new(),
        })
    }

    /// What is to be said of the last entries.
    pub fn words(&self) -> &str {
        &self.words
    }

    /// What is to be said of the entries no engine took; empty when there is none.
    pub fn not_made(&self) -> String {
        if self.not_made.is_empty() {
            return String::new();
        }
        let lines = self.not_made.join(", ");
        format!("{}: {lines} - ESC CLEARS", dif::SWITCH_NOT_MADE_WORDS)
    }

    /// The controller has read them.
    pub fn clear_not_made(&mut self) {
        self.not_made.clear();
    }

    /// Makes the entry `line`; an empty one is the bare Enter key, which confirms a take. `send` hands its
    /// request to the engine, and is false when there is none: the entry is then not made.
    pub fn enter(&mut self, line: &str, send: &mut dyn FnMut(&[u8]) -> bool) {
        let read = if line.trim().is_empty() {
            Ok(Action::Enter)
        } else {
            parse_action(line)
        };
        if matches!(read, Ok(Action::View(_) | Action::Ctl(_))) {
            NOT_HERE.clone_into(&mut self.words);
            return;
        }
        self.words = match read.and_then(|action| self.send(line, action, send)) {
            Ok(()) => format!("{line}: SENT"),
            Err(why) => why,
        };
    }

    fn send(
        &mut self,
        line: &str,
        action: Action,
        send: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), String> {
        let holder = self.holder(self.position).copied().unwrap_or_default();
        let request = request_for(&action, self.next, self.position, holder);
        let mut bytes = Vec::new();
        dif::encode_request(&request, &mut bytes).map_err(|why| why.reason().to_owned())?;
        if !send(&bytes) {
            return Err(NOT_SENT.to_owned());
        }
        self.open.push(Open {
            number: self.next,
            line: line.to_owned(),
            action,
            doubtful: false,
            before: false,
            state: None,
        });
        self.next += 1;
        Ok(())
    }

    /// The connection ended. The next engine has no position for this display until it is entered again; who
    /// is signed in it knows from the session's log.
    pub fn lost(&mut self) {
        self.position = 0;
        self.doubt();
    }

    fn doubt(&mut self) {
        for open in &mut self.open {
            open.doubtful = true;
        }
        self.since_break = Some(0);
    }

    /// Takes the results of `frame`, before which the engine dropped `skipped` frames for this display.
    pub fn take(&mut self, frame: &dif::PresentationFrame, skipped: u32) {
        if skipped > 0 {
            // An answer of the engine before may have been in a frame that was dropped.
            self.open.iter_mut().for_each(|open| open.before = false);
            self.doubt();
        }
        self.results(frame);
        let Some(frames) = self.since_break.as_mut() else {
            return;
        };
        *frames += 1;
        if *frames < FRAMES_TO_ANSWER {
            return;
        }
        self.since_break = None;
        let doubtful = self.open.extract_if(.., |open| open.doubtful);
        let lines: Vec<_> = doubtful.map(|open| open.line).collect();
        if !lines.is_empty() {
            self.words = format!("{} {NOT_CONFIRMED}", lines.join(", "));
        }
    }

    /// Takes the results of `frame` alone, and what its number says of a switch.
    pub fn results(&mut self, frame: &dif::PresentationFrame) {
        let header = &frame.header;
        let seen = dif::switch_take(&mut self.switch, header.sequence, header.engine_time_ns);
        if seen == dif::Switch::Began {
            // The engine that went on has ten seconds to answer for these.
            for open in &mut self.open {
                open.before = open.doubtful;
            }
            self.since_break = None;
        }
        for result in &frame.entries {
            let ours = result.entry_seq >> DISPLAY_SHIFT == u64::from(self.display);
            if ours && result.channel == dif::ENTRY_CHANNEL_CONSOLE {
                self.result(result);
            }
        }
        if seen == dif::Switch::Over {
            let none = self.open.extract_if(.., |open| open.before);
            self.not_made.extend(none.map(|open| open.line));
        }
    }

    fn result(&mut self, result: &dif::EntryResult) {
        let of = |open: &Open| open.number == result.entry_seq;
        let at = self.open.iter().position(of);
        // An engine says a result again for some seconds, and one that goes on sends old ones: what is no news
        // does not take the words from a later entry's.
        let said = (result.entry_seq, result.state);
        let news = match at.and_then(|at| self.open.get_mut(at)) {
            Some(open) => open.state.replace(result.state) != Some(result.state),
            None => said.0 >= self.said.0 && said != self.said,
        };
        if news {
            if said.0 >= self.said.0 {
                self.said = said;
            }
            self.words = result.text.as_str().to_owned();
        }
        let Some(at) = at else {
            return;
        };
        let waits = matches!(
            result.state,
            dif::ENTRY_RECORDING | dif::ENTRY_RECORDING_LATE
        );
        if let Some(open) = self.open.get_mut(at) {
            // An engine that went on has no position for this display, whatever the one before took.
            let old = std::mem::take(&mut open.before);
            open.doubtful &= !old;
            match open.action {
                // The engine takes a position at once; only the record of it waits.
                Action::Actor(unit)
                    if news && !old && (waits || result.state == dif::ENTRY_ACCEPTED) =>
                {
                    self.position = unit;
                }
                Action::SignIn(action) if result.state == dif::ENTRY_ACCEPTED => {
                    self.signed(action);
                }
                _ => {}
            }
        }
        if !waits {
            self.open.remove(at);
        }
    }

    fn signed(&mut self, action: SignInAction) {
        let (unit, name) = match action {
            SignInAction::SignIn { unit, controller }
            | SignInAction::ReliefAccept { unit, controller } => (unit, controller),
            SignInAction::SignOut { unit } => (unit, [0; 8]),
            _ => return,
        };
        if let Some(holder) = self.holder(unit) {
            *holder = name;
        }
    }

    fn holder(&mut self, unit: u32) -> Option<&mut [u8; 8]> {
        let at = usize::try_from(unit.checked_sub(1)?).ok()?;
        self.holders.get_mut(at)
    }
}

#[cfg(test)]
#[path = "entries_tests.rs"]
mod tests;

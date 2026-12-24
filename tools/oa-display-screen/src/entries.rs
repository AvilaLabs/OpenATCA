//! The entries of one display: the claim each makes, and what became of it. Pure: it reads no clock and no
//! stream.
//!
//! The rule for an engine that is lost (`docs/interface/PRESENTATION_FRAME.md`, section 8): an entry whose
//! result the display was not given is said to be not confirmed, and is never sent again.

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
        })
    }

    /// What is to be said of the last entries.
    pub fn words(&self) -> &str {
        &self.words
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

    /// Takes the results of `frame` alone.
    pub fn results(&mut self, frame: &dif::PresentationFrame) {
        for result in &frame.entries {
            let ours = result.entry_seq >> DISPLAY_SHIFT == u64::from(self.display);
            if ours && result.channel == dif::ENTRY_CHANNEL_CONSOLE {
                self.result(result);
            }
        }
    }

    fn result(&mut self, result: &dif::EntryResult) {
        self.words = result.text.as_str().to_owned();
        let of = |open: &Open| open.number == result.entry_seq;
        let Some(at) = self.open.iter().position(of) else {
            return;
        };
        let waits = matches!(
            result.state,
            dif::ENTRY_RECORDING | dif::ENTRY_RECORDING_LATE
        );
        if let Some(open) = self.open.get(at) {
            match open.action {
                // The engine takes a position at once; only the record of it waits.
                Action::Actor(unit) if waits || result.state == dif::ENTRY_ACCEPTED => {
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

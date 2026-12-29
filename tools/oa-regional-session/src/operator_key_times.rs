//! The time from a real key press to the picture that shows it, in a device session given
//! `--key-times FILE` (OA-REG-159). The times are kept in reserved memory and written as the
//! session ends; nothing is read back and no frame, record or digest differs for it.

use super::{ConsoleMode, SessionRunner};
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;

/// The presses a session keeps; later ones are counted and not timed.
const MAX_PRESSES: usize = 4096;
/// A press with no picture within this time of it is counted as not shown.
const SHOWN_WITHIN_US: u64 = 2_000_000;
/// The evdev code of the Enter key.
const ENTER: u16 = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A character or a backspace, which the screen alone answers.
    Echo,
    /// Enter, whose answer comes from the engine.
    Entry,
}

/// What a press that changed the typed line from `typed` bytes to `now` draws; `None` for one
/// that draws nothing. A line rubbed out to nothing leaves its last row on the screen.
fn kind_of(code: u16, typed: usize, now: usize) -> Option<Kind> {
    if code == ENTER {
        Some(Kind::Entry)
    } else if now != 0 && now != typed {
        Some(Kind::Echo)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug)]
struct Press {
    kind: Kind,
    pressed_us: u64,
    /// The picture being presented holds this press.
    in_picture: bool,
    shown_us: Option<u64>,
}

/// The presses and the pictures that showed them. A press is noted once the console has drawn
/// its row, and only a picture begun after that can show it, so a flip on its way when the key
/// came never counts.
struct Presses {
    presses: Vec<Press>,
    not_kept: u64,
}

impl Presses {
    fn new() -> Self {
        Self {
            presses: Vec::with_capacity(MAX_PRESSES),
            not_kept: 0,
        }
    }

    fn pressed(&mut self, kind: Kind, pressed_us: u64) {
        if self.presses.len() >= MAX_PRESSES {
            self.not_kept = self.not_kept.saturating_add(1);
            return;
        }
        self.presses.push(Press {
            kind,
            pressed_us,
            in_picture: false,
            shown_us: None,
        });
    }

    /// A picture is about to be composed. It holds every echo waiting, and every entry when no
    /// entry still waits for its record (`answered`).
    fn picture_begins(&mut self, answered: bool) {
        for press in self.presses.iter_mut().filter(|p| p.shown_us.is_none()) {
            press.in_picture = press.kind == Kind::Echo || answered;
        }
    }

    /// The flip of that picture completed at `flip_us`; `None` when none was made.
    fn picture_shown(&mut self, flip_us: Option<u64>) {
        for press in self.presses.iter_mut().filter(|p| p.in_picture) {
            press.in_picture = false;
            press.shown_us = flip_us;
        }
    }

    /// The table by kind: counts, then median, 95th percentile (nearest rank) and worst of the
    /// presses shown in time.
    fn summary(&self) -> String {
        let mut out =
            String::from("kind\tpresses\tshown\tnot_shown\tmedian_ms\tp95_ms\tworst_ms\n");
        for (name, kind) in [("echo", Kind::Echo), ("entry", Kind::Entry)] {
            let all = self.presses.iter().filter(|p| p.kind == kind);
            let presses = all.clone().count();
            let mut times: Vec<u64> = all.filter_map(time_us).collect();
            times.sort_unstable();
            let at = |percent: usize| {
                let rank = (times.len() * percent).div_ceil(100).saturating_sub(1);
                times.get(rank).map_or_else(|| "-".to_owned(), |us| ms(*us))
            };
            let _ = writeln!(
                out,
                "{name}\t{presses}\t{}\t{}\t{}\t{}\t{}",
                times.len(),
                presses - times.len(),
                at(50),
                at(95),
                at(100),
            );
        }
        if self.not_kept > 0 {
            let _ = writeln!(
                out,
                "presses past the {MAX_PRESSES} kept: {}",
                self.not_kept
            );
        }
        out
    }

    /// The whole report: what is measured, one line a press, and the table.
    fn report(&self) -> String {
        let mut out = String::from(
            "# Time from the kernel's time of a key press to the flip complete of the first picture\n\
             # composed after the console drew that key's row (for Enter, the answer).\n\
             # Left out: the keyboard's own scan and USB time before the kernel, and the panel's time\n\
             # after the flip. Not shown: no such picture within 2 s.\n\
             press\tkind\tpressed_us\tshown_us\tms\n",
        );
        for (number, press) in self.presses.iter().enumerate() {
            let kind = match press.kind {
                Kind::Echo => "echo",
                Kind::Entry => "entry",
            };
            let shown = press
                .shown_us
                .map_or_else(|| "-".to_owned(), |us| us.to_string());
            let _ = writeln!(
                out,
                "{}\t{kind}\t{}\t{shown}\t{}",
                number + 1,
                press.pressed_us,
                time_us(press).map_or_else(|| "not shown".to_owned(), ms),
            );
        }
        out.push_str(&self.summary());
        out
    }
}

/// The time of a press shown in time.
fn time_us(press: &Press) -> Option<u64> {
    press
        .shown_us?
        .checked_sub(press.pressed_us)
        .filter(|us| *us <= SHOWN_WITHIN_US)
}

fn ms(us: u64) -> String {
    format!("{}.{:03}", us / 1000, us % 1000)
}

/// Refuses `--key-times` outside a device session: a script has no keyboard.
pub(super) fn admit(path: Option<&Path>, mode: &ConsoleMode) -> Result<(), String> {
    if path.is_some() && !matches!(mode, ConsoleMode::Device { .. }) {
        return Err("--key-times needs a device session".into());
    }
    Ok(())
}

/// The timing of a device session: nothing without `--key-times`.
pub(super) struct KeyTimes(Option<(File, Presses)>);

impl KeyTimes {
    /// Begins the file, which must be new, so that a session cannot end with nowhere to write.
    pub(super) fn open(path: Option<&Path>) -> Result<Self, String> {
        let Some(path) = path else {
            return Ok(Self(None));
        };
        // seal-allow: create only the new report file the caller named with --key-times
        let file = OpenOptions::new().write(true).create_new(true).open(path);
        let file = file.map_err(|e| format!("--key-times: the file cannot be created: {e}"))?;
        Ok(Self(Some((file, Presses::new()))))
    }

    /// Puts the keyboard on the clock of the flips; a session that cannot does not start.
    pub(super) fn same_clock(
        &self,
        keys: &mut oa_display_present::EvdevInput,
        display: &oa_display_present::KmsDisplay,
    ) -> Result<(), String> {
        if self.0.is_none() {
            return Ok(());
        }
        keys.use_monotonic_clock().map_err(|e| {
            format!("--key-times: the input device refused the monotonic clock ({e:?}); start without --key-times")
        })?;
        if !matches!(display.flip_times_are_monotonic(), Ok(true)) {
            return Err("--key-times: the display's flip times are not of the monotonic clock; start without --key-times".into());
        }
        Ok(())
    }

    /// A key event the console has dealt with, the typed line `typed` bytes before it and `now`
    /// after.
    pub(super) fn key(&mut self, event: oa_display_present::InputEvent, typed: usize, now: usize) {
        let Some((_, presses)) = self.0.as_mut() else {
            return;
        };
        if !oa_display_present::input_event_is_action_press(event) {
            return;
        }
        if let (Some(kind), Some(at_us)) = (kind_of(event.code, typed, now), event.at_us()) {
            presses.pressed(kind, at_us);
        }
    }

    pub(super) fn picture_begins(
        &mut self,
        display: &mut oa_display_present::KmsDisplay,
        answered: bool,
    ) {
        if let Some((_, presses)) = self.0.as_mut() {
            // A flip read since the last picture is not this one's.
            let _ = display.take_flip_us();
            presses.picture_begins(answered);
        }
    }

    pub(super) fn picture_shown(&mut self, flip_us: Option<u64>) {
        if let Some((_, presses)) = self.0.as_mut() {
            presses.picture_shown(flip_us);
        }
    }

    /// Writes the file and prints the table. A file that cannot be written is said and the
    /// report printed whole, so that the figures are not lost.
    pub(super) fn report(&mut self) {
        let Some((mut file, presses)) = self.0.take() else {
            return;
        };
        let report = presses.report();
        match file.write_all(report.as_bytes()) {
            Ok(()) => print!("{}", presses.summary()),
            Err(error) => {
                print!("{report}");
                eprintln!("--key-times: the file was not written: {error}");
            }
        }
    }
}

impl SessionRunner {
    /// No entry or command still waits for its record, so the row shows what each came to.
    pub(super) fn entries_answered(&self) -> bool {
        self.waiting_entries.is_empty() && self.waiting_controls.is_empty()
    }
}

#[cfg(test)]
#[path = "operator_key_times_tests.rs"]
mod tests;

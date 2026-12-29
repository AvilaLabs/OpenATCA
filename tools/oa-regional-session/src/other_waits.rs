//! The two waits of an engine with a standby on another machine (OA-REG-157): for an entry's effect and for a
//! frame that shows an outcome.

use crate::input_log::{LogInput, SessionLog};
use crate::other_copy::OtherCopy;
use crate::EventKind;
use std::io::Write;
use std::sync::Arc;

impl<W: Write> SessionLog<W> {
    /// The other machine's copy of this log, for whoever hears it to say what it has. From this call on an
    /// entry and a frame wait for it; a session never asked behaves as one with no standby.
    pub fn other_copy(&mut self) -> Arc<OtherCopy> {
        let (wake, end) = (self.wake(), self.log().position());
        let other = self
            .other
            .get_or_insert_with(|| Arc::new(OtherCopy::new(wake)));
        other.ends_at(end);
        Arc::clone(other)
    }

    /// After `input` was applied: a frame from here on may show what it came to. `resolved` says that it
    /// resolved an entry without being one that shows it. An input the log did not take is one the other will
    /// never have.
    pub(crate) fn note_outcome(&mut self, input: &LogInput, resolved: bool) {
        let Some(other) = self.other.as_ref() else {
            return;
        };
        let end = self.log().position();
        other.ends_at(end);
        let shows = match input {
            // A line that is the last one over again shows nothing that the copy does not have.
            LogInput::Console(text) => other.line_changes(text),
            input => shows_an_outcome(input),
        };
        if resolved || shows {
            let stopped = self.stop().is_some();
            other.need(if stopped { u64::MAX } else { end });
        }
    }
}

/// Whether a frame after `input` may show the outcome of a controller's entry or command. What is none of the
/// feed's, the host's or the engine's own counts, so a new kind of input waits until it is said otherwise.
fn shows_an_outcome(input: &LogInput) -> bool {
    match input {
        // A feed's cutoff has one when a command goes with it.
        LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. } => batch
            .events
            .iter()
            .any(|event| matches!(event.kind, EventKind::Operator(_))),
        other => !matches!(
            other,
            LogInput::Radar(_)
                | LogInput::RefuseRow { .. }
                | LogInput::RefuseUnlisted { .. }
                | LogInput::LogBehind { .. }
                | LogInput::HostNotice { .. }
                | LogInput::Power { .. }
                | LogInput::WeatherFile(_)
                | LogInput::Metar(_)
                | LogInput::Notam(_)
                | LogInput::WeatherTrouble { .. }
                | LogInput::GoesOn
                | LogInput::DisplayReport { .. }
                | LogInput::NamReceive(_)
                | LogInput::NamHandoff(_)
                | LogInput::Neighbour(_)
                // Each cutoff of a served session logs these two. The selection and a take that waits are
                // lost at a takeover.
                | LogInput::ClearSelection
                | LogInput::TakeCancel
                // A flush shows nothing by itself; one that resolves an entry says so.
                | LogInput::ChainFlush { .. }
        ),
    }
}

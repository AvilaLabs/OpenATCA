//! The "log behind" line as the log records it (OA-REG-078).

use super::{apply_with, LogInput, SessionLog};
use crate::runtime::RegionalRuntime;
use std::io::Write;

impl<W: Write> SessionLog<W> {
    /// Reads how far behind the step the log is, as the cutoff of a second is about to be written,
    /// and when the "log behind" line changes records the change before the cutoff and applies it:
    /// the cutoff's frame shows the line, and a replay of the log shows it at the same frame. A flush
    /// has no frame and reads nothing; a rebuild has nobody at it and its lag is not the session's.
    pub(in crate::input_log) fn note_behind(&mut self, runtime: &mut RegionalRuntime) {
        let Some(writer) = self.writer.as_mut() else {
            return;
        };
        let lag = writer.lag();
        let raised = writer.note_lag(lag);
        let shown = raised.then(|| u32::try_from(lag).unwrap_or(u32::MAX));
        if shown == self.behind_shown {
            return;
        }
        let notice = LogInput::LogBehind {
            lag: shown.unwrap_or(0),
        };
        // A log that cannot take the record meets the same failure at the cutoff's own.
        if self.log.append(&notice).is_ok() {
            self.hand_over_record();
            self.behind_shown = shown;
            let evidence = apply_with(runtime, &mut self.side, &notice).evidence;
            self.notice_applied.push(evidence);
        }
    }
}

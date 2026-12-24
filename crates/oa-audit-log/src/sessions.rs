//! What a chain says of its session itself (OA-AUDIT-019), or of the work of an offline program
//! (OA-AUDIT-022): the lines `oa-audit-verify` prints for each, and what a reader says of a record of a later program.

use crate::shell::LogError;
use oa_audit_core::{
    os_user, Action, AuditError, Record, CONSOLE_PRINCIPAL, SESSION_END, SESSION_START,
};

/// The lines kept for one chain. A terminal is left and taken back by hand, so a session is a few;
/// what is over is counted.
const MAX_LINES: usize = 4096;

/// The session records of one chain, taken as its records are read in order.
// A7.2: cold struct, size guard waived; one per verification.
#[derive(Default)]
pub struct Sessions {
    lines: Vec<String>,
    left_out: u64,
    /// The sequence of a start with no end behind it yet.
    open: Option<u64>,
}

impl Sessions {
    /// Takes the next record of the chain.
    pub fn push(&mut self, record: &Record) {
        let event = &record.event;
        let of = match event.action {
            Action::SessionChange => "session",
            Action::OfflineTool => "offline",
            _ => return,
        };
        let target = text(&event.target, usize::from(event.target_len));
        if target == SESSION_START {
            self.open = Some(record.sequence);
        } else if target == SESSION_END {
            self.open = None;
        }
        if self.lines.len() >= MAX_LINES {
            self.left_out = self.left_out.saturating_add(1);
            return;
        }
        let principal = if event.principal == CONSOLE_PRINCIPAL {
            "console".to_owned()
        } else if let Some(id) = os_user(event.principal) {
            format!("operating system user {id}")
        } else {
            format!("position {}", event.principal)
        };
        let mut line = format!(
            "{of}\t{}\t{target}\t{principal}\t{}",
            record.sequence, event.time_ns
        );
        for field in text(&event.details, usize::from(event.details_len)).lines() {
            line.push('\t');
            line.push_str(&field.replacen('\t', "=", 1));
        }
        self.lines.push(line);
    }

    /// The line of each record, in order, and one more for a session with no end on the chain.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.lines.clone();
        if self.left_out > 0 {
            lines.push(format!("session_records_not_listed\t{}", self.left_out));
        }
        if let Some(start) = self.open {
            lines.push(format!(
                "session_not_ended\t{start}\tno end is recorded: the session stopped without closing, or still runs"
            ));
        }
        lines
    }
}

fn text(bytes: &[u8], len: usize) -> String {
    String::from_utf8_lossy(bytes.get(..len).unwrap_or(&[])).into_owned()
}

/// What to say of a chain with a whole record of an action this program does not know; `None` for
/// any other error.
pub fn unknown_kind(error: &LogError) -> Option<String> {
    let LogError::BrokenRecord {
        sequence,
        error: AuditError::UnknownAction(action),
    } = error
    else {
        return None;
    };
    Some(format!(
        "record {sequence} is whole and of a kind this program does not know (action {action}); use the program that wrote the chain, or a later one"
    ))
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;

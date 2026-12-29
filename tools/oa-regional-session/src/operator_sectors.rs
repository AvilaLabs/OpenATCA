//! The console's sector commands: the lists, a move and its plan, this console's own position, and
//! the switch-over orders `CUTOVER` and `ROLLBACK` (OA-MIG-503).

use super::*;

/// The row's word for an order that the stopped input log does not hold.
pub(super) const NOT_IN_INPUT_LOG: &str = " NOT IN THE INPUT LOG; REPORT TO TECHNICIAN";

/// The position number `--cutover` names.
pub(super) fn position_number(word: &str) -> Result<u32, String> {
    word.parse()
        .map_err(|_| "--cutover takes the supervisor's position number".to_owned())
}

/// The sector config the caller named, read through the guard and checked, or none; of a
/// switch-over session when `--cutover` is given, which needs one.
pub(super) fn load_sector_config(
    files: &ConsoleFiles<'_>,
) -> Result<Option<crate::sectors::SectorConfig>, String> {
    if files.legacy.is_some() && files.cutover.is_none() {
        return Err("--legacy needs --cutover".to_owned());
    }
    let Some(path) = files.sector_config else {
        return match files.cutover {
            Some(_) => Err("--cutover needs --sector-config".to_owned()),
            None => Ok(None),
        };
    };
    let bytes = crate::cli::read_guarded(path, crate::sectors::MAX_CONFIG_BYTES)?;
    let config =
        crate::sectors::parse_config(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    match files.cutover {
        Some(supervisor) => config.switching_over(supervisor).map(Some),
        None => Ok(Some(config)),
    }
}

/// The principals of the session's entry chain: its positions, the supervisor's with the configure
/// role in a switch-over session.
pub(super) fn session_registry(runtime: &RegionalRuntime) -> Vec<u8> {
    let positions = crate::runtime::regional_positions(runtime);
    let supervisor = positions.sectors.and_then(|sectors| sectors.supervisor());
    let count = positions.numbers().positions;
    crate::entry_audit::supervised_registry_text(count, supervisor)
}

/// Whether the entry gives a sector back to legacy, which only the role, a sealed time and a
/// display that does not hold the entries refuse (OA-MIG-503).
pub(super) fn returns_to_legacy(action: &crate::sector_console::SectorAction) -> bool {
    use crate::sector_console::SectorAction;
    use crate::sectors::Source;
    matches!(action, SectorAction::Source { to, .. } if *to == Source::Legacy)
}

impl SessionRunner {
    /// Makes this console the config's position of the actor's number; nothing without sectors.
    /// Never an error: a failure of the input is a note on the row.
    pub(super) fn sector_scope(&mut self, unit: u32) -> String {
        let positions = crate::runtime::regional_positions(&self.runtime);
        if positions.sectors.is_none() {
            return String::new();
        }
        let position = positions.name(unit);
        self.log_scope(unit, position)
            .map_or_else(String::new, |reason| format!(" | SCOPE REFUSED: {reason}"))
    }

    /// Logs and applies one scope setting; the reason when the session refused it.
    fn log_scope(&mut self, unit: u32, position: Option<[u8; 8]>) -> Option<String> {
        let command = crate::sectors::SectorCommand {
            principal: u64::from(unit),
            time_ns: self
                .current_frame
                .as_ref()
                .map_or(0, |frame| frame.surveillance.time_ns),
            request: crate::sectors::SectorRequest::Scope { position },
        };
        let applied = self.input(&LogInput::Sector(command)).ok()?;
        match applied.outcome {
            Outcome::Sector(outcome) => outcome.err().map(|refusal| refusal.reason),
            _ => Some("unexpected evidence".into()),
        }
    }

    /// A sector command. A move, an undo or a switch-over order acts as the actor unit, is dated by the session clock of
    /// the current frame and is audited with the log's record of it; a refusal says why on the
    /// console row. The version named is the one the console sees now.
    pub(super) fn sectors(
        &mut self,
        action: crate::sector_console::SectorAction,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        use crate::sector_console::SectorAction;
        use crate::sectors::{name_text, SectorCommand, SectorRequest, Source};
        // A rollback does not wait for a frame: before the first one of a session that goes on it
        // is dated by the last time the session knows.
        let now_ns = match &self.current_frame {
            Some(frame) => frame.surveillance.time_ns,
            None if returns_to_legacy(&action) => {
                let last = crate::runtime::regional_clock_ns(&self.runtime);
                last.unwrap_or(1).max(1)
            }
            None => {
                return self.refusal(
                    ordinal,
                    "SECTORS requires a completed current frame; enter NEXT",
                );
            }
        };
        let version = crate::runtime::regional_sector_version(&self.runtime);
        let (text, request) = match action {
            SectorAction::List => return self.sector_list(ordinal, stamp),
            SectorAction::Plan { sectors, to } => {
                let request = SectorRequest::Move {
                    sectors: sectors.as_slice().to_vec(),
                    to,
                    version,
                };
                return self.sector_plan(&request, ordinal, stamp);
            }
            SectorAction::Source { sector, to, accept } => {
                let verb = match to {
                    Source::OpenAtca => "CUTOVER",
                    Source::Legacy => "ROLLBACK",
                };
                let accept = accept.as_slice().to_vec();
                let request = SectorRequest::Source { sector, to, accept };
                (format!("{verb} {}", name_text(&sector)), request)
            }
            SectorAction::Move { sectors, to } => (
                "SECTORS MOVE".to_owned(),
                SectorRequest::Move {
                    sectors: sectors.as_slice().to_vec(),
                    to,
                    version,
                },
            ),
            SectorAction::Undo => ("SECTORS UNDO".to_owned(), SectorRequest::Undo { version }),
        };
        let Some(unit) = self.actor else {
            return self.refusal(
                ordinal,
                "SECTORS requires an ACTOR; enter ACTOR 1 or ACTOR 2",
            );
        };
        let source = match &request {
            SectorRequest::Source { to, .. } => Some(*to),
            _ => None,
        };
        let ordered = (source == Some(Source::OpenAtca)).then(|| request.clone());
        let command = SectorCommand {
            principal: u64::from(unit),
            time_ns: now_ns,
            request,
        };
        let applied = self.input(&LogInput::Sector(command))?;
        let outcome = match applied.outcome {
            Outcome::Sector(outcome) => outcome,
            // The move waits for its record: the row says so until the loop settles it.
            Outcome::EntryWaiting(ticket) => {
                let line = self.waiting_row(ticket, ordinal, "SECTORS", &text);
                return self.update_overlay(&line, ordinal, stamp);
            }
            _ => {
                let line = self.refused_row(format!("{text} REFUSED: unexpected evidence"));
                return self.update_overlay(&line, ordinal, stamp);
            }
        };
        match *outcome {
            Ok(receipt) => {
                let line = match source {
                    Some(to) => {
                        let stopped = self.log.as_ref().and_then(FileLog::stop_note);
                        let unlogged = stopped.map_or("", |_| NOT_IN_INPUT_LOG);
                        let audit = receipt.audit_sequence;
                        let line = format!("{text} ACCEPTED, {} AUDIT {audit}", to.text());
                        sequence_words(line, audit) + unlogged
                    }
                    None => format!(
                        "{text} ACCEPTED V{} AUDIT {}",
                        receipt.version, receipt.audit_sequence
                    ),
                };
                operator_journal_push(
                    &mut self.journal,
                    format!(
                        "SECTORS\t{ordinal}\t{}\t{}\t{line}\n",
                        stamp.wall_ms, stamp.monotonic_ns
                    ),
                )?;
                let lines = receipt.summary.lines();
                let shown = self.show_hold_lines(&line, &lines, "SECTORCHANGE", ordinal, stamp);
                match (source, shown) {
                    // A rollback has taken effect whatever the scope can still draw.
                    (Some(Source::Legacy), Err(reason)) => {
                        eprintln!("{line}: the scope did not show it: {reason}");
                        Ok(())
                    }
                    (_, shown) => shown,
                }
            }
            Err(refusal) => {
                let line = self.refused_row(format!("{text} REFUSED: {}", refusal.reason));
                operator_journal_push(
                    &mut self.journal,
                    format!(
                        "SECTORS\t{ordinal}\t{}\t{}\t{line}\n",
                        stamp.wall_ms, stamp.monotonic_ns
                    ),
                )?;
                match ordered {
                    Some(request) => self.say_mismatch(&request, &line, ordinal, stamp),
                    None => self.update_overlay(&line, ordinal, stamp),
                }
            }
        }
    }

    /// Shows a refused cutover with each flight that differs from legacy and what differs, a row
    /// each (OA-MIG-505).
    fn say_mismatch(
        &mut self,
        request: &crate::sectors::SectorRequest,
        refused: &str,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let Err(found) = crate::runtime::regional_sector_plan(&self.runtime, request) else {
            return self.update_overlay(refused, ordinal, stamp);
        };
        let lines: Vec<String> = found.lines().map(str::to_owned).collect();
        self.show_hold_lines(refused, &lines, "SECTORDIFF", ordinal, stamp)
    }

    /// Gives the session what the legacy file has gained by the cutoff at `receipt_ns`, through
    /// the log. What is not taken is said.
    pub(super) fn feed_legacy(&mut self, receipt_ns: i64) -> Result<(), String> {
        let watch = self.legacy.as_mut();
        let found = watch.map(|watch| watch.before_cutoff(receipt_ns));
        for request in found.into_iter().flatten() {
            let command = crate::sectors::SectorCommand {
                principal: 0,
                time_ns: receipt_ns,
                request,
            };
            let applied = self.input(&LogInput::Sector(command))?;
            if let Outcome::Sector(outcome) = applied.outcome {
                if let Err(refusal) = *outcome {
                    eprintln!("{}", refusal.reason);
                    let state = oa_display_interface::ENTRY_REFUSED;
                    self.runtime.note_console_answer(0, state, &refusal.reason);
                }
            }
        }
        Ok(())
    }

    /// `SECTORS`: each sector with its position, and the handoffs needing action.
    fn sector_list(&mut self, ordinal: u64, stamp: ClockStamp) -> Result<(), String> {
        match crate::runtime::regional_sector_list(&self.runtime) {
            Ok((head, lines)) => self.show_hold_lines(&head, &lines, "SECTORLIST", ordinal, stamp),
            Err(reason) => self.refusal(ordinal, &reason),
        }
    }

    /// `SECTORS PLAN MOVE ...`: what the move would do, changing nothing.
    fn sector_plan(
        &mut self,
        request: &crate::sectors::SectorRequest,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        match crate::runtime::regional_sector_plan(&self.runtime, request) {
            Ok(summary) => {
                let lines = summary.lines();
                self.show_hold_lines("SECTORS PLAN", &lines, "SECTORPLAN", ordinal, stamp)
            }
            Err(reason) => self.refusal(ordinal, &format!("SECTORS PLAN REFUSED: {reason}")),
        }
    }
}

#[cfg(test)]
impl SessionRunner {
    /// The line of a cutover that finds no difference it has not accepted: legacy states nothing
    /// of the sector, and the order accepts each flight this system holds there.
    pub(super) fn cutover_accepting_all(&mut self, line: &str) -> String {
        let Some(sector) = line.strip_prefix("CUTOVER ") else {
            return line.to_owned();
        };
        self.state_legacy(sector, Vec::new());
        let request = crate::sectors::SectorRequest::Source {
            sector: crate::sectors::parse_name(sector).unwrap_or_default(),
            to: crate::sectors::Source::OpenAtca,
            accept: Vec::new(),
        };
        match crate::runtime::regional_sector_plan(&self.runtime, &request) {
            Ok(_) => line.to_owned(),
            Err(found) => {
                let names = found.lines().filter_map(|l| l.split(' ').next());
                let names: Vec<&str> = names.collect();
                format!("{line} ACCEPT {}", names.join(" "))
            }
        }
    }

    /// Gives the session a legacy statement of `sector` that holds `rows`, at the frame's time.
    pub(super) fn state_legacy(&mut self, sector: &str, rows: Vec<crate::sectors::legacy::Row>) {
        let now_ns = self
            .current_frame
            .as_ref()
            .map_or(0, |f| f.surveillance.time_ns);
        let statement = crate::sectors::legacy::Statement {
            sector: crate::sectors::parse_name(sector).unwrap_or_default(),
            second: now_ns / 1_000_000_000,
            rows,
        };
        let command = crate::sectors::SectorCommand {
            principal: 0,
            time_ns: now_ns,
            request: crate::sectors::SectorRequest::Legacy(statement),
        };
        let applied = self.input(&LogInput::Sector(command));
        assert!(applied.is_ok());
    }
}

#[cfg(test)]
#[path = "source_order_tests.rs"]
mod tests;

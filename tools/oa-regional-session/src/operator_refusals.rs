//! What the console refuses, and what it drops (OA-AUDIT-020). An entry the engine takes has its record
//! there, refused or not. One that is refused before that, or by the engine with no role to record
//! it under, has it here: a record of the session on the entry chain, by the position set at the
//! console, or by the console itself with none.
//!
//! The same refusal again and again, a held key, is one run: its record is written at the first and
//! at each doubling, with how many there were, and once more when the run ends in between.

use super::*;
use crate::entry_audit::{clean, hex};
use crate::positions::MAX_NUMBER;
use crate::session_change::{reason_field, timed_field, Change, SessionChange};
use oa_display_interface::{request_kind as k, Arg, EntryRequest};

/// The longest text of an entry in a record.
const ENTRY_MAX: usize = 300;

/// The entry being made and the run of refusals it may add to.
// A7.2: cold struct, size guard waived; one per session.
#[derive(Default)]
pub(super) struct Refused {
    /// The fields that say what was entered and whose it was said to be.
    entering: String,
    /// The entry changes nothing but what is shown: its refusal is not recorded.
    shows: bool,
    run: Option<Run>,
}

/// The same refusal, one after another.
struct Run {
    /// The record of the last of them, without the count.
    last: SessionChange,
    times: u64,
    /// The count in the last record written.
    recorded: u64,
}

impl Refused {
    /// Adds a refusal: the record of the run before it, when that ended between two records, and
    /// its own when one is due.
    fn add(&mut self, last: SessionChange) -> [Option<SessionChange>; 2] {
        let same = self.run.as_ref().is_some_and(|run| {
            run.last.principal == last.principal && run.last.details == last.details
        });
        let ended = if same { None } else { self.due() };
        let times = match &self.run {
            Some(run) if same => run.times.saturating_add(1),
            _ => 1,
        };
        let recorded = if same {
            self.run.as_ref().map_or(0, |run| run.recorded)
        } else {
            0
        };
        self.run = Some(Run {
            last,
            times,
            recorded,
        });
        let own = if times.is_power_of_two() {
            self.due()
        } else {
            None
        };
        [ended, own]
    }

    /// The record of the run as it stands, unless the last one written says it all.
    pub(super) fn due(&mut self) -> Option<SessionChange> {
        let run = self.run.as_mut().filter(|run| run.times > run.recorded)?;
        run.recorded = run.times;
        let mut change = run.last.clone();
        change.details += &timed_field("times", run.times);
        Some(change)
    }
}

/// What `request` enters: the names of its action, and its arguments as they are read. The action
/// itself keeps names and reasons as bytes, which nobody reads in a record.
fn said(request: &EntryRequest) -> String {
    let mut text = crate::entry_request::action_for(request).map_or_else(
        |_| format!("kind {}", request.kind),
        |action| {
            let action = format!("{action:?}");
            let names = action.split(|c: char| !c.is_ascii_alphabetic() && c != '(');
            names.take(1).collect::<String>().replace('(', " ")
        },
    );
    for arg in &request.args {
        let arg = match arg {
            Arg::U8(value) => value.to_string(),
            Arg::U32(value) => value.to_string(),
            Arg::I32(value) => value.to_string(),
            Arg::U64(value) => value.to_string(),
            Arg::Name(name) => String::from_utf8_lossy(name)
                .trim_end_matches('\0')
                .to_owned(),
            Arg::Point { lat_e7, lon_e7 } => format!("{lat_e7},{lon_e7}"),
            Arg::Text(text) => text.as_str().to_owned(),
        };
        text = format!("{} {arg}", text.trim_end());
    }
    text
}

/// Why the engine refused a command when the refusal is not on the chain: its principal may not make
/// it, there is no chain, or its time is in a sealed window.
fn not_on_chain(outcome: &Outcome) -> Option<&str> {
    let (audited, reason) = match outcome {
        Outcome::AlertControl(done) => done.as_ref().as_ref().err().map(|r| (r.audited, &r.reason)),
        Outcome::Hold(done) => done.as_ref().as_ref().err().map(|r| (r.audited, &r.reason)),
        Outcome::Sector(done) => done.as_ref().as_ref().err().map(|r| (r.audited, &r.reason)),
        Outcome::SignIn(done) => done.as_ref().as_ref().err().map(|r| (r.audited, &r.reason)),
        Outcome::View(done) => done.as_ref().as_ref().err().map(|r| (r.audited, &r.reason)),
        Outcome::Sua(done) => done.as_ref().as_ref().err().map(|r| (r.audited, &r.reason)),
        Outcome::Track(done) => done.as_ref().as_ref().err().map(|r| (r.audited, &r.reason)),
        _ => None,
    }?;
    (!audited).then_some(reason.as_str())
}

impl SessionRunner {
    /// Notes the entry being made, for the record of its refusal.
    pub(super) fn entering(&mut self, request: &EntryRequest, read: &Result<Action, String>) {
        let name = String::from_utf8_lossy(&request.principal);
        let controller = match name.trim_end_matches('\0') {
            "" => "none".to_owned(),
            name => clean(name, 8),
        };
        self.entering_text(&said(request));
        self.refused.entering += &format!(
            "claimed\tunit {} controller {controller}\n",
            request.position
        );
        self.refused.shows = read.is_ok()
            && (crate::entry_request::only_shows(request.kind)
                || matches!(request.kind, k::NEXT | k::RELIEF_BRIEF));
    }

    /// As [`Self::entering`], of an entry that is no request.
    pub(super) fn entering_text(&mut self, what: &str) {
        self.refused.entering = format!("entry\t{}\n", clean(what, ENTRY_MAX));
        self.refused.shows = false;
    }

    /// Refuses the entry being made: journaled, shown and recorded.
    pub(super) fn refusal(&mut self, ordinal: u64, reason: &str) -> Result<(), String> {
        self.show_refusal(ordinal, reason)?;
        self.record_refusal(reason)
    }

    fn record_refusal(&mut self, reason: &str) -> Result<(), String> {
        if self.refused.shows {
            return Ok(());
        }
        self.counts
            .add(crate::field_counts::Count::EntriesRefused, 1);
        let flight = self.selected.map(|s| s.view.address).or(self.pointed);
        let fields = format!(
            "{}selected\t{}\n{}",
            self.refused.entering,
            flight.map_or_else(|| "none".to_owned(), |address| format!("{address:08x}")),
            reason_field(reason)
        );
        let change = self.change(Change::EntryRefused, clock_stamp(self.wall_start)?, &fields);
        for change in self.refused.add(change).into_iter().flatten() {
            self.record(change)?;
        }
        // The row of a refusal does not wait for this record.
        self.row_ticket = None;
        Ok(())
    }

    /// Records the refusal of a command that the engine put on no chain. One whose record was lost,
    /// which the count of `lost` before the command tells, is on the strip and is not made again.
    pub(super) fn note_command_refused(
        &mut self,
        outcome: &Outcome,
        lost: u64,
    ) -> Result<(), String> {
        match not_on_chain(outcome) {
            Some(reason) if crate::runtime::regional_entries_unrecorded(&self.runtime) == lost => {
                self.record_refusal(reason)
            }
            _ => Ok(()),
        }
    }

    /// Drops the take that waits for its second entry, and records it; whether there was one.
    pub(super) fn drop_take(&mut self, why: &str) -> Result<bool, String> {
        let take = crate::runtime::regional_pending_take(&self.runtime);
        self.input(&LogInput::TakeCancel)?;
        if let Some(take) = &take {
            self.take_dropped(take, why, clock_stamp(self.wall_start)?)?;
        }
        Ok(take.is_some())
    }

    /// Records that `take` was dropped without being sent.
    pub(super) fn take_dropped(
        &mut self,
        take: &PendingTake,
        why: &str,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        self.record_change(Change::TakeDropped, stamp, &dropped_fields(take, why))
    }

    /// Records what the pilot of a training session was told.
    pub(super) fn pilot_was_told(
        &mut self,
        entry: oa_display::console::PilotEntry,
        address: u32,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let fields = format!("aircraft\t{address:08x}\ntold\t{entry:?}\n");
        self.record_change(Change::PilotTold, stamp, &fields)
    }

    /// Refuses the one entry that ran into `limit`: counted, journaled while the journal has room,
    /// and drawn on the console row at the first refusal and at each doubling of the count (the
    /// redraws are bounded by the reserve, not by how often the entry is tried). Nothing about
    /// the entry is applied and no input is logged for it.
    pub(super) fn refuse_at_limit(&mut self, limit: Limit, answers: u64) -> Result<(), String> {
        let count = self.limits.slot(limit);
        *count = count.saturating_add(1);
        let refused = *count;
        let ordinal = self.next_action;
        let row = limit.row(refused);
        self.journal_event(format!("REFUSAL\t{ordinal}\t{row}\n"))?;
        // The record goes to the disk on a thread of its own, so the row is drawn at once. A record
        // the queue cannot take is lost: a row says so at the first of them and at each doubling of
        // their count, apart from the rows the count of refusals draws, so that a held key on a
        // slow disk does not use up the redraws kept for refusals.
        let queued = self.record_limit_refusal(&row)?;
        let dropped = self
            .refusal_writer
            .as_ref()
            .map_or(0, crate::refusal_writer::RefusalWriter::dropped);
        if refused.is_power_of_two() || (!queued && dropped.is_power_of_two()) {
            let row = if queued {
                row
            } else {
                format!("{row}; REFUSAL NOT RECORDED; REPORT TO TECHNICIAN")
            };
            self.refusal_row_noted(&row, answers)?;
        }
        Ok(())
    }

    /// Puts a limit-refused entry on the refusal record: the position the console is set to and
    /// the controller signed on at it, `none` when nobody is; with no position set, the console
    /// itself. The record is a hash chain of its own (same principals, same text rules as the entry
    /// chain) and not the entry chain: a refusal at a limit is not an input, so it is not in the
    /// input log, and a replay carries neither it nor a chain position it would have moved
    /// (OA-REG-082).
    pub(super) fn record_limit_refusal(&mut self, row: &str) -> Result<bool, String> {
        if self.refusal_writer.is_none() {
            let path = std::path::absolute(self.output.join(REFUSAL_AUDIT_FILE))
                .map_err(|e| format!("refusal record path: {e}"))?;
            self.refusal_writer = Some(crate::refusal_writer::RefusalWriter::new(
                path,
                crate::entry_audit::unit_registry(MAX_NUMBER)?,
            ));
        }
        let clocks = clock_stamp(self.wall_start)?;
        let event = match (self.actor, self.refusal_writer.as_ref()) {
            (Some(unit), Some(writer)) => {
                let record = self.limit_record(unit, row, clocks);
                crate::entry_audit::event_of(writer.registry(), &record)?
            }
            _ => self
                .change(Change::EntryRefused, clocks, &reason_field(row))
                .event()?,
        };
        Ok(self
            .refusal_writer
            .as_mut()
            .is_none_or(|writer| writer.submit(event)))
    }

    fn limit_record<'a>(
        &self,
        unit: u32,
        row: &'a str,
        clocks: ClockStamp,
    ) -> crate::entry_audit::EntryRecord<'a> {
        crate::entry_audit::EntryRecord {
            acted: None,
            actor_unit: unit,
            identity: FlightIdentity {
                gufi: [0; 16],
                aircraft_address: 0,
                centre: [0; 4],
                plan_id: [0; 12],
            },
            intent: Intent::UndoLast,
            prior: None,
            new_value: None,
            result: crate::entry_audit::EntryResult::LimitRefused {
                unit,
                controller: crate::runtime::regional_signin_holder(&self.runtime, unit),
                row,
            },
            time_ns: self.current_frame.as_ref().map_or(0, |frame| {
                u64::try_from(frame.surveillance.time_ns).unwrap_or(0)
            }),
            wall_ms: clocks.wall_ms,
            monotonic_ns: clocks.monotonic_ns,
        }
    }

    /// The refusal of an entry whose refusal is on the chain already: journaled and shown.
    pub(super) fn show_refusal(&mut self, ordinal: u64, reason: &str) -> Result<(), String> {
        self.runtime
            .note_console_entry(ordinal, oa_display_interface::ENTRY_REFUSED, reason);
        operator_journal_push(
            &mut self.journal,
            format!(
                "REFUSAL\t{ordinal}\t{}\n",
                reason.replace(['\t', '\n'], " ")
            ),
        )?;
        let ordinary_left = self.console_redraws.used()
            < crate::surveillance::MAX_PRESENTATION_UPDATES - PRESENTATION_REFUSAL_RESERVE;
        if self.current_frame.is_some() && ordinary_left {
            self.row_state = oa_display_interface::ENTRY_REFUSED;
            self.show_row(reason, ordinal, clock_stamp(self.wall_start)?, false)?;
            Ok(())
        } else {
            self.refusal_row(reason, ordinal)
        }
    }

    /// Refuses a line the grammar does not read.
    pub(super) fn reject_input(&mut self, reason: &str, stamp: ClockStamp) -> Result<(), String> {
        if let Some(limit) = self.entry_limit(false) {
            return self.refuse_at_limit(limit, 0);
        }
        self.next_action = self
            .next_action
            .checked_add(1)
            .ok_or("operator action ordinal overflow; REPORT TO TECHNICIAN")?;
        let ordinal = self.next_action;
        // A typed line's own number is its display number.
        self.runtime.bind_display_seq(ordinal, ordinal);
        let cutoff = self
            .current_frame
            .as_ref()
            .map_or(0, |frame| frame.surveillance.time_ns);
        operator_journal_push(
            &mut self.journal,
            format!(
                "ACTION_REJECTED\t{ordinal}\t{}\t{}\t{cutoff}\t{reason}\n",
                stamp.wall_ms, stamp.monotonic_ns
            ),
        )?;
        self.entering_text("a line that is no entry");
        self.refusal(ordinal, reason)
    }
}

/// The fields that say which take was dropped, and why.
pub(super) fn dropped_fields(take: &PendingTake, why: &str) -> String {
    format!(
        "flight\t{:08x} gufi {}\nentered\tHO_TAKE {}\n{}",
        take.identity.aircraft_address,
        hex(&take.identity.gufi),
        take.unit,
        reason_field(why)
    )
}

impl SessionRunner {
    /// Draws `text` on the console row from the redraws kept in reserve. When none is left, or
    /// the scope has no frame yet, the text goes to the terminal and the row keeps its last text.
    /// It is told to the displays as the answer to their request `answers`, 0 for none.
    pub(super) fn refusal_row_noted(&mut self, text: &str, answers: u64) -> Result<(), String> {
        self.runtime
            .note_console_answer(answers, oa_display_interface::ENTRY_REFUSED, text);
        self.refusal_row(text, self.next_action)
    }

    pub(super) fn refusal_row(&mut self, text: &str, ordinal: u64) -> Result<(), String> {
        let spent = self.console_redraws.used() >= crate::surveillance::MAX_PRESENTATION_UPDATES;
        if self.current_frame.is_some() && !spent {
            let stamp = clock_stamp(self.wall_start)?;
            let safe = crate::code_bank_session::with_notice(
                &text.replace(|c: char| !(c.is_ascii_graphic() || c == ' '), "?"),
                crate::runtime::regional_no_code_notice(&self.runtime).as_deref(),
                128,
            );
            if !self.console_redraws.add() {
                return Err("console redraw counter overflow; REPORT TO TECHNICIAN".into());
            }
            if let Ok(digest) = self.control_later(&LogInput::Console(safe.clone()))? {
                self.journal_row_with(
                    digest,
                    |hex| {
                        format!(
                            "CONSOLE\t{ordinal}\t{}\t{}\t{}\t{hex}\n",
                            stamp.wall_ms, stamp.monotonic_ns, safe
                        )
                    },
                    Self::journal_event,
                )?;
                return Ok(());
            }
        }
        writeln!(std::io::stdout(), "REFUSED: {text}").map_err(|e| e.to_string())
    }
}

#[cfg(test)]
#[path = "operator_refusals_tests.rs"]
mod tests;

//! What the requests on an input log came to, so that the engine which goes on from the log answers
//! for the one that wrote it (OA-REG-139). Shell. Output only: no evidence line and no replay reads
//! it.
//!
//! The log holds each request, what it did and the console rows. A request that changes something
//! and left no effect record was refused. A row is taken as a request's own only when no other
//! entry was resolved where it could stand; otherwise a fixed text says that it was not kept.

use crate::commands::RECORDING_RESULT;
use crate::emergency_console::EmergencyEntry;
use crate::hold_console::HoldAction;
use crate::input_log::entry_pump::RESTARTED;
use crate::input_log::{Applied, Evidence, LogInput, Outcome};
use crate::input_log_audit::AuditInput;
use crate::interfacility::NeighbourInput;
use crate::operator::Action;
use crate::sector_console::SectorAction;
use crate::session_change::Change;
use crate::signin::SignInAction;
use oa_display_interface as dif;
use std::collections::VecDeque;

/// The requests kept: far more than the positions of a facility make in the window.
pub(crate) const ROOM: usize = 256;
/// The span of the log whose requests are answered again, by the receipt times of its cutoffs.
pub(crate) const WINDOW_NS: i64 = 20_000_000_000;

pub(crate) const REFUSED_NOT_KEPT: &str =
    "REFUSED BEFORE THE SWITCH - REASON NOT KEPT - ENTER IT AGAIN IF STILL WANTED";
pub(crate) const ACCEPTED_NOT_KEPT: &str = "ACCEPTED BEFORE THE SWITCH - THE TEXT WAS NOT KEPT";

/// The console row of the command that waits at `place` in the queue of the next cutoff. The
/// runner writes it and the log's reader knows a queued command by it.
pub(crate) fn queued_row(place: usize, preview: &str) -> String {
    format!("QUEUED {place}: {preview}")
}

/// The answer to one request of the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) seq: u64,
    pub(crate) state: u8,
    pub(crate) text: String,
    /// The ticket the entry waits under, and what its result is said behind: the engine that goes
    /// on settles it.
    pub(crate) waits: Option<(u64, String)>,
}

/// What a request's action leaves on the log when it is done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Changes nothing and leaves a row whether it is done or not: it is given no answer.
    Reads,
    /// A record of its own.
    Changes,
    /// A row that says it is queued; its result is at the next cutoff.
    Queued,
    /// The record of a selection. The selection itself is lost over a switch.
    Selects,
    /// The record of the position selected.
    Position,
    /// A cutoff.
    Steps,
}

/// Every action is named, so that a new one does not compile until its kind is decided.
fn kind_of(action: &Action) -> Kind {
    match action {
        Action::Preview(_) => Kind::Reads,
        Action::Hold(hold) => match hold {
            HoldAction::List | HoldAction::Stack(_) => Kind::Reads,
            HoldAction::Enter(_)
            | HoldAction::Amend(_)
            | HoldAction::Efc(_)
            | HoldAction::NoEfc
            | HoldAction::Cancel => Kind::Changes,
        },
        Action::Sectors(sectors) => match sectors {
            SectorAction::List | SectorAction::Plan { .. } => Kind::Reads,
            SectorAction::Move { .. } | SectorAction::Undo | SectorAction::Source { .. } => {
                Kind::Changes
            }
        },
        Action::Emergency(entry) => match entry {
            EmergencyEntry::List { .. } => Kind::Reads,
            EmergencyEntry::Mark { .. }
            | EmergencyEntry::End { .. }
            | EmergencyEntry::State { .. }
            | EmergencyEntry::Clear { .. }
            | EmergencyEntry::Move { .. }
            | EmergencyEntry::Checked { .. }
            | EmergencyEntry::Passed { .. }
            | EmergencyEntry::Flight { .. } => Kind::Changes,
        },
        Action::SignIn(sign) => match sign {
            SignInAction::ReliefBrief { .. } => Kind::Reads,
            SignInAction::SignIn { .. }
            | SignInAction::SignOut { .. }
            | SignInAction::Relief { .. }
            | SignInAction::ReliefAccept { .. }
            | SignInAction::ReliefCancel { .. } => Kind::Changes,
        },
        Action::Next => Kind::Steps,
        Action::Select(_) => Kind::Selects,
        Action::Actor(_) => Kind::Position,
        Action::Intent(_) | Action::Undo | Action::Enter => Kind::Queued,
        Action::Ctl(_)
        | Action::CaSuppress(_)
        | Action::CaRestore(_)
        | Action::CaControl(_)
        | Action::View(_)
        | Action::Sua(_)
        | Action::Track(_)
        | Action::Neighbour(_)
        | Action::Pilot(_)
        | Action::AuditAck
        | Action::Quit => Kind::Changes,
    }
}

/// What a request has come to so far.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Came {
    Nothing,
    Accepted,
    Refused,
    Queued,
    Waiting(u64),
    /// Its entry was applied or refused with this result.
    Settled(u8, String),
}

#[derive(Debug)]
struct Item {
    seq: u64,
    at_ns: i64,
    kind: Kind,
    came: Came,
    /// Its own row, when it is certain which that is.
    row: Option<String>,
    /// What a result that comes later is said behind.
    label: String,
    /// A row has stood where its own would.
    written: bool,
    /// Another entry was resolved where its row would stand.
    unsure: bool,
    deselected: bool,
}

/// The requests of the log's last seconds, in its order.
#[derive(Debug, Default)]
pub(crate) struct Answers {
    items: VecDeque<Item>,
    /// Whether the last item still takes records.
    open: bool,
    now_ns: i64,
    /// An entry was resolved since the last cutoff.
    resolved: bool,
}

impl Answers {
    /// Takes one record of the log and what applying it gave.
    pub(crate) fn observe(&mut self, input: &LogInput, applied: &Applied) {
        match input {
            LogInput::EntryRequest(bytes) => self.request(bytes),
            LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. } => {
                self.cutoff(batch.receipt_ns, applied);
            }
            LogInput::Console(row) => self.row(row),
            LogInput::EntryApply { ticket } | LogInput::EntryRefuse { ticket, .. } => {
                let result = match &applied.evidence {
                    Evidence::Done(text) => text.strip_prefix(&format!("entry {ticket} ")),
                    _ => None,
                };
                if let Some(result) = result {
                    self.settle(*ticket, result);
                }
            }
            LogInput::ChainFlush { lost, .. } if *lost != 0 => self.doubt(),
            LogInput::TakeExpire { .. } if matches!(applied.outcome, Outcome::Expired(Some(_))) => {
                self.doubt();
            }
            _ => self.effect(input, applied),
        }
    }

    /// An entry that waited under `ticket` came to `result`.
    pub(crate) fn settle(&mut self, ticket: u64, result: &str) {
        self.doubt();
        let waits = Came::Waiting(ticket);
        if let Some(item) = self.items.iter_mut().find(|item| item.came == waits) {
            let text = said_behind(&item.label, result);
            item.came = Came::Settled(state_of(result), text);
        }
    }

    fn doubt(&mut self) {
        self.resolved = true;
        if let Some(item) = self.open_item() {
            item.unsure = true;
        }
    }

    fn open_item(&mut self) -> Option<&mut Item> {
        self.items.back_mut().filter(|_| self.open)
    }

    fn request(&mut self, bytes: &[u8]) {
        self.close();
        let Ok(request) = dif::decode_request(bytes) else {
            return;
        };
        // One the engine cannot read it refuses.
        let kind = crate::entry_request::action_for(&request)
            .map_or(Kind::Changes, |action| kind_of(&action));
        if self.items.len() == ROOM {
            self.items.pop_front();
        }
        self.items.push_back(Item {
            seq: request.display_seq,
            at_ns: self.now_ns,
            kind,
            came: Came::Nothing,
            row: None,
            label: String::new(),
            written: false,
            unsure: self.resolved,
            deselected: false,
        });
        self.open = true;
    }

    /// The open request takes no more records: one that left no effect was refused.
    fn close(&mut self) {
        let Some(item) = self.open_item() else {
            return;
        };
        if item.came == Came::Nothing {
            if item.kind == Kind::Selects && item.deselected {
                // A selection of an aircraft that is not shown and a refused one leave the same
                // records.
                self.items.pop_back();
            } else {
                item.came = Came::Refused;
            }
        }
        self.open = false;
    }

    fn cutoff(&mut self, at_ns: i64, applied: &Applied) {
        if let Some(item) = self.open_item() {
            if item.kind == Kind::Steps && !item.written {
                item.came = Came::Accepted;
            }
        }
        self.close();
        let mut dispatches = applied
            .frame
            .iter()
            .flat_map(|frame| &frame.controller_dispatches);
        for item in self.items.iter_mut().filter(|it| it.came == Came::Queued) {
            let Some(dispatch) = dispatches.next() else {
                item.came = Came::Refused;
                continue;
            };
            item.row = None;
            if let Some(ticket) = dispatch.pending_ticket {
                item.came = Came::Waiting(ticket);
                item.label.clone_from(&dispatch.preview);
            } else {
                let text = said_behind(&dispatch.preview, &dispatch.result);
                item.came = Came::Settled(state_of(&dispatch.result), text);
            }
        }
        self.now_ns = at_ns;
        self.resolved = false;
        let oldest = at_ns.saturating_sub(WINDOW_NS);
        while self.items.front().is_some_and(|item| item.at_ns < oldest) {
            self.items.pop_front();
        }
    }

    fn row(&mut self, row: &str) {
        let ahead = self.items.iter().filter(|it| it.came == Came::Queued);
        let place = ahead.count() + 1;
        let Some(item) = self.open_item() else {
            return;
        };
        let queues = item.kind == Kind::Queued && item.came == Came::Nothing;
        if queues && row.starts_with(&queued_row(place, "")) {
            item.came = Came::Queued;
            item.written = true;
            return;
        }
        if item.written {
            return;
        }
        item.written = true;
        if !item.unsure {
            item.row = Some(row.to_owned());
            if let Some(label) = row.strip_suffix(RECORDING_RESULT) {
                label.trim_end().clone_into(&mut item.label);
            }
        }
    }

    /// A record that is the effect of the open request, if it is one.
    fn effect(&mut self, input: &LogInput, applied: &Applied) {
        let Some(item) = self.open_item() else {
            return;
        };
        let done = !matches!(applied.evidence, Evidence::Refused(_));
        let came = match (input, item.kind) {
            (LogInput::Select { .. }, Kind::Selects) if done => Came::Accepted,
            (LogInput::Deselect | LogInput::ClearSelection, Kind::Selects) => {
                item.deselected = true;
                return;
            }
            (LogInput::CtlApply(_), Kind::Changes) if done => Came::Accepted,
            (LogInput::TakeArm { .. }, Kind::Queued | Kind::Changes) if done => Came::Accepted,
            (LogInput::Audit(AuditInput::Session(change)), kind) => match (change.change, kind) {
                (Change::PositionSelected, Kind::Position)
                | (Change::LossAcknowledged, Kind::Changes) => Came::Accepted,
                _ => return,
            },
            (
                LogInput::Hold(_)
                | LogInput::Sector(_)
                | LogInput::SignIn(_)
                | LogInput::View(_)
                | LogInput::Sua(_)
                | LogInput::Track(_)
                | LogInput::AlertControl(_)
                | LogInput::Neighbour(NeighbourInput::Entry(_)),
                Kind::Changes,
            ) => match came_of(&applied.outcome) {
                Some(came) => came,
                None => return,
            },
            _ => return,
        };
        item.came = came;
    }

    /// The answers, in the order of the log. What still waits for a cutoff was lost with the
    /// engine that took it.
    pub(crate) fn finish(mut self) -> Vec<Answer> {
        let restarted = format!("REFUSED: {RESTARTED}");
        // The last request may have been cut off before anything it did.
        let cut = self
            .open_item()
            .is_some_and(|item| item.came == Came::Nothing && !item.written);
        if cut {
            if let Some(item) = self.items.back_mut() {
                item.came = Came::Settled(dif::ENTRY_REFUSED, restarted.clone());
            }
        } else {
            self.close();
        }
        let answer = |item: Item| {
            if item.kind == Kind::Reads {
                return None;
            }
            let row = |otherwise: &str| item.row.clone().unwrap_or_else(|| otherwise.to_owned());
            let mut waits = None;
            let (state, text) = match item.came {
                Came::Accepted => (dif::ENTRY_ACCEPTED, row(ACCEPTED_NOT_KEPT)),
                Came::Nothing | Came::Refused => (dif::ENTRY_REFUSED, row(REFUSED_NOT_KEPT)),
                Came::Queued => (dif::ENTRY_REFUSED, restarted.clone()),
                Came::Waiting(ticket) => {
                    waits = Some((ticket, item.label.clone()));
                    (dif::ENTRY_RECORDING, row(RECORDING_RESULT))
                }
                Came::Settled(state, text) => (state, text),
            };
            Some(Answer {
                seq: item.seq,
                state,
                text,
                waits,
            })
        };
        self.items.into_iter().filter_map(answer).collect()
    }
}

/// The text of `result` behind `label`, as the console says it.
pub(crate) fn said_behind(label: &str, result: &str) -> String {
    if label.is_empty() {
        result.to_owned()
    } else {
        format!("{label} {result}")
    }
}

/// The state of an entry that waited and came to `result`.
pub(crate) fn state_of(result: &str) -> u8 {
    if result.starts_with("REFUSED: ") {
        dif::ENTRY_REFUSED
    } else {
        dif::ENTRY_ACCEPTED
    }
}

/// What a command's record came to.
fn came_of(outcome: &Outcome) -> Option<Came> {
    let taken = match outcome {
        Outcome::EntryWaiting(ticket) => return Some(Came::Waiting(*ticket)),
        Outcome::Hold(done) => done.is_ok(),
        Outcome::Sector(done) => done.is_ok(),
        Outcome::SignIn(done) => done.is_ok(),
        Outcome::View(done) => done.is_ok(),
        Outcome::Sua(done) => done.is_ok(),
        Outcome::Track(done) => done.is_ok(),
        Outcome::AlertControl(done) => done.is_ok(),
        Outcome::Neighbour(done) => done.is_ok(),
        _ => return None,
    };
    Some(if taken { Came::Accepted } else { Came::Refused })
}

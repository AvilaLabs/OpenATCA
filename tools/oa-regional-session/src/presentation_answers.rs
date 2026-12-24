//! The entry results of the console in the frame: those of this engine, each once, and for its first
//! seconds those of the engine it went on from (OA-REG-139).

use super::{next_step, set_text, Presentation, DISPLAY_SEQ_ROOM, ENTRY_ROOM};
use crate::runtime::RegionalRuntime;
use crate::switch_answers::{said_behind, state_of, Answer};
use oa_display_interface as dif;

/// How long after its first frame an engine answers for the one before.
const CARRIED_NS: i64 = 10_000_000_000;

/// The answers of the engine before.
#[derive(Default)]
pub(super) struct CarriedOver {
    results: Vec<dif::EntryResult>,
    /// The entries that still wait: the ticket, what the result is said behind and which result.
    waiting: Vec<(u64, String, usize)>,
    /// Where the next frame begins when they do not all fit.
    next: usize,
    /// The engine time of the first frame that carried them.
    since_ns: Option<i64>,
}

impl CarriedOver {
    /// Adds what fits behind the results `frame` already has.
    pub(super) fn publish(&mut self, frame: &mut dif::PresentationFrame) {
        if self.results.is_empty() {
            return;
        }
        let now = frame.header.engine_time_ns;
        let since = *self.since_ns.get_or_insert(now);
        if now.saturating_sub(since) >= CARRIED_NS {
            self.results.clear();
            self.waiting.clear();
            return;
        }
        let all = self.results.len();
        let fit = ENTRY_ROOM.saturating_sub(frame.entries.len()).min(all);
        let from = self.next % all;
        let around = self.results.iter().cycle().skip(from).take(fit);
        frame.entries.extend(around.cloned());
        if fit < all {
            self.next = (from + fit) % all;
        }
    }
}

impl RegionalRuntime {
    /// Binds the console's number of an entry to the display sequence of its request, so the
    /// result of the entry is published under the sequence the display gave it.
    pub(crate) fn bind_display_seq(&mut self, ordinal: u64, display_seq: u64) {
        let p = self.presentation_mut();
        if let Some(slot) = p.display_seqs.get_mut(p.display_seq_at) {
            *slot = (ordinal, display_seq);
        }
        p.display_seq_at = (p.display_seq_at + 1) % DISPLAY_SEQ_ROOM;
    }

    /// Records what became of the entry `ordinal`, the console's number of the command, for the
    /// next frame; `state` is one of `ENTRY_*`. The result carries the display sequence of the
    /// request it answers, and 0 when no request is bound to the number: no display takes it for
    /// an answer to its own.
    pub(crate) fn note_console_entry(&mut self, ordinal: u64, state: u8, text: &str) {
        let p = self.presentation_mut();
        let mut newest_first = p
            .display_seqs
            .iter()
            .skip(p.display_seq_at)
            .chain(p.display_seqs.iter().take(p.display_seq_at))
            .rev();
        let bound = newest_first.find(|(o, _)| *o == ordinal && ordinal != 0);
        let entry_seq = bound.map_or(0, |(_, d)| *d);
        self.note_console_answer(entry_seq, state, text);
    }

    /// [`Self::note_console_entry`] under the display sequence `entry_seq` itself, 0 for a line of
    /// the console that answers no request. A text that does not fit the wire is cut and counted.
    /// Entries past the room of a frame are dropped and counted as cut texts: the console makes far
    /// fewer between two updates.
    pub(crate) fn note_console_answer(&mut self, entry_seq: u64, state: u8, text: &str) {
        let p = self.presentation_mut();
        if p.console_entries.len() >= ENTRY_ROOM {
            p.clipped_texts = p.clipped_texts.saturating_add(1);
            return;
        }
        let result = result_of(p, entry_seq, state, text);
        p.console_entries.push(result);
    }

    /// Takes the answers of the engine this one went on from, for the frames from the next on.
    pub(crate) fn carry_answers(&mut self, answers: Vec<Answer>) {
        if answers.is_empty() {
            return;
        }
        let p = self.presentation_mut();
        let mut carried = CarriedOver::default();
        for answer in answers {
            if let Some((ticket, label)) = answer.waits {
                let at = carried.results.len();
                carried.waiting.push((ticket, label, at));
            }
            let result = result_of(p, answer.seq, answer.state, &answer.text);
            carried.results.push(result);
        }
        p.carried = carried;
    }

    /// Whether the entry `ticket` is one of the engine before that was still waiting: its answer
    /// is then `result` from the next frame on.
    pub(crate) fn settle_answer(&mut self, ticket: u64, result: &str) -> bool {
        // A runtime that has made no frame carries nothing, and is not given one for this.
        let Some(p) = self.presentation.as_deref_mut() else {
            return false;
        };
        let carried = &mut p.carried;
        let Some(at) = carried.waiting.iter().position(|w| w.0 == ticket) else {
            return false;
        };
        let (_, label, of) = carried.waiting.swap_remove(at);
        if let Some(entry) = carried.results.get_mut(of) {
            let text = said_behind(&label, result);
            entry.state = state_of(result);
            entry.msg = p.messages.number(&text);
            entry.next_step = next_step(&text);
            set_text(&mut p.clipped_texts, &mut entry.text, &text);
        }
        true
    }
}

fn result_of(p: &mut Presentation, entry_seq: u64, state: u8, text: &str) -> dif::EntryResult {
    let mut entry = dif::EntryResult {
        entry_seq,
        channel: dif::ENTRY_CHANNEL_CONSOLE,
        state,
        msg: p.messages.number(text),
        next_step: next_step(text),
        ..dif::EntryResult::default()
    };
    set_text(&mut p.clipped_texts, &mut entry.text, text);
    entry
}

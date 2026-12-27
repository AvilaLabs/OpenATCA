//! The entry results in the frame: those of this engine, the console's for some seconds each (OA-DIF-011),
//! and for its first seconds those of the engine it went on from (OA-REG-139).

use super::state::{entry_decode, entry_encode};
use super::{next_step, set_text, Presentation, DISPLAY_SEQ_ROOM, ENTRY_ROOM};
use crate::runtime::{RegionalFrame, RegionalRuntime};
use crate::switch_answers::{said_behind, state_of, Answer, ROOM};
use oa_display_interface as dif;
use oa_field_codec::{CodecError, Dec, Enc};

/// How long after its first frame an engine answers for the one before.
const CARRIED_NS: i64 = 10_000_000_000;

/// How long the frames say a result of the console again: a display that missed the frame with the news of
/// it has it from the next one it takes.
const SAID_NS: i64 = 10_000_000_000;

/// The console's results of the last seconds, the newest of each entry, in the order they came in, each with
/// the engine time of its first frame.
pub(super) struct Said(Vec<(i64, dif::EntryResult)>);

impl Said {
    pub(super) fn with_room() -> Self {
        Self(Vec::with_capacity(ENTRY_ROOM))
    }

    pub(super) fn held(&self) -> &Vec<(i64, dif::EntryResult)> {
        &self.0
    }

    /// Puts the results held into `frame`, then the `new` ones, which it empties and holds in their turn. The
    /// new ones have the room first, then the newest held. A line that answers no request is said once.
    fn publish(&mut self, frame: &mut dif::PresentationFrame, new: &mut Vec<dif::EntryResult>) {
        let now = frame.header.engine_time_ns;
        self.0.retain(|(since, held)| {
            now.saturating_sub(*since) < SAID_NS
                && !new.iter().any(|result| result.entry_seq == held.entry_seq)
        });
        let room = ENTRY_ROOM.saturating_sub(new.len());
        self.0.drain(..self.0.len().saturating_sub(room));
        frame.entries.extend(self.0.iter().map(|(_, held)| *held));
        for result in new.iter().filter(|result| result.entry_seq != 0) {
            // Two in one frame: the later is the news.
            self.0
                .retain(|(_, held)| held.entry_seq != result.entry_seq);
            self.0.push((now, *result));
        }
        frame.entries.append(new);
    }

    /// Appends the results held (OA-REG-154).
    pub(super) fn state_encode(&self, enc: &mut Enc) {
        enc.usize(self.0.len());
        for (since, result) in &self.0 {
            enc.i64(*since);
            entry_encode(result, enc);
        }
    }

    /// Reads what [`Self::state_encode`] wrote.
    pub(super) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        let held = dec.usize()?;
        if held > ENTRY_ROOM {
            return Err(CodecError::BadValue("said.len"));
        }
        self.0.clear();
        for _ in 0..held {
            self.0.push((dec.i64()?, entry_decode(dec)?));
        }
        Ok(())
    }
}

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
    /// Whether it holds more answers than a log's last seconds give, which no reader takes.
    pub(super) fn over_bound(&self) -> bool {
        self.results.len() > ROOM || self.waiting.len() > ROOM
    }

    /// Appends the answers of the engine before (OA-REG-154).
    pub(super) fn state_encode(&self, enc: &mut Enc) {
        let Self {
            results,
            waiting,
            next,
            since_ns,
        } = self;
        enc.usize(results.len());
        for result in results {
            entry_encode(result, enc);
        }
        enc.usize(waiting.len());
        for (ticket, label, at) in waiting {
            enc.u64(*ticket);
            enc.usize(label.len());
            enc.raw(label.as_bytes());
            enc.usize(*at);
        }
        enc.usize(*next);
        enc.bool(since_ns.is_some());
        enc.i64(since_ns.unwrap_or(0));
    }

    /// Reads what [`Self::state_encode`] wrote.
    pub(super) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        let refused = CodecError::BadValue("carried");
        let results = dec.usize()?;
        if results > ROOM {
            return Err(refused);
        }
        self.results.clear();
        for _ in 0..results {
            self.results.push(entry_decode(dec)?);
        }
        let waiting = dec.usize()?;
        if waiting > ROOM {
            return Err(refused);
        }
        self.waiting.clear();
        for _ in 0..waiting {
            let ticket = dec.u64()?;
            let len = dec.usize()?;
            let label = std::str::from_utf8(dec.rest(len)?).map_err(|_| refused)?;
            self.waiting.push((ticket, label.to_owned(), dec.usize()?));
        }
        self.next = dec.usize()?;
        let held = dec.bool()?;
        let since = dec.i64()?;
        self.since_ns = held.then_some(since);
        Ok(())
    }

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
        // These are of a longer time than what it says itself, and are the newer of the two.
        p.said.0.clear();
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

/// The entry results of `frame`.
pub(super) fn entries(p: &mut Presentation, rt: &RegionalRuntime, frame: &RegionalFrame) {
    use oa_display::interaction::CommandOutcome;
    p.said.publish(&mut p.frame, &mut p.console_entries);
    let state = match frame.controller_outcome {
        CommandOutcome::None => return,
        CommandOutcome::Pending => dif::ENTRY_RECORDING,
        CommandOutcome::Accepted => dif::ENTRY_ACCEPTED,
        CommandOutcome::Refused => dif::ENTRY_REFUSED,
        CommandOutcome::Stale => dif::ENTRY_EXPIRED,
    };
    // An entry made on the scope is published once: when its sequence or its state is not the one
    // last published.
    let seq = u64::from(oa_display::interaction::last_completed_sequence(
        &rt.interaction,
    ));
    if p.last_entry == Some((seq, state)) {
        return;
    }
    p.last_entry = Some((seq, state));
    let mut result = dif::EntryResult {
        entry_seq: seq,
        channel: dif::ENTRY_CHANNEL_SCOPE,
        state,
        msg: p.messages.number(&frame.console_text),
        next_step: next_step(&frame.console_text),
        ..dif::EntryResult::default()
    };
    set_text(&mut p.clipped_texts, &mut result.text, &frame.console_text);
    p.frame.entries.push(result);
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

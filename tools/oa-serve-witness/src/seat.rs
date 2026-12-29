//! The rule of an engine of a session served from two machines (row w5-04). An engine asks the other
//! engine and the witness, and says yes or no to the other engine. Like `rule` it reads no clock and no
//! file: times are since the program's start, and the record a method returns is put on the disk by
//! whoever calls it, before anything else is asked of the seat. `docs/tla/ServingLease.tla` is the model.

use crate::rule::{generation, next, ordered_term, Ended, No, Question, Record, Witness};
use crate::wire::Answer;
use std::time::Duration;

/// How long an engine serves by one yes, counted from when it asked.
pub const SERVES: Duration = Duration::from_millis(1_500);
/// A voter that has not answered for this long is silent: the engine that serves asks to be ALONE.
pub const SILENT: Duration = Duration::from_secs(1);
/// An order past the rule is refused while the other engine has answered within this.
pub const PAST_AFTER: Duration = Duration::from_secs(5);

/// What an order past the rule says of a seat with nothing to order.
const NO_RECORD: &str = "this seat has no record";

/// The two others an engine asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Peer {
    Engine,
    Witness,
}

/// What an engine holds of one of the two others.
#[derive(Clone, Copy, Debug, Default)]
struct Other {
    /// The one question on its way to it.
    asked: Option<Question>,
    /// When it last answered.
    answered: Option<Duration>,
    /// Its record in that answer. The inner none says that it has no record.
    record: Option<Option<Record>>,
    /// Its silence is counted from here: its last answer, or when this engine became the one that serves.
    quiet_since: Duration,
}

impl Other {
    /// The record it answered with, if it is of `session`.
    fn record_of(&self, session: [u8; 16]) -> Option<Record> {
        self.record.flatten().filter(|r| r.session == session)
    }

    fn answered_within_silent(&self, now: Duration) -> bool {
        self.answered
            .is_some_and(|at| now.saturating_sub(at) < SILENT)
    }
}

/// What an engine holds while it runs.
#[derive(Clone, Copy, Debug)]
pub struct Seat {
    /// 1 or 2.
    engine: u8,
    run: u64,
    /// Its part as a voter: its record, and whom it is bound to.
    voter: Witness,
    lease_until: Duration,
    /// As the standby: it is in step with its feed, its own log goes on, and that log lacks nothing the
    /// engine that serves has confirmed. False for a wiped log above all: a standby that asks with a
    /// short one takes over without those entries.
    pub ready: bool,
    /// As the standby: a switch to it was ordered.
    pub ordered: bool,
    /// It has the whole log, which it says in its answers.
    pub whole: bool,
    /// As the engine that serves: the other's copy of the log has said nothing for [`SILENT`], which counts
    /// as the other engine being silent.
    pub copy_silent: bool,
    /// Since when, while it is.
    pub copy_silent_since: Duration,
    /// When the newest trial write on the disk that has returned was begun, until a question has taken it.
    tried: Option<Duration>,
    /// The question last made would have been for ALONE had there been such a write.
    wants_trial: bool,
    /// The other engine's last answer said that it has the whole log.
    other_is_whole: bool,
    /// It has given its right up for as long as this program runs (`Seat::give_up`).
    given_up: bool,
    number: u64,
    /// The number of the session this engine was started to begin.
    begins: Option<[u8; 16]>,
    /// It was opened to stand by, and has neither said yes to the other engine nor taken the session: a
    /// record that names it is not one it holds anything by.
    stands_by: bool,
    /// Its machine has started since its record was last its own: see [`Seat::gate`].
    gated: bool,
    /// No engine runs behind it: see [`Seat::holds_only`].
    idle: bool,
    other_engine: Other,
    witness: Other,
    /// When the other engine last asked this one. One that stands by asks nothing while its yes binds it,
    /// so this is how it hears that the other is there.
    asked_by_other: Option<Duration>,
}

impl Seat {
    /// The engine at its start, with the record of its disk. It has no lease, and as a voter it does
    /// not know whom it said yes to.
    pub fn new(engine: u8, run: u64, record: Option<Record>) -> Self {
        Self {
            engine,
            run,
            voter: Witness::new(record),
            lease_until: Duration::ZERO,
            ready: false,
            ordered: false,
            whole: false,
            copy_silent: false,
            copy_silent_since: Duration::ZERO,
            tried: None,
            wants_trial: false,
            other_is_whole: false,
            given_up: false,
            number: 0,
            begins: None,
            stands_by: false,
            gated: false,
            idle: false,
            other_engine: Other::default(),
            witness: Other::default(),
            asked_by_other: None,
        }
    }

    pub fn record(&self) -> Option<Record> {
        self.voter.record
    }

    /// Whether it may serve the displays at `now`.
    pub fn serves(&self, now: Duration) -> bool {
        !self.gated
            && !self.given_up
            && self
                .mine()
                .is_some_and(|held| held.alone || now < self.lease_until)
    }

    /// For a seat whose machine has started since its record was written: a person may have ordered the
    /// other engine past the rule meanwhile. Until the other engine has answered with a record of the
    /// session it serves nothing, ALONE or not, takes nothing over, and asks only that engine. Before
    /// anything is asked.
    pub fn gate(&mut self) {
        self.gated = self.voter.record.is_some();
    }

    pub fn gated(&self) -> bool {
        self.gated
    }

    /// For the seat of a machine that runs no engine, before anything is asked. It answers as a voter,
    /// and asks both others only to hear their records: each question names no session of theirs, so it is
    /// never a yes, binds nobody and takes nothing.
    pub fn holds_only(&mut self) {
        self.idle = true;
    }

    pub fn idle(&self) -> bool {
        self.idle
    }

    /// The witness's last answer, as how long ago at `now` and its record of this session.
    pub fn witness_heard(&self, now: Duration) -> Option<(Duration, Option<Record>)> {
        let record = self.witness.record_of(self.voter.record?.session);
        Some((now.saturating_sub(self.witness.answered?), record))
    }

    /// Notes a question of the engine `by` that came at `now`.
    pub fn was_asked(&mut self, by: u8, now: Duration) {
        if by != self.engine {
            self.asked_by_other = Some(now);
        }
    }

    /// How long ago at `now` the other engine's seat was last heard, by an answer or a question of its own.
    pub fn other_heard(&self, now: Duration) -> Option<Duration> {
        let last = self.other_engine.answered.max(self.asked_by_other)?;
        Some(now.saturating_sub(last))
    }

    /// Why this engine, standing by for one it hears nothing of, would not take the session from it by
    /// itself; none when it would, or the record does not name the other. "it" is the other engine.
    pub fn held_back(&self, now: Duration) -> Option<&'static str> {
        let held = self.voter.record.filter(|r| r.engine != self.engine)?;
        let lately = self.witness.answered_within_silent(now);
        let witness = self.witness.record_of(held.session).filter(|_| lately);
        let alone = |r: Record| r.alone && r.engine != self.engine;
        if self.gated {
            Some("this machine was started again and has not heard it since")
        } else if alone(held) || witness.is_some_and(alone) {
            Some("it serves ALONE and may have confirmed entries that are not here")
        } else if !self.ready {
            Some("the standby here is not in step")
        } else {
            (!lately).then_some("nothing says that it has stopped")
        }
    }

    /// What an answer says beyond its yes or no, before [`Seat::answered`] takes it. A record there of an
    /// order that gave the other engine the session is taken, and this engine gives up. The other
    /// engine's record ends the gate, and a higher one there that names it is taken too. `Some` is the
    /// record to write at once.
    pub fn heard(&mut self, peer: Peer, answer: &Answer, now: Duration) -> Option<Record> {
        self.other(peer)
            .asked
            .filter(|q| q.number == answer.number)?;
        let held = self.voter.record?;
        let theirs = answer.record.filter(|r| r.session == held.session)?;
        let ends_gate = self.gated && peer == Peer::Engine;
        let takes = theirs.engine != self.engine
            && (generation(theirs.term) > generation(held.term)
                || (ends_gate && theirs.term > held.term));
        if ends_gate {
            self.gated = false;
            // A voter it did not ask while it waited is not silent yet.
            self.other_engine.quiet_since = now;
            self.witness.quiet_since = now;
        }
        if takes {
            self.voter.record = Some(theirs);
            self.lease_until = Duration::ZERO;
        }
        (takes || ends_gate).then_some(self.voter.record?)
    }

    /// An order past the rule, which a person gives when the other engine's machine is off: the first term
    /// of a new generation, this engine, ALONE, with no voter asked. `wall` is the time of this machine
    /// and `log` that of the newest thing in the log it goes on with, in seconds since 1970. `Ok` is the
    /// record to write, only after which it serves.
    pub fn order_past(
        &mut self,
        now: Duration,
        wall: u64,
        log: u64,
    ) -> Result<Record, &'static str> {
        if let Some(why) = self.past_refused(now, wall, log) {
            return Err(why);
        }
        let held = self.voter.record.ok_or(NO_RECORD)?;
        let highest = [self.other_engine, self.witness]
            .iter()
            .filter_map(|other| other.record_of(held.session))
            .fold(held.term, |high, r| high.max(r.term));
        let term = ordered_term(self.engine, wall, generation(highest))
            .ok_or("a term has no room for the generation of this order")?;
        let record = Record {
            term,
            engine: self.engine,
            alone: true,
            ..held
        };
        self.voter.record = Some(record);
        self.lease_until = Duration::ZERO;
        (self.gated, self.stands_by) = (false, false);
        (self.ready, self.ordered) = (false, false);
        self.other_engine.asked = None;
        self.witness.asked = None;
        Ok(record)
    }

    /// Why [`Seat::order_past`] would be refused at `now`, none when it would not.
    pub fn past_refused(&self, now: Duration, wall: u64, log: u64) -> Option<&'static str> {
        let Some(held) = self.voter.record else {
            return Some(NO_RECORD);
        };
        if self.serves(now) {
            Some("this engine serves")
        } else if self.other_heard(now).is_some_and(|ago| ago < PAST_AFTER) {
            Some(if self.engine == 1 {
                "the other engine answers: turn machine 2 off, or order the switch there"
            } else {
                "the other engine answers: turn machine 1 off, or order the switch there"
            })
        } else if wall < log || wall < crate::rule::order_time(held.term).unwrap_or(0) {
            Some("the clock of this machine is behind its log: set it first")
        } else {
            None
        }
    }

    /// For the first engine of a session, one started to serve with no record. It asks the witness
    /// alone, ALONE, to take the session of this number, again and again, and serves once that yes is on
    /// its disk. Any no to it ends the program. False for one that has a record, which begins nothing.
    pub fn begin(&mut self, session: [u8; 16]) -> bool {
        if self.voter.record.is_some() {
            return false;
        }
        self.begins = Some(session);
        true
    }

    /// For the seat of a standby, before it has asked anything. Until it has said yes to the other engine it
    /// asks nobody while its record names itself: its log is not the one that record was written for. Not on
    /// a record that says ALONE, by which alone it would have the right to serve.
    pub fn stands_by(&mut self) -> Result<(), &'static str> {
        if self.mine().is_some_and(|held| held.alone) {
            return Err(
                "its record says that it serves ALONE: only a resume of its log may use it",
            );
        }
        self.stands_by = true;
        Ok(())
    }

    /// The record, when it names this engine.
    fn mine(&self) -> Option<Record> {
        self.voter.record.filter(|r| r.engine == self.engine)
    }

    fn other(&mut self, peer: Peer) -> &mut Other {
        match peer {
            Peer::Engine => &mut self.other_engine,
            Peer::Witness => &mut self.witness,
        }
    }

    /// Judges the other engine's question, as the witness does, except that an engine whose record
    /// names itself says no while it serves, and only then.
    pub fn judge(&self, asked: &Question, now: Duration) -> Result<Option<Record>, No> {
        // Two programs started with one number must not take each other's questions for their own.
        if asked.engine == self.engine {
            return Err(No::OtherRun);
        }
        let bound = match self.mine() {
            Some(_) => self.serves(now),
            None => now < self.voter.bound_until,
        };
        self.voter.judge_bound(asked, bound)
    }

    /// A yes went to the other engine's `run` at `now`, with `written` on the disk.
    pub fn said_yes(&mut self, written: Option<Record>, run: u64, now: Duration) {
        self.voter.said_yes(written, run, now);
        self.stands_by = false;
        self.lease_until = Duration::ZERO;
    }

    /// The word that a run of the other engine has ended, as the witness takes it.
    pub fn ended(&mut self, word: &Ended, now: Duration) -> Result<(), No> {
        self.voter.ended(word, now)
    }

    /// The answer to the other engine's question of this `number`.
    pub fn answer(&self, no: Option<No>, number: u64) -> Answer {
        Answer {
            no,
            record: self.voter.record,
            number,
            whole: self.whole && self.voter.record.is_some(),
        }
    }

    /// A trial write on the seat's disk, begun at `began`, has returned.
    pub fn disk_took(&mut self, began: Duration) {
        self.tried = Some(began);
    }

    /// Whether the next question to `peer` would be for ALONE, for silence, had a trial write returned.
    pub fn wants_trial(&self, peer: Peer, now: Duration) -> bool {
        let mut next = *self;
        next.ask(peer, now).is_some() && next.wants_trial
    }

    /// The next question to `peer`, if one is due: there is at most one on its way to each.
    pub fn ask(&mut self, peer: Peer, now: Duration) -> Option<Question> {
        if self.given_up || self.other(peer).asked.is_some() {
            return None;
        }
        let (session, term, alone, enrol) = match self.voter.record {
            Some(held) if self.idle => (held.session.map(|byte| !byte), 1, false, false),
            None if self.idle => return None,
            Some(held) if self.gated => {
                if peer != Peer::Engine {
                    return None;
                }
                // Only for the answer's record. A holder asks its own term; one that stands by asks a
                // term no record is under, which is never a yes to take anything by.
                let holds = held.engine == self.engine && !self.stands_by;
                let term = if holds { held.term } else { 1 };
                (held.session, term, holds && held.alone, false)
            }
            None if peer == Peer::Witness => (self.begins?, 1, true, true),
            None => return None,
            Some(held) if held.engine == self.engine && self.stands_by => return None,
            Some(held) if held.engine == self.engine => {
                let (term, alone, enrol) = self.ask_as_holder(peer, held, now)?;
                (held.session, term, alone, enrol)
            }
            Some(held) => {
                let term = self.ask_as_standby(peer, held, now)?;
                (held.session, term, false, false)
            }
        };
        self.number = self.number.wrapping_add(1);
        let question = Question {
            session,
            number: self.number,
            engine: self.engine,
            run: self.run,
            term,
            alone,
            enrol,
        };
        self.other(peer).asked = Some(question);
        Some(question)
    }

    /// The term, ALONE and enrolment of the engine that the record names; none when the generation has
    /// no term above the other's.
    fn ask_as_holder(
        &mut self,
        peer: Peer,
        held: Record,
        now: Duration,
    ) -> Option<(u64, bool, bool)> {
        let serves = self.serves(now);
        let enrols_engine = serves && self.other_engine.record == Some(None);
        let third = match peer {
            Peer::Engine => self.witness,
            Peer::Witness => self.other_engine,
        };
        let quiet = now.saturating_sub(third.quiet_since) >= SILENT;
        // With the copy silent the other engine is, whatever its seat answers: then only the witness is asked
        // for ALONE, and with the witness silent as well nobody is.
        let silent = match peer {
            Peer::Witness => quiet || self.copy_silent,
            Peer::Engine => quiet && !self.copy_silent,
        };
        // Silence alone is not enough to ask for ALONE: a disk of one's own that takes nothing quiets the
        // copy too. A trial write begun since the silence did has to have returned, once for each question.
        let copy = (peer == Peer::Witness && self.copy_silent).then_some(self.copy_silent_since);
        let since = [quiet.then_some(third.quiet_since), copy];
        let since = since.into_iter().flatten().min();
        let asks_for_silence = silent && !held.alone && !enrols_engine;
        let proved = asks_for_silence && self.tried.is_some_and(|began| Some(began) >= since);
        if proved {
            self.tried = None;
        }
        self.wants_trial = asks_for_silence && !proved;
        let asked = *self.other(peer);
        let term = match asked.record_of(held.session) {
            Some(theirs) if theirs.engine != self.engine => held.term.max(next(theirs.term)?),
            // A yes that was lost may have left it with a higher term for this engine.
            Some(theirs) => held.term.max(theirs.term),
            None => held.term,
        };
        let enrol = serves && asked.record == Some(None);
        Some((term, held.alone || proved || enrols_engine, enrol))
    }

    /// The term the standby asks for, if it may ask `peer` now.
    fn ask_as_standby(&self, peer: Peer, held: Record, now: Duration) -> Option<u64> {
        // An ordered standby asks the engine that serves although its own yes to it still binds it.
        let ordered = self.ordered && peer == Peer::Engine;
        if !self.ready || held.alone || (now < self.voter.bound_until && !ordered) {
            return None;
        }
        let known = [self.other_engine, self.witness]
            .iter()
            .filter_map(|other| other.record_of(held.session))
            .fold(held.term, |high, r| high.max(r.term));
        next(known)
    }

    /// The question to `peer` will have no answer: its connection is gone.
    pub fn lost(&mut self, peer: Peer) {
        self.other(peer).asked = None;
    }

    /// Takes the answer of `peer` to the question sent at `sent_at`. `Some` is a yes that counts once
    /// that record is on the disk and `written` is called with it.
    pub fn answered(
        &mut self,
        peer: Peer,
        answer: &Answer,
        sent_at: Duration,
        now: Duration,
    ) -> Option<Record> {
        let other = self.other(peer);
        let asked = other.asked.filter(|q| q.number == answer.number)?;
        other.asked = None;
        other.answered = Some(now);
        other.quiet_since = now;
        other.record = Some(answer.record);
        if peer == Peer::Engine {
            self.other_is_whole = answer.whole;
        }
        if answer.no.is_some() {
            return None;
        }
        // As `Back` in the model. Without a record only the beginning was asked.
        let Some(held) = self.voter.record else {
            return Some(Record {
                session: asked.session,
                term: asked.term,
                engine: self.engine,
                alone: asked.alone,
            });
        };
        let mine = held.engine == self.engine;
        let holds = mine && asked.term >= held.term;
        let takes = !mine
            && asked.term > held.term
            && now < sent_at.saturating_add(SERVES)
            && (peer == Peer::Engine || (now >= self.voter.bound_until && !held.alone));
        (holds || takes).then_some(Record {
            session: asked.session,
            term: asked.term,
            engine: self.engine,
            alone: (holds && held.alone) || asked.alone,
        })
    }

    /// The record of a yes to the question sent at `sent_at` is on the disk.
    pub fn written(&mut self, record: Record, sent_at: Duration) {
        if self.mine().is_none() {
            // It has just taken over. A voter it did not ask while it stood by is not silent yet.
            self.other_engine.quiet_since = sent_at;
            self.witness.quiet_since = sent_at;
            self.ordered = false;
            self.stands_by = false;
        }
        self.voter.record = Some(record);
        self.lease_until = self.lease_until.max(sent_at.saturating_add(SERVES));
    }

    /// Whether the other engine answered lately, has this engine's name in its record and has the whole
    /// log.
    fn other_is_in_step(&self, held: Record, now: Duration) -> bool {
        // One that has not taken the record of an order is not in step, whomever its record names.
        self.other_engine.answered_within_silent(now)
            && self.other_is_whole
            && self
                .other_engine
                .record_of(held.session)
                .is_some_and(|theirs| {
                    theirs.engine == self.engine && generation(theirs.term) == generation(held.term)
                })
    }

    /// Whether both others answered lately and the other engine is in step, as the end of ALONE takes it.
    pub fn others_back(&self, now: Duration) -> bool {
        self.mine().is_some_and(|held| {
            self.witness.answered_within_silent(now) && self.other_is_in_step(held, now)
        })
    }

    /// Ends ALONE when both others answer again and the other engine is in step. `Some` is the record to
    /// write before the next question.
    pub fn end_alone(&mut self, now: Duration) -> Option<Record> {
        let held = self.mine()?;
        let on_its_way = |o: &Other| o.asked.is_some_and(|q| q.alone);
        let may = held.alone
            && now < self.lease_until
            && self.others_back(now)
            && !on_its_way(&self.other_engine)
            && !on_its_way(&self.witness);
        if !may {
            return None;
        }
        self.voter.record = Some(Record {
            alone: false,
            ..held
        });
        self.voter.record
    }

    /// Why an ordered switch cannot be made at `now`, none when it can. Not while this one is ALONE, or
    /// the other's record says so: it would not ask.
    pub fn hand_over_refused(&self, now: Duration) -> Option<&'static str> {
        let Some(held) = self.mine().filter(|_| self.serves(now)) else {
            return Some("this engine does not serve");
        };
        let other = self.other_engine.record_of(held.session);
        if held.alone {
            Some("this engine serves ALONE")
        } else if !self.other_engine.answered_within_silent(now) {
            Some("the other engine does not answer")
        } else if other.is_none_or(|theirs| theirs.alone) {
            Some("the other engine's record says ALONE or is of no session")
        } else if !self.other_is_in_step(held, now) {
            Some("the other engine is not in step")
        } else {
            None
        }
    }

    /// For the engine that serves and whose disk takes nothing: gives its right to serve up for as long as
    /// this program runs, when the standby could take the session (as for a hand over). Nothing is written,
    /// and from here its yes is what the standby takes the session by. An error is why it may not, and then
    /// nothing has changed.
    pub fn give_up(&mut self, now: Duration) -> Result<(), &'static str> {
        if let Some(why) = self.hand_over_refused(now) {
            return Err(why);
        }
        self.given_up = true;
        (self.lease_until, self.ready) = (Duration::ZERO, false);
        self.other_engine.asked = None;
        self.witness.asked = None;
        Ok(())
    }

    pub fn gave_up(&self) -> bool {
        self.given_up
    }

    /// An ordered switch: the next term, with the other engine's name. `Some` is the record to write,
    /// after which this engine serves no more and the other has its yes by asking.
    pub fn hand_over(&mut self, now: Duration) -> Option<Record> {
        if self.hand_over_refused(now).is_some() {
            return None;
        }
        let held = self.mine()?;
        self.voter.record = Some(Record {
            term: next(held.term)?,
            engine: if self.engine == 1 { 2 } else { 1 },
            ..held
        });
        // Bound as by a yes. Which run of the other it is, is not known here.
        self.voter.bound_until = now.saturating_add(crate::rule::BINDS);
        self.voter.bound_run = None;
        self.lease_until = Duration::ZERO;
        self.ready = false;
        self.other_engine.asked = None;
        self.witness.asked = None;
        self.voter.record
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const SESSION: [u8; 16] = [7; 16];

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn record(term: u64, engine: u8, alone: bool) -> Record {
        Record {
            session: SESSION,
            term,
            engine,
            alone,
        }
    }

    fn yes(asked: Question, whole: bool) -> Answer {
        Answer {
            no: None,
            record: Some(record(asked.term, asked.engine, asked.alone)),
            number: asked.number,
            whole,
        }
    }

    /// Asks `peer` at `at` and takes its yes at `now`, writing what the seat says.
    fn agreed(seat: &mut Seat, peer: Peer, at: Duration, now: Duration) -> Question {
        let asked = seat.ask(peer, at).unwrap();
        if let Some(write) = seat.answered(peer, &yes(asked, true), at, now) {
            seat.written(write, at);
        }
        asked
    }

    /// Engine 1, which the record of term 1 names.
    fn holder() -> Seat {
        Seat::new(1, 7, Some(record(1, 1, false)))
    }

    /// Engine 2, ready, with the same record.
    fn standby() -> Seat {
        let mut seat = Seat::new(2, 9, Some(record(1, 1, false)));
        seat.ready = true;
        seat
    }

    fn from_other(engine: u8, term: u64) -> Question {
        Question {
            session: SESSION,
            number: 1,
            engine,
            run: 5,
            term,
            alone: false,
            enrol: false,
        }
    }

    // REQ: OA-REG-144
    #[test]
    fn it_serves_for_one_and_a_half_seconds_from_the_asking() {
        let mut seat = holder();
        assert!(!seat.serves(ms(0)), "after a start it asks first");
        agreed(&mut seat, Peer::Witness, ms(100), ms(600));
        assert!(seat.serves(ms(1_599)));
        assert!(!seat.serves(ms(1_600)));
    }

    // REQ: OA-REG-144
    #[test]
    fn started_again_it_serves_only_by_a_new_yes_or_by_its_records_alone() {
        // The lease goes with the process. The witness gave the other the session meanwhile and has it
        // ALONE: it says no to all that is asked.
        let mut again = Seat::new(1, 8, Some(record(1, 1, false)));
        let witness = Witness::new(Some(record(2, 2, true)));
        for (at, no) in [(ms(0), No::OldTerm), (ms(2_000), No::Alone)] {
            let asked = again.ask(Peer::Witness, at).unwrap();
            let answer = Answer {
                no: witness.judge(&asked, at).err(),
                record: witness.record,
                number: asked.number,
                whole: false,
            };
            assert_eq!(answer.no, Some(no));
            assert_eq!(again.answered(Peer::Witness, &answer, at, at), None);
            assert!(!again.serves(at));
        }
        // ALONE on its own record, it serves before it has asked anyone.
        assert!(Seat::new(1, 8, Some(record(1, 1, true))).serves(ms(0)));
    }

    // REQ: OA-REG-144
    #[test]
    fn while_it_serves_it_says_no_and_a_yes_ends_its_lease() {
        let mut seat = holder();
        agreed(&mut seat, Peer::Witness, ms(200), ms(200));
        // The bound of the start is over at 1.6 s: from then only the lease says no.
        assert_eq!(seat.judge(&from_other(2, 2), ms(1_699)), Err(No::Bound));
        let written = seat.judge(&from_other(2, 2), ms(1_700)).unwrap();
        assert_eq!(written, Some(record(2, 2, false)));
        seat.said_yes(written, 5, ms(1_700));
        assert!(!seat.serves(ms(1_700)));

        // A lease that is out says yes although the bound of the start has not passed.
        assert!(holder().judge(&from_other(2, 2), ms(0)).is_ok());

        let mut seat = holder();
        agreed(&mut seat, Peer::Witness, ms(100), ms(100));
        seat.said_yes(None, 5, ms(200));
        assert!(!seat.serves(ms(200)), "a yes to the other ends the lease");
        assert_eq!(holder().judge(&from_other(1, 2), ms(0)), Err(No::OtherRun));
    }

    // REQ: OA-REG-144
    #[test]
    fn the_holder_asks_its_term_and_one_above_when_the_other_names_another() {
        let mut seat = holder();
        let first = seat.ask(Peer::Witness, ms(0)).unwrap();
        assert_eq!((first.term, first.alone, first.enrol), (1, false, false));
        assert_eq!(seat.ask(Peer::Witness, ms(10)), None, "one on its way");
        let no = Answer {
            no: Some(No::OldTerm),
            record: Some(record(4, 2, false)),
            number: first.number,
            whole: false,
        };
        assert_eq!(seat.answered(Peer::Witness, &no, ms(0), ms(10)), None);
        assert_eq!(seat.ask(Peer::Witness, ms(20)).unwrap().term, 5);
        assert_eq!(seat.ask(Peer::Engine, ms(20)).unwrap().term, 1);
        seat.lost(Peer::Engine);
        // One that holds a higher term for this engine itself is asked for that term.
        let asked = seat.ask(Peer::Engine, ms(30)).unwrap();
        let no = Answer {
            no: Some(No::OldTerm),
            record: Some(record(6, 1, false)),
            number: asked.number,
            whole: false,
        };
        seat.answered(Peer::Engine, &no, ms(30), ms(30));
        assert_eq!(seat.ask(Peer::Engine, ms(40)).unwrap().term, 6);
    }

    // REQ: OA-REG-157
    #[test]
    fn a_silent_copy_has_the_witness_asked_for_alone_and_with_the_witness_silent_nobody() {
        let mut seat = holder();
        agreed(&mut seat, Peer::Witness, ms(100), ms(100));
        seat.copy_silent = true;
        seat.copy_silent_since = ms(150);
        seat.disk_took(ms(160));
        assert!(seat.ask(Peer::Witness, ms(200)).unwrap().alone);
        seat.lost(Peer::Witness);
        // The witness has not answered for more than a second: the other engine's seat is not asked.
        assert!(!seat.ask(Peer::Engine, ms(1_200)).unwrap().alone);
        seat.lost(Peer::Engine);
        seat.copy_silent = false;
        seat.disk_took(ms(1_150));
        assert!(seat.ask(Peer::Engine, ms(1_200)).unwrap().alone);
    }

    // Derivation: the copy is silent from 150 ms. Without a trial write, or with one begun before that, the
    // question is an ordinary one; one begun after makes one question for ALONE, and the next needs another.
    // REQ: OA-REG-157
    #[test]
    fn alone_is_asked_for_silence_only_after_a_write_begun_since_the_silence_has_returned() {
        let mut seat = holder();
        agreed(&mut seat, Peer::Witness, ms(100), ms(100));
        seat.copy_silent = true;
        seat.copy_silent_since = ms(150);
        let asks = |seat: &mut Seat, at| {
            let alone = seat.ask(Peer::Witness, ms(at)).unwrap().alone;
            seat.lost(Peer::Witness);
            alone
        };
        assert!(seat.wants_trial(Peer::Witness, ms(200)));
        assert!(!asks(&mut seat, 200));
        seat.disk_took(ms(140));
        assert!(!asks(&mut seat, 300), "begun before the silence");
        seat.disk_took(ms(310));
        assert!(asks(&mut seat, 320));
        assert!(!asks(&mut seat, 330), "it was taken");
    }

    // REQ: OA-REG-144
    #[test]
    fn one_with_no_record_asks_nothing_unless_it_begins_and_then_the_witness_alone() {
        let mut seat = Seat::new(1, 7, None);
        assert_eq!(seat.ask(Peer::Witness, ms(0)), None);
        assert!(seat.begin(SESSION));
        assert_eq!(seat.ask(Peer::Engine, ms(0)), None);
        let asked = seat.ask(Peer::Witness, ms(0)).unwrap();
        assert_eq!((asked.session, asked.term), (SESSION, 1));
        assert!(asked.alone && asked.enrol);
        assert!(!seat.serves(ms(0)));
        seat.lost(Peer::Witness);
        let again = agreed(&mut seat, Peer::Witness, ms(1_000), ms(1_000));
        assert_eq!(again.session, SESSION);
        assert_eq!(seat.record(), Some(record(1, 1, true)));
        assert!(seat.serves(ms(100_000)));
        assert!(!seat.begin([8; 16]), "it has a record");
    }

    // REQ: OA-REG-144
    #[test]
    fn the_holder_asks_for_alone_when_the_other_voter_is_silent_and_enrols_only_while_it_serves() {
        let mut seat = holder();
        assert!(seat.ask(Peer::Engine, ms(0)).is_some());
        assert!(!agreed(&mut seat, Peer::Witness, ms(999), ms(999)).alone);
        seat.disk_took(ms(999));
        assert!(agreed(&mut seat, Peer::Witness, ms(1_000), ms(1_000)).alone);
        assert!(seat.record().unwrap().alone);
        assert!(seat.serves(ms(100_000)), "ALONE needs no lease");

        // A voter without a record. Engine: enrolled with ALONE, asked of both; witness: without.
        for blank in [Peer::Engine, Peer::Witness] {
            let mut seat = holder();
            let other = match blank {
                Peer::Engine => Peer::Witness,
                Peer::Witness => Peer::Engine,
            };
            let asked = seat.ask(blank, ms(0)).unwrap();
            let none = Answer {
                no: Some(No::NotEnrolled),
                record: None,
                number: asked.number,
                whole: false,
            };
            seat.answered(blank, &none, ms(0), ms(0));
            let asked = seat.ask(blank, ms(10)).unwrap();
            assert!(!asked.enrol, "it does not serve");
            seat.lost(blank);
            agreed(&mut seat, other, ms(20), ms(20));
            let enrol = seat.ask(blank, ms(30)).unwrap();
            assert!(enrol.enrol);
            assert_eq!(enrol.alone, blank == Peer::Engine);
            let again = seat.ask(other, ms(40)).unwrap();
            assert!(!again.enrol);
            assert_eq!(again.alone, blank == Peer::Engine);
        }
    }

    // REQ: OA-REG-144
    #[test]
    fn the_standby_asks_when_it_is_ready_and_unbound_and_when_ordered_the_engine_though_bound() {
        let bound = crate::rule::BINDS - ms(1);
        let free = crate::rule::BINDS;
        let mut seat = standby();
        assert_eq!(seat.ask(Peer::Witness, bound), None);
        assert_eq!(seat.ask(Peer::Engine, bound), None);
        seat.ordered = true;
        assert_eq!(seat.ask(Peer::Witness, bound), None, "only the engine");
        assert_eq!(seat.ask(Peer::Engine, bound).unwrap().term, 2);
        seat.lost(Peer::Engine);
        let asked = seat.ask(Peer::Witness, free).unwrap();
        assert_eq!((asked.term, asked.alone, asked.enrol), (2, false, false));

        let no = Answer {
            no: Some(No::Bound),
            record: Some(record(6, 1, false)),
            number: asked.number,
            whole: false,
        };
        seat.answered(Peer::Witness, &no, free, free);
        assert_eq!(seat.ask(Peer::Engine, free).unwrap().term, 7);

        let mut not_ready = standby();
        not_ready.ready = false;
        not_ready.ordered = true;
        assert_eq!(not_ready.ask(Peer::Engine, free), None);
        let mut barred = Seat::new(2, 9, Some(record(1, 1, true)));
        barred.ready = true;
        barred.ordered = true;
        assert_eq!(barred.ask(Peer::Engine, free), None);
        assert_eq!(barred.ask(Peer::Witness, free), None);
    }

    // REQ: OA-REG-144
    #[test]
    fn a_takeover_takes_a_yes_only_in_time_and_when_unbound_unless_the_holder_gave_it() {
        let free = crate::rule::BINDS;
        // Too late by the asking: nothing.
        let mut seat = standby();
        let asked = seat.ask(Peer::Witness, free).unwrap();
        let late = free + SERVES;
        assert_eq!(
            seat.answered(Peer::Witness, &yes(asked, false), free, late),
            None
        );
        // Bound again by a yes it gave meanwhile: the witness's yes is nothing.
        let mut seat = standby();
        let asked = seat.ask(Peer::Witness, free).unwrap();
        seat.said_yes(None, 7, free);
        assert_eq!(
            seat.answered(Peer::Witness, &yes(asked, false), free, free),
            None
        );
        // The yes of the engine that served counts although it is bound.
        let mut seat = standby();
        seat.ordered = true;
        agreed(&mut seat, Peer::Engine, ms(5_000), ms(5_000));
        assert_eq!(seat.record(), Some(record(2, 2, false)));
        assert!(seat.serves(ms(5_000)) && !seat.ordered);
        // A voter not asked while standing by is not silent at once.
        assert!(!seat.ask(Peer::Engine, ms(5_010)).unwrap().alone);
    }

    /// A holder that serves ALONE with a fresh yes, and both others answering.
    fn alone_and_heard(whole: bool, theirs: u8) -> Seat {
        let mut seat = Seat::new(1, 7, Some(record(1, 1, true)));
        agreed(&mut seat, Peer::Witness, ms(100), ms(100));
        let asked = seat.ask(Peer::Engine, ms(100)).unwrap();
        let mut answer = yes(asked, whole);
        answer.record = Some(record(1, theirs, true));
        if let Some(write) = seat.answered(Peer::Engine, &answer, ms(100), ms(100)) {
            seat.written(write, ms(100));
        }
        seat
    }

    // REQ: OA-REG-144
    #[test]
    fn alone_ends_only_with_a_lease_both_answering_and_the_other_in_step() {
        let ended = Some(record(1, 1, false));
        assert_eq!(alone_and_heard(true, 1).end_alone(ms(200)), ended);
        assert_eq!(alone_and_heard(false, 1).end_alone(ms(200)), None);
        assert_eq!(alone_and_heard(true, 2).end_alone(ms(200)), None);
        assert_eq!(
            alone_and_heard(true, 1).end_alone(ms(1_100)),
            None,
            "silent"
        );
        let mut seat = alone_and_heard(true, 1);
        assert!(seat.ask(Peer::Witness, ms(200)).unwrap().alone);
        assert_eq!(seat.end_alone(ms(200)), None, "ALONE is on its way");
        let mut seat = alone_and_heard(true, 1);
        seat.lease_until = ms(200);
        assert_eq!(seat.end_alone(ms(200)), None, "ALONE only, no lease");
    }

    // Derivation: engine 1 stands by on a record that still names it. Its own questions coming first: it asks
    // nobody, however long, until it has said yes to engine 2; then it asks as any standby. Engine 2's
    // question coming first: the same after it. One whose record named the other takes over and then asks as
    // the holder. A record that says ALONE is refused.
    // REQ: OA-REG-144
    #[test]
    fn a_standby_on_a_record_that_names_itself_asks_nobody_until_it_has_said_yes() {
        let named = || {
            let mut seat = Seat::new(1, 7, Some(record(1, 1, false)));
            assert_eq!(seat.stands_by(), Ok(()));
            seat.ready = true;
            seat
        };
        let free = ms(5_000) + crate::rule::BINDS;
        for asks_first in [true, false] {
            let mut seat = named();
            if asks_first {
                for at in [ms(0), ms(5_000)] {
                    assert_eq!(seat.ask(Peer::Engine, at), None);
                    assert_eq!(seat.ask(Peer::Witness, at), None);
                }
            }
            let written = seat.judge(&from_other(2, 2), ms(5_000)).unwrap();
            seat.said_yes(written, 5, ms(5_000));
            assert_eq!(seat.record(), Some(record(2, 2, false)));
            let asked = seat.ask(Peer::Witness, free).unwrap();
            assert_eq!((asked.term, asked.alone), (3, false));
        }

        let mut seat = standby();
        assert_eq!(seat.stands_by(), Ok(()));
        agreed(&mut seat, Peer::Witness, free, free);
        assert_eq!(seat.record(), Some(record(2, 2, false)));
        assert!(seat.ask(Peer::Engine, free).is_some(), "it holds it now");

        let mut alone = Seat::new(1, 8, Some(record(1, 1, true)));
        assert!(alone.serves(ms(0)) && alone.stands_by().is_err());
    }

    // REQ: OA-REG-157
    #[test]
    fn given_up_it_serves_and_asks_no_more_and_says_yes_to_the_standby() {
        let mut seat = holder();
        // The other answers and is not in step: it stays.
        let asked = seat.ask(Peer::Engine, ms(0)).unwrap();
        if let Some(write) = seat.answered(Peer::Engine, &yes(asked, false), ms(0), ms(10)) {
            seat.written(write, ms(0));
        }
        assert_eq!(seat.give_up(ms(20)), Err("the other engine is not in step"));
        assert!(seat.serves(ms(20)) && !seat.gave_up());
        let asked = agreed(&mut seat, Peer::Engine, ms(30), ms(40));
        let next = from_other(2, asked.term + 1);
        assert_eq!(seat.judge(&next, ms(50)), Err(No::Bound));
        assert_eq!(seat.give_up(ms(50)), Ok(()));
        assert!(!seat.serves(ms(50)) && seat.gave_up());
        assert!(seat.ask(Peer::Engine, ms(300)).is_none());
        assert!(seat.ask(Peer::Witness, ms(300)).is_none());
        assert_eq!(seat.judge(&next, ms(50)).map(|r| r.is_some()), Ok(true));
    }

    // REQ: OA-REG-144
    #[test]
    fn a_hand_over_names_the_other_only_when_it_is_in_step_and_neither_says_alone() {
        let in_step = |whole: bool| {
            let mut seat = holder();
            agreed(&mut seat, Peer::Witness, ms(100), ms(100));
            let asked = seat.ask(Peer::Engine, ms(100)).unwrap();
            let write = seat.answered(Peer::Engine, &yes(asked, whole), ms(100), ms(100));
            seat.written(write.unwrap(), ms(100));
            seat.ready = true;
            seat
        };
        assert_eq!(in_step(false).hand_over(ms(200)), None);
        assert_eq!(in_step(true).hand_over(ms(1_100)), None, "silent");
        let mut alone = in_step(true);
        alone.other_engine.record = Some(Some(record(1, 1, true)));
        assert_eq!(alone.hand_over(ms(200)), None);
        let mut mine_alone = alone_and_heard(true, 1);
        mine_alone.other_engine.record = Some(Some(record(1, 1, false)));
        assert_eq!(mine_alone.hand_over(ms(200)), None);

        for (seat, now, why) in [
            (in_step(false), 200, "the other engine is not in step"),
            (in_step(true), 1_100, "the other engine does not answer"),
            (alone_and_heard(true, 1), 200, "this engine serves ALONE"),
            (standby(), 200, "this engine does not serve"),
        ] {
            assert_eq!(seat.hand_over_refused(ms(now)), Some(why));
        }

        let mut seat = in_step(true);
        assert_eq!(seat.hand_over_refused(ms(200)), None);
        assert_eq!(seat.hand_over(ms(200)), Some(record(2, 2, false)));
        assert!(!seat.serves(ms(200)));
        assert_eq!(
            seat.ask(Peer::Witness, ms(300)),
            None,
            "bound and not ready"
        );
        assert!(seat.judge(&from_other(2, 2), ms(300)).is_ok());
    }

    fn no_with(asked: Question, record: Option<Record>) -> Answer {
        Answer {
            no: Some(No::OldTerm),
            record,
            number: asked.number,
            whole: true,
        }
    }

    /// Asks `peer` at `at` and takes the answer that has `theirs`, as the chair does.
    fn told(seat: &mut Seat, peer: Peer, at: Duration, theirs: Option<Record>) -> Option<Record> {
        let answer = no_with(seat.ask(peer, at).unwrap(), theirs);
        let heard = seat.heard(peer, &answer, at);
        assert_eq!(seat.answered(peer, &answer, at, at), None);
        heard
    }

    /// The first term of generation 5.
    const LATER: u64 = (5 << 24) + 1;

    // REQ: OA-REG-144
    #[test]
    fn it_gives_up_on_a_record_of_a_later_generation_and_not_on_a_higher_term() {
        let mut seat = Seat::new(1, 7, Some(record(1, 1, true)));
        // A higher term of its own generation that names the other: it goes on and asks above it.
        let higher = Some(record(4, 2, true));
        assert_eq!(told(&mut seat, Peer::Witness, ms(0), higher), None);
        assert!(seat.serves(ms(10)));
        assert_eq!(seat.ask(Peer::Witness, ms(20)).unwrap().term, 5);
        seat.lost(Peer::Witness);
        let ordered = record(LATER, 2, true);
        let heard = told(&mut seat, Peer::Witness, ms(30), Some(ordered));
        assert_eq!(heard, Some(ordered));
        assert!(!seat.serves(ms(30)));
        assert_eq!(seat.record(), Some(ordered));

        // One that stands by takes it too, and then is not one that takes over.
        let mut seat = standby();
        let ordered = record(LATER, 1, true);
        let heard = told(&mut seat, Peer::Engine, ms(2_000), Some(ordered));
        assert_eq!(heard, Some(ordered));
        assert_eq!(seat.ask(Peer::Witness, ms(2_100)), None);
    }

    // REQ: OA-REG-144
    #[test]
    fn a_standby_of_an_earlier_generation_ends_no_alone_and_gets_no_session() {
        let in_step = |seat: &mut Seat, theirs: Record| {
            agreed(seat, Peer::Witness, ms(100), ms(100));
            assert_eq!(told(seat, Peer::Engine, ms(100), Some(theirs)), None);
        };
        let mut alone = Seat::new(1, 7, Some(record(LATER, 1, true)));
        in_step(&mut alone, record(1, 1, false));
        assert_eq!(alone.end_alone(ms(200)), None);
        in_step(&mut alone, record(LATER, 1, false));
        assert_eq!(alone.end_alone(ms(200)), Some(record(LATER, 1, false)));

        let mut seat = Seat::new(1, 7, Some(record(LATER, 1, false)));
        in_step(&mut seat, record(1, 1, false));
        assert_eq!(
            seat.hand_over_refused(ms(200)),
            Some("the other engine is not in step")
        );
        in_step(&mut seat, record(LATER, 1, false));
        assert_eq!(seat.hand_over(ms(200)), Some(record(LATER + 1, 2, false)));
    }

    // REQ: OA-REG-144
    #[test]
    fn gated_it_serves_nothing_until_the_other_engine_has_answered_with_a_record() {
        let mut seat = Seat::new(1, 8, Some(record(3, 1, true)));
        seat.gate();
        assert!(seat.gated() && !seat.serves(ms(0)));
        assert_eq!(seat.ask(Peer::Witness, ms(0)), None, "not the witness");
        let asked = seat.ask(Peer::Engine, ms(0)).unwrap();
        assert_eq!((asked.term, asked.alone, asked.enrol), (3, true, false));
        seat.lost(Peer::Engine);
        // A wiped one, and one of another session, end nothing.
        let other_session = Record {
            session: [8; 16],
            ..record(9, 2, true)
        };
        for theirs in [None, Some(other_session)] {
            assert_eq!(told(&mut seat, Peer::Engine, ms(10), theirs), None);
            assert!(seat.gated() && !seat.serves(ms(10)));
        }
        let heard = told(&mut seat, Peer::Engine, ms(20), Some(record(2, 1, false)));
        assert_eq!(heard, Some(record(3, 1, true)));
        assert!(!seat.gated() && seat.serves(ms(20)));

        // A higher record there that names the other is taken, of this generation too.
        let mut seat = Seat::new(1, 8, Some(record(3, 1, true)));
        seat.gate();
        let higher = record(4, 2, false);
        let heard = told(&mut seat, Peer::Engine, ms(0), Some(higher));
        assert_eq!(heard, Some(higher));
        assert!(!seat.gated() && !seat.serves(ms(0)));

        // One that stands by asks a term that nothing can be taken by, whatever its record names.
        for engine in [1, 2] {
            let mut seat = Seat::new(2, 9, Some(record(3, engine, false)));
            seat.stands_by().unwrap();
            seat.gate();
            let asked = seat.ask(Peer::Engine, ms(0)).unwrap();
            assert_eq!((asked.term, asked.alone), (1, false), "{engine}");
        }
        let mut without = Seat::new(2, 9, None);
        without.gate();
        assert!(
            !without.gated(),
            "with no record there is nothing to wait with"
        );
    }

    // REQ: OA-REG-144
    #[test]
    fn two_that_are_both_gated_each_end_the_others_wait_and_the_one_of_the_record_serves() {
        let mut one = holder();
        let mut two = Seat::new(2, 9, Some(record(1, 1, false)));
        one.gate();
        two.gate();
        let at = ms(2_000);
        let from_one = one.ask(Peer::Engine, at).unwrap();
        let from_two = two.ask(Peer::Engine, at).unwrap();
        let exchange = |asker: &mut Seat, voter: &mut Seat, asked: Question| {
            let judged = voter.judge(&asked, at);
            if let Ok(written) = judged {
                voter.said_yes(written, asked.run, at);
            }
            let answer = voter.answer(judged.err(), asked.number);
            assert!(asker.heard(Peer::Engine, &answer, at).is_some());
            if let Some(write) = asker.answered(Peer::Engine, &answer, at, at) {
                asker.written(write, at);
            }
        };
        exchange(&mut one, &mut two, from_one);
        exchange(&mut two, &mut one, from_two);
        assert!(!one.gated() && !two.gated());
        assert!(one.serves(at) && !two.serves(at));
    }

    // REQ: OA-REG-144
    #[test]
    fn an_order_past_the_rule_is_a_later_generation_and_is_refused_as_it_says() {
        let behind = Err("the clock of this machine is behind its log: set it first");
        let mut two = Seat::new(2, 9, Some(record(3, 1, false)));
        two.gate();
        assert_eq!(two.order_past(ms(0), 999, 1_000), behind);
        let first = two.order_past(ms(0), 1_000, 1_000).unwrap();
        assert_eq!(first, record((2_001 << 24) + 1, 2, true));
        assert!(!two.gated() && two.serves(ms(0)));
        assert_eq!(two.order_past(ms(0), 1_001, 0), Err("this engine serves"));
        // Engine 1 heard nothing of it: its order, given later, is above it all the same.
        let mut one = holder();
        one.gate();
        let second = one.order_past(ms(0), 1_002, 0).unwrap();
        assert_eq!(second, record((2_004 << 24) + 1, 1, true));
        assert!(second.term > first.term);
        // In the second of the first order, what was heard is above the clock's own.
        let mut same = Seat::new(1, 7, Some(record(1, 1, false)));
        assert_eq!(
            told(
                &mut same,
                Peer::Witness,
                ms(0),
                Some(record(first.term, 1, false))
            ),
            None
        );
        let next = same.order_past(ms(0), 1_000, 0).unwrap();
        assert_eq!(next.term, (2_002 << 24) + 1);
        // Behind the order of its own record.
        let mut late = Seat::new(2, 9, Some(first));
        late.gate();
        assert_eq!(late.order_past(ms(0), 999, 0), behind);

        let mut answered = standby();
        // A standby asks once its yes of the start no longer binds it.
        told(
            &mut answered,
            Peer::Engine,
            ms(2_000),
            Some(record(1, 1, false)),
        );
        let end = ms(2_000) + PAST_AFTER;
        assert_eq!(
            answered.order_past(end - ms(1), 1_000, 0),
            Err("the other engine answers: turn machine 1 off, or order the switch there")
        );
        assert!(answered.order_past(end, 1_000, 0).is_ok());
        assert_eq!(
            Seat::new(2, 9, None).order_past(ms(0), 1_000, 0),
            Err("this seat has no record")
        );
    }

    // Derivation: a seat with no engine asks both others under no session of theirs, so the witness says no
    // and no voter binds itself, while it hears their records. It takes the record of an order from such an
    // answer. A holder's seat that only holds never serves by an answer.
    // REQ: OA-REG-143, OA-REG-144
    #[test]
    fn a_seat_with_no_engine_asks_nothing_that_is_a_yes_and_hears_the_records() {
        let mut idle = Seat::new(1, 7, Some(record(1, 1, false)));
        idle.holds_only();
        let witness = Witness::new(Some(record(1, 1, false)));
        for (at, peer) in [(ms(2_000), Peer::Witness), (ms(2_100), Peer::Engine)] {
            let asked = idle.ask(peer, at).unwrap();
            assert_eq!(witness.judge(&asked, at), Err(No::OtherSession));
            let order = record(ordered_term(2, 1_000, 0).unwrap(), 2, true);
            let answer = Answer {
                no: Some(No::OtherSession),
                record: Some(order),
                number: asked.number,
                whole: false,
            };
            let taken = idle.heard(peer, &answer, at);
            assert_eq!(taken, (peer == Peer::Witness).then_some(order));
            assert_eq!(idle.answered(peer, &answer, at, at), None);
            let heard = match peer {
                Peer::Witness => idle.witness_heard(at + ms(40)).map(|(ago, _)| ago),
                Peer::Engine => idle.other_heard(at + ms(40)),
            };
            assert_eq!(heard, Some(ms(40)));
        }
        let mut new = Seat::new(2, 7, None);
        new.holds_only();
        assert_eq!(new.ask(Peer::Witness, ms(0)), None);
        assert_eq!(
            new.past_refused(ms(0), 9, 9),
            Some("this seat has no record")
        );
        assert_eq!(
            standby().past_refused(ms(0), 8, 9),
            Some("the clock of this machine is behind its log: set it first")
        );
        // A standby that asks nothing is refused while the other engine asks it, and not for its own number.
        let mut stands = standby();
        stands.was_asked(2, ms(0));
        assert_eq!(stands.past_refused(ms(100), 9, 9), None);
        stands.was_asked(1, ms(100));
        let answers =
            Some("the other engine answers: turn machine 1 off, or order the switch there");
        assert_eq!(stands.past_refused(ms(5_099), 9, 9), answers);
        assert_eq!(stands.past_refused(ms(5_100), 9, 9), None);
    }

    // Derivation: the standby of engine 1. With the witness's answer young and nobody ALONE it is held back
    // by nothing. Without that answer, not ready, gated, or with engine 1 ALONE in its own record or the
    // witness's, it says which. Engine 1 itself is held back by none of them.
    // REQ: OA-REG-144
    #[test]
    fn a_standby_says_why_it_does_not_take_the_session_by_itself() {
        let mut seat = standby();
        let why = |seat: &Seat, at| seat.held_back(ms(at)).unwrap_or("nothing");
        assert!(why(&seat, 100).starts_with("nothing says"));
        // A standby asks once its yes of the start no longer binds it.
        // Its no, engine 1 still bound: a yes would be a takeover.
        let bound = Some(record(1, 1, false));
        told(&mut seat, Peer::Witness, ms(2_000), bound);
        assert_eq!(seat.held_back(ms(2_100)), None);
        assert!(why(&seat, 4_000).starts_with("nothing says"));
        seat.ready = false;
        assert!(why(&seat, 2_100).contains("not in step"));
        let alone = Seat::new(2, 9, Some(record(1, 1, true)));
        assert!(why(&alone, 0).starts_with("it serves ALONE"));
        let mut told = standby();
        let asked = told.ask(Peer::Witness, ms(2_000)).unwrap();
        let no = Answer {
            no: Some(No::Alone),
            record: Some(record(2, 1, true)),
            number: asked.number,
            whole: false,
        };
        told.answered(Peer::Witness, &no, ms(2_000), ms(2_000));
        assert!(why(&told, 2_010).starts_with("it serves ALONE"));
        let mut gated = standby();
        gated.gate();
        assert!(why(&gated, 0).contains("started again"));
        assert_eq!(holder().held_back(ms(0)), None);
    }
}

//! The rule of an engine of a session served from two machines (row w5-04). An engine asks the other
//! engine and the witness, and says yes or no to the other engine. Like `rule` it reads no clock and no
//! file: times are since the program's start, and the record a method returns is put on the disk by
//! whoever calls it, before anything else is asked of the seat. `docs/tla/ServingLease.tla` is the model.

use crate::rule::{Ended, No, Question, Record, Witness};
use crate::wire::Answer;
use std::time::Duration;

/// How long an engine serves by one yes, counted from when it asked.
pub const SERVES: Duration = Duration::from_millis(1_500);
/// A voter that has not answered for this long is silent: the engine that serves asks to be ALONE.
pub const SILENT: Duration = Duration::from_secs(1);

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
    /// The other engine's last answer said that it has the whole log.
    other_is_whole: bool,
    number: u64,
    /// The number of the session this engine was started to begin.
    begins: Option<[u8; 16]>,
    /// It was opened to stand by, and has neither said yes to the other engine nor taken the session: a
    /// record that names it is not one it holds anything by.
    stands_by: bool,
    other_engine: Other,
    witness: Other,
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
            other_is_whole: false,
            number: 0,
            begins: None,
            stands_by: false,
            other_engine: Other::default(),
            witness: Other::default(),
        }
    }

    pub fn record(&self) -> Option<Record> {
        self.voter.record
    }

    /// Whether it may serve the displays at `now`.
    pub fn serves(&self, now: Duration) -> bool {
        self.mine()
            .is_some_and(|held| held.alone || now < self.lease_until)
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

    /// The next question to `peer`, if one is due: there is at most one on its way to each.
    pub fn ask(&mut self, peer: Peer, now: Duration) -> Option<Question> {
        if self.other(peer).asked.is_some() {
            return None;
        }
        let (session, term, alone, enrol) = match self.voter.record {
            None if peer == Peer::Witness => (self.begins?, 1, true, true),
            None => return None,
            Some(held) if held.engine == self.engine && self.stands_by => return None,
            Some(held) if held.engine == self.engine => {
                let (term, alone, enrol) = self.ask_as_holder(peer, held, now);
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

    /// The term, ALONE and enrolment of the engine that the record names.
    fn ask_as_holder(&mut self, peer: Peer, held: Record, now: Duration) -> (u64, bool, bool) {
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
        let asked = *self.other(peer);
        let term = match asked.record_of(held.session) {
            Some(theirs) if theirs.engine != self.engine => {
                held.term.max(theirs.term.saturating_add(1))
            }
            // A yes that was lost may have left it with a higher term for this engine.
            Some(theirs) => held.term.max(theirs.term),
            None => held.term,
        };
        let enrol = serves && asked.record == Some(None);
        (term, held.alone || silent || enrols_engine, enrol)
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
        Some(known.saturating_add(1))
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
        self.other_engine.answered_within_silent(now)
            && self.other_is_whole
            && self
                .other_engine
                .record_of(held.session)
                .is_some_and(|theirs| theirs.engine == self.engine)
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

    /// An ordered switch: the next term, with the other engine's name. `Some` is the record to write,
    /// after which this engine serves no more and the other has its yes by asking.
    pub fn hand_over(&mut self, now: Duration) -> Option<Record> {
        if self.hand_over_refused(now).is_some() {
            return None;
        }
        let held = self.mine()?;
        self.voter.record = Some(Record {
            term: held.term.checked_add(1)?,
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
        assert!(seat.ask(Peer::Witness, ms(200)).unwrap().alone);
        seat.lost(Peer::Witness);
        // The witness has not answered for more than a second: the other engine's seat is not asked.
        assert!(!seat.ask(Peer::Engine, ms(1_200)).unwrap().alone);
        seat.lost(Peer::Engine);
        seat.copy_silent = false;
        assert!(seat.ask(Peer::Engine, ms(1_200)).unwrap().alone);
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
}

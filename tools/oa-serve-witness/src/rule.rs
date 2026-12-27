//! The rule of the witness. It reads no clock and no file: times are since the program's start, and
//! what is on the disk is handed in. `docs/tla/ServingLease.tla` is the model of it.

use std::time::Duration;

/// How long a yes binds the witness: until then it says yes to nobody else.
pub const BINDS: Duration = Duration::from_millis(1_600);

/// The bits of a term that count within its generation. Those above are the generation: 0 from the
/// beginning of a session, and a later one for each order past the rule.
const WITHIN: u32 = 24;
/// The most a term within its generation is.
const LAST_WITHIN: u64 = (1 << WITHIN) - 1;

/// The generation of `term`.
pub fn generation(term: u64) -> u64 {
    term >> WITHIN
}

/// The term after `term` in its generation; none when the generation has no more.
pub fn next(term: u64) -> Option<u64> {
    (term & LAST_WITHIN < LAST_WITHIN).then_some(term + 1)
}

/// The first term of an order given at `wall` seconds since 1970 at `engine`, above the generation
/// `highest`. The generation is twice the time, plus 0 for engine 1 and 1 for engine 2, so that two
/// engines never write the same one and the later order has the later one; where that is not above
/// `highest`, the next above it of the engine's own parity. None when a term has no room for it.
pub fn ordered_term(engine: u8, wall: u64, highest: u64) -> Option<u64> {
    let own = u64::from(engine == 2);
    let mut of = wall.checked_mul(2)?.checked_add(own)?;
    if of <= highest {
        of = highest.checked_add(1)?;
        of = of.checked_add((of % 2) ^ own)?;
    }
    (of < 1 << (u64::BITS - WITHIN)).then_some(of << WITHIN | 1)
}

/// When the order was given that began the generation of `term`, in seconds since 1970; none before
/// any order.
pub fn order_time(term: u64) -> Option<u64> {
    Some(generation(term)).filter(|of| *of > 0).map(|of| of / 2)
}

/// The engine an order past the rule went past, and when it was given, for the first term of that order:
/// none for a term of before any order, or of a switch since.
pub fn order_of(term: u64) -> Option<(u8, u64)> {
    let at = order_time(term).filter(|_| term & LAST_WITHIN == 1)?;
    let past = if generation(term) % 2 == 0 { 2 } else { 1 };
    Some((past, at))
}

/// `term` as a person is shown it: the term within its generation, and the time of the order where
/// there was one.
pub fn shown(term: u64) -> String {
    let within = term & LAST_WITHIN;
    match order_time(term) {
        None => within.to_string(),
        Some(at) => format!("{within} after the order of {}", utc(at)),
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for the seconds since 1970 (the civil calendar by 400-year eras of March
/// years).
pub fn utc(secs: u64) -> String {
    let (days, of_day) = (secs / 86_400, secs % 86_400);
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let (hour, minute, second) = (of_day / 3_600, of_day / 60 % 60, of_day % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// What the witness holds on its disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub session: [u8; 16],
    pub term: u64,
    /// 1 or 2: the engine that serves in this term.
    pub engine: u8,
    /// That engine may serve without asking.
    pub alone: bool,
}

/// What an engine asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Question {
    pub session: [u8; 16],
    pub number: u64,
    pub engine: u8,
    /// Another number at each start of the engine, never 0.
    pub run: u64,
    pub term: u64,
    pub alone: bool,
    pub enrol: bool,
}

/// The word of the supervisor on an engine's machine that this run of it has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    pub session: [u8; 16],
    pub number: u64,
    pub engine: u8,
    pub run: u64,
}

/// What a voter says first on each connection it accepts. Each question and word on it carries it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    /// Another number at each start of the voter's program.
    pub start: u64,
    /// Of the connection. It only goes up while that program runs.
    pub count: u64,
}

/// For each engine, the connection of the newest of its questions that was judged. A question that was
/// given up came on an older connection than the ones after it, so once one of those is judged it never
/// is. Held in memory: after a start `Ticket::start` refuses all that came before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Newest {
    counts: [u64; 2],
}

impl Newest {
    /// Whether a question of `engine` that carries `carried`, on the connection that was given `given`,
    /// may be judged; if it may, it counts as judged.
    pub fn takes(&mut self, engine: u8, carried: Ticket, given: Ticket) -> bool {
        let [first, second] = &mut self.counts;
        let newest = if engine == 1 { first } else { second };
        if carried != given || given.count < *newest {
            return false;
        }
        *newest = given.count;
        true
    }
}

/// Why the answer is no.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    NotEnrolled = 1,
    OtherSession = 2,
    OldTerm = 3,
    Bound = 4,
    Alone = 5,
    Disk = 6,
    OtherRun = 7,
}

/// What the witness holds while it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Witness {
    pub record: Option<Record>,
    pub bound_until: Duration,
    /// The run the last yes went to.
    pub bound_run: Option<u64>,
}

impl Witness {
    /// The witness at its start. It no longer knows whom it said yes to, so the other engine waits.
    pub fn new(record: Option<Record>) -> Self {
        Self {
            record,
            bound_until: BINDS,
            bound_run: None,
        }
    }

    /// Judges a question at `now`. `Ok(Some(record))` is a yes once that record is on the disk, and
    /// `Ok(None)` a yes at once.
    pub fn judge(&self, asked: &Question, now: Duration) -> Result<Option<Record>, No> {
        self.judge_bound(asked, now < self.bound_until)
    }

    /// The table, with whether the last yes still binds. An engine says that in its own way (`seat`).
    pub(crate) fn judge_bound(&self, asked: &Question, bound: bool) -> Result<Option<Record>, No> {
        let written = Record {
            session: asked.session,
            term: asked.term,
            engine: asked.engine,
            alone: asked.alone,
        };
        let Some(held) = self.record else {
            return match asked.enrol {
                true => Ok(Some(written)),
                false => Err(No::NotEnrolled),
            };
        };
        if asked.session != held.session {
            return Err(No::OtherSession);
        }
        if asked.engine == held.engine {
            if asked.term < held.term {
                return Err(No::OldTerm);
            }
            return Ok((written != held).then_some(written));
        }
        if asked.term <= held.term {
            Err(No::OldTerm)
        } else if generation(asked.term) > generation(held.term) {
            // An order gave the other the session: it stands whatever is held for this one.
            Ok(Some(written))
        } else if held.alone {
            Err(No::Alone)
        } else if bound {
            Err(No::Bound)
        } else {
            Ok(Some(written))
        }
    }

    /// A yes went to `run` at `now`, with `written` on the disk. A no is never given to this.
    pub fn said_yes(&mut self, written: Option<Record>, run: u64, now: Duration) {
        self.record = written.or(self.record);
        self.bound_until = now.saturating_add(BINDS);
        self.bound_run = Some(run);
    }

    /// Frees the witness from its yes to the run that has ended, and from no other: a word that comes
    /// late, after the engine was started again and had a new yes, frees nobody. The record stays.
    pub fn ended(&mut self, word: &Ended, now: Duration) -> Result<(), No> {
        let held = self.record.ok_or(No::NotEnrolled)?;
        if word.session != held.session {
            return Err(No::OtherSession);
        }
        if word.engine != held.engine || Some(word.run) != self.bound_run {
            return Err(No::OtherRun);
        }
        self.bound_until = now;
        self.bound_run = None;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const SESSION: [u8; 16] = [7; 16];

    fn record(term: u64, engine: u8, alone: bool) -> Record {
        Record {
            session: SESSION,
            term,
            engine,
            alone,
        }
    }

    fn question(engine: u8, run: u64, term: u64) -> Question {
        Question {
            session: SESSION,
            number: 1,
            engine,
            run,
            term,
            alone: false,
            enrol: false,
        }
    }

    fn ended(engine: u8, run: u64) -> Ended {
        Ended {
            session: SESSION,
            number: 1,
            engine,
            run,
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Asks as the program does: judges, and on a yes says so.
    fn ask(witness: &mut Witness, asked: Question, now: Duration) -> Result<Option<Record>, No> {
        let written = witness.judge(&asked, now)?;
        witness.said_yes(written, asked.run, now);
        Ok(written)
    }

    /// A witness that had a yes to run 7 of engine 1 in term 1 at 2 s.
    fn bound() -> Witness {
        let mut witness = Witness::new(Some(record(1, 1, false)));
        assert_eq!(ask(&mut witness, question(1, 7, 1), ms(2_000)), Ok(None));
        witness
    }

    // REQ: OA-REG-143
    #[test]
    fn every_line_of_the_table_answers_and_writes_as_it_says() {
        // Derivation: the table of the requirement, a line or two for each of its rows. The record
        // held, where there is one, is of term 5 and engine 1, and the witness is past its yes unless
        // the row says it is bound.
        let free = ms(10_000);
        let held = Some(record(5, 1, false));
        let alone = Some(record(5, 1, true));
        let enrol = Question {
            enrol: true,
            alone: true,
            ..question(1, 7, 3)
        };
        let other_session = Question {
            session: [8; 16],
            enrol: true,
            ..question(1, 7, 9)
        };
        let want_alone = Question {
            alone: true,
            ..question(1, 7, 5)
        };
        let rows = [
            (None, enrol, free, Ok(Some(record(3, 1, true)))),
            (None, question(1, 7, 3), free, Err(No::NotEnrolled)),
            (held, other_session, free, Err(No::OtherSession)),
            (held, question(1, 7, 4), free, Err(No::OldTerm)),
            (held, question(1, 7, 5), free, Ok(None)),
            (held, want_alone, free, Ok(Some(record(5, 1, true)))),
            (
                alone,
                question(1, 7, 5),
                free,
                Ok(Some(record(5, 1, false))),
            ),
            (held, question(1, 7, 6), free, Ok(Some(record(6, 1, false)))),
            (held, question(2, 9, 4), free, Err(No::OldTerm)),
            (held, question(2, 9, 5), free, Err(No::OldTerm)),
            (alone, question(2, 9, 6), free, Err(No::Alone)),
            (alone, question(2, 9, 6), ms(0), Err(No::Alone)),
            (held, question(2, 9, 6), ms(0), Err(No::Bound)),
            (held, question(2, 9, 6), free, Ok(Some(record(6, 2, false)))),
        ];
        for (row, (holds, asked, now, expected)) in rows.into_iter().enumerate() {
            assert_eq!(Witness::new(holds).judge(&asked, now), expected, "{row}");
        }
    }

    // REQ: OA-REG-144
    #[test]
    fn a_later_generation_is_taken_whatever_is_held_and_no_other_term_is() {
        // Derivation: a term of generation g is g times 2^24 and the term within it. Held: engine 1
        // in term 3 of generation 2.
        let of = |generation: u64, within: u64| (generation << 24) + within;
        let free = ms(10_000);
        let held = Some(record(of(2, 3), 1, false));
        let alone = Some(record(of(2, 3), 1, true));
        let later = question(2, 9, of(3, 1));
        let taken = Ok(Some(record(of(3, 1), 2, false)));
        let other_session = Question {
            session: [8; 16],
            ..later
        };
        let rows = [
            (alone, later, free, taken),
            (alone, later, ms(0), taken),
            (held, later, ms(0), taken),
            (alone, question(2, 9, of(2, 9)), free, Err(No::Alone)),
            (held, question(2, 9, of(2, 9)), ms(0), Err(No::Bound)),
            (held, question(2, 9, of(1, 9)), free, Err(No::OldTerm)),
            (held, other_session, free, Err(No::OtherSession)),
            (held, question(1, 7, of(1, 9)), free, Err(No::OldTerm)),
        ];
        for (row, (holds, asked, now, expected)) in rows.into_iter().enumerate() {
            assert_eq!(Witness::new(holds).judge(&asked, now), expected, "{row}");
        }
    }

    // REQ: OA-REG-144
    #[test]
    fn an_orders_term_goes_by_the_clock_and_above_all_that_was_heard() {
        // Derivation: twice the seconds, plus one for engine 2, in the bits above the low 24.
        assert_eq!(ordered_term(1, 1_000, 0), Some((2_000 << 24) + 1));
        assert_eq!(ordered_term(2, 1_000, 0), Some((2_001 << 24) + 1));
        // Heard at or above that: the next above it of the engine's own parity.
        assert_eq!(ordered_term(1, 1_000, 2_000), Some((2_002 << 24) + 1));
        assert_eq!(ordered_term(1, 1_000, 2_001), Some((2_002 << 24) + 1));
        assert_eq!(ordered_term(2, 1_000, 2_001), Some((2_003 << 24) + 1));
        assert_eq!(ordered_term(2, 1_000, 2_002), Some((2_003 << 24) + 1));
        assert_eq!(ordered_term(1, 1_000, 1_999), Some((2_000 << 24) + 1));
        assert_eq!(ordered_term(1, 1 << 39, 0), None);
        assert_eq!(ordered_term(2, 0, (1 << 40) - 1), None);
        // The low half full is a refusal, not a carry into the next generation.
        assert_eq!(next((5 << 24) + 1), Some((5 << 24) + 2));
        assert_eq!(next((5 << 24) + 0x00ff_ffff), None);
    }

    // REQ: OA-REG-144
    #[test]
    fn a_person_is_shown_the_term_within_the_generation_and_when_the_order_was() {
        assert_eq!(shown(3), "3");
        // 1,000,000,000 seconds after 1970 is 2001-09-09 01:46:40 UTC, a known instant.
        let term = ordered_term(2, 1_000_000_000, 0).unwrap();
        assert_eq!(order_time(term), Some(1_000_000_000));
        assert_eq!(shown(term), "1 after the order of 2001-09-09T01:46:40Z");
        // A leap day, and the last second of a year.
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_798_761_599), "2026-12-31T23:59:59Z");
    }

    // REQ: OA-REG-143
    #[test]
    fn the_other_engine_has_its_yes_when_the_last_yes_has_run_out_and_not_before() {
        let mut witness = bound();
        assert_eq!(ask(&mut witness, question(1, 7, 1), ms(3_000)), Ok(None));
        let end = ms(3_000) + BINDS;
        let before = end - Duration::from_nanos(1);
        assert_eq!(witness.judge(&question(2, 9, 2), before), Err(No::Bound));
        assert_eq!(
            witness.judge(&question(2, 9, 2), end),
            Ok(Some(record(2, 2, false)))
        );
        assert_eq!(BINDS, ms(1_600));
    }

    // REQ: OA-REG-143
    #[test]
    fn after_a_start_only_the_engine_of_the_record_has_a_yes() {
        let witness = Witness::new(Some(record(1, 1, false)));
        let before = BINDS - Duration::from_nanos(1);
        assert_eq!(witness.judge(&question(2, 9, 2), before), Err(No::Bound));
        assert_eq!(witness.judge(&question(1, 7, 1), ms(0)), Ok(None));
        assert!(witness.judge(&question(2, 9, 2), BINDS).is_ok());
    }

    // REQ: OA-REG-143
    #[test]
    fn alone_holds_until_the_engine_of_the_record_ends_it() {
        let mut witness = bound();
        let alone = Question {
            alone: true,
            ..question(1, 7, 1)
        };
        assert!(ask(&mut witness, alone, ms(3_000)).is_ok());
        let much_later = Duration::from_secs(1_000_000);
        assert_eq!(
            witness.judge(&question(2, 9, 2), much_later),
            Err(No::Alone)
        );
        assert!(ask(&mut witness, question(1, 7, 1), much_later).is_ok());
        assert!(witness
            .judge(&question(2, 9, 2), much_later + BINDS)
            .is_ok());
    }

    // REQ: OA-REG-143
    #[test]
    fn a_question_of_an_older_connection_or_another_ticket_is_not_judged() {
        let ticket = |count| Ticket { start: 3, count };
        let mut newest = Newest::default();
        assert!(newest.takes(1, ticket(5), ticket(5)));
        assert!(newest.takes(1, ticket(5), ticket(5)), "the same connection");
        assert!(newest.takes(2, ticket(2), ticket(2)), "each engine its own");
        assert!(!newest.takes(1, ticket(4), ticket(4)), "older");
        assert!(
            !newest.takes(1, ticket(5), ticket(6)),
            "of another connection"
        );
        let earlier = Ticket { start: 2, count: 6 };
        assert!(!newest.takes(1, earlier, ticket(6)), "of an earlier start");
        assert!(newest.takes(1, ticket(6), ticket(6)));
    }

    // REQ: OA-REG-143
    #[test]
    fn a_no_does_not_move_the_time() {
        let mut witness = bound();
        let held = witness;
        assert_eq!(
            ask(&mut witness, question(2, 9, 2), ms(3_000)),
            Err(No::Bound)
        );
        assert_eq!(witness, held);
        assert!(ask(&mut witness, question(2, 9, 2), ms(2_000) + BINDS).is_ok());
    }

    // REQ: OA-REG-143
    #[test]
    fn the_word_that_the_run_of_the_last_yes_has_ended_frees_at_once() {
        let mut witness = bound();
        assert_eq!(witness.ended(&ended(1, 7), ms(2_100)), Ok(()));
        assert!(ask(&mut witness, question(2, 9, 2), ms(2_100)).is_ok());
    }

    // REQ: OA-REG-143
    #[test]
    fn the_word_of_another_run_frees_nobody_and_ends_no_alone() {
        let mut witness = bound();
        assert!(ask(&mut witness, question(1, 8, 1), ms(2_100)).is_ok());
        let held = witness;
        assert_eq!(
            witness.ended(&ended(1, 7), ms(2_200)),
            Err(No::OtherRun),
            "an earlier run"
        );
        assert_eq!(
            witness.ended(&ended(2, 8), ms(2_200)),
            Err(No::OtherRun),
            "the other engine"
        );
        let other_session = Ended {
            session: [8; 16],
            ..ended(1, 8)
        };
        assert_eq!(
            witness.ended(&other_session, ms(2_200)),
            Err(No::OtherSession)
        );
        assert_eq!(witness, held);
        assert_eq!(witness.judge(&question(2, 9, 2), ms(2_200)), Err(No::Bound));

        let mut started = Witness::new(Some(record(1, 1, false)));
        assert_eq!(started.ended(&ended(1, 7), ms(10)), Err(No::OtherRun));
        assert_eq!(started.judge(&question(2, 9, 2), ms(10)), Err(No::Bound));
        assert_eq!(
            Witness::new(None).ended(&ended(1, 7), ms(10)),
            Err(No::NotEnrolled)
        );

        let alone = Question {
            alone: true,
            ..question(1, 8, 1)
        };
        assert!(ask(&mut witness, alone, ms(2_300)).is_ok());
        assert_eq!(witness.ended(&ended(1, 8), ms(2_400)), Ok(()));
        assert_eq!(witness.judge(&question(2, 9, 2), ms(2_400)), Err(No::Alone));
    }

    // Derivation: only the first term of an order names what it went past: engine 1's order went past
    // engine 2 and the reverse. A switch since has the next term, and before any order there is none.
    // REQ: OA-REG-144
    #[test]
    fn the_first_term_of_an_order_says_which_engine_it_went_past_and_when() {
        for (engine, past) in [(1, 2), (2, 1)] {
            let term = ordered_term(engine, 1_000, 0).unwrap();
            assert_eq!(order_of(term), Some((past, 1_000)));
            assert_eq!(order_of(term + 1), None);
        }
        assert_eq!(order_of(1), None);
    }
}

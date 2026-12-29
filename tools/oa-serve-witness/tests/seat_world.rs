//! Two engines and a witness in one thread, with made time, by a seed: messages late or lost, links cut,
//! engines ended and started, switches ordered. A question that was given up stays on its way and may
//! still be read. After everything that happens, never two that serve; with the ticket rule off, some
//! seed has two. A fixed list of seeds, the same on every run.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_serve_witness::rule::{Newest, Question, Record, Ticket, Witness};
use oa_serve_witness::seat::{Peer, Seat};
use oa_serve_witness::wire::Answer;
use std::io::Write;
use std::time::Duration;

const SEEDS: u64 = 2_000;
/// The most that are tried to find two that serve with the ticket rule off.
const SEARCHED: u64 = 30_000;
const STEP: u64 = 50;
const STEPS: u64 = 60_000 / STEP;
/// A question that has no answer after this long goes with its connection.
const GIVEN_UP: u64 = 1_000;
/// The longest that nobody serves with one fault at the most and messages prompt.
const DARK: u64 = 1_700;
/// The longest that nobody serves over an ordered switch.
const SWITCH: u64 = 100;
/// Engines 1 and 2 are nodes 0 and 1.
const WITNESS: usize = 2;

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Anything, as often as it likes. Only that two never serve.
    Anything,
    /// One link cut or one engine ended, and it may come back. Messages prompt.
    OneFault,
    /// No fault, and switches ordered one after another.
    Ordered,
}

#[derive(Clone, Copy)]
enum Body {
    Asks(Question),
    Says(Answer),
}

/// A message between engine `engine` and node `voter`, in either direction.
#[derive(Clone, Copy)]
struct Message {
    engine: usize,
    voter: usize,
    due: u64,
    /// The ticket of the connection it goes on.
    ticket: Ticket,
    body: Body,
}

struct Engine {
    /// None while its process is ended.
    seat: Option<Seat>,
    started: u64,
    run: u64,
    disk: Option<Record>,
    /// When it sent the question on its way to each node.
    sent: [Option<u64>; 3],
    /// The ticket of its connection to each node.
    line: [Option<Ticket>; 3],
}

/// What the runs reached, so that none of them passes by doing nothing.
#[derive(Default)]
struct Seen {
    takeovers: u64,
    switches: u64,
    alone: u64,
    alone_ended: u64,
    begun: u64,
    late_refused: u64,
}

struct World {
    kind: Kind,
    seed: u64,
    rng: Rng,
    now: u64,
    engines: [Engine; 2],
    witness: Witness,
    /// The links 0-1, 0-2 and 1-2.
    cut: [bool; 3],
    net: Vec<Message>,
    /// Questions given up, which may still be read.
    late: Vec<Message>,
    /// Whether the voters keep the ticket rule.
    ticketed: bool,
    newest: [Newest; 3],
    connections: u64,
    /// When two served for the first time.
    two: Option<u64>,
}

fn link(a: usize, b: usize) -> usize {
    a + b - 1
}

fn peer(voter: usize) -> Peer {
    match voter {
        WITNESS => Peer::Witness,
        _ => Peer::Engine,
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

impl World {
    /// As `Init` in the model: engine 1 serves term 1 and all three have that record. Every second seed
    /// of `Anything` starts with no record anywhere, and engine 1 begins.
    fn new(seed: u64, ticketed: bool) -> Self {
        let kind = match seed % 3 {
            0 => Kind::Anything,
            1 => Kind::OneFault,
            _ => Kind::Ordered,
        };
        let record = (kind != Kind::Anything || seed % 2 != 0).then_some(Record {
            session: [7; 16],
            term: 1,
            engine: 1,
            alone: false,
        });
        let engine = |number: u8| Engine {
            seat: None,
            started: 0,
            run: u64::from(number),
            disk: record,
            sent: [None; 3],
            line: [None; 3],
        };
        let mut world = Self {
            kind,
            seed,
            rng: Rng(seed),
            now: 0,
            engines: [engine(1), engine(2)],
            witness: Witness::new(record),
            cut: [false; 3],
            net: Vec::new(),
            late: Vec::new(),
            ticketed,
            newest: [Newest::default(); 3],
            connections: 0,
            two: None,
        };
        world.start(0);
        world.start(1);
        world
    }

    /// Time since the start of engine `e`, which is the only time it knows.
    fn local(&self, e: usize) -> Duration {
        ms(self.now - self.engines[e].started)
    }

    fn serves(&self, e: usize) -> bool {
        let now = self.local(e);
        self.engines[e].seat.is_some_and(|seat| seat.serves(now))
    }

    fn check(&mut self) {
        let at = format!("seed {} at {} ms", self.seed, self.now);
        if self.serves(0) && self.serves(1) {
            self.two.get_or_insert(self.now);
        }
        for engine in &self.engines {
            if let Some(seat) = engine.seat {
                assert_eq!(seat.record(), engine.disk, "not on its disk: {at}");
            }
        }
    }

    /// The messages of the connections that `gone` picks are waited for no more. A question stays on its
    /// way, an answer does not, and the next question goes on a new connection.
    fn give_up(&mut self, gone: impl Fn(usize, usize) -> bool) {
        for (e, engine) in self.engines.iter_mut().enumerate() {
            for voter in 0..3 {
                if gone(e, voter) {
                    engine.sent[voter] = None;
                    engine.line[voter] = None;
                }
            }
        }
        let (lost, kept): (Vec<Message>, Vec<Message>) =
            self.net.iter().partition(|m| gone(m.engine, m.voter));
        self.net = kept;
        if self.kind == Kind::Anything {
            let asked = lost.into_iter().filter(|m| matches!(m.body, Body::Asks(_)));
            self.late.extend(asked);
        }
    }

    fn end(&mut self, e: usize) {
        self.engines[e].seat = None;
        // Its own questions may still be read. What was on its way to it is gone with it.
        self.give_up(|engine, voter| engine == e || voter == e);
        self.net.retain(|m| m.voter != e);
        self.late.retain(|m| m.voter != e);
    }

    fn start(&mut self, e: usize) {
        let engine = &mut self.engines[e];
        if engine.seat.is_some() {
            return;
        }
        engine.run += 2;
        engine.started = self.now;
        let number = u8::try_from(e + 1).unwrap();
        let mut seat = Seat::new(number, engine.run, engine.disk);
        seat.ready = true;
        seat.whole = true;
        if e == 0 {
            // Another number at each start, as the program makes it.
            seat.begin([u8::try_from(engine.run % 251).unwrap(); 16]);
        }
        engine.seat = Some(seat);
        // What was asked of it while it was ended went nowhere, and it remembers no connection.
        self.newest[e] = Newest::default();
        self.net.retain(|m| m.voter != e);
        self.late.retain(|m| m.voter != e);
        for engine in &mut self.engines {
            engine.line[e] = None;
        }
    }

    fn cut(&mut self, which: usize) {
        self.cut[which] = true;
        self.give_up(|engine, voter| voter != engine && link(engine, voter) == which);
    }

    /// The ticket of the connection of `engine` to `voter`, which is made when there is none.
    fn line(&mut self, engine: usize, voter: usize) -> Ticket {
        let connections = &mut self.connections;
        *self.engines[engine].line[voter].get_or_insert_with(|| {
            *connections += 1;
            Ticket {
                start: 1,
                count: *connections,
            }
        })
    }

    fn send(&mut self, engine: usize, voter: usize, body: Body) {
        let mut delay = 0;
        if self.kind == Kind::Anything {
            if self.rng.one_in(20) {
                return;
            }
            let most = if self.rng.one_in(10) { 30 } else { 4 };
            delay = self.rng.below(most) * STEP;
        }
        if !self.cut[link(engine, voter)] {
            let due = self.now + delay;
            let ticket = self.line(engine, voter);
            self.net.push(Message {
                engine,
                voter,
                due,
                ticket,
                body,
            });
        }
    }

    fn ask(&mut self, e: usize) {
        for voter in [1 - e, WITNESS] {
            let now = self.local(e);
            let overdue = self.engines[e].sent[voter].is_some_and(|at| ms(at + GIVEN_UP) <= now);
            let often = self.kind != Kind::Anything || self.rng.one_in(3);
            let Some(seat) = self.engines[e].seat.as_mut() else {
                return;
            };
            if overdue {
                seat.lost(peer(voter));
                self.give_up(|engine, to| engine == e && to == voter);
                continue;
            }
            // The disks of this world take every write at once.
            if seat.wants_trial(peer(voter), now) {
                seat.disk_took(now);
            }
            if let Some(question) = often.then(|| seat.ask(peer(voter), now)).flatten() {
                self.engines[e].sent[voter] = Some(u64::try_from(now.as_millis()).unwrap());
                self.send(e, voter, Body::Asks(question));
            }
        }
    }

    /// The answer of the node `voter` to a question that came with `ticket`, if it judges
    /// it at all.
    fn judged(&mut self, voter: usize, asked: Question, ticket: Ticket) -> Option<Answer> {
        if voter != WITNESS && self.engines[voter].seat.is_none() {
            return None;
        }
        if self.ticketed && !self.newest[voter].takes(asked.engine, ticket, ticket) {
            return None;
        }
        if voter == WITNESS {
            let now = ms(self.now);
            let result = self.witness.judge(&asked, now);
            if let Ok(written) = result {
                self.witness.said_yes(written, asked.run, now);
            }
            return Some(Answer {
                no: result.err(),
                record: self.witness.record,
                number: asked.number,
                whole: false,
            });
        }
        let now = self.local(voter);
        let engine = &mut self.engines[voter];
        let seat = engine.seat.as_mut()?;
        let result = seat.judge(&asked, now);
        if let Ok(written) = result {
            engine.disk = written.or(engine.disk);
            seat.said_yes(written, asked.run, now);
        }
        Some(seat.answer(result.err(), asked.number))
    }

    /// Reads some of the questions that were given up. Their answers go nowhere.
    fn read_late(&mut self, seen: &mut Seen) {
        let mut at = 0;
        while at < self.late.len() {
            if !self.rng.one_in(8) {
                at += 1;
                continue;
            }
            let message = self.late.remove(at);
            if let Body::Asks(asked) = message.body {
                let answer = self.judged(message.voter, asked, message.ticket);
                seen.late_refused += u64::from(answer.is_none());
                self.check();
            }
        }
    }

    fn told(&mut self, e: usize, voter: usize, answer: Answer, seen: &mut Seen) {
        let now = self.local(e);
        let engine = &mut self.engines[e];
        let (Some(seat), Some(sent)) = (engine.seat.as_mut(), engine.sent[voter]) else {
            return;
        };
        engine.sent[voter] = None;
        if let Some(record) = seat.answered(peer(voter), &answer, ms(sent), now) {
            match engine.disk {
                Some(before) => {
                    seen.takeovers += u64::from(before.engine != record.engine);
                    seen.alone += u64::from(!before.alone && record.alone);
                }
                None => seen.begun += 1,
            }
            engine.disk = Some(record);
            seat.written(record, ms(sent));
        }
    }

    fn deliver(&mut self, seen: &mut Seen) {
        while let Some(at) = self.net.iter().position(|m| m.due <= self.now) {
            let Message {
                engine,
                voter,
                ticket,
                body,
                ..
            } = self.net.remove(at);
            match body {
                Body::Asks(question) => {
                    if let Some(answer) = self.judged(voter, question, ticket) {
                        self.send(engine, voter, Body::Says(answer));
                    }
                }
                Body::Says(answer) => self.told(engine, voter, answer, seen),
            }
            self.check();
        }
    }

    fn end_alone(&mut self, seen: &mut Seen) {
        for e in 0..2 {
            let now = self.local(e);
            let engine = &mut self.engines[e];
            if let Some(record) = engine.seat.as_mut().and_then(|s| s.end_alone(now)) {
                engine.disk = Some(record);
                seen.alone_ended += 1;
            }
        }
    }

    /// Orders a switch to the engine that stands by and has the other one hand over, if it can.
    fn switch(&mut self, seen: &mut Seen) {
        let Some(from) = (0..2).find(|e| self.serves(*e)) else {
            return;
        };
        if let Some(seat) = self.engines[1 - from].seat.as_mut() {
            seat.ordered = true;
        }
        let now = self.local(from);
        let engine = &mut self.engines[from];
        if let Some(record) = engine.seat.as_mut().and_then(|s| s.hand_over(now)) {
            engine.disk = Some(record);
            // Its own questions have no answer any more.
            self.give_up(|engine, _| engine == from);
            seen.switches += 1;
        }
    }

    fn anything(&mut self, seen: &mut Seen) {
        let e = usize::from(self.rng.one_in(2));
        let which = usize::try_from(self.rng.below(3)).unwrap();
        match self.rng.below(200) {
            0 | 1 => self.cut(which),
            2..=5 => self.cut[which] = false,
            6 => self.end(e),
            7..=9 => self.start(e),
            10..=19 => self.switch(seen),
            20 | 21 => {
                if let Some(seat) = self.engines[e].seat.as_mut() {
                    seat.ready = !seat.ready;
                    seat.whole = !seat.whole;
                }
            }
            _ => {}
        }
    }

    /// One run of 60 s. Gives when two served, if they did.
    fn run(mut self, seen: &mut Seen) -> Option<u64> {
        // The one fault of this seed: a link or an engine, when, and when it is mended if it ever is.
        let what = self.rng.below(5);
        let from = self.rng.below(STEPS / 2);
        let mended = from + 1 + self.rng.below(STEPS);
        let mut dark = 0;
        for step in 0..STEPS {
            self.now = step * STEP;
            match self.kind {
                Kind::Anything => self.anything(seen),
                Kind::OneFault if step == from => match what {
                    0..=2 => self.cut(usize::try_from(what).unwrap()),
                    _ => self.end(usize::try_from(what - 3).unwrap()),
                },
                Kind::OneFault if step == mended => match what {
                    0..=2 => self.cut[usize::try_from(what).unwrap()] = false,
                    _ => self.start(usize::try_from(what - 3).unwrap()),
                },
                Kind::OneFault => {}
                Kind::Ordered => {
                    // The shell has it ready again when it follows; here that is at once.
                    for engine in &mut self.engines {
                        if let Some(seat) = engine.seat.as_mut() {
                            seat.ready = true;
                        }
                    }
                    if step % 100 >= 60 && self.rng.one_in(10) {
                        self.switch(seen);
                    }
                }
            }
            self.check();
            self.ask(0);
            self.ask(1);
            self.deliver(seen);
            self.read_late(seen);
            self.end_alone(seen);
            self.check();
            if self.two.is_some() {
                break;
            }
            dark = if self.serves(0) || self.serves(1) {
                0
            } else {
                dark + STEP
            };
            let most = match self.kind {
                Kind::Anything => u64::MAX,
                Kind::OneFault => DARK,
                Kind::Ordered => SWITCH,
            };
            assert!(
                dark <= most,
                "nobody serves for {dark} ms: seed {} at {} ms, fault {what} at {}",
                self.seed,
                self.now,
                from * STEP
            );
        }
        self.two
    }
}

// REQ: OA-REG-144
#[test]
fn never_two_serve_and_with_one_fault_or_a_switch_the_gap_is_short() {
    let mut seen = Seen::default();
    for seed in 0..SEEDS {
        let two = World::new(seed, true).run(&mut seen);
        assert_eq!(two, None, "two serve: seed {seed}");
    }
    assert!(seen.takeovers > SEEDS / 4, "takeovers: {}", seen.takeovers);
    assert!(seen.switches > SEEDS, "switches: {}", seen.switches);
    assert!(seen.alone > SEEDS / 4, "ALONE: {}", seen.alone);
    assert!(
        seen.alone_ended > SEEDS / 8,
        "ALONE ended: {}",
        seen.alone_ended
    );
    assert!(seen.begun > SEEDS / 8, "begun: {}", seen.begun);
    assert!(
        seen.late_refused > SEEDS / 8,
        "late refused: {}",
        seen.late_refused
    );
}

// REQ: OA-REG-143
#[test]
#[allow(clippy::explicit_write)]
fn without_the_ticket_rule_a_late_question_lets_two_serve() {
    let mut seen = Seen::default();
    // Only `Anything` leaves questions behind.
    let found = (0..SEARCHED)
        .step_by(3)
        .find_map(|seed| World::new(seed, false).run(&mut seen).map(|at| (seed, at)));
    let (seed, at) = found.expect("no seed has two that serve");
    // Not by `println!`, whose output a test that passes does not show.
    writeln!(
        std::io::stderr(),
        "without the ticket rule two serve: seed {seed} at {at} ms"
    )
    .unwrap();
}

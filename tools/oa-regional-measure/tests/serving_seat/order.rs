//! The operator's order `serve past N` at the supervisor of the machine that is left, and the starts of a
//! machine that wait for the other (OA-REG-144), over the pair of [`super`]. Another start of a machine is
//! made by the `start` line of its record. That two never serve at once is seen from the frames' times,
//! since an engine after an order may go on from before the other's last frame.

use super::*;

const WOULD: &str = "ORDER, nothing done yet: ";
const WAITS: &str = "this machine was started again: waiting to hear engine ";

impl Two {
    /// The machine `machine` has started again since its record was written.
    pub(super) fn started_again(&self, machine: usize) {
        let path = self.dir.join(format!("s{machine}")).join("record");
        let text = std::fs::read_to_string(&path).unwrap();
        let start = |line: &str| match line.starts_with("start ") {
            true => "start 0000".to_owned(),
            false => line.to_owned(),
        };
        let lines: Vec<String> = text.lines().map(start).collect();
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    }

    fn witness_cut(&self, cut: bool) {
        self.witness.iter().for_each(|link| link.cut(cut));
    }

    fn says(&mut self, machine: usize, start: &str) -> Option<String> {
        let lines = self.node(machine).lines();
        lines.into_iter().rev().find(|line| line.starts_with(start))
    }

    /// Types the order at `machine` until its first line says what it would do, and gives that line. It is
    /// refused while the seat has not listened long enough, or the other was heard lately.
    pub(super) fn would(&mut self, machine: usize) -> String {
        let order = format!("serve past {}", 3 - machine);
        let count = |two: &mut Self| {
            let lines = two.node(machine).lines();
            lines
                .iter()
                .filter(|line| line.starts_with("ORDER"))
                .count()
        };
        let asked = Instant::now();
        loop {
            let had = count(self);
            self.node(machine).tell(&order);
            within("an answer to the order", BACK, || count(self) > had);
            let said = self.says(machine, "ORDER").unwrap();
            if said.starts_with(WOULD) {
                say(format!("machine {machine}: {said}"));
                return said;
            }
            assert!(asked.elapsed() < BACK, "{said}");
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Types it again, and gives the time from then to the first frame of `machine`.
    fn ordered(&mut self, machine: usize) -> i64 {
        let had = self.frames(machine).len();
        let typed = wall_ms();
        self.node(machine)
            .tell(&format!("serve past {}", 3 - machine));
        within("it serves past the other", BACK, || {
            self.frames(machine).len() > had
        });
        let gap = self.frames(machine)[had].1 - typed;
        say(format!(
            "serve past {}: the first frame after {gap} ms",
            3 - machine
        ));
        gap
    }

    /// No frame of one machine came between two of the other that are less than 1.5 s apart.
    fn one_at_a_time(&self, earlier: &[(i64, usize)]) {
        let mut all = earlier.to_vec();
        all.extend(self.times());
        all.sort_unstable();
        for three in all.windows(3) {
            let [(first, a), (_, b), (last, c)] = [three[0], three[1], three[2]];
            assert!(
                a != c || a == b || last - first >= 1_500,
                "two served: {three:?}"
            );
        }
    }

    /// When each frame was made, and by which machine.
    fn times(&self) -> Vec<(i64, usize)> {
        [1, 2]
            .iter()
            .flat_map(|m| self.frames(*m).into_iter().map(|frame| (frame.1, *m)))
            .collect()
    }
}

// Derivation: the witness is lost, engine 1 goes on ALONE and its sign-ins reach the copy of engine 2's
// standby. Then machine 1 is lost. Nobody may take over, and machine 2 says why and what to type. The order is refused with the wrong number and
// while engine 1 answers; typed once it changes nothing; typed again the standby takes over, with every
// sign-in, and the display goes over by itself. The chain says the order, and the display is told NO STANDBY.
// Machine 1 comes back, started again, with the witness: it stands by with the same record from the log, NO
// STANDBY goes, ALONE ends, and never two serve.
// REQ: OA-REG-140, OA-REG-144
#[test]
fn seat_supervisors_past_a_lost_machine_the_standby_serves_and_the_other_comes_back_to_stand_by() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("past");
    let mut screen = Screen::on(&two);
    for (typed, said) in [
        ("serve past 2", "serve past 1"),
        ("serve past 1", "answers"),
    ] {
        within("the order is refused", BACK, || {
            two.node(2).tell(typed);
            std::thread::sleep(Duration::from_millis(500));
            let refused = two.says(2, "ORDER REFUSED");
            refused.is_some_and(|line| line.contains(said))
        });
    }
    two.witness_cut(true);
    within("ALONE", BACK, || two.record_says(1, "alone 1"));
    let signed: Vec<String> = ["C000", "C001"].map(str::to_owned).into();
    signed.iter().for_each(|name| screen.signs(name));
    std::thread::sleep(Duration::from_secs(1));
    let mut earlier = two.times();
    let had = two.frames(2).len();
    two.node(1).lose();
    let unheard = "engine 1 has not been heard for ";
    within("the standby says so", BACK, || {
        two.says(2, unheard).is_some()
    });
    let said = two.says(2, unheard).unwrap();
    assert!(said.contains("it serves ALONE"), "{said}");
    assert!(said.contains("the witness cannot be reached"), "{said}");
    assert!(said.ends_with("type: serve past 1"), "{said}");
    let first = two.would(2);
    assert!(
        first.contains("the copy the standby here follows"),
        "{first}"
    );
    assert!(first.contains(" is not here"), "{first}");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(two.frames(2).len(), had, "typed once, nothing is done");
    assert!(two.record_says(2, "engine 1"));
    two.ordered(2);
    // Not by `went_over`, which holds a switch to 5 s: this one waited for a person.
    within("the display goes over", BACK, || {
        let new = two.frames(2).split_off(had);
        let taken = screen.taken();
        taken
            .iter()
            .any(|frame| new.iter().any(|made| made.0 == frame.0))
    });
    screen.in_order();
    assert_eq!(lacks(&two.life(2), &signed), Vec::<String>::new());
    assert_eq!(ordered_past(&two.life(2), 1), 1);
    let mut display = connect(&two.dir.join("d2.sock"));
    within("NO STANDBY", Duration::from_secs(120), || {
        says_no_standby(&mut display)
    });
    two.witness_cut(false);
    two.started_again(1);
    earlier.extend(two.times().into_iter().filter(|frame| frame.1 == 1));
    two.start(1, false);
    assert_eq!(two.pair(), 2);
    within("NO STANDBY is gone", BACK, || {
        !says_no_standby(&mut display)
    });
    screen.signs("C002");
    within("the standby has the order from the log", BACK, || {
        ordered_past(&two.life(1), 1) == 1
    });
    assert_eq!(ordered_past(&two.life(2), 1), 1);
    two.one_at_a_time(&earlier);
}

// Derivation: with engine 1 ALONE, machine 2 goes down and then machine 1. Machine 2 started again gets a
// new, empty copy. The order goes on from the copy that holds the log, and the sign-ins are there.
// REQ: OA-REG-140, OA-REG-144
#[test]
fn seat_supervisors_past_a_lost_machine_the_copy_that_reaches_furthest_is_gone_on_with() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("whole");
    let mut screen = Screen::on(&two);
    two.witness_cut(true);
    within("ALONE", BACK, || two.record_says(1, "alone 1"));
    screen.signs("C000");
    std::thread::sleep(Duration::from_secs(1));
    drop(screen);
    two.node(2).lose();
    two.node(1).lose();
    two.start(2, false);
    let first = two.would(2);
    assert!(first.contains("/copies/1/"), "{first}");
    assert!(first.contains("has not been heard since"), "{first}");
    two.ordered(2);
    assert_eq!(
        lacks(&two.life(2), &["C000".to_owned()]),
        Vec::<String>::new()
    );
}

// Derivation: machine 2 is cut off from the other and the witness; engine 1 goes on ALONE and confirms a
// sign-in there; machine 1 is lost. The order's first line says up to when 2 has the log, and what 2 then
// lacks is that sign-in and not the one from before. Machine 1 comes back to stand by.
// REQ: OA-REG-144
#[test]
fn seat_supervisors_past_a_lost_machine_what_the_cut_off_one_lacks_is_what_it_said() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("cut");
    let mut screen = Screen::on(&two);
    screen.signs("C000");
    std::thread::sleep(Duration::from_secs(1));
    let cut = |two: &Two, cut: bool| {
        two.engines.cut(cut);
        two.logs.cut(cut);
        two.witness[1].cut(cut);
    };
    cut(&two, true);
    within("ALONE", BACK, || two.record_says(1, "alone 1"));
    screen.signs("C001");
    drop(screen);
    let earlier = two.times();
    two.node(1).lose();
    let first = two.would(2);
    assert!(first.contains(" is not here"), "{first}");
    two.ordered(2);
    let signed = ["C000".to_owned(), "C001".to_owned()];
    assert_eq!(lacks(&two.life(2), &signed), ["C001"]);
    cut(&two, false);
    two.started_again(1);
    two.start(1, false);
    assert_eq!(two.pair(), 2);
    two.one_at_a_time(&earlier);
}

// Derivation: both machines lose their engines together and are started again, with the witness and then
// without. No person does anything: each hears the other, the one the record names serves and the other
// follows it.
// REQ: OA-REG-140, OA-REG-144
#[test]
fn seat_supervisors_both_machines_started_again_need_no_person() {
    let _one_at_a_time = alone();
    for witness in [true, false] {
        let mut two = Two::begun(if witness { "both" } else { "neither" });
        two.witness_cut(!witness);
        two.node(1).lose();
        two.node(2).lose();
        two.started_again(1);
        two.started_again(2);
        let started = wall_ms();
        two.start(1, false);
        two.start(2, false);
        within("one serves and the other follows", BACK, || {
            two.serving() == Some(1) && two.follows(2)
        });
        say(format!(
            "both started again, witness {witness}: a pair after {} ms",
            wall_ms() - started
        ));
    }
}

// Derivation: machine 1 alone is started again, the witness there. It waits and says what for, what the
// witness knows and what to type; typed twice it serves. Then machine 2 is lost to it the other way round:
// machine 1 lost, machine 2 started again and ordered past. Machine 1, back last, takes the later order's
// record and stands by.
// REQ: OA-REG-140, OA-REG-144
#[test]
fn seat_supervisors_a_machine_started_again_alone_waits_for_the_order_and_the_later_order_stands() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("orders");
    let mut earlier = two.times();
    two.node(1).lose();
    two.node(2).lose();
    two.started_again(1);
    two.started_again(2);
    two.start(1, false);
    within("it says what it waits for", BACK, || {
        two.says(1, WAITS).is_some() && two.says(1, "to go on without engine 2").is_some()
    });
    assert_eq!(
        two.says(1, "the witness").as_deref(),
        Some("the witness knows of no order")
    );
    assert_eq!(two.frames(1), []);
    two.would(1);
    two.ordered(1);
    std::thread::sleep(Duration::from_secs(2));
    earlier.extend(two.times());
    two.node(1).lose();
    two.start(2, false);
    two.would(2);
    two.ordered(2);
    std::thread::sleep(Duration::from_secs(2));
    two.started_again(1);
    earlier.extend(two.times());
    two.start(1, false);
    assert_eq!(two.pair(), 2);
    two.one_at_a_time(&earlier);
}

// Derivation: the supervisor of machine 2 is lost just as its seat's program is there, before any engine's.
// Started again it holds the seat again and joins.
// REQ: OA-REG-140
#[test]
fn seat_supervisors_a_supervisor_lost_with_only_its_seat_held_starts_again() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("held");
    two.node(2).lose();
    two.start(2, false);
    within("the seat is held", BACK, || {
        two.says(2, "seat\t0\t").is_some()
    });
    two.node(2).lose();
    two.start(2, false);
    assert_eq!(two.pair(), 1);
}

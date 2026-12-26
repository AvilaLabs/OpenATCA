//! A supervisor on each of two machines (OA-REG-140, OA-REG-144): each a process with its engine and the two
//! programs of the log link under it, the witness a thread, and relays between the machines that are cut.
//! Every gap is printed. In every test the frames both engines made show that two never served at once.

use super::*;
use std::process::{Child, ChildStdin};

/// The log link as the supervisors run it: this test program again, told by `OA_LINK` what to do.
#[test]
fn the_log_link_of_a_supervisor() {
    let Ok(given) = std::env::var("OA_LINK") else {
        return;
    };
    let mut words = given.split(' ');
    let mut word = || words.next().unwrap();
    let (command, folder, socket) = (word(), word(), word());
    let (folder, socket) = (Path::new(folder), Path::new(socket));
    let ended = match command {
        "keep" => oa_log_link::keep::keep(folder, socket),
        _ => {
            let going = AtomicBool::new(false);
            oa_log_link::send::send(folder, socket, Default::default(), &going)
        }
    };
    if let Err(why) = &ended {
        say(format!("link {command} {}: {why}", folder.display()));
    }
    // With the status a supervisor reads, past the harness.
    std::process::exit(i32::from(ended.is_err()));
}

/// The longest a new engine takes to be there, at most 5 s after the one before it was started.
const BACK: Duration = Duration::from_secs(60);

fn within(what: &str, limit: Duration, mut there: impl FnMut() -> bool) {
    let start = Instant::now();
    while !there() {
        assert!(start.elapsed() < limit, "not: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn kill_process(process: &str) {
    signal("-KILL", process);
}

/// A supervisor and what it has said. Dropping it loses the machine: the supervisor and all it started.
struct Node {
    supervisor: Child,
    input: ChildStdin,
    said: Arc<Mutex<Vec<String>>>,
}

impl Node {
    fn lines(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }

    /// The cells of the newest line of an engine started, `engine`, its life, what as and its process.
    fn engine(&self) -> Option<Vec<String>> {
        let cells = |line: &String| line.split('\t').map(str::to_owned).collect::<Vec<_>>();
        let started = |cells: &Vec<String>| {
            cells[0] == "engine" && ["Begin", "Resume", "Standby"].contains(&cells[2].as_str())
        };
        let lines = self.lines();
        let found = lines.iter().rev().map(cells).find(started);
        found
    }

    /// The number and frame time of each frame its engines made.
    fn frames(&self) -> Vec<(u64, i64)> {
        let frame = |line: &String| {
            let mut cells = line.split('\t').skip(1);
            (cells.next() == Some("frame")).then_some(())?;
            let number = cells.next()?.parse().ok()?;
            Some((number, cells.nth(1)?.parse().ok()?))
        };
        self.lines().iter().filter_map(frame).collect()
    }

    fn tell(&mut self, word: &str) {
        writeln!(self.input, "{word}").unwrap();
    }

    /// The processes it has that it has not said to have ended.
    fn processes(&self) -> Vec<String> {
        let lines = self.lines();
        let last = |word: &str| {
            let of = lines.iter().rev().find(|line| line.starts_with(word));
            of.and_then(|line| line.split('\t').nth(2))
                .map(str::to_owned)
        };
        let engine = self.engine().map(|cells| cells[3].clone());
        [engine, last("keep\t"), last("send\t")]
            .into_iter()
            .flatten()
            .collect()
    }
}

impl Node {
    /// Ends the supervisor and all it started. What it said is kept.
    fn lose(&mut self) {
        let processes = self.processes();
        let _ = self.supervisor.kill();
        let _ = self.supervisor.wait();
        processes.iter().for_each(|p| kill_process(p));
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.lose();
    }
}

/// Two machines and a witness. The machines are 1 and 2.
struct Two {
    dir: PathBuf,
    from: String,
    /// Between the engines' seats, from each machine to the witness, and between the log links.
    engines: Link,
    witness: [Link; 2],
    logs: Link,
    nodes: [Option<Node>; 2],
}

impl Two {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oa-pair-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let two = Self {
            dir,
            from: now(),
            engines: Link::default(),
            witness: Default::default(),
            logs: Link::default(),
            nodes: [None, None],
        };
        let held = two.dir.join("w");
        let witness = held.join("witness.sock");
        std::thread::spawn(move || oa_serve_witness::serve::run(&held));
        until("a witness", || UnixStream::connect(&witness).is_ok());
        for machine in [1, 2] {
            let other = 3 - machine;
            let seat = two.dir.join(format!("s{other}")).join("seat.sock");
            two.engines
                .relay(&two.dir.join(format!("{machine}-{other}")), seat);
            two.witness[machine - 1].relay(&two.dir.join(format!("{machine}-w")), witness.clone());
            two.logs.relay(
                &two.dir.join(format!("to{machine}")),
                two.dir.join(format!("from{other}")),
            );
        }
        let names: String = (0..200).map(|n| format!("controller C{n:03}\n")).collect();
        std::fs::write(two.dir.join("controllers"), names).unwrap();
        let program = std::env::current_exe().unwrap();
        let script = format!(
            "#!/bin/sh\nOA_LINK=\"$1 $2 $3\" exec '{}' --exact pair::the_log_link_of_a_supervisor --nocapture --quiet\n",
            program.display()
        );
        std::fs::write(two.dir.join("link"), script).unwrap();
        let may_run = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(two.dir.join("link"), may_run).unwrap();
        two
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_owned()
    }

    /// The supervisor of `machine`, not yet started.
    fn supervisor(&self, machine: usize, begin: bool) -> Command {
        let m = machine;
        let seat = format!(
            "{},{m},{},{}",
            self.path(&format!("s{m}")),
            self.path(&format!("{m}-{}", 3 - m)),
            self.path(&format!("{m}-w"))
        );
        let names = [
            ("--supervise", format!("m{m}")),
            ("--log-link", "link".to_owned()),
            ("--to-other", format!("to{m}")),
            ("--from-other", format!("from{m}")),
            ("--displays", format!("d{m}.sock")),
            ("--controllers", "controllers".to_owned()),
            ("--hang-if", format!("hang{m}")),
        ];
        let paths: Vec<(&str, String)> = names
            .iter()
            .map(|(option, name)| (*option, self.path(name)))
            .collect();
        let mut args = vec!["--seat", &seat];
        for (option, path) in &paths {
            args.extend([*option, path.as_str()]);
        }
        args.extend(begin.then_some("--begin"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_regional-scale-load"));
        command
            .args(args)
            .args(["--feed-from", &self.from, "--seconds", LAST])
            .args(SMALL)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        command
    }

    fn start(&mut self, machine: usize, begin: bool) {
        let mut child = self.supervisor(machine, begin).spawn().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let said = Arc::new(Mutex::new(Vec::new()));
        let theirs = Arc::clone(&said);
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                theirs.lock().unwrap().push(line);
            }
        });
        self.nodes[machine - 1] = Some(Node {
            input: child.stdin.take().unwrap(),
            supervisor: child,
            said,
        });
    }

    fn node(&mut self, machine: usize) -> &mut Node {
        self.nodes[machine - 1].as_mut().unwrap()
    }

    fn frames(&self, machine: usize) -> Vec<(u64, i64)> {
        self.nodes[machine - 1]
            .as_ref()
            .map_or_else(Vec::new, Node::frames)
    }

    fn last_frame(&self, machine: usize) -> i64 {
        self.frames(machine).last().map_or(0, |frame| frame.1)
    }

    fn record_says(&self, machine: usize, line: &str) -> bool {
        let record = self.dir.join(format!("s{machine}")).join("record");
        std::fs::read_to_string(record).is_ok_and(|text| text.contains(&format!("\n{line}\n")))
    }

    /// The machine whose engine made a frame in the last 1.5 s.
    fn serving(&self) -> Option<usize> {
        let newest = [1, 2].into_iter().max_by_key(|m| self.last_frame(*m))?;
        (self.last_frame(newest) > wall_ms() - 1_500).then_some(newest)
    }

    /// Whether the engine of `machine` stands by and has said a place no more than 2 s behind the last
    /// frame of the other: caught up, so that it is whole to the one that serves.
    fn follows(&self, machine: usize) -> bool {
        let Some(node) = &self.nodes[machine - 1] else {
            return false;
        };
        let Some(engine) = node.engine().filter(|cells| cells[2] == "Standby") else {
            return false;
        };
        let lines = node.lines();
        let started = format!("engine\t{}\tStandby", engine[1]);
        let ended = format!("engine\t{}\tended", engine[1]);
        let after: Vec<&String> = lines
            .iter()
            .skip_while(|line| !line.starts_with(&started))
            .collect();
        let cell = |line: &String, word: &str, at: usize| {
            let mut cells = line.split('\t').skip(1);
            (cells.next() == Some(word)).then_some(())?;
            cells.nth(at)?.parse::<i64>().ok()
        };
        let place = after.iter().rev().find_map(|l| cell(l, "follows", 0));
        let other = self.nodes[2 - machine]
            .as_ref()
            .map_or_else(Vec::new, Node::lines);
        let served = other.iter().rev().find_map(|l| cell(l, "frame", 1));
        let caught_up = place.zip(served).is_some_and(|(at, made)| at + 2 >= made);
        caught_up && !after.iter().any(|line| line.starts_with(&ended))
    }

    /// The machine that serves with the other standing by and neither ALONE, so that for 1.5 s.
    fn pair(&self) -> usize {
        let there = || {
            let serving = self.serving()?;
            let alone_over = [1, 2].iter().all(|m| self.record_says(*m, "alone 0"));
            (alone_over && self.follows(3 - serving)).then_some(serving)
        };
        loop {
            let mut serving = None;
            within("a pair", BACK, || {
                serving = there();
                serving.is_some()
            });
            std::thread::sleep(Duration::from_millis(1_500));
            if there() == serving {
                return serving.unwrap();
            }
        }
    }

    /// Does `act` to machine `serving` and gives the time from its last frame to the other's first.
    fn gap(&mut self, serving: usize, act: impl FnOnce(&mut Self)) -> i64 {
        let other = 3 - serving;
        let had = self.frames(other).len();
        act(self);
        within("the other serves", BACK, || self.frames(other).len() > had);
        self.frames(other)[had].1 - self.last_frame(serving)
    }

    /// The process of the engine of `machine`.
    fn engine(&mut self, machine: usize) -> String {
        self.node(machine).engine().unwrap()[3].clone()
    }

    /// The folder of the log of the newest life of `machine`.
    fn life(&mut self, machine: usize) -> PathBuf {
        let life = self.node(machine).engine().unwrap()[1].clone();
        self.dir.join(format!("m{machine}")).join(life)
    }

    /// A pair made: machine 1 begins the session and machine 2 joins.
    fn begun(name: &str) -> Self {
        let mut two = Self::new(name);
        two.start(1, true);
        within("the session begins", BACK, || two.serving() == Some(1));
        two.start(2, false);
        assert_eq!(two.pair(), 1);
        two
    }

    /// The frames of both, in the order they were made, are numbered ever higher: had two served at once,
    /// the one that was taken over from would have made a lower number after the other's higher one.
    fn never_two(&self) {
        let mut all: Vec<(i64, u64)> = [1, 2]
            .iter()
            .flat_map(|m| self.frames(*m))
            .map(|(number, ms)| (ms, number))
            .collect();
        all.sort_unstable();
        for pair in all.windows(2) {
            assert!(pair[0].1 < pair[1].1, "two served: {pair:?}");
        }
    }
}

impl Drop for Two {
    fn drop(&mut self) {
        // What the supervisors said, but for the frames and places, for a test that failed.
        for (m, node) in self.nodes.iter().enumerate() {
            let lines = node.iter().flat_map(Node::lines);
            let of = lines.filter(|l| !l.contains("\tframe\t") && !l.contains("\tfollows\t"));
            if std::thread::panicking() {
                of.for_each(|line| say(format!("machine {}: {line}", m + 1)));
            }
        }
        self.nodes = [None, None];
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// Derivation: the engine that serves is killed, aborted, stopped as a process, and hung with its seat's thread
// alive. The other serves within 5 s each time; the supervisor of the lost one ends it where it did not end,
// and starts it again as a standby with no hand, until ALONE is over.
// REQ: OA-REG-140, OA-REG-144
#[test]
fn seat_supervisors_bring_the_lost_engine_back_as_a_standby() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("faults");
    for how in ["killed", "aborted", "stopped", "hung"] {
        let serving = two.pair();
        let process = two.engine(serving);
        let hang = two.dir.join(format!("hang{serving}"));
        let gap = two.gap(serving, |_| match how {
            "killed" => kill_process(&process),
            "aborted" => assert!(signal("-ABRT", &process)),
            "stopped" => assert!(signal("-STOP", &process)),
            _ => std::fs::write(&hang, "").unwrap(),
        });
        say(format!("two supervisors, {how}: gap {gap} ms"));
        assert!(gap < 5_000, "{how}: {gap} ms");
        assert_eq!(two.pair(), 3 - serving, "{how}");
        two.never_two();
    }
}

// Derivation: six switches, by order and by a kill in turn, with a sign-in before each and nothing done by hand
// between. The order given where the engine stands by is refused with the machine that serves. The last
// engine's chain has every sign-in, and its log replays from the first record of the session.
// REQ: OA-REG-140, OA-REG-151
#[test]
fn seat_supervisors_six_switches_in_a_row_lose_no_entry() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("six");
    let (mut signed, mut seq) = (Vec::new(), 0);
    let mut sign = |two: &Two, serving: usize| {
        let name = format!("C{:03}", signed.len());
        let mut display = connect(&two.dir.join(format!("d{serving}.sock")));
        signs(&mut display, &mut seq, &name);
        signed.push(name);
        signed.clone()
    };
    for switch in 0..6 {
        let serving = two.pair();
        sign(&two, serving);
        let gap = if switch % 2 == 0 {
            two.node(3 - serving).tell("switch");
            let refused = format!("SWITCH REFUSED: engine {serving} serves");
            within("refused there", BACK, || {
                let lines = two.node(3 - serving).lines();
                lines.iter().any(|line| line.starts_with(&refused))
            });
            two.gap(serving, |two| two.node(serving).tell("switch"))
        } else {
            let process = two.engine(serving);
            two.gap(serving, |_| kill_process(&process))
        };
        say(format!("two supervisors, switch {switch}: gap {gap} ms"));
        assert!(gap < 5_000, "{gap} ms");
    }
    let last = two.pair();
    let signed = sign(&two, last);
    let folder = two.life(last);
    assert_eq!(lacks(&folder, &signed), Vec::<String>::new());
    two.never_two();
    two.node(last).tell("close");
    within("the session has ended", BACK, || {
        two.node(last).supervisor.try_wait().unwrap().is_some()
    });
    let log = folder.join("session.oalog");
    let records = replayed(&log, &two.dir.join("replay"), &two.dir.join("controllers"));
    say(format!("two supervisors: {records} records replay"));
}

// Derivation: with the word that the run has ended the witness is free at once; with it dropped on the way
// the other waits out the 1.6 s its yes binds. Both gaps are printed.
// REQ: OA-REG-143
#[test]
fn seat_supervisors_the_word_that_a_run_ended_frees_the_witness_at_once() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("ended");
    for dropped in [false, true] {
        let serving = two.pair();
        for link in [&two.engines, &two.witness[0], &two.witness[1]] {
            link.3.store(dropped, Ordering::SeqCst);
        }
        let process = two.engine(serving);
        let gap = two.gap(serving, |_| kill_process(&process));
        let how = if dropped { "dropped" } else { "said" };
        say(format!(
            "two supervisors, killed, ended {how}: gap {gap} ms"
        ));
        assert!(gap < 5_000, "{gap} ms");
        let taken = "ended\twitness\ttaken";
        let said = two
            .node(serving)
            .lines()
            .iter()
            .filter(|l| *l == taken)
            .count();
        // The machine that lost its engine differs each time, so each has its own count.
        let due = usize::from(!dropped);
        assert_eq!(
            said, due,
            "the witness takes it only when it is not dropped"
        );
    }
    two.never_two();
}

// Derivation: cut off from the other engine, the one that serves is ALONE; then it is killed. Nobody else
// may serve, so its supervisor starts it on its own log at once.
// REQ: OA-REG-140, OA-REG-144
#[test]
fn seat_supervisors_an_engine_alone_and_killed_goes_on_itself() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("alone");
    two.engines.cut(true);
    within("ALONE", BACK, || two.record_says(1, "alone 1"));
    let had = two.frames(1).len();
    let killed = wall_ms();
    kill_process(&two.engine(1));
    within("it goes on", BACK, || {
        two.node(1).engine().unwrap()[2] == "Resume" && two.last_frame(1) > killed + 1_000
    });
    let gap = two.frames(1)[had..]
        .iter()
        .find(|f| f.1 > killed)
        .unwrap()
        .1
        - killed;
    say(format!("two supervisors, ALONE and killed: gap {gap} ms"));
    assert_eq!(two.frames(2), [], "nobody else serves");
    two.engines.cut(false);
    assert_eq!(two.pair(), 1);
    two.never_two();
}

// Derivation: cut off, the one that serves is ALONE and takes a sign-in. It is killed; the engine that goes
// on is held after its rebuild, before it has come to serve, and killed too. Its log is the newest and has
// no mark: the third goes on from the first, whose successor's name it takes, and has the sign-in.
// REQ: OA-REG-140
#[test]
fn seat_supervisors_an_engine_killed_in_its_restart_is_not_gone_on_with() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("again");
    two.engines.cut(true);
    within("ALONE", BACK, || two.record_says(1, "alone 1"));
    let mut display = connect(&two.dir.join("d1.sock"));
    signs(&mut display, &mut 0, "C000");
    let first = two.life(1);
    let taken = |folder: &Path| folder.join("session.oalog.successor").exists();
    let process = two.engine(1);
    kill_process(&process);
    std::fs::write(two.dir.join("hang1"), "").unwrap();
    within("a restart held before it serves", BACK, || {
        two.node(1).engine().unwrap()[3] != process && !two.dir.join("hang1").exists()
    });
    let half = two.life(1);
    assert!(half.join("session.oalog").exists() && !half.join("session.oalog.served").exists());
    let held = two.engine(1);
    let killed = wall_ms();
    kill_process(&held);
    within("the third serves", BACK, || {
        two.engine(1) != held && two.last_frame(1) > killed
    });
    assert!(taken(&first) && !taken(&half), "it went on from the first");
    let third = two.life(1);
    assert_eq!(lacks(&third, &["C000".to_owned()]), Vec::<String>::new());
    two.engines.cut(false);
    assert_eq!(two.pair(), 1);
    two.never_two();
}

/// Whether a new frame of the display on `socket` says NO STANDBY.
fn says_no_standby(display: &mut Client) -> bool {
    let frame = dif::decode(&next_frame(display).unwrap()).unwrap().0;
    let mut statuses = frame.statuses.iter();
    statuses.any(|status| status.text.as_bytes().starts_with(b"NO STANDBY"))
}

// Derivation: the machine that serves is lost whole and its disks with it. The other serves, and with nobody
// behind it for 60 s shows NO STANDBY. Started with nothing, the lost machine joins as new and the words go.
// Then both lose their engines together: the one the record names serves and the other stands by.
// REQ: OA-REG-140, OA-REG-144, OA-REG-151
#[test]
fn seat_supervisors_a_machine_lost_with_its_disks_joins_as_new_and_both_start_again() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("lost");
    let cut = |two: &Two, cut: bool| {
        two.engines.cut(cut);
        two.witness[0].cut(cut);
        two.logs.cut(cut);
    };
    let gap = two.gap(1, |two| {
        cut(two, true);
        two.node(1).lose();
    });
    say(format!("two supervisors, a machine lost: gap {gap} ms"));
    assert!(gap < 5_000, "{gap} ms");
    let lost = Instant::now();
    let mut display = connect(&two.dir.join("d2.sock"));
    within("NO STANDBY", Duration::from_secs(120), || {
        says_no_standby(&mut display)
    });
    assert!(
        lost.elapsed() > Duration::from_secs(55),
        "{:?}",
        lost.elapsed()
    );
    for folder in ["m1", "s1"] {
        std::fs::remove_dir_all(two.dir.join(folder)).unwrap();
    }
    cut(&two, false);
    two.start(1, false);
    assert_eq!(two.pair(), 2);
    within("NO STANDBY is gone", BACK, || {
        !says_no_standby(&mut display)
    });
    two.never_two();

    let before = [two.frames(1), two.frames(2)];
    two.nodes = [None, None];
    two.start(1, false);
    two.start(2, false);
    assert_eq!(two.pair(), 2, "the record names it");
    let last = before.iter().flatten().map(|frame| frame.0).max().unwrap();
    assert!(two.frames(2)[0].0 > last && two.frames(1).is_empty());
}

// Derivation: the supervisor's end is no end of its engine or of the log link: frames go on coming to the
// display, none more than a cutoff and a half after the one before. A second supervisor on that machine
// starts nothing beside the engine that is there. Then that engine is lost with no supervisor and the other
// serves; a supervisor started again has a standby with its own sender and keeper, and those left have ended.
// REQ: OA-REG-140, OA-REG-151
#[test]
fn seat_supervisors_alone_killed_leaves_engine_and_link_and_starts_no_second_engine() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("supervisor");
    let processes = two.node(1).processes();
    assert_eq!(processes.len(), 3, "{processes:?}");
    let mut display = connect(&two.dir.join("d1.sock"));
    next_frame(&mut display).unwrap();
    two.node(1).supervisor.kill().unwrap();
    two.node(1).supervisor.wait().unwrap();
    let mut last = Instant::now();
    for _ in 0..6 {
        next_frame(&mut display).unwrap();
        let gap = std::mem::replace(&mut last, Instant::now()).elapsed();
        assert!(gap < Duration::from_millis(1_500), "{gap:?}");
    }
    assert!(processes.iter().all(|p| signal("-0", p)), "{processes:?}");
    let second = two.supervisor(1, false).output().unwrap();
    assert!(!second.status.success());
    let said = String::from_utf8_lossy(&second.stdout);
    // Its own header only: it names no engine, sender or keeper.
    let started = ["engine\t", "keep\t", "send\t"];
    assert!(!started.iter().any(|word| said.contains(word)), "{said}");
    assert!(two.follows(2));
    next_frame(&mut display).unwrap();

    // Nobody hears the frames of an engine with no supervisor: the gap is from the kill.
    let killed = wall_ms();
    kill_process(&processes[0]);
    within("the other serves", BACK, || !two.frames(2).is_empty());
    let gap = two.frames(2)[0].1 - killed;
    say(format!(
        "two supervisors, no supervisor and killed: gap {gap} ms"
    ));
    assert!(gap < 5_000, "{gap} ms");
    two.start(1, false);
    assert_eq!(two.pair(), 2);
    within("what was left has ended", BACK, || {
        !processes[1..].iter().any(|p| signal("-0", p))
    });
    two.never_two();
}

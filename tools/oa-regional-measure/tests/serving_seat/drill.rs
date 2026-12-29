//! The drill of two machines, each in a network of its own (row w5-04), over the pair of [`super`]: machine
//! 1, machine 2, the witness and the displays are four network namespaces with a cable (veth) between each
//! two that talk, and what is on a Unix socket is carried between them over TCP by a plain relay of this
//! test. A recorded clip is the feed, one display keeps both paths for a whole run, an entry is made each
//! second, and a run of the same feed that nobody interrupts is the judge of the alerts.
//!
//! It needs the rights of root and `ip`, and is run by the job `pair-drill` of `measure.yml`. `OA_DRILL_CLIP`
//! names the clip and `OA_PAIR_KIND` what is done: lost, killed, hang, abort, cut, order, cables or past; slow, the
//! cables between the machines and the witness at 40 ms with 20 ms of jitter and 1 % lost; slow-display, the
//! display's two as well, which is a figure and fails for no gap; with or without a number after a `-` for one
//! of several runs of the same. `need-R` measures whether a display takes every picture over a cable of R
//! Mbit/s.
//!
//! With `OA_GUESTS` the three machines are the guests of [`super::guest`] instead, each with a kernel, a clock
//! and a disk of its own; the display and the judge stay on the host. lost is then a guest cut off its power,
//! and there are besides: paused, the guest that serves stopped for 10 s and let go; frozen, its disk taking
//! nothing for 10 s; clock, a guest whose clock runs 200 ppm fast; and round, one of each of four.

use super::*;
use common::switches::{given_twice, uninterrupted, Picture, NEW_ENGINE};
use guest::Guests;
use oa_regional_session::input_log::LogInput;
use oa_regional_session::input_log_newest::own_files;
use std::collections::BTreeMap;
use std::net::{TcpListener, TcpStream};

/// The four networks by their numbers: machine 1, machine 2, the witness and the displays.
pub(super) const NETS: [&str; 5] = ["", "m1", "m2", "w", "d"];
pub(super) const WITNESS: usize = 3;
pub(super) const DISPLAYS: usize = 4;
/// Where in the clip the feed begins, and how long before that the first engine is started.
const FROM_S: u32 = 5;
const LEAD_S: u64 = 10;
/// As long again and more for guests, whose disks are made and which boot first.
const GUEST_LEAD_S: u64 = 40;
/// The longest a pair takes to be whole again: a new standby reads the whole session.
const WHOLE_WITHIN: Duration = Duration::from_secs(1_800);
/// The longest a switch may leave a display without a new picture, and a fault that is no loss.
const SWITCH_LIMIT: i64 = 5_000;
const STILL_LIMIT: i64 = 2_000;
/// After this long without the other engine's picture the run is ended.
const NEVER_AFTER: Duration = Duration::from_secs(180);
/// How long a cable is cut, the witness lost, a guest paused or its disk held.
const CUT_FOR: Duration = Duration::from_secs(10);

/// The cutoff of the clip the feed begins at, as the option takes it. The first engine is given
/// [`LEAD_S`] to read up to it.
pub(super) fn from_s() -> String {
    FROM_S.to_string()
}

/// The networks of a run, and the relays in them.
pub(super) struct Nets {
    pub(super) clip: PathBuf,
    relays: Vec<std::process::Child>,
    port: u16,
    /// The machines are guests and no networks of this one; the displays are on the host.
    pub(super) in_guests: bool,
    pub(super) guests: Option<Guests>,
}

impl Drop for Nets {
    fn drop(&mut self) {
        for relay in &mut self.relays {
            let _ = relay.kill();
            let _ = relay.wait();
        }
    }
}

/// Runs `ip` with `words`, which must succeed.
fn ip(words: &str) {
    let done = Command::new("ip").args(words.split(' ')).status();
    assert!(done.is_ok_and(|s| s.success()), "ip {words}");
}

/// The address of network `of` on its cable to `to`.
pub(super) fn address(of: usize, to: usize) -> String {
    format!(
        "10.90.{}{}.{}",
        of.min(to),
        of.max(to),
        1 + usize::from(of > to)
    )
}

/// A command that runs `program` in network `net`.
pub(super) fn inside(net: usize, program: &Path) -> Command {
    let mut command = Command::new("ip");
    command.args(["netns", "exec", &format!("oa-{}", NETS[net])]);
    command.arg(program);
    command
}

impl Nets {
    fn made(clip: PathBuf, in_guests: bool) -> Self {
        if !in_guests {
            let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pair_drill_net.sh");
            let made = Command::new("bash").arg(script).status();
            assert!(made.is_ok_and(|s| s.success()), "the networks");
        }
        Self {
            clip,
            relays: Vec::new(),
            port: 9_000,
            in_guests,
            guests: None,
        }
    }

    /// The guests, whose files are kept in `dir`.
    pub(super) fn prepare(&mut self, dir: &Path) {
        self.guests = self.in_guests.then(|| Guests::made(dir));
    }

    fn relay(&mut self, net: usize, from: String, to: String) {
        if let (Some(guests), true) = (&mut self.guests, net != DISPLAYS) {
            return guests.relay(net, &from, &to);
        }
        let program = std::env::current_exe().unwrap();
        let mut command = match &self.guests {
            None => inside(net, &program),
            Some(_) => Command::new(&program),
        };
        command
            .args(["--exact", "pair::drill::a_relay_of_the_drill"])
            .args(["--nocapture", "--quiet"])
            .env("OA_RELAY", format!("{from} {to}"))
            .stdout(Stdio::null());
        self.relays.push(command.spawn().unwrap());
    }

    /// Carries what connects to `from` in network `near` to the socket `to` in network `far`.
    pub(super) fn wire(&mut self, from: &Path, to: &Path, near: usize, far: usize) {
        self.port += 1;
        let there = format!("{}:{}", address(far, near), self.port);
        self.relay(far, there.clone(), to.display().to_string());
        self.relay(near, from.display().to_string(), there);
        if self.guests.is_none() || near == DISPLAYS {
            until("a relay", || from.exists());
        }
    }

    /// Holds the display's two cables to `mbit` Mbit/s with 1 ms each way and nothing lost.
    fn narrow(mbit: u32) {
        for machine in [1, 2] {
            for (net, to) in [(machine, DISPLAYS), (DISPLAYS, machine)] {
                ip(&format!(
                    "netns exec oa-{} tc qdisc replace dev to-{} root netem delay 1ms rate {mbit}mbit",
                    NETS[net], NETS[to]
                ));
            }
        }
    }

    /// Cuts the cable between `a` and `b`, or mends it.
    pub(super) fn cut(a: usize, b: usize, cut: bool) {
        let state = if cut { "down" } else { "up" };
        ip(&format!(
            "-n oa-{} link set to-{} {state}",
            NETS[a], NETS[b]
        ));
    }

    /// Slows the cables between the machines and the witness both ways, and the display's two with
    /// `displays`, and loses 1 % of their packets, or ends that.
    fn slow(slow: bool, displays: bool) {
        let cables = [(1, 2), (1, 3), (2, 3), (1, 4), (2, 4)];
        for &(a, b) in &cables[..if displays { 5 } else { 3 }] {
            for (net, to) in [(a, b), (b, a)] {
                let qdisc = format!(
                    "netns exec oa-{} tc qdisc {} dev to-{} root",
                    NETS[net],
                    if slow { "add" } else { "del" },
                    NETS[to]
                );
                let netem = if slow {
                    " netem delay 40ms 20ms loss 1%"
                } else {
                    ""
                };
                ip(&format!("{qdisc}{netem}"));
            }
        }
    }
}

/// Copies one way until that ends, and then ends both.
fn carry(mut from: impl Read, mut to: impl Write, end: impl Fn()) {
    let _ = std::io::copy(&mut from, &mut to);
    end();
}

/// The plain relay: this test program again, told by `OA_RELAY` where to listen and where to connect, a
/// path of a Unix socket or an address for TCP.
#[test]
fn a_relay_of_the_drill() {
    let Ok(given) = std::env::var("OA_RELAY") else {
        return;
    };
    let (from, to) = given.split_once(' ').unwrap();
    let joined = |unix: UnixStream, tcp: TcpStream| {
        let _ = tcp.set_nodelay(true);
        let (u, t) = (unix.try_clone().unwrap(), tcp.try_clone().unwrap());
        let ends = move |u: &UnixStream, t: &TcpStream| {
            let _ = u.shutdown(Shutdown::Both);
            let _ = t.shutdown(Shutdown::Both);
        };
        let (a, b) = (u.try_clone().unwrap(), t.try_clone().unwrap());
        std::thread::spawn(move || carry(u, t, || ends(&a, &b)));
        let (a, b) = (unix.try_clone().unwrap(), tcp.try_clone().unwrap());
        std::thread::spawn(move || carry(tcp, unix, || ends(&a, &b)));
    };
    if from.starts_with('/') {
        for near in UnixListener::bind(from)
            .unwrap()
            .incoming()
            .map_while(Result::ok)
        {
            let to = to.parse().unwrap();
            std::thread::spawn(move || {
                if let Ok(far) = TcpStream::connect_timeout(&to, Duration::from_secs(1)) {
                    joined(near, far);
                }
            });
        }
    } else {
        for near in TcpListener::bind(from)
            .unwrap()
            .incoming()
            .map_while(Result::ok)
        {
            if let Ok(far) = UnixStream::connect(to) {
                joined(far, near);
            }
        }
    }
}

/// The entries of a run, one each second at whichever engine the display hears.
struct Pump {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Pump {
    fn on(screen: &Screen) -> Self {
        let stop = Arc::<AtomicBool>::default();
        let (seen, stopped) = (Arc::clone(&screen.seen), Arc::clone(&stop));
        let thread = std::thread::spawn(move || {
            let mut name = [0; 8];
            name[..4].copy_from_slice(b"C000");
            for seq in 1.. {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let (line, claim) = match seq % 2 {
                    1 => ("SIGNIN 1 C000", (0, [0; 8])),
                    _ => ("SIGNOUT 1", (1, name)),
                };
                let request = parse_request(line, seq, claim.0, claim.1).unwrap();
                let mut bytes = Vec::new();
                dif::encode_request(&request, &mut bytes).unwrap();
                seen.lock().unwrap().entry = Some(bytes);
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The numbers of the entry requests in what the log of the engine in `folder` wrote itself, before the
/// record `below`; and, for a log that began from a state, the folder of the log before it and the first
/// record this one wrote. That folder is on the sender's disk, which on two guests is the other's.
pub(super) fn requests_own(folder: &Path, below: u64) -> (BTreeSet<u64>, Option<(PathBuf, u64)>) {
    let runtime = served_runtime(LoadVariant::Conus, true).unwrap();
    let adaptation = oa_regional_session::runtime::regional_adaptation_sha256(&runtime);
    let mut own = own_files(&folder.join("session.oalog"), &adaptation).unwrap();
    let mut held = BTreeSet::new();
    // A record the engine is writing ends the reading.
    while let Ok(Some((at, input))) = own.records.next_record() {
        if at >= below {
            break;
        }
        if let LogInput::EntryRequest(bytes) = input {
            held.insert(dif::decode_request(&bytes).unwrap().display_seq);
        }
    }
    let folder_of = |log: PathBuf| log.parent().map(Path::to_path_buf);
    let before = own.before.and_then(folder_of);
    (held, before.map(|folder| (folder, own.first.min(below))))
}

/// The number in the cell that is `at` cells past the one after `word`, in a line of a node.
fn cell(line: &str, word: &str, at: usize) -> Option<i64> {
    let mut cells = line.split('\t').skip_while(|cell| *cell != word).skip(1);
    cells.nth(at)?.parse().ok()
}

/// One run of the drill: a pair, its display and what has been found.
struct Run {
    two: Two,
    screen: Screen,
    _pump: Pump,
    /// The frames of the machines that have been started again.
    made: Vec<(i64, u64)>,
    /// The entries shown as accepted, and those of them a log did not hold.
    accepted: usize,
    lost: BTreeSet<u64>,
    /// With the display's cables slowed, the gaps are figures: they fail nothing.
    figure: bool,
    /// The switches after which the display took no picture.
    never: usize,
    /// The gaps in ms, by what was done.
    gaps: BTreeMap<&'static str, Vec<i64>>,
    /// What may not be: a finding is written, and the run goes on.
    findings: Vec<String>,
}

impl Run {
    fn found(&mut self, what: String) {
        say(format!("pair-drill\tFINDING\t{what}"));
        self.findings.push(what);
    }

    /// The pictures taken from `since` on: their place among all taken.
    fn taken_since(&self, since: usize) -> Vec<(u64, i64, u32)> {
        self.screen.taken().split_off(since)
    }

    /// The last picture of the old engine and the first of a new one after picture `since`, once there is
    /// one: of each its number and when it was taken.
    fn switched(&self, since: usize) -> Option<[(u64, i64); 2]> {
        let taken = self.screen.taken();
        let pairs = taken.windows(2).skip(since.saturating_sub(1));
        pairs
            .filter(|pair| pair[1].0 > pair[0].0 + NEW_ENGINE)
            .map(|pair| [(pair[0].0, pair[0].1), (pair[1].0, pair[1].1)])
            .next()
    }

    /// Does `act`, which loses or hands over the engine of `serving`, and waits for the display to take
    /// the other's picture.
    fn switch(&mut self, kind: &'static str, act: impl FnOnce(&mut Two)) -> i64 {
        let had = self.screen.taken().len();
        let done = wall_ms();
        act(&mut self.two);
        self.switch_from(kind, had, done)
    }

    /// Says where each machine stands when the display has not gone over.
    fn stuck(&self, done: i64) {
        for m in [1, 2] {
            let frames = self.two.frames(m);
            let after = frames.iter().filter(|frame| frame.1 > done).count();
            let last = frames.last().map_or(0, |frame| frame.1 - done);
            let lines = self.two.nodes[m - 1].iter().flat_map(Node::lines);
            let follows = lines.filter(|l| l.contains("\tfollows\t")).next_back();
            say(format!(
                "pair-drill\tSTUCK\tmachine {m}: {after} frames made since, the last at {last}; {follows:?}"
            ));
            let record = self.two.record(m);
            say(format!("pair-drill\tSTUCK\trecord {m}: {record:?}"));
        }
        let taken = self.screen.taken();
        let after = taken.iter().filter(|picture| picture.1 > done).count();
        say(format!(
            "pair-drill\tSTUCK\tthe display took {after} pictures since"
        ));
    }

    /// [`Run::switch`] for what was done at `done`, after `had` pictures. -1 when a figure's display took
    /// none of the other engine's.
    fn switch_from(&mut self, kind: &'static str, had: usize, done: i64) -> i64 {
        let began = Instant::now();
        while self.switched(had).is_none() {
            if began.elapsed() > NEVER_AFTER {
                self.stuck(done);
                if self.figure {
                    self.never += 1;
                    return -1;
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let switched = self.switched(had);
        assert!(switched.is_some(), "{kind}: the display did not go over");
        let [old, new] = switched.unwrap();
        // When each was made and taken, from what was done: whether an engine or the way to the display
        // was the slower.
        let frames = [1, 2].iter().flat_map(|m| self.two.frames(*m));
        let made: BTreeMap<u64, i64> = frames
            .chain(self.made.iter().map(|(ms, number)| (*number, *ms)))
            .collect();
        let when = |number| made.get(&number).map_or(0, |ms| ms - done);
        say(format!(
            "pair-drill\t{kind}\tthe old engine's last made {} taken {}, the new one's first made {} taken {}",
            when(old.0),
            old.1 - done,
            when(new.0),
            new.1 - done
        ));
        self.took(kind, done, (old.0, new.0));
        let gap = new.1 - old.1;
        self.gaps.entry(kind).or_default().push(gap);
        if gap >= SWITCH_LIMIT && !self.figure {
            self.found(format!("{kind}: a gap of {gap} ms"));
        }
        gap
    }

    /// Where the standby stood when it took the session, in seconds after the last picture's, and when
    /// it then stepped its first cutoffs.
    fn took(&mut self, kind: &str, done: i64, (old, new): (u64, u64)) {
        let said = [1, 2].map(|m| {
            let node = self.two.node(m);
            (node.lines(), node.ahead.load(Ordering::SeqCst) + done)
        });
        let second = |number: u64| {
            let lines = said.iter().flat_map(|(lines, _)| lines);
            let mut made =
                lines.filter(|line| cell(line, "frame", 0) == i64::try_from(number).ok());
            cell(made.next()?, "frame", 1)
        };
        let takes = said.iter().filter_map(|(lines, zero)| {
            let at = lines.iter().rposition(|line| line.contains("\ttaken\t"))?;
            let taken = lines[at].rsplit('\t').next()?.parse::<i64>().ok()? - zero;
            (taken >= 0).then_some((lines, *zero, at, taken))
        });
        let Some((lines, zero, at, taken)) = takes.max_by_key(|take| take.3) else {
            return;
        };
        let applied = lines[..at].iter().rev();
        let applied = applied.filter_map(|line| cell(line, "follows", 0)).next();
        let shown = second(old);
        let after = |second: Option<i64>| second.zip(shown).map(|(second, shown)| second - shown);
        let steps: Vec<i64> = (lines[at..].iter())
            .filter_map(|line| cell(line, "step", 0))
            .map(|step| step - zero - taken)
            .collect();
        say(format!(
            "pair-drill\t{kind}\tapplied {:?} and first picture {:?} seconds after the last picture's; \
             taken {taken}, steps after it began {steps:?}",
            after(applied),
            after(second(new))
        ));
    }

    /// Serves for five minutes with nothing done, and says how long after its second each frame of the
    /// engine that serves was made, and what its calls on the disk took.
    fn tried(&mut self) {
        let serving = self.two.pair();
        std::thread::sleep(Duration::from_secs(300));
        assert_eq!(self.two.pair(), serving, "a switch");
        let lines = self.two.node(serving).lines();
        let mut late: Vec<i64> = (lines.iter())
            // The feed's cutoffs are at whole seconds of the guest's clock.
            .filter_map(|line| Some(cell(line, "frame", 2)? % 1000))
            .skip(30)
            .collect();
        late.sort_unstable();
        let at = |percent: usize| late[(late.len() - 1) * percent / 100];
        let calls = lines
            .iter()
            .rev()
            .find(|line| line.contains("\tcalls\ttimes\t"));
        say(format!(
            "pair-drill\tTRIES\twithout: {}\tframes {} made p50 {} p99 {} worst {} ms after their second\t{calls:?}",
            std::env::var_os("OA_NO_DISK_TRIES").is_some(),
            late.len(),
            at(50),
            at(99),
            at(100)
        ));
    }

    /// Does `act` and mends it after [`CUT_FOR`]: no switch is due, nor a gap over 2 s.
    fn still(&mut self, kind: &'static str, act: impl Fn(&Two, bool)) {
        let had = self.screen.taken().len();
        act(&self.two, true);
        std::thread::sleep(CUT_FOR);
        act(&self.two, false);
        std::thread::sleep(Duration::from_secs(3));
        let taken = self.taken_since(had.saturating_sub(1));
        let gap = taken.windows(2).map(|p| p[1].1 - p[0].1).max();
        let since = taken.last().map_or(0, |last| wall_ms() - last.1);
        let gap = gap.unwrap_or(0).max(since);
        self.gaps.entry(kind).or_default().push(gap);
        if self.switched(had).is_some() {
            self.found(format!("{kind}: it switched"));
        }
        if gap > STILL_LIMIT {
            self.found(format!("{kind}: a gap of {gap} ms with no switch due"));
        }
    }

    /// The machine `lost` is gone whole: its processes and its cables in one moment. A guest is cut off
    /// its power.
    fn lose(&mut self, lost: usize) {
        self.two.node(lost).lose();
        if self.two.guests().is_none() {
            for to in [3 - lost, WITNESS, DISPLAYS] {
                Nets::cut(lost, to, true);
            }
        }
        let frames = self.two.frames(lost).into_iter();
        self.made.extend(frames.map(|(number, ms)| (ms, number)));
        self.two.nodes[lost - 1] = None;
    }

    /// The machine `lost` starts again, with its cables, as after a new start of the computer.
    fn back(&mut self, lost: usize) {
        // A guest does itself what a new start of its computer does.
        if self.two.guests().is_none() {
            for to in [3 - lost, WITNESS, DISPLAYS] {
                Nets::cut(lost, to, false);
            }
            self.two.started_again(lost);
        }
        self.two.start(lost, false);
    }

    /// Waits until the pair is whole again, and then looks for what was accepted in what the machine that
    /// serves holds.
    fn whole(&mut self, kind: &'static str, n: usize, gap: i64) {
        let began = Instant::now();
        let serving = self.two.pair();
        let back = began.elapsed().as_secs();
        say(format!(
            "pair-drill\t{kind}\t{n}\tgap {gap} ms\twhole again after {back} s\tmachine {serving} serves"
        ));
        let accepted: BTreeSet<u64> = {
            let seen = self.screen.seen.lock().unwrap();
            let of = seen.results.iter().filter(|r| r.1 == dif::ENTRY_ACCEPTED);
            of.map(|r| r.0).collect()
        };
        self.accepted = accepted.len();
        let held = self.two.held(serving);
        let lost = accepted.difference(&held);
        let new: Vec<u64> = lost.filter(|s| !self.lost.contains(s)).copied().collect();
        if !new.is_empty() {
            self.lost.extend(&new);
            self.found(format!("{kind} {n}: accepted entries not held: {new:?}"));
        }
    }

    /// The engine that serves is stopped as a process, or aborts.
    fn signalled(&mut self, kind: &'static str, how: &str) -> i64 {
        let serving = self.two.pair();
        let process = self.two.engine(serving);
        self.switch(kind, |two| two.signalled(serving, how, &process))
    }

    /// The guest that serves is stopped whole, and let go [`CUT_FOR`] later: the other serves, and what
    /// was stopped makes no frame after the other's.
    fn paused(&mut self) -> i64 {
        let serving = self.two.pair();
        let machine = self.two.node(serving).supervisor.id().to_string();
        let held = Instant::now();
        let gap = self.switch("paused", |_| assert!(signal("-STOP", &machine)));
        std::thread::sleep(CUT_FOR.saturating_sub(held.elapsed()));
        assert!(signal("-CONT", &machine));
        gap
    }

    /// The disk of the guest that serves takes nothing for [`CUT_FOR`]: its engine gives its place up
    /// and the other serves. (An order to switch away from such a disk has no kind here yet.)
    fn frozen(&mut self) -> i64 {
        let serving = self.two.pair();
        let held = Instant::now();
        let from = [1, 2].map(|m| self.two.node(m).lines().len());
        let had = self.screen.taken().len();
        let done = wall_ms();
        self.two.guests().unwrap().freeze(serving, true);
        let froze = wall_ms() - done;
        let gap = self.switch_from("disk frozen", had, done);
        self.apart(serving, (had, done, froze), from);
        std::thread::sleep(CUT_FOR.saturating_sub(held.elapsed()));
        self.two.guests().unwrap().freeze(serving, false);
        gap
    }

    /// What the time of one switch from a stopped disk went into, in ms from the freeze: from the lines
    /// each machine has said since it had said `from`.
    fn apart(&mut self, serving: usize, at: (usize, i64, i64), from: [usize; 2]) {
        let (had, done, froze) = at;
        let [old, new] = self.switched(had).unwrap();
        let said = [serving, 3 - serving].map(|m| {
            let node = self.two.node(m);
            let ahead = node.ahead.load(Ordering::SeqCst);
            (node.lines().split_off(from[m - 1]), ahead + done)
        });
        let stamp = |of: usize, word: &str| {
            let (lines, zero) = &said[of];
            let line = lines.iter().position(|line| line.contains(word))?;
            let ms: i64 = lines[line].rsplit('\t').next()?.parse().ok()?;
            Some((line, ms - zero))
        };
        let gave = stamp(0, "\tDISK STUCK\t");
        let taken = stamp(1, "\ttaken\t").map(|taken| taken.1);
        let ran = said[0].0.iter().find_map(|line| {
            let (_, ran) = line.split_once("a call has run ")?;
            ran.strip_suffix(" ms")?.parse::<i64>().ok()
        });
        let killed = (said[0].0.iter()).position(|line| line.contains("is silent and is ended"));
        let first = match (gave, killed) {
            (Some((gave, _)), Some(killed)) if killed < gave => "the supervisor's kill",
            (Some(_), _) => "the give-up",
            (None, Some(_)) => "the supervisor's kill",
            (None, None) => "neither",
        };
        // The seconds of the session: of the last picture the display had, of the last the old engine made,
        // of the last cutoff the standby had applied from the log when it took, and of the first picture.
        let frames = [serving, 3 - serving].map(|m| self.two.node(m).lines());
        let second = |of: usize, number: u64| {
            let made = |line: &&String| cell(line, "frame", 0) == i64::try_from(number).ok();
            cell(frames[of].iter().find(made)?, "frame", 1)
        };
        let shown = second(0, old.0);
        let after = |second: Option<i64>| second.zip(shown).map(|(second, shown)| second - shown);
        let made = frames[0]
            .iter()
            .rev()
            .find_map(|line| cell(line, "frame", 1));
        let takes = said[1].0.iter().position(|line| line.contains("\ttaken\t"));
        let before = &said[1].0[..takes.unwrap_or(0)];
        let applied = before
            .iter()
            .rev()
            .find_map(|line| cell(line, "follows", 0));
        say(format!(
            "pair-drill\tSECONDS\tafter the last picture's: the old engine made up to {:?}, the standby had \
             applied {:?}, its first picture is of {:?}",
            after(made),
            after(applied),
            after(second(1, new.0))
        ));
        let zero = said[1].1;
        let steps: Vec<i64> = (said[1].0.iter())
            .filter_map(|line| cell(line, "step", 0))
            .zip(std::iter::repeat(taken))
            .filter_map(|(step, taken)| Some(step - zero - taken?))
            .collect();
        say(format!(
            "pair-drill\tSTEPS\tafter the take, ms, each began: {steps:?}"
        ));
        let gave = gave.map(|gave| gave.1);
        let began = gave.zip(ran).map(|(gave, ran)| gave - ran);
        say(format!(
            "pair-drill\tFROZEN\tmachine {serving}\tfreeze returned {froze}\tlast picture {}\tcall began {began:?}\t\
             gave up {gave:?} after {ran:?}\ttaken {taken:?}\tfirst picture {}\tfirst: {first}",
            old.1 - done,
            new.1 - done
        ));
    }

    /// The disk of the guest that serves takes nothing, and what both guests' threads wait in is written
    /// down 1.5, 3, 5 and 20 s after: for a look at why the other did or did not serve.
    fn stick(&mut self) {
        let serving = self.two.pair();
        let had = self.screen.taken().len();
        let done = wall_ms();
        self.two.guests().unwrap().freeze(serving, true);
        for after in [1_500, 3_000, 5_000, 20_000] {
            let waits = u64::try_from(done + after - wall_ms()).unwrap_or(0);
            std::thread::sleep(Duration::from_millis(waits));
            for m in [serving, 3 - serving] {
                let guests = self.two.guests().unwrap();
                for line in guests.ask(m, "threads", Duration::from_secs(10)) {
                    say(format!(
                        "pair-drill\tTHREADS\t{after} ms\tmachine {m}\t{line}"
                    ));
                }
            }
        }
        let taken = self.screen.taken();
        let since = taken.iter().filter(|picture| picture.1 > done).count();
        say(format!(
            "pair-drill\tFIGURE\tdisk of machine {serving} stopped: gone over {}, {since} pictures since",
            self.switched(had).is_some()
        ));
        for m in [1, 2] {
            let lines = self.two.node(m).lines();
            let of = lines
                .iter()
                .filter(|l| !l.contains("\tframe\t") && !l.contains("\tfollows\t"));
            of.for_each(|line| say(format!("pair-drill\tSAID\tmachine {m}: {line}")));
        }
        self.stuck(done);
        self.two.guests().unwrap().freeze(serving, false);
        // What its seat was writing when the disk stopped.
        std::thread::sleep(Duration::from_secs(2));
        let guests = self.two.guests().unwrap();
        let part = guests.ask(serving, "part", Duration::from_secs(10));
        say(format!(
            "pair-drill\tFIGURE\tthe record machine {serving} was writing: {part:?}"
        ));
    }

    /// Ordered switches both ways while the clock of one guest runs 200 ppm fast: the rule measures each
    /// time on one clock only, so it changes nothing.
    fn clock(&mut self, n: usize) {
        let fast = 1 + n % 2;
        let rate = |two: &Two, ppm: i64| {
            let what = format!("clock {}", ppm * 65_536);
            two.guests()
                .unwrap()
                .ask(fast, &what, Duration::from_secs(5));
        };
        rate(&self.two, 200);
        for way in 0..2 {
            let gap = self.ordered("fast clock, ordered");
            self.whole("fast clock, ordered", 2 * n + way, gap);
        }
        rate(&self.two, 0);
    }

    /// How far each guest's clock is from the host's, by which the frames of the two are put in order.
    fn clocks(&self) {
        if let Some(guests) = self.two.guests() {
            let ahead = [1, 2].map(|m| guests.ahead(m));
            say(format!(
                "pair-drill\tFIGURE\tthe guests' clocks ahead of the host's, ms: {ahead:?}"
            ));
        }
    }

    /// Does what `kind` names, `times` times, and after each the pair is whole again.
    fn does(&mut self, kind: &str, times: usize) {
        for n in 0..times {
            let (name, gap) = match kind {
                "lost" => ("lost", self.lost("lost")),
                "killed" => ("killed", self.signalled("killed", "-KILL")),
                "hang" => ("hang", self.signalled("hang", "-STOP")),
                "abort" => ("abort", self.signalled("abort", "-ABRT")),
                "cut" => ("cut off", self.cut_off()),
                "order" => ("ordered", self.ordered("ordered")),
                "paused" => ("paused", self.paused()),
                "frozen" => ("disk frozen", self.frozen()),
                "past" => ("past", self.past()),
                "clock" => return (0..times / 2).for_each(|n| self.clock(n)),
                other => return assert!(other.is_empty(), "OA_PAIR_KIND {other}"),
            };
            self.whole(name, n + 1, gap);
        }
    }

    fn lost(&mut self, kind: &'static str) -> i64 {
        let serving = self.two.pair();
        let had = self.screen.taken().len();
        let done = wall_ms();
        self.lose(serving);
        let gap = self.switch_from(kind, had, done);
        self.back(serving);
        gap
    }

    /// The engine that serves is cut from the other and the witness, and not from the display.
    fn cut_off(&mut self) -> i64 {
        let serving = self.two.pair();
        let other = 3 - serving;
        let cut = |two: &Two, cut| {
            two.cut(serving, other, cut);
            two.cut(serving, WITNESS, cut);
        };
        let gap = self.switch("cut off", |two| cut(two, true));
        // It has stopped by itself: what it said of its frames ends before the other's begin.
        std::thread::sleep(Duration::from_secs(3));
        let old = self.two.last_frame(serving);
        if wall_ms() - old < 2_500 {
            self.found("cut off: the engine cut off still makes frames".to_owned());
        }
        cut(&self.two, false);
        gap
    }

    fn ordered(&mut self, kind: &'static str) -> i64 {
        let serving = self.two.pair();
        self.switch(kind, |two| two.node(serving).tell("switch"))
    }

    /// The witness lost, then the machine that serves, then the order at the other: the time from its
    /// second line to the first picture.
    fn past(&mut self) -> i64 {
        let serving = self.two.pair();
        let other = 3 - serving;
        let witness = |two: &Two, cut| [1, 2].iter().for_each(|m| two.cut(*m, WITNESS, cut));
        witness(&self.two, true);
        within("ALONE", BACK, || self.two.record_says(serving, "alone 1"));
        self.lose(serving);
        self.two.would(other);
        let had = self.screen.taken().len();
        let typed = wall_ms();
        self.two.node(other).tell(&format!("serve past {serving}"));
        within("a picture after the order", WHOLE_WITHIN, || {
            self.switched(had).is_some()
        });
        let first = self.screen.taken();
        let new = first.windows(2).skip(had.saturating_sub(1));
        let at = new
            .filter(|p| p[1].0 > p[0].0 + NEW_ENGINE)
            .map(|p| p[1].1)
            .next();
        let after = at.unwrap_or(typed) - typed;
        self.gaps.entry("past").or_default().push(after);
        witness(&self.two, false);
        self.back(serving);
        after
    }

    /// Each cable between the machines and the witness cut alone, and the witness lost: no switch.
    fn cables(&mut self, times: usize) {
        let cables: [(&'static str, &[(usize, usize)]); 4] = [
            ("cable 1-2", &[(1, 2)]),
            ("cable 1-w", &[(1, WITNESS)]),
            ("cable 2-w", &[(2, WITNESS)]),
            ("witness lost", &[(1, WITNESS), (2, WITNESS)]),
        ];
        for (kind, of) in cables {
            for n in 1..=times {
                self.two.pair();
                self.still(kind, |two, cut| {
                    of.iter().for_each(|(a, b)| two.cut(*a, *b, cut));
                });
                self.whole(kind, n, self.gaps[kind][n - 1]);
            }
        }
    }

    /// Two ordered switches and two losses with slow cables, in `displays` the display's too: a new copy
    /// takes ever longer to fetch a young log over a slow cable, so more are in more runs.
    fn slow_round(&mut self, displays: bool) {
        self.figure = displays;
        if displays {
            say("pair-drill\tFIGURE ONLY\tthe display's cables are slowed too: no gap fails this run".into());
        }
        Nets::slow(true, displays);
        for n in 1..=2 {
            let gap = self.ordered("slow, ordered");
            self.whole("slow, ordered", n, gap);
            let gap = self.lost("slow, lost");
            self.whole("slow, lost", n, gap);
        }
        Nets::slow(false, displays);
    }

    /// Whether a display takes every picture over a cable of `mbit` Mbit/s, for 5 minutes.
    fn needs(&mut self, mbit: u32) {
        let serving = self.two.pair();
        // The clip's picture grows for its first minutes.
        std::thread::sleep(Duration::from_secs(180));
        Nets::narrow(mbit);
        std::thread::sleep(Duration::from_secs(30));
        let from = wall_ms();
        std::thread::sleep(Duration::from_secs(300));
        let to = wall_ms();
        std::thread::sleep(Duration::from_secs(10));
        let frames = self.two.frames(serving).into_iter();
        let made: BTreeSet<u64> = frames
            .filter(|frame| frame.1 >= from && frame.1 < to)
            .map(|frame| frame.0)
            .collect();
        let taken = self.screen.taken();
        let of = taken.iter().filter(|picture| made.contains(&picture.0));
        let (taken, dropped) = of.fold((0, 0), |(n, d), p| (n + 1, d + u64::from(p.2)));
        let (bytes, tracks) = self.screen.seen.lock().unwrap().largest;
        let refused = u64::try_from(made.len())
            .unwrap()
            .saturating_sub(taken + dropped);
        say(format!(
            "pair-drill\tFIGURE\tneed\t{mbit} Mbit/s\tpictures made {}, taken {taken}, dropped by the engine {dropped}, refused by the display {refused}\tthe largest {bytes} bytes, {tracks} aircraft",
            made.len()
        ));
    }

    /// The files of the log of the engine that serves, with the age of the session: what a new copy fetches
    /// is of these.
    fn files(&mut self) {
        let serving = self.two.pair();
        let age = wall_ms() / 1_000 - self.two.from.parse::<i64>().unwrap();
        for entry in std::fs::read_dir(self.two.life(serving)).unwrap() {
            let entry = entry.unwrap();
            let (name, length) = (entry.file_name(), entry.metadata().unwrap().len());
            say(format!("pair-drill\tFILE\t{age} s\t{name:?}\t{length}"));
        }
    }

    /// What never may be, looked for over the whole run, and the figures.
    /// Prints how many sounds the display was never given, of those how many had their alert listed
    /// in the next picture taken, and how many it was given twice, of those due in the seconds it was
    /// shown.
    fn sounds_said(&self, reference: &BTreeMap<i64, Picture>) {
        let seen = self.screen.seen.lock().unwrap();
        let (shown, listed) = (seen.sounds.clone(), seen.alerts.clone());
        drop(seen);
        let seconds = shown.iter().map(|(second, _)| *second);
        let (first, last) = (seconds.clone().min().unwrap(), seconds.max().unwrap());
        let had: BTreeSet<_> = shown.iter().flat_map(|(_, sounds)| sounds).collect();
        let mut never = BTreeMap::new();
        for (&second, of) in reference.range(first..=last) {
            for sound in of.sounds.iter().filter(|sound| !had.contains(sound)) {
                never.insert(*sound, second);
            }
        }
        let standing = never.iter().filter(|(sound, due)| {
            let next = listed.iter().find(|(second, _)| second > *due);
            next.is_some_and(|(_, alerts)| alerts.contains(*sound))
        });
        let twice = given_twice(shown.iter().map(|(s, sounds)| (*s, sounds)), reference);
        say(format!(
            "pair-drill\tFIGURE\tsounds never given {}\tof them the alert still listed {}\tgiven twice {twice}",
            never.len(),
            standing.count()
        ));
    }

    fn judged(mut self, clip: &Path) {
        if self.two.guests().is_none() {
            self.files();
        }
        self.clocks();
        std::thread::sleep(Duration::from_secs(2));
        let mut made = self.made.clone();
        for m in [1, 2] {
            made.extend(
                self.two
                    .frames(m)
                    .into_iter()
                    .map(|(number, ms)| (ms, number)),
            );
        }
        made.sort_unstable();
        made.dedup();
        let two_served = made.windows(2).filter(|p| p[0].1 >= p[1].1).count();
        if two_served > 0 {
            self.found(format!("two served {two_served} times"));
        }
        let older = self.screen.taken();
        let older = older.windows(2).filter(|p| p[0].0 >= p[1].0).count();
        if older > 0 {
            self.found(format!("{older} older pictures were taken"));
        }
        let shown = self.screen.seen.lock().unwrap().alerts.clone();
        let seconds = shown.iter().map(|(second, _)| *second);
        let (first, last) = (seconds.clone().min().unwrap(), seconds.max().unwrap());
        // The clip's cutoffs are a second apart, and it has an hour of them.
        let ran = wall_ms() / 1_000 - self.two.from.parse::<i64>().unwrap() + 60;
        let count = u32::try_from(ran.min(i64::from(3_590 - FROM_S))).unwrap();
        say(format!(
            "pair-drill\tshown the seconds {first} to {last}, judged {count} from {FROM_S}"
        ));
        let reference = uninterrupted(clip, FROM_S, count);
        let judged = shown.iter().filter_map(|(second, alerts)| {
            let of = reference.get(second)?;
            Some((second, alerts == &of.alerts))
        });
        let (mut frames, mut differed) = (0, Vec::new());
        for (second, same) in judged {
            frames += 1;
            if !same {
                differed.push(*second);
            }
        }
        if !differed.is_empty() {
            let few = &differed[..differed.len().min(10)];
            self.found(format!(
                "the alerts differed at {} seconds: {few:?}",
                differed.len()
            ));
        }
        self.sounds_said(&reference);
        for (kind, gaps) in &mut self.gaps {
            gaps.sort_unstable();
            say(format!(
                "pair-drill\tFIGURE\t{kind}\tof {}\tleast {}\tmiddle {}\tworst {} ms",
                gaps.len(),
                gaps[0],
                gaps[gaps.len() / 2],
                gaps[gaps.len() - 1]
            ));
        }
        let (bytes, tracks) = self.screen.seen.lock().unwrap().largest;
        say(format!(
            "pair-drill\tthe largest picture {bytes} bytes, {tracks} aircraft"
        ));
        if self.figure {
            say(format!(
                "pair-drill\tFIGURE\tswitches with no picture in {} s: {}",
                NEVER_AFTER.as_secs(),
                self.never
            ));
        }
        say(format!(
            "pair-drill\tFIGURE\tentries lost {} of {}\ttimes two served {two_served}\tframes with other alerts {} of {frames}",
            self.lost.len(),
            self.accepted,
            differed.len()
        ));
        assert_eq!(self.findings, Vec::<String>::new());
        let entered = self.figure || self.accepted > 0;
        assert!(frames > 0 && entered, "nothing was judged");
    }
}

// Derivation: each thing the table of the drill names, as often as it says, and after each the pair is whole
// again. The display, the frames both engines said they made, the logs and a run nobody interrupts judge.
// REQ: OA-REG-140, OA-REG-144, OA-DIF-065
#[test]
#[ignore = "needs root and network namespaces: measure.yml, view_ranges=pair-drill"]
fn the_pair_drill() {
    let clip = PathBuf::from(std::env::var("OA_DRILL_CLIP").expect("OA_DRILL_CLIP"));
    let given = std::env::var("OA_PAIR_KIND").expect("OA_PAIR_KIND");
    let name = given.trim_end_matches(|c: char| c.is_ascii_digit());
    let (kind, number) = (name.trim_end_matches('-'), &given[name.len()..]);
    let guests = std::env::var_os("OA_GUESTS").is_some();
    let nets = Nets::made(clip.clone(), guests);
    let mut two = Two::wired(&format!("drill-{given}"), Some(nets));
    let began =
        UNIX_EPOCH.elapsed().unwrap().as_secs() + if guests { GUEST_LEAD_S } else { LEAD_S };
    two.from = began.to_string();
    two.start(1, true);
    within("the session begins", 5 * BACK, || two.serving() == Some(1));
    two.start(2, false);
    two.pair();
    let screen = Screen::on(&two);
    let pump = Pump::on(&screen);
    let mut run = Run {
        two,
        screen,
        _pump: pump,
        made: Vec::new(),
        figure: false,
        never: 0,
        accepted: 0,
        lost: BTreeSet::new(),
        gaps: BTreeMap::new(),
        findings: Vec::new(),
    };
    run.clocks();
    match kind {
        "lost" => run.does(kind, 25),
        "order" => run.does(kind, if guests { 30 } else { 25 }),
        "killed" | "hang" | "abort" | "cut" => run.does(kind, 15),
        "paused" | "frozen" | "clock" if guests => run.does(kind, 10),
        "stick" if guests => return run.stick(),
        "tries" if guests => return run.tried(),
        "short" => ["order", "killed", "lost"]
            .iter()
            .for_each(|kind| run.does(kind, 1)),
        "round" => ["order", "killed", "lost", "frozen"]
            .iter()
            .for_each(|kind| run.does(kind, 1)),
        "cables" => run.cables(if guests { 2 } else { 10 }),
        "slow" => run.slow_round(false),
        "slow-display" => run.slow_round(true),
        "need" => {
            run.needs(number.parse().unwrap());
            run.whole("need", 1, 0);
        }
        "past" => run.does(kind, 5),
        other => assert!(other.is_empty(), "OA_PAIR_KIND {other}"),
    }
    run.judged(&clip);
}

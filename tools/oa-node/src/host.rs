//! Runs a node (shell): one thread owns the state machine, gives it one event at a time and carries out
//! what it asks. A finished sync goes first, then the timer, then the feed, then one message of the peer
//! whose turn it is. A disk that hangs therefore stops what must be on the disk first, and a peer that
//! floods its own messages, and neither the node's step.
//!
//! The node's own checkpoints are written to the file of checkpoints when the machine asks for them to be
//! sent, with the network off too: each was made durable before that.

use crate::clock::Clock;
use crate::disk::{Disk, Done, Job};
use crate::link::Link;
use crate::marks::Marks;
use crate::recording::Recording;
use crate::{config::Settings, NETWORK, NOTICE};
use oa_node_check::checkpoint_file::{line, LANE, LIVE};
use oa_node_check::machine::{
    origin_of, Action, Bugs, Config, Event, LaneKind, Machine, Message, Notice, Phase, KEEP_WINDOWS,
};
use oa_node_check::sim::real::{RealEngine, Refusals};
use oa_node_check::EventLeaf;
use oa_record::{window_number, CheckpointBody, SHADOW_MATCHES};
use oa_regional_session::input_log::LogInput;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the node says how it stands.
const SAY_EVERY: Duration = Duration::from_secs(10);
/// How long a sync may take before the node says that the disk does not answer.
const SLOW: Duration = Duration::from_secs(10);

/// What a folder's files held when the node was started.
// A7.2: cold struct, size guard waived: one per process
pub struct Past {
    pub fresh: bool,
    pub log: Vec<u8>,
    pub marks: Vec<u8>,
    pub lines: String,
}

/// A node that runs.
// A7.2: cold struct, size guard waived: one per process
pub struct Host {
    machine: Machine<RealEngine>,
    disk: Disk,
    /// The links to the peers, when the network is on.
    link: Option<Link>,
    /// The longest the machine took for one event since the start, its answers sent and written.
    longest: Duration,
    clock: Clock,
    first_window: u64,
    feed: VecDeque<(i64, LogInput)>,
    refusals: Arc<Refusals>,
    /// When the machine's timer runs out.
    tick_at: Option<Duration>,
    /// Syncs asked for and not done, with the time each was.
    syncs: VecDeque<(u64, Duration)>,
    slow: bool,
    /// The last line written for each checkpoint still in the node's memory.
    told: BTreeMap<(LaneKind, u64), String>,
    says: Vec<String>,
    say_at: Duration,
}

/// The first window a recording has a cutoff in, which every node of it begins with.
pub fn first_window(recording: &Recording) -> Result<u64, String> {
    let first = recording.cutoffs.front().map(|(at, _)| *at);
    first
        .and_then(window_number)
        .ok_or_else(|| "the recording has no first window".into())
}

/// The text that says which node a folder's files are of.
pub fn identity(settings: &Settings, first_window: u64) -> String {
    format!(
        "oa-node 1\n{NOTICE}\nnetwork {NETWORK}\nmember {} of {}\nfirst window {first_window}\n",
        settings.member, settings.members
    )
}

/// What `member` says first on a link: two nodes of other networks, or of another version of the
/// messages, do not go on.
fn hello(settings: &Settings, member: usize, first_window: u64) -> String {
    let members = settings.members;
    format!("oa-node link 1\n{NETWORK}\n{member} of {members}\nfirst window {first_window}\n")
}

fn lane_name(lane: LaneKind) -> &'static str {
    match lane {
        LaneKind::Live => LIVE,
        LaneKind::Compare => LANE,
    }
}

/// The checkpoint a line of the file is of.
fn key_of(line: &str) -> Option<(LaneKind, u64)> {
    let mut words = line.split(' ');
    let lane = match words.next()? {
        LIVE => LaneKind::Live,
        LANE => LaneKind::Compare,
        _ => return None,
    };
    Some((lane, words.next()?.parse().ok()?))
}

impl Host {
    /// A node on what its files held. The cutoffs from before now are not taken: the node was not
    /// there to receive them.
    pub fn start(
        settings: &Settings,
        clock: Clock,
        mut recording: Recording,
        past: Past,
        disk: Disk,
        up: Duration,
    ) -> Result<Self, String> {
        let first_window = first_window(&recording)?;
        let refusals = Arc::new(Refusals::default());
        let origin = origin_of(settings.member);
        let engine = RealEngine::new(&origin, &recording.setup, Arc::clone(&refusals))?;
        let config = Config {
            id: settings.member,
            members: settings.members,
            first_window,
            shadow_required: SHADOW_MATCHES,
            keep_windows: KEEP_WINDOWS,
            bugs: Bugs::none(),
        };
        let now = clock.at_ns(up);
        let missed = recording.cutoffs.iter().take_while(|(at, _)| *at < now);
        let missed = missed.count();
        recording.cutoffs.drain(..missed);
        let mut told = BTreeMap::new();
        for line in past.lines.lines() {
            if let Some(key) = key_of(line) {
                told.insert(key, format!("{line}\n"));
            }
        }
        let mut host = Self {
            machine: Machine::new(config, engine, Arc::new(Marks))?,
            disk,
            link: None,
            longest: Duration::ZERO,
            clock,
            first_window,
            feed: recording.cutoffs,
            refusals,
            tick_at: None,
            syncs: VecDeque::new(),
            slow: false,
            told,
            says: Vec::new(),
            say_at: up + SAY_EVERY,
        };
        if let Some(ends) = &settings.network {
            let hello = |member| hello(settings, member, first_window);
            let (folder, wake) = (&settings.directory, &host.disk.wake);
            let link = Link::start(ends, folder, hello, settings.member, settings.rate, wake);
            host.link = Some(link.map_err(|e| format!("the links: {e}"))?);
        }
        let network = host.network();
        host.says.push(network);
        if missed > 0 {
            host.says.push(format!(
                "{missed} SECONDS OF THE RECORDING WERE OVER BEFORE THE START AND ARE NOT TAKEN."
            ));
        }
        let read = past.log.len();
        // The host's power is not read by this program: the node is told it is on mains.
        host.handle(
            up,
            Event::Start {
                fresh: past.fresh,
                log: past.log,
                marks: past.marks,
                revoked: Vec::new(),
                on_mains: true,
                runtime_left_s: 0,
            },
        )?;
        host.longest = Duration::ZERO;
        if !past.fresh && read == 0 {
            host.says.push(
                "NO LOG: THE RECORD IS TAKEN FROM THE PEERS AND REPLAYED FROM THE FIRST WINDOW, NOT FROM A CHECKPOINT."
                    .into(),
            );
        } else if !past.fresh {
            host.say_made_again(read);
        }
        Ok(host)
    }

    /// Says how the checkpoints the node made again from its log stand to those it had written.
    fn say_made_again(&mut self, read: usize) {
        let (mut same, mut other) = (0, 0);
        for ((lane, window), before) in &self.told {
            let made = self.machine.own_checkpoint(*lane, *window);
            match made.map(|body| line(lane_name(*lane), body) == *before) {
                Some(true) => same += 1,
                Some(false) => other += 1,
                None => {}
            }
        }
        self.says.push(format!(
            "LOG READ BACK, {read} BYTES: {same} CHECKPOINTS MADE AGAIN ARE THE SAME BYTES, {other} ARE NOT."
        ));
    }

    /// Runs the node until something stops it, and gives each line it says to `say`.
    pub fn run(&mut self, start: Instant, mut say: impl FnMut(String)) -> String {
        loop {
            let up = start.elapsed();
            let turned = self.turn(up);
            for words in self.said(up) {
                say(words);
            }
            let wait = match turned {
                Ok(wait) => wait,
                Err(why) => return why,
            };
            let done = match self.disk.done.recv_timeout(wait) {
                Ok(done) => self.finished(start.elapsed(), done),
                Err(_) => Ok(()),
            };
            if let Err(why) = done {
                return why;
            }
        }
    }

    /// What the node says since it was last asked, each line with what the traffic is.
    pub fn said(&mut self, up: Duration) -> Vec<String> {
        let clock = self.clock.words(up);
        let says = std::mem::take(&mut self.says);
        says.iter()
            .map(|words| format!("{NOTICE} {clock} {words}"))
            .collect()
    }

    /// Gives the machine what is due at `up`, and says how long nothing more is. An error stops the node.
    pub fn turn(&mut self, up: Duration) -> Result<Duration, String> {
        let gone = self.disk.gone();
        while let Ok(done) = self.disk.done.try_recv() {
            self.finished(up, done)?;
        }
        if gone {
            return Err("THE DISK THREAD IS GONE.".into());
        }
        if self.tick_at.is_some_and(|at| at <= up) {
            self.tick_at = None;
            self.handle(up, Event::Tick)?;
        }
        let now = self.clock.at_ns(up);
        if self.feed.front().is_some_and(|(at, _)| *at <= now) {
            if let Some((_, input)) = self.feed.pop_front() {
                self.handle(up, Event::Feed(input))?;
            }
        }
        if let Some((from, message)) = self.link.as_mut().and_then(Link::take) {
            self.handle(up, Event::Message { from, message })?;
        }
        self.watch_disk(up)?;
        if self.say_at <= up {
            self.say_at = up + SAY_EVERY;
            let stand = self.stand();
            self.says.push(stand);
        }
        let mut next = self.say_at.saturating_sub(up);
        if let Some(at) = self.tick_at {
            next = next.min(at.saturating_sub(up));
        }
        if let Some((at, _)) = self.feed.front() {
            next = next.min(self.clock.until(*at, up));
        }
        if self.link.as_ref().is_some_and(Link::waiting) {
            next = Duration::ZERO;
        }
        Ok(next)
    }

    fn network(&self) -> String {
        let Some(link) = &self.link else {
            return "NODE NETWORK OFF.".into();
        };
        let (peers, open, lost) = link.stand();
        format!("NODE NETWORK ON: {open} OF {peers} LINKS OPEN, {lost} MESSAGES NOT SENT.")
    }

    /// How the node stands.
    fn stand(&self) -> String {
        format!(
            "{} {} WINDOWS COMPUTED. {} CUTOFFS REFUSED BY THE ENGINE. {} BYTES WAIT FOR THE DISK. LONGEST STEP {} MS.",
            self.network(),
            self.machine.next_window().saturating_sub(self.first_window),
            self.refusals.counts().cutoffs_refused,
            self.disk.waiting(),
            self.longest.as_millis()
        )
    }

    fn watch_disk(&mut self, up: Duration) -> Result<(), String> {
        if self.disk.over() {
            return Err(format!(
                "THE DISK DOES NOT KEEP UP: {} BYTES WAIT FOR IT. NODE STOPPED. NOTHING IT PUBLISHED IS LOST.",
                self.disk.waiting()
            ));
        }
        let slow = self
            .syncs
            .front()
            .is_some_and(|(_, asked)| up.saturating_sub(*asked) >= SLOW);
        if slow != self.slow {
            self.slow = slow;
            self.says.push(if slow {
                "THE DISK DOES NOT ANSWER. THE NODE COMPUTES AND PUBLISHES NOTHING UNTIL IT DOES."
                    .into()
            } else {
                "THE DISK ANSWERS AGAIN.".into()
            });
        }
        Ok(())
    }

    fn finished(&mut self, up: Duration, done: Done) -> Result<(), String> {
        match done {
            Done::Synced { token } => {
                self.syncs.retain(|(asked, _)| *asked > token);
                self.handle(up, Event::DiskDone { token })
            }
            Done::Read { offset, bytes } => self.handle(up, Event::LogRead { offset, bytes }),
            Done::Arrived => Ok(()),
            Done::Said(words) => {
                self.says.push(words);
                Ok(())
            }
            Done::Failed(why) => Err(format!(
                "THE DISK FAILED: {why}. NODE STOPPED. NOTHING IT PUBLISHED IS LOST. START IT AGAIN WHEN THE DISK HAS ROOM AND IS SOUND."
            )),
        }
    }

    fn handle(&mut self, up: Duration, event: Event<LogInput, EventLeaf>) -> Result<(), String> {
        let begun = Instant::now();
        let mut stopped = None;
        for action in self.machine.handle(event) {
            match action {
                Action::Send { to, message } => {
                    if let Message::Checkpoint { lane, body, .. } = &message {
                        self.tell(*lane, body);
                    }
                    if let Some(link) = &self.link {
                        link.send(to, &message);
                    }
                }
                Action::Write { file, bytes } => self.disk.push(Job::Write { file, bytes }),
                Action::Truncate { file, len } => self.disk.push(Job::Truncate { file, len }),
                Action::Sync { token } => {
                    self.syncs.push_back((token, up));
                    self.disk.push(Job::Sync { token });
                }
                Action::ReadLog { offset, len } => self.disk.push(Job::Read { offset, len }),
                Action::SetTimer { after_ms } => {
                    self.tick_at = Some(up + self.clock.real(after_ms));
                }
                Action::Publish(notice) => {
                    let words = notice.condition();
                    match notice {
                        // Its words are that the node's results count with its peers', and it has none.
                        Notice::Phase(Phase::Trusted) if self.link.is_none() => {}
                        Notice::Phase(Phase::Damaged | Phase::Stuck) => stopped = words,
                        // The machine has no words for a facility for what it finds of a member.
                        Notice::Compute { .. }
                        | Notice::Split { .. }
                        | Notice::Disagree { .. }
                        | Notice::Equivocation { .. }
                        | Notice::Voided { .. }
                        | Notice::Record { .. }
                        | Notice::Stuck(_) => {
                            self.says.push(format!("THE NODE FOUND {notice:?}."));
                        }
                        _ => self.says.extend(words),
                    }
                }
            }
        }
        self.longest = self.longest.max(begun.elapsed());
        stopped.map_or(Ok(()), Err)
    }

    /// Writes a checkpoint of the node's own that is on the disk, once however many peers it is for.
    fn tell(&mut self, lane: LaneKind, body: &CheckpointBody) {
        let key = (lane, body.window.number);
        let text = line(lane_name(lane), body);
        if self.told.get(&key) == Some(&text) {
            return;
        }
        self.disk.push(Job::Line(text.clone()));
        self.told.insert(key, text);
        let oldest = body.window.number.saturating_sub(2 * KEEP_WINDOWS);
        self.told.retain(|(_, window), _| *window >= oldest);
    }
}

//! A node on battery runs standalone (row w5-13, part 2, docs/design/POWER_SHED.md): its live lane
//! goes on as on mains, its comparison lane takes no step and its link is quiet, and when mains
//! returns it adopts the windows it skipped at the replay rate. The state machine on its own, event
//! by event, with the toy engine; the simulator's plans are in `sim.rs` and `real_sim.rs`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::machine::store::{frame, frames, FRAME_OVERHEAD};
use oa_node_check::machine::{
    claim_bytes, summary_bytes, summary_of, Action, Alone, Auth, Bugs, Cell, Config, Cover, Engine,
    Event, LaneKind, Machine, Message, Never, Notice, OwedAudit, Phase, ABSENT_NS, AUDIT_BLOCKS,
    DIGEST_KEEP_BLOCKS, KEEP_WINDOWS, TAG_BATCH, TAG_LATE, TAG_NEVER, TAG_POWER, TAG_UNAUDITED,
};
use oa_node_check::sim::auth::SimAuth;
use oa_node_check::sim::toy::{ToyEngine, ToyItem, ToyScenario, EPOCH_MS};
use oa_node_check::sim::world::Scenario;
use oa_record::SHADOW_MATCHES;
use std::sync::{Arc, OnceLock};

#[path = "power/owed.rs"]
mod owed;
use owed::{records_owed, standing, Three};

type M = Machine<ToyEngine>;
type Act = Action<ToyItem>;

const SCENARIO: ToyScenario = ToyScenario { seed: 7, crowd: 0 };
const LEFT_S: u32 = 5_400;

fn authority() -> Arc<dyn Auth> {
    static AUTH: OnceLock<Arc<SimAuth>> = OnceLock::new();
    AUTH.get_or_init(|| Arc::new(SimAuth::new(7))).clone()
}

/// One node with a disk that makes every write durable at once, and every action it asked for.
struct Rig {
    m: M,
    cfg: Config,
    log: Vec<u8>,
    marks: Vec<u8>,
    all: Vec<Act>,
    ticks: u64,
    /// How far the clock of the node is behind, in ms.
    behind_ms: u64,
    /// How the reads of the log come back.
    reads: Reads,
    /// The most windows the node adopted for one event.
    most_at_once: u64,
    /// The members removed, which the authority tells a node that starts.
    revoked: Vec<(usize, u64)>,
}

/// How a disk gives back what it took.
#[derive(Clone, Copy, PartialEq)]
enum Reads {
    Whole,
    /// With the last byte changed.
    Changed,
    /// As one whole record of a feed batch that is none.
    NoBatch,
}

impl Rig {
    fn new(id: usize, members: usize) -> Self {
        Self::keeping(id, members, KEEP_WINDOWS)
    }

    /// A node that keeps `keep` windows.
    fn keeping(id: usize, members: usize, keep: u64) -> Self {
        let cfg = Config {
            id,
            members,
            first_window: SCENARIO.first_window(),
            shadow_required: SHADOW_MATCHES,
            keep_windows: keep,
            bugs: Bugs::none(),
        };
        let mut rig = Self {
            m: Machine::new(cfg.clone(), SCENARIO.engine(id).unwrap(), authority()).unwrap(),
            cfg,
            log: Vec::new(),
            marks: Vec::new(),
            all: Vec::new(),
            ticks: 0,
            behind_ms: 0,
            reads: Reads::Whole,
            most_at_once: 0,
            revoked: Vec::new(),
        };
        rig.go(Event::Start {
            fresh: true,
            log: Vec::new(),
            marks: Vec::new(),
            revoked: Vec::new(),
            on_mains: true,
            runtime_left_s: 0,
        });
        rig
    }

    /// Gives an event, makes what it wrote durable, tells the node each sync is done, and returns
    /// every action of all of that.
    fn go(&mut self, event: Event<<ToyEngine as Engine>::Input, ToyItem>) -> Vec<Act> {
        let out = self.handle(event);
        self.serve(out)
    }

    /// Hands the node one event and notes how many windows it adopted for it.
    fn handle(&mut self, event: Event<<ToyEngine as Engine>::Input, ToyItem>) -> Vec<Act> {
        let before = self.m.next_window();
        let out = self.m.handle(event);
        self.most_at_once = self.most_at_once.max(self.m.next_window() - before);
        out
    }

    /// Serves the actions of the node: its disk and its reads of the log.
    fn serve(&mut self, mut out: Vec<Act>) -> Vec<Act> {
        let mut at = 0;
        while at < out.len() {
            match &out[at] {
                Action::Write {
                    file: oa_node_check::machine::File::Log,
                    bytes,
                } => self.log.extend_from_slice(bytes),
                Action::Write {
                    file: oa_node_check::machine::File::Marks,
                    bytes,
                } => self.marks.extend_from_slice(bytes),
                Action::Sync { token } => {
                    let token = *token;
                    out.extend(self.handle(Event::DiskDone { token }));
                }
                Action::ReadLog { offset, len } => {
                    let (offset, len) = (*offset, *len);
                    let from = usize::try_from(offset).unwrap();
                    let mut bytes = self.log[from..from + usize::try_from(len).unwrap()].to_vec();
                    match self.reads {
                        Reads::Whole => {}
                        Reads::Changed => *bytes.last_mut().unwrap() ^= 1,
                        Reads::NoBatch => {
                            let mut payload = vec![0xff; bytes.len() - FRAME_OVERHEAD];
                            payload[0] = TAG_BATCH;
                            bytes = frame(&payload);
                        }
                    }
                    out.extend(self.handle(Event::LogRead { offset, bytes }));
                }
                _ => {}
            }
            at += 1;
        }
        self.all.extend(out.clone());
        out
    }

    fn feed(&mut self, cutoff: u64) -> Vec<Act> {
        let receipt_ms = EPOCH_MS + (cutoff + 1) * 1_000 + 30 - self.behind_ms;
        let receipt_ns = i64::try_from(receipt_ms * 1_000_000).unwrap();
        let keep = vec![true; SCENARIO.reports(cutoff)];
        self.go(Event::Feed(SCENARIO.input(cutoff, receipt_ns, &keep)))
    }

    fn tick(&mut self) -> Vec<Act> {
        self.ticks += 1;
        self.go(Event::Tick)
    }

    /// A cutoff and the tick after it, as the simulator drives a node.
    fn second(&mut self, cutoff: u64) -> Vec<Act> {
        let mut out = self.feed(cutoff);
        out.extend(self.tick());
        out
    }

    fn battery(&mut self) -> Vec<Act> {
        self.go(Event::Power {
            on_mains: false,
            runtime_left_s: LEFT_S,
        })
    }

    fn mains(&mut self) -> Vec<Act> {
        self.go(Event::Power {
            on_mains: true,
            runtime_left_s: 0,
        })
    }

    /// The node started from what this one wrote, on a host with this power.
    fn restarted(&self, on_mains: bool) -> (M, Vec<Act>) {
        let engine = SCENARIO.engine(self.cfg.id).unwrap();
        let mut m = Machine::new(self.cfg.clone(), engine, authority()).unwrap();
        let acts = m.handle(Event::Start {
            fresh: false,
            log: self.log.clone(),
            marks: self.marks.clone(),
            revoked: self.revoked.clone(),
            on_mains,
            runtime_left_s: if on_mains { 0 } else { LEFT_S },
        });
        (m, acts)
    }

    /// The node stopped and started again on mains from what it wrote, on the same disk.
    fn again(&self) -> Self {
        let (m, acts) = self.restarted(true);
        let mut back = Self {
            m,
            cfg: self.cfg.clone(),
            log: self.log.clone(),
            marks: self.marks.clone(),
            all: Vec::new(),
            ticks: 0,
            behind_ms: 0,
            reads: Reads::Whole,
            most_at_once: 0,
            revoked: self.revoked.clone(),
        };
        back.serve(acts);
        back
    }

    fn notices(&self) -> Vec<Notice> {
        self.all
            .iter()
            .filter_map(|a| match a {
                Action::Publish(n) => Some(n.clone()),
                _ => None,
            })
            .collect()
    }
}

fn sends(actions: &[Act]) -> usize {
    actions
        .iter()
        .filter(|a| matches!(a, Action::Send { .. }))
        .count()
}

/// Whether the actions write a record of the power.
fn writes_power(actions: &[Act]) -> bool {
    actions.iter().any(|a| {
        matches!(a, Action::Write { file: oa_node_check::machine::File::Log, bytes }
            if !frames_tagged(bytes, TAG_POWER).is_empty())
    })
}

/// The payloads of the log whose first byte is `tag`.
fn frames_tagged(log: &[u8], tag: u8) -> Vec<Vec<u8>> {
    frames(log)
        .0
        .into_iter()
        .filter(|p| p.first() == Some(&tag))
        .map(<[u8]>::to_vec)
        .collect()
}

// REQ: OA-NOD-048
#[test]
fn a_change_of_the_host_s_power_is_logged_and_a_node_started_from_its_log_is_in_the_state_it_had() {
    // Derivation: the node acts on mains lost and on mains returned, so each is a record of its
    // log (tag 8: mains, runtime left) written before it is acted on; a figure that only changes
    // the runtime left on battery is not acted on and is not written, and mains told twice
    // writes once. A node started from the log it wrote, on a host still on battery, is
    // standalone and says so and writes nothing; one started on mains is not.
    let mut rig = Rig::new(0, 1);
    rig.second(0);
    assert!(
        frames_tagged(&rig.log, TAG_POWER).is_empty(),
        "mains writes none"
    );
    rig.mains();
    assert!(frames_tagged(&rig.log, TAG_POWER).is_empty());
    let acts = rig.battery();
    assert!(acts.contains(&Action::Publish(Notice::Standalone {
        why: Alone::Battery {
            runtime_left_s: LEFT_S
        }
    })));
    rig.go(Event::Power {
        on_mains: false,
        runtime_left_s: LEFT_S - 60,
    });
    assert_eq!(frames_tagged(&rig.log, TAG_POWER).len(), 1);
    assert!(rig.m.standalone());
    let (again, started) = rig.restarted(false);
    assert!(again.standalone(), "restarted from a log that says battery");
    assert!(started.contains(&Action::Publish(Notice::Standalone {
        why: Alone::Battery {
            runtime_left_s: LEFT_S
        }
    })));
    assert!(!started.contains(&Action::Publish(Notice::Phase(Phase::Damaged))));
    assert!(!writes_power(&started), "the log already says battery");
    rig.mains();
    assert_eq!(frames_tagged(&rig.log, TAG_POWER).len(), 2);
    let (back, started) = rig.restarted(true);
    assert!(!back.standalone(), "restarted from a log that says mains");
    assert!(!started
        .iter()
        .any(|a| matches!(a, Action::Publish(Notice::Standalone { .. }))));
}

// REQ: OA-NOD-048
#[test]
fn a_node_that_was_down_when_the_power_changed_takes_the_power_it_is_started_with() {
    // Derivation: a node of one member goes on battery and is fed for 26 s, so windows close
    // that its comparison lane does not adopt, and then goes down. Mains returns while it is
    // down, so no `Power` event reaches it. Started on mains from its log, which says battery,
    // it is not standalone, writes the change, and adopts the windows it skipped. A node whose
    // log says mains and that is started on a host on battery is standalone and writes that.
    let mut node = Rig::new(0, 1);
    for cutoff in 0..12 {
        node.second(cutoff);
    }
    node.battery();
    for cutoff in 12..38 {
        node.second(cutoff);
    }
    let began = node.m.next_window();
    let (mut back, started) = node.restarted(true);
    assert!(!back.standalone());
    assert!(started.contains(&Action::Publish(Notice::Rejoined)));
    assert!(writes_power(&started));
    for _ in 0..20 {
        back.handle(Event::Tick);
    }
    assert!(back.next_window() >= began + 4, "{}", back.next_window());
    assert!(back.caught_up() >= 4);

    let mut mains = Rig::new(0, 1);
    mains.second(0);
    let (down, started) = mains.restarted(false);
    assert!(down.standalone());
    assert!(writes_power(&started));
}

// REQ: OA-NOD-049
#[test]
fn on_battery_the_live_lane_takes_every_batch_as_on_mains_and_the_comparison_lane_no_step() {
    // Derivation: two nodes of three members on one feed, one told it is on battery from the
    // start. The batches in their logs are the same bytes, every live checkpoint is the same, and
    // so is its mark; the one on battery adopts no window and freezes no summary (its log holds
    // none), where the other adopts the windows the feed makes ready.
    let (mut mains, mut battery) = (Rig::new(0, 3), Rig::new(0, 3));
    battery.battery();
    for cutoff in 0..40 {
        mains.second(cutoff);
        battery.second(cutoff);
    }
    assert!(mains.m.next_window() > SCENARIO.first_window() + 2);
    assert_eq!(battery.m.next_window(), SCENARIO.first_window());
    assert_eq!(
        frames_tagged(&mains.log, TAG_BATCH),
        frames_tagged(&battery.log, TAG_BATCH),
        "the same batches are logged"
    );
    let first = SCENARIO.first_window();
    for window in first..first + 7 {
        let mine = mains.m.own_checkpoint(LaneKind::Live, window);
        assert!(mine.is_some(), "window {window} closed");
        assert_eq!(mine, battery.m.own_checkpoint(LaneKind::Live, window));
    }
    assert!(battery.m.own_checkpoint(LaneKind::Compare, first).is_none());
    let live_marks = |log: &[u8]| -> Vec<Vec<u8>> {
        frames(log)
            .0
            .into_iter()
            .filter(|p| p.first() == Some(&LaneKind::Live.tag()))
            .map(<[u8]>::to_vec)
            .collect()
    };
    assert_eq!(live_marks(&mains.marks), live_marks(&battery.marks));
}

// REQ: OA-NOD-050
#[test]
fn a_node_on_battery_sends_nothing_and_drops_and_counts_what_a_peer_sends() {
    // Derivation: three members; the node is on battery, is fed and ticked for 30 s and given a
    // checkpoint of a peer, which a node on mains keeps (`claim_held`). It sends nothing in any
    // of its outputs (not a checkpoint, a summary or a question), the peer's checkpoint is not
    // held, and the messages that came are counted.
    let mut peer = Rig::new(1, 3);
    for cutoff in 0..6 {
        peer.second(cutoff);
    }
    let body = peer
        .m
        .own_checkpoint(LaneKind::Live, SCENARIO.first_window())
        .unwrap()
        .clone();
    let claim = |to: &mut Rig| {
        let tag = authority().sign(1, &claim_bytes(LaneKind::Live, &body, &Cover::default()));
        to.go(Event::Message {
            from: 1,
            message: Message::Checkpoint {
                lane: LaneKind::Live,
                body: body.clone(),
                cover: Cover::default(),
                tag,
                reply: false,
            },
        })
    };
    let mut on_mains = Rig::new(0, 3);
    claim(&mut on_mains);
    assert!(on_mains.m.claim_held(1, LaneKind::Live, &body));

    let mut node = Rig::new(0, 3);
    node.battery();
    let mut out = Vec::new();
    for cutoff in 0..30 {
        out.extend(node.second(cutoff));
    }
    out.extend(claim(&mut node));
    out.extend(node.go(Event::Message {
        from: 2,
        message: Message::Probe {
            windows: vec![SCENARIO.first_window()],
        },
    }));
    assert_eq!(sends(&out), 0, "a node on battery sends nothing");
    assert_eq!(sends(&node.all), 0);
    assert!(!node.m.claim_held(1, LaneKind::Live, &body));
    assert_eq!(node.m.link_dropped(), 2);
    let mut busy = Rig::new(0, 3);
    for cutoff in 0..30 {
        busy.second(cutoff);
    }
    assert!(sends(&busy.all) > 0, "a node on mains does send");
}

// REQ: OA-NOD-051
#[test]
fn when_mains_returns_the_skipped_windows_are_adopted_at_the_replay_rate_in_order() {
    // Derivation: a node of one member (it waits for nobody) is fed 60 cutoffs, on battery from
    // cutoff 12 to 38. At the return it has adopted what it had adopted at cutoff 12 and the
    // other node, which never lost mains, has many windows more. From then on it adopts at most
    // `REPLAY_WINDOWS_PER_TICK` (2 in the toy) windows in a tick, each said by a `CatchUp`
    // notice of that tick, until it holds what the other node holds, the same checkpoint of
    // every window, and the checkpoints are published in the order of the windows.
    let (mut mains, mut node) = (Rig::new(0, 1), Rig::new(0, 1));
    for cutoff in 0..12 {
        mains.second(cutoff);
        node.second(cutoff);
    }
    let began = node.m.next_window();
    node.battery();
    for cutoff in 12..38 {
        mains.second(cutoff);
        node.second(cutoff);
    }
    assert_eq!(node.m.next_window(), began, "no step on battery");
    let ahead = mains.m.next_window();
    assert!(
        ahead >= began + 4,
        "the other node is {} windows ahead",
        ahead - began
    );
    let ticks_before = node.ticks;
    node.mains();
    let mut per_tick: Vec<u64> = Vec::new();
    let mut seen = node.m.next_window();
    per_tick.push(seen - began);
    for cutoff in 38..70 {
        mains.second(cutoff);
        node.feed(cutoff);
        node.tick();
        per_tick.push(node.m.next_window() - seen);
        seen = node.m.next_window();
    }
    assert_eq!(node.ticks - ticks_before, 32);
    assert!(
        per_tick.iter().all(|n| *n <= 2 + 1),
        "adopted per tick: {per_tick:?}"
    );
    assert!(node.m.next_window() >= mains.m.next_window() - 1);
    assert_eq!(node.m.caught_up(), ahead - began);
    let caught: Vec<(u64, u64)> = node
        .notices()
        .into_iter()
        .filter_map(|n| match n {
            Notice::CatchUp { tick, windows } => Some((tick, windows)),
            _ => None,
        })
        .collect();
    let mut by_tick = std::collections::BTreeMap::new();
    for (tick, windows) in &caught {
        *by_tick.entry(*tick).or_insert(0u64) += windows;
    }
    assert!(by_tick.values().all(|n| *n <= 2), "{by_tick:?}");
    assert_eq!(caught.iter().map(|c| c.1).sum::<u64>(), ahead - began);
    for window in SCENARIO.first_window()..ahead {
        assert_eq!(
            node.m.own_checkpoint(LaneKind::Compare, window),
            mains.m.own_checkpoint(LaneKind::Compare, window),
            "window {window}"
        );
    }
}

// REQ: OA-NOD-051
#[test]
fn what_a_node_owed_its_peers_goes_out_when_mains_returns_summaries_before_checkpoints_in_order() {
    // Derivation: three members, on battery for 25 s of feed. Nothing is sent meanwhile. At the
    // return the live checkpoints it made and could not send go out to both peers in the order
    // of their windows, and, once it freezes the summaries of the windows it skipped, those go out
    // too; the first thing sent after mains is not older than the last window it closed.
    let mut node = Rig::new(0, 3);
    for cutoff in 0..3 {
        node.second(cutoff);
    }
    node.battery();
    for cutoff in 3..30 {
        node.second(cutoff);
    }
    assert_eq!(sends(&node.all[node.all.len() - 1..]), 0);
    let owed_from = node.all.len();
    assert_eq!(sends(&node.all[owed_from - 1..]), 0);
    let back = node.mains();
    let windows: Vec<u64> = back
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                to: 1,
                message: Message::Checkpoint { body, .. },
            } => Some(body.window.number),
            _ => None,
        })
        .collect();
    assert!(windows.len() >= 3, "{windows:?}");
    assert!(windows.windows(2).all(|w| w[0] <= w[1]), "{windows:?}");
    let to_both = back
        .iter()
        .filter(|a| {
            matches!(
                a,
                Action::Send {
                    to: 2,
                    message: Message::Checkpoint { .. }
                }
            )
        })
        .count();
    assert_eq!(to_both, windows.len());
    // Waits for the peers' summaries again from the return, as for a window that has just come.
    let adopted = node.m.next_window();
    for _ in 0..(ABSENT_NS / 1_000_000_000) - 1 {
        node.tick();
    }
    assert_eq!(
        node.m.next_window(),
        adopted,
        "no adoption before the wait is over"
    );
}

// REQ: OA-NOD-052
#[test]
fn a_late_frame_holds_the_comparison_lane_s_step_for_a_tick_and_the_live_lane_is_not_held() {
    // Derivation: a node of one member adopts a window as soon as the feed makes it ready. Told
    // that a frame was late just before the cutoff that makes it ready, it adopts none at that
    // cutoff, nor at the tick after (the one the frame belongs to), and adopts it at the tick
    // after that, where the other node adopted it at once; its live lane takes the cutoff as
    // the other does. The first late frame of a node is one record of its log, and the next is none.
    let (mut a, mut b) = (Rig::new(0, 1), Rig::new(0, 1));
    let mut cutoff = 0;
    let mut waiting = None;
    while waiting.is_none() && cutoff < 40 {
        let before = a.m.next_window();
        a.second(cutoff);
        b.second(cutoff);
        if a.m.next_window() > before {
            waiting = Some(cutoff);
        }
        cutoff += 1;
    }
    let ready_at = waiting.expect("the feed makes a window ready");
    // Run both again, from a fresh pair, up to the cutoff before it.
    let (mut a, mut b) = (Rig::new(0, 1), Rig::new(0, 1));
    for c in 0..ready_at {
        a.second(c);
        b.second(c);
    }
    let records = frames_tagged(&b.log, TAG_LATE).len();
    b.go(Event::LateFrame);
    assert_eq!(frames_tagged(&b.log, TAG_LATE).len(), records + 1);
    b.go(Event::LateFrame);
    assert_eq!(frames_tagged(&b.log, TAG_LATE).len(), records + 1, "once");
    let (a_feed, b_feed) = (a.feed(ready_at), b.feed(ready_at));
    assert!(!a_feed.is_empty() && !b_feed.is_empty());
    let before = SCENARIO.first_window();
    assert!(
        a.m.next_window() > before || {
            a.tick();
            a.m.next_window() > before
        }
    );
    let target = a.m.next_window();
    assert!(b.m.next_window() < target, "held at the cutoff");
    b.tick();
    assert!(b.m.next_window() < target, "held through the tick");
    b.tick();
    assert_eq!(b.m.next_window(), target, "done at the tick after");
    assert!(b.m.held_steps() > 0);
    assert_eq!(
        a.m.own_checkpoint(LaneKind::Live, before),
        b.m.own_checkpoint(LaneKind::Live, before)
    );
}

// REQ: OA-REG-132
#[test]
fn the_shell_tells_its_node_of_a_change_of_power_and_of_each_frame_that_sheds_the_node_first() {
    // Derivation: a session with no node configured tells its node nothing, on battery or late.
    // With one, mains lost is one `Power` event (and the same figure again none, a new runtime
    // left one more), mains back is one, and on mains each frame in which the session sheds the
    // node's rank (the first late frame, before any piece) is a `LateFrame`; none when it is
    // restored.
    use oa_node_check::shed::ShedFeed;
    use oa_regional_session::frame_work::{FrameWorkState, Power, MAINS};
    type In = <ToyEngine as Engine>::Input;
    type Ev = Event<In, ToyItem>;
    let battery = Power {
        on_mains: false,
        runtime_left_s: LEFT_S,
    };
    let mut feed = ShedFeed::started_with(true, 0);
    let mut work = FrameWorkState::default();
    work.set_power(battery);
    assert!(feed.events::<In, ToyItem>(&work).is_empty(), "no node");
    work.set_node(true);
    let told: Vec<Ev> = feed.events(&work);
    assert_eq!(
        told,
        vec![Event::Power {
            on_mains: false,
            runtime_left_s: LEFT_S
        }]
    );
    assert!(feed.events::<In, ToyItem>(&work).is_empty(), "told once");
    work.set_power(Power {
        on_mains: false,
        runtime_left_s: LEFT_S - 60,
    });
    assert_eq!(feed.events::<In, ToyItem>(&work).len(), 1, "a new runtime");
    work.set_power(MAINS);
    let told: Vec<Ev> = feed.events(&work);
    assert_eq!(
        told,
        vec![Event::Power {
            on_mains: true,
            runtime_left_s: 0
        }]
    );
    work.set_late(true);
    work.begin_frame();
    let told: Vec<Ev> = feed.events(&work);
    assert_eq!(told, vec![Event::LateFrame], "the first late frame");
    work.set_late(false);
    work.begin_frame();
    assert!(feed.events::<In, ToyItem>(&work).is_empty());
    // A node started on battery whose host has mains back by the first frame is told of it, or it
    // would stay standalone; one started with what the session still says is told nothing.
    let told: Vec<Ev> = ShedFeed::started_with(false, LEFT_S).events(&work);
    assert_eq!(
        told,
        vec![Event::Power {
            on_mains: true,
            runtime_left_s: 0
        }]
    );
    work.set_power(battery);
    let mut same = ShedFeed::started_with(false, LEFT_S);
    assert!(same.events::<In, ToyItem>(&work).is_empty());
}

// REQ: OA-NOD-052
#[test]
fn the_windows_held_back_by_late_frames_are_adopted_afterwards_at_the_replay_rate() {
    // Derivation: a node of one member (it waits for nobody) is told before every cutoff from 12 to
    // 37 that a frame was late, so it adopts nothing while the other node goes on. After the last
    // one it adopts at most `REPLAY_WINDOWS_PER_TICK` (2 in the toy) windows in a tick, not the
    // five or more it held at once, until it holds what the other holds.
    let (mut mains, mut node) = (Rig::new(0, 1), Rig::new(0, 1));
    for cutoff in 0..12 {
        mains.second(cutoff);
        node.second(cutoff);
    }
    let began = node.m.next_window();
    for cutoff in 12..38 {
        mains.second(cutoff);
        node.go(Event::LateFrame);
        node.second(cutoff);
    }
    assert_eq!(node.m.next_window(), began, "held");
    assert!(mains.m.next_window() >= began + 4);
    let mut seen = node.m.next_window();
    for cutoff in 38..60 {
        mains.second(cutoff);
        node.second(cutoff);
        let adopted = node.m.next_window() - seen;
        assert!(adopted <= 2, "{adopted} windows at cutoff {cutoff}");
        seen = node.m.next_window();
    }
    assert!(node.m.next_window() >= mains.m.next_window() - 1);
    for window in SCENARIO.first_window()..node.m.next_window() {
        assert_eq!(
            node.m.own_checkpoint(LaneKind::Compare, window),
            mains.m.own_checkpoint(LaneKind::Compare, window),
            "window {window}"
        );
    }
}

// REQ: OA-NOD-051
#[test]
fn a_member_silent_since_the_return_is_waited_for_once_and_again_once_heard() {
    // Derivation: a node of three members that keeps 6 windows, whose peers never speak, is on
    // battery for 150 cutoffs (about 29 windows, five times what it keeps). From the return it
    // waits `ABSENT_NS` (10 s, 10 ticks) once, not once for every 6 windows: within 10 ticks and
    // the 2 windows a tick it has adopted all it skipped. Then member 1 is heard, and the next
    // window that becomes ready waits for it: none is adopted in the 5 ticks after, though
    // member 2 is still silent.
    let mut node = Rig::keeping(0, 3, 6);
    node.battery();
    for cutoff in 0..150 {
        node.second(cutoff);
    }
    let first = SCENARIO.first_window();
    node.mains();
    for _ in 0..30 {
        node.tick();
    }
    let adopted = node.m.next_window() - first;
    assert!(adopted >= 27, "adopted {adopted} windows");
    node.go(Event::Message {
        from: 1,
        message: Message::Probe {
            windows: vec![first],
        },
    });
    let mut cutoff = 150;
    let before = node.m.next_window();
    for _ in 0..8 {
        node.second(cutoff);
        cutoff += 1;
    }
    assert_eq!(node.m.next_window(), before, "waits for the member heard");
}

// REQ: OA-NOD-051
#[test]
fn a_node_restarted_while_catching_up_adopts_the_rest_at_the_replay_rate() {
    // Derivation: a node of one member is on battery from cutoff 12 to 60, returns, and after one
    // tick is stopped and started from its log, on mains. The log holds the return, so the windows
    // ready then are still adopted at 2 a tick and not all at once, and they are those of the
    // node that never stopped.
    let mut node = Rig::new(0, 1);
    for cutoff in 0..12 {
        node.second(cutoff);
    }
    node.battery();
    for cutoff in 12..60 {
        node.second(cutoff);
    }
    node.mains();
    node.tick();
    let before = node.m.next_window();
    let (mut back, _) = node.restarted(true);
    assert!(back.next_window() - before <= 2, "at the start");
    let mut seen = back.next_window();
    for _ in 0..30 {
        back.handle(Event::Tick);
        assert!(back.next_window() - seen <= 2, "in one tick");
        seen = back.next_window();
    }
    for _ in 0..30 {
        node.tick();
    }
    assert_eq!(back.next_window(), node.m.next_window());
}

// REQ: OA-NOD-051
#[test]
fn the_skipped_windows_older_than_a_peer_keeps_share_one_wait_from_the_return() {
    // Derivation: as above, but member 1 and member 2 are heard every tick after the return and
    // give no summary (as a peer that keeps 6 windows has none to give for old ones). The 29
    // skipped windows do not wait 6 at a time: all but the newest 6 have waited once 10 ticks
    // after the return, and by 30 ticks after it the node has adopted all but those.
    let mut node = Rig::keeping(0, 3, 6);
    node.battery();
    for cutoff in 0..150 {
        node.second(cutoff);
    }
    let first = SCENARIO.first_window();
    node.mains();
    for _ in 0..30 {
        for from in [1, 2] {
            node.go(Event::Message {
                from,
                message: Message::Probe {
                    windows: vec![first],
                },
            });
        }
        node.tick();
    }
    let adopted = node.m.next_window() - first;
    assert!(adopted >= 22, "adopted {adopted} windows");
}

/// Two nodes of one member fed alike, one on battery from cutoff 12 to `until` and then back.
fn away_until(until: u64) -> (Rig, Rig) {
    let (mut mains, mut node) = (Rig::new(0, 1), Rig::new(0, 1));
    for cutoff in 0..until {
        if cutoff == 12 {
            node.battery();
        }
        mains.second(cutoff);
        node.second(cutoff);
    }
    node.mains();
    (mains, node)
}

/// Every comparison checkpoint of the windows both hold is the same.
fn assert_same_windows(a: &M, b: &M) {
    assert_same_from(a, b, b.next_window() - KEEP_WINDOWS);
}

fn assert_same_from(a: &M, b: &M, from: u64) {
    assert_eq!(a.next_window(), b.next_window());
    for window in from..b.next_window() {
        let checkpoint = a.own_checkpoint(LaneKind::Compare, window);
        assert!(checkpoint.is_some(), "window {window}");
        assert_eq!(
            checkpoint,
            b.own_checkpoint(LaneKind::Compare, window),
            "window {window}"
        );
    }
}

/// Ticks a node that has shed work until it has nothing left, at most 2 windows in each.
fn catch_up(node: &mut Rig) {
    for _ in 0..80 {
        let before = node.m.next_window();
        node.tick();
        assert!(node.m.next_window() - before <= 2, "windows in one tick");
    }
}

// REQ: OA-NOD-056
#[test]
fn a_backlog_longer_than_the_lane_holds_is_read_back_from_the_log_and_loses_no_report() {
    // Derivation: a node of one member is on battery from cutoff 12 to 500, about 98 windows,
    // more than the 64 the lane holds (`MAX_OPEN_WINDOWS`). After mains it adopts them at 2 a
    // tick, never more, and ends with the checkpoints of a node that never left mains: the
    // reports of the windows the lane dropped came from its log.
    let (mains, mut node) = away_until(500);
    assert!(mains.m.next_window() - SCENARIO.first_window() > 90);
    catch_up(&mut node);
    assert_same_windows(&node.m, &mains.m);
    assert!(node.notices().contains(&Notice::CaughtUp));
}

// REQ: OA-NOD-056
#[test]
fn a_node_restarted_with_a_backlog_longer_than_the_lane_holds_loses_no_report() {
    // Derivation: as above, stopped one tick after the return and started from its log. The lane
    // fills again as the log is replayed and drops the later windows, which are read back.
    let (mains, mut node) = away_until(500);
    node.tick();
    // The start may ask the log for the first window the lane dropped.
    let mut back = node.again();
    assert!(back
        .notices()
        .iter()
        .any(|n| matches!(n, Notice::CatchingUp { .. })));
    catch_up(&mut back);
    assert_same_windows(&back.m, &mains.m);
    assert!(back.notices().contains(&Notice::CaughtUp));
}

/// The payloads of the marks of the live lane.
fn live_marks(marks: &[u8]) -> Vec<Vec<u8>> {
    frames_tagged(marks, LaneKind::Live.tag())
}

// REQ: OA-NOD-056
#[test]
fn a_batch_read_back_that_is_no_batch_ends_the_comparison_as_a_changed_byte_does() {
    // Derivation: the log gives a whole record back that does not decode as a feed batch. Its
    // reports would be missing from the window's summary, so the node compares nothing more.
    for reads in [Reads::Changed, Reads::NoBatch] {
        let (_, mut node) = away_until(500);
        node.reads = reads;
        catch_up(&mut node);
        let notices = node.notices();
        assert!(notices.contains(&Notice::Standalone { why: Alone::Log }));
        assert!(!notices.contains(&Notice::CaughtUp));
    }
}

// REQ: OA-NOD-056
#[test]
fn a_log_that_does_not_give_a_window_back_ends_the_comparison_and_leaves_the_live_lane_as_it_is() {
    // Derivation: a node of three members is on battery from cutoff 12 to 500, so it reads windows
    // back from its log, and the disk returns a changed byte. Its peers never spoke, so the node
    // names the windows from its first to the last one ready, says it is standalone for its log, and never says
    // it caught up. It is not damaged: over 200 cutoffs more it logs each batch, makes each live
    // checkpoint and marks it as the node that never left mains does. It adopts, sends and takes
    // in nothing, also after battery and mains again, which it does not call a return. What it
    // holds does not grow: of its live checkpoints it keeps those of its memory.
    let (mut mains, mut node) = (Rig::new(0, 3), Rig::new(0, 3));
    for cutoff in 0..500 {
        if cutoff == 12 {
            node.battery();
        }
        mains.second(cutoff);
        node.second(cutoff);
    }
    node.reads = Reads::Changed;
    node.mains();
    let mut ticks = 0;
    while !node.m.standalone() {
        node.tick();
        ticks += 1;
        assert!(ticks < 80, "the bad read is told");
    }
    let last_ready = (node.m.next_window()..)
        .find(|w| !node.m.engine().is_ready(*w))
        .unwrap()
        - 1;
    let ends = |notices: &[Notice]| -> Vec<Notice> {
        notices
            .iter()
            .filter(|n| {
                matches!(
                    n,
                    Notice::CatchingUp { .. }
                        | Notice::CaughtUp
                        | Notice::NotCompared { .. }
                        | Notice::Standalone { why: Alone::Log }
                        | Notice::Phase(Phase::Damaged)
                )
            })
            .cloned()
            .collect()
    };
    let said = ends(&node.notices());
    assert!(matches!(said[0], Notice::CatchingUp { .. }), "{said:?}");
    assert_eq!(
        said[1..],
        [
            Notice::NotCompared {
                from: SCENARIO.first_window(),
                to: last_ready
            },
            Notice::Standalone { why: Alone::Log },
        ]
    );
    let stopped_at = node.m.next_window();
    let sent = sends(&node.all);
    for cutoff in 500..700 {
        if cutoff == 560 {
            node.battery();
        }
        if cutoff == 600 {
            node.mains();
        }
        mains.second(cutoff);
        node.second(cutoff);
    }
    assert_eq!(node.m.phase(), Phase::Trusted);
    assert!(node.m.standalone());
    assert_eq!(node.m.next_window(), stopped_at);
    assert_eq!(sends(&node.all), sent, "the link is quiet");
    assert_eq!(ends(&node.notices()).len(), 3, "said once");
    let back = node.notices();
    let returns = back.iter().filter(|n| **n == Notice::Rejoined).count();
    assert_eq!(returns, 1, "only the return before the log failed");
    assert_eq!(
        frames_tagged(&mains.log, TAG_BATCH),
        frames_tagged(&node.log, TAG_BATCH)
    );
    assert!(live_marks(&node.marks).len() > 130);
    assert_eq!(live_marks(&mains.marks), live_marks(&node.marks));
    let first = SCENARIO.first_window();
    assert!(node.m.own_checkpoint(LaneKind::Live, first).is_none());
    assert!(node
        .m
        .own_checkpoint(LaneKind::Live, last_ready + 30)
        .is_some());

    // Started again on a disk that reads, it takes up what it did not compare.
    let mut again = node.again();
    assert!(!again.m.standalone());
    for _ in 0..90 {
        again.tick();
    }
    // The other node waits its 10 ticks for the last windows too.
    for _ in 0..20 {
        mains.tick();
    }
    assert_eq!(again.m.unaudited_from(), Some(first));
    let audits = [1, 2].map(|peer| OwedAudit {
        peer,
        from: first,
        passed: false,
    });
    assert_eq!(
        standing(&again.notices()),
        Some(Notice::Owed {
            missing: vec![1, 2],
            audits: audits.to_vec(),
            apart: Vec::new()
        })
    );
    assert_same_windows(&again.m, &mains.m);
}

// REQ: OA-NOD-057
#[test]
fn catching_up_is_said_once_with_its_windows_and_said_over_when_the_last_is_adopted() {
    // Derivation: 48 cutoffs away is about 9 windows. One notice of catching up with their number
    // at the return, one of being caught up after the last, each with words for the facility,
    // after those of the node's start, of battery and of mains.
    let (_, mut node) = away_until(60);
    catch_up(&mut node);
    let said: Vec<Notice> = node
        .notices()
        .into_iter()
        .filter(|n| n.condition().is_some())
        .collect();
    assert!(
        matches!(
            said[..],
            [
                Notice::Phase(Phase::Trusted),
                Notice::Standalone {
                    why: Alone::Battery {
                        runtime_left_s: LEFT_S
                    }
                },
                Notice::Rejoined,
                Notice::CatchingUp { windows: 8..=11 },
                Notice::CaughtUp
            ]
        ),
        "{said:?}"
    );
    assert!(said[3].condition().unwrap().contains("CATCHING UP"));
}

// REQ: OA-NOD-057
#[test]
fn each_condition_of_the_comparison_has_words_that_say_what_is_not_compared_and_until_when() {
    // Derivation: window 358,938,000 begins 5 s times that after the epoch, 1,794,690,000 s, which is
    // 21:00:00 UTC on 14 November 2026 (20,771 days and 75,600 s); 720 windows are an hour. The runtime is in whole
    // minutes, and a host that gives none is not said to have 0. No two phases share their words, and
    // only a node in service is said to count.
    let words = |n: Notice| n.condition().unwrap();
    assert_eq!(
        words(Notice::NotCompared {
            from: 358_938_000,
            to: 358_938_719
        }),
        "NODE COMPARISON LOST: 720 WINDOWS NOT COMPARED WITH PEERS, 21:00:00Z TO 22:00:00Z, NOR ANY AFTER THEM."
    );
    let battery = |runtime_left_s| {
        words(Notice::Standalone {
            why: Alone::Battery { runtime_left_s },
        })
    };
    assert_eq!(
        battery(LEFT_S),
        "NODE STANDALONE ON BATTERY, 90 MIN LEFT: ITS RESULTS ARE NOT COMPARED WITH PEERS."
    );
    assert!(battery(0).contains("RUNTIME UNKNOWN"));
    let log = words(Notice::Standalone { why: Alone::Log });
    assert!(log.contains("UNTIL IT IS STARTED AGAIN"));
    assert!(log.contains("THE NODE MAY NOT START AGAIN, AND ITS LIVE LANE STOPS WITH IT"));
    let owed = |peer, passed| OwedAudit {
        peer,
        from: 358_938_000,
        passed,
    };
    assert_eq!(
        words(Notice::Owed {
            missing: vec![2],
            audits: vec![owed(1, false), owed(2, true)],
            apart: Vec::new()
        }),
        "NODE COMPARISON NOT WHOLE. NOT HEARD: N2. NOT COMPARED WITH N1 FROM 2026-11-14 21:00:00Z: AN AUDIT IS OWED. NOT COMPARED WITH N2 FROM 2026-11-14 21:00:00Z: THE AUDIT COULD NOT COVER ALL OF IT."
    );
    assert_eq!(
        words(Notice::Owed {
            missing: Vec::new(),
            audits: Vec::new(),
            apart: vec![(1, 358_938_000)]
        }),
        "NODE COMPARISON NOT WHOLE. NOT ON THE SAME REPORTS AS N1 FROM 21:00:00Z: RESULTS SINCE THEN CANNOT BE COMPARED YET."
    );
    // The windows of a day, 17,280, end where the next day begins; 2028 has a 29 February, which is
    // day 21,243 after the epoch, so window 21,243 * 17,280 = 367,079,040 begins it.
    let never = |from, windows, why| {
        words(Notice::NeverCompared {
            peer: 2,
            from,
            to: from + windows - 1,
            why,
        })
    };
    assert_eq!(
        never(358_938_000, 720, Never::Old),
        "NODE NEVER COMPARED WITH N2, FROM 2026-11-14 21:00:00Z TO 2026-11-14 22:00:00Z: TOO OLD TO AUDIT."
    );
    assert_eq!(
        never(367_079_040, 17_280, Never::Removed),
        "NODE NEVER COMPARED WITH N2, FROM 2028-02-29 00:00:00Z TO 2028-03-01 00:00:00Z: IT WAS REMOVED FROM THE NETWORK."
    );
    assert_eq!(
        words(Notice::Stopped { since: 358_938_720 }),
        "NODE COMPARISON STOPPED SINCE 22:00:00Z: LIVE FRAMES ARE LATE. NOTHING AFTER THAT TIME IS COMPARED WITH PEERS."
    );
    let without = |members| {
        words(Notice::Without {
            window: 358_938_000,
            members,
        })
    };
    assert_eq!(
        without(vec![1, 3]),
        "NODE COMPARES WITHOUT N1, N3 FROM 21:00:00Z: NO REPORTS FROM THERE."
    );
    assert_eq!(
        without(Vec::new()),
        "NODE HAS THE REPORTS OF EVERY PEER AGAIN FROM 21:00:00Z."
    );
    assert!(words(Notice::Rejoined).contains("RESUMES"));
    let phases: Vec<String> = [
        Phase::Starting,
        Phase::Trusted,
        Phase::Shadow { matched: 3 },
        Phase::Damaged,
        Phase::Stuck,
    ]
    .into_iter()
    .map(|p| words(Notice::Phase(p)))
    .collect();
    let distinct: std::collections::BTreeSet<&String> = phases.iter().collect();
    assert_eq!(distinct.len(), 5);
    let counting: Vec<bool> = phases.iter().map(|p| p.contains("COUNT IN")).collect();
    assert_eq!(counting, [false, true, false, false, false]);
    assert!(phases[2].contains("3 RESULTS"));
}

// REQ: OA-NOD-051
#[test]
fn whatever_made_a_node_late_it_adopts_no_more_windows_for_one_event_than_the_replay_rate() {
    // Derivation: two nodes never on battery and never told of a late frame. The first, of three
    // members whose peers say nothing, is given 20, 25 or 60 cutoffs at once, so 3 windows or more
    // are ready together and wait `ABSENT_NS` together (3 are too few to count as a backlog). The
    // second, of one member, is started from a log that holds only the feed. Neither adopts more
    // than 2 (the toy's rate) for one event, a tick, a message or an answer of the disk, and both
    // adopt all in the end.
    let first = SCENARIO.first_window();
    for cutoffs in [20, 25, 60] {
        let mut node = Rig::new(0, 3);
        for cutoff in 0..cutoffs {
            node.feed(cutoff);
        }
        assert_eq!(node.m.next_window(), first);
        assert!(node.m.engine().is_ready(first + 2), "3 are ready");
        for _ in 0..30 {
            let probe = Event::Message {
                from: 1,
                message: Message::Probe {
                    windows: vec![first],
                },
            };
            for event in [Event::Tick, probe] {
                node.go(event);
            }
        }
        assert_eq!(node.most_at_once, 2, "after {cutoffs} cutoffs");
        assert!(
            !node.m.engine().is_ready(node.m.next_window()),
            "all of them"
        );
    }

    let mut whole = Rig::new(0, 1);
    for cutoff in 0..80 {
        whole.second(cutoff);
    }
    let mut fed = Rig::new(0, 1);
    fed.log = frames_tagged(&whole.log, TAG_BATCH)
        .iter()
        .flat_map(|payload| frame(payload))
        .collect();
    fed.marks = Vec::new();
    let (started, _) = fed.restarted(true);
    assert!(started.next_window() <= first + 2, "at the start");
    let mut back = fed.again();
    for _ in 0..80 {
        back.tick();
    }
    assert_eq!(back.most_at_once, 2);
    assert_same_from(&back.m, &whole.m, first);
}

// REQ: OA-NOD-056
#[test]
fn a_window_read_back_holds_no_report_the_lane_left_out_as_too_far_ahead() {
    // Derivation: two nodes whose clocks are 5.5 s behind: a report comes 4.6 to 5.5 s ahead of its
    // cutoff's receipt, and the lane leaves out one more than 5 s ahead. One of them is away from
    // cutoff 12 to 500 and reads windows back from its log, which holds every report as it came. It
    // ends with the checkpoints of the other, whose lane never dropped a window, and they are not
    // those of nodes whose clocks are right, so reports were left out.
    let mut ends = Vec::new();
    for behind_ms in [5_500, 0] {
        let (mut mains, mut node) = (Rig::new(0, 1), Rig::new(0, 1));
        (mains.behind_ms, node.behind_ms) = (behind_ms, behind_ms);
        for cutoff in 0..500 {
            if cutoff == 12 {
                node.battery();
            }
            mains.second(cutoff);
            node.second(cutoff);
        }
        node.mains();
        catch_up(&mut node);
        assert_same_windows(&node.m, &mains.m);
        let window = SCENARIO.first_window() + 90;
        ends.push(mains.m.own_checkpoint(LaneKind::Compare, window).cloned());
    }
    assert!(ends[0].is_some() && ends[0] != ends[1]);
}

// REQ: OA-NOD-058
#[test]
fn what_is_owed_at_the_return_goes_out_a_few_each_tick_in_the_order_of_the_windows() {
    // Derivation: a node of three members is on battery for 500 cutoffs and owes about 98 live
    // checkpoints. No tick (and not the return) sends more than 8 of them to each of 2 peers, and
    // all go in the order of their windows.
    let mut node = Rig::new(0, 3);
    node.battery();
    for cutoff in 0..500 {
        node.second(cutoff);
    }
    let live = |acts: &[Act]| -> Vec<u64> {
        acts.iter()
            .filter_map(|a| match a {
                Action::Send {
                    to: 1,
                    message:
                        Message::Checkpoint {
                            lane: LaneKind::Live,
                            body,
                            reply: false,
                            ..
                        },
                } => Some(body.window.number),
                _ => None,
            })
            .collect()
    };
    let mut sent = live(&node.mains());
    assert!(sent.len() <= 8, "{} at the return", sent.len());
    for _ in 0..30 {
        let now = live(&node.tick());
        assert!(now.len() <= 8, "{} in one tick", now.len());
        sent.extend(now);
    }
    assert!(sent.len() > 90, "{}", sent.len());
    assert!(sent.windows(2).all(|w| w[0] < w[1]));
}

// REQ: OA-NOD-057
#[test]
fn a_hold_by_late_frames_past_what_the_node_takes_in_is_said_with_the_window_it_stopped_at() {
    // Derivation: a node that keeps 6 windows takes in no checkpoint more than 14 windows (70 s)
    // past the one it is at. Held for 60 s it says nothing of a stop. Held for 150 s it says once that
    // the comparison is stopped, since the window it is at, and when the frames are on time again that
    // it is catching up.
    for (held, stops) in [(60, 0), (150, 1)] {
        let mut three = Three::new();
        three.run(50, &[1, 2], false);
        let at = three.node.m.next_window();
        three.run(50 + held, &[1, 2], true);
        let said: Vec<Notice> = three
            .node
            .notices()
            .into_iter()
            .filter(|n| matches!(n, Notice::Stopped { .. }))
            .collect();
        assert_eq!(said, vec![Notice::Stopped { since: at }; stops], "{held} s");
        three.run(55 + held, &[1, 2], false);
        assert!(matches!(
            standing(&three.node.notices()),
            Some(Notice::CatchingUp { .. })
        ));
    }
}

// REQ: OA-NOD-059
#[test]
fn power_lost_again_during_a_catch_up_changes_nothing_of_what_is_owed() {
    // Derivation: the peers never speak, so every window is owed from the first. Power is lost
    // again after one tick of the catch-up. What is owed stays from the first window, through the
    // second return, the end of the catch-up and a restart, and the last record of the log says
    // that no window is skipped any more and what is owed peers 1 and 2.
    let first = SCENARIO.first_window();
    let mut node = Rig::keeping(0, 3, 6);
    for cutoff in 0..100 {
        if cutoff == 12 {
            node.battery();
        }
        node.second(cutoff);
    }
    node.mains();
    node.tick();
    node.battery();
    node.mains();
    for _ in 0..40 {
        node.tick();
    }
    assert_eq!(node.m.unaudited_from(), Some(first));
    let last = records_owed(&node.log).pop();
    assert_eq!(last, Some((false, vec![(1, first), (2, first)])));
    let back = node.again();
    for peer in [1, 2] {
        let (from, to, next) = back.m.unaudited_with(peer).expect("still owed");
        assert_eq!((from, next), (first, 0));
        assert!(to >= node.m.next_window() - 6 - 3, "{to}");
    }
}

// REQ: OA-NOD-059
#[test]
fn a_loss_with_no_window_ready_before_the_return_owes_no_audit() {
    // Derivation: mains is back within the tick, and no window became ready: nothing was skipped,
    // and nothing has left memory (6 windows) at cutoff 12.
    let mut node = Rig::keeping(0, 3, 6);
    for cutoff in 0..12 {
        node.second(cutoff);
    }
    for _ in 0..20 {
        node.tick();
    }
    assert!(!node.m.engine().is_ready(node.m.next_window()));
    node.battery();
    assert_eq!(records_owed(&node.log), [(true, Vec::new())]);
    node.mains();
    assert_eq!(node.m.unaudited_from(), None);
    assert_eq!(records_owed(&node.log).last(), Some(&(false, Vec::new())));
}

// REQ: OA-NOD-060
#[test]
fn a_window_adopted_after_the_wait_because_the_node_was_away_names_no_peer_it_has_heard() {
    // Derivation: a node of three members that keeps 6 windows is on battery for 150 cutoffs.
    // Both peers are heard every tick after the return and give no summary for what was skipped,
    // as a peer that keeps 6 windows has none. The windows are adopted without them, and no
    // notice says the node compares without a member.
    let mut node = Rig::keeping(0, 3, 6);
    node.battery();
    for cutoff in 0..150 {
        node.second(cutoff);
    }
    let first = SCENARIO.first_window();
    node.mains();
    for _ in 0..25 {
        for from in [1, 2] {
            node.go(Event::Message {
                from,
                message: Message::Probe {
                    windows: vec![first],
                },
            });
        }
        node.tick();
    }
    assert!(node.m.next_window() - first > 15);
    let without: Vec<Notice> = node
        .notices()
        .into_iter()
        .filter(|n| matches!(n, Notice::Without { members, .. } if !members.is_empty()))
        .collect();
    assert!(without.is_empty(), "{without:?}");
}

// REQ: OA-NOD-044
#[test]
fn a_node_asked_for_a_block_that_takes_more_than_a_full_bucket_says_so() {
    // Derivation: a node that keeps 300 windows, so blocks of 300, logs the checkpoints of peer 1,
    // whose covers change in every window: the claim of the window at index i has i + 1 runs of 20
    // bytes. The heads of block 0 take about 20 * 300 * 301 / 2 = 903,000 bytes, less than a full bucket
    // (1,048,576), and those of block 1 about 2,700,000. Asked for them by peer 2 the node gives
    // the heads of block 0, and says of block 1 that it is too large, whatever is left of the bucket.
    let first = SCENARIO.first_window();
    let mut node = Rig::keeping(0, 3, 300);
    let mut given = first;
    let mut cutoff = 0;
    while node.m.digested_blocks() < 2 {
        node.second(cutoff);
        cutoff += 1;
        while given < node.m.next_window() {
            let mut cover = Cover::default();
            for i in 0..=given - first {
                cover.push(Cell {
                    present: 1 + i % 2 * 2,
                    void: 0,
                });
            }
            let mut body = node
                .m
                .own_checkpoint(LaneKind::Compare, given)
                .unwrap()
                .clone();
            body.origin = "n1".to_string();
            let tag = authority().sign(1, &claim_bytes(LaneKind::Compare, &body, &cover));
            node.go(Event::Message {
                from: 1,
                message: Message::Checkpoint {
                    lane: LaneKind::Compare,
                    body,
                    cover,
                    tag,
                    reply: false,
                },
            });
            given += 1;
        }
    }
    let mut ask = |block| -> Vec<Message<ToyItem>> {
        node.go(Event::Message {
            from: 2,
            message: Message::ClaimsAsk { block },
        })
        .into_iter()
        .filter_map(|a| match a {
            Action::Send { to: 2, message } => Some(message),
            _ => None,
        })
        .collect()
    };
    let heads = ask(0);
    assert!(
        matches!(&heads[..], [Message::ClaimHeads { block: 0, entries }] if entries.len() >= 300)
    );
    for _ in 0..2 {
        assert_eq!(ask(1), [Message::ClaimsTooLarge { block: 1 }]);
    }
}

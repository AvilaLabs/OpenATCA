//! The node's state machine on its own, event by event (docs/NODE_NETWORK.md section 11): what it
//! asks of its shell, in what order, and what it finds on a disk at its start.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::lane::Summary;
use oa_node_check::machine::store::{frame, frames, Tail};
use oa_node_check::machine::{
    claim_bytes, claim_hash, header_bytes, header_of, snap_kept, summary_budget, summary_bytes,
    summary_bytes_of, summary_of, Engine, SignedHeader, Tag, SUMMARY_AHEAD_WINDOWS,
};
use oa_node_check::machine::{
    Action, Auth, Bug, Bugs, Cell, ClaimHead, Config, Cover, Event, File, LaneKind, Machine,
    Message, Notice, Phase, Point, Proof, ABSENT_NS, ANSWER_BURST_BYTES, AUDIT_BLOCKS,
    BLOCK_DIGEST_BYTES, CLAIM_BUCKET_BYTES, DEEP_BACKOFF_MAX, DEEP_COOLDOWN, DEEP_FORGET_TICKS,
    DEEP_TICKS, DIGEST_KEEP_BLOCKS, KEEP_WINDOWS, MAX_CLAIMS, MAX_MEMBERS, PROBE_WINDOWS,
    REPLAY_AGAIN_TICKS, SEARCH_AFTER_TICKS, SEARCH_STEP_TICKS, SEARCH_WAIT_TICKS, SESSION_READS,
    SESSION_STAY, TICK_MS,
};
use oa_node_check::sim::auth::SimAuth;
use oa_node_check::sim::toy::{ToyEngine, ToyItem, ToyScenario, EPOCH_MS};
use oa_node_check::sim::world::Scenario;
use oa_record::SHADOW_MATCHES;
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

type M = Machine<ToyEngine>;
type Act = Action<ToyItem>;

const SCENARIO: ToyScenario = ToyScenario { seed: 7, crowd: 0 };

fn machine_of(id: usize, keep_windows: u64, bugs: Bugs) -> M {
    machine_in(id, 3, keep_windows, bugs)
}

fn machine_in(id: usize, members: usize, keep_windows: u64, bugs: Bugs) -> M {
    let cfg = Config {
        id,
        members,
        first_window: SCENARIO.first_window(),
        shadow_required: SHADOW_MATCHES,
        keep_windows,
        bugs,
    };
    Machine::new(cfg, SCENARIO.engine(id).unwrap(), authority()).unwrap()
}

/// The one authority of the tests: what a node signs here verifies at every other.
fn authority() -> Arc<dyn Auth> {
    static AUTH: OnceLock<Arc<SimAuth>> = OnceLock::new();
    AUTH.get_or_init(|| Arc::new(SimAuth::new(7))).clone()
}

fn machine(bugs: Bugs) -> M {
    machine_of(0, KEEP_WINDOWS, bugs)
}

fn feed(m: &mut M, cutoff: u64) -> Vec<Act> {
    let receipt_ns = i64::try_from((EPOCH_MS + (cutoff + 1) * 1_000 + 30) * 1_000_000).unwrap();
    let keep = vec![true; SCENARIO.reports(cutoff)];
    m.handle(Event::Feed(SCENARIO.input(cutoff, receipt_ns, &keep)))
}

fn start(m: &mut M, fresh: bool, log: &[u8], marks: &[u8]) -> Vec<Act> {
    m.handle(Event::Start {
        fresh,
        log: log.to_vec(),
        marks: marks.to_vec(),
        revoked: Vec::new(),
    })
}

/// The disk a node's actions write to (every write made durable at once).
#[derive(Default)]
struct Disk {
    log: Vec<u8>,
    marks: Vec<u8>,
}

impl Disk {
    fn apply(&mut self, actions: &[Act]) {
        for action in actions {
            match action {
                Action::Write {
                    file: File::Log,
                    bytes,
                } => self.log.extend_from_slice(bytes),
                Action::Write {
                    file: File::Marks,
                    bytes,
                } => self.marks.extend_from_slice(bytes),
                Action::Truncate {
                    file: File::Log,
                    len,
                } => self.log.truncate(*len as usize),
                Action::Truncate {
                    file: File::Marks,
                    len,
                } => self.marks.truncate(*len as usize),
                _ => {}
            }
        }
    }
}

fn sends_checkpoint(actions: &[Act]) -> Vec<(usize, u64)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                to,
                message: Message::Checkpoint { body, .. },
            } => Some((*to, body.window.number)),
            _ => None,
        })
        .collect()
}

fn sync_token(actions: &[Act]) -> Option<u64> {
    actions.iter().find_map(|a| match a {
        Action::Sync { token } => Some(*token),
        _ => None,
    })
}

/// Feeds cutoffs until a live window closes; returns the actions of that cutoff.
fn until_a_window_closes(m: &mut M, disk: &mut Disk) -> Vec<Act> {
    for cutoff in 0..8 {
        let actions = feed(m, cutoff);
        disk.apply(&actions);
        if sync_token(&actions).is_some() {
            return actions;
        }
    }
    panic!("no window closed in eight cutoffs");
}

// REQ: OA-NOD-017
#[test]
fn a_checkpoint_is_sent_only_after_the_sync_that_makes_what_it_covers_durable() {
    // Derivation: cutoffs 0 to 3 are in the first window of receipt time (1.03 s to 4.03 s) and
    // cutoff 4 (5.03 s) is the first of the next, so it closes the first window. The checkpoint
    // covers records the log holds, so the node writes its mark, asks for a sync, and sends the
    // checkpoint to both peers only when told the sync is done. With the planted bug the sends
    // come with the close, before the sync, and the first assertion below fails.
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    let started = start(&mut m, true, &[], &[]);
    assert!(started.contains(&Action::SetTimer { after_ms: 1_000 }));
    let closing = until_a_window_closes(&mut m, &mut disk);
    assert_eq!(
        sends_checkpoint(&closing),
        Vec::new(),
        "no checkpoint before its sync"
    );
    let marks_at = closing
        .iter()
        .position(|a| {
            matches!(
                a,
                Action::Write {
                    file: File::Marks,
                    ..
                }
            )
        })
        .unwrap();
    let sync_at = closing
        .iter()
        .position(|a| matches!(a, Action::Sync { .. }))
        .unwrap();
    assert!(
        marks_at < sync_at,
        "the mark is written before the sync is asked for"
    );
    let done = m.handle(Event::DiskDone {
        token: sync_token(&closing).unwrap(),
    });
    let first = SCENARIO.first_window();
    assert_eq!(sends_checkpoint(&done), vec![(1, first), (2, first)]);

    let mut early = machine(Bugs::none().with(Bug::PublishBeforeSync));
    let mut scratch = Disk::default();
    start(&mut early, true, &[], &[]);
    let closing = until_a_window_closes(&mut early, &mut scratch);
    assert_eq!(
        sends_checkpoint(&closing),
        vec![(1, first), (2, first)],
        "the planted bug sends before the sync"
    );
}

// REQ: OA-NOD-017
#[test]
fn a_restarted_node_replays_its_log_to_what_it_published_and_waits_in_shadow() {
    // Derivation: the node writes every input before it applies it, so a node started from the
    // log it wrote reaches the same checkpoint for the same window. Every checkpoint is marked,
    // so the restart writes no mark again, and it is not trusted: it starts in shadow, with no
    // match yet. A fresh start is trusted.
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    assert!(start(&mut m, true, &[], &[]).contains(&Action::Publish(Notice::Phase(Phase::Trusted))));
    let closing = until_a_window_closes(&mut m, &mut disk);
    m.handle(Event::DiskDone {
        token: sync_token(&closing).unwrap(),
    });
    let first = SCENARIO.first_window();
    let published = m.own_checkpoint(LaneKind::Live, first).unwrap().clone();

    let mut again = machine(Bugs::none());
    let restart = start(&mut again, false, &disk.log, &disk.marks);
    assert!(
        restart.contains(&Action::Publish(Notice::Phase(Phase::Shadow {
            matched: 0
        })))
    );
    assert_eq!(
        again.own_checkpoint(LaneKind::Live, first),
        Some(&published)
    );
    assert!(
        !restart.iter().any(|a| matches!(a, Action::Write { .. })),
        "a checkpoint already marked is not marked again"
    );
    assert!(restart.contains(&Action::SetTimer { after_ms: 1_000 }));
}

// REQ: OA-NOD-017
#[test]
fn a_restarted_node_gives_nothing_it_read_before_a_sync_of_it_is_done() {
    // Derivation: what a node reads back at its start was written before the crash, and may not have
    // been synced: a process that stops and starts again reads it from the cache of the system, and
    // a power cut after that takes it. So the start asks for a sync, and until it is done
    // the node sends nothing in its ticks and answers nothing, though it holds the summary of the
    // window a peer asks for. Once it is done the same tick and the same question are answered.
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..20 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
    }
    let sends = |actions: &[Act]| {
        actions
            .iter()
            .filter(|a| matches!(a, Action::Send { .. }))
            .count()
    };
    let ask = || Event::Message {
        from: 1,
        message: Message::HeadsAsk {
            windows: vec![SCENARIO.first_window()],
        },
    };
    let mut again = machine(Bugs::none());
    let begun = start(&mut again, false, &disk.log, &disk.marks);
    let token = sync_token(&begun).expect("a start that read a log syncs it");
    let mut before = sends(&begun);
    for _ in 0..5 {
        before += sends(&again.handle(Event::Tick));
        before += sends(&again.handle(ask()));
    }
    assert_eq!(before, 0);
    again.handle(Event::DiskDone { token });
    assert!(sends(&again.handle(ask())) > 0);
    assert!(sends(&again.handle(Event::Tick)) > 0);
}

// REQ: OA-NOD-017
#[test]
fn a_node_whose_disk_does_not_reach_what_it_published_says_so_and_stays_silent() {
    // Derivation: a bit flipped in the first record of the log makes the replay stop there, so the
    // checkpoint the marks say was published cannot be derived: the node is damaged. It leaves the
    // disk as it found it (so its next start finds it damaged too), answers no event, and sends
    // nothing. A torn last write is not damage: the log is cut to the whole frames before it.
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    let closing = until_a_window_closes(&mut m, &mut disk);
    m.handle(Event::DiskDone {
        token: sync_token(&closing).unwrap(),
    });

    let mut flipped = disk.log.clone();
    flipped[20] ^= 0x04;
    let mut damaged = machine(Bugs::none());
    let first = start(&mut damaged, false, &flipped, &disk.marks);
    assert!(first.contains(&Action::Publish(Notice::Phase(Phase::Damaged))));
    assert!(
        !first.iter().any(|a| matches!(a, Action::Truncate { .. })),
        "the evidence is left"
    );
    assert_eq!(damaged.phase(), Phase::Damaged);
    assert_eq!(feed(&mut damaged, 9), Vec::new());
    assert_eq!(damaged.handle(Event::Tick), Vec::new());

    let mut torn = disk.log.clone();
    torn.extend_from_slice(&frame(b"a record that was being written")[..9]);
    let mut resumed = machine(Bugs::none());
    let actions = start(&mut resumed, false, &torn, &disk.marks);
    assert!(actions.contains(&Action::Truncate {
        file: File::Log,
        len: disk.log.len() as u64
    }));
    assert!(matches!(resumed.phase(), Phase::Shadow { .. }));
}

// REQ: OA-NOD-017
#[test]
fn a_file_reads_back_its_whole_frames_and_tells_a_torn_end_from_a_changed_disk() {
    // Derivation: three frames read back as three and a clean end. A fourth cut short at any
    // length, from one byte of its header to all but its last byte, is a torn write (the node
    // stopped part way) and its bytes are not counted. A bit flipped in any byte of the last
    // frame (its length, the check of its length, its payload, its check) is a changed disk, and
    // so is a flipped bit in a frame with whole frames after it. The length is checked before
    // it is believed, so a flipped length that makes the last frame longer than the file is
    // told from a frame that was cut short.
    let mut file = Vec::new();
    for payload in [&b"one"[..], &b"two"[..], &b"three"[..]] {
        file.extend_from_slice(&frame(payload));
    }
    let (payloads, len, tail) = frames(&file);
    assert_eq!(payloads, vec![&b"one"[..], &b"two"[..], &b"three"[..]]);
    assert_eq!((len, tail), (file.len(), Tail::Clean));

    let fourth = frame(b"four");
    for cut in 1..fourth.len() {
        let mut torn = file.clone();
        torn.extend_from_slice(&fourth[..cut]);
        let (read, whole, tail) = frames(&torn);
        assert_eq!(tail, Tail::Torn, "cut after {cut} bytes");
        assert_eq!(
            (read.len(), whole),
            (3, file.len()),
            "cut after {cut} bytes"
        );
    }

    let mut with_last = file.clone();
    with_last.extend_from_slice(&fourth);
    for at in file.len()..with_last.len() {
        for bit in 0..8 {
            let mut flipped = with_last.clone();
            flipped[at] ^= 1 << bit;
            let (read, whole, tail) = frames(&flipped);
            assert_eq!(tail, Tail::Corrupt, "byte {at} bit {bit} of the last frame");
            assert_eq!((read.len(), whole), (3, file.len()), "byte {at} bit {bit}");
        }
    }

    let mut early = file.clone();
    early[9] ^= 1;
    assert_eq!(
        frames(&early).2,
        Tail::Corrupt,
        "a bad frame with whole frames after it"
    );
}

/// Gives the node `Event::DiskDone` for every sync it asks for, until it asks for no more.
fn settle(m: &mut M, disk: &mut Disk, mut actions: Vec<Act>) -> Vec<Act> {
    let mut all = Vec::new();
    loop {
        disk.apply(&actions);
        let token = sync_token(&actions);
        all.extend(actions);
        let Some(token) = token else { return all };
        actions = m.handle(Event::DiskDone { token });
    }
}

/// Whether the actions ask for a read of the log.
fn reads_log(actions: &[Act]) -> bool {
    actions.iter().any(|a| matches!(a, Action::ReadLog { .. }))
}

/// Gives the node what the disk holds of each range of the log it asked for in `actions`: what
/// it did when they came.
fn serve(m: &mut M, disk: &Disk, actions: &[Act]) -> Vec<Act> {
    let mut all = Vec::new();
    for action in actions {
        if let Action::ReadLog { offset, len } = action {
            let from = usize::try_from(*offset).unwrap();
            let to = usize::try_from(*offset + *len).unwrap().min(disk.log.len());
            all.extend(m.handle(Event::LogRead {
                offset: *offset,
                bytes: disk.log.get(from..to).unwrap_or(&[]).to_vec(),
            }));
        }
    }
    all
}

fn tick(m: &mut M, disk: &mut Disk) -> Vec<Act> {
    let actions = m.handle(Event::Tick);
    settle(m, disk, actions)
}

/// A tick, and the ranges of the log the node asks for in it and after each answer, given.
fn tick_read(m: &mut M, disk: &mut Disk) -> Vec<Act> {
    let all = tick(m, disk);
    read_all(m, disk, all)
}

/// Gives the node the ranges of the log it asks for in `all` and after each answer.
fn read_all(m: &mut M, disk: &mut Disk, mut all: Vec<Act>) -> Vec<Act> {
    let mut asked = all.clone();
    while reads_log(&asked) {
        let served = serve(m, disk, &asked);
        asked = settle(m, disk, served);
        all.extend(asked.clone());
    }
    all
}

/// Delivers a message, and the ranges of the log the node asks for then.
fn deliver_read(m: &mut M, disk: &mut Disk, from: usize, message: Message<ToyItem>) -> Vec<Act> {
    let all = deliver(m, disk, from, message);
    read_all(m, disk, all)
}

/// Feeds cutoffs until the node holds its own summary of the first window.
fn until_frozen(m: &mut M, disk: &mut Disk) -> Vec<Act> {
    let first = SCENARIO.first_window();
    let mut all = Vec::new();
    for cutoff in 0..30 {
        let actions = feed(m, cutoff);
        all.extend(settle(m, disk, actions));
        if m.holds_summary(m.id(), first) {
            return all;
        }
    }
    panic!("no summary frozen in thirty cutoffs");
}

fn summary_to(actions: &[Act], to: usize, member: usize) -> Option<Message<ToyItem>> {
    actions.iter().find_map(|a| match a {
        Action::Send {
            to: t,
            message: m @ Message::Summary { member: who, .. },
        } if *t == to && *who == member => Some(m.clone()),
        _ => None,
    })
}

// REQ: OA-NOD-022
#[test]
fn a_node_waits_the_stated_time_for_a_member_and_then_adopts_without_it() {
    // Derivation: ABSENT_NS is 10 s and a tick is 1 s, so a node that froze its summary of a
    // window and holds nobody else's adopts it at the tenth tick after, with the members it
    // holds (itself): its mask is bit 0, it says which members it compares without, and the
    // window is not adopted a tick sooner. Nothing else is adopted before it.
    assert_eq!(ABSENT_NS, 10_000_000_000);
    let wait = ABSENT_NS / (TICK_MS * 1_000_000);
    let first = SCENARIO.first_window();
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    assert_eq!(m.next_window(), first);
    let mut notices = Vec::new();
    for t in 1..=wait {
        let actions = tick(&mut m, &mut disk);
        notices.extend(actions.into_iter().filter_map(|a| match a {
            Action::Publish(n) => Some(n),
            _ => None,
        }));
        if t < wait {
            assert_eq!(
                m.next_window(),
                first,
                "adopted at tick {t}, before the wait"
            );
        }
    }
    assert!(m.next_window() > first, "adopted at the tenth tick");
    assert_eq!(m.cover().get(0), Some(Cell::of(1)));
    assert!(notices.contains(&Notice::Without {
        window: first,
        members: vec![1, 2]
    }));
    assert_eq!(
        m.own_checkpoint(LaneKind::Compare, first)
            .map(|b| b.window.number),
        Some(first)
    );
}

// REQ: OA-NOD-022
#[test]
fn a_summary_that_comes_after_the_window_is_added_and_a_larger_checkpoint_is_published() {
    // Derivation: node 0 adopted the first window without node 1 (cover weight 1). Node 1's
    // summary then arrives; node 0 asks for the report behind it, gets it, goes back and adopts
    // the union: its mask becomes bits 0 and 1 (weight 2), one revision is counted, and the
    // revision is in the log (a record tagged 6) and its mark on disk before the checkpoint
    // goes out, with the larger cover. A node that never revises (the planted bug) stays at
    // weight 1, which is how this test fails when the behaviour is broken.
    let first = SCENARIO.first_window();
    for bug in [None, Some(Bug::NeverRevise)] {
        let bugs = bug.map_or(Bugs::none(), |b| Bugs::none().with(b));
        let mut m0 = machine_of(0, KEEP_WINDOWS, bugs);
        let mut m1 = machine_of(1, KEEP_WINDOWS, Bugs::none());
        let (mut d0, mut d1) = (Disk::default(), Disk::default());
        start(&mut m0, true, &[], &[]);
        start(&mut m1, true, &[], &[]);
        until_frozen(&mut m0, &mut d0);
        let from_1 = until_frozen(&mut m1, &mut d1);
        for _ in 0..10 {
            tick(&mut m0, &mut d0);
        }
        assert_eq!(m0.cover().get(0), Some(Cell::of(1)));
        let summary = summary_to(&from_1, 0, 1).expect("node 1 sent its summary");
        let before = d0.log.len();
        let mut raws: Vec<Vec<Act>> = Vec::new();
        let got = m0.handle(Event::Message {
            from: 1,
            message: summary,
        });
        raws.push(got.clone());
        let mut all = settle(&mut m0, &mut d0, got);
        let ticked = m0.handle(Event::Tick);
        raws.push(ticked.clone());
        all.extend(settle(&mut m0, &mut d0, ticked));
        let request = all.iter().find_map(|a| match a {
            Action::Send {
                to: 1,
                message: m @ Message::Request { .. },
            } => Some(m.clone()),
            _ => None,
        });
        // A window of node 1 with reports needs them fetched; one without needs no request.
        let delivered = match request {
            Some(request) => {
                let report = m1
                    .handle(Event::Message {
                        from: 0,
                        message: request,
                    })
                    .into_iter()
                    .find_map(|a| match a {
                        Action::Send {
                            message: m @ Message::Report { .. },
                            ..
                        } => Some(m),
                        _ => None,
                    })
                    .expect("node 1 serves the report");
                let delivered = m0.handle(Event::Message {
                    from: 1,
                    message: report,
                });
                raws.push(delivered.clone());
                delivered
            }
            None => Vec::new(),
        };
        let mut after = delivered.clone();
        if let Some(token) = sync_token(&delivered) {
            // Nothing is sent before the sync that makes the revision durable.
            assert!(sends_checkpoint(&delivered).is_empty());
            d0.apply(&delivered);
            after.extend(m0.handle(Event::DiskDone { token }));
        }
        after.extend(tick(&mut m0, &mut d0));
        if bug.is_some() {
            assert_eq!(m0.revisions(), 0, "a node that never revises");
            assert_eq!(m0.cover().get(0), Some(Cell::of(1)));
            continue;
        }
        assert_eq!(m0.revisions(), 1);
        assert_eq!(m0.cover().get(0), Some(Cell::of(3)));
        let revised_in_log = frames(&d0.log[before..])
            .0
            .iter()
            .any(|p| p.first() == Some(&6));
        assert!(revised_in_log, "the revision is in the log");
        // The event that wrote the revision asked for its sync and sent no checkpoint yet.
        let writing = raws
            .iter()
            .find(|raw| {
                raw.iter().any(|a| match a {
                    Action::Write {
                        file: File::Log,
                        bytes,
                    } => frames(bytes).0.first().and_then(|p| p.first()) == Some(&6),
                    _ => false,
                })
            })
            .expect("an event wrote the revision");
        assert!(sync_token(writing).is_some());
        assert!(sends_checkpoint(writing).is_empty());
        let covers: Vec<Cover> = all
            .iter()
            .chain(after.iter())
            .filter_map(|a| match a {
                Action::Send {
                    message:
                        Message::Checkpoint {
                            lane: LaneKind::Compare,
                            body,
                            cover,
                            ..
                        },
                    ..
                } if body.window.number == first => Some(cover.clone()),
                _ => None,
            })
            .collect();
        assert!(!covers.is_empty(), "the revised checkpoint is sent");
        assert!(covers.iter().all(|c| c.weight() == 2));
    }
}

// REQ: OA-NOD-023
#[test]
fn a_node_asked_about_windows_older_than_its_memory_reads_its_log_and_goes_back_to_the_start() {
    // Derivation: with two windows of memory, a peer's checkpoint for a late window covers the
    // first window with a member this node lacks. The node asks its shell for the log, keeps
    // what the log holds (a `Deep` notice) and goes on to ask for the summary the peer's cover
    // shows it lacks; before a claim like that it asks for nothing. Without a claim that shows
    // a difference no read is asked for, however many ticks pass.
    let first = SCENARIO.first_window();
    let mut m0 = machine_of(0, 2, Bugs::none());
    let mut m1 = machine_of(1, 2, Bugs::none());
    let (mut d0, mut d1) = (Disk::default(), Disk::default());
    start(&mut m0, true, &[], &[]);
    start(&mut m1, true, &[], &[]);
    let (mut a0, mut a1) = (Vec::new(), Vec::new());
    for cutoff in 0..40 {
        let x = feed(&mut m0, cutoff);
        a0.extend(settle(&mut m0, &mut d0, x));
        let y = feed(&mut m1, cutoff);
        a1.extend(settle(&mut m1, &mut d1, y));
    }
    for _ in 0..50 {
        a0.extend(tick(&mut m0, &mut d0));
        a1.extend(tick(&mut m1, &mut d1));
    }
    assert!(m0.next_window() > first + 3 && m1.next_window() > first + 3);
    assert!(
        !a0.iter().any(|a| matches!(a, Action::ReadLog { .. })),
        "no claim, no read"
    );
    let claim = a1
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                to: 0,
                message:
                    m @ Message::Checkpoint {
                        lane: LaneKind::Compare,
                        body,
                        ..
                    },
            } if body.window.number >= first + 3 => Some(m.clone()),
            _ => None,
        })
        .next_back()
        .expect("node 1 published a late comparison checkpoint");
    m0.handle(Event::Message {
        from: 1,
        message: claim,
    });
    let actions = tick(&mut m0, &mut d0);
    assert!(reads_log(&actions), "{actions:?}");
    let read = serve(&mut m0, &d0, &actions);
    assert!(read
        .iter()
        .any(|a| matches!(a, Action::Publish(Notice::Deep { .. }))));
    assert_eq!(m0.deep_sessions(), 1);
    // The summary it lacks is asked for with its own: older than its memory, and held again.
    let asked = tick(&mut m0, &mut d0);
    assert!(
        asked.iter().any(|a| matches!(
            a,
            Action::Send {
                message: Message::Summary { reply: true, .. },
                ..
            }
        )),
        "{asked:?}"
    );
}

fn signed_summary(who: usize, summary: Summary) -> Message<ToyItem> {
    let tag = authority().sign(who, &summary_bytes(&summary));
    Message::Summary {
        member: who,
        summary,
        tag,
        reply: false,
    }
}

fn deliver(m: &mut M, disk: &mut Disk, from: usize, message: Message<ToyItem>) -> Vec<Act> {
    let actions = m.handle(Event::Message { from, message });
    settle(m, disk, actions)
}

fn voided(actions: &[Act]) -> Vec<(usize, u64)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Publish(Notice::Voided { member, window }) => Some((*member, *window)),
            _ => None,
        })
        .collect()
}

fn void_to(actions: &[Act], to: usize) -> Option<Message<ToyItem>> {
    actions.iter().find_map(|a| match a {
        Action::Send {
            to: t,
            message: m @ Message::Void { .. },
        } if *t == to => Some(m.clone()),
        _ => None,
    })
}

/// Two different summaries of the first window that member 1 signed, as messages.
fn two_summaries() -> (Message<ToyItem>, Message<ToyItem>) {
    let first = SCENARIO.first_window();
    let leaf = |k| SCENARIO.fabricated(first, k, false).unwrap().leaf;
    let x = summary_of(first, vec![leaf(1)]);
    let y = summary_of(first, vec![leaf(1), leaf(2)]);
    (signed_summary(1, x), signed_summary(1, y))
}

// REQ: OA-NOD-025
#[test]
fn two_different_summaries_of_one_member_make_it_void_for_the_window_and_the_proof_travels() {
    // Derivation: member 1 signs two different summaries of the first window (one leaf, and the
    // same leaf with a second). The node holds the first and, at the second, has both with the
    // member's tag on each, which is the proof: it publishes `Voided`, logs the proof and, once
    // the log is synced, sends it to both peers. It then adopts the window after the stated wait
    // with member 1 void (its reports left out) and the cover cell says so: present is the node
    // itself (bit 0) and void is member 1 (bit 1). A node that never saw either summary takes the
    // proof from the message and is void for the member too, and a proof with one tag altered is
    // not taken. With the planted bug (first summary wins) nobody is void.
    let first = SCENARIO.first_window();
    let (x, y) = two_summaries();
    for bug in [None, Some(Bug::FirstSummaryWins)] {
        let bugs = bug.map_or(Bugs::none(), |b| Bugs::none().with(b));
        let mut m = machine_of(0, KEEP_WINDOWS, bugs);
        let mut disk = Disk::default();
        start(&mut m, true, &[], &[]);
        until_frozen(&mut m, &mut disk);
        let a = deliver(&mut m, &mut disk, 1, x.clone());
        assert!(voided(&a).is_empty());
        let b = deliver(&mut m, &mut disk, 1, y.clone());
        if bug.is_some() {
            assert!(voided(&b).is_empty() && !m.is_void(1, first));
            continue;
        }
        assert_eq!(voided(&b), vec![(1, first)]);
        assert!(m.is_void(1, first));
        let proof = void_to(&b, 2).expect("the proof is sent once it is synced");
        assert!(void_to(&b, 1).is_some());
        let logged = frames(&disk.log).0.iter().any(|p| p.first() == Some(&7));
        assert!(logged, "the proof is in the log");
        for _ in 0..10 {
            tick(&mut m, &mut disk);
        }
        assert_eq!(
            m.cover().get(0),
            Some(Cell {
                present: 1,
                void: 2
            })
        );
        // A node that saw neither summary takes the proof, and not an altered one.
        let mut other = machine_of(2, KEEP_WINDOWS, Bugs::none());
        let mut other_disk = Disk::default();
        start(&mut other, true, &[], &[]);
        let Message::Void {
            member,
            window,
            proof: Proof::Two { a, b },
        } = proof.clone()
        else {
            panic!("the proof of two summaries");
        };
        let mut altered = b;
        altered.tag = [0; 8];
        let bad = Message::Void {
            member,
            window,
            proof: Proof::Two { a, b: altered },
        };
        deliver(&mut other, &mut other_disk, 0, bad);
        assert!(!other.is_void(1, first));
        deliver(&mut other, &mut other_disk, 0, proof);
        assert!(other.is_void(1, first));
    }
}

// REQ: OA-NOD-026
#[test]
fn a_summary_that_is_not_signed_by_the_member_it_names_is_dropped_and_counted() {
    // Derivation: a summary in member 1's name arrives from node 2 with a tag that is not
    // member 1's (here all zeros, as any tag a peer makes up is). It is dropped and counted, and
    // the node does not hold it. The same message sent by member 1 itself with that tag is
    // dropped too (the planted bug trusts only what a peer passes on, so it takes the relayed
    // one and still drops the sender's own). A summary with member 1's real tag is kept whoever
    // passes it on.
    let first = SCENARIO.first_window();
    let (real, _) = two_summaries();
    let Message::Summary { summary, .. } = real.clone() else {
        panic!("a summary");
    };
    let forged = Message::Summary {
        member: 1,
        summary,
        tag: [0; 8],
        reply: false,
    };
    for bug in [None, Some(Bug::TrustRelay)] {
        let bugs = bug.map_or(Bugs::none(), |b| Bugs::none().with(b));
        let mut m = machine_of(0, KEEP_WINDOWS, bugs);
        let mut disk = Disk::default();
        start(&mut m, true, &[], &[]);
        deliver(&mut m, &mut disk, 1, forged.clone());
        assert_eq!(m.refused_unsigned(), 1, "sent by the member itself");
        assert!(!m.holds_summary(1, first));
        deliver(&mut m, &mut disk, 2, forged.clone());
        assert_eq!(m.holds_summary(1, first), bug.is_some());
        assert_eq!(m.refused_unsigned(), if bug.is_some() { 1 } else { 2 });
    }
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    deliver(&mut m, &mut disk, 2, real);
    assert!(m.holds_summary(1, first));
    assert_eq!(m.refused_unsigned(), 0);
}

// REQ: OA-NOD-027
#[test]
fn a_summary_that_lists_a_report_of_another_window_is_void_and_the_lane_refuses_such_a_set() {
    // Derivation: a report made for the window after the first (3 windows on) is listed in
    // member 1's signed summary of the first window. The engine says it hashes to its leaf and
    // that it is not in the window, and refuses a set that holds it (as the regional lane does
    // with `WrongWindow`). When the report arrives, the node has the signed summary and the
    // report, which is the proof: member 1 is void for the window, and the node holds nothing
    // out of its window.
    let first = SCENARIO.first_window();
    let stray = SCENARIO.fabricated(first, 0, true).unwrap();
    assert!(ToyEngine::intact(&stray));
    assert!(!ToyEngine::in_window(&stray, first));
    assert!(!ToyEngine::verify(&stray, first));
    let mut engine = SCENARIO.engine(0).unwrap();
    assert!(engine.adopt(first, &[stray]).is_err());
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    deliver(
        &mut m,
        &mut disk,
        1,
        signed_summary(1, summary_of(first, vec![stray.leaf])),
    );
    assert!(!m.is_void(1, first));
    let got = deliver(
        &mut m,
        &mut disk,
        2,
        Message::Report {
            window: first,
            items: vec![stray],
        },
    );
    assert_eq!(voided(&got), vec![(1, first)]);
    assert!(m.is_void(1, first));
    for _ in 0..10 {
        tick(&mut m, &mut disk);
    }
    assert_eq!(m.phase(), Phase::Trusted);
    assert_eq!(
        m.cover().get(0),
        Some(Cell {
            present: 1,
            void: 2
        })
    );
}

// REQ: OA-NOD-028
#[test]
fn what_a_peer_can_make_a_node_hold_has_fixed_ceilings() {
    // Derivation: node 0 is flooded by member 1 (3 members). (1) 3,000 summaries of windows far
    // beyond the ceiling, and one of 4,097 leaves (the engine's `MAX_ITEMS` is 4,096) for the
    // first window: each is dropped and counted, none is held. (2) A chain of about a hundred
    // strictly larger checkpoints of a window a hundred on, each of a hundred runs (a member's
    // value only goes up, so each is above the one before and each would be logged): the node
    // logs them until the member's bucket of `CLAIM_BUCKET_BYTES` (128 KB) is empty and no
    // further, compares the rest from memory, and counts them as throttled. (3) 2,000 distinct
    // bodies of one cover: none is above the one held, so none is logged, and the node keeps
    // `MAX_CLAIMS` or fewer of them. The log after all of it is within a fixed number of bytes of
    // what it was.
    let first = SCENARIO.first_window();
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    let before = disk.log.len();
    for k in 0..3_000u64 {
        let far = summary_of(first + 1_000_000 + k, Vec::new());
        deliver(&mut m, &mut disk, 1, signed_summary(1, far));
    }
    let leaves: Vec<_> = (0..=<ToyEngine as Engine>::MAX_ITEMS as u64)
        .map(|k| SCENARIO.fabricated(first, 10 + k, false).unwrap().leaf)
        .collect();
    deliver(
        &mut m,
        &mut disk,
        1,
        signed_summary(1, summary_of(first, leaves)),
    );
    assert_eq!(m.refused_bounds(), 3_001);
    assert!(!m.holds_summary(1, first));
    let body = {
        for _ in 0..10 {
            tick(&mut m, &mut disk);
        }
        m.own_checkpoint(LaneKind::Compare, first).unwrap().clone()
    };
    let mut body1 = body.clone();
    body1.origin = "n1".into();
    let claim = |body: &oa_record::CheckpointBody, cell: Cell| {
        let cover = Cover::from_runs(vec![oa_node_check::machine::Run { count: 1, cell }]);
        let tag = authority().sign(1, &claim_bytes(LaneKind::Compare, body, &cover));
        Message::Checkpoint {
            lane: LaneKind::Compare,
            body: body.clone(),
            cover,
            tag,
            reply: false,
        }
    };
    // A chain of strictly larger covers of a window a hundred on: each has a hundred and one
    // cells that alternate, so each is a hundred runs of 20 bytes, and each is above the one
    // before. About 100 of them cost the node twice the bucket if it logged them all.
    let far = first + 100;
    let mut body_far = body1.clone();
    body_far.window.number = far;
    let chain_cover = |upto: usize, void: bool| {
        let mut cover = Cover::default();
        for i in 0..=100usize {
            cover.push(match (i % 2 == 0, void, i <= upto) {
                (false, _, _) => Cell::of(0b001),
                (true, false, true) => Cell::of(0b011),
                (true, false, false) => Cell::of(0b001),
                (true, true, true) => Cell {
                    present: 0b001,
                    void: 0b010,
                },
                (true, true, false) => Cell::of(0b011),
            });
        }
        cover
    };
    let claim_far = |cover: Cover| {
        let tag = authority().sign(1, &claim_bytes(LaneKind::Compare, &body_far, &cover));
        Message::Checkpoint {
            lane: LaneKind::Compare,
            body: body_far.clone(),
            cover,
            tag,
            reply: false,
        }
    };
    let log_before_claims = disk.log.len();
    for void in [false, true] {
        for upto in (0..=100usize).step_by(2) {
            deliver(&mut m, &mut disk, 1, claim_far(chain_cover(upto, void)));
        }
    }
    let grown = disk.log.len() - log_before_claims;
    assert!(
        grown <= CLAIM_BUCKET_BYTES,
        "{grown} bytes of claims logged"
    );
    assert!(m.throttled() > 0, "the bucket ran out");
    let log_after_chain = disk.log.len();
    for k in 0..2_000u64 {
        let mut other = body1.clone();
        other.state = [u8::try_from(k % 251).unwrap() + 1; 32];
        deliver(
            &mut m,
            &mut disk,
            1,
            claim(
                &other,
                Cell {
                    present: 7,
                    void: 0,
                },
            ),
        );
    }
    assert!(disk.log.len() - log_after_chain <= 4_096);
    let (summaries, voids, claims, _) = m.held();
    assert!(claims <= MAX_CLAIMS * 3, "{claims} claims held");
    assert!(summaries <= 64 && voids == 0);
    assert!(
        disk.log.len() - before < 200_000,
        "{} bytes",
        disk.log.len() - before
    );
}

// REQ: OA-NOD-028
#[test]
fn a_network_of_more_than_sixty_four_members_is_refused() {
    // Derivation: a set of members is a `u64` and a window's cell is two of them, so 65 members
    // cannot be written in one; 64 can, and 0 members or an id outside them cannot be a node.
    let cfg = |id, members| Config {
        id,
        members,
        first_window: SCENARIO.first_window(),
        shadow_required: SHADOW_MATCHES,
        keep_windows: KEEP_WINDOWS,
        bugs: Bugs::none(),
    };
    assert_eq!(MAX_MEMBERS, 64);
    let make =
        |id, members| Machine::new(cfg(id, members), SCENARIO.engine(0).unwrap(), authority());
    assert!(make(0, 64).is_ok());
    assert!(make(63, 64).is_ok());
    assert!(make(0, 65).is_err());
    assert!(make(0, 0).is_err());
    assert!(make(3, 3).is_err());
}

// REQ: OA-NOD-029
#[test]
fn a_report_is_also_asked_of_a_peer_whose_checkpoint_covers_the_member_that_listed_it() {
    // Derivation: node 0 adopted the first window without member 1; member 1's summary then
    // comes, listing a report node 0 lacks. Node 2's checkpoint for that window covers member 1
    // (it holds the report). The node asks the lister first and then each peer whose checkpoint covers
    // it, by turns. With the planted bug (only the lister is asked) it never asks node 2.
    let first = SCENARIO.first_window();
    let wait = ABSENT_NS / (TICK_MS * 1_000_000);
    let item = SCENARIO.fabricated(first, 0, false).unwrap();
    for bug in [None, Some(Bug::AskListersOnly)] {
        let bugs = bug.map_or(Bugs::none(), |b| Bugs::none().with(b));
        let mut m = machine_of(0, KEEP_WINDOWS, bugs);
        let mut disk = Disk::default();
        start(&mut m, true, &[], &[]);
        until_frozen(&mut m, &mut disk);
        for _ in 0..wait {
            tick(&mut m, &mut disk);
        }
        assert!(m.next_window() > first);
        let mut body = m.own_checkpoint(LaneKind::Compare, first).unwrap().clone();
        body.origin = "n2".into();
        let cover = Cover::of_masks(&[0b111]);
        let tag = authority().sign(2, &claim_bytes(LaneKind::Compare, &body, &cover));
        deliver(
            &mut m,
            &mut disk,
            2,
            Message::Checkpoint {
                lane: LaneKind::Compare,
                body,
                cover,
                tag,
                reply: false,
            },
        );
        deliver(
            &mut m,
            &mut disk,
            1,
            signed_summary(1, summary_of(first, vec![item.leaf])),
        );
        let mut asked = Vec::new();
        for _ in 0..8 {
            asked.extend(tick(&mut m, &mut disk).iter().filter_map(|a| match a {
                Action::Send {
                    to,
                    message: Message::Request { window, .. },
                } => Some((*to, *window)),
                _ => None,
            }));
        }
        let second = if bug.is_some() { 1 } else { 2 };
        assert_eq!(asked, [(1, first), (second, first)].repeat(4));
        assert_eq!(m.held().3, 1);
        let (window, items) = (first, vec![item]);
        deliver(&mut m, &mut disk, 2, Message::Report { window, items });
        assert_eq!(m.held().3, 0);
    }
}

// REQ: OA-NOD-026
#[test]
fn a_checkpoint_with_a_wrong_tag_or_a_cover_of_the_wrong_shape_is_dropped_and_counted() {
    // Derivation: node 0 holds its own comparison checkpoint of the first window (its cover has
    // one cell). From member 1, a checkpoint of that window (1) with a tag that is not member 1's
    // is dropped as unsigned; (2) with a cover of two cells (a window too many) is dropped out
    // of bounds; (3) with a cover that names member 5 of three, is dropped out of bounds; (4) with
    // a member both present and void in one cell, is dropped out of bounds; and (5) a good one,
    // signed, one cell, members that exist, is kept (a peer's checkpoint of a window the node holds
    // is what the comparison needs). Each drop is counted once and nothing but the good one is held.
    let first = SCENARIO.first_window();
    let wait = ABSENT_NS / (TICK_MS * 1_000_000);
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    for _ in 0..wait {
        tick(&mut m, &mut disk);
    }
    let mut body = m.own_checkpoint(LaneKind::Compare, first).unwrap().clone();
    body.origin = "n1".into();
    let send = |m: &mut M, disk: &mut Disk, cover: Cover, signed: bool| {
        let tag = if signed {
            authority().sign(1, &claim_bytes(LaneKind::Compare, &body, &cover))
        } else {
            [0; 8]
        };
        deliver(
            m,
            disk,
            1,
            Message::Checkpoint {
                lane: LaneKind::Compare,
                body: body.clone(),
                cover,
                tag,
                reply: false,
            },
        );
    };
    let good = Cover::of_masks(&[0b011]);
    send(&mut m, &mut disk, good.clone(), false);
    assert_eq!((m.refused_unsigned(), m.refused_bounds()), (1, 0));
    send(&mut m, &mut disk, Cover::of_masks(&[0b011, 0b011]), true);
    assert_eq!((m.refused_unsigned(), m.refused_bounds()), (1, 1));
    send(&mut m, &mut disk, Cover::of_masks(&[0b10_0011]), true);
    assert_eq!((m.refused_unsigned(), m.refused_bounds()), (1, 2));
    let both = Cell {
        present: 0b011,
        void: 0b010,
    };
    send(
        &mut m,
        &mut disk,
        Cover::from_runs(vec![oa_node_check::machine::Run {
            count: 1,
            cell: both,
        }]),
        true,
    );
    assert_eq!((m.refused_unsigned(), m.refused_bounds()), (1, 3));
    assert_eq!(m.held().2, 0);
    send(&mut m, &mut disk, good, true);
    assert_eq!((m.refused_unsigned(), m.refused_bounds()), (1, 3));
    assert_eq!(m.held().2, 1);
}

/// A signed checkpoint of one cell from member 1, naming `present` and `void` of the members.
fn claim_of_member_1(
    body: &oa_record::CheckpointBody,
    present: u64,
    void: u64,
) -> Message<ToyItem> {
    let cover = Cover::from_runs(vec![oa_node_check::machine::Run {
        count: 1,
        cell: Cell { present, void },
    }]);
    let tag = authority().sign(1, &claim_bytes(LaneKind::Compare, body, &cover));
    Message::Checkpoint {
        lane: LaneKind::Compare,
        body: body.clone(),
        cover,
        tag,
        reply: false,
    }
}

fn equivocations(actions: &[Act]) -> usize {
    actions
        .iter()
        .filter(|a| matches!(a, Action::Publish(Notice::Equivocation { member: 1, .. })))
        .count()
}

// REQ: OA-NOD-025
#[test]
fn a_member_that_fills_the_claim_set_with_growing_claims_is_still_accused_when_it_contradicts() {
    // Derivation: three members, so a member's value in a cell is 0 (absent), 1 (present) or 2
    // (void) for each of three. Member 1 sends node 0 `MAX_CLAIMS` (4) claims of one window, each
    // above the one before: 001 present, 011 present, 011 present with member 2 void, then member 0 present with members
    // 1 and 2 void. They are
    // one chain, so none contradicts another and nothing is published. The fifth names members 1
    // and 2 present and member 0 absent (110): it is neither above nor below 001 or 011, so with
    // either it proves that member 1 gave two checkpoints that cannot both be true. The set is
    // full, yet the accusation is made, once, and the node still holds at most `MAX_CLAIMS`
    // claims, among them the two that prove it. A sixth contradicting claim publishes nothing more.
    let first = SCENARIO.first_window();
    let wait = ABSENT_NS / (TICK_MS * 1_000_000);
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    for _ in 0..wait {
        tick(&mut m, &mut disk);
    }
    let mut body = m.own_checkpoint(LaneKind::Compare, first).unwrap().clone();
    body.origin = "n1".into();
    let mut accused = 0;
    for (present, void) in [(0b001, 0), (0b011, 0), (0b011, 0b100), (0b001, 0b110)] {
        let actions = deliver(
            &mut m,
            &mut disk,
            1,
            claim_of_member_1(&body, present, void),
        );
        accused += equivocations(&actions);
    }
    assert_eq!((accused, m.held().2), (0, MAX_CLAIMS));
    let actions = deliver(&mut m, &mut disk, 1, claim_of_member_1(&body, 0b110, 0));
    assert_eq!(equivocations(&actions), 1);
    assert!(m.held().2 <= MAX_CLAIMS);
    let again = deliver(&mut m, &mut disk, 1, claim_of_member_1(&body, 0b101, 0));
    assert_eq!(equivocations(&again), 0);
    assert!(m.held().2 <= MAX_CLAIMS);
}

// REQ: OA-NOD-025
#[test]
fn once_the_proof_is_held_a_stream_of_contradicting_claims_changes_nothing() {
    // Derivation: as above, member 1 sends the chain 001, 011, 011 with member 2 void, and 001
    // with members 1 and 2 void, which fills the set; a fifth, 110 present, contradicts and is
    // taken in place of the last of the chain, so the set holds the pair that proves it (001 and
    // 110, neither inside the other) and the accusation is made. After that every claim of the
    // member that contradicts one held (the evicted one back from a peer, 101, 110 with the
    // same cover and another body) is dropped and counted, and the set of claims is the same
    // after each: before, each one swapped a claim for another and the member's evidence was
    // whatever came last.
    let first = SCENARIO.first_window();
    let wait = ABSENT_NS / (TICK_MS * 1_000_000);
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    for _ in 0..wait {
        tick(&mut m, &mut disk);
    }
    let mut body = m.own_checkpoint(LaneKind::Compare, first).unwrap().clone();
    body.origin = "n1".into();
    let chain = [(0b001, 0), (0b011, 0), (0b011, 0b100), (0b001, 0b110)];
    for (present, void) in chain {
        deliver(
            &mut m,
            &mut disk,
            1,
            claim_of_member_1(&body, present, void),
        );
    }
    let actions = deliver(&mut m, &mut disk, 1, claim_of_member_1(&body, 0b110, 0));
    assert_eq!(equivocations(&actions), 1);
    let held = m.held_claims(1, LaneKind::Compare, first);
    assert_eq!(held.len(), MAX_CLAIMS);
    let mut other = body.clone();
    other.state = [9; 32];
    let stream = [
        claim_of_member_1(&body, 0b001, 0b110),
        claim_of_member_1(&body, 0b101, 0),
        claim_of_member_1(&other, 0b110, 0),
        claim_of_member_1(&body, 0b001, 0b110),
        claim_of_member_1(&other, 0b001, 0),
    ];
    for message in stream {
        deliver(&mut m, &mut disk, 1, message);
        assert_eq!(m.held_claims(1, LaneKind::Compare, first), held);
    }
}

/// A summary of `count` leaves of one window that member `who` signed, as a message.
fn summary_of_size(who: usize, window: u64, count: u64, salt: u64) -> Message<ToyItem> {
    let leaves = (0..count)
        .map(|k| {
            SCENARIO
                .fabricated(window, 16 + k + salt * 10_000, false)
                .unwrap()
                .leaf
        })
        .collect();
    signed_summary(who, summary_of(window, leaves))
}

fn budget_notices(actions: &[Act]) -> usize {
    actions
        .iter()
        .filter(|a| matches!(a, Action::Publish(Notice::Budget { member: 1 })))
        .count()
}

/// The memory of the nodes of the tests of the buckets: six windows, so a bucket holds 11.
const SMALL_KEEP: u64 = 6;

/// A node of `SMALL_KEEP` windows, given a backlog of feed (it holds the cutoffs of 24 windows at
/// once, as a node does that comes back from a pause) that it adopts six windows of every ten
/// ticks, faster than the one in five the buckets fill by, and what a member would send it. Each
/// call of `step` is one tick: it sends `member`'s summary of every window the node takes one
/// of (from the oldest it keeps to four ahead of the one it is on) that has not been sent, of
/// `leaves` reports, and returns what the node answered. `until` says when to stop.
fn backlog_node() -> (M, Disk) {
    backlog_node_with(Bugs::none())
}

fn backlog_node_with(bugs: Bugs) -> (M, Disk) {
    let mut m = machine_of(0, SMALL_KEEP, bugs);
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..120 {
        let actions = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, actions);
    }
    (m, disk)
}

/// Sends `member`'s summaries of `leaves` reports for the windows the node takes one of now and
/// has not been sent yet (`sent` is the next window to send), and returns the notices that the
/// member ran out of budget.
fn send_in_memory(m: &mut M, disk: &mut Disk, member: usize, leaves: u64, sent: &mut u64) -> usize {
    let first = SCENARIO.first_window();
    let top = m.next_window() + SUMMARY_AHEAD_WINDOWS;
    let mut said = 0;
    while first + *sent <= top {
        let actions = deliver(
            m,
            disk,
            member,
            summary_of_size(member, first + *sent, leaves, 0),
        );
        said += budget_notices(&actions);
        *sent += 1;
    }
    said
}

// REQ: OA-NOD-028
#[test]
fn the_bucket_of_a_member_holds_every_window_a_node_takes_a_summary_of_at_once_and_runs_out_only_when_windows_open_faster_than_the_feed(
) {
    // Derivation: a node that keeps 6 windows takes a summary of a member for the windows from the
    // oldest it keeps to 4 ahead of the one it is on: 6 + 4 + 1 = 11 windows. The most reports a
    // toy window holds is `MAX_ITEMS` (64): a summary of that many is 64 * 32 + 80 = 2,128 bytes
    // by the engine's figure (2,118 as the log holds it), the bucket of the member holds 11 of
    // them, 23,408 bytes, and fills by one such summary (the ceiling of 2,128 over the 5 ticks of
    // a window, 426 bytes) each tick. The lane at the memory of 64 windows holds 69 of its
    // summaries of 1,048,656 bytes (the cap of 32,768 reports), 72,357,264 bytes, and fills 209,732
    // a tick. Member 1 sends a summary of 64 reports for each of those windows as the node
    // comes to them, in the order of the windows or all at once: the node is on its first
    // window, so 5 windows are in bounds and taken, and every one is kept, with no notice, none
    // throttled, whatever order they come in. The node then adopts 6 windows every 10 ticks, for
    // it has a backlog of feed (the pace of a node coming back from a pause, not of its feed's):
    // at the tenth tick it is on window 6 and takes summaries up to window 10, at the twentieth
    // on window 12 and up to 16, so 17 summaries have
    // been sent against the 11 the bucket held and the 4 it filled in 20 ticks (20 * 426 is
    // 4 * 2,128 and a bit): 15 are kept and 2 are not, the node says so once
    // (`Notice::Budget`) and counts the 2 as throttled. Sent again after the refill, every one
    // of the windows still in memory is kept: the member that signs only what is valid is
    // delayed, never refused. A summary of 65 reports, one above the cap,
    // is refused as out of bounds whatever the bucket holds: it is not throttled and not said.
    let first = SCENARIO.first_window();
    let (burst, refill) = summary_budget(<ToyEngine as Engine>::MAX_ITEMS, SMALL_KEEP);
    assert_eq!((burst, refill), (23_408, 426));
    let (lane_burst, lane_refill) = summary_budget(oa_node_check::MAX_EVENTS_PER_WINDOW, 64);
    assert_eq!(
        summary_bytes_of(oa_node_check::MAX_EVENTS_PER_WINDOW),
        1_048_656
    );
    assert_eq!((lane_burst, lane_refill), (72_357_264, 209_732));
    // All at once, the last first: five windows are taken, every one is kept.
    let (mut m, mut disk) = backlog_node();
    for k in (0..5u64).rev() {
        let actions = deliver(&mut m, &mut disk, 1, summary_of_size(1, first + k, 64, 0));
        assert_eq!(budget_notices(&actions), 0);
    }
    assert!((0..5).all(|k| m.holds_summary(1, first + k)));
    assert_eq!(m.throttled_summaries(), 0);
    // Windows open faster than the bucket fills.
    let (mut m, mut disk) = backlog_node();
    let (mut sent, mut said, mut ticks) = (0u64, 0usize, 0u64);
    said += send_in_memory(&mut m, &mut disk, 1, 64, &mut sent);
    while m.throttled_summaries() == 0 {
        tick(&mut m, &mut disk);
        ticks += 1;
        said += send_in_memory(&mut m, &mut disk, 1, 64, &mut sent);
        assert!(ticks < 60, "the bucket does not run out");
    }
    assert_eq!(said, 1, "one notice for the episode");
    assert_eq!((sent, ticks, m.throttled_summaries()), (17, 20, 2));
    let kept = (0..sent).filter(|k| m.holds_summary(1, first + k)).count();
    assert_eq!(kept, 15);
    assert!(m.held_bytes(1) <= burst + ticks as usize * refill);
    let big = summary_of_size(1, first + sent, 65, 1);
    let before = m.throttled_summaries();
    deliver(&mut m, &mut disk, 1, big);
    assert_eq!(
        m.throttled_summaries(),
        before,
        "refused by size, not by the bucket"
    );
    // Sent again after the refill, every one of the windows still held in memory is kept.
    for _ in 0..30 {
        tick(&mut m, &mut disk);
    }
    for k in 0..sent {
        deliver(&mut m, &mut disk, 1, summary_of_size(1, first + k, 64, 0));
    }
    let horizon = m.next_window().saturating_sub(SMALL_KEEP).max(first);
    assert!((horizon..=m.next_window() + 4)
        .take_while(|w| *w < first + sent)
        .all(|w| m.holds_summary(1, w)));
}

/// Sends `member`'s summaries until the node refuses one for want of budget, and returns the
/// last window sent.
fn run_out_of_budget(m: &mut M, disk: &mut Disk, member: usize) -> u64 {
    let (mut sent, mut ticks) = (0u64, 0u64);
    send_in_memory(m, disk, member, 64, &mut sent);
    while m.throttled_summaries() == 0 {
        tick(m, disk);
        ticks += 1;
        send_in_memory(m, disk, member, 64, &mut sent);
        assert!(ticks < 60, "the bucket does not run out");
    }
    SCENARIO.first_window() + sent - 1
}

// REQ: OA-NOD-021
// REQ: OA-NOD-028
#[test]
fn a_member_that_ran_out_of_its_budget_is_taken_again_once_the_bucket_fills() {
    // Derivation: member 1 runs out of its budget at node 0 and gives the summary that was refused again each
    // tick, as peers do. The bucket fills by a fifth of a full summary a tick, so it is kept at the fifth
    // tick at the latest, while its window is in memory. With the planted bug `budget-stays-empty` the bucket
    // does not fill while the member is refused: it is refused at each of ten ticks, twice as long.
    for (bugs, taken) in [
        (Bugs::none(), true),
        (Bugs::none().with(Bug::BudgetStaysEmpty), false),
    ] {
        let (mut m, mut disk) = backlog_node_with(bugs);
        let refused = run_out_of_budget(&mut m, &mut disk, 1);
        assert!(!m.holds_summary(1, refused));
        let mut at = None;
        for t in 1..=10 {
            tick(&mut m, &mut disk);
            deliver(&mut m, &mut disk, 1, summary_of_size(1, refused, 64, 0));
            if at.is_none() && m.holds_summary(1, refused) {
                at = Some(t);
            }
        }
        assert!(refused >= m.next_window() - SMALL_KEEP);
        assert_eq!(at.is_some_and(|t| t <= 5), taken, "kept at tick {at:?}");
        assert_eq!(at.is_some(), taken);
    }
}

// REQ: OA-NOD-028
#[test]
fn a_proof_against_a_member_has_a_bucket_of_its_own_so_a_flood_of_summaries_cannot_stop_it() {
    // Derivation: member 1 sends node 0 summaries of 64 reports as windows open faster than the
    // bucket fills, until one is not kept. A second, different summary of the last window kept
    // then still voids it for that window: the proof is charged to the member's bucket for proofs,
    // which the summaries did not touch (the bucket for proofs is full, the one for summaries
    // is not). A proof is two headers and a few bytes, so it fits.
    let (mut m, mut disk) = backlog_node();
    let last = run_out_of_budget(&mut m, &mut disk, 1);
    let held = (last - 6..=last)
        .rev()
        .find(|w| m.holds_summary(1, *w))
        .unwrap();
    assert_eq!(m.budget_left(1).1, summary_budget(64, SMALL_KEEP).0);
    assert!(!m.is_void(1, held));
    let actions = deliver(&mut m, &mut disk, 1, summary_of_size(1, held, 63, 0));
    assert_eq!(voided(&actions), vec![(1, held)]);
    assert!(m.is_void(1, held));
}

/// A header of `count` leaves of one window with the tag of member `who` over it.
fn header_signed_by(who: usize, window: u64, count: u64, salt: u64) -> SignedHeader {
    let Message::Summary { summary, .. } = summary_of_size(who, window, count, salt) else {
        panic!("a summary");
    };
    let header = header_of(&summary);
    let tag = authority().sign(who, &header_bytes(&header));
    SignedHeader { header, tag }
}

fn void_message(a: SignedHeader, b: SignedHeader, window: u64) -> Message<ToyItem> {
    Message::Void {
        member: 1,
        window,
        proof: Proof::Two { a, b },
    }
}

// REQ: OA-NOD-026
#[test]
fn a_proof_of_two_summaries_holds_two_headers_and_is_refused_unless_both_are_the_members() {
    // Derivation: a member signs, for a summary, its window, the number of its leaves and the
    // hash of them (`InputHasher`, SHA-256 over a domain string and the sorted 32-byte leaf
    // hashes: not a sum or an XOR, so a different list gives a different hash unless SHA-256
    // collides). Two headers of one window that differ are a proof that it signed two summaries,
    // and the proof is 2 headers of about 60 bytes and a few words, whatever the summaries'
    // sizes. Three proofs are refused, each leaving the member not void: one whose second header
    // carries the tag of member 2, not member 1's (the member did not sign it); one that holds
    // the same header twice (one summary, not two); one whose headers are of another window
    // than the message says. The proof of two headers of member 1's own is taken.
    let first = SCENARIO.first_window();
    let a = header_signed_by(1, first, 64, 0);
    let b = header_signed_by(1, first, 63, 0);
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    let other_hands = SignedHeader {
        tag: authority().sign(2, &header_bytes(&b.header)),
        ..b
    };
    deliver(&mut m, &mut disk, 2, void_message(a, other_hands, first));
    assert!(!m.is_void(1, first), "a header the member did not sign");
    deliver(&mut m, &mut disk, 2, void_message(a, a, first));
    assert!(!m.is_void(1, first), "the same header twice");
    deliver(&mut m, &mut disk, 2, void_message(a, b, first + 1));
    assert!(!m.is_void(1, first + 1), "headers of another window");
    let actions = deliver(&mut m, &mut disk, 2, void_message(a, b, first));
    assert_eq!(voided(&actions), vec![(1, first)]);
    assert!(m.is_void(1, first));
}

// REQ: OA-NOD-028
#[test]
fn a_small_proof_is_kept_when_the_summary_bucket_of_the_member_is_empty() {
    // Derivation: member 1 sends node 0 summaries of 64 reports until one is not kept, and the
    // window of that one is then sent again with fewer leaves, as many as the bucket takes: the
    // bucket for summaries is left with less than the 32 bytes of one leaf, far under the
    // 144 bytes of the proof that it signed two summaries of a window (two headers). The proof is
    // charged to the bucket for proofs that the summaries did not touch, so it is kept and the
    // member is void for the window. (Charged to the bucket for summaries, it would not fit.)
    let (mut m, mut disk) = backlog_node();
    let last = run_out_of_budget(&mut m, &mut disk, 1);
    let left = m.budget_left(1).0;
    let leaves = (1..=64u64)
        .rev()
        .find(|k| {
            deliver(&mut m, &mut disk, 1, summary_of_size(1, last, *k, 5));
            m.holds_summary(1, last)
        })
        .unwrap();
    assert!(
        leaves * 32 <= left as u64,
        "{leaves} leaves in {left} bytes"
    );
    assert!(
        m.budget_left(1).0 < 144,
        "{} bytes left",
        m.budget_left(1).0
    );
    let a = header_signed_by(1, last - 2, 64, 0);
    let b = header_signed_by(1, last - 2, 63, 1);
    let actions = deliver(&mut m, &mut disk, 2, void_message(a, b, last - 2));
    assert_eq!(voided(&actions), vec![(1, last - 2)]);
    assert!(m.is_void(1, last - 2));
}

/// A claim of member 1 for the node's latest window whose cover says member 2 is void for the
/// first window, which nothing can show.
fn inflated_claim(m: &M) -> Message<ToyItem> {
    let window = m.next_window() - 1;
    let mut body = m.own_checkpoint(LaneKind::Compare, window).unwrap().clone();
    body.origin = "n1".into();
    let mut cover = m.cover().clone();
    let cell = cover.get(0).unwrap();
    cover.set(
        0,
        Cell {
            present: cell.present & !0b100,
            void: cell.void | 0b100,
        },
    );
    let tag = authority().sign(1, &claim_bytes(LaneKind::Compare, &body, &cover));
    Message::Checkpoint {
        lane: LaneKind::Compare,
        body,
        cover,
        tag,
        reply: false,
    }
}

// REQ: OA-NOD-025
#[test]
fn a_member_whose_claim_makes_a_node_read_its_log_for_nothing_waits_twice_as_long_each_time() {
    // Derivation: node 0 of three, with two windows of memory, has adopted forty windows alone.
    // Member 1 signs a claim whose cover says member 2 is void for the first window: nobody has
    // a proof, so the claim wants a window older than memory for ever. The node reads its log
    // when it first sees it (the first read is never held against anyone); the read is asked
    // for by member 1 alone (bit 1 of `asked_by`). The session lasts `DEEP_TICKS` (60), after
    // it the node waits `DEEP_COOLDOWN` (20), and member 1, whose read brought nothing, 80 ticks
    // from the end of the session: the second read comes 80 ticks after the session ended, the
    // third 160 after the second session, the fourth 320 after the third. Member 2 sends the
    // same claim in the middle of the member 1's wait: it is not held back, for it has caused
    // nothing yet.
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..40 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
    }
    for _ in 0..50 {
        tick(&mut m, &mut disk);
    }
    let claim = inflated_claim(&m);
    let reads = |actions: &[Act]| usize::from(reads_log(actions));
    let asked_by = |actions: &[Act]| {
        actions.iter().find_map(|a| match a {
            Action::Publish(Notice::Deep { asked_by, .. }) => Some(*asked_by),
            _ => None,
        })
    };
    let mut at = Vec::new();
    m.handle(Event::Message {
        from: 1,
        message: claim.clone(),
    });
    let mut ended = 0u64;
    for t in 0..800u64 {
        let actions = tick(&mut m, &mut disk);
        if reads(&actions) == 1 {
            at.push(t);
            let read = serve(&mut m, &disk, &actions);
            assert_eq!(
                asked_by(&read),
                Some(0b10),
                "read {} for member 1",
                at.len()
            );
            ended = t + 60;
        }
        // The claim of member 1 is the same, however often it says it.
        if t % 10 == 0 {
            m.handle(Event::Message {
                from: 1,
                message: claim.clone(),
            });
        }
    }
    let gaps: Vec<u64> = at.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(at.len() >= 4, "reads at {at:?}");
    // Reads start the session; the next comes `60 + wait` ticks after: 60 + 80, 60 + 160, 60 + 320.
    assert_eq!(
        gaps.get(..3),
        Some(&[140u64, 220, 380][..]),
        "{at:?} ended {ended}"
    );
}

/// Runs the node `ticks` ticks, answering each read of its log at once with the log, and with
/// member 1 saying `claim` every ten ticks when given. Returns the ticks at which it asked to
/// read.
fn read_log_ticks(
    m: &mut M,
    disk: &mut Disk,
    ticks: u64,
    claim: Option<&Message<ToyItem>>,
) -> Vec<u64> {
    let mut at = Vec::new();
    for t in 0..ticks {
        if let Some(claim) = claim.filter(|_| t % 10 == 0) {
            m.handle(Event::Message {
                from: 1,
                message: claim.clone(),
            });
        }
        let actions = tick(m, disk);
        if actions.iter().any(|a| matches!(a, Action::ReadLog { .. })) {
            at.push(t);
            serve(m, disk, &actions);
        }
    }
    at
}

// REQ: OA-NOD-025
#[test]
fn a_member_down_for_a_stretch_seven_times_hours_apart_is_waited_for_at_the_first_speed_each_time()
{
    // Derivation: member 1 asks for a window older than the node's memory (the claim of the test
    // above) for 300 ticks, and then no more: the 40 cutoffs fed after it (8 windows, the node
    // keeps 2) make the claim older than memory and it is dropped. Each such stretch costs the
    // node a read at once and a second after `60 + 80 = 140` ticks (the session and the wait
    // the first read for nothing costs). The wait of a member is forgotten once
    // `DEEP_FORGET_TICKS` (18,000) ticks have passed since it ended, so seven stretches 19,000
    // ticks apart each have that gap; if it were kept for the life of the node the wait would
    // double with each (220 ticks in the second, 380 in the third) and, once the stretches had
    // brought it to the cap, a second read that is needed would come an hour late.
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    let mut cutoff = 0;
    let mut gaps = Vec::new();
    for _ in 0..7 {
        for c in cutoff..cutoff + 40 {
            let x = feed(&mut m, c);
            settle(&mut m, &mut disk, x);
        }
        cutoff += 40;
        for _ in 0..50 {
            tick(&mut m, &mut disk);
        }
        let claim = inflated_claim(&m);
        let at = read_log_ticks(&mut m, &mut disk, 300, Some(&claim));
        assert!(at.len() >= 2, "reads at {at:?}");
        gaps.push(at[1] - at[0]);
        assert_eq!(at[0], 0, "the first read is at once");
        for c in cutoff..cutoff + 40 {
            let x = feed(&mut m, c);
            settle(&mut m, &mut disk, x);
        }
        cutoff += 40;
        let quiet = read_log_ticks(&mut m, &mut disk, 19_000, None);
        assert!(quiet.is_empty(), "no claim, no read: {quiet:?}");
    }
    assert_eq!(gaps, vec![140; 7]);
}

// REQ: OA-NOD-025
#[test]
fn a_member_that_asks_whenever_it_is_allowed_gets_29_reads_of_a_node_in_a_day() {
    // Derivation: member 1 says its claim every ten ticks for a day, 86,400 ticks. A read starts
    // a session of 60 ticks and the next read comes `wait` after it: 80, 160, 320, 640, 1,280,
    // 2,560, then 3,600 for ever. The reads are at 0, 140, 360, 740, 1,440, 2,780, 5,400 (gaps
    // 60 + wait: 140, 220, 380, 700, 1,340, 2,620), and then 3,660 apart: 22 more by tick 86,400
    // (5,400 + 22 * 3,660 = 85,920), 29 in all. A node that read every 80 ticks would read 1,080
    // times.
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..40 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
    }
    for _ in 0..50 {
        tick(&mut m, &mut disk);
    }
    let claim = inflated_claim(&m);
    let at = read_log_ticks(&mut m, &mut disk, 86_400, Some(&claim));
    assert_eq!(
        at.get(..7),
        Some(&[0u64, 140, 360, 740, 1_440, 2_780, 5_400][..])
    );
    assert_eq!(at.len(), 29, "{at:?}");
}

// REQ: OA-NOD-025
#[test]
fn a_member_that_has_caused_a_read_for_nothing_does_not_hold_back_a_read_another_member_causes() {
    // Derivation: as above, member 1 has been waited out once; member 2 then sends the same
    // kind of claim (a void of member 1 for the first window, which nobody can show). The wait
    // is member 1's alone, so the read member 2 asks for happens at once (the first read it
    // causes), with bit 2 of `asked_by` and not bit 1.
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..40 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
    }
    for _ in 0..50 {
        tick(&mut m, &mut disk);
    }
    m.handle(Event::Message {
        from: 1,
        message: inflated_claim(&m),
    });
    let mut first_read = None;
    for t in 0..100u64 {
        let actions = tick(&mut m, &mut disk);
        if reads_log(&actions) {
            serve(&mut m, &disk, &actions);
            first_read.get_or_insert(t);
        }
    }
    assert!(first_read.is_some());
    // Member 1's wait runs until tick 60 + 80 after its read; member 2's claim comes inside it.
    let mut claim = inflated_claim(&m);
    if let Message::Checkpoint {
        body, cover, tag, ..
    } = &mut claim
    {
        body.origin = "n2".into();
        *tag = authority().sign(2, &claim_bytes(LaneKind::Compare, body, cover));
    }
    m.handle(Event::Message {
        from: 2,
        message: claim,
    });
    let mut asked = None;
    for _ in 0..30 {
        let actions = tick(&mut m, &mut disk);
        if reads_log(&actions) {
            let read = serve(&mut m, &disk, &actions);
            asked = read.iter().find_map(|a| match a {
                Action::Publish(Notice::Deep { asked_by, .. }) => Some(*asked_by),
                _ => None,
            });
            break;
        }
    }
    assert_eq!(asked, Some(0b100));
}

/// Node 0 of three with two windows of memory, which has adopted forty cutoffs of windows alone.
fn alone_with_two_windows() -> (M, Disk) {
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..40 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
    }
    for _ in 0..50 {
        tick(&mut m, &mut disk);
    }
    (m, disk)
}

/// The waits the node told `to` of in `actions`.
fn log_waits(actions: &[Act], to: usize) -> Vec<u64> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                to: t,
                message: Message::LogWait { ticks },
            } if *t == to => Some(*ticks),
            _ => None,
        })
        .collect()
}

// REQ: OA-NOD-023
#[test]
fn a_node_told_that_a_peer_does_not_read_its_log_reads_its_own_for_that_peer_only_after_that() {
    // Derivation: the claim of member 1 makes the node read its log at the first tick (index 0).
    // Told by member 1 that it reads for this node in 30 ticks, the node reads at the 30th tick
    // after (index 29), also when it was told a shorter wait before. A shorter wait told later does
    // not bring the read forward. A
    // wait of any length told is taken as `DEEP_BACKOFF_MAX` (3,600 ticks) at most, so the read
    // is at index 3,599. What member 1 says holds back no read for member 2: that is at index 0.
    let first_read = |waits: &[u64], ticks: u64| {
        let (mut m, mut disk) = alone_with_two_windows();
        for wait in waits {
            m.handle(Event::Message {
                from: 1,
                message: Message::LogWait { ticks: *wait },
            });
        }
        let claim = inflated_claim(&m);
        let at = read_log_ticks(&mut m, &mut disk, ticks, Some(&claim));
        at.first().copied()
    };
    assert_eq!(first_read(&[], 10), Some(0));
    assert_eq!(first_read(&[30], 60), Some(29));
    assert_eq!(first_read(&[5, 30], 60), Some(29));
    assert_eq!(first_read(&[30, 5], 60), Some(29));
    assert_eq!(first_read(&[u64::MAX], 3_700), Some(3_599));

    let (mut m, mut disk) = alone_with_two_windows();
    m.handle(Event::Message {
        from: 1,
        message: Message::LogWait { ticks: 30 },
    });
    let mut claim = inflated_claim(&m);
    if let Message::Checkpoint {
        body, cover, tag, ..
    } = &mut claim
    {
        body.origin = "n2".into();
        *tag = authority().sign(2, &claim_bytes(LaneKind::Compare, body, cover));
    }
    m.handle(Event::Message {
        from: 2,
        message: claim,
    });
    assert!(reads_log(&tick(&mut m, &mut disk)), "member 2 is not held");
}

// REQ: OA-NOD-023
#[test]
fn a_member_whose_read_brought_nothing_is_told_the_wait_and_told_again_when_it_asks() {
    // Derivation: the read for member 1 is at index 0 and brings nothing. Its session ends 60
    // ticks later, and the wait of 80 ticks begins: member 1 is told 80. Member 1 then asks for the
    // headers of the first window, older than memory. The node looks at what is asked of its log
    // when `DEEP_COOLDOWN` (20 ticks) is over, and tells it the 60 ticks left. Member 2 asked
    // nothing and is told nothing.
    let (mut m, mut disk) = alone_with_two_windows();
    m.handle(Event::Message {
        from: 1,
        message: inflated_claim(&m),
    });
    let mut told = Vec::new();
    let mut read_at = None;
    for t in 0..100u64 {
        let actions = tick(&mut m, &mut disk);
        if reads_log(&actions) {
            read_at.get_or_insert(t);
            serve(&mut m, &disk, &actions);
        }
        assert_eq!(log_waits(&actions, 2), Vec::<u64>::new());
        for ticks in log_waits(&actions, 1) {
            told.push((t - read_at.unwrap(), ticks));
            if told.len() == 1 {
                m.handle(Event::Message {
                    from: 1,
                    message: Message::HeadsAsk {
                        windows: vec![SCENARIO.first_window()],
                    },
                });
            }
        }
    }
    assert_eq!(told, vec![(60, 80), (80, 60)]);
}

/// A claim of member 1 for the node's newest window whose cover holds member 1 in every window.
fn claim_of_all_its_own(m: &M) -> Message<ToyItem> {
    let window = m.next_window() - 1;
    let mut body = m.own_checkpoint(LaneKind::Compare, window).unwrap().clone();
    body.origin = "n1".into();
    let mut cover = m.cover().clone();
    for at in 0..=window - SCENARIO.first_window() {
        let cell = cover.get(at).unwrap();
        cover.set(
            at,
            Cell {
                present: cell.present | 0b10,
                void: cell.void & !0b10,
            },
        );
    }
    let tag = authority().sign(1, &claim_bytes(LaneKind::Compare, &body, &cover));
    Message::Checkpoint {
        lane: LaneKind::Compare,
        body,
        cover,
        tag,
        reply: false,
    }
}

// REQ: OA-NOD-023, OA-NOD-025
#[test]
fn a_liar_that_gives_one_summary_it_kept_back_a_read_gets_29_reads_of_a_node_in_a_day() {
    // Derivation: node 0 of three keeps two windows and has adopted more than 45 alone. Member 1
    // claims a summary of its own in each, which it never gave, and in each read gives the empty
    // one of the oldest window still wanted: a window gains a member and nothing is replayed. The
    // first such read costs it no wait, but the level of its wait is then 80 ticks and
    // each read after it doubles that. The second read comes when the node may read again (60 of the
    // session and 20), the third 60 + 160 after it, and so on: at 0, 80, 300, 680, 1,380, 2,720,
    // 5,340 and then 3,660 apart, 22 more by 86,400 (5,340 + 22 * 3,660 = 85,860), 29 in all. A node
    // that forgave a member for such a read would read every 80 ticks, as long as it had windows
    // to give.
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..260 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
    }
    for _ in 0..50 {
        tick(&mut m, &mut disk);
    }
    let first = SCENARIO.first_window();
    let adopted = m.next_window() - first;
    assert!(adopted > 45, "{adopted} windows");
    let claim = claim_of_all_its_own(&m);
    let mut given = first;
    let mut at = Vec::new();
    for t in 0..86_400u64 {
        if t % 10 == 0 {
            deliver(&mut m, &mut disk, 1, claim.clone());
        }
        let actions = tick_read(&mut m, &mut disk);
        if sessions(&actions) > 0 {
            at.push(t);
            let summary = signed_summary(1, summary_of(given, Vec::new()));
            deliver(&mut m, &mut disk, 1, summary);
            given += 1;
        }
    }
    let held = |w: u64| m.cover().get(w - first).unwrap().present & 0b10 != 0;
    assert!((first..given).all(held), "every summary given is taken in");
    assert_eq!(
        at.get(..7),
        Some(&[0u64, 80, 300, 680, 1_380, 2_720, 5_340][..])
    );
    assert_eq!(at.len(), 29, "{at:?}");
}

// REQ: OA-NOD-023, OA-NOD-025
#[test]
fn a_read_that_brought_a_member_only_forgives_nobody_when_a_window_in_memory_changes_with_it() {
    // Derivation: node 0 of three keeps 20 windows and has adopted 45. Member 1 gave a summary with one
    // report for each of the last 19, which are in memory, and claims one of its own in all the others. In each
    // read it gives, in one tick, the proof that it is void in one window in memory, the empty summary
    // of the oldest window still wanted, and the proof for the next window in memory: the node
    // goes back for a member of an old window and replays for a report of a new one, which it
    // needed no read for. The reads come as for the summary alone (the test above), at 0, 80, 300,
    // 680 and 1,380. Forgiven for the replay the member would have one every 80 ticks.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_keeping(45, 20);
    let recent = m.next_window() - 19;
    for window in recent..m.next_window() {
        give_a_report(&mut m, &mut disk, 1, window);
    }
    let in_record = |m: &M, w: u64| m.cover().get(w - first).unwrap_or_default();
    let all_in = |m: &M| (recent..recent + 19).all(|w| in_record(m, w).present & 0b10 != 0);
    for _ in 0..100 {
        tick_read(&mut m, &mut disk);
    }
    assert!(all_in(&m), "{:?}", m.cover());
    let claim = claim_of_all_its_own(&m);
    let (mut at, mut replayed) = (Vec::new(), 0);
    for t in 0..1_500u64 {
        if t % 10 == 0 {
            deliver(&mut m, &mut disk, 1, claim.clone());
        }
        let mut actions = tick_read(&mut m, &mut disk);
        if sessions(&actions) > 0 {
            let k = at.len() as u64;
            at.push(t);
            let summary = signed_summary(1, summary_of(first + k, Vec::new()));
            for message in [
                proof_against(1, recent + 2 * k),
                summary,
                proof_against(1, recent + 2 * k + 1),
            ] {
                actions.extend(deliver_read(&mut m, &mut disk, 1, message));
            }
        }
        replayed += revisions(&actions).iter().filter(|n| **n > 0).count();
    }
    assert_eq!(at, vec![0, 80, 300, 680, 1_380]);
    assert!(replayed >= at.len(), "{replayed} replays");
    for k in 0..at.len() as u64 {
        assert!(in_record(&m, first + k).present & 0b10 != 0);
        assert!(in_record(&m, recent + 2 * k + 1).void & 0b10 != 0);
    }
}

// REQ: OA-NOD-023, OA-NOD-025
#[test]
fn a_member_that_lets_its_wait_be_forgotten_gets_no_more_reads_in_a_day_than_one_that_goes_on() {
    // Derivation: member 1 asks for the headers of a window older than memory until it has had
    // `burst` reads for nothing, then keeps quiet until its wait is over and forgotten
    // (`DEEP_FORGET_TICKS`, 18,000 ticks), and begins again. With 7 reads a time the seventh comes at
    // 5,400, its session and wait end at 9,060, and the next 7 begin at 27,060: three times by
    // 81,180 and 6 reads more by 86,400, 27 in the day. One that never stops gets 29. With the
    // wait forgotten after an hour, 4 reads a time gave 71.
    let day = |burst: u32| {
        let (mut m, mut disk) = alone_with_two_windows();
        let ask = Message::HeadsAsk {
            windows: vec![SCENARIO.first_window()],
        };
        let (mut reads, mut had, mut quiet_to) = (0, 0u32, 0u64);
        for t in 0..86_400u64 {
            if t >= quiet_to && had < burst {
                deliver(&mut m, &mut disk, 1, ask.clone());
            }
            if sessions(&tick_read(&mut m, &mut disk)) > 0 {
                reads += 1;
                had += 1;
                if had == burst {
                    let wait = ((DEEP_TICKS + DEEP_COOLDOWN) << (burst - 1)).min(DEEP_BACKOFF_MAX);
                    quiet_to = t + DEEP_TICKS + wait + DEEP_FORGET_TICKS + 1;
                    had = 0;
                }
            }
        }
        reads
    };
    let reads: Vec<u32> = [4, 5, 6, 7, 8].into_iter().map(day).collect();
    eprintln!("reads in a day, 4 to 8 at a time: {reads:?}");
    assert!(reads.iter().all(|n| *n <= 29), "{reads:?}");
    assert!(reads[3] >= 25, "{reads:?}");
}

// REQ: OA-NOD-025
#[test]
fn a_member_that_keeps_back_summaries_with_reports_has_a_read_every_80_ticks_and_no_more() {
    // Derivation: what limit L7 leaves open, measured. Member 1 claims a summary of its own in each of
    // more than 45 windows and gives one in each read, of the oldest still wanted, with a report nobody else has. Each
    // changes the record of an old window, as what an honest member brings after a cut-off does, so
    // the member is forgiven and the next read comes 60 + 20 ticks after: 1,080 a day. A session reads
    // at most `SESSION_READS` (44) blocks, and the one replay each summary costs reads its own.
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..260 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
    }
    for _ in 0..50 {
        tick(&mut m, &mut disk);
    }
    let first = SCENARIO.first_window();
    let old = m.next_window() - 4 - first;
    let claim = claim_of_all_its_own(&m);
    let (mut at, mut blocks) = (Vec::new(), Vec::new());
    for t in 0..80 * 30u64 {
        if t % 10 == 0 {
            deliver(&mut m, &mut disk, 1, claim.clone());
        }
        let actions = tick_read(&mut m, &mut disk);
        if sessions(&actions) > 0 {
            blocks.push(0u64);
            give_a_report(&mut m, &mut disk, 1, first + at.len() as u64);
            at.push(t);
        }
        let of = |offset: u64| {
            (0..old).step_by(2).find(|w| {
                let ranges = m.log_ranges(first + w);
                ranges.iter().any(|(a, z)| (*a..*z).contains(&offset))
            })
        };
        let read: BTreeSet<Option<u64>> = actions
            .iter()
            .filter_map(|a| match a {
                Action::ReadLog { offset, .. } => Some(of(*offset)),
                _ => None,
            })
            .collect();
        if let Some(last) = blocks.last_mut() {
            *last += read.len() as u64;
        }
    }
    eprintln!("reads at {at:?}; blocks of each {blocks:?} of {}", old / 2);
    assert_eq!(at, (0..30).map(|k| 80 * k).collect::<Vec<u64>>());
    assert!(blocks.iter().all(|n| *n <= SESSION_READS + old / 2 + 2));
}

// REQ: OA-NOD-023
#[test]
fn a_wait_told_while_a_read_is_open_is_kept_when_the_read_brings_nothing() {
    // Derivation: the claim of member 1 has the node read its log at index 0. Nine ticks later member
    // 1 says it does not read for this node for 500 more. The session ends at index 60 with nothing
    // brought: the wait of 80 ticks ends at 140, before the 509 member 1 told. The node says the
    // 449 left, and reads again at 509. A node that kept only its own wait would say 80 and read
    // at 140, with the log of member 1 shut.
    let (mut m, mut disk) = alone_with_two_windows();
    let claim = inflated_claim(&m);
    let (mut reads, mut told) = (Vec::new(), Vec::new());
    for t in 0..520u64 {
        if t % 10 == 0 {
            deliver(&mut m, &mut disk, 1, claim.clone());
        }
        let actions = tick_read(&mut m, &mut disk);
        if sessions(&actions) > 0 {
            reads.push(t);
        }
        told.extend(log_waits(&actions, 1).into_iter().map(|ticks| (t, ticks)));
        if t == 9 {
            deliver(&mut m, &mut disk, 1, Message::LogWait { ticks: 500 });
        }
    }
    assert_eq!(reads, vec![0, 509]);
    assert_eq!(told.first(), Some(&(60, 449)));
}

// REQ: OA-NOD-029
#[test]
fn a_report_of_the_nodes_own_that_a_flipped_bit_spoiled_is_read_from_its_log_when_no_peer_has_it() {
    // Derivation: node 0 of three adopted 40 windows alone but for the empty summaries of member 2. A
    // report of member 1 for the second window begins a replay of 39 windows in the second lane, 20
    // ticks at 2 a tick. Then a bit flips in eight of the node's own reports of a window ahead of it.
    // Nobody else holds them, and no peer answers. The log has them: the node reads one block for them, once, and
    // ends the replay in its 20 ticks and one or two more. A node that asks its peers only stands at
    // that window for good, and takes no other summary in (seed 29307895).
    let (mut m, mut disk, _) = search_node(40);
    let second = SCENARIO.first_window() + 1;
    let has = |m: &M| m.cover().get(1).unwrap().present >> 1 & 1 == 1;
    give_a_report(&mut m, &mut disk, 1, second);
    tick_read(&mut m, &mut disk);
    assert!(!has(&m));
    assert!(m.corrupt_cache(150));
    let mut reads = 0;
    for _ in 0..25 {
        reads += usize::from(reads_log(&tick_read(&mut m, &mut disk)));
    }
    assert!(has(&m), "the replay did not end");
    assert_eq!(reads, 1);
}

// REQ: OA-NOD-029
#[test]
fn a_block_whose_reports_are_spoiled_again_is_not_read_again_for_twenty_ticks() {
    // Derivation: as above, and once the block was read, a bit flips in reports of a later window of
    // the same block, about ten windows ahead of the replay, which comes to it five ticks or so after. It
    // waits there: the block is read again `DEEP_COOLDOWN` ticks after the first read, not sooner, and
    // the replay ends. A node that read whenever it lacked something would read its log each tick
    // for as long as its memory is bad; one that never read again would stand there for good.
    let (mut m, mut disk, _) = search_node(40);
    let second = SCENARIO.first_window() + 1;
    give_a_report(&mut m, &mut disk, 1, second);
    tick_read(&mut m, &mut disk);
    assert!(m.corrupt_cache(150));
    let mut reads: Vec<u64> = Vec::new();
    for t in 0..50 {
        if reads_log(&tick_read(&mut m, &mut disk)) {
            reads.push(t);
            if reads.len() == 1 {
                assert!(m.corrupt_cache(270));
            }
        }
    }
    assert_eq!(reads.len(), 2, "{reads:?}");
    assert_eq!(reads[1] - reads[0], DEEP_COOLDOWN, "{reads:?}");
    let present = m.cover().get(1).unwrap().present;
    assert!(present >> 1 & 1 == 1, "the replay did not end");
}

// REQ: OA-NOD-028
#[test]
fn summaries_of_windows_older_than_memory_take_nothing_from_the_bucket_of_those_in_memory() {
    // Derivation: node 0 adopted more than 40 windows alone, with a memory of 6. A claim of
    // member 1 has it read its log, four blocks of 6 windows. Member 1
    // gives a summary of 64 reports for each old window the node holds then, until one is refused: the
    // bucket of old windows holds 11. Its summaries of the windows in memory and ahead, 11 more, are all
    // kept in the same tick. With one bucket for both the first of them is refused already, though
    // the member signed one summary a window (seed 28611365). Five ticks after, the bucket of old
    // windows has filled for one more, and takes one. When the node reads its log again, the bucket
    // is full, and the 12 given again take nothing from it: the log has them, so each window is charged
    // once.
    let mut m = machine_of(0, SMALL_KEEP, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..260 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
    }
    let first = SCENARIO.first_window();
    let claim = claim_of_all_its_own(&m);
    deliver(&mut m, &mut disk, 1, claim);
    tick_read(&mut m, &mut disk);
    let mut said = 0;
    for w in first..m.next_window() - SMALL_KEEP {
        let actions = deliver_read(&mut m, &mut disk, 1, summary_of_size(1, w, 64, 0));
        said += budget_notices(&actions);
    }
    let old = (first..m.next_window() - SMALL_KEEP)
        .filter(|w| m.holds_summary(1, *w))
        .count();
    assert_eq!((old, said), (11, 1));
    assert_eq!(
        m.budget_left(1).0,
        summary_budget(64, SMALL_KEEP).0,
        "the bucket of the windows in memory was touched"
    );
    let near = m.next_window() - SMALL_KEEP..=m.next_window() + 4;
    for w in near.clone() {
        deliver(&mut m, &mut disk, 1, summary_of_size(1, w, 64, 0));
    }
    assert!(near.clone().all(|w| m.holds_summary(1, w)));
    let olds = |m: &M| -> Vec<u64> {
        (first..first + 24)
            .filter(|w| m.holds_summary(1, *w))
            .collect()
    };
    for _ in 0..5 {
        tick_read(&mut m, &mut disk);
    }
    for w in first..first + 24 {
        deliver_read(&mut m, &mut disk, 1, summary_of_size(1, w, 64, 0));
    }
    let given = olds(&m);
    assert_eq!(given, (first..first + 12).collect::<Vec<u64>>());
    let mut again = false;
    for t in 0..400 {
        if t % 10 == 0 {
            let claim = claim_of_all_its_own(&m);
            deliver(&mut m, &mut disk, 1, claim);
        }
        again = sessions(&tick_read(&mut m, &mut disk)) > 0;
        if again {
            break;
        }
    }
    assert!(again, "no second read of the log");
    let full = summary_budget(64, SMALL_KEEP).0;
    assert_eq!(m.budget_left(1).2, full);
    for w in given {
        deliver_read(&mut m, &mut disk, 1, summary_of_size(1, w, 64, 0));
        assert!(m.holds_summary(1, w), "window {}", w - first);
    }
    assert_eq!(m.budget_left(1).2, full);
}

/// The members whose summary of `window` the actions give peer 1, whole or as a header.
fn given_to_1(actions: &[Act], window: u64) -> BTreeSet<usize> {
    let mut given = BTreeSet::new();
    for action in actions {
        let Action::Send { to: 1, message } = action else {
            continue;
        };
        match message {
            Message::Summary {
                member, summary, ..
            } if summary.window == window => {
                given.insert(*member);
            }
            Message::Heads { entries } => given.extend(
                entries
                    .iter()
                    .filter(|(_, h)| h.header.window == window)
                    .map(|(member, _)| *member),
            ),
            _ => {}
        }
    }
    given
}

// REQ: OA-NOD-017
#[test]
fn a_node_gives_its_own_summary_to_nobody_before_the_sync_that_makes_it_durable() {
    // Derivation: a crash takes what is not synced, and the node then freezes a summary of the
    // reports it still has. Two summaries of one window signed by one member are the proof that it
    // lies, so a first one that a peer holds would void an honest node for good. There are three ways
    // a summary leaves a node besides the sending that follows its sync: the ask of every tick for
    // what the others hold (the node's own is in it), the answer to such an ask, and the answer to
    // an ask for headers, which is for windows the node has adopted: with the summaries of both
    // peers here it adopts the window before the sync of its own is done. None gives it while the
    // sync is not done, and each does after.
    let first = SCENARIO.first_window();
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    let started = start(&mut m, true, &[], &[]);
    settle(&mut m, &mut disk, started);
    let mut frozen = None;
    for cutoff in 0..30 {
        let actions = feed(&mut m, cutoff);
        if m.holds_summary(0, first) {
            frozen = sync_token(&actions);
            assert!(given_to_1(&actions, first).is_empty());
            break;
        }
        settle(&mut m, &mut disk, actions);
    }
    let token = frozen.expect("the node froze its summary and asked for a sync");
    let ask_of = |from: usize| {
        let summary = summary_of(first, Vec::new());
        let tag = authority().sign(from, &summary_bytes(&summary));
        Event::Message {
            from,
            message: Message::Summary {
                member: from,
                summary,
                tag,
                reply: true,
            },
        }
    };
    let heads = || Event::Message {
        from: 1,
        message: Message::HeadsAsk {
            windows: vec![first],
        },
    };
    for event in [Event::Tick, ask_of(1), ask_of(2), Event::Tick, Event::Tick] {
        let actions = m.handle(event);
        assert!(!given_to_1(&actions, first).contains(&0), "{actions:?}");
    }
    assert!(m.next_window() > first, "adopted before the sync");
    let headers = given_to_1(&m.handle(heads()), first);
    assert_eq!(headers, BTreeSet::from([1, 2]));
    let done = m.handle(Event::DiskDone { token });
    assert!(given_to_1(&done, first).contains(&0), "sent when synced");
    for event in [heads(), ask_of(1)] {
        let actions = m.handle(event);
        assert!(given_to_1(&actions, first).contains(&0), "{actions:?}");
    }
}

/// The windows adopted again in each slice of a replay or a revision done at once.
fn replays(actions: &[Act]) -> Vec<u64> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Publish(Notice::Replay { windows, .. }) => Some(*windows),
            _ => None,
        })
        .collect()
}

fn revisions(actions: &[Act]) -> Vec<u64> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Publish(Notice::Revised { replayed, .. }) => Some(*replayed),
            _ => None,
        })
        .collect()
}

// REQ: OA-NOD-023
#[test]
fn after_a_revision_that_replayed_k_windows_the_next_waits_k_over_the_replay_rate_in_ticks() {
    // Derivation: node 0 of three adopted a run of windows alone. Member 1 then gives, for the
    // first window, a summary of one report only it has, and the report; the node goes back to
    // the first window and adopts them all again, k windows (k at least 8), in a second lane, 2 a
    // tick (`REPLAY_WINDOWS_PER_TICK` of the toy). When the ticks are over in which a replay may
    // begin again (`REPLAY_AGAIN_TICKS`, the test below), member 1 gives the same for the second
    // window, which the replay has passed: it does not go back to it, the window is late
    // again when the lanes are exchanged, and the second revision is a replay of its own, of as
    // many windows (the node adopted 11 windows, the first is at age 10 and the second at age 9,
    // past the newest 8, so only the first of the two keeps its snapshot, and a change to the
    // second goes back to the first). So the second revision ends k over 2 ticks after the first,
    // rounded up. Nothing the member gave is lost: the second revision has the second window's
    // report in it. With the planted bug that has a replay adopt all its windows in one tick the
    // second revision comes at once, which is how this test fails when the budget is taken away.
    let first = SCENARIO.first_window();
    for bug in [None, Some(Bug::NoReplayBudget)] {
        let bugs = bug.map_or(Bugs::none(), |b| Bugs::none().with(b));
        let mut m = machine_of(0, KEEP_WINDOWS, bugs);
        let mut disk = Disk::default();
        start(&mut m, true, &[], &[]);
        for cutoff in 0..60 {
            let x = feed(&mut m, cutoff);
            settle(&mut m, &mut disk, x);
        }
        for _ in 0..12 {
            tick(&mut m, &mut disk);
        }
        assert!(m.next_window() >= first + 8);
        let give = |m: &mut M, disk: &mut Disk, window: u64| {
            let item = SCENARIO.fabricated(window, 4, false).unwrap();
            let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
            let mut all = deliver(m, disk, 1, signed_summary(1, summary));
            all.extend(deliver(
                m,
                disk,
                1,
                Message::Report {
                    window,
                    items: vec![item],
                },
            ));
            all
        };
        let mut seen: Vec<(u64, u64)> = Vec::new();
        let mut now = 0u64;
        let note = |actions: &[Act], now: u64, seen: &mut Vec<(u64, u64)>| {
            seen.extend(revisions(actions).into_iter().map(|k| (now, k)));
        };
        let got = give(&mut m, &mut disk, first);
        note(&got, now, &mut seen);
        for step in 0..30 {
            now += 1;
            let got = tick(&mut m, &mut disk);
            note(&got, now, &mut seen);
            if step == REPLAY_AGAIN_TICKS {
                let got = give(&mut m, &mut disk, first + 1);
                note(&got, now, &mut seen);
            }
        }
        assert_eq!(seen.len(), 2, "{bug:?}: {seen:?}");
        let ((t1, k1), (t2, k2)) = (seen[0], seen[1]);
        assert!(k1 >= 8 && k2 == k1, "{seen:?}");
        if bug.is_none() {
            assert_eq!(t2 - t1, k1.div_ceil(2), "{seen:?}");
        } else {
            // It was given 3 ticks after the first, and comes at once.
            assert_eq!(t2 - t1, REPLAY_AGAIN_TICKS + 1, "{seen:?}");
        }
    }
}

// REQ: OA-NOD-023
#[test]
fn a_replay_that_has_just_begun_begins_again_for_an_older_window_and_one_revision_takes_both_in() {
    // Derivation: node 0 of three adopted 40 windows alone. Member 1 gives a summary and a report
    // for window 20: the node goes back to the snapshot at or before it and begins a replay, 2
    // windows a tick. A tick later, before that replay is over, the same comes for window 2, which
    // it does not reach. The replay is in its first `REPLAY_AGAIN_TICKS` ticks, so it begins
    // again from the snapshot at or before window 2: 40 windows at most, 20 ticks. 2 ticks for
    // what it dropped and one to begin make 23, after which the node has made one revision with
    // member 1 in both windows. One that went on to its end would take 10 ticks for window 20 and
    // 20 more for window 2, in two revisions (seeds 24007051 and 24008966, where the proofs of
    // one search came newest first). What was adopted for nothing is the windows of the
    // `REPLAY_AGAIN_TICKS` ticks at most.
    let first = SCENARIO.first_window();
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    let mut cutoff = 0;
    while m.next_window() < first + 40 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
        cutoff += 1;
    }
    for _ in 0..12 {
        tick(&mut m, &mut disk);
    }
    let windows = m.next_window() - first;
    let give = |m: &mut M, disk: &mut Disk, window: u64| {
        let item = SCENARIO.fabricated(window, 5, false).unwrap();
        let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
        let mut all = deliver(m, disk, 1, signed_summary(1, summary));
        let items = vec![item];
        all.extend(deliver(m, disk, 1, Message::Report { window, items }));
        all
    };
    let mut seen = give(&mut m, &mut disk, first + 20);
    seen.extend(tick(&mut m, &mut disk));
    assert!(!replays(&seen).is_empty(), "the replay has begun");
    seen.extend(give(&mut m, &mut disk, first + 2));
    for _ in 0..windows.div_ceil(2) + REPLAY_AGAIN_TICKS + 1 {
        seen.extend(tick(&mut m, &mut disk));
    }
    assert_eq!(revisions(&seen).len(), 1, "{:?}", revisions(&seen));
    for i in [2, 20] {
        let cell = m.cover().get(i).unwrap_or_default();
        assert_eq!(cell.present & 0b010, 0b010, "member 1 in window {i}");
    }
    let adopted: u64 = replays(&seen).iter().sum();
    assert!(
        adopted <= windows + 2 * (REPLAY_AGAIN_TICKS + 1),
        "{adopted} windows adopted again of {windows}"
    );
}

// REQ: OA-NOD-023, OA-NOD-035
#[test]
fn a_revision_from_any_window_of_sixty_four_gives_the_checkpoints_of_a_lane_that_replays_from_the_start(
) {
    // Derivation: node 0 of three adopts 64 windows alone (64 is the memory), so it holds the
    // snapshots the spacing keeps at ages 0 to 63: every window of the newest 8, every second of
    // ages 8 to 15, every fourth of 16 to 31 and every eighth of 32 to 63 (windows numbered from
    // the first, which is a multiple of 16). Member 1 then gives, for window `f` of the 64, a
    // summary of one report only it has, and the report. The node goes back to the newest
    // snapshot at or before `f`, `r(f)`, and adopts windows `r(f)` to 63 again, so it replays
    // 64 - r(f) windows, and the checkpoints it ends with are those of a lane that has never
    // been given anything else: a fresh lane adopting, from the first window, the reports each
    // window was fed, and for `f` the one more. That lane is written out here, not taken from
    // the machine. `r(f)` is written out from the ages above, and the test requires that for
    // most `f` it is older than `f` (the snapshot of `f` itself was dropped), so a machine that
    // went back to the wrong snapshot, or to none, or kept the snapshots of one window and
    // dropped those of another, fails on the replayed count or on a checkpoint.
    let first = SCENARIO.first_window();
    let age_step = |age: u64| -> u64 {
        match age {
            0..=7 => 1,
            8..=15 => 2,
            16..=31 => 4,
            _ => 8,
        }
    };
    let kept = |i: u64| (first + i) % age_step(63 - i) == 0;
    let restored_at = |f: u64| (0..=f).rev().find(|i| kept(*i)).unwrap();
    // The reports each window is fed, as the feed makes them.
    let mut fed: Vec<Vec<ToyItem>> = vec![Vec::new(); 64];
    for cutoff in 0..320u64 {
        let keep = vec![true; SCENARIO.reports(cutoff)];
        for report in SCENARIO.input(cutoff, 0, &keep).reports {
            let at = (oa_record::window_number(report.source_ns).unwrap() - first) as usize;
            fed[at].push(oa_node_check::sim::toy::item_of(report));
        }
    }
    let mut older_than_f = 0;
    for f in 0..64u64 {
        let mut m = machine(Bugs::none());
        let mut disk = Disk::default();
        start(&mut m, true, &[], &[]);
        // The feed stops at the cutoff that makes window 63 ready (its end and the allowance,
        // 330 s, less a cutoff), so that no 65th window is ready to be adopted.
        for cutoff in 0..325 {
            let x = feed(&mut m, cutoff);
            settle(&mut m, &mut disk, x);
            tick(&mut m, &mut disk);
        }
        for _ in 0..20 {
            tick(&mut m, &mut disk);
        }
        assert_eq!(m.next_window(), first + 64);
        let window = first + f;
        let item = SCENARIO.fabricated(window, 4, false).unwrap();
        let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
        let mut seen = deliver(&mut m, &mut disk, 1, signed_summary(1, summary));
        seen.extend(deliver(
            &mut m,
            &mut disk,
            1,
            Message::Report {
                window,
                items: vec![item],
            },
        ));
        for _ in 0..80 {
            seen.extend(tick(&mut m, &mut disk));
        }
        assert_eq!(m.next_window(), first + 64);
        assert_eq!(m.revisions(), 1, "f {f}");
        assert_eq!(
            revisions(&seen),
            vec![64 - restored_at(f)],
            "f {f}: windows replayed"
        );
        // Over the ticks of a lane that adopts 2 windows each: the replay in its second lane takes
        // a few ticks, never more than 2 windows in one, and the windows add up.
        assert!(
            replays(&seen).iter().all(|k| *k <= 2),
            "f {f}: {:?}",
            replays(&seen)
        );
        assert_eq!(
            replays(&seen).iter().sum::<u64>(),
            64 - restored_at(f),
            "f {f}"
        );
        older_than_f += u64::from(restored_at(f) < f);
        let mut lane = ToyEngine::new(&oa_node_check::machine::origin_of(0)).unwrap();
        for (i, reports) in fed.iter().enumerate() {
            let mut set = reports.clone();
            if i as u64 == f {
                set.push(item);
            }
            let want = lane.adopt(first + i as u64, &set).unwrap();
            assert_eq!(
                m.own_checkpoint(LaneKind::Compare, first + i as u64),
                Some(&want),
                "f {f}, window {i}"
            );
        }
    }
    assert!(older_than_f >= 40, "{older_than_f} of 64 went back past f");
}

/// The records of a kind in what a node wrote to its log.
fn log_records(actions: &[Act], tag: u8) -> usize {
    actions
        .iter()
        .filter(|a| {
            matches!(a, Action::Write { file: File::Log, bytes }
                if oa_node_check::machine::store::frames(bytes)
                    .0
                    .first()
                    .and_then(|p| p.first())
                    == Some(&tag))
        })
        .count()
}

// REQ: OA-NOD-023
#[test]
fn a_replay_changes_nothing_the_node_holds_or_says_until_the_lanes_are_exchanged() {
    // Derivation: node 0 of three adopts 24 windows alone and member 1 then gives a summary and
    // a report for the first window, which sends the lane back to the start: 24 windows, 12
    // ticks at 2 a tick. Each tick of the replay the node holds the checkpoints, the cover and the
    // log it had, writes no record of the revision and sends no other checkpoint than it had; at the tick of the exchange all of it changes: a record for each
    // window whose members changed (here the first only), the checkpoints of every window from
    // it with a larger cover, sent, and the notice of the revision. A node that stops in any
    // tick before it has the log it had before the replay began.
    let first = SCENARIO.first_window();
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..125 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
    }
    for _ in 0..20 {
        tick(&mut m, &mut disk);
    }
    let adopted = m.next_window() - first;
    assert!((24..28).contains(&adopted), "{adopted}");
    let before: Vec<_> = (0..adopted)
        .map(|i| m.own_checkpoint(LaneKind::Compare, first + i).cloned())
        .collect();
    let cover = m.cover().clone();
    let item = SCENARIO.fabricated(first, 4, false).unwrap();
    let summary = summary_of(first, vec![<ToyEngine as Engine>::leaf(&item)]);
    let mut seen = deliver(&mut m, &mut disk, 1, signed_summary(1, summary));
    seen.extend(deliver(
        &mut m,
        &mut disk,
        1,
        Message::Report {
            window: first,
            items: vec![item],
        },
    ));
    // The summary of the member and its report are in the log: what the revision is made of.
    // The replay has begun (the report came), and no record of it is written.
    assert_eq!(log_records(&seen, 6), 0, "the tick of the report");
    let log_before = disk.log.len();
    let mut ticks_of_replay = 0;
    loop {
        let got = tick(&mut m, &mut disk);
        seen.extend(got.iter().cloned());
        if !revisions(&got).is_empty() {
            assert_eq!(log_records(&got, 6), 1, "one record, of the first window");
            break;
        }
        ticks_of_replay += 1;
        assert!(ticks_of_replay < 60, "the replay does not end");
        assert_eq!(log_records(&got, 6), 0, "tick {ticks_of_replay}");
        assert_eq!(m.cover(), &cover, "tick {ticks_of_replay}");
        assert_eq!(
            disk.log.len(),
            log_before,
            "tick {ticks_of_replay}: the log"
        );
        for (i, held) in before.iter().enumerate() {
            let now = m.own_checkpoint(LaneKind::Compare, first + i as u64);
            assert_eq!(now, held.as_ref(), "tick {ticks_of_replay}, window {i}");
        }
        // What it sends of the windows is what it said before: the same body and cover.
        for action in &got {
            if let Action::Send {
                message:
                    Message::Checkpoint {
                        lane: LaneKind::Compare,
                        body,
                        cover: c,
                        ..
                    },
                ..
            } = action
            {
                let held = before.get((body.window.number - first) as usize);
                assert_eq!(held, Some(&Some(body.clone())), "tick {ticks_of_replay}");
                assert_eq!(c.len(), body.window.number - first + 1);
            }
        }
    }
    assert!(ticks_of_replay >= 10, "{ticks_of_replay} ticks of replay");
    assert_ne!(m.cover(), &cover);
    assert_ne!(
        m.own_checkpoint(LaneKind::Compare, first + 5),
        before[5].as_ref()
    );
}

// REQ: OA-NOD-023
#[test]
fn a_change_ahead_of_a_replay_goes_in_one_behind_it_waits_for_the_next_and_the_first_lane_goes_on()
{
    // Derivation: node 0 of three adopts 40 windows alone (the feed then stops for a while).
    // Member 1 gives a summary and a report for window 0, so the lane goes back to the start
    // (40 windows, at 2 a tick: 20 ticks). After 4 ticks the second lane stands at window 8; member 2
    // then gives one for window 2 (behind: the replay does not go back to it, it is late again
    // when the lanes are exchanged) and one for window 20 (ahead: the replay adopts it with
    // the member). The feed goes on meanwhile: the first lane adopts the windows after the 40 when
    // they are ready, which is as soon as it would have with no replay (the tick the feed makes
    // them ready, and the member sets are those the node holds), and the replay adopts them too,
    // so the revision ends at the last window of the node. After the exchange the node holds
    // member 1 in window 0, member 2 in window 20 and not in window 2; the next revision goes
    // back to the snapshot before window 2 and gives member 2 there as well, and then every
    // window has the members it should.
    let first = SCENARIO.first_window();
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    let mut cutoff = 0;
    while m.next_window() < first + 40 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
        cutoff += 1;
    }
    for _ in 0..12 {
        tick(&mut m, &mut disk);
    }
    let base = m.next_window();
    let give = |m: &mut M, disk: &mut Disk, member: usize, window: u64| {
        let item = SCENARIO
            .fabricated(window, 4 + member as u64, false)
            .unwrap();
        let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
        let mut all = deliver(m, disk, member, signed_summary(member, summary));
        all.extend(deliver(
            m,
            disk,
            member,
            Message::Report {
                window,
                items: vec![item],
            },
        ));
        all
    };
    let mut seen = give(&mut m, &mut disk, 1, first);
    for _ in 0..4 {
        seen.extend(tick(&mut m, &mut disk));
    }
    assert!(revisions(&seen).is_empty(), "still replaying");
    seen.extend(give(&mut m, &mut disk, 2, first + 2));
    seen.extend(give(&mut m, &mut disk, 2, first + 20));
    // The feed goes on: windows after the 24 become ready and are adopted while the replay runs.
    let mut adopted_at = Vec::new();
    for _ in 0..40 {
        let before = m.next_window();
        let x = feed(&mut m, cutoff);
        seen.extend(settle(&mut m, &mut disk, x));
        cutoff += 1;
        seen.extend(tick(&mut m, &mut disk));
        if m.next_window() > before {
            adopted_at.push((m.next_window(), revisions(&seen).len()));
        }
        if !revisions(&seen).is_empty() {
            break;
        }
    }
    assert!(
        m.next_window() > base,
        "the first lane adopted windows during the replay"
    );
    assert!(
        adopted_at.iter().any(|(_, revised)| *revised == 0),
        "adopted before the exchange: {adopted_at:?}"
    );
    let first_revision = revisions(&seen);
    assert_eq!(first_revision.len(), 1);
    // Every window of the node, the new ones too, was adopted again.
    assert_eq!(
        first_revision[0],
        m.next_window() - first,
        "the windows the first lane adopted meanwhile are replayed"
    );
    let cell = |m: &M, i: u64| m.cover().get(i).unwrap_or_default();
    assert_eq!(cell(&m, 0).present & 0b010, 0b010, "member 1 in window 0");
    assert_eq!(
        cell(&m, 20).present & 0b100,
        0b100,
        "member 2 in window 20, ahead of the replay"
    );
    assert_eq!(
        cell(&m, 2).present & 0b100,
        0,
        "member 2 not yet in window 2, behind it"
    );
    for _ in 0..80 {
        seen.extend(tick(&mut m, &mut disk));
    }
    assert_eq!(revisions(&seen).len(), 2, "{:?}", revisions(&seen));
    assert_eq!(
        cell(&m, 2).present & 0b100,
        0b100,
        "member 2 in window 2 after the next revision"
    );
    assert_eq!(cell(&m, 0).present & 0b010, 0b010);
    assert_eq!(cell(&m, 20).present & 0b100, 0b100);
}

// REQ: OA-NOD-023
#[test]
fn a_replay_that_comes_out_another_way_is_not_a_second_claim() {
    // Derivation: node 0 of three adopts windows alone. A bit flips in the memory of its engine
    // after window 17 (the windows are counted from the first, a multiple of 16), so the
    // checkpoints it publishes from window 18 on are wrong. With 40 windows adopted, a summary
    // that member 1 gives for window 19 (age 20, where every fourth window keeps its snapshot)
    // has the lane go back to the snapshot of window 16, before the flip, and adopt the windows
    // from it again in a second lane. Window 18 is replayed with the set it had, on an engine
    // that is right, and comes out another way than the node published it. The node does not
    // say two things of one set (that is what a liar does): the checkpoint it said stands, is
    // sent no more, and the node holds the right one for itself. From window 19 on, whose set has
    // grown, the checkpoints are new and are sent. The right checkpoint is the one of a fresh lane
    // given the reports of each window, written out here.
    let first = SCENARIO.first_window();
    let mut fed: Vec<Vec<ToyItem>> = vec![Vec::new(); 48];
    for cutoff in 0..240u64 {
        let keep = vec![true; SCENARIO.reports(cutoff)];
        for report in SCENARIO.input(cutoff, 0, &keep).reports {
            let at = (oa_record::window_number(report.source_ns).unwrap() - first) as usize;
            if let Some(held) = fed.get_mut(at) {
                held.push(oa_node_check::sim::toy::item_of(report));
            }
        }
    }
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    let mut flipped = false;
    for cutoff in 0..240 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
        if !flipped && m.next_window() >= first + 18 {
            assert_eq!(m.next_window(), first + 18);
            m.engine_mut().flip_state(1);
            flipped = true;
        }
        if m.next_window() >= first + 40 {
            break;
        }
    }
    for _ in 0..20 {
        tick(&mut m, &mut disk);
    }
    let adopted = m.next_window() - first;
    assert!((40..44).contains(&adopted), "{adopted}");
    let published = m.own_checkpoint(LaneKind::Compare, first + 18).cloned();
    let window = first + 19;
    let item = SCENARIO.fabricated(window, 4, false).unwrap();
    let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
    let mut seen = deliver(&mut m, &mut disk, 1, signed_summary(1, summary));
    seen.extend(deliver(
        &mut m,
        &mut disk,
        1,
        Message::Report {
            window,
            items: vec![item],
        },
    ));
    for _ in 0..60 {
        seen.extend(tick(&mut m, &mut disk));
    }
    assert_eq!(m.revisions(), 1);
    assert_eq!(revisions(&seen), vec![adopted - 16], "windows 16 on again");
    let mut lane = ToyEngine::new(&oa_node_check::machine::origin_of(0)).unwrap();
    let mut want = Vec::new();
    for (i, reports) in fed.iter().enumerate().take(adopted as usize) {
        let mut set = reports.clone();
        if i == 19 {
            set.push(item);
        }
        want.push(lane.adopt(first + i as u64, &set).unwrap());
    }
    let held = m.own_checkpoint(LaneKind::Compare, first + 18).cloned();
    assert_ne!(held, published, "the replay changed what the node holds");
    assert_eq!(
        held.as_ref(),
        want.get(18),
        "the right checkpoint of window 18"
    );
    assert_eq!(
        m.own_checkpoint(LaneKind::Compare, first + 30),
        want.get(30),
        "a window after the one that grew"
    );
    let sent: Vec<u64> = sends_checkpoint(&seen).iter().map(|(_, w)| *w).collect();
    assert!(
        !sent.contains(&(first + 18)),
        "window 18 is not said again: {sent:?}"
    );
    assert!(sent.contains(&(first + 19)) && sent.contains(&(first + 30)));
}

// REQ: OA-NOD-035
#[test]
fn a_second_revision_of_the_oldest_window_in_memory_goes_back_to_the_same_snapshot() {
    // Derivation: node 0 of three adopts 76 windows alone and keeps 64 in memory, from the
    // thirteenth (12, counted from 0) on. Behind its memory (age 64 and more) a snapshot is kept
    // for each doubling of the age, at a multiple of the largest power of two not above it: 64
    // for ages 64 to 127. Window 12 is at age 63 at the end, and window 0 at age 75, the only
    // multiple of 64, so the snapshots held are the newest windows' and window 0's. Member 1
    // gives a report for window 12 and then another member gives one: each revision goes back
    // to the snapshot at window 0, the newest at or before it, and adopts 76 windows again,
    // 38 ticks at 2 a tick, the windows older than its memory read from the log (the first 12 of
    // them: two blocks of 64 windows are the whole of it, the second only from its twelfth). A
    // machine that dropped the snapshot after the first would have none to go back to.
    let first = SCENARIO.first_window();
    assert_eq!(first % 16, 0);
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..385 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
    }
    for _ in 0..20 {
        tick(&mut m, &mut disk);
    }
    assert_eq!(m.next_window(), first + 76);
    let window = first + 12;
    for (done, from) in [1usize, 2].into_iter().enumerate() {
        let item = SCENARIO.fabricated(window, 4 + from as u64, false).unwrap();
        let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
        let mut seen = deliver(&mut m, &mut disk, from, signed_summary(from, summary));
        let items = vec![item];
        seen.extend(deliver(
            &mut m,
            &mut disk,
            from,
            Message::Report { window, items },
        ));
        // The replay of 76 windows at 2 a tick is 38 ticks.
        let served = serve(&mut m, &disk, &seen);
        seen.extend(settle(&mut m, &mut disk, served));
        for _ in 0..60 {
            seen.extend(tick_read(&mut m, &mut disk));
        }
        assert_eq!(revisions(&seen), vec![76], "member {from}");
        assert_eq!(m.revisions(), done as u64 + 1);
    }
}

/// A counting `Auth`: how many times a node signed.
struct Counting {
    inner: Arc<dyn Auth>,
    signed: std::sync::atomic::AtomicUsize,
}

impl Auth for Counting {
    fn sign(&self, member: usize, bytes: &[u8]) -> Tag {
        self.signed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.sign(member, bytes)
    }

    fn verify(&self, member: usize, bytes: &[u8], tag: &Tag) -> bool {
        self.inner.verify(member, bytes, tag)
    }
}

// REQ: OA-NOD-026
#[test]
fn a_node_signs_each_summary_and_each_checkpoint_once_and_a_restart_signs_nothing_again() {
    // Derivation: a node signs its own summary when it freezes it and each version of its own
    // checkpoint when it first publishes it (the tag is kept with the summary in the log and
    // with the mark of the checkpoint, and with its `Own` in memory). Node 0 runs until it has
    // adopted windows and published their checkpoints, and is then asked, by pulls, to send them
    // many times: the count of signatures does not move while it only sends again. It restarts
    // from its disk, and replays its summaries and its checkpoints: the count does not move
    // there either, nor while the restarted node answers pulls, and the checkpoint it sends
    // after the restart carries the tag it sent before. A new window after the restart signs the
    // new summary and the new checkpoint: the count then goes up, by exactly those.
    let first = SCENARIO.first_window();
    let counting = Arc::new(Counting {
        inner: authority(),
        signed: std::sync::atomic::AtomicUsize::new(0),
    });
    let make = |counting: &Arc<Counting>| {
        let cfg = Config {
            id: 0,
            members: 3,
            first_window: first,
            shadow_required: SHADOW_MATCHES,
            keep_windows: KEEP_WINDOWS,
            bugs: Bugs::none(),
        };
        Machine::new(cfg, SCENARIO.engine(0).unwrap(), counting.clone()).unwrap()
    };
    let count = || counting.signed.load(std::sync::atomic::Ordering::SeqCst);
    let mut m = make(&counting);
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..40 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
    }
    for _ in 0..12 {
        tick(&mut m, &mut disk);
    }
    let windows = m.next_window() - first;
    assert!(windows >= 3, "{windows} windows adopted");
    // One summary and one comparison checkpoint for each window, and one live checkpoint for
    // each live window the feed closed.
    let signed = count();
    assert!(signed >= 2 * windows as usize, "{signed} signatures");
    let before = |m: &M| {
        let mut tags = Vec::new();
        for w in first..m.next_window() {
            let _ = m.own_checkpoint(LaneKind::Compare, w);
            tags.push(w);
        }
        tags
    };
    assert!(!before(&m).is_empty());
    let mut sent_tags = Vec::new();
    for _ in 0..20 {
        let actions = tick(&mut m, &mut disk);
        for a in &actions {
            if let Action::Send {
                message: Message::Checkpoint { tag, body, .. },
                ..
            } = a
            {
                sent_tags.push((body.window.number, *tag));
            }
        }
        // A peer that has none of ours asks.
        let ask = Message::Checkpoint {
            lane: LaneKind::Compare,
            body: m.own_checkpoint(LaneKind::Compare, first).unwrap().clone(),
            cover: Cover::default(),
            tag: [0; 8],
            reply: true,
        };
        m.handle(Event::Message {
            from: 1,
            message: ask,
        });
    }
    assert_eq!(count(), signed, "sending again signs nothing");
    // Restart.
    let mut r = make(&counting);
    start(&mut r, false, &disk.log, &disk.marks);
    for _ in 0..20 {
        let mut rd = Disk {
            log: disk.log.clone(),
            marks: disk.marks.clone(),
        };
        tick(&mut r, &mut rd);
    }
    assert_eq!(count(), signed, "a restart signs nothing it signed before");
    assert_eq!(r.next_window(), m.next_window());
    // A new window signs only what is new.
    let mut rd = Disk {
        log: disk.log.clone(),
        marks: disk.marks.clone(),
    };
    for cutoff in 40..60 {
        let x = feed(&mut r, cutoff);
        settle(&mut r, &mut rd, x);
    }
    assert!(count() > signed);
}

// REQ: OA-NOD-030
#[test]
fn a_member_is_named_only_when_more_than_half_of_the_list_holds_the_other_claim() {
    // Derivation: four members. Node 0 holds its own checkpoint of the first window, member 1's
    // claim that agrees with it and member 2's that does not (the same inputs, another state), and
    // nothing from member 3, which talks every tick. Two of four hold the claim and two is not
    // more than half of four, so nobody is named, however long member 3 is waited for, and the
    // difference is said at once (`Disagree`). When member 3's claim comes and agrees with the node's
    // three of four hold it, and member 2 is named in the tick it comes. With the planted bug that
    // counts only the members heard (3 of them), or the one that decides on half, member 2 is
    // named before member 3 speaks, which is how the test fails if the behaviour is broken.
    let first = SCENARIO.first_window();
    let wait = ABSENT_NS / (TICK_MS * 1_000_000);
    for bug in [None, Some(Bug::UnheardLeftOut), Some(Bug::NameOnHalf)] {
        let bugs = bug.map_or(Bugs::none(), |b| Bugs::none().with(b));
        let mut m = machine_in(0, 4, KEEP_WINDOWS, bugs);
        let mut disk = Disk::default();
        start(&mut m, true, &[], &[]);
        until_frozen(&mut m, &mut disk);
        let mut notices: Vec<Notice> = Vec::new();
        // Member 3 says something every tick (a request nobody can serve), so it is not silent:
        // it gives only no checkpoint.
        let run = |m: &mut M, disk: &mut Disk, notices: &mut Vec<Notice>| {
            deliver(
                m,
                disk,
                3,
                Message::Request {
                    window: first,
                    leaves: Vec::new(),
                },
            );
            for a in tick(m, disk) {
                if let Action::Publish(n) = a {
                    notices.push(n);
                }
            }
        };
        for _ in 0..wait {
            run(&mut m, &mut disk, &mut notices);
        }
        for (member, flip) in [(1usize, false), (2, true)] {
            let claim = signed_claim_like_own(&m, member, first, flip);
            for a in deliver(&mut m, &mut disk, member, claim) {
                if let Action::Publish(n) = a {
                    notices.push(n);
                }
            }
        }
        for _ in 0..60 {
            run(&mut m, &mut disk, &mut notices);
        }
        let named = |notices: &[Notice]| {
            notices
                .iter()
                .any(|n| matches!(n, Notice::Compute { member: 2, window, .. } if *window == first))
        };
        if bug.is_some() {
            assert!(named(&notices), "{bug:?}: {notices:?}");
            continue;
        }
        assert!(!named(&notices), "{notices:?}");
        assert!(
            notices
                .iter()
                .any(|n| matches!(n, Notice::Disagree { window, .. } if *window == first)),
            "{notices:?}"
        );
        let three = signed_claim_like_own(&m, 3, first, false);
        let mut at = Vec::new();
        for a in deliver(&mut m, &mut disk, 3, three) {
            if let Action::Publish(n) = a {
                at.push(n);
            }
        }
        for _ in 0..2 {
            run(&mut m, &mut disk, &mut at);
        }
        assert!(named(&at), "{at:?}");
    }
}

/// A peer of a search, as a test scripts it.
#[derive(Clone, Debug)]
enum Peer {
    /// Its record is the node's own up to `from` and different from there on; the windows listed
    /// hold other inputs, and for each it holds another summary of member 2 (signed by it).
    Diverged { from: u64, inputs: Vec<u64> },
    /// It answers every probe with the node's own record: no window differs.
    SameEverywhere,
    /// It answers every probe with a record that differs in every window, and every ask for
    /// headers with headers that are not signed.
    DiffersEverywhere,
    /// It answers nothing.
    Silent,
    /// Its first answer to a probe says its record is the node's (it was revising), the later
    /// ones are of a record that differs from `from` on, as `Diverged`.
    Flaky {
        asked: std::rc::Rc<std::cell::Cell<u32>>,
        from: u64,
        inputs: Vec<u64>,
    },
}

/// A node of three that adopted `windows` windows alone with member 2's empty summaries, the
/// disk it wrote and the cutoff it is at.
fn search_node(windows: u64) -> (M, Disk, u64) {
    search_node_keeping(windows, KEEP_WINDOWS)
}

/// The same with a memory of `keep` windows.
fn search_node_keeping(windows: u64, keep: u64) -> (M, Disk, u64) {
    search_node_of(3, windows, keep)
}

/// The same of a group of `members`.
fn search_node_of(members: usize, windows: u64, keep: u64) -> (M, Disk, u64) {
    let first = SCENARIO.first_window();
    let mut m = machine_in(0, members, keep, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    let mut cutoff = 0;
    adopt_to(&mut m, &mut disk, first + windows, &mut cutoff);
    (m, disk, cutoff)
}

/// Feeds the node from `cutoff` on, with member 2's empty summaries, until `next` is the window it
/// adopts next.
fn adopt_to(m: &mut M, disk: &mut Disk, next: u64, cutoff: &mut u64) {
    while m.next_window() < next {
        let actions = feed(m, *cutoff);
        settle(m, disk, actions);
        for w in m.next_window()..=m.next_window() + 4 {
            if !m.holds_summary(2, w) {
                let summary = summary_of(w, Vec::new());
                let tag = authority().sign(2, &summary_bytes(&summary));
                let message = Message::Summary {
                    member: 2,
                    summary,
                    tag,
                    reply: false,
                };
                deliver(m, disk, 2, message);
            }
        }
        tick(m, disk);
        *cutoff += 1;
    }
}

/// Member 1's summary of one report of `window`, and the report, handed over by `from`.
fn give_a_report(m: &mut M, disk: &mut Disk, from: usize, window: u64) {
    let item = SCENARIO.fabricated(window, 5, false).unwrap();
    let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
    deliver_read(m, disk, from, signed_summary(1, summary));
    let items = vec![item];
    deliver_read(m, disk, from, Message::Report { window, items });
}

/// The claim of `peer` for the newest window the node adopted: the node's own with the record
/// changed, so that the covers are the same and the records are not.
fn claim_apart(m: &M, peer: usize) -> Message<ToyItem> {
    claim_apart_at(m, peer, m.next_window() - 1)
}

/// The same claim for `window`, which the node has in memory.
fn claim_apart_at(m: &M, peer: usize, window: u64) -> Message<ToyItem> {
    claim_of(m, peer, window, true)
}

/// The claim of `peer` for `window` with the node's cover, and its record or another.
fn claim_of(m: &M, peer: usize, window: u64, apart: bool) -> Message<ToyItem> {
    let mut body = m.own_checkpoint(LaneKind::Compare, window).unwrap().clone();
    body.origin = format!("n{peer}");
    if apart {
        body.root[0] ^= 0xff;
        body.size += 1;
    }
    let mut cover = Cover::of_masks(&[]);
    for at in 0..=window - SCENARIO.first_window() {
        cover.push(m.cover().get(at).unwrap());
    }
    let tag = authority().sign(peer, &claim_bytes(LaneKind::Compare, &body, &cover));
    Message::Checkpoint {
        lane: LaneKind::Compare,
        body,
        cover,
        tag,
        reply: false,
    }
}

/// What a scripted peer answers to a question of the node, if it answers.
fn answer(m: &M, peer: &Peer, message: &Message<ToyItem>) -> Option<Message<ToyItem>> {
    let first = SCENARIO.first_window();
    if let (
        Peer::Flaky {
            asked,
            from,
            inputs,
        },
        Message::Probe { .. },
    ) = (peer, message)
    {
        let before = asked.get();
        asked.set(before + 1);
        let now = if before == 0 {
            Peer::SameEverywhere
        } else {
            Peer::Diverged {
                from: *from,
                inputs: inputs.clone(),
            }
        };
        return answer(m, &now, message);
    }
    if let (Peer::Flaky { from, inputs, .. }, Message::HeadsAsk { .. }) = (peer, message) {
        let now = Peer::Diverged {
            from: *from,
            inputs: inputs.clone(),
        };
        return answer(m, &now, message);
    }
    match (peer, message) {
        (Peer::Silent, _) => None,
        (_, Message::Probe { windows }) => {
            let entries = windows
                .iter()
                .filter_map(|w| {
                    let mine = m.points()[usize::try_from(w - first).unwrap()];
                    let theirs = match peer {
                        Peer::SameEverywhere => mine,
                        Peer::DiffersEverywhere => Point {
                            size: mine.size + 1,
                            root: [(w % 251) as u8 + 1; 32],
                            inputs: [(w % 241) as u8 + 1; 32],
                        },
                        Peer::Diverged { from, inputs } => {
                            if w < from {
                                mine
                            } else {
                                let mut changed = mine;
                                changed.size += 1;
                                changed.root[0] ^= 0xff;
                                if inputs.contains(w) {
                                    changed.inputs[0] ^= 0xff;
                                }
                                changed
                            }
                        }
                        Peer::Silent | Peer::Flaky { .. } => return None,
                    };
                    Some((*w, theirs))
                })
                .collect();
            Some(Message::Points { entries })
        }
        (Peer::Diverged { .. }, Message::HeadsAsk { windows }) => {
            let entries = windows
                .iter()
                .map(|w| {
                    let header = oa_node_check::machine::SummaryHeader {
                        window: *w,
                        count: 3,
                        inputs: [9; 32],
                    };
                    let tag = authority().sign(2, &header_bytes(&header));
                    (2usize, SignedHeader { header, tag })
                })
                .collect();
            Some(Message::Heads { entries })
        }
        (Peer::DiffersEverywhere, Message::HeadsAsk { windows }) => {
            let entries = windows
                .iter()
                .map(|w| {
                    let header = oa_node_check::machine::SummaryHeader {
                        window: *w,
                        count: 3,
                        inputs: [9; 32],
                    };
                    (
                        2usize,
                        SignedHeader {
                            header,
                            tag: [0; 8],
                        },
                    )
                })
                .collect();
            Some(Message::Heads { entries })
        }
        _ => None,
    }
}

/// What the node sent in a tick that is for a search, as (peer, kind, windows asked).
type Asked = (usize, &'static str, usize);

/// Gives the node a tick, answers what it asks the scripted peers, and returns what it asked and
/// the notices it published.
fn search_tick(m: &mut M, disk: &mut Disk, peers: &[(usize, Peer)]) -> (Vec<Asked>, Vec<Notice>) {
    let mut asked = Vec::new();
    let mut notices = Vec::new();
    let mut actions = tick_read(m, disk);
    loop {
        let mut replies: Vec<(usize, Message<ToyItem>)> = Vec::new();
        for action in &actions {
            match action {
                Action::Send { to, message } => {
                    let kind = match message {
                        Message::Probe { windows } => Some(("probe", windows.len())),
                        Message::HeadsAsk { windows } => Some(("heads", windows.len())),
                        _ => None,
                    };
                    if let Some((kind, n)) = kind {
                        asked.push((*to, kind, n));
                        if let Some((_, peer)) = peers.iter().find(|(p, _)| p == to) {
                            if let Some(reply) = answer(m, peer, message) {
                                replies.push((*to, reply));
                            }
                        }
                    }
                }
                Action::Publish(n) => notices.push(n.clone()),
                _ => {}
            }
        }
        if replies.is_empty() {
            return (asked, notices);
        }
        actions = Vec::new();
        for (from, reply) in replies {
            actions.extend(deliver(m, disk, from, reply));
        }
    }
}

// REQ: OA-NOD-023
#[test]
fn a_node_that_is_asked_about_a_window_sends_the_proof_it_holds_though_it_never_held_a_summary() {
    // Derivation: node 0 of three is given the proof against member 1 for a window it has not
    // adopted yet, before any summary of member 1 for it, so it holds none. Peer 2 sends its own
    // summary of the window and asks for what the node holds. The answer has the proof: without it
    // peer 2, which may hold one of the two summaries, would keep the member in the window while
    // this node has left it out, and ask again for as long as it runs.
    let (mut m, mut disk, _) = search_node(8);
    let window = m.next_window() + 1;
    let (a, b) = (
        header_signed_by(1, window, 3, 0),
        header_signed_by(1, window, 4, 0),
    );
    deliver(&mut m, &mut disk, 2, void_message(a, b, window));
    assert!(m.is_void(1, window) && !m.holds_summary(1, window));
    let summary = summary_of(window, Vec::new());
    let tag = authority().sign(2, &summary_bytes(&summary));
    let ask = Message::Summary {
        member: 2,
        summary,
        tag,
        reply: true,
    };
    let actions = deliver(&mut m, &mut disk, 2, ask);
    let sent = actions.iter().any(|action| {
        matches!(
            action,
            Action::Send { to: 2, message: Message::Void { member: 1, window: w, .. } } if *w == window
        )
    });
    assert!(sent, "{actions:?}");
}

// REQ: OA-NOD-032
#[test]
fn a_difference_between_two_records_is_narrowed_to_its_first_window_and_the_headers_there_void_the_member(
) {
    // Derivation: node 0 of three adopted 40 windows with member 2's empty summaries, so its
    // cover is members 0 and 2 in every window. Peer 1 gives a checkpoint of the newest window
    // with that cover and another record: the covers are equal and the records differ. Its
    // record is the node's own through 22 windows and different from the 23rd on, and the inputs
    // of the 23rd and 25th differ, with another summary of member 2 signed for each. After
    // `SEARCH_AFTER_TICKS` ticks the node asks (a) the record at the 40 windows up to the
    // newest, which are no more than `PROBE_WINDOWS`, all at once, and so finds the 23rd in one
    // question; (b) the inputs of the windows from the 23rd on, in one; (c) the headers of the two
    // windows that differ, in one. Two different headers of member 2 with its tag on both are the
    // proof: it is void in both. Nothing more is asked of the peer. With the planted bug that
    // does not search older than memory the search is the same here (the windows are in memory),
    // which is why the old windows are tested in the simulator.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node(40);
    let newest = m.next_window() - 1;
    let from = first + 22;
    let peer = Peer::Diverged {
        from,
        inputs: vec![from, from + 2],
    };
    let claim = claim_apart(&m, 1);
    deliver(&mut m, &mut disk, 1, claim);
    let mut asked: Vec<Asked> = Vec::new();
    let mut notices: Vec<Notice> = Vec::new();
    for _ in 0..(SEARCH_AFTER_TICKS + 4) {
        let (a, n) = search_tick(&mut m, &mut disk, &[(1, peer.clone())]);
        asked.extend(a);
        notices.extend(n);
    }
    let span = usize::try_from(newest - first + 1).unwrap();
    assert!(span <= PROBE_WINDOWS);
    assert_eq!(
        asked,
        vec![
            (1, "probe", span),
            (1, "probe", usize::try_from(newest - from + 1).unwrap()),
            (1, "heads", 2)
        ]
    );
    assert!(notices.contains(&Notice::Voided {
        member: 2,
        window: from
    }));
    assert!(notices.contains(&Notice::Voided {
        member: 2,
        window: from + 2
    }));
    assert_eq!(m.searching(), None);
    assert!(m.is_void(2, from) && m.is_void(2, from + 2) && !m.is_void(2, from + 1));
}

// REQ: OA-NOD-032
#[test]
fn a_search_that_finds_nothing_costs_the_peer_that_misled_it_an_increasing_wait_and_nobody_else() {
    // Derivation: node 0 of three has peers 1 and 2. Peer 2 is honest and its record differs
    // from the 23rd window; peer 1 is a liar of one of two kinds, and both show a record
    // that differs from the node's with the same cover. One search is held at a time, and the
    // node searches with the honest peer and voids member 2 in its windows within
    // `SEARCH_STEP_TICKS` + `SEARCH_AFTER_TICKS` ticks of the first search. The liar's search
    // ends: a peer that says the records are the same everywhere (the inputs of the window are
    // then the same, and the notice says the record is not what its summaries make) or a peer
    // that differs in every window (the headers it sends are not signed); each waits
    // `SEARCH_WAIT_TICKS` ticks before it is searched with again, and the second time twice as
    // long. Nothing is asked of it in between. (A peer that does not answer: the next test.)
    let first = SCENARIO.first_window();
    for liar in [Peer::SameEverywhere, Peer::DiffersEverywhere] {
        let (mut m, mut disk, _) = search_node(40);
        let honest = Peer::Diverged {
            from: first + 22,
            inputs: vec![first + 22],
        };
        let peers = [(1, liar.clone()), (2, honest)];
        let (c1, c2) = (claim_apart(&m, 1), claim_apart(&m, 2));
        deliver(&mut m, &mut disk, 1, c1);
        deliver(&mut m, &mut disk, 2, c2);
        let mut at = 0u64;
        let mut liar_asks: Vec<u64> = Vec::new();
        let mut voided_at = None;
        let mut said_record = false;
        let horizon = 2 * SEARCH_WAIT_TICKS + 4 * SEARCH_WAIT_TICKS;
        while at < horizon {
            at += 1;
            let (asked, notices) = search_tick(&mut m, &mut disk, &peers);
            if asked.iter().any(|(p, _, _)| *p == 1) {
                liar_asks.push(at);
            }
            if voided_at.is_none() && notices.iter().any(|n| matches!(n, Notice::Voided { .. })) {
                voided_at = Some(at);
            }
            said_record |= notices
                .iter()
                .any(|n| matches!(n, Notice::Record { peer: 1, .. }));
            // Each peer goes on sending its claim, as every node does: the liar is asked again,
            // and the honest one is heard.
            if at % 4 == 0 {
                let c1 = claim_apart(&m, 1);
                deliver(&mut m, &mut disk, 1, c1);
                if voided_at.is_none() {
                    let c2 = claim_apart(&m, 2);
                    deliver(&mut m, &mut disk, 2, c2);
                }
            }
        }
        let voided_at = voided_at.expect("the honest peer's search finds the proof");
        assert!(
            voided_at <= SEARCH_AFTER_TICKS + SEARCH_STEP_TICKS + 6,
            "{liar:?}: the honest search ended at tick {voided_at}"
        );
        // The liar's asks come in bursts of one search; the gap between searches is its wait.
        let searches: Vec<u64> = liar_asks
            .iter()
            .enumerate()
            .filter(|(i, t)| *i == 0 || **t > liar_asks[i - 1] + SEARCH_STEP_TICKS + 3)
            .map(|(_, t)| *t)
            .collect();
        assert!(searches.len() >= 2, "{liar:?}: searches at {searches:?}");
        assert!(
            said_record || matches!(liar, Peer::DiffersEverywhere),
            "{liar:?}"
        );
        let gap = searches[1] - searches[0];
        assert!(
            gap >= SEARCH_WAIT_TICKS,
            "{liar:?}: the second search came {gap} ticks after the first, wait {SEARCH_WAIT_TICKS}"
        );
        if let Some(third) = searches.get(2) {
            assert!(
                third - searches[1] >= 2 * SEARCH_WAIT_TICKS,
                "{liar:?}: the third came {} ticks after the second",
                third - searches[1]
            );
        }
    }
}

/// A peer whose record differs from the third window on, with another summary of member 2 there.
fn differs_from_the_third_window() -> Peer {
    let from = SCENARIO.first_window() + 2;
    Peer::Diverged {
        from,
        inputs: vec![from],
    }
}

// REQ: OA-NOD-032
#[test]
fn a_search_for_headers_a_shut_log_holds_is_put_off_and_nothing_is_said_of_the_peer() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 30. The record of peer 1 differs
    // from the third window on, whose headers are in the logs only, and peer 1 has said that it
    // does not read its log for `told` ticks. The search finds the window at tick 3 or 4 and is
    // put off: no header is asked for, no `Notice::Record` is said, and it does not begin
    // again before the wait told is over, nor before `SEARCH_WAIT_TICKS` (80) when that is
    // longer. Meanwhile peer 2, whose record differs in a window in memory, is searched with and
    // the proof found. After the wait the search with peer 1 reads the log, asks and finds
    // the proof of the old window. A search that went on waiting for the headers would hold up peer 2
    // for `SEARCH_TIMEOUT_TICKS` (100) and then blame peer 1.
    let first = SCENARIO.first_window();
    for told in [20u64, 200] {
        let (mut m, mut disk, _) = search_node_keeping(30, 6);
        let honest = Peer::Diverged {
            from: first + 26,
            inputs: vec![first + 26],
        };
        let peers = [(1, differs_from_the_third_window()), (2, honest)];
        deliver(&mut m, &mut disk, 1, Message::LogWait { ticks: told });
        let (mut probed, mut headers, mut found) = (Vec::new(), Vec::new(), Vec::new());
        for t in 1..=told.max(SEARCH_WAIT_TICKS) + 30 {
            if t % 4 == 1 {
                let old = found.iter().any(|(w, _)| *w == first + 2);
                if !old {
                    let claim = claim_apart(&m, 1);
                    deliver(&mut m, &mut disk, 1, claim);
                }
                if !found.iter().any(|(w, _)| *w == first + 26) {
                    let claim = claim_apart(&m, 2);
                    deliver(&mut m, &mut disk, 2, claim);
                }
            }
            let (asked, notices) = search_tick(&mut m, &mut disk, &peers);
            for (peer, kind, _) in asked {
                if peer == 1 && kind == "probe" {
                    probed.push(t);
                } else if peer == 1 {
                    headers.push(t);
                }
            }
            for notice in notices {
                match notice {
                    Notice::Voided { window, .. } => found.push((window, t)),
                    Notice::Record { .. } => panic!("told {told}: {notice:?} at {t}"),
                    _ => {}
                }
            }
        }
        let wait = told.max(SEARCH_WAIT_TICKS);
        let begun = probed[0];
        assert!(begun <= 2 * SEARCH_AFTER_TICKS, "told {told}: {probed:?}");
        assert!(
            probed.iter().all(|t| *t <= begun + 1 || *t >= wait),
            "told {told}: {probed:?}"
        );
        assert!(
            headers.iter().all(|t| *t >= wait) && !headers.is_empty(),
            "told {told}: {headers:?}"
        );
        let at = |w: u64| found.iter().find(|(x, _)| *x == w).map(|(_, t)| *t);
        assert!(
            at(first + 26).is_some_and(|t| t < 30),
            "told {told}: {found:?}"
        );
        assert!(
            at(first + 2).is_some_and(|t| t >= wait),
            "told {told}: {found:?}"
        );
    }
}

// REQ: OA-NOD-032
#[test]
fn a_peer_that_answers_and_then_puts_the_search_off_costs_what_one_that_answers_nonsense_does() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 30. Peer 1 shows another record in
    // a claim every 4 ticks, answers every probe with one that differs from the third window on, and
    // says each tick that it does not read its log for 2 more: the search is put off each time,
    // just before the headers. The wait doubles each time from `SEARCH_WAIT_TICKS` (80), as after
    // a search that found nothing, to 3,600 ticks: searches at 0, 80, 240, 560, 1,200, 2,480,
    // 5,040 from the first and then every 3,600 (22 more by 86,400), 29 in a day, and no more than the
    // 534,528 bytes of OA-NOD-032 (29 whole searches of 18,432). A question is 8 bytes a window.
    // With the wait at the 2 ticks told it would be a search every few ticks; at 80 each time,
    // 1,080.
    let (mut m, mut disk, _) = search_node_keeping(30, 6);
    let peers = [(1, differs_from_the_third_window())];
    let claim = claim_apart(&m, 1);
    let (mut begun, mut last, mut bytes) = (0u64, None, 0usize);
    for t in 0..86_400u64 {
        if t % 4 == 0 {
            deliver(&mut m, &mut disk, 1, claim.clone());
        }
        deliver(&mut m, &mut disk, 1, Message::LogWait { ticks: 2 });
        let (asked, _) = search_tick(&mut m, &mut disk, &peers);
        for (_, kind, windows) in &asked {
            assert_eq!(*kind, "probe", "at {t}");
            bytes += 8 * windows;
        }
        if !asked.is_empty() {
            if last.is_none_or(|l| t > l + SEARCH_STEP_TICKS) {
                begun += 1;
            }
            last = Some(t);
        }
    }
    assert!((25..=29).contains(&begun), "{begun} searches");
    assert!(bytes <= 534_528, "{bytes} bytes");
}

// REQ: OA-NOD-032
#[test]
fn a_search_put_off_waits_longer_each_time_whatever_else_the_node_revised_meanwhile() {
    // Derivation: as above, and in each search, after the probes are answered, the node takes in a late
    // empty summary of member 1 for a window in memory. The answers showed other reports in the
    // windows found (the third and the 27th), and a revision of another window leaves them so: the wait
    // doubles each time, 80, 160, 320 ticks. A node that took any revision for a reason to
    // forget what the answers showed would search every 80 ticks for as long as it has late windows,
    // which live traffic gives it all the time. A revision of the 27th itself does say the
    // answers may be out of date: that time the wait is the one before, 80, 80, 160.
    let first = SCENARIO.first_window();
    for (late, waits) in [
        ([24, 25, 27], [80u64, 160, 320]),
        ([24, 26, 27], [80, 80, 160]),
    ] {
        let (mut m, mut disk, _) = search_node_keeping(30, 6);
        let from = first + 2;
        let inputs = vec![from, first + 26];
        let peers = [(1, Peer::Diverged { from, inputs })];
        let mut begun: Vec<u64> = Vec::new();
        for t in 0..700u64 {
            if t % 4 == 0 {
                let claim = claim_apart(&m, 1);
                deliver(&mut m, &mut disk, 1, claim);
            }
            deliver(&mut m, &mut disk, 1, Message::LogWait { ticks: 2 });
            let (asked, _) = search_tick(&mut m, &mut disk, &peers);
            if asked.is_empty() || begun.last().is_some_and(|b| t <= b + SEARCH_STEP_TICKS) {
                continue;
            }
            if let Some(window) = late.get(begun.len()) {
                let summary = summary_of(first + window, Vec::new());
                let before = m.revisions();
                deliver(&mut m, &mut disk, 1, signed_summary(1, summary));
                assert_eq!(m.revisions(), before + 1, "revised in the search at {t}");
            }
            begun.push(t);
        }
        let gaps: Vec<u64> = begun.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gaps.len() >= waits.len(), "{begun:?}");
        for (gap, wait) in gaps.iter().zip(waits) {
            assert!((wait..=wait + 10).contains(gap), "{late:?}: {gaps:?}");
        }
    }
}

// REQ: OA-NOD-032
#[test]
fn a_peer_is_not_blamed_when_the_window_searched_for_was_settled_and_only_a_newer_claim_differs() {
    // Derivation: peer 1's claim of the last window but one shows another record, and it answers every
    // question with the node's own record, so the node begins again twice. Before the last answer
    // the node takes in a late summary of member 1 for that window: its record there is of other
    // members than the claim, which shows nothing any more. Peer 1's claim of the newest window comes
    // then, with those members and another record. The questions were not about that one: nothing is
    // said of the peer, and the next search is for it. Without the late summary the older claim still
    // differs, and so does the newest: the peer is said to hold a false record.
    for settled in [true, false] {
        let (mut m, mut disk, _) = search_node(40);
        let newest = m.next_window() - 1;
        let claim = claim_apart_at(&m, 1, newest - 1);
        deliver(&mut m, &mut disk, 1, claim);
        // The questions of the first two times are answered, the one of the third is kept.
        let probe = |actions: &[Act]| {
            actions.iter().find_map(|a| match a {
                Action::Send { to: 1, message } if matches!(message, Message::Probe { .. }) => {
                    Some(message.clone())
                }
                _ => None,
            })
        };
        let mut asked = 0;
        let mut third = None;
        for _ in 0..20 {
            let mut now = tick_read(&mut m, &mut disk);
            while let Some(question) = probe(&now) {
                asked += 1;
                if asked == 3 {
                    third = Some(question);
                    break;
                }
                let reply = answer(&m, &Peer::SameEverywhere, &question).unwrap();
                now = deliver(&mut m, &mut disk, 1, reply);
            }
            if third.is_some() {
                break;
            }
        }
        let third = third.expect("the search began again twice");
        if settled {
            let summary = summary_of(newest - 1, Vec::new());
            deliver(&mut m, &mut disk, 1, signed_summary(1, summary));
            assert_eq!(m.revisions(), 1);
        }
        let claim = claim_apart(&m, 1);
        deliver(&mut m, &mut disk, 1, claim.clone());
        let reply = answer(&m, &Peer::SameEverywhere, &third).unwrap();
        let said = deliver(&mut m, &mut disk, 1, reply);
        let blamed = said
            .iter()
            .any(|a| matches!(a, Action::Publish(Notice::Record { peer: 1, .. })));
        assert_eq!(blamed, !settled, "{said:?}");
        let mut again = false;
        for _ in 0..20 {
            deliver(&mut m, &mut disk, 1, claim.clone());
            again |= probe(&tick_read(&mut m, &mut disk)).is_some();
        }
        assert_eq!(again, settled, "the newest claim is looked into at once");
    }
}

// REQ: OA-NOD-032
#[test]
fn a_peer_whose_newest_claim_agrees_is_not_blamed_for_an_older_one_the_search_was_begun_for() {
    // Derivation: peer 1's claim of the last window but one shows another record, and the search
    // begins 3 ticks later. Peer 1 has revised since: it answers with the node's own record, and its
    // claim of the newest window, which comes after the question, agrees with the node's. A record
    // that agrees in a window agrees in all before it, so nothing is left to blame it for, though
    // the older claim is still held. Judged by the claim the search began for, the peer would be said
    // to hold a false record. With no newer claim it is (the second run).
    for newer in [true, false] {
        let (mut m, mut disk, _) = search_node(40);
        let newest = m.next_window() - 1;
        let old = claim_apart_at(&m, 1, newest - 1);
        deliver(&mut m, &mut disk, 1, old);
        let peers = [(1, Peer::SameEverywhere)];
        let (mut asked_at, mut blamed) = (None, false);
        for t in 1..40u64 {
            let heard = Message::Probe {
                windows: Vec::new(),
            };
            deliver(&mut m, &mut disk, 1, heard);
            let (asked, notices) = search_tick(&mut m, &mut disk, &peers);
            if !asked.is_empty() && asked_at.is_none() {
                asked_at = Some(t);
                if newer {
                    let same = claim_of(&m, 1, newest, false);
                    deliver(&mut m, &mut disk, 1, same);
                }
            }
            blamed |= notices.iter().any(|n| matches!(n, Notice::Record { .. }));
        }
        assert!(asked_at.is_some(), "the search began");
        assert_eq!(blamed, !newer);
    }
}

// REQ: OA-NOD-032
#[test]
fn a_peer_whose_answers_are_lost_is_asked_again_soon_and_one_that_never_answers_holds_up_nobody() {
    // Derivation: peer 1 sends a claim every 4 ticks and is heard, and no question reaches it or
    // no answer comes back, as over a link that drops half of what it carries. The search with
    // it ends after `SEARCH_STEP_TICKS` (10) and nothing is held against it. (a) From tick 21 on
    // it answers: the search then under way ends by tick 31, its next claim comes within 4
    // ticks, the next search begins `SEARCH_AFTER_TICKS` (3) later and finds the proof in three
    // answers of one tick, so member 2 is void by tick 40; a node that held the silence against it
    // would wait `SEARCH_WAIT_TICKS` (80) from tick 13. (b) If it never answers, the honest
    // peer 2, whose claim came at the same time, is searched with next and not it again: member
    // 2 is void within one search of the silent peer and the honest one's own, 3 + 10 + 6 ticks;
    // and what it is asked in all is one question each `SEARCH_RESEND_TICKS` (3), four a search, a
    // search at most each 13 ticks.
    let first = SCENARIO.first_window();
    let honest = Peer::Diverged {
        from: first + 22,
        inputs: vec![first + 22],
    };
    let run = |with_honest: bool, back_at: u64, ticks: u64| {
        let (mut m, mut disk, _) = search_node(40);
        let (mut voided_at, mut asks) = (None, 0u64);
        for at in 1..=ticks {
            if at % 4 == 1 {
                let claim = claim_apart(&m, 1);
                deliver(&mut m, &mut disk, 1, claim);
                if with_honest && voided_at.is_none() {
                    let claim = claim_apart(&m, 2);
                    deliver(&mut m, &mut disk, 2, claim);
                }
            }
            let one = if at < back_at {
                Peer::Silent
            } else {
                honest.clone()
            };
            let peers = [(1, one), (2, honest.clone())];
            let (asked, notices) = search_tick(&mut m, &mut disk, &peers);
            asks += asked.iter().filter(|(p, _, _)| *p == 1).count() as u64;
            if voided_at.is_none() && notices.iter().any(|n| matches!(n, Notice::Voided { .. })) {
                voided_at = Some(at);
            }
        }
        (voided_at, asks)
    };
    let (voided_at, _) = run(false, 21, 60);
    assert!(voided_at.is_some_and(|t| t <= 40), "{voided_at:?}");
    let (voided_at, asks) = run(true, u64::MAX, 130);
    let one_search = SEARCH_AFTER_TICKS + SEARCH_STEP_TICKS;
    assert!(
        voided_at.is_some_and(|t| t <= one_search + 6),
        "{voided_at:?}"
    );
    assert!(asks <= 4 * 130u64.div_ceil(one_search), "{asks}");
}

// REQ: OA-NOD-032
#[test]
fn two_peers_that_never_answer_do_not_keep_the_node_from_an_honest_one() {
    // Derivation: node 0 of five; peers 1 and 3 are heard and never answer, peer 4 is honest, and
    // all three send a claim that shows the difference every 4 ticks. The node searches with
    // each of the silent two once, `SEARCH_STEP_TICKS` (10) each, and while it searches with the
    // second the first shows its difference again. It is then the turn of peer 4, which was
    // never searched with: member 2 is void within 3 + 2 * 10 ticks and 6 for the honest search
    // and the ticks between. A node that took the lowest number would go from 1 to 3 and back to
    // 1 for as long as they send.
    let first = SCENARIO.first_window();
    let honest = Peer::Diverged {
        from: first + 22,
        inputs: vec![first + 22],
    };
    let (mut m, mut disk, _) = search_node_of(5, 40, KEEP_WINDOWS);
    let peers = [(1, Peer::Silent), (3, Peer::Silent), (4, honest)];
    let mut voided_at = None;
    for at in 1..=200u64 {
        if at % 4 == 1 {
            for (peer, _) in &peers {
                let claim = claim_apart(&m, *peer);
                deliver(&mut m, &mut disk, *peer, claim);
            }
        }
        let (_, notices) = search_tick(&mut m, &mut disk, &peers);
        if notices.iter().any(|n| matches!(n, Notice::Voided { .. })) {
            voided_at = Some(at);
            break;
        }
    }
    assert!(
        voided_at.is_some_and(|t| t <= SEARCH_AFTER_TICKS + 2 * SEARCH_STEP_TICKS + 6),
        "{voided_at:?}"
    );
}

// REQ: OA-NOD-032
#[test]
fn a_peer_that_has_gone_quiet_is_not_searched_with_nor_held_against_and_is_searched_at_once_when_back(
) {
    // Derivation: node 0 of three holds a claim of peer 1 with its members and another record
    // (the last it sent; the peer is then cut off, or down). A search begins only with a peer the
    // node heard in the last `SEARCH_STEP_TICKS` (10): the peer sent the claim at tick 0 of the
    // run below, the node asks at tick 3 (`SEARCH_AFTER_TICKS`), so a peer whose claim is older than
    // ten ticks is left alone. Tick 3 asks once: the peer is scripted silent, the question
    // times out after `SEARCH_STEP_TICKS` more, and the peer was not heard meanwhile, so it
    // waits for nothing (no wait is kept: the next claim of it is searched at once).
    let (mut m, mut disk, _) = search_node(40);
    let peers = [(1usize, Peer::Silent)];
    let claim = claim_apart(&m, 1);
    deliver(&mut m, &mut disk, 1, claim);
    let mut asked_at = Vec::new();
    for t in 1..=40u64 {
        let (asked, _) = search_tick(&mut m, &mut disk, &peers);
        if !asked.is_empty() {
            asked_at.push(t);
        }
    }
    // The question, once the claim was `SEARCH_AFTER_TICKS` old, asked again every
    // `SEARCH_RESEND_TICKS` until it timed out (`SEARCH_STEP_TICKS`, 10 ticks: at most 4 times
    // in all), and none after.
    assert!(asked_at.len() <= 4, "{asked_at:?}");
    assert!(
        asked_at
            .last()
            .is_some_and(|t| *t <= SEARCH_AFTER_TICKS + SEARCH_STEP_TICKS),
        "{asked_at:?}"
    );
    assert!(asked_at.first().is_some_and(|t| *t >= SEARCH_AFTER_TICKS));
    // The peer is back: a new claim is searched with within a few ticks, not after a wait.
    let claim = claim_apart(&m, 1);
    deliver(&mut m, &mut disk, 1, claim);
    let mut again = None;
    for t in 1..=SEARCH_AFTER_TICKS + 2 {
        let (asked, _) = search_tick(&mut m, &mut disk, &peers);
        if !asked.is_empty() {
            again = Some(t);
            break;
        }
    }
    assert!(again.is_some(), "no search with a peer that is back");
}

// REQ: OA-NOD-032
#[test]
fn what_a_peer_can_make_a_node_answer_to_probes_is_held_by_a_bucket_for_each_peer() {
    // Derivation: a probe of 64 windows is answered with 64 points of 80 bytes, 5,120 bytes. A
    // peer's bucket holds `ANSWER_BURST_BYTES` (1,048,576) and is filled `ANSWER_REFILL_BYTES`
    // (2,048) each tick, so in one tick a peer is answered 204 probes (1,044,480 bytes, the
    // 205th would be 5,120 over) and no more; three ticks later (6,144 bytes) one more; and a
    // second peer is answered as if the first had asked nothing. With no bucket every probe is
    // answered, which is how the test fails if the behaviour is broken.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node(70);
    let windows: Vec<u64> = (first..first + 64).collect();
    let answered = |actions: &[Act], to: usize| {
        actions
            .iter()
            .filter(|a| matches!(a, Action::Send { to: t, message: Message::Points { .. } } if *t == to))
            .count()
    };
    assert_eq!(5_120 * 204, 1_044_480);
    assert_eq!(1_048_576 - 1_044_480, 4_096);
    let mut count = 0;
    for _ in 0..300 {
        let actions = deliver(
            &mut m,
            &mut disk,
            1,
            Message::Probe {
                windows: windows.clone(),
            },
        );
        count += answered(&actions, 1);
    }
    assert_eq!(count, 204);
    let other = deliver(
        &mut m,
        &mut disk,
        2,
        Message::Probe {
            windows: windows.clone(),
        },
    );
    assert_eq!(answered(&other, 2), 1);
    // The refill: 3 ticks of 2,048 bytes bring 1,048,576 - 1,044,480 + 6,144 = 10,240: two probes.
    for _ in 0..3 {
        tick(&mut m, &mut disk);
    }
    let mut after = 0;
    for _ in 0..5 {
        let actions = deliver(
            &mut m,
            &mut disk,
            1,
            Message::Probe {
                windows: windows.clone(),
            },
        );
        after += answered(&actions, 1);
    }
    assert_eq!(after, 2);
}

// REQ: OA-NOD-032
#[test]
fn a_proof_of_a_window_older_than_memory_is_kept_and_the_node_reads_its_log_to_go_back_over_it() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 30. Peer 1 sends the proof of
    // two different summaries of member 2 for the first window, 24 windows older than the memory
    // (two headers of one window with member 2's tag on both). A proof holds without the summaries
    // it is made of, so it is kept whatever the age of the window, member 2 is void for it, the
    // notice is published, and the node owes a revision of that window: it reads its log (one
    // `Action::ReadLog`) by itself, within the ticks it takes the cooldown to end. A node that
    // dropped it (the window is older than memory) holds nothing and reads nothing.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_keeping(30, 6);
    let header = |inputs: u8| {
        let header = oa_node_check::machine::SummaryHeader {
            window: first,
            count: 3,
            inputs: [inputs; 32],
        };
        let tag = authority().sign(2, &header_bytes(&header));
        SignedHeader { header, tag }
    };
    let proof = oa_node_check::machine::Proof::Two {
        a: header(1),
        b: header(2),
    };
    assert!(!m.is_void(2, first));
    let actions = deliver(
        &mut m,
        &mut disk,
        1,
        Message::Void {
            member: 2,
            window: first,
            proof,
        },
    );
    assert!(voided(&actions).contains(&(2, first)), "{actions:?}");
    assert!(m.is_void(2, first));
    let mut read = false;
    for _ in 0..30 {
        read |= tick(&mut m, &mut disk)
            .iter()
            .any(|a| matches!(a, Action::ReadLog { .. }));
    }
    assert!(read, "the node read its log for the window it owes");
}

// REQ: OA-NOD-032
#[test]
fn a_proof_that_comes_again_after_the_node_went_back_for_it_and_forgot_it_asks_for_nothing() {
    // Derivation: as in the test above, node 0 of three keeps 6 windows, has adopted 30, and is
    // given the proof against member 2 for the first window. It reads its log, goes back over
    // the window (`Notice::Revised` from the first window) with member 2 void, and drops what the
    // read brought when the read ends (`DEEP_TICKS`), the proof with it: the proof is in its
    // log and the window is adopted with the member void. The same proof again, 100 ticks
    // after, changes nothing: it is not said again, nothing is written, and the log is not read in
    // the 200 ticks that follow. A node that took it for a new one owed the window a second
    // revision that has nothing to change, read its log twice for nothing, and began no search
    // for a difference in all that time (seed 7014349).
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_keeping(30, 6);
    let header = |inputs: u8| {
        let header = oa_node_check::machine::SummaryHeader {
            window: first,
            count: 3,
            inputs: [inputs; 32],
        };
        let tag = authority().sign(2, &header_bytes(&header));
        SignedHeader { header, tag }
    };
    let message = || Message::Void {
        member: 2,
        window: first,
        proof: oa_node_check::machine::Proof::Two {
            a: header(1),
            b: header(2),
        },
    };
    let actions = deliver(&mut m, &mut disk, 1, message());
    assert!(voided(&actions).contains(&(2, first)), "{actions:?}");
    let mut revised = false;
    for _ in 0..130 {
        let mut actions = tick(&mut m, &mut disk);
        if reads_log(&actions) {
            let more = serve(&mut m, &disk, &actions);
            actions.extend(more);
        }
        revised |= actions
            .iter()
            .any(|a| matches!(a, Action::Publish(Notice::Revised { from, .. }) if *from == first));
    }
    assert!(revised, "the node went back over the window");
    assert!(!m.is_void(2, first), "the proof has left its memory");

    let written = disk.log.len();
    let actions = deliver(&mut m, &mut disk, 1, message());
    assert!(voided(&actions).is_empty(), "{actions:?}");
    for _ in 0..200 {
        let actions = tick(&mut m, &mut disk);
        assert!(!reads_log(&actions), "{actions:?}");
    }
    assert_eq!(disk.log.len(), written, "the proof was written again");
}

// REQ: OA-NOD-032
#[test]
fn a_question_for_the_headers_of_a_window_older_than_memory_has_the_node_read_its_log_and_answer_after(
) {
    // Derivation: node 0 of three keeps 6 windows and has adopted 30. Peer 1 asks for the headers
    // of the first window, 24 windows older than the memory: the summaries of that window are in the
    // log only, so the node answers nothing at once and asks its shell for the log at the next
    // tick (`Action::ReadLog`, once, as for any question about a window older than memory),
    // keeps what the log holds, and when the peer asks again answers with the header of every
    // member it holds a summary of for the window (its own and member 2's: two entries). A node
    // that did not read its log would never answer, which is how the test fails if the behaviour
    // is broken.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_keeping(30, 6);
    let ask = || Message::HeadsAsk {
        windows: vec![first],
    };
    let heads = |actions: &[Act]| {
        actions.iter().find_map(|a| match a {
            Action::Send {
                to: 1,
                message: Message::Heads { entries },
            } => Some(entries.len()),
            _ => None,
        })
    };
    let actions = deliver(&mut m, &mut disk, 1, ask());
    assert_eq!(
        heads(&actions),
        None,
        "answered from memory it does not hold"
    );
    let mut read = false;
    for _ in 0..30 {
        let actions = tick(&mut m, &mut disk);
        if reads_log(&actions) {
            read = true;
            serve(&mut m, &disk, &actions);
            break;
        }
    }
    assert!(read, "the node read its log");
    let actions = deliver(&mut m, &mut disk, 1, ask());
    assert_eq!(heads(&actions), Some(2), "{actions:?}");
}

// REQ: OA-NOD-032
#[test]
fn a_search_whose_first_answers_do_not_fit_the_claim_begins_again_before_it_blames_the_peer() {
    // Derivation: node 0 of three holds a claim of peer 1 with its members and another record
    // for the newest window. Peer 1 is revising: its answer to the first question says its record
    // is the node's (not even the window its claim differs in differs), and the next answer is of
    // the record it holds now, which differs from the 23rd window on, with two headers of
    // member 2 for it. A node that blamed the peer for the first answer would say `Notice::Record`
    // and wait 80 ticks; this one asks again (twice at most) and finds the proof, within the
    // ticks it takes to ask three times, and says nothing of the peer.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node(40);
    let peer = Peer::Flaky {
        asked: std::rc::Rc::default(),
        from: first + 22,
        inputs: vec![first + 22],
    };
    let claim = claim_apart(&m, 1);
    deliver(&mut m, &mut disk, 1, claim);
    let mut notices: Vec<Notice> = Vec::new();
    for _ in 0..(SEARCH_AFTER_TICKS + 6) {
        let (_, n) = search_tick(&mut m, &mut disk, &[(1, peer.clone())]);
        notices.extend(n);
    }
    assert!(notices.contains(&Notice::Voided {
        member: 2,
        window: first + 22
    }));
    assert!(!notices.iter().any(|n| matches!(n, Notice::Record { .. })));
}

// REQ: OA-NOD-032
#[test]
fn a_peer_is_not_blamed_for_a_claim_of_a_window_that_left_memory() {
    // Derivation: node 0 of three keeps 6 windows. Peer 1's claim of the oldest of them shows
    // another record, and peer 1 has revised since: every answer it gives is the node's own record.
    // It gives no other claim of that window, which is out of its memory. The search begins
    // `SEARCH_AFTER_TICKS` (3) after the claim and asks three times 3 ticks apart, so its verdict
    // comes 9 ticks after the claim at the earliest, and the node adopts a window every 5: the
    // window of the claim has left memory by then, and the claim says nothing of what the peer holds
    // now. The node drops the claims of such windows every 16 ticks only, so four starts 5 ticks
    // apart are run, of which some have none of those in the search. Blamed, the peer would be
    // said to hold a false record (`Notice::Record`).
    let first = SCENARIO.first_window();
    let mut searched = 0;
    for windows in 30..34 {
        let (mut m, mut disk, mut cutoff) = search_node_keeping(windows, 6);
        let claim = claim_apart_at(&m, 1, first + windows - 6);
        deliver(&mut m, &mut disk, 1, claim);
        for _ in 0..20 {
            let actions = feed(&mut m, cutoff);
            settle(&mut m, &mut disk, actions);
            cutoff += 1;
            for w in m.next_window()..=m.next_window() + 4 {
                if !m.holds_summary(2, w) {
                    let summary = summary_of(w, Vec::new());
                    let tag = authority().sign(2, &summary_bytes(&summary));
                    let message = Message::Summary {
                        member: 2,
                        summary,
                        tag,
                        reply: false,
                    };
                    deliver(&mut m, &mut disk, 2, message);
                }
            }
            // An empty probe has the node hear the peer, as any message of it does.
            let heard = Message::Probe {
                windows: Vec::new(),
            };
            deliver(&mut m, &mut disk, 1, heard);
            let (asked, notices) = search_tick(&mut m, &mut disk, &[(1, Peer::SameEverywhere)]);
            searched += asked.iter().filter(|a| a.1 == "probe").count();
            assert!(
                !notices.iter().any(|n| matches!(n, Notice::Record { .. })),
                "{windows} windows: {notices:?}"
            );
        }
        assert!(m.next_window() > first + windows);
    }
    assert!(searched > 0, "the claim began a search");
}

/// A signed claim of `member` of the comparison lane of `window` as node 0 holds it with a cover
/// of its own member only, whose state is the node's own with `flip` bit flipped.
fn signed_claim_like_own(m: &M, member: usize, window: u64, flip: bool) -> Message<ToyItem> {
    let own = m.own_checkpoint(LaneKind::Compare, window).unwrap().clone();
    let cover = Cover::of_masks(&[0b0001]);
    let mut body = own;
    body.origin = format!("n{member}");
    if flip {
        body.state[0] ^= 1;
    }
    let tag = authority().sign(member, &claim_bytes(LaneKind::Compare, &body, &cover));
    Message::Checkpoint {
        lane: LaneKind::Compare,
        body,
        cover,
        tag,
        reply: false,
    }
}

// REQ: OA-NOD-030
#[test]
fn a_member_shown_to_give_two_claims_is_left_out_of_the_list_a_majority_is_counted_of() {
    // Derivation: four members. Node 0 holds its own checkpoint of the first window, member 1's
    // that agrees with it, member 2's of another state, and two of member 3's with the same
    // cover and other bodies: proof that member 3 gives two claims. It is left out of the list,
    // which is three: two of three hold the node's claim, more than half, and member 2 is
    // named. With member 3 counted
    // (the list four), two of four is half and nobody is named, as with the claim of a member
    // that is simply not heard.
    // (The two claims come in both orders: the node keeps one of them, and either way the list
    // is three.)
    let first = SCENARIO.first_window();
    for order in [[false, true], [true, false]] {
        let mut m = machine_in(0, 4, KEEP_WINDOWS, Bugs::none());
        let mut disk = Disk::default();
        start(&mut m, true, &[], &[]);
        until_frozen(&mut m, &mut disk);
        let mut notices: Vec<Notice> = Vec::new();
        for _ in 0..(ABSENT_NS / (TICK_MS * 1_000_000)) {
            tick(&mut m, &mut disk);
        }
        let claims = [
            (1usize, signed_claim_like_own(&m, 1, first, false)),
            (2, signed_claim_like_own(&m, 2, first, true)),
            (3, signed_claim_like_own(&m, 3, first, order[0])),
            (3, signed_claim_like_own(&m, 3, first, order[1])),
        ];
        for (member, claim) in claims {
            for a in deliver(&mut m, &mut disk, member, claim) {
                if let Action::Publish(n) = a {
                    notices.push(n);
                }
            }
        }
        for _ in 0..3 {
            for a in tick(&mut m, &mut disk) {
                if let Action::Publish(n) = a {
                    notices.push(n);
                }
            }
        }
        assert!(
            notices.iter().any(
                |n| matches!(n, Notice::Compute { member: 2, window, .. } if *window == first)
            ),
            "{order:?}: {notices:?}"
        );
        assert!(!notices
            .iter()
            .any(|n| matches!(n, Notice::Compute { member: 1 | 3, .. })));
    }
}

// REQ: OA-NOD-030
#[test]
fn a_claim_a_peer_passed_on_counts_as_the_member_s_own_when_the_node_cannot_hear_the_member() {
    // Derivation: four members. Node 0 holds its own checkpoint of the first window, member 1's
    // that agrees with it, member 2's of another state, and member 3's, of the same other state,
    // that it never hears itself (the link of the two is down) but that member 1 passes on with
    // member 3's tag on it. Two claims agree (0 and 1) and two differ the same way (2 and 3): a
    // split, which nobody is named for and which the node says (`Split`). A node that took only
    // what members said to it would see member 3 not heard: two of four hold one claim and one the
    // other, a difference said as `Disagree`, with no `Split`. So the test asks for the split, and
    // fails if the relayed claim is left out. (It does not check that the node names nobody
    // for 60 ticks beyond what the majority rule gives, which the test of the list's majority does.)
    let first = SCENARIO.first_window();
    let mut m = machine_in(0, 4, KEEP_WINDOWS, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    let mut notices: Vec<Notice> = Vec::new();
    let run = |m: &mut M, disk: &mut Disk, notices: &mut Vec<Notice>| {
        // Member 3 is not silent to the node: it hears it every tick (a request nobody serves).
        deliver(
            m,
            disk,
            3,
            Message::Request {
                window: first,
                leaves: Vec::new(),
            },
        );
        for a in tick(m, disk) {
            if let Action::Publish(n) = a {
                notices.push(n);
            }
        }
    };
    for _ in 0..(ABSENT_NS / (TICK_MS * 1_000_000)) {
        run(&mut m, &mut disk, &mut notices);
    }
    let one = signed_claim_like_own(&m, 1, first, false);
    let two = signed_claim_like_own(&m, 2, first, true);
    let three = signed_claim_like_own(&m, 3, first, true);
    deliver(&mut m, &mut disk, 1, one);
    deliver(&mut m, &mut disk, 2, two);
    // Member 1 passes member 3's claim on.
    let Message::Checkpoint {
        lane,
        body,
        cover,
        tag,
        ..
    } = three
    else {
        unreachable!()
    };
    deliver(
        &mut m,
        &mut disk,
        1,
        Message::Relay {
            lane,
            body,
            cover,
            tag,
            reply: false,
        },
    );
    for _ in 0..60 {
        run(&mut m, &mut disk, &mut notices);
    }
    assert!(
        !notices
            .iter()
            .any(|n| matches!(n, Notice::Compute { window, .. } if *window == first)),
        "{notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|n| matches!(n, Notice::Split { window, .. } if *window == first)),
        "{notices:?}"
    );
}

// REQ: OA-NOD-030
#[test]
fn a_claim_passed_on_to_a_node_that_heard_none_is_answered_with_the_one_it_came_with() {
    // Derivation: node 0 hears member 3's claim of the first window only from member 1, who
    // sends it with `reply` set: member 1 asks for the claim node 0 heard from member 3 and keeps
    // the claim in its queue of what to pass on until it gets one back. Node 0 heard none (the
    // link to member 3 is down), and answers with the claim that came, not with nothing: a queue
    // that is answered by nothing sends its first entries every tick for ever, ahead of the claims
    // behind them (seed 128: a node was left without the claim of a member it could not hear, for
    // 60 s, and named a member that two others made a split of). With no answer the
    // test fails.
    let first = SCENARIO.first_window();
    let mut m = machine_in(0, 4, KEEP_WINDOWS, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    until_frozen(&mut m, &mut disk);
    for _ in 0..(ABSENT_NS / (TICK_MS * 1_000_000)) {
        tick(&mut m, &mut disk);
    }
    let Message::Checkpoint {
        lane,
        body,
        cover,
        tag,
        ..
    } = signed_claim_like_own(&m, 3, first, true)
    else {
        unreachable!()
    };
    let actions = deliver(
        &mut m,
        &mut disk,
        1,
        Message::Relay {
            lane,
            body: body.clone(),
            cover: cover.clone(),
            tag,
            reply: true,
        },
    );
    let answered = actions.iter().any(|a| {
        matches!(
            a,
            Action::Send {
                to: 1,
                message: Message::Relay { body: b, reply: false, .. },
            } if *b == body
        )
    });
    assert!(answered, "{actions:?}");
}

/// A node of three that keeps `keep` windows, run for `cutoffs` seconds of feed with a tick after
/// each; its two peers give an empty summary of each window as soon as the node has frozen its
/// own, so the frames of a window follow each other in its log; and the disk it wrote.
fn alone(keep: u64, cutoffs: u64) -> (M, Disk) {
    let mut m = machine_of(0, keep, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    let mut given = SCENARIO.first_window();
    for cutoff in 0..cutoffs {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        while m.holds_summary(0, given) {
            for from in [1usize, 2] {
                let summary = summary_of(given, Vec::new());
                deliver(&mut m, &mut disk, from, signed_summary(from, summary));
            }
            given += 1;
        }
        tick(&mut m, &mut disk);
    }
    (m, disk)
}

// REQ: OA-NOD-037
#[test]
fn the_index_of_the_log_gives_whole_frames_of_the_windows_of_each_block_and_joins_neighbours() {
    // Derivation: a node that keeps 4 windows (blocks of 4) adopts about 60 windows alone. For
    // every block, each range the index gives is whole frames (the frames of the range read back
    // with nothing left over), every frame of it is of a window of that block, the ranges of all
    // the blocks do not overlap, and with the claims (indexed apart) and the frames of no window
    // (a batch of the feed) they take the whole log. Ranges that touch are one: the index holds
    // fewer ranges than there are frames of a window.
    let keep = 4;
    let (m, disk) = alone(keep, 300);
    let first = SCENARIO.first_window();
    let (payloads, used, tail) = frames(&disk.log);
    assert_eq!((used, tail), (disk.log.len(), Tail::Clean));
    let mut taken: Vec<(u64, u64, u64)> = Vec::new();
    let mut counted = 0usize;
    let blocks = (m.next_window() - first).div_ceil(keep);
    assert!(blocks >= 10, "{blocks} blocks");
    for block in 0..blocks {
        let window = first + block * keep;
        for (a, b) in m.log_ranges(window) {
            let (inside, used, tail) = frames(&disk.log[a as usize..b as usize]);
            assert_eq!((used as u64, tail), (b - a, Tail::Clean), "block {block}");
            for payload in inside {
                let (w, claim) = oa_node_check::machine::frame_window(payload).unwrap();
                assert!(
                    !claim && (w - first) / keep == block,
                    "block {block} window {w}"
                );
                counted += 1;
            }
            taken.push((a, b, block));
        }
        for (a, b) in m.log_claim_ranges(window) {
            let (inside, _, _) = frames(&disk.log[a as usize..b as usize]);
            assert!(inside
                .iter()
                .all(|p| oa_node_check::machine::frame_window(p).is_some_and(|(_, c)| c)));
            taken.push((a, b, block));
        }
    }
    taken.sort_unstable();
    assert!(taken.windows(2).all(|p| p[0].1 <= p[1].0), "ranges overlap");
    let indexed: u64 = taken.iter().map(|(a, b, _)| b - a).sum();
    let others: u64 = payloads
        .iter()
        .filter(|p| oa_node_check::machine::frame_window(p).is_none())
        .map(|p| (p.len() + 16) as u64)
        .sum();
    assert_eq!(indexed + others, disk.log.len() as u64);
    assert!(
        m.log_index_ranges() < counted,
        "{} ranges for {counted} frames",
        m.log_index_ranges()
    );
}

// REQ: OA-NOD-037
#[test]
fn a_node_that_starts_from_its_log_builds_the_same_index_as_the_one_that_wrote_it() {
    // Derivation: the index is made as frames are written and rebuilt by the replay of the log
    // at a start; a node that restarts on the disk of the first has the same ranges for every
    // window (the batches written are the same too: nothing is cut off).
    let keep = 4;
    let (m, disk) = alone(keep, 300);
    let first = SCENARIO.first_window();
    let mut again = machine_of(0, keep, Bugs::none());
    start(&mut again, false, &disk.log, &disk.marks);
    assert_eq!(again.next_window(), m.next_window());
    for window in first..m.next_window() {
        assert_eq!(
            again.log_ranges(window),
            m.log_ranges(window),
            "window {window}"
        );
        assert_eq!(
            again.log_claim_ranges(window),
            m.log_claim_ranges(window),
            "claims of window {window}"
        );
    }
    assert!(!m.log_ranges(first).is_empty());
}

/// A node that keeps 2 windows and has adopted 40 alone (blocks of 2), and a claim of member 1
/// whose cover says member 2 is void for the first window, that it has made the node read the
/// block of that window for: the node, its disk, and the actions of the tick that asked.
fn asked_for_the_first_block() -> (M, Disk, Vec<Act>) {
    let mut m = machine_of(0, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..40 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
    }
    for _ in 0..50 {
        tick(&mut m, &mut disk);
    }
    let claim = inflated_claim(&m);
    m.handle(Event::Message {
        from: 1,
        message: claim,
    });
    let actions = tick(&mut m, &mut disk);
    assert!(reads_log(&actions), "{actions:?}");
    (m, disk, actions)
}

// REQ: OA-NOD-037
#[test]
fn a_session_reads_the_ranges_of_the_blocks_it_is_asked_about_holds_them_and_lets_them_go() {
    // Derivation: the claim above wants the first window, in block 0. The node asks for the
    // ranges the index gives for that block and for no others, together in the tick; the bytes of
    // them are a small part of the log (it is more than five blocks long). When they have come the
    // node holds the summaries of the block (and says it read: `Deep`), holds that many bytes of
    // its log and no more, and holds nothing of the first window again `DEEP_TICKS` after.
    let (mut m, mut disk, actions) = asked_for_the_first_block();
    let first = SCENARIO.first_window();
    let asked: Vec<(u64, u64)> = actions
        .iter()
        .filter_map(|a| match a {
            Action::ReadLog { offset, len } => Some((*offset, *len)),
            _ => None,
        })
        .collect();
    let block: Vec<(u64, u64)> = m
        .log_ranges(first)
        .into_iter()
        .map(|(a, b)| (a, b - a))
        .collect();
    assert_eq!(asked, block, "only the ranges of block 0");
    let bytes: u64 = asked.iter().map(|(_, len)| len).sum();
    assert!(
        bytes * 5 < disk.log.len() as u64,
        "{bytes} of {}",
        disk.log.len()
    );
    assert!(!m.holds_summary(0, first), "nothing of it is in memory yet");
    let read = serve(&mut m, &disk, &actions);
    assert!(read
        .iter()
        .any(|a| matches!(a, Action::Publish(Notice::Deep { .. }))));
    assert!(m.holds_summary(0, first));
    assert_eq!(m.log_held(), (usize::try_from(bytes).unwrap(), 0, 0));
    for _ in 0..70 {
        tick(&mut m, &mut disk);
    }
    assert!(!m.holds_summary(0, first), "dropped with the session");
    assert_eq!(m.log_held(), (0, 0, 0));
}

// REQ: OA-NOD-037
#[test]
fn a_range_that_comes_cut_or_that_fails_its_check_is_a_damaged_disk_and_not_skipped() {
    // Derivation: of the ranges a read asked for, the first is given cut short (3 bytes missing),
    // another with a bit of it flipped, a third with more than was asked (the bytes of the next
    // frame follow), and the fourth with nothing. Each is a disk that does not give back what it
    // took, and the node says so as at the start of a node (`Phase::Damaged`), once, and holds
    // none of the block; the control, the range given whole, does not.
    let damaged = |actions: &[Act]| {
        actions
            .iter()
            .any(|a| matches!(a, Action::Publish(Notice::Phase(Phase::Damaged))))
    };
    for how in 0..5 {
        let (mut m, disk, actions) = asked_for_the_first_block();
        // The range with the most frames.
        let (offset, len) = actions
            .iter()
            .filter_map(|a| match a {
                Action::ReadLog { offset, len } => Some((*offset, *len)),
                _ => None,
            })
            .max_by_key(|(offset, len)| {
                frames(&disk.log[*offset as usize..(*offset + *len) as usize])
                    .0
                    .len()
            })
            .unwrap();
        let whole = disk.log[offset as usize..(offset + len) as usize].to_vec();
        let given = match how {
            0 => whole[..whole.len() - 3].to_vec(),
            1 => {
                let mut flipped = whole.clone();
                flipped[whole.len() / 2] ^= 0x10;
                flipped
            }
            2 => {
                let mut longer = whole.clone();
                longer.extend_from_slice(&disk.log[(offset + len) as usize..][..40]);
                longer
            }
            3 => Vec::new(),
            _ => whole,
        };
        let seen = m.handle(Event::LogRead {
            offset,
            bytes: given,
        });
        assert_eq!(damaged(&seen), how < 4, "variant {how}: {seen:?}");
        if how < 4 {
            assert_eq!(m.phase(), Phase::Damaged, "variant {how}");
        }
    }
}

// REQ: OA-NOD-037
#[test]
fn a_replay_reads_the_blocks_it_is_about_to_adopt_and_drops_those_it_has_passed() {
    // Derivation: node 0 of three adopts 76 windows alone and keeps 64 (blocks of 64 windows: the
    // first holds windows 0 to 63, the second 64 to 75). A report of member 1 for window 12, the
    // oldest in its memory, has the lane go back to the snapshot at window 0 (the only one behind
    // its memory) and replay 76 windows in a second lane, 2 a tick. Windows 0 to 11 are older than
    // memory: the replay asks for the ranges of block 0 when it stands at window 0 and for no
    // other block (the windows from the twelfth are in memory), reads each range once, holds at
    // most that block, lets it go when it has passed it (at window 64) and holds nothing of the
    // log when the lanes are exchanged.
    let first = SCENARIO.first_window();
    let mut m = machine(Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    for cutoff in 0..385 {
        let x = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, x);
        tick(&mut m, &mut disk);
    }
    for _ in 0..20 {
        tick(&mut m, &mut disk);
    }
    assert_eq!(m.next_window(), first + 76);
    let window = first + 12;
    let item = SCENARIO.fabricated(window, 5, false).unwrap();
    let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
    let mut seen = deliver(&mut m, &mut disk, 1, signed_summary(1, summary));
    seen.extend(deliver(
        &mut m,
        &mut disk,
        1,
        Message::Report {
            window,
            items: vec![item],
        },
    ));
    let block: u64 = m.log_ranges(first).iter().map(|(a, z)| z - a).sum();
    let expected: Vec<(u64, u64)> = m
        .log_ranges(first)
        .iter()
        .map(|(a, z)| (*a, z - a))
        .collect();
    let (mut asked, mut most, mut held_at_end) = (Vec::new(), 0usize, 0usize);
    let mut now = seen;
    for _ in 0..60 {
        while reads_log(&now) {
            for action in &now {
                if let Action::ReadLog { offset, len } = action {
                    asked.push((*offset, *len));
                }
            }
            let served = serve(&mut m, &disk, &now);
            now = settle(&mut m, &mut disk, served);
            most = most.max(m.log_held().1);
        }
        now = tick(&mut m, &mut disk);
        most = most.max(m.log_held().1);
        held_at_end = m.log_held().1;
    }
    assert_eq!(m.revisions(), 1);
    assert_eq!(asked, expected, "the ranges of block 0, once each");
    assert_eq!(
        most as u64, block,
        "the block, and no other, is held while the replay stands in it"
    );
    assert_eq!(
        held_at_end, 0,
        "nothing of the log is held after the exchange"
    );
    assert_eq!(m.log_held(), (0, 0, 0));
}

// REQ: OA-NOD-038
#[test]
fn behind_its_memory_a_node_keeps_one_snapshot_for_each_doubling_of_the_age_and_never_wants_a_dropped_one(
) {
    // Derivation: with 64 windows of memory, the newest 8 windows keep a snapshot each, ages 8 to
    // 63 at steps of 2, 4 and 8 (4 + 4 + 4 = 12 more), and from age 64 one for each doubling:
    // the one multiple of 64 in ages 64 to 127, of 128 in 128 to 255, and so on, to 16384 in
    // 16384 to 32767. A day is 17,280 windows of 5 s: ages up to 17,279 reach the doubling of
    // 16384, which is 9 doublings (2^6 to 2^14), so 8 + 12 + 9 = 29 snapshots, and the start of
    // the lane apart: 30 copies, which the regional engine's 17.7 MB a snapshot makes 531 MB.
    // The count is made here from `snap_kept` as a node calls it.
    let count = |next: u64, keep: u64| (0..next).filter(|w| snap_kept(*w, next, keep)).count();
    assert_eq!(
        count(64, 64),
        8 + 4 + 4 + 4,
        "no window is behind memory yet"
    );
    assert_eq!(count(17_280, 64), 29);
    // The windows kept behind memory: the one multiple of 64 at ages 64 to 127 (window 17152), of
    // 128 at 128 to 255 (17024), 256 (16896), 512 (16384 is the multiple of 512 at ages 512 to
    // 1023: window 16384), 1024 (15360), 2048 (14336), 4096 (12288), 8192 (8192) and, at ages
    // 16384 and over, window 0.
    let behind: Vec<u64> = (0..17_280 - 64)
        .filter(|w| snap_kept(*w, 17_280, 64))
        .collect();
    assert_eq!(
        behind,
        vec![0, 8192, 12_288, 14_336, 15_360, 16_384, 16_896, 17_024, 17_152]
    );
    // What is dropped is never wanted again: a window kept when the node is on `next` was kept on
    // every `next` before it down to the window itself, at every size of memory.
    for keep in [6u64, 8, 64] {
        for next in 1..700u64 {
            for w in 0..next {
                if snap_kept(w, next + 1, keep) {
                    assert!(
                        snap_kept(w, next, keep),
                        "keep {keep} window {w} next {next}"
                    );
                }
            }
        }
    }
}

// REQ: OA-NOD-038
#[test]
fn a_node_holds_the_snapshots_snap_kept_gives_for_its_age_and_its_oldest_is_far_behind_memory() {
    // Derivation: a node that keeps 6 windows has adopted 59. Its snapshots are those `snap_kept`
    // keeps for the age they have now, in windows counted from the first: the newest seven (ages
    // 0 to 6, windows 52 to 58) and behind its memory one for each doubling of the age (window 48
    // at age 10, a multiple of 8; 32 at age 26, of 16; 0 at age 58, of 32): [0, 32, 48, 52 to
    // 58]. It holds those the rule gives and no others, and the oldest, window 0, is far behind the 6
    // windows of memory, which is what lets a revision of an old window start near it.
    let keep = 6;
    let (m, _) = alone(keep, 300);
    let first = SCENARIO.first_window();
    let next = m.next_window() - first;
    let held: Vec<u64> = m.snapshot_windows().iter().map(|w| w - first).collect();
    let rule: Vec<u64> = (0..next).filter(|w| snap_kept(*w, next, keep)).collect();
    assert_eq!(held, rule, "at {next}");
    let oldest = held.iter().copied().min().unwrap();
    assert!(oldest + 2 * keep < next, "{held:?} at {next}");
    assert_eq!(held, vec![0, 32, 48, 52, 53, 54, 55, 56, 57, 58]);
}

/// The proof that member 2 signed two summaries of `window`.
fn proof_against_2(window: u64) -> Message<ToyItem> {
    proof_against(2, window)
}

/// The proof that `member` signed two summaries of `window`.
fn proof_against(member: usize, window: u64) -> Message<ToyItem> {
    let header = |inputs: u8| {
        let header = oa_node_check::machine::SummaryHeader {
            window,
            count: 3,
            inputs: [inputs; 32],
        };
        let tag = authority().sign(member, &header_bytes(&header));
        SignedHeader { header, tag }
    };
    Message::Void {
        member,
        window,
        proof: oa_node_check::machine::Proof::Two {
            a: header(1),
            b: header(2),
        },
    }
}

/// Whether the node's record has member 2 void in a window.
fn void_in_record(m: &M, window: u64) -> bool {
    let at = window - SCENARIO.first_window();
    m.cover().get(at).unwrap_or_default().void & 0b100 != 0
}

fn sessions(actions: &[Act]) -> usize {
    actions
        .iter()
        .filter(|a| matches!(a, Action::Publish(Notice::Deep { .. })))
        .count()
}

/// A tick with every range of the log the node asks for given, but for those of the first block when
/// `keep` holds: they are put there.
fn tick_keeping(
    m: &mut M,
    disk: &mut Disk,
    mut keep: Option<&mut Vec<Act>>,
    mut now: Vec<Act>,
) -> Vec<Act> {
    let first = SCENARIO.first_window();
    now.extend(tick(m, disk));
    let mut all = now.clone();
    while reads_log(&now) {
        let block = m.log_ranges(first);
        let (mine, others): (Vec<Act>, Vec<Act>) = now.into_iter().partition(|a| {
            matches!(a, Action::ReadLog { offset, .. }
                if block.iter().any(|(from, to)| (*from..*to).contains(offset)))
        });
        let mut give = others;
        match keep.as_deref_mut() {
            Some(kept) => kept.extend(mine),
            None => give.extend(mine),
        }
        let served = serve(m, disk, &give);
        now = settle(m, disk, served);
        all.extend(now.clone());
    }
    all
}

/// What a node goes on from when a revision ends while the first block of its log is on its way.
/// Node 0 of three keeps 6 windows (blocks of 6) and has adopted 70. `given`: member 1 gave a report of
/// windows 2 and 3 when 8 were adopted, so the first block has a range with their first sets and a
/// later one with the newer; the revision takes the report of window 2 out, and window 3 is
/// replayed as it was. Otherwise it gave that of window 3 only, and the revision takes its report
/// of window 2 in. The replay is over the first block, a session has let that block go for others and
/// asks for it again, and then the revision ends. The ranges of the block come `before` of them
/// before that and the others after, from the oldest or `back`wards. Then a proof takes the
/// report of member 1 out of window 3 (or 2): the lane has to go back, and ends with the
/// record of a node that never had a report of member 1. Member 2 hands everything over: the node
/// audits a peer it hears again after a silence longer than its memory before it goes back. Returns how many ranges the session asked for.
fn a_revision_ends_while_the_block_is_read(given: bool, before: usize, back: bool) -> usize {
    let first = SCENARIO.first_window();
    let (changed, last) = (first + 2, first + if given { 3 } else { 2 });
    let what = format!("given {given}, {before} before, backwards {back}");
    let (mut m, mut disk, mut cutoff) = search_node_keeping(8, 6);
    if given {
        give_a_report(&mut m, &mut disk, 2, changed);
    }
    give_a_report(&mut m, &mut disk, 2, first + 3);
    for _ in 0..30 {
        tick_read(&mut m, &mut disk);
    }
    let taken = |m: &M, at: u64| m.cover().get(at).unwrap().present & 0b10 != 0;
    assert!(taken(&m, 3) && taken(&m, 2) == given, "{what}");
    adopt_to(&mut m, &mut disk, first + 70, &mut cutoff);
    let heads = |windows: Vec<u64>| Message::HeadsAsk { windows };
    if given {
        deliver_read(&mut m, &mut disk, 2, proof_against(1, changed));
    } else {
        while !m.holds_summary(0, first) {
            deliver(&mut m, &mut disk, 2, heads(vec![first]));
            tick_read(&mut m, &mut disk);
        }
        give_a_report(&mut m, &mut disk, 2, changed);
    }
    let others: Vec<u64> = (1..=4).map(|block| first + 6 * block).collect();
    let (mut held, mut ranges) = (false, Vec::<Act>::new());
    let mut kept: Vec<Act> = Vec::new();
    let mut ended = false;
    for _ in 0..DEEP_TICKS {
        let has = m.holds_summary(0, first);
        // From when the session asks for it again, though a first range shows some of it.
        let gone = !ranges.is_empty() || (held && !has);
        held |= has;
        let ask = if gone { vec![first] } else { others.clone() };
        let now = deliver(&mut m, &mut disk, 2, heads(ask));
        let actions = tick_keeping(&mut m, &mut disk, gone.then_some(&mut kept), now);
        ended = !revisions(&actions).is_empty();
        if ended {
            break;
        }
        if ranges.is_empty() && !kept.is_empty() {
            ranges = std::mem::take(&mut kept);
            if back {
                ranges.reverse();
            }
            for range in ranges.iter().take(before) {
                let served = serve(&mut m, &disk, std::slice::from_ref(range));
                let more = settle(&mut m, &mut disk, served);
                assert!(!reads_log(&more), "{what}");
            }
        }
    }
    assert!(ended && !ranges.is_empty(), "{what}: {ranges:?}");
    assert!(
        !kept.is_empty(),
        "{what}: the new set is read with the block"
    );
    let mut rest: Vec<Act> = ranges.iter().skip(before).cloned().collect();
    if back {
        rest.splice(0..0, kept);
    } else {
        rest.extend(kept);
    }
    let served = serve(&mut m, &disk, &rest);
    let more = settle(&mut m, &mut disk, served);
    read_all(&mut m, &mut disk, more);
    assert!(m.holds_summary(0, first), "{what}: the session is open");
    if !given {
        // The report the revision took in was let go with the block; the read brings it back.
        let item = SCENARIO.fabricated(changed, 5, false).unwrap();
        let leaves = vec![<ToyEngine as Engine>::leaf(&item)];
        let window = changed;
        let asked = deliver(&mut m, &mut disk, 2, Message::Request { window, leaves });
        let gives = |a: &Act| {
            matches!(a, Action::Send { to: 2, message: Message::Report { items, .. } }
                if *items == [item])
        };
        assert!(asked.iter().any(gives), "{what}: {asked:?}");
    }

    let mut actions = deliver_read(&mut m, &mut disk, 2, proof_against(1, last));
    for _ in 0..50 {
        actions.extend(tick_read(&mut m, &mut disk));
    }
    let replayed = revisions(&actions);
    assert!(
        replayed.first().is_some_and(|n| *n > 0),
        "{what}: the change of the set was taken for none: {replayed:?}"
    );
    if !given {
        deliver_read(&mut m, &mut disk, 2, proof_against(1, first + 3));
        for _ in 0..150 {
            tick_read(&mut m, &mut disk);
        }
    }
    assert_eq!(newest_record(&m), record_without_member_1(&m), "{what}");
    ranges.len()
}

/// The size, root and inputs of the node's checkpoint of its newest window.
fn newest_record(m: &M) -> (u64, [u8; 32], [u8; 32]) {
    let newest = m.next_window() - 1;
    let body = m.own_checkpoint(LaneKind::Compare, newest).unwrap();
    (body.size, body.root, body.inputs)
}

/// The same of a node that adopted as many windows and never had a summary of member 1.
fn record_without_member_1(m: &M) -> (u64, [u8; 32], [u8; 32]) {
    let windows = m.next_window() - SCENARIO.first_window();
    newest_record(&search_node_keeping(windows, 6).0)
}

// REQ: OA-NOD-023
#[test]
fn the_newest_set_of_a_window_stays_in_whatever_order_the_ranges_of_its_block_come() {
    // Derivation: the revision writes no new set of window 3, which it only replays. A node that
    // then drops the newest set it has read of it, because it holds the block no more, takes the older
    // one when its range comes last, sees no change when the proof takes the report out, and
    // keeps a record no other node has.
    for back in [false, true] {
        let ranges = a_revision_ends_while_the_block_is_read(true, 0, back);
        assert!(ranges >= 2, "{ranges} ranges");
        for before in 1..ranges {
            a_revision_ends_while_the_block_is_read(true, before, back);
        }
    }
}

// REQ: OA-NOD-023
#[test]
fn a_set_kept_from_memory_while_its_block_is_read_gives_way_to_the_one_a_revision_writes() {
    // Derivation: what seeds 26207371 and 26304473 did, on one node. Node 0 of three keeps 6 windows
    // and has adopted 8, so windows 2 to 7 are in memory and the block of windows 0 to 5 is partly
    // older. Peer 2 asks for the first window: the block is asked of the log, and is on its way to
    // the end. Member 1 gives a report of window 2; the replay goes on in the second lane while more
    // windows are adopted, and window 2 leaves memory with its set kept, since its block is being
    // read. The revision ends and writes the newer set. Then the ranges come, and the proof
    // against member 1 takes the report out again. A node that went on with the set kept from
    // memory, which has no place in the log and so counted as the newest, saw no change and kept
    // the record with the report.
    let first = SCENARIO.first_window();
    for back in [false, true] {
        let (mut m, mut disk, mut cutoff) = search_node_keeping(8, 6);
        let mut kept: Vec<Act> = Vec::new();
        for _ in 0..30 {
            let windows = vec![first];
            let now = deliver(&mut m, &mut disk, 2, Message::HeadsAsk { windows });
            tick_keeping(&mut m, &mut disk, Some(&mut kept), now);
            if !kept.is_empty() {
                break;
            }
        }
        let asked = kept.len();
        assert!(asked > 0, "the block is asked for");
        give_a_report(&mut m, &mut disk, 2, first + 2);
        assert_eq!(m.revisions(), 0, "it goes on in the second lane");
        let last = cutoff + 60;
        while m.next_window() < first + 16 {
            let actions = feed(&mut m, cutoff);
            let mut now = settle(&mut m, &mut disk, actions);
            // Both members' summaries are in, so no window waits for a tick.
            for w in m.next_window()..=m.next_window() + 4 {
                for member in [1, 2] {
                    if !m.holds_summary(member, w) {
                        let summary = signed_summary(member, summary_of(w, Vec::new()));
                        now.extend(deliver(&mut m, &mut disk, member, summary));
                    }
                }
            }
            assert!(revisions(&now).is_empty(), "the replay is over too soon");
            cutoff += 1;
            assert!(cutoff < last, "{} windows", m.next_window() - first);
        }
        for _ in 0..20 {
            tick_keeping(&mut m, &mut disk, Some(&mut kept), Vec::new());
        }
        assert_eq!(m.revisions(), 1);
        assert_eq!(kept.len(), asked + 1, "the new set is read with the block");
        if back {
            kept.reverse();
        }
        let served = serve(&mut m, &disk, &kept);
        let more = settle(&mut m, &mut disk, served);
        read_all(&mut m, &mut disk, more);
        assert!(m.holds_summary(0, first), "the session is open");
        let mut actions = deliver_read(&mut m, &mut disk, 2, proof_against(1, first + 2));
        for _ in 0..30 {
            actions.extend(tick_read(&mut m, &mut disk));
        }
        let replayed = revisions(&actions);
        assert!(replayed.first().is_some_and(|n| *n > 0), "{replayed:?}");
        assert_eq!(newest_record(&m), record_without_member_1(&m));
    }
}

// REQ: OA-NOD-023
#[test]
fn a_set_written_while_the_block_of_its_window_is_on_its_way_is_newer_than_all_that_comes() {
    // Derivation: the revision writes a newer set of window 2, with the report of member 1, while the
    // block is on its way. A node that goes on from a set of before it, whether it had read
    // that already or reads it after, sees no change when the proof takes the report out again.
    for back in [false, true] {
        let ranges = a_revision_ends_while_the_block_is_read(false, 0, back);
        for before in 1..ranges {
            a_revision_ends_while_the_block_is_read(false, before, back);
        }
    }
}

// REQ: OA-NOD-037
#[test]
fn an_open_session_reads_a_block_it_let_go_again_when_a_proof_wants_it() {
    // Derivation: node 0 of three keeps 2 windows (blocks of 2) and has adopted 30. Peer 1 asks
    // for the headers of a window in each of blocks 0 to 5, one after another: a session holds 4
    // blocks, so for the last two it lets blocks 0 and 1 go, each once it has held it for
    // `SESSION_STAY` ticks. All of them are answered in the one session, and it never holds more
    // than 4. Then the proof against member 2 comes for the first window, in block 0: the
    // session, which has more than 30 of its 60 ticks left, reads the block again and the node
    // goes back over the window: 15 ticks at 2 windows a tick, and `SESSION_STAY` and 2 to have
    // the block. A session that only went on to newer blocks left the proof for the next one, 80
    // ticks after this began, and the node searched for no difference meanwhile (seed 24016791).
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_keeping(30, 2);
    let mut seen = Vec::new();
    let mut ticks = 0;
    for block in 0..6 {
        let windows = vec![first + 2 * block];
        let mut answered = false;
        while !answered {
            let ask = Message::HeadsAsk {
                windows: windows.clone(),
            };
            answered = deliver(&mut m, &mut disk, 1, ask).iter().any(|a| {
                matches!(
                    a,
                    Action::Send {
                        message: Message::Heads { .. },
                        ..
                    }
                )
            });
            seen.extend(tick_read(&mut m, &mut disk));
            ticks += 1;
            assert!(ticks < 30, "block {block} was not read");
        }
    }
    assert_eq!(sessions(&seen), 1);
    assert!(!m.holds_summary(0, first), "block 0 was let go");
    deliver(&mut m, &mut disk, 1, proof_against_2(first));
    for _ in 0..15 + SESSION_STAY + 2 {
        seen.extend(tick_read(&mut m, &mut disk));
        ticks += 1;
    }
    assert!(ticks < DEEP_TICKS, "the session is the same: {ticks} ticks");
    assert_eq!(sessions(&seen), 1);
    assert!(void_in_record(&m, first), "member 2 is void in the record");
}

// REQ: OA-NOD-032, OA-NOD-037
#[test]
fn a_search_over_more_blocks_than_a_session_holds_asks_for_them_one_block_at_a_time() {
    // Derivation: node 0 of three keeps 2 windows (blocks of 2) and has adopted 30. The record of
    // peer 1 differs from the first window on, and its inputs differ in seven windows of as many
    // blocks, all older than memory, for each of which it holds another header of member 2. A
    // session holds 4 blocks, so the seven are never in memory at once: asked for together they
    // never were, and the search ended with nothing. Asked for a block at a time, each is
    // answered, and member 2 is void in all seven in one session (60 ticks).
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_keeping(30, 2);
    let differ: Vec<u64> = (0..7).map(|k| first + 4 * k).collect();
    let peer = Peer::Diverged {
        from: first,
        inputs: differ.clone(),
    };
    let claim = claim_apart(&m, 1);
    let mut void: BTreeSet<u64> = BTreeSet::new();
    for _ in 0..60 {
        deliver(&mut m, &mut disk, 1, claim.clone());
        let mut actions = tick_read(&mut m, &mut disk);
        while !actions.is_empty() {
            void.extend(voided(&actions).iter().map(|(_, w)| *w));
            let mut next = Vec::new();
            for action in &actions {
                if let Action::Send { to: 1, message } = action {
                    if let Message::HeadsAsk { windows } = message {
                        let block = |w: &u64| (w - first) / 2;
                        assert!(windows.iter().all(|w| block(w) == block(&windows[0])));
                    }
                    if let Some(reply) = answer(&m, &peer, message) {
                        next.extend(deliver(&mut m, &mut disk, 1, reply));
                    }
                }
            }
            actions = next;
        }
    }
    assert_eq!(void.into_iter().collect::<Vec<_>>(), differ);
}

// REQ: OA-NOD-032
#[test]
fn a_proof_that_waits_for_a_read_is_not_forgotten_by_a_revision_of_another_window() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 30. Peer 1 asks for the headers
    // of the first window, the node reads its log and holds it for `DEEP_TICKS`, and then reads
    // no more for `DEEP_COOLDOWN` (20) ticks. At the start of those the proof against member 2
    // for the first window comes: it is written to the log, and its copy in memory goes within
    // 16 ticks, as the window is in no block the node holds. 17 ticks on, a proof for the newest
    // window comes and the node revises that window, in memory. The first window is still owed:
    // the same proof, come again, is not a new one, and when the wait is over the node reads its
    // log and makes member 2 void in its record. One that looked for the proofs left to take in
    // among those in memory found none, thought the revision of the newest window had taken in
    // all, and never went back.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node_keeping(30, 6);
    let windows = vec![first];
    deliver(&mut m, &mut disk, 1, Message::HeadsAsk { windows });
    let mut ticks = 0;
    while !m.holds_summary(0, first) {
        tick_read(&mut m, &mut disk);
        ticks += 1;
        assert!(ticks < 30);
    }
    while m.holds_summary(0, first) {
        tick_read(&mut m, &mut disk);
        ticks += 1;
        assert!(ticks < 100);
    }
    let made = deliver(&mut m, &mut disk, 1, proof_against_2(first));
    assert_eq!(voided(&made), vec![(2, first)]);
    for _ in 0..17 {
        let actions = tick_read(&mut m, &mut disk);
        assert_eq!(sessions(&actions), 0, "the wait is not over");
    }
    assert!(!m.is_void(2, first), "the copy in memory is gone");
    let newest = m.next_window() - 1;
    deliver(&mut m, &mut disk, 1, proof_against_2(newest));
    tick_read(&mut m, &mut disk);
    assert!(void_in_record(&m, newest));
    assert!(!void_in_record(&m, first));
    let again = deliver(&mut m, &mut disk, 1, proof_against_2(first));
    assert!(voided(&again).is_empty(), "the proof is in the log already");
    for _ in 0..30 {
        tick_read(&mut m, &mut disk);
    }
    assert!(void_in_record(&m, first), "the node went back for it");
}

// REQ: OA-NOD-032
#[test]
fn an_answer_of_headers_for_windows_not_asked_is_left_and_the_answer_to_the_question_is_taken() {
    // Derivation: the search of the test that narrows a difference to its first window, with
    // the inputs of the 23rd and the 25th windows different: the node asks for the headers of
    // those two. Before the peer's answer, a copy of an answer to an earlier question comes, with
    // a header of member 2 for the 24th window, which was not asked. It is not the answer: the
    // node keeps waiting, and when the answer comes member 2 is void in both windows. A node
    // that took the copy for the answer went on with the question answered, dropped the real
    // answer when it came, and found no proof.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _) = search_node(40);
    let from = first + 22;
    let peer = Peer::Diverged {
        from,
        inputs: vec![from, from + 2],
    };
    let claim = claim_apart(&m, 1);
    deliver(&mut m, &mut disk, 1, claim);
    let mut heads: Option<Message<ToyItem>> = None;
    for _ in 0..(SEARCH_AFTER_TICKS + 4) {
        let mut actions = tick(&mut m, &mut disk);
        while !actions.is_empty() {
            let mut next = Vec::new();
            for action in &actions {
                if let Action::Send { to: 1, message } = action {
                    match message {
                        Message::Probe { .. } => {
                            if let Some(reply) = answer(&m, &peer, message) {
                                next.extend(deliver(&mut m, &mut disk, 1, reply));
                            }
                        }
                        Message::HeadsAsk { .. } => heads = Some(message.clone()),
                        _ => {}
                    }
                }
            }
            actions = next;
        }
        if heads.is_some() {
            break;
        }
    }
    let heads = heads.expect("the node asked for headers");
    let header = oa_node_check::machine::SummaryHeader {
        window: from + 1,
        count: 3,
        inputs: [9; 32],
    };
    let tag = authority().sign(2, &header_bytes(&header));
    let stray = Message::Heads {
        entries: vec![(2, SignedHeader { header, tag })],
    };
    let seen = deliver(&mut m, &mut disk, 1, stray);
    assert!(voided(&seen).is_empty(), "{seen:?}");
    let reply = answer(&m, &peer, &heads).unwrap();
    let seen = deliver(&mut m, &mut disk, 1, reply);
    let mut void: Vec<u64> = voided(&seen).iter().map(|(_, w)| *w).collect();
    void.sort_unstable();
    assert_eq!(void, vec![from, from + 2]);
}

// REQ: OA-NOD-022, OA-NOD-035
#[test]
fn a_late_summary_whose_reports_come_as_its_window_leaves_memory_is_still_taken_in() {
    // Derivation: node 0 of three keeps 6 windows and has adopted 30. Member 1 gives a summary
    // of one report for the oldest window in memory, and not the report. While the node waits
    // for it, two more windows are adopted, so the window is two older than the memory. Then the
    // report comes: the node has kept the window (a late window is held for the windows that
    // become ready in the wait for its member, `ABSENT_NS`, and a replay, 3 for the toy) and
    // takes member 1 in. A node that let the window go with the horizon dropped the report and
    // the summary with it, and only a read of its log, long after, found them again (seed
    // 25016934, where the reports were held up by a partition).
    let first = SCENARIO.first_window();
    let (mut m, mut disk, mut cutoff) = search_node_keeping(30, 6);
    let window = m.next_window() - 6;
    let item = SCENARIO.fabricated(window, 5, false).unwrap();
    let summary = summary_of(window, vec![<ToyEngine as Engine>::leaf(&item)]);
    deliver(&mut m, &mut disk, 1, signed_summary(1, summary));
    let target = m.next_window() + 2;
    while m.next_window() < target {
        let actions = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, actions);
        for w in m.next_window()..=m.next_window() + 4 {
            if !m.holds_summary(2, w) {
                deliver(
                    &mut m,
                    &mut disk,
                    2,
                    signed_summary(2, summary_of(w, Vec::new())),
                );
            }
        }
        tick(&mut m, &mut disk);
        cutoff += 1;
    }
    assert!(
        window + 6 < m.next_window(),
        "the window is older than the memory"
    );
    let items = vec![item];
    deliver(&mut m, &mut disk, 1, Message::Report { window, items });
    for _ in 0..4 {
        tick(&mut m, &mut disk);
    }
    let cell = m.cover().get(window - first).unwrap_or_default();
    assert_eq!(cell.present & 0b010, 0b010, "member 1 is in the window");
}

// ---- the audit by block digests (OA-NOD-040) ----

/// Two nodes of three members (the third only gives each an empty summary of every window), each
/// with its disk, joined by a link that the test opens and shuts. Blocks are of two windows.
struct Pair {
    m: [M; 2],
    d: [Disk; 2],
    cutoff: u64,
    notices: Vec<(u64, usize, Notice)>,
    now: u64,
    sent: Vec<(usize, Message<ToyItem>)>,
    /// The window of the claim of node 1 that node 0 is given changed (and signed again).
    tamper: Option<u64>,
}

/// The windows a block of the pair holds.
const PAIR_KEEP: u64 = 2;

impl Pair {
    fn new() -> Self {
        Self::with(Bugs::none())
    }

    fn with(bugs: Bugs) -> Self {
        let mut p = Self {
            m: [
                machine_in(0, 3, PAIR_KEEP, bugs),
                machine_in(1, 3, PAIR_KEEP, bugs),
            ],
            d: [Disk::default(), Disk::default()],
            cutoff: 0,
            notices: Vec::new(),
            now: 0,
            sent: Vec::new(),
            tamper: None,
        };
        for i in 0..2 {
            start(&mut p.m[i], true, &[], &[]);
        }
        p
    }

    /// Carries out what node `from` asked, and what the other asks in answer, while the link is
    /// open: sends to the other node are delivered, reads of the log served.
    fn carry(&mut self, from: usize, actions: Vec<Act>, link: bool) {
        let mut queue: Vec<(usize, Act)> = actions.into_iter().map(|a| (from, a)).collect();
        while let Some((node, action)) = queue.pop() {
            match action {
                Action::Send { to, mut message } if to < 2 => {
                    if let (
                        1,
                        Message::Checkpoint {
                            lane,
                            body,
                            cover,
                            tag,
                            ..
                        },
                    ) = (node, &mut message)
                    {
                        if *lane == LaneKind::Compare && Some(body.window.number) == self.tamper {
                            body.state[0] ^= 1;
                            *tag = authority().sign(1, &claim_bytes(*lane, body, cover));
                        }
                    }
                    self.sent.push((node, message.clone()));
                    if link {
                        let acts = deliver(&mut self.m[to], &mut self.d[to], node, message);
                        queue.extend(acts.into_iter().map(|a| (to, a)));
                    }
                }
                Action::ReadLog { offset, len } => {
                    let acts = serve(
                        &mut self.m[node],
                        &self.d[node],
                        &[Action::ReadLog { offset, len }],
                    );
                    let acts = settle(&mut self.m[node], &mut self.d[node], acts);
                    queue.extend(acts.into_iter().map(|a| (node, a)));
                }
                Action::Publish(notice) => self.notices.push((self.now, node, notice)),
                _ => {}
            }
        }
    }

    /// One second: both nodes get the cutoff, the third member's empty summaries and a tick.
    fn step(&mut self, link: bool) {
        for i in 0..2 {
            let actions = feed(&mut self.m[i], self.cutoff);
            let actions = settle(&mut self.m[i], &mut self.d[i], actions);
            self.carry(i, actions, link);
            for w in self.m[i].next_window()..=self.m[i].next_window() + 4 {
                if !self.m[i].holds_summary(2, w) {
                    let message = signed_summary(2, summary_of(w, Vec::new()));
                    let actions = deliver(&mut self.m[i], &mut self.d[i], 2, message);
                    self.carry(i, actions, link);
                }
            }
        }
        for i in 0..2 {
            let actions = tick_read(&mut self.m[i], &mut self.d[i]);
            self.carry(i, actions, link);
        }
        self.cutoff += 1;
        self.now += 1;
    }

    fn run(&mut self, steps: u64, link: bool) {
        for _ in 0..steps {
            self.step(link);
        }
    }

    /// A claim of member 2 for the newest window both nodes adopted, made for node `to`: with the
    /// cover of the window and, if `flip`, another state.
    fn claim_of_2(&self, flip: bool) -> (u64, Message<ToyItem>) {
        let window = self.m[0].next_window().min(self.m[1].next_window()) - 1;
        let mut body = self.m[0]
            .own_checkpoint(LaneKind::Compare, window)
            .unwrap()
            .clone();
        body.origin = "n2".to_string();
        if flip {
            body.state[0] ^= 1;
        }
        let index = usize::try_from(window - SCENARIO.first_window()).unwrap();
        let cover = self.m[0].cover().prefix(index as u64 + 1);
        let tag = authority().sign(2, &claim_bytes(LaneKind::Compare, &body, &cover));
        (
            window,
            Message::Checkpoint {
                lane: LaneKind::Compare,
                body,
                cover,
                tag,
                reply: false,
            },
        )
    }
}

// REQ: OA-NOD-040
#[test]
fn the_digests_of_a_block_are_the_same_at_two_nodes_that_hold_the_same_claims() {
    // Derivation: two nodes of three members keep 2 windows (blocks of 2) and run 40 windows
    // with the link whole, so each logs the claims of the other, and of the third nobody. When a
    // block has left memory each node has two digests of it: the hash of the inputs of its windows
    // and the hash of the claims its log holds of them, its own final claim counting as its claim
    // (the peer holds it of it). Both are the same at the two nodes for every block. Left out of the
    // digest, the node's own claim would make every claims digest differ from the peer's.
    // The bytes are 64 for each block.
    let mut p = Pair::new();
    p.run(200, true);
    let blocks = p.m[0].digested_blocks().min(p.m[1].digested_blocks());
    assert!(blocks >= 10, "{blocks} blocks");
    for b in 0..blocks {
        assert_eq!(p.m[0].digest_of(b), p.m[1].digest_of(b), "block {b}");
        assert_ne!(p.m[0].digest_of(b).unwrap().claims, [0; 32]);
    }
    assert_eq!(
        p.m[0].digest_bytes(),
        64 * usize::try_from(p.m[0].digested_blocks()).unwrap()
    );
    assert_eq!(AUDIT_BLOCKS * BLOCK_DIGEST_BYTES as u64, 17_280);
    // A node that starts from its log has the digests it had.
    let log = p.d[0].log.clone();
    let marks = p.d[0].marks.clone();
    let mut again = machine_in(0, 3, PAIR_KEEP, Bugs::none());
    start(&mut again, false, &log, &marks);
    for b in 0..p.m[0].digested_blocks() {
        assert_eq!(
            again.digest_of(b),
            p.m[0].digest_of(b),
            "restart, block {b}"
        );
    }
}

// REQ: OA-NOD-044
#[test]
fn a_peer_answers_asks_for_digests_from_the_bucket_of_answered_bytes_and_then_leaves_them() {
    // Derivation: a node with 14 or more blocks digested answers an ask for digests with 64
    // bytes a block, taken from the bucket of what the asker may make it answer
    // (`ANSWER_BURST_BYTES`, 1,048,576, filled a little each tick and not at all inside this
    // test, which gives no tick). The asks are of every block it has, so each answer is
    // `blocks * 64` bytes: the node answers as many asks as the bucket pays for and no more, and
    // answers none to a peer whose bucket it has emptied while another peer's is whole.
    let mut p = Pair::new();
    p.run(200, true);
    let blocks = p.m[0].digested_blocks();
    assert!(blocks >= 10, "{blocks} blocks");
    let cost = usize::try_from(blocks).unwrap() * BLOCK_DIGEST_BYTES;
    let ask = Message::DigestAsk {
        first: 0,
        count: u32::try_from(blocks).unwrap(),
    };
    let mut answered = 0usize;
    for _ in 0..(ANSWER_BURST_BYTES / cost + 20) {
        let actions = deliver(&mut p.m[0], &mut p.d[0], 1, ask.clone());
        answered += actions
            .iter()
            .filter(|a| {
                matches!(
                    a,
                    Action::Send {
                        to: 1,
                        message: Message::Digests { .. }
                    }
                )
            })
            .count();
    }
    assert_eq!(
        answered,
        ANSWER_BURST_BYTES / cost,
        "{cost} bytes an answer"
    );
    let actions = deliver(&mut p.m[0], &mut p.d[0], 2, ask);
    assert!(actions.iter().any(|a| matches!(
        a,
        Action::Send {
            to: 2,
            message: Message::Digests { .. }
        }
    )));
}

// REQ: OA-NOD-040
#[test]
fn a_node_keeps_the_digests_of_the_last_seven_days_and_a_peer_asked_for_older_ones_answers_from_the_oldest_it_holds(
) {
    // Derivation: two nodes keep 2 windows (blocks of 2) and run until each has made more blocks
    // than `DIGEST_KEEP_BLOCKS` (1,890, seven days of 270) and 20 more, 3,840 windows. The
    // digests held are the last 1,890 blocks (64 bytes each), the older are let go, and the two
    // still hold the same digests for every block they hold. Asked for the digests of 100
    // blocks from block 0, node 0 answers from the oldest it holds, with none of the older: it
    // does not hold them. Asked for blocks that are all older, it answers with none, from the
    // oldest held. Without the prune it holds every block and answers from block 0.
    let mut p = Pair::new();
    let want = DIGEST_KEEP_BLOCKS + 20;
    while p.m[0].digested_blocks().min(p.m[1].digested_blocks()) < want {
        p.run(1000, true);
    }
    let made = p.m[0].digested_blocks();
    let oldest = made - DIGEST_KEEP_BLOCKS;
    assert_eq!(
        p.m[0].digest_bytes(),
        usize::try_from(DIGEST_KEEP_BLOCKS).unwrap() * BLOCK_DIGEST_BYTES
    );
    assert!(p.m[0].digest_of(oldest - 1).is_none());
    assert!(p.m[0].digest_of(oldest).is_some());
    assert_eq!(p.m[0].digest_of(oldest), p.m[1].digest_of(oldest));
    let answer_of = |p: &mut Pair, first: u64, count: u32| {
        let actions = deliver(
            &mut p.m[0],
            &mut p.d[0],
            1,
            Message::DigestAsk { first, count },
        );
        actions
            .into_iter()
            .find_map(|a| match a {
                Action::Send {
                    to: 1,
                    message: Message::Digests { first, entries },
                } => Some((first, entries.len())),
                _ => None,
            })
            .expect("an answer")
    };
    assert_eq!(answer_of(&mut p, 0, 100), (100, 0));
    assert_eq!(
        answer_of(&mut p, oldest - 10, 100),
        (oldest, 90),
        "from the oldest held, to the end of the asked"
    );
    assert_eq!(answer_of(&mut p, oldest, 5), (oldest, 5));
}

// REQ: OA-NOD-041
#[test]
fn an_answer_that_begins_after_the_blocks_asked_for_ends_the_audit_with_nothing_found_and_no_wait()
{
    // Derivation: node 0 has adopted 30 windows and heard peer 1 again after 40 s of silence,
    // and asks for the digests of blocks from `first`. The peer answers that it holds none
    // before `first + 3` (older than the digests it keeps), and the three that follow equal the
    // node's. The audit leaves the three, compares the rest, ends and the node waits for the
    // peer not at all: the blocks left are not blind any more and nothing is asked for them
    // again. An answer that begins before the first block asked, or after the last, is left.
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    deliver(
        &mut m,
        &mut disk,
        1,
        Message::Probe {
            windows: Vec::new(),
        },
    );
    let ask = digest_ask(&mut m, &mut disk);
    let Message::DigestAsk { first, count } = ask.clone() else {
        panic!("{ask:?}");
    };
    assert!(count >= 5, "{ask:?}");
    let same = digests_apart(&m, &ask, u64::MAX, false);
    let Message::Digests { entries, .. } = same else {
        panic!();
    };
    let late = Message::Digests {
        first: first + 3,
        entries: entries[3..].to_vec(),
    };
    for stray in [
        Message::Digests {
            first: first.wrapping_sub(1),
            entries: entries.clone(),
        },
        Message::Digests {
            first: first + u64::from(count) + 1,
            entries: Vec::new(),
        },
    ] {
        deliver(&mut m, &mut disk, 1, stray);
        assert_eq!(m.auditing(), Some(1));
    }
    let before = m.audit_stats().received;
    deliver(&mut m, &mut disk, 1, late);
    assert_eq!(
        m.audit_stats().received - before,
        (entries.len() as u64 - 3) * BLOCK_DIGEST_BYTES as u64,
        "the answer is taken"
    );
    for _ in 0..30 {
        let actions = tick_read(&mut m, &mut disk);
        for action in actions {
            if let Action::Send { to: 1, message } = action {
                if let Message::DigestAsk { .. } = message {
                    let reply = digests_apart(&m, &message, u64::MAX, false);
                    deliver(&mut m, &mut disk, 1, reply);
                } else if let Some(reply) = answer(&m, &Peer::SameEverywhere, &message) {
                    deliver(&mut m, &mut disk, 1, reply);
                }
            }
        }
    }
    assert_eq!(m.auditing(), None);
    assert_eq!(m.audit_waits_until(1), None);
    assert!(m
        .blind_with(1)
        .is_none_or(|(_, _, next)| next >= first + u64::from(count)));
}

// REQ: OA-NOD-040
#[test]
fn one_claim_that_differs_changes_the_claims_digest_of_its_block_and_no_other_digest() {
    // Derivation: the same two nodes, and the checkpoint of node 1 for one window reaches node 0
    // with its state changed (and signed again by node 1, as an equivocator would). Node 0 logs
    // that claim and node 1 holds its own: the claims digest of that block, and only that block,
    // differs between them, and no inputs digest does (a claim changes no record and no set).
    let first = SCENARIO.first_window();
    let mut p = Pair::new();
    p.tamper = Some(first + 13);
    p.run(200, true);
    let blocks = p.m[0].digested_blocks().min(p.m[1].digested_blocks());
    assert!(blocks >= 10);
    let apart: Vec<u64> = (0..blocks)
        .filter(|b| p.m[0].digest_of(*b).unwrap().claims != p.m[1].digest_of(*b).unwrap().claims)
        .collect();
    assert_eq!(apart, vec![6], "block 6 holds window {}", first + 13);
    assert!((0..blocks)
        .all(|b| p.m[0].digest_of(b).unwrap().inputs == p.m[1].digest_of(b).unwrap().inputs));
}

/// The notices of one kind, as (time, node).
fn equivocation_times(p: &Pair, member: usize) -> Vec<(u64, usize)> {
    p.notices
        .iter()
        .filter_map(|(t, n, notice)| match notice {
            Notice::Equivocation { member: m, .. } if *m == member => Some((*t, *n)),
            _ => None,
        })
        .collect()
}

/// Cuts the link, gives node 0 one claim of member 2 and node 1 another for the window both have
/// adopted, as an equivocator on the two sides would, and waits `silence` seconds.
fn cut_off_with_two_claims(p: &mut Pair, silence: u64) -> u64 {
    p.run(40, true);
    p.step(false);
    let (window, a) = p.claim_of_2(false);
    let (_, b) = p.claim_of_2(true);
    let acts = deliver(&mut p.m[0], &mut p.d[0], 2, a);
    p.carry(0, acts, false);
    let acts = deliver(&mut p.m[1], &mut p.d[1], 2, b);
    p.carry(1, acts, false);
    p.run(silence, false);
    window
}

// REQ: OA-NOD-042
#[test]
fn two_claims_of_a_member_given_across_a_cut_off_longer_than_the_memory_are_said_after_it_heals() {
    // Derivation: two nodes keep 2 windows (10 s) and are cut off from each other for 100 s, with
    // member 2 giving node 0 one claim of the window they both adopted last and node 1 another,
    // the same cover and another state. Each holds its claim in its log and nothing compares the
    // two while the window is in memory. After the heal each node has not heard the other for
    // 100 s, so the windows adopted since are not compared with it (`blind_with`); when their
    // blocks have left memory the node asks for the peer's digests, finds the claims digest of the
    // block of the window apart, asks for the heads of the peer's claims of the block, reads its own,
    // asks for the whole claim that contradicts its own, and says Notice::Equivocation. With the
    // planted bug `NoAudit` nothing is said, ever.
    for audited in [true, false] {
        let bugs = if audited {
            Bugs::none()
        } else {
            Bugs::none().with(Bug::NoAudit)
        };
        let mut p = Pair::with(bugs);
        cut_off_with_two_claims(&mut p, 100);
        assert!(equivocation_times(&p, 2).is_empty(), "said while cut off");
        let healed = p.now;
        p.run(80, true);
        let said = equivocation_times(&p, 2);
        if audited {
            let (at, _) = said.first().copied().expect("the equivocation is said");
            assert!(at - healed <= 60, "said {} s after the heal", at - healed);
        } else {
            assert!(said.is_empty(), "{said:?}");
        }
    }
}

/// A node of three alone, keeping 2 windows, that holds one claim of member 2 for the window at
/// `claim_at` from the first (taken in when it is adopted), has adopted 30 windows and has not
/// heard peer 1 for 40 s: at its next message from the peer the windows it adopted since the one it
/// heard it at are blind. Returns the node, its disk, the next cutoff and the claim of member 2.
fn lone_after_silence(claim_at: u64) -> (M, Disk, u64, Message<ToyItem>) {
    lone_after_silence_with(claim_at, &[])
}

/// The same, with one report of member 2 in each of the windows at `reports` from the first.
fn lone_after_silence_with(claim_at: u64, reports: &[u64]) -> (M, Disk, u64, Message<ToyItem>) {
    let first = SCENARIO.first_window();
    let mut m = machine_in(0, 3, 2, Bugs::none());
    let mut disk = Disk::default();
    start(&mut m, true, &[], &[]);
    let mut cutoff = 0;
    let mut claim = None;
    let mut heard = false;
    let mut silent = 0;
    loop {
        let actions = feed(&mut m, cutoff);
        settle(&mut m, &mut disk, actions);
        for w in m.next_window()..=m.next_window() + 4 {
            if !m.holds_summary(2, w) {
                let items: Vec<ToyItem> = reports
                    .iter()
                    .filter(|at| first + **at == w)
                    .filter_map(|_| SCENARIO.fabricated(w, 5, false))
                    .collect();
                let leaves = items.iter().map(<ToyEngine as Engine>::leaf).collect();
                let summary = signed_summary(2, summary_of(w, leaves));
                deliver(&mut m, &mut disk, 2, summary);
                if !items.is_empty() {
                    let report = Message::Report { window: w, items };
                    deliver(&mut m, &mut disk, 2, report);
                }
            }
        }
        tick(&mut m, &mut disk);
        cutoff += 1;
        if claim.is_none() && m.next_window() > first + claim_at {
            let window = first + claim_at;
            let mut body = m.own_checkpoint(LaneKind::Compare, window).unwrap().clone();
            body.origin = "n2".to_string();
            let cover = m.cover().prefix(claim_at + 1);
            let tag = authority().sign(2, &claim_bytes(LaneKind::Compare, &body, &cover));
            let message = Message::Checkpoint {
                lane: LaneKind::Compare,
                body,
                cover,
                tag,
                reply: false,
            };
            deliver(&mut m, &mut disk, 2, message.clone());
            claim = Some(message);
        }
        if !heard && m.next_window() >= first + 4 {
            deliver(
                &mut m,
                &mut disk,
                1,
                Message::Probe {
                    windows: Vec::new(),
                },
            );
            heard = true;
        }
        if heard && m.next_window() >= first + 30 {
            silent += 1;
            if silent > 40 {
                break;
            }
        }
    }
    (m, disk, cutoff, claim.unwrap())
}

/// What a node sent in `actions` to peer 1 of the audit.
fn audit_messages(actions: &[Act]) -> Vec<Message<ToyItem>> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Send { to: 1, message }
                if matches!(
                    message,
                    Message::DigestAsk { .. }
                        | Message::ClaimsAsk { .. }
                        | Message::ClaimAsk { .. }
                ) =>
            {
                Some(message.clone())
            }
            _ => None,
        })
        .collect()
}

/// The answer of a peer that holds what the node does, but another claim of member 2 in the block
/// of its window: the node's digests, and the claims digest of that block changed.
fn digests_apart(m: &M, ask: &Message<ToyItem>, apart: u64, inputs: bool) -> Message<ToyItem> {
    let Message::DigestAsk { first, count } = ask else {
        panic!("not a question about digests: {ask:?}");
    };
    let entries = (*first..*first + u64::from(*count))
        .map(|b| {
            let mut d = m.digest_of(b).unwrap();
            if b == apart {
                if inputs {
                    d.inputs[0] ^= 1;
                } else {
                    d.claims[0] ^= 1;
                }
            }
            d
        })
        .collect();
    Message::Digests {
        first: *first,
        entries,
    }
}

/// The head of a claim of member 2 that the peer holds, with the cover of the node's own and
/// another state (so another hash).
fn head_apart(claim: &Message<ToyItem>) -> (ClaimHead, Message<ToyItem>) {
    let Message::Checkpoint {
        lane, body, cover, ..
    } = claim
    else {
        panic!("not a claim");
    };
    let mut other = body.clone();
    other.state[0] ^= 1;
    let tag = authority().sign(2, &claim_bytes(*lane, &other, cover));
    let head = ClaimHead {
        member: 2,
        lane: *lane,
        window: other.window.number,
        hash: claim_hash(*lane, &other, cover, &tag),
        tag,
        cover: cover.clone(),
    };
    let give = Message::ClaimGive {
        member: 2,
        lane: *lane,
        body: other,
        cover: cover.clone(),
        tag,
    };
    (head, give)
}

// REQ: OA-NOD-042
#[test]
fn an_answer_of_heads_for_a_block_that_was_not_asked_is_ignored() {
    // Derivation: node 0 has adopted 30 windows (blocks of 2) and holds one claim of member 2 for
    // the window 10 from the first in its log. Peer 1 is heard again after 40 s of silence and
    // answers the ask for digests with the node's own, but for the claims of the block of window 10,
    // which it holds another claim of member 2 for. The node asks for the heads of that block and
    // reads its own. An answer of heads for the block before it, which names a claim of member 2
    // that contradicts the node's, is left: no whole claim is asked for and nothing is said. The
    // answer for the block asked, with the same entry, has the node ask for the whole claim, and the
    // claim that comes says member 2 equivocated.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _, claim) = lone_after_silence(10);
    let message = Message::Probe {
        windows: Vec::new(),
    };
    deliver(&mut m, &mut disk, 1, message);
    let blind = m
        .blind_with(1)
        .expect("the windows since the silence are blind");
    assert!(blind.0 <= first + 4 && blind.1 >= first + 30, "{blind:?}");
    let apart = 5;
    let mut ask = None;
    let mut all = Vec::new();
    for _ in 0..4 {
        let actions = tick_read(&mut m, &mut disk);
        let sent = audit_messages(&actions);
        all.extend(sent.clone());
        if let Some(q) = sent
            .into_iter()
            .find(|q| matches!(q, Message::DigestAsk { .. }))
        {
            ask = Some(q);
            break;
        }
    }
    let ask = ask.unwrap_or_else(|| panic!("no ask for digests: {all:?}"));
    let reply = digests_apart(&m, &ask, apart, false);
    let actions = deliver(&mut m, &mut disk, 1, reply);
    let served = serve(&mut m, &disk, &actions);
    let actions: Vec<Act> = actions
        .into_iter()
        .chain(settle(&mut m, &mut disk, served))
        .collect();
    let heads_ask: Vec<_> = audit_messages(&actions);
    assert!(
        heads_ask.contains(&Message::ClaimsAsk { block: apart }),
        "{heads_ask:?}"
    );
    let (head, give) = head_apart(&claim);
    let stray = Message::ClaimHeads {
        block: apart - 1,
        entries: vec![head.clone()],
    };
    let seen = deliver(&mut m, &mut disk, 1, stray);
    assert!(audit_messages(&seen).is_empty(), "{seen:?}");
    let right = Message::ClaimHeads {
        block: apart,
        entries: vec![head.clone()],
    };
    let seen = deliver(&mut m, &mut disk, 1, right);
    let key = (2, LaneKind::Compare, head.window, head.hash);
    assert_eq!(
        audit_messages(&seen),
        vec![Message::ClaimAsk {
            member: key.0,
            lane: key.1,
            window: key.2,
            hash: key.3
        }]
    );
    let seen = deliver(&mut m, &mut disk, 1, give);
    assert!(
        seen.iter()
            .any(|a| matches!(a, Action::Publish(Notice::Equivocation { member: 2, .. }))),
        "{seen:?}"
    );
}

/// The first ask for digests the node makes in the ticks that follow (its reads served).
fn digest_ask(m: &mut M, disk: &mut Disk) -> Message<ToyItem> {
    for _ in 0..6 {
        let actions = tick_read(m, disk);
        if let Some(q) = audit_messages(&actions)
            .into_iter()
            .find(|q| matches!(q, Message::DigestAsk { .. }))
        {
            return q;
        }
    }
    panic!("no ask for digests");
}

// REQ: OA-NOD-041
#[test]
fn an_audit_that_finds_nothing_ends_and_asks_nothing_more_until_a_block_leaves_memory() {
    // Derivation: node 0 has adopted 30 windows (blocks of 2) and heard peer 1 again after 40 s
    // of silence. Peer 1 answers the ask for digests with the node's own digests: nothing differs.
    // The audit ends with `Notice::Audit` (no block of claims; the 3 blocks of the gap that had not left
    // memory are scanned with the peer, who holds the same points), what it covered
    // is not blind any more, and the node asks the peer for nothing in the 100 ticks that follow,
    // in which no window is adopted and so no block leaves memory. A peer that is heard and does
    // not answer waits (`audit_waits_until`) from `SEARCH_WAIT_TICKS` (80) ticks, doubling.
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    deliver(
        &mut m,
        &mut disk,
        1,
        Message::Probe {
            windows: Vec::new(),
        },
    );
    let ask = digest_ask(&mut m, &mut disk);
    let reply = digests_apart(&m, &ask, u64::MAX, false);
    let mut ended = deliver(&mut m, &mut disk, 1, reply);
    // The peer holds what the node does in every window, and answers the questions about the
    // windows of the gap that are not in a block yet; the blocks that leave memory while the audit
    // goes on are audited by the next.
    let peer = Peer::SameEverywhere;
    for _ in 0..60 {
        let mut actions = tick_read(&mut m, &mut disk);
        ended.extend(actions.clone());
        while !actions.is_empty() {
            let mut next = Vec::new();
            for action in &actions {
                match action {
                    Action::Send {
                        to: 1,
                        message: q @ Message::DigestAsk { .. },
                    } => {
                        let reply = digests_apart(&m, q, u64::MAX, false);
                        next.extend(deliver(&mut m, &mut disk, 1, reply));
                    }
                    Action::Send { to: 1, message } => {
                        if let Some(reply) = answer(&m, &peer, message) {
                            next.extend(deliver(&mut m, &mut disk, 1, reply));
                        }
                    }
                    _ => {}
                }
            }
            ended.extend(next.clone());
            actions = next;
        }
        if m.auditing().is_none()
            && m.blind_with(1)
                .is_none_or(|(_, _, next)| next >= m.digested_blocks())
        {
            break;
        }
    }
    let said: Vec<_> = ended
        .iter()
        .filter_map(|a| match a {
            Action::Publish(Notice::Audit { peer, claims, .. }) => Some((*peer, *claims)),
            _ => None,
        })
        .collect();
    // No block of claims differs, in any audit.
    assert!(
        !said.is_empty() && said.iter().all(|a| *a == (1, 0)),
        "{said:?}"
    );
    assert!(!ended.iter().any(|a| matches!(
        a,
        Action::Publish(Notice::Equivocation { .. } | Notice::Voided { .. })
    )));
    assert!(m.auditing().is_none());
    for _ in 0..100 {
        deliver(
            &mut m,
            &mut disk,
            1,
            Message::Probe {
                windows: Vec::new(),
            },
        );
        let actions = tick_read(&mut m, &mut disk);
        assert!(audit_messages(&actions).is_empty(), "{actions:?}");
    }
    // A peer that does not answer.
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    deliver(
        &mut m,
        &mut disk,
        1,
        Message::Probe {
            windows: Vec::new(),
        },
    );
    let _ = digest_ask(&mut m, &mut disk);
    let mut waited = None;
    for _ in 0..60 {
        deliver(
            &mut m,
            &mut disk,
            1,
            Message::Probe {
                windows: Vec::new(),
            },
        );
        tick_read(&mut m, &mut disk);
        if let Some(until) = m.audit_waits_until(1) {
            waited = Some(until);
            break;
        }
    }
    assert!(waited.is_some(), "a peer that does not answer waits");
}

// REQ: OA-NOD-043
#[test]
fn an_audit_for_headers_a_shut_log_holds_is_put_off_until_the_log_is_read_again() {
    // Derivation: node 0 of three keeps 2 windows and has adopted 30; peer 1 is heard again after
    // 40 s, holds another summary of member 2 in the windows 6 and 7 from the first (block 3), and
    // has said it does not read its log for `told` ticks. The audit finds the two windows, whose
    // headers are in the logs only, and is given up at the next tick: no header is asked for, and
    // peer 1 is not audited again before the wait told is over, nor before `SEARCH_WAIT_TICKS` (80)
    // when that is longer. Not put off, the audit would wait `SEARCH_TIMEOUT_TICKS` (100) for
    // headers it does not hold, and no search could begin with anyone (`search_settled`).
    let first = SCENARIO.first_window();
    let peer = Peer::Diverged {
        from: first + 6,
        inputs: vec![first + 6, first + 7],
    };
    for told in [20u64, 300] {
        // One tick for each cutoff fed.
        let (mut m, mut disk, mut now, _) = lone_after_silence(10);
        let told_until = now + told;
        deliver(&mut m, &mut disk, 1, Message::LogWait { ticks: told });
        let ask = loop {
            now += 1;
            let actions = tick_read(&mut m, &mut disk);
            if let Some(ask) = audit_messages(&actions).into_iter().next() {
                break ask;
            }
            assert!(now < told_until - told + 6, "no ask for digests");
        };
        let reply = digests_apart(&m, &ask, 3, true);
        let mut actions = deliver(&mut m, &mut disk, 1, reply);
        let mut until = None;
        for _ in 0..12 {
            while !actions.is_empty() {
                let mut next = Vec::new();
                for action in &actions {
                    if let Action::Send { to: 1, message } = action {
                        assert!(!matches!(message, Message::HeadsAsk { .. }), "told {told}");
                        if let Some(reply) = answer(&m, &peer, message) {
                            next.extend(deliver(&mut m, &mut disk, 1, reply));
                        }
                    }
                }
                actions = next;
            }
            until = m.audit_waits_until(1);
            if until.is_some() {
                break;
            }
            now += 1;
            actions = tick_read(&mut m, &mut disk);
        }
        let until = until.expect("the audit is put off");
        assert_eq!(m.auditing(), None);
        assert_eq!(
            until,
            told_until.max(now + SEARCH_WAIT_TICKS),
            "told {told}"
        );
        for _ in now + 1..until {
            let heard = Message::Probe {
                windows: Vec::new(),
            };
            deliver(&mut m, &mut disk, 1, heard);
            let actions = tick_read(&mut m, &mut disk);
            assert!(
                audit_messages(&actions).is_empty(),
                "told {told}: {actions:?}"
            );
        }
    }
}

// REQ: OA-NOD-045
#[test]
fn a_replay_does_not_begin_while_an_audit_has_blocks_of_the_inputs_asked() {
    // Derivation: node 0 of three keeps 2 windows and has adopted 30. Peer 1 is heard again after
    // 40 s and answers the ask for digests with the inputs digest of one block apart. The audit
    // asks the peer for the points of the windows of that block, and while the peer answers it
    // (a probe that moves the audit each tick) a proof against member 2 for the newest window,
    // which makes the node revise that window at once without an audit (OA-NOD-032), waits: the
    // replay of that window is one with the windows the audit asks for. When the peer does not
    // answer for `SEARCH_STEP_TICKS` the audit does not hold the node, and the revision is made.
    // Without the hold (`audit_holds` false) the proof is taken in at the next tick.
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    deliver(
        &mut m,
        &mut disk,
        1,
        Message::Probe {
            windows: Vec::new(),
        },
    );
    let ask = digest_ask(&mut m, &mut disk);
    let reply = digests_apart(&m, &ask, 2, true);
    deliver(&mut m, &mut disk, 1, reply);
    let newest = m.next_window() - 1;
    deliver(&mut m, &mut disk, 1, proof_against_2(newest));
    tick_read(&mut m, &mut disk);
    assert_eq!(
        m.auditing(),
        Some(1),
        "the audit has blocks of the inputs asked"
    );
    assert!(
        !void_in_record(&m, newest),
        "the replay waits for the audit"
    );
    let mut ticks = 0;
    while !void_in_record(&m, newest) {
        tick_read(&mut m, &mut disk);
        ticks += 1;
        assert!(ticks <= SEARCH_STEP_TICKS + 4, "held for {ticks} ticks");
    }
    assert!(
        ticks >= SEARCH_STEP_TICKS - 1,
        "taken in after {ticks} ticks, the audit not over"
    );
}

/// What a node does that audits peer 1 while the claims of member 2 for its newest window show another
/// record, up to the end of both.
#[derive(Debug, Default)]
struct AuditAndSearch {
    /// The tick member 2 is void there at: the end of the search with it.
    found: Option<u64>,
    /// The tick the audit ended at.
    audited: Option<u64>,
    /// How often an audit asked for the digests (asks before an answer count as one).
    begun: usize,
    /// What the audit asked in ticks that began and ended in a search.
    asked_in_search: usize,
}

/// Whether a peer that is audited or searched with is to answer the message.
fn is_question(message: &Message<ToyItem>) -> bool {
    matches!(
        message,
        Message::DigestAsk { .. } | Message::Probe { .. } | Message::HeadsAsk { .. }
    )
}

/// The one question a scripted peer has not answered yet, with the tick it was first asked.
type Waiting = Option<(u64, Message<ToyItem>)>;

/// The answer of a peer that holds other inputs in every block by its digests and the node's own in
/// every window, so that an audit asks it about each block in turn and finds nothing.
fn every_block_apart(m: &M, question: &Message<ToyItem>) -> Option<Message<ToyItem>> {
    let Message::DigestAsk { first, count } = question else {
        return answer(m, &Peer::SameEverywhere, question);
    };
    let entries = (*first..*first + u64::from(*count))
        .map(|b| {
            let mut d = m.digest_of(b).unwrap();
            d.inputs[0] ^= 1;
            d
        })
        .collect();
    Some(Message::Digests {
        first: *first,
        entries,
    })
}

/// Node 0 of three keeps 2 windows and has adopted 39. Peer 1, heard again after 40 s, holds
/// every block apart (`every_block_apart`). Member 2 holds another record in the newest window. Each answers a
/// question `late` ticks after it was first asked: peer 1 the first of `late`, member 2 the second.
fn audit_and_search(late: [u64; 2]) -> AuditAndSearch {
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    let heard = Message::Probe {
        windows: Vec::new(),
    };
    deliver(&mut m, &mut disk, 1, heard);
    let newest = m.next_window() - 1;
    let other = Peer::Diverged {
        from: newest,
        inputs: vec![newest],
    };
    let claim = claim_apart(&m, 2);
    let mut did = AuditAndSearch::default();
    let mut waiting: [Waiting; 2] = [None, None];
    for t in 0..400 {
        deliver(&mut m, &mut disk, 2, claim.clone());
        let before = m.searching().is_some();
        let mut actions = tick_read(&mut m, &mut disk);
        let in_search = before && m.searching().is_some();
        let to_peer_1 =
            |a: &&Act| matches!(a, Action::Send { to: 1, message } if is_question(message));
        if in_search {
            did.asked_in_search += actions.iter().filter(to_peer_1).count();
        }
        loop {
            for action in &actions {
                match action {
                    Action::Send { to, message } if *to > 0 && waiting[to - 1].is_none() => {
                        if is_question(message) {
                            did.begun += usize::from(matches!(message, Message::DigestAsk { .. }));
                            waiting[to - 1] = Some((t, message.clone()));
                        }
                    }
                    Action::Publish(Notice::Audit { peer: 1, .. }) => {
                        did.audited.get_or_insert(t);
                    }
                    _ => {}
                }
            }
            let Some(peer) = (1..=2).find(|p| {
                let asked = waiting[p - 1].as_ref();
                asked.is_some_and(|(at, _)| at + late[p - 1] <= t)
            }) else {
                break;
            };
            let (_, question) = waiting[peer - 1].take().unwrap();
            let reply = if peer == 1 {
                every_block_apart(&m, &question)
            } else {
                answer(&m, &other, &question)
            };
            actions = reply.map_or_else(Vec::new, |r| deliver_read(&mut m, &mut disk, peer, r));
        }
        if m.is_void(2, newest) {
            did.found.get_or_insert(t);
        }
        if did.found.is_some() && did.audited.is_some() {
            break;
        }
    }
    did
}

// REQ: OA-NOD-045
#[test]
fn a_peer_slow_to_answer_an_audit_does_not_keep_the_node_from_a_search_with_another() {
    // Derivation: peer 1 takes nine ticks for each answer, one less than an audit allows it. The
    // claim of member 2 shows a difference from the first tick, a search begins `SEARCH_AFTER_TICKS` (3)
    // after, and all its answers come in the tick they are asked for, so member 2 is void within
    // twice that. Before, the search waited for the 20 blocks of the audit, to tick 184. The audit
    // is one, and takes its nine ticks a block.
    let did = audit_and_search([9, 0]);
    assert!(did.found.is_some_and(|t| t <= 6), "{did:?}");
    assert!(did.audited.is_some_and(|t| t >= 9 * 19), "{did:?}");
    assert_eq!(did.begun, 1, "{did:?}");
}

// REQ: OA-NOD-045
#[test]
fn a_search_waits_for_an_audit_whose_peer_answers_at_once() {
    // Derivation: as above, with a peer that answers each question a tick after it was asked: the
    // audit takes a tick for each of its 20 blocks and three to settle, and the search begins
    // when it has asked everything, not in the middle of it. The audit is not dropped for the search:
    // begun again it would end at twice the time (tick 44).
    let did = audit_and_search([1, 0]);
    assert!(did.found.is_some_and(|t| t >= 15), "{did:?}");
    assert!(did.audited.is_some_and(|t| t <= 30), "{did:?}");
    assert_eq!(did.begun, 1, "{did:?}");
}

// REQ: OA-NOD-045
#[test]
fn an_audit_stands_still_for_a_search_and_goes_on_where_it_was() {
    // Derivation: peer 1 takes five ticks for each answer and member 2 eight. The search asks three
    // questions one after another from tick 3 on, so it ends at tick 27, and in it the audit asks
    // nothing. That is longer than the ten ticks an audit gives its peer, which are not counted in the
    // search: the audit alone ends at tick 103, so with the 24 of the search, and three for the ask
    // after it, by tick 130, in one audit.
    let did = audit_and_search([5, 8]);
    assert!(did.found.is_some_and(|t| t > 13 && t <= 30), "{did:?}");
    assert_eq!(did.asked_in_search, 0, "{did:?}");
    assert!(did.audited.is_some_and(|t| t <= 130), "{did:?}");
    assert_eq!(did.begun, 1, "{did:?}");
}

/// The node of `lone_after_silence` with the ticks counted and peer 1, which holds every block apart
/// and answers a question nine ticks after it was first asked, or not at all.
struct SlowAudit {
    m: M,
    disk: Disk,
    t: u64,
    waiting: Waiting,
    answers: bool,
    /// The ticks a session of the log was ready at.
    deep: Vec<u64>,
    /// The ticks a slice of a replay was made at.
    replayed: Vec<u64>,
    /// The revisions: the tick each ended at and the windows it adopted again.
    revised: Vec<(u64, u64)>,
}

impl SlowAudit {
    fn new(answers: bool) -> Self {
        Self::with_reports(answers, &[])
    }

    /// The same, with one report of member 2 in each of the windows at `reports` from the first.
    fn with_reports(answers: bool, reports: &[u64]) -> Self {
        let (m, disk, _, _) = lone_after_silence_with(10, reports);
        Self {
            m,
            disk,
            t: 0,
            waiting: None,
            answers,
            deep: Vec::new(),
            replayed: Vec::new(),
            revised: Vec::new(),
        }
    }

    fn give(&mut self, from: usize, message: Message<ToyItem>) {
        let actions = deliver_read(&mut self.m, &mut self.disk, from, message);
        self.note(&actions);
    }

    /// Peer 1 is heard again.
    fn hear(&mut self) {
        let windows = Vec::new();
        self.give(1, Message::Probe { windows });
    }

    fn note(&mut self, actions: &[Act]) {
        self.replayed
            .extend(replays(actions).iter().map(|_| self.t));
        let ended = revisions(actions).into_iter().map(|k| (self.t, k));
        self.revised.extend(ended);
        for action in actions {
            match action {
                Action::Send { to: 1, message } if is_question(message) => {
                    self.waiting.get_or_insert((self.t, message.clone()));
                }
                Action::Publish(Notice::Deep { .. }) => self.deep.push(self.t),
                _ => {}
            }
        }
    }

    fn tick(&mut self) {
        self.t += 1;
        let actions = tick_read(&mut self.m, &mut self.disk);
        self.note(&actions);
        let t = self.t;
        if let Some((_, question)) = self.waiting.take_if(|(at, _)| *at + 9 <= t) {
            if self.answers {
                if let Some(reply) = every_block_apart(&self.m, &question) {
                    self.give(1, reply);
                }
            }
        }
    }

    /// The ticks until member 2 is void in the record of `window`, at most 400.
    fn until_void(&mut self, window: u64) -> u64 {
        let from = self.t;
        while !void_in_record(&self.m, window) && self.t < from + 400 {
            self.tick();
        }
        self.t - from
    }
}

// REQ: OA-NOD-043
#[test]
fn a_replay_waits_ten_ticks_for_an_audit_however_long_the_audit_lasts() {
    // Derivation: peer 1 answers each question of the audit after nine ticks, one less than it has
    // for one, over the 20 blocks of 39 windows. A proof against member 2 comes for the newest window
    // while the audit goes on: its revision is one window, done in the tick it begins, and it could begin
    // at once. It waits `AUDIT_HOLD_TICKS` (10) and is made, with the audit going on. Counted from the
    // last answer it waited for the whole audit, 180 ticks.
    let mut a = SlowAudit::new(true);
    a.hear();
    a.tick();
    let newest = a.m.next_window() - 1;
    a.give(2, proof_against_2(newest));
    let ticks = a.until_void(newest);
    assert!((9..=11).contains(&ticks), "{ticks} ticks");
    assert_eq!(a.m.auditing(), Some(1), "the audit goes on");
}

// REQ: OA-NOD-043
#[test]
fn a_window_owed_a_proof_waits_ten_ticks_for_its_read_while_an_audit_goes_on() {
    // Derivation: as above, with the proof for the third window, which is in the log only. Its block
    // is read after `AUDIT_HOLD_TICKS` (10) and not when the audit is over, and the revision, which could
    // begin then, waits ten more. Member 2 gave no reports, so nothing is replayed. With one for the
    // read and one for the tick order: 22 ticks. Before it was the whole audit, 181.
    let mut a = SlowAudit::new(true);
    a.hear();
    a.tick();
    let old = SCENARIO.first_window() + 2;
    a.give(2, proof_against_2(old));
    let ticks = a.until_void(old);
    assert!(ticks <= 22, "{ticks} ticks");
    assert_eq!(a.m.auditing(), Some(1), "the audit goes on");
}

// REQ: OA-NOD-043
#[test]
fn a_replay_begins_before_the_session_that_holds_its_window_ends() {
    // Derivation: a proof for the third window has the node read its log, and the session lasts
    // `DEEP_TICKS` (60). Peer 1 is heard and audited in it, and four ticks before its end a proof comes
    // for the fourth window, of the same block. The replay could begin at once and would wait ten
    // ticks for the audit, but the session ends before: it is made while the block is held, within
    // the four ticks, from the one read. Waiting on, the window was read again in the session after,
    // `DEEP_COOLDOWN` (20) ticks later at least, and the replay began then (seed 26702339).
    let first = SCENARIO.first_window();
    let mut a = SlowAudit::new(true);
    a.give(2, proof_against_2(first + 2));
    a.until_void(first + 2);
    let ready = a.deep[0];
    while a.t < ready + 50 {
        a.tick();
    }
    a.hear();
    while a.t < ready + 56 {
        a.tick();
    }
    assert_eq!(a.m.auditing(), Some(1));
    a.give(2, proof_against_2(first + 3));
    let ticks = a.until_void(first + 3);
    assert!(ticks <= 4, "{ticks} ticks");
    assert_eq!(a.deep.len(), 1, "{:?}", a.deep);
}

// REQ: OA-NOD-043, OA-NOD-023
#[test]
fn a_replay_that_begins_again_does_not_wait_for_an_audit_that_began_meanwhile() {
    // Derivation: member 2 gave a report in the first two windows, which are one block. A proof for
    // the second has the node read the block and replay every window from the start of the lane, 2 a
    // tick. Peer 1 is then heard and audited, and in the first `REPLAY_AGAIN_TICKS` (2) ticks of the
    // replay a proof comes for the first window, which it has passed. The replay begins again and
    // is not held for the audit: one revision of k windows takes both proofs in, k over 2 ticks after
    // the first beginning, with the 2 ticks dropped and one for the tick order. Held, it ended the 10
    // ticks of `AUDIT_HOLD_TICKS` later.
    let first = SCENARIO.first_window();
    let mut a = SlowAudit::with_reports(true, &[0, 1]);
    a.give(2, proof_against_2(first + 1));
    while a.replayed.is_empty() && a.t < 40 {
        a.tick();
    }
    let begun = a.replayed[0];
    a.hear();
    a.tick();
    assert_eq!(a.m.auditing(), Some(1));
    assert!(a.revised.is_empty(), "{:?}", a.revised);
    a.give(2, proof_against_2(first));
    assert!(a.t - begun <= REPLAY_AGAIN_TICKS);
    a.until_void(first);
    let [(ended, windows)] = a.revised[..] else {
        panic!("{:?}", a.revised);
    };
    assert!(void_in_record(&a.m, first + 1));
    assert!(windows >= 30, "{windows} windows");
    let slices = a.replayed.len() as u64;
    assert!(slices > windows.div_ceil(2), "it began again: {slices}");
    let ticks = ended - begun;
    assert!(
        ticks <= windows.div_ceil(2) + REPLAY_AGAIN_TICKS + 1,
        "{ticks} ticks for {windows} windows"
    );
}

// REQ: OA-NOD-043
#[test]
fn a_replay_waits_ten_ticks_for_older_windows_owed_with_a_peer_to_be_audited() {
    // Derivation: peer 1 is heard again and answers nothing, so it is still to be audited when its
    // audit is given up. A session of the log has just ended, so for `DEEP_COOLDOWN` (20) ticks no other
    // begins. Proofs come for two old blocks and for the newest window: the revision of the newest,
    // which is in memory, waits for the older ones for `AUDIT_HOLD_TICKS` (10) and not until the log is
    // read.
    let first = SCENARIO.first_window();
    let mut a = SlowAudit::new(false);
    a.give(2, proof_against_2(first + 2));
    a.until_void(first + 2);
    let ready = a.deep[0];
    while a.t < ready + 40 {
        a.tick();
    }
    a.hear();
    while a.t < ready + 62 {
        a.tick();
    }
    assert_eq!(a.m.auditing(), None);
    assert!(a.m.blind_with(1).is_some());
    let newest = a.m.next_window() - 1;
    for window in [first + 4, first + 8, newest] {
        a.give(2, proof_against_2(window));
    }
    let ticks = a.until_void(newest);
    assert!((9..=11).contains(&ticks), "{ticks} ticks");
    // The older two follow when the log is read, 18 ticks after they came, a tick apart.
    let more = a.until_void(first + 8);
    assert!(ticks + more <= 20, "{ticks} and {more} ticks");
    assert!(void_in_record(&a.m, first + 4));
}

// REQ: OA-NOD-043
#[test]
fn the_windows_of_a_block_whose_inputs_differ_go_to_the_search_and_one_revision_takes_all_the_proofs(
) {
    // Derivation: node 0 of three keeps 2 windows and has adopted 30; peer 1 is heard again after
    // 40 s and holds another summary of member 2 for the four windows of the blocks 3 and 5 (the
    // windows 6, 7, 10 and 11) and answers the node's digests with the digests of those blocks
    // apart. The audit probes the windows of both blocks, finds the four apart, asks for their
    // headers a block at a time, and takes in the four proofs: member 2 is void in all four, and
    // the node made one revision of them (the proofs of the second block did not wait for a
    // second replay after the first). Without the audit's hold on the replay the proofs of the
    // first block would have been taken in by a revision of their own.
    let first = SCENARIO.first_window();
    let (mut m, mut disk, _, _) = lone_after_silence(10);
    let windows = vec![first + 6, first + 7, first + 10, first + 11];
    let peer = Peer::Diverged {
        from: first + 6,
        inputs: windows.clone(),
    };
    deliver(
        &mut m,
        &mut disk,
        1,
        Message::Probe {
            windows: Vec::new(),
        },
    );
    let ask = digest_ask(&mut m, &mut disk);
    let reply = {
        let Message::DigestAsk { first: at, count } = &ask else {
            panic!("{ask:?}");
        };
        let entries = (*at..*at + u64::from(*count))
            .map(|b| {
                let mut d = m.digest_of(b).unwrap();
                if b == 3 || b == 5 {
                    d.inputs[0] ^= 1;
                }
                d
            })
            .collect();
        Message::Digests {
            first: *at,
            entries,
        }
    };
    let mut seen = deliver(&mut m, &mut disk, 1, reply);
    let mut asked_headers = Vec::new();
    for _ in 0..80 {
        let mut actions = tick_read(&mut m, &mut disk);
        seen.extend(actions.clone());
        while !actions.is_empty() {
            let mut next = Vec::new();
            for action in &actions {
                if let Action::Send { to: 1, message } = action {
                    if let Message::HeadsAsk { windows } = message {
                        asked_headers.push(windows.clone());
                    }
                    if let Some(reply) = answer(&m, &peer, message) {
                        let got = deliver(&mut m, &mut disk, 1, reply);
                        let served = serve(&mut m, &disk, &got);
                        next.extend(got);
                        next.extend(settle(&mut m, &mut disk, served));
                    }
                }
            }
            seen.extend(next.clone());
            actions = next;
        }
        if windows.iter().all(|w| void_in_record(&m, *w)) {
            break;
        }
    }
    assert!(
        windows.iter().all(|w| void_in_record(&m, *w)),
        "{asked_headers:?}"
    );
    let blocks = |w: &Vec<u64>| w.iter().map(|w| (w - first) / 2).collect::<BTreeSet<u64>>();
    assert!(
        asked_headers.iter().all(|w| blocks(w).len() == 1),
        "{asked_headers:?}"
    );
    let revisions: Vec<(u64, u64)> = seen
        .iter()
        .filter_map(|a| match a {
            Action::Publish(Notice::Revised { from, to, .. }) => Some((*from, *to)),
            _ => None,
        })
        .collect();
    assert!(
        revisions
            .iter()
            .filter(|(f, t)| *f <= first + 6 && first + 11 <= *t)
            .count()
            == 1,
        "{revisions:?}"
    );
}

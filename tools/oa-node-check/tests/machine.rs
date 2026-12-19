//! The node's state machine on its own, event by event (docs/NODE_NETWORK.md section 11): what it
//! asks of its shell, in what order, and what it finds on a disk at its start.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_node_check::machine::store::{frame, frames, Tail};
use oa_node_check::machine::{
    Action, Bug, Bugs, Config, Cover, Event, File, LaneKind, Machine, Message, Notice, Phase,
    ABSENT_NS, KEEP_WINDOWS, TICK_MS,
};
use oa_node_check::sim::toy::{ToyEngine, ToyItem, ToyScenario, EPOCH_MS};
use oa_node_check::sim::world::Scenario;
use oa_record::SHADOW_MATCHES;

type M = Machine<ToyEngine>;
type Act = Action<ToyItem>;

const SCENARIO: ToyScenario = ToyScenario { seed: 7 };

fn machine_of(id: usize, keep_windows: u64, bugs: Bugs) -> M {
    let cfg = Config {
        id,
        members: 3,
        first_window: SCENARIO.first_window(),
        shadow_required: SHADOW_MATCHES,
        keep_windows,
        bugs,
    };
    Machine::new(cfg, SCENARIO.engine(id).unwrap())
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

fn tick(m: &mut M, disk: &mut Disk) -> Vec<Act> {
    let actions = m.handle(Event::Tick);
    settle(m, disk, actions)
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
    assert_eq!(m.masks().first(), Some(&1u64));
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
        assert_eq!(m0.masks().first(), Some(&1u64));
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
            assert_eq!(m0.masks().first(), Some(&1u64));
            continue;
        }
        assert_eq!(m0.revisions(), 1);
        assert_eq!(m0.masks().first(), Some(&3u64));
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
        !a0.iter().any(|a| matches!(a, Action::ReadLog)),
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
    assert!(actions.contains(&Action::ReadLog), "{actions:?}");
    let read = m0.handle(Event::LogRead {
        log: d0.log.clone(),
    });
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

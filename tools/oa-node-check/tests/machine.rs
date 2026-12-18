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
    Action, Bug, Bugs, Config, Event, File, LaneKind, Machine, Message, Notice, Phase,
};
use oa_node_check::sim::toy::{ToyEngine, ToyItem, ToyScenario, EPOCH_MS};
use oa_node_check::sim::world::Scenario;
use oa_record::SHADOW_MATCHES;

type M = Machine<ToyEngine>;
type Act = Action<ToyItem>;

const SCENARIO: ToyScenario = ToyScenario { seed: 7 };

fn machine(bugs: Bugs) -> M {
    let cfg = Config {
        id: 0,
        members: 3,
        first_window: SCENARIO.first_window(),
        shadow_required: SHADOW_MATCHES,
        bugs,
    };
    Machine::new(cfg, SCENARIO.engine(0).unwrap())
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
    // Derivation: three frames read back as three and a clean end. A fourth cut short is a torn
    // write (the node stopped part way) and its bytes are not counted. A flipped bit in a whole
    // frame, or whole frames after a bad one, is a changed disk. A flipped bit in the length of
    // the last frame that makes it longer than the file looks torn: that is not told apart.
    let mut file = Vec::new();
    for payload in [&b"one"[..], &b"two"[..], &b"three"[..]] {
        file.extend_from_slice(&frame(payload));
    }
    let (payloads, len, tail) = frames(&file);
    assert_eq!(payloads, vec![&b"one"[..], &b"two"[..], &b"three"[..]]);
    assert_eq!((len, tail), (file.len(), Tail::Clean));

    let mut torn = file.clone();
    torn.extend_from_slice(&frame(b"four")[..7]);
    assert_eq!(frames(&torn).2, Tail::Torn);
    assert_eq!(frames(&torn).1, file.len());

    let mut flipped = file.clone();
    flipped[6] ^= 1;
    assert_eq!(
        frames(&flipped).2,
        Tail::Corrupt,
        "a bad frame with whole frames after it"
    );

    let mut last = file.clone();
    let at = last.len() - 3;
    last[at] ^= 1;
    assert_eq!(
        frames(&last).2,
        Tail::Corrupt,
        "a whole last frame that does not check"
    );
    assert_eq!(frames(&last).0.len(), 2);
}

//! Check (p): how much of its log a node holds in memory at once and reads in a run (shell).

use super::prompt::replay_spans;
use super::*;
use crate::machine::store::FRAME_OVERHEAD;
use crate::machine::{frame_window, REPLAY_BLOCKS, SESSION_BLOCKS, SESSION_READS};

/// The block of windows a window is in, as the machine counts them: `keep` windows from the first.
fn block_of(first: u64, keep: u64, window: u64) -> u64 {
    window.saturating_sub(first) / keep.max(1)
}

/// What the frames of a log say it takes.
#[derive(Default)]
struct Taken {
    /// The bytes of each block, the claims of the members apart.
    blocks: BTreeMap<u64, u64>,
    claims: BTreeMap<u64, u64>,
    /// The largest frame.
    largest: u64,
}

fn log_blocks(first: u64, keep: u64, log: &[u8]) -> Taken {
    let mut taken = Taken::default();
    for payload in frames(log).0 {
        let size = (payload.len() + FRAME_OVERHEAD) as u64;
        taken.largest = taken.largest.max(size);
        if let Some((window, claim)) = frame_window(payload).filter(|(w, _)| *w >= first) {
            let of = if claim {
                &mut taken.claims
            } else {
                &mut taken.blocks
            };
            *of.entry(block_of(first, keep, window)).or_insert(0) += size;
        }
    }
    taken
}

/// (p): what a healthy node holds of its log at once, and how much of it a run reads, stay under
/// what its blocks allow. With `B` the most bytes any block of its log takes (a block is `keep`
/// windows) and `F` the largest frame of it, a node holds at most `SESSION_BLOCKS * B` for a
/// session and `REPLAY_BLOCKS * B` for a replay, and the records of a revision it has not yet
/// exchanged (one for a window at most, which the world checks as they are held) take at most
/// `F` for each window the replay had adopted again, where `F` is the larger of the largest
/// frame of the log and the largest record held (a replay that never ended wrote none). It reads
/// at most `SESSION_READS * B` for each session (one may have been cut short) and `B` for each `keep`
/// windows of a replay and two more. The log read to start is not counted: it is all in memory until
/// the first pruning. The claims of the members are no part of `B`: a node reads those for audits
/// only, and at most what [`audits_allow`] gives.
pub(super) fn check_p(
    first: u64,
    keep: u64,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    for h in &f.healthy {
        let Some((log, _)) = record.disks.get(*h) else {
            continue;
        };
        let taken = log_blocks(first, keep, log);
        let block = taken.blocks.values().copied().max().unwrap_or(0);
        let (session, replay, pending) = record.log_held.get(*h).copied().unwrap_or((0, 0, 0));
        let all_read = record.log_read.get(*h).copied().unwrap_or(0);
        let claims_read = record.audit.get(*h).map_or(0, |a| a.read_bytes);
        let read = all_read.saturating_sub(claims_read);
        stats.log_held_bytes = stats.log_held_bytes.max(session + replay + pending);
        stats.log_read_bytes = stats.log_read_bytes.max(all_read);
        let (mut sessions, mut windows, mut replays, mut most) = (0u64, 0u64, 0u64, 0u64);
        for (_, n, notice) in &record.notices {
            if n != h {
                continue;
            }
            match notice {
                Notice::Deep { .. } => sessions += 1,
                Notice::Replay { windows: w, .. } => windows += w,
                Notice::Revised { replayed, .. } => most = most.max(*replayed),
                _ => {}
            }
        }
        replays += replay_spans(record, *h).len() as u64;
        let (session_bound, replay_bound) = (SESSION_BLOCKS * block, REPLAY_BLOCKS * block);
        let (done, held_largest, over) =
            record.log_pending.get(*h).copied().unwrap_or((0, 0, false));
        let largest = taken.largest.max(held_largest as u64);
        let most = most.max(done as u64);
        let pending_bound = most * largest;
        let read_bound =
            ((sessions + 1) * SESSION_READS + windows.div_ceil(keep.max(1)) + 2 * replays) * block;
        let claims_bound = audits_allow(record, *h, &taken.claims);
        if claims_read > claims_bound {
            fail(out, 'p', format!("n{h} read {claims_read} bytes of claims of its log for audits; the audits it made and the questions it was asked allow {claims_bound}"));
        }
        if session as u64 > session_bound {
            fail(out, 'p', format!("n{h} held {session} bytes of its log for a session; {SESSION_BLOCKS} blocks of at most {block} bytes allow {session_bound}"));
        }
        if replay as u64 > replay_bound {
            fail(out, 'p', format!("n{h} held {replay} bytes of its log for a replay; {REPLAY_BLOCKS} blocks of at most {block} bytes allow {replay_bound}"));
        }
        if pending as u64 > pending_bound {
            fail(out, 'p', format!("n{h} held {pending} bytes of the records of a revision; {most} windows of at most {largest} bytes allow {pending_bound}"));
        }
        if over {
            fail(out, 'p', format!("n{h} held more records of a revision than the windows its replay had adopted again"));
        }
        if read > read_bound {
            fail(out, 'p', format!("n{h} read {read} bytes of its log in {sessions} sessions and {replays} replays of {windows} windows; blocks of at most {block} bytes allow {read_bound}"));
        }
    }
}

/// The bytes of claims a node's audits may read of its log, `claims` being those of each block. An
/// audit goes over the blocks that both nodes gave digests of, one after another, and reads the
/// node's own claims of each once at most. A question of a peer for the heads of a block, or for one
/// claim of it, costs one read of the claims of that block at most.
fn audits_allow(record: &Record, node: usize, claims: &BTreeMap<u64, u64>) -> u64 {
    let of = record.claims_due.iter().filter(|(n, _)| *n == node);
    of.flat_map(|(_, blocks)| claims.range(blocks.clone()))
        .map(|(_, bytes)| bytes)
        .sum()
}

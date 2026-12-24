//! The index of a node's log (shell): where in the file the frames of each block of windows are.
//!
//! A node reads the log for windows older than it holds in memory, and the whole of it is far
//! more than a session or a replay needs: those want the frames of a few blocks of windows. The
//! index says, for each block of [`super::Config::keep_windows`] windows, the byte ranges of the
//! file that hold the frames of its windows: the summaries of members, the proofs, the adoptions
//! and the revisions. A range is a whole number of frames, and ranges that touch are one. Its size
//! grows with the windows of the run, one range for each run of frames of a block that nothing of
//! another kind, nor another block, came between, and not with the reports (a range is two
//! numbers whatever it holds). The checkpoints of members that the node keeps (`TAG_CLAIM`) are
//! indexed by window too, apart, for a later use: nothing reads them back from the log yet.
//!
//! The index is made as frames are written (`Machine::write`) and rebuilt by the replay of the
//! log at a restart.

use super::*;

/// The byte ranges of the log for each block of windows.
// A7.2: cold struct, size guard waived: one per node
#[derive(Default)]
pub(super) struct LogIndex {
    data: BTreeMap<u64, Vec<(u64, u64)>>,
    claims: BTreeMap<u64, Vec<(u64, u64)>>,
}

impl LogIndex {
    /// Notes a frame of the log from `start` to `end` for a window of `block`; a claim goes in its
    /// own index.
    pub(super) fn add(&mut self, claim: bool, block: u64, start: u64, end: u64) {
        let ranges = if claim {
            &mut self.claims
        } else {
            &mut self.data
        }
        .entry(block)
        .or_default();
        match ranges.last_mut() {
            Some(last) if last.1 == start => last.1 = end,
            _ => ranges.push((start, end)),
        }
    }

    /// The ranges that hold the frames of a block, in the order of the file.
    pub(super) fn ranges(&self, block: u64) -> &[(u64, u64)] {
        self.data.get(&block).map_or(&[], Vec::as_slice)
    }

    /// The bytes the frames of a block take.
    pub(super) fn bytes(&self, block: u64) -> u64 {
        self.ranges(block).iter().map(|(a, b)| b - a).sum()
    }

    /// The most bytes any block of the log takes.
    pub(super) fn largest(&self) -> u64 {
        self.data
            .keys()
            .map(|block| self.bytes(*block))
            .max()
            .unwrap_or(0)
    }

    /// The blocks the log has frames of, as a count of ranges: the size of the index.
    pub(super) fn ranges_held(&self) -> usize {
        self.data
            .values()
            .chain(self.claims.values())
            .map(Vec::len)
            .sum()
    }

    pub(super) fn claim_ranges(&self, block: u64) -> &[(u64, u64)] {
        self.claims.get(&block).map_or(&[], Vec::as_slice)
    }
}

/// The window a frame of the log is of, and whether it is a checkpoint of a member (`TAG_CLAIM`).
/// `None` for a frame that is of no window (a feed batch).
pub fn frame_window(payload: &[u8]) -> Option<(u64, bool)> {
    let mut r = Reader::new(payload);
    match r.u8()? {
        TAG_SUMMARY | TAG_ADOPT | TAG_REVISE => Some((r.u64()?, false)),
        TAG_PEER_SUMMARY => {
            r.u8()?;
            Some((r.u64()?, false))
        }
        TAG_VOID => {
            r.u8()?;
            Some((r.u64()?, false))
        }
        TAG_CLAIM => {
            r.u8()?;
            r.u8()?;
            get_body(&mut r).map(|body| (body.window.number, true))
        }
        _ => None,
    }
}

/// The member, lane, window and body hash of the checkpoint of a member that a frame of the log
/// holds, if it holds one (`TAG_CLAIM`).
pub fn frame_claim(payload: &[u8]) -> Option<(usize, LaneKind, u64, Hash)> {
    let mut r = Reader::new(payload);
    if r.u8()? != TAG_CLAIM {
        return None;
    }
    let member = usize::from(r.u8()?);
    let lane = LaneKind::from_tag(r.u8()?)?;
    let body = get_body(&mut r)?;
    Some((member, lane, body.window.number, body_hash(&body)))
}

/// The window and input hash of the node's own summary that a frame of the log holds, if it holds one.
pub fn frame_own_summary(payload: &[u8]) -> Option<(u64, Hash)> {
    let mut r = Reader::new(payload);
    if r.u8()? != TAG_SUMMARY {
        return None;
    }
    let summary = get_summary(&mut r)?;
    Some((summary.window, summary.inputs))
}

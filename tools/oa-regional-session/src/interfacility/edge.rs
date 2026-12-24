//! The edge of the session toward its neighbours: what has arrived waits here for the next cutoff,
//! and what the bridge wants sent waits for its record to be on disk (OA-IFC-034). In process; no
//! socket is opened here.

use super::NeighbourInput;
use std::collections::VecDeque;

/// The most frames of one neighbour that wait; one more is dropped and counted. The link sends an
/// exchange again, and a statement is made again every ten seconds.
pub const MAX_WAITING: usize = 256;
/// The most frames a cutoff takes, over all neighbours, one from each in turn.
pub const MAX_FRAMES_A_STEP: usize = 128;

// A7.2: cold struct, size guard waived; one per session that has a neighbour.
pub struct Edge {
    waiting: Vec<VecDeque<Vec<u8>>>,
    /// Whose turn it is.
    turn: usize,
    /// The frames to send, each with the number of the record it came from.
    out: VecDeque<(u64, usize, Vec<u8>)>,
    /// The frames dropped for each neighbour.
    pub dropped: Vec<u64>,
}

impl Edge {
    pub fn new(neighbours: usize) -> Self {
        Self {
            waiting: vec![VecDeque::new(); neighbours],
            turn: 0,
            out: VecDeque::new(),
            dropped: vec![0; neighbours],
        }
    }

    /// A frame has arrived; false when it is dropped.
    pub fn arrived(&mut self, neighbour: usize, frame: Vec<u8>) -> bool {
        let Some(queue) = self.waiting.get_mut(neighbour) else {
            return false;
        };
        if queue.len() >= MAX_WAITING {
            if let Some(count) = self.dropped.get_mut(neighbour) {
                *count = count.saturating_add(1);
            }
            return false;
        }
        queue.push_back(frame);
        true
    }

    /// The inputs of the cutoff at `now_ns`: the frames whose turn it is, then the tick.
    pub fn inputs(&mut self, now_ns: i64) -> Vec<NeighbourInput> {
        let mut inputs = Vec::new();
        let count = self.waiting.len();
        // Every neighbour passed over in a row has nothing waiting.
        let mut passed = 0;
        while passed < count && inputs.len() < MAX_FRAMES_A_STEP {
            let at = self.turn;
            self.turn = (at + 1) % count;
            match self.waiting.get_mut(at).and_then(VecDeque::pop_front) {
                Some(bytes) => {
                    passed = 0;
                    inputs.push(NeighbourInput::Frame {
                        neighbour: u8::try_from(at).unwrap_or(u8::MAX),
                        now_ns,
                        bytes,
                    });
                }
                None => passed += 1,
            }
        }
        inputs.push(NeighbourInput::Tick { now_ns });
        inputs
    }

    /// Keeps what the input logged as `record` wants sent.
    pub fn hold(&mut self, record: u64, frames: Vec<(usize, Vec<u8>)>) {
        let frames = frames.into_iter();
        self.out
            .extend(frames.map(|(to, frame)| (record, to, frame)));
    }

    /// The frames whose records are among the first `on_disk` of the log, in order.
    pub fn release(&mut self, on_disk: u64) -> Vec<(usize, Vec<u8>)> {
        let ready = self.out.partition_point(|(record, ..)| *record < on_disk);
        self.out
            .drain(..ready)
            .map(|(_, to, frame)| (to, frame))
            .collect()
    }
}

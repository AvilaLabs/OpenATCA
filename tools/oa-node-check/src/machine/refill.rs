//! The reports of a window the comparison lane could not hold, read back from the node's log
//! (shell, row w5-13 part 2, OA-NOD-056).
//!
//! The lane holds the reports of so many windows at once ([`crate::lane::MAX_OPEN_WINDOWS`]).
//! While windows are not being adopted (the node is on battery, late frames hold the lane, or a
//! restart reads a log that is ahead of the lane), more become due than it holds, and it drops the
//! reports of the later ones. The log has every feed batch: the node notes where the batches of
//! each window not yet adopted are, and when such a window's turn comes reads them back, a
//! window at a time and no more than the replay rate in a tick, before it signs a summary of it.
//! So a node never says of a window what it lost a report of.
//!
//! A log that does not give a window back whole ends the comparison, not the node: it says which
//! windows it did not compare and runs standalone, with its live lane, its feed log and its live
//! checkpoints as they were (`comparison_lost`). A log that cannot be written is another thing, and
//! still stops the node: the shell cannot do what a `Write` asks.
//!
//! What is read back is what the lane was given: `Engine::reports_of` has the rule of the lane for a
//! report measured too far ahead of the cutoff it came with (OA-NOD-056).

use super::*;

/// What the node holds of windows the lane dropped.
// A7.2: cold struct, size guard waived: one per node
pub(super) struct State<I> {
    /// For each window not yet adopted: the ranges of the log that hold its batches.
    batches: BTreeMap<u64, Vec<(u64, u64)>>,
    /// The window being read, how far its ranges were read, what was asked for, and the reports
    /// found, in the order of the log.
    reading: Option<Reading<I>>,
    /// The windows read back and not yet adopted, each with its reports.
    done: BTreeMap<u64, Vec<I>>,
    /// The windows a read began for in a tick: (tick, count).
    begun: (u64, u64),
}

// A7.2: cold struct, size guard waived: one per node
struct Reading<I> {
    window: u64,
    offset: u64,
    len: u64,
    items: Vec<I>,
    leaves: BTreeSet<Hash>,
}

impl<I> Default for State<I> {
    fn default() -> Self {
        Self {
            batches: BTreeMap::new(),
            reading: None,
            done: BTreeMap::new(),
            begun: (0, 0),
        }
    }
}

impl<E: Engine> Machine<E> {
    /// Notes that the frame of a feed batch at `start..end` of the log has reports of these
    /// windows.
    pub(super) fn note_batch(&mut self, input: &E::Input, start: u64, end: u64) {
        if self.power.log_failed {
            return;
        }
        let mut last = None;
        for window in E::windows_of(input) {
            if window < self.next || last == Some(window) {
                continue;
            }
            last = Some(window);
            let ranges = self.refill.batches.entry(window).or_default();
            match ranges.last_mut() {
                Some(range) if range.1 >= start => range.1 = range.1.max(end),
                _ => ranges.push((start, end)),
            }
        }
    }

    /// Forgets what was held for the windows adopted.
    pub(super) fn refill_adopted(&mut self) {
        let next = self.next;
        self.refill.batches = self.refill.batches.split_off(&next);
        self.refill.done = self.refill.done.split_off(&next);
    }

    /// The reports of a window to sign a summary of: what the lane holds, or what was read back
    /// for a window it dropped. `None` while that is not read yet.
    pub(super) fn own_reports(&self, window: u64) -> Option<Vec<E::Item>> {
        if let Some(items) = self.refill.done.get(&window) {
            return Some(items.clone());
        }
        (!self.engine.dropped(window)).then(|| self.engine.local(window))
    }

    /// Begins to read back the next window the lane dropped, among those that may be frozen, if
    /// none is being read and the tick's share is not spent.
    pub(super) fn refill_step(&mut self) {
        if self.refill.reading.is_some() {
            return;
        }
        let rate = E::REPLAY_WINDOWS_PER_TICK.max(1);
        let end = self.next.saturating_add(self.cfg.keep_windows);
        let mut window = self.next;
        while window < end && self.engine.is_ready(window) {
            if self.refill.done.contains_key(&window) || !self.engine.dropped(window) {
                window += 1;
                continue;
            }
            let (tick, begun) = self.refill.begun;
            let begun = if tick == self.ticks { begun } else { 0 };
            if begun >= rate {
                return;
            }
            self.refill.begun = (self.ticks, begun + 1);
            let reading = Reading {
                window,
                offset: 0,
                len: 0,
                items: Vec::new(),
                leaves: BTreeSet::new(),
            };
            if self.refill_on(reading, 0) {
                return;
            }
            window += 1;
        }
    }

    /// Asks for the next range of the window past `from`, or takes the window as read. True if a
    /// read is on its way.
    fn refill_on(&mut self, mut reading: Reading<E::Item>, from: u64) -> bool {
        let next = self
            .refill
            .batches
            .get(&reading.window)
            .and_then(|ranges| ranges.iter().find(|(_, end)| *end > from));
        if let Some((start, end)) = next {
            reading.offset = (*start).max(from);
            reading.len = end - reading.offset;
            self.out.push(Action::ReadLog {
                offset: reading.offset,
                len: reading.len,
            });
            self.refill.reading = Some(reading);
            return true;
        }
        for item in &reading.items {
            self.items
                .entry((reading.window, E::leaf(item)))
                .or_insert_with(|| item.clone());
        }
        self.refill.done.insert(reading.window, reading.items);
        false
    }

    /// The bytes of the log read for a window, if the read at `offset` is one of those. A range
    /// that does not come whole, or a batch in it that does not read, ends the comparison.
    pub(super) fn on_refill_read(&mut self, offset: u64, bytes: &[u8]) -> bool {
        let Some(mut reading) = self.refill.reading.take_if(|r| r.offset == offset) else {
            return false;
        };
        let (log_frames, used, tail) = frames(bytes);
        let mut whole = u64::try_from(bytes.len()).is_ok_and(|n| n == reading.len)
            && tail == Tail::Clean
            && used == bytes.len();
        for payload in log_frames {
            if payload.first() != Some(&TAG_BATCH) {
                continue;
            }
            let Some(input) = E::decode_input(payload.get(1..).unwrap_or(&[])) else {
                whole = false;
                break;
            };
            for (window, item) in E::reports_of(&input) {
                if window == reading.window
                    && reading.items.len() < E::MAX_ITEMS
                    && E::verify(&item, window)
                    && reading.leaves.insert(E::leaf(&item))
                {
                    reading.items.push(item);
                }
            }
        }
        if !whole {
            self.comparison_lost();
            return true;
        }
        let done = reading.offset.saturating_add(reading.len);
        // A batch written since the read was asked for is read too.
        self.refill_on(reading, done);
        true
    }
}

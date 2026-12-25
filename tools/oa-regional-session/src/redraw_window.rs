//! Console redraws counted over a rolling window of frames (row w2-66, OA-REG-082). The count that
//! limits a burst of redraws never ends a session: it is the redraws made in the last
//! [`WINDOW_FRAMES`] frames, and it falls as frames pass. The structure is a ring of
//! [`WINDOW_FRAMES`] counters, 256 bytes, whether the session has run two hours or seventy-two.
//! The clock is the frame sequence, so a replay from the input log counts the same.

use oa_field_codec::{CodecError, Dec, Enc};

/// Frames the window covers. At the one-second cadence of the whole-NAS replay, one minute.
pub const WINDOW_FRAMES: usize = 64;

/// Redraws made in each of the last [`WINDOW_FRAMES`] frames, and their sum.
#[derive(Clone, Debug)]
pub struct RedrawWindow {
    slots: [u32; WINDOW_FRAMES],
    sum: usize,
    /// The newest frame the window has been moved to.
    frame: u64,
}

impl Default for RedrawWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl RedrawWindow {
    pub const fn new() -> Self {
        Self {
            slots: [0; WINDOW_FRAMES],
            sum: 0,
            frame: 0,
        }
    }

    /// Appends the window (a session's state).
    pub(crate) fn encode(&self, enc: &mut Enc) {
        let RedrawWindow {
            slots,
            // The sum of the slots.
            sum: _,
            frame,
        } = self;
        for slot in slots {
            enc.u32(*slot);
        }
        enc.u64(*frame);
    }

    /// Reads what [`RedrawWindow::encode`] wrote.
    pub(crate) fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.slots = dec.u32s()?;
        self.sum = self.slots.iter().map(|&n| n as usize).sum();
        self.frame = dec.u64()?;
        Ok(())
    }

    /// Redraws in the window now.
    pub fn used(&self) -> usize {
        self.sum
    }

    /// Moves the window to `frame`. The frames it leaves behind drop their counts; a frame that
    /// is not newer than the window's leaves it as it is.
    pub fn advance_to(&mut self, frame: u64) {
        if frame <= self.frame {
            return;
        }
        let gap = frame - self.frame;
        if gap >= WINDOW_FRAMES as u64 {
            self.slots = [0; WINDOW_FRAMES];
            self.sum = 0;
        } else {
            for f in self.frame + 1..=frame {
                if let Some(slot) = self.slots.get_mut((f % WINDOW_FRAMES as u64) as usize) {
                    self.sum -= *slot as usize;
                    *slot = 0;
                }
            }
        }
        self.frame = frame;
    }

    /// Counts one redraw in the window's newest frame. `false` when that frame's counter is full
    /// (4,294,967,295 redraws in one frame, far past any limit); nothing is counted then.
    #[must_use]
    pub fn add(&mut self) -> bool {
        let Some(slot) = self
            .slots
            .get_mut((self.frame % WINDOW_FRAMES as u64) as usize)
        else {
            return false;
        };
        match slot.checked_add(1) {
            Some(next) => {
                *slot = next;
                self.sum += 1;
                true
            }
            None => false,
        }
    }

    /// The newest frame the window has been moved to. Tests only.
    #[cfg(test)]
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// Sets the window's whole count into its newest frame. Tests only.
    #[cfg(test)]
    pub fn set_used(&mut self, used: usize) {
        self.slots = [0; WINDOW_FRAMES];
        if let Some(slot) = self
            .slots
            .get_mut((self.frame % WINDOW_FRAMES as u64) as usize)
        {
            *slot = used as u32;
        }
        self.sum = used;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redraws_leave_the_window_as_frames_pass() {
        let mut w = RedrawWindow::new();
        for f in 1..=10u64 {
            w.advance_to(f);
            for _ in 0..3 {
                assert!(w.add());
            }
        }
        assert_eq!(w.used(), 30);
        // The window is 64 frames: frame 1's three redraws leave when frame 65 arrives.
        w.advance_to(64);
        assert_eq!(w.used(), 30);
        w.advance_to(65);
        assert_eq!(w.used(), 27);
        w.advance_to(74);
        assert_eq!(w.used(), 0);
    }

    #[test]
    fn a_gap_of_a_window_or_more_empties_it_and_an_old_frame_changes_nothing() {
        let mut w = RedrawWindow::new();
        w.advance_to(5);
        assert!(w.add());
        w.advance_to(3);
        assert_eq!(w.used(), 1);
        w.advance_to(5 + WINDOW_FRAMES as u64);
        assert_eq!(w.used(), 0);
        assert!(w.add());
        w.advance_to(u64::MAX);
        assert_eq!(w.used(), 0);
    }

    #[test]
    fn the_window_is_the_same_size_after_a_hundred_thousand_frames() {
        let mut w = RedrawWindow::new();
        for f in 1..=100_000u64 {
            w.advance_to(f);
            assert!(w.add());
        }
        assert_eq!(w.used(), WINDOW_FRAMES);
        assert_eq!(std::mem::size_of::<RedrawWindow>(), 4 * WINDOW_FRAMES + 16);
    }
}

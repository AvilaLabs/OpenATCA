//! The device session's virtual terminal: what the console does while the terminal is another
//! user's, and the idle limit, which counts only while it is the console's own (OA-REG-016).

use super::*;
use crate::session_change::{timed_field, Change};
use oa_display_present::{InputDeviceError, InputSnapshot};

/// What the loop needs of the input device while the terminal is away and at its return.
pub(super) trait Keys {
    /// Waits at most `wait_ms` for one record and drops it.
    fn discard(&mut self, wait_ms: u32) -> Result<(), InputDeviceError>;
    /// Drops what is queued and reads the state of the keys.
    fn resync(&mut self) -> Result<InputSnapshot, InputDeviceError>;
}

impl Keys for oa_display_present::EvdevInput {
    fn discard(&mut self, wait_ms: u32) -> Result<(), InputDeviceError> {
        self.read_record(wait_ms).map(|_| ())
    }

    fn resync(&mut self) -> Result<InputSnapshot, InputDeviceError> {
        self.resynchronize(1024, 1000)
    }
}

/// The terminal as the loop sees it.
pub(super) struct Terminal {
    /// The start of the session's monotonic clock.
    start: Instant,
    pub(super) idle_limit_seconds: u64,
    /// The last usable key, or the last return of the terminal when that is later.
    pub(super) last_input: Instant,
    /// When the terminal was left, on the session's clock, and the console redraws used then;
    /// `None` while the terminal is the console's own.
    away: Option<(u64, usize)>,
    /// Input records dropped since the last return.
    discarded: u32,
}

impl Terminal {
    pub(super) fn new(start: Instant, idle_limit_seconds: u64) -> Self {
        Self {
            start,
            idle_limit_seconds,
            last_input: Instant::now(),
            away: None,
            discarded: 0,
        }
    }

    /// Counts an input record that came while the terminal was not the console's own.
    pub(super) fn count_discarded(&mut self) -> Result<(), String> {
        self.discarded = self
            .discarded
            .checked_add(1)
            .ok_or("inactive input discard counter overflow; REPORT TO TECHNICIAN")?;
        Ok(())
    }

    /// The terminal's part of a pass of the loop; `active` says whether the terminal is the
    /// console's own. True when the pass ends here: the terminal is away, or has just come back.
    pub(super) fn pass(
        &mut self,
        runner: &mut SessionRunner,
        keys: &mut dyn Keys,
        active: bool,
        line: &mut String,
        shift: &mut bool,
    ) -> Result<bool, String> {
        if !active {
            if self.away.is_none() {
                *shift = false;
                self.leave(runner, line)?;
            }
            self.away_pass(runner, keys)?;
            return Ok(true);
        }
        if let Some(left) = self.away.take() {
            line.clear();
            *shift = false;
            self.come_back(runner, keys, left)?;
            return Ok(true);
        }
        if self.last_input.elapsed().as_secs() >= self.idle_limit_seconds {
            return Err("native console idle limit reached; start the console again".into());
        }
        Ok(false)
    }

    /// Clears what the operator had begun, for whoever returns may be someone else.
    fn leave(&mut self, runner: &mut SessionRunner, line: &mut String) -> Result<(), String> {
        let discarded_commands = runner.queue.len();
        let pending_bytes = line.len();
        // While the ACTOR is still known.
        runner.record_change(
            Change::TerminalAway,
            clock_stamp(self.start)?,
            &timed_field(
                "commands_dropped",
                u64::try_from(discarded_commands).unwrap_or(u64::MAX),
            ),
        )?;
        runner.queue.clear();
        runner.selected = None;
        runner.actor = None;
        line.clear();
        runner.input_loss_unresolved = true;
        let clear_digest = if runner.current_frame.is_some() {
            runner.clear_selection_event("VT_RELEASE", false)?
        } else {
            None
        };
        let stamp = clock_stamp(self.start)?;
        runner.journal_event(format!(
            "VT_RELEASE\t{discarded_commands}\t{pending_bytes}\t{}\t{}\t{}\t{}\n",
            cutoff_ns(runner),
            self.discarded,
            stamp.wall_ms,
            stamp.monotonic_ns
        ))?;
        if let Some(digest) = clear_digest {
            runner.journal_event(format!(
                "VT_CLEAR_SELECTION\t{}\n",
                oa_sha256::to_hex(&digest)
            ))?;
        }
        self.away = Some((stamp.monotonic_ns, runner.console_redraws.used()));
        Ok(())
    }

    /// What a pass does with the terminal its own, but for the picture and the keys. The log's
    /// writer is looked at too, for no input may come to find that it failed.
    fn away_pass(&mut self, runner: &mut SessionRunner, keys: &mut dyn Keys) -> Result<(), String> {
        runner.service()?;
        runner.settle_digests()?;
        // Nobody is at the picture: there is no frame to wait for.
        runner.frame_out();
        if let Some(log) = runner.log.as_mut() {
            log.look_at_writer();
        }
        runner.tell_log_stop()?;
        match keys.discard(IDLE_PASS_WAIT_MS) {
            Ok(()) => self.count_discarded(),
            Err(error) if is_idle_input_timeout(&error) => Ok(()),
            Err(error) => Err(format!(
                "evdev input while VT inactive: {error:?}; REPORT TO TECHNICIAN"
            )),
        }
    }

    /// Takes the terminal back, `left` as [`Terminal::leave`] noted it. A console row drawn while
    /// it was away (an entry's result, a failed write) stays, and nobody has seen it: the notice
    /// of the return is drawn only when there is none.
    fn come_back(
        &mut self,
        runner: &mut SessionRunner,
        keys: &mut dyn Keys,
        (left_ns, redraws): (u64, usize),
    ) -> Result<(), String> {
        let snapshot = keys
            .resync()
            .map_err(|e| format!("VT reacquire input resynchronization: {e:?}"))?;
        runner.input_loss_unresolved = false;
        let stamp = clock_stamp(self.start)?;
        runner.journal_event(format!(
            "VT_REACQUIRE\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.discarded,
            snapshot.discarded_records,
            snapshot.relative_motion_lost,
            oa_sha256::to_hex(&input_snapshot_key_sha256(&snapshot)),
            cutoff_ns(runner),
            stamp.wall_ms,
            stamp.monotonic_ns,
            stamp.monotonic_ns.saturating_sub(left_ns)
        ))?;
        runner.record_change(
            Change::TerminalBack,
            stamp,
            &timed_field("away_ns", stamp.monotonic_ns.saturating_sub(left_ns)),
        )?;
        self.discarded = 0;
        self.last_input = Instant::now();
        if runner.console_redraws.used() == redraws {
            runner.notice_overlay("VT REACQUIRED; READY", runner.next_action, stamp)?;
        }
        Ok(())
    }
}

impl SessionRunner {
    /// The picture of the last cutoff has left the session: a log file that is due is begun.
    pub(super) fn frame_out(&mut self) {
        if let Some(log) = self.log.as_mut() {
            log.frame_out(&mut self.runtime);
        }
    }
}

/// The engine time of the frame shown, 0 before the first.
fn cutoff_ns(runner: &SessionRunner) -> i64 {
    runner
        .current_frame
        .as_ref()
        .map_or(0, |frame| frame.surveillance.time_ns)
}

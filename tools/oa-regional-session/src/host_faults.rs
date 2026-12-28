//! What the host the engine runs on does to it, and what the display is told (row w5-05, OA-REG-109
//! to OA-REG-111, `docs/design/OS_FAULTS.md`). Shell.
//!
//! Three things are detected here, by the shell that holds both clocks, and each is written to the
//! input log as a `HostNotice` record before the cutoff whose frame first shows it, so a replay of
//! the log shows the same status at the same frame (as the "log behind" line does, OA-REG-078):
//!
//! - the engine was restarted and rebuilt itself from its log: the time the picture was absent;
//! - the host's wall clock stepped against its monotonic clock, forward or back;
//! - the engine's frame was late against its deadline.
//!
//! The engine's own decisions run on sensor time and read none of this. A clock that jumps changes
//! no alert, no coast and no age; the status says the log's wall times are not to be trusted from
//! that cutoff on.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::entry_audit::Stamp;

mod state;
pub(crate) use state::{
    flag_and_minutes_decode, flag_and_minutes_encode, host_faults_decode, host_faults_encode,
};

std::thread_local! {
    static THREAD_FRAME_TIME: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Gives the time, in nanoseconds, each frame of the console sessions this thread starts takes, and
/// the display's report of it, so that a test which compares the frames of two runs does not compare
/// how busy the machine was in each. Nothing in the product calls it; `None` is the clock's time.
#[doc(hidden)]
pub fn set_thread_frame_time(ns: Option<u64>) {
    THREAD_FRAME_TIME.with(|cell| cell.set(ns));
}

pub(crate) fn thread_frame_time() -> Option<u64> {
    THREAD_FRAME_TIME.with(|cell| cell.get())
}

/// The file beside the log in which a panic writes its reason before the process ends.
pub const PANIC_EXTENSION: &str = "panic";

/// Where the panic hook writes its reason, set when the first log is made.
static PANIC_BESIDE: OnceLock<PathBuf> = OnceLock::new();

/// The file the panic reason of the run that wrote `log` is in: `<log>.panic`.
pub fn panic_path(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".");
    name.push(PANIC_EXTENSION);
    PathBuf::from(name)
}

/// Names the file the panic hook writes to. Only the first call counts: one run, one log.
pub fn note_panic_path(path: PathBuf) {
    let _ = PANIC_BESIDE.set(path);
}

/// Makes any panic, in any thread, end the whole process at once (row w5-05, OA-REG-114). A panic
/// in a thread other than the main one would otherwise end that thread only, and the process
/// would run on with a picture nothing updates; a panic in the sync worker is caught and turned
/// into a log stop, which keeps the process running with a log that no longer grows. The hook
/// writes the thread and the reason to stderr and, once a log exists, to `<log>.panic` (a new file,
/// synced), and aborts. It runs before any unwinding, so no catch of a panic is reached and nothing
/// that is caught can keep the process alive. A restart reads the file back (`Resumed::panic`).
pub fn install_panic_abort() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let text = format!(
            "panic in thread {}: {info}\n",
            thread.name().unwrap_or("unnamed")
        );
        let _ = std::io::stderr().write_all(text.as_bytes());
        if let Some(path) = PANIC_BESIDE.get() {
            if let Ok(mut file) = crate::input_log_file::create_new(path) {
                let _ = file.write_all(text.as_bytes());
                let _ = file.sync_all();
            }
        }
        std::process::abort();
    }));
}

/// A restart notice: the picture was absent.
pub const CLASS_RESTARTED: u8 = 1;
/// A clock step notice: the value is the step in milliseconds, positive forward.
pub const CLASS_CLOCK_STEP: u8 = 2;
/// A late-frame notice: the value is the lateness in milliseconds, 0 for the notice cleared.
pub const CLASS_LATE: u8 = 3;
/// A restart notice of a run whose log had stopped before it ended: the picture went on past the
/// log's last cutoff for a time nothing holds, so the value is the most it can have been absent.
pub const CLASS_RESTARTED_AT_MOST: u8 = 4;

/// A step of the frame number at a restart: the value is how far past the count of its frames the
/// engine numbers them from then on ([`number_step`]). It makes no status.
pub const CLASS_FRAME_NUMBER: u8 = 5;

/// Whether a supervisor is there that would end this engine if it hung: the value is 1 while none is,
/// and 0 when there is one again.
pub const CLASS_SUPERVISOR: u8 = 6;
/// Whether a standby in step is there: the value is 1 while none is, 0 when there is one again, and
/// [`WITHOUT_STANDBY`] at the start of a session that is run without one on purpose.
pub const CLASS_STANDBY: u8 = 7;
/// The value of [`CLASS_STANDBY`] at the start of a session with no standby and no supervisor by choice.
pub const WITHOUT_STANDBY: i64 = 2;
/// An engine that took over lacks cutoffs that its feed gave before it was in step. The value is not read.
pub const CLASS_CUTOFFS_LACKING: u8 = 8;
/// What an engine that took over could not carry of the old audit chain: the value is the count of records
/// of entries that are not in force, or 0 when the chain itself could not be carried.
pub const CLASS_CHAIN_LEFT: u8 = 9;

/// What the frame number steps by at a restart beside the time of absence: the frames of twelve days.
const NUMBER_STEP: i64 = 1 << 20;

/// The log could not go on in a new file (value 1), or can again (0). Until it can, the file it is in
/// goes on, to its limit.
pub const CLASS_NEXT_FILE: u8 = 10;
/// The newest state of the session is old: the value is its age in minutes, or 0 when there is a
/// newer one. Until then a restart replays the log from that state or from its start.
pub const CLASS_STATE_OLD: u8 = 11;

/// `StatusRecord::subject` of the restart status of kind 24.
pub const SUBJECT_RESTARTED: u8 = 0;
/// The clock step status.
pub const SUBJECT_CLOCK_STEP: u8 = 1;
/// The late-frame status.
pub const SUBJECT_LATE: u8 = 2;
/// No supervisor, no standby, and a session started without them.
pub const SUBJECT_NO_SUPERVISOR: u8 = 3;
pub const SUBJECT_NO_STANDBY: u8 = 4;
pub const SUBJECT_WITHOUT_STANDBY: u8 = 5;
/// What an engine that took over lacks of the one before.
pub const SUBJECT_CUTOFFS_LACKING: u8 = 6;
pub const SUBJECT_CHAIN_LEFT: u8 = 7;
/// The status that the log could not go on in a new file.
pub const SUBJECT_NEXT_FILE: u8 = 8;
/// The status that frames were too long for a display to be sent. The session sees it in the frames it
/// makes, so no record of the log gives it: a replay makes the same frames.
pub const SUBJECT_TOO_LARGE: u8 = 9;
/// The status that the newest state of the session is old.
pub const SUBJECT_STATE_OLD: u8 = 10;

/// How long a restart or a clock step notice stands, in engine (sensor) time. The notice is a
/// one-time event; sixty seconds is the gap at which the tracker has dropped every track, so a
/// controller who looked away for that long still sees it.
pub const NOTICE_SHOWN_NS: i64 = 60_000_000_000;

/// The disagreement of the wall clock with the monotonic clock, over one cutoff period, at which
/// the wall clock is said to have stepped. A disciplined clock is slewed at most 500 parts per
/// million (the limit of `adjtime` and of NTP's slew), which is 30 ms over 60 s between
/// cutoffs; one second is 33 times that, and is the cutoff period, so a smaller step cannot reorder
/// two cutoffs of the log.
pub const CLOCK_STEP_LIMIT_MS: i64 = 1_000;

/// The deadline of a frame, from its receipt cutoff to the frame published: the next cutoff, one
/// second later. It is the deadline `regional-scale-load --pace` counts missed (`whole_nas_pace`).
pub const FRAME_DEADLINE_NS: u64 = 1_000_000_000;

/// A clock step is published to this many milliseconds, the resolution of the words (a tenth of a
/// second): the two clocks are read at different instants, a few milliseconds apart, and a step of
/// an hour is not 3,600,002 ms.
pub const CLOCK_STEP_ROUND_MS: i64 = 100;

/// Lateness is published in steps of this many milliseconds, so a frame a little later than the one
/// before does not write a record. One tenth of the deadline.
pub const LATE_STEP_MS: u64 = 100;

/// Frames on time in a row before the late notice is cleared: three, so one quick frame between
/// two late ones does not clear it and raise it again.
pub const LATE_CLEAR_FRAMES: u32 = 3;

/// Lateness is capped at this many milliseconds in the notice (a day), so a stalled engine's first
/// frame does not overflow the record.
pub const LATE_MAX_MS: u64 = 86_400_000;

/// The ends of the first three texts, in `docs/operations/messages.toml` as MSG-700 to MSG-702; the
/// words before the number are in the template of each row.
const RESTARTED_END: &str = " S - REPORT TO TECHNICIAN";
const CLOCK_STEP_END: &str = " S - LOG TIMES NOT RELIABLE - REPORT TO TECHNICIAN";
const LATE_END: &str = " MS - REPORT TO TECHNICIAN";
/// MSG-850 to MSG-852.
const NO_SUPERVISOR: &str = "NO SUPERVISOR - ENGINE HANG NOT COVERED - REPORT TO TECHNICIAN";
const NO_STANDBY: &str = "NO STANDBY - ENGINE LOSS ENDS THE PICTURE - REPORT TO TECHNICIAN";
const STARTED_WITHOUT: &str = "SESSION STARTED WITHOUT A STANDBY";
/// MSG-880 to MSG-882; the count comes before the last.
const CUTOFFS_LACKING: &str = "UPDATES MISSED AT THE ENGINE CHANGE - REPORT TO TECHNICIAN";
const CHAIN_NOT_CARRIED: &str =
    "AUDIT RECORDS MAY BE MISSING AFTER THE ENGINE CHANGE - REPORT TO TECHNICIAN";
const CHAIN_AHEAD: &str =
    " AUDITED ENTRIES NOT IN FORCE AFTER THE ENGINE CHANGE - REPORT TO TECHNICIAN";
/// MSG-841.
const NEXT_FILE: &str = "INPUT LOG CANNOT START ITS NEXT FILE - REPORT TO TECHNICIAN";
/// The end of MSG-885; the minutes come before it.
const STATE_OLD_END: &str = " MIN OLD - A RESTART WILL BE SLOW - REPORT TO TECHNICIAN";

/// The end of MSG-884; the count comes before it.
const TOO_LARGE_END: &str = " PICTURES TOO LARGE TO SEND - REPORT TO TECHNICIAN";

/// The step, as the words of a status: whole seconds and a tenth.
fn seconds_text(ms: u64) -> String {
    format!("{}.{}", ms / 1000, ms % 1000 / 100)
}

/// One notice, as the input log records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostNotice {
    pub class: u8,
    pub value: i64,
}

/// What the runtime holds of the notices it was given, from which each frame's statuses are made.
// A7.2: cold struct, size guard waived; one per runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostFaults {
    /// The time the picture was absent, ms, whether that is only the most it can have been, and the
    /// engine time of the first frame that showed it.
    restarted: Option<(i64, bool, Option<i64>)>,
    /// The step, ms, and the engine time of the first frame that showed it.
    clock: Option<(i64, Option<i64>)>,
    /// The lateness standing, ms.
    late: Option<u64>,
    no_supervisor: bool,
    no_standby: bool,
    /// Whether the session was started without a standby, and the engine time of the first frame that
    /// showed it, until it has been shown.
    without: Option<Option<i64>>,
    /// The same of the cutoffs an engine that took over lacks, and of the chain with its count.
    lacking: Option<Option<i64>>,
    chain_left: Option<(i64, Option<i64>)>,
    /// How far the number of a frame is past the count of the run's frames ([`CLASS_FRAME_NUMBER`]).
    number_past: u64,
    /// The log could not go on in a new file.
    next_file: bool,
    /// The age in minutes of the newest state of the session, 0 while it is not old.
    state_old: u64,
    /// The frames too long to be sent, and the engine time of the first frame that showed the newest
    /// count.
    too_large: Option<(u64, Option<i64>)>,
}

impl HostNotice {
    /// Its line in the evidence of a log.
    pub(crate) fn evidence(self) -> String {
        format!("host notice {} {}", self.class, self.value)
    }
}

impl HostFaults {
    /// Takes one notice from the log. A class this version does not know is refused by name.
    pub fn apply(&mut self, notice: HostNotice) -> Result<(), String> {
        match notice.class {
            CLASS_RESTARTED | CLASS_RESTARTED_AT_MOST => {
                let at_most = notice.class == CLASS_RESTARTED_AT_MOST;
                self.restarted = Some((notice.value.max(0), at_most, None));
            }
            CLASS_CLOCK_STEP => self.clock = Some((notice.value, None)),
            CLASS_LATE => {
                self.late = u64::try_from(notice.value).ok().filter(|ms| *ms > 0);
            }
            CLASS_SUPERVISOR => self.no_supervisor = notice.value != 0,
            CLASS_STANDBY if notice.value == WITHOUT_STANDBY => self.without = Some(None),
            CLASS_STANDBY => self.no_standby = notice.value != 0,
            CLASS_CUTOFFS_LACKING => self.lacking = Some(None),
            CLASS_CHAIN_LEFT => self.chain_left = Some((notice.value, None)),
            CLASS_FRAME_NUMBER => {
                let step = u64::try_from(notice.value).map_err(|_| "frame number step back")?;
                self.number_past = self.number_past.wrapping_add(step);
            }
            CLASS_NEXT_FILE => self.next_file = notice.value != 0,
            CLASS_STATE_OLD => self.state_old = u64::try_from(notice.value).unwrap_or(0),
            other => return Err(format!("host notice of unknown class {other}")),
        }
        Ok(())
    }

    /// Takes the length of a frame just made. One that no display can be sent is counted, and the
    /// count stands [`NOTICE_SHOWN_NS`] from the first frame that shows its newest.
    pub fn frame_made(&mut self, bytes: usize) {
        if bytes > oa_display_interface::MAX_FRAME_BYTES {
            let before = self.too_large.map_or(0, |(count, _)| count);
            self.too_large = Some((before.saturating_add(1), None));
        }
    }

    /// The number a display is given with the run's frame `count`. Past 2^64 it goes on from 0: a
    /// display takes a lower number for a new frame, and one that stood still for a repeat.
    pub fn frame_number(&self, count: u64) -> u64 {
        count.wrapping_add(self.number_past)
    }

    /// The sum of the steps of the frame number.
    pub fn number_past(&self) -> u64 {
        self.number_past
    }

    /// The statuses of the frame at engine time `now_ns`: the subject and the words of each that
    /// stands. A restart, a clock step, a start without a standby, what a takeover lacks and the frames
    /// too long to send stand
    /// [`NOTICE_SHOWN_NS`] from the first frame that shows them; the others until they are cleared.
    pub fn standing(&mut self, now_ns: i64) -> [Option<(u8, String)>; 11] {
        let mut out = [const { None }; 11];
        if let Some((absent, at_most, from)) = self.restarted.as_mut() {
            let from = *from.get_or_insert(now_ns);
            if now_ns.saturating_sub(from) < NOTICE_SHOWN_NS {
                let seconds = seconds_text(absent.unsigned_abs());
                let absent = match (*at_most, *absent) {
                    // The wall clock was stepped back between the two runs: no bound is known.
                    (true, 0) => "UNKNOWN".to_owned(),
                    (true, _) => format!("UP TO {seconds}"),
                    (false, _) => seconds,
                };
                let text = format!("ENGINE RESTARTED - PICTURE ABSENT {absent}{RESTARTED_END}");
                out[0] = Some((SUBJECT_RESTARTED, text));
            } else {
                self.restarted = None;
            }
        }
        if let Some((step, from)) = self.clock.as_mut() {
            let from = *from.get_or_insert(now_ns);
            if now_ns.saturating_sub(from) < NOTICE_SHOWN_NS {
                let way = if *step >= 0 { "FORWARD" } else { "BACK" };
                let text = format!(
                    "HOST CLOCK STEPPED {way} {}{CLOCK_STEP_END}",
                    seconds_text(step.unsigned_abs())
                );
                out[1] = Some((SUBJECT_CLOCK_STEP, text));
            } else {
                self.clock = None;
            }
        }
        if let Some(ms) = self.late {
            out[2] = Some((SUBJECT_LATE, format!("PICTURE LATE {ms}{LATE_END}")));
        }
        if self.no_supervisor {
            out[3] = Some((SUBJECT_NO_SUPERVISOR, NO_SUPERVISOR.to_owned()));
        }
        if self.no_standby {
            out[4] = Some((SUBJECT_NO_STANDBY, NO_STANDBY.to_owned()));
        }
        let stands = |from: &mut Option<i64>| {
            now_ns.saturating_sub(*from.get_or_insert(now_ns)) < NOTICE_SHOWN_NS
        };
        self.without = self.without.take_if(stands);
        self.lacking = self.lacking.take_if(stands);
        self.chain_left = self.chain_left.take_if(|(_, from)| stands(from));
        self.too_large = self.too_large.take_if(|(_, from)| stands(from));
        if let Some((count, _)) = self.too_large {
            out[9] = Some((SUBJECT_TOO_LARGE, format!("{count}{TOO_LARGE_END}")));
        }
        if self.without.is_some() {
            out[5] = Some((SUBJECT_WITHOUT_STANDBY, STARTED_WITHOUT.to_owned()));
        }
        if self.lacking.is_some() {
            out[6] = Some((SUBJECT_CUTOFFS_LACKING, CUTOFFS_LACKING.to_owned()));
        }
        if let Some((ahead, _)) = self.chain_left {
            let text = match ahead {
                0 => CHAIN_NOT_CARRIED.to_owned(),
                ahead => format!("{ahead}{CHAIN_AHEAD}"),
            };
            out[7] = Some((SUBJECT_CHAIN_LEFT, text));
        }
        if self.next_file {
            out[8] = Some((SUBJECT_NEXT_FILE, NEXT_FILE.to_owned()));
        }
        if self.state_old > 0 {
            let text = format!("SESSION STATE {}{STATE_OLD_END}", self.state_old);
            out[10] = Some((SUBJECT_STATE_OLD, text));
        }
        out
    }

    /// Whether any notice stands.
    pub fn any(&self) -> bool {
        let host = self.restarted.is_some() || self.clock.is_some() || self.late.is_some();
        let lacks = self.lacking.is_some() || self.chain_left.is_some() || self.too_large.is_some();
        host || lacks
            || self.no_supervisor
            || self.no_standby
            || self.without.is_some()
            || self.next_file
            || self.state_old > 0
    }
}

/// How far the frame number steps at a restart, at `now_ms` of the host wall clock, from a log whose
/// last cutoff was logged at `last_logged`. The rebuilt count is that of the frames in the log, and
/// the old engine can have shown more. It showed fewer than one a millisecond, so the milliseconds
/// since that cutoff are past all of them, whether it wrote them to no log or an engine that took over
/// between did. [`NUMBER_STEP`] is for a wall clock stepped back: it alone is past the frames of
/// twelve days. An engine that takes over writes it once, before its first frame.
pub fn number_step(last_logged: Option<Stamp>, now_ms: i64) -> i64 {
    let absent = last_logged.map_or(0, |last| now_ms.saturating_sub(last.wall_ms));
    NUMBER_STEP.saturating_add(absent.max(0))
}

/// The time of absence in one step of the frame number ([`number_step`]), nanoseconds.
pub fn absent_ns(step: u64) -> i64 {
    let absent_ms = i64::try_from(step).map_or(0, |step| step.saturating_sub(NUMBER_STEP));
    absent_ms.max(0).saturating_mul(1_000_000)
}

/// The time the picture was absent across a restart, in milliseconds: from the last cutoff the
/// old run logged to the first cutoff of the new one, on the host wall clock. The monotonic clock
/// of a stamp counts from the start of its own process, so it cannot span a restart. Negative when
/// the wall clock was stepped back between the two.
pub fn absence_ms(last_logged: Stamp, first_new: Stamp) -> i64 {
    first_new.wall_ms.saturating_sub(last_logged.wall_ms)
}

/// How far the wall clock moved beyond the monotonic clock between two cutoffs of one process, in
/// milliseconds, positive forward; 0 when it is within [`CLOCK_STEP_LIMIT_MS`].
pub fn clock_step_ms(before: Stamp, after: Stamp) -> i64 {
    let wall = after.wall_ms.saturating_sub(before.wall_ms);
    let mono = i64::try_from(after.monotonic_ns.saturating_sub(before.monotonic_ns) / 1_000_000)
        .unwrap_or(i64::MAX);
    let step = wall.saturating_sub(mono);
    if step.abs() > CLOCK_STEP_LIMIT_MS {
        step
    } else {
        0
    }
}

/// `step` rounded to the nearest [`CLOCK_STEP_ROUND_MS`], half away from zero.
fn rounded_step(step: i64) -> i64 {
    let half = CLOCK_STEP_ROUND_MS / 2;
    i64::signum(step)
        * (step.abs().saturating_add(half) / CLOCK_STEP_ROUND_MS * CLOCK_STEP_ROUND_MS)
}

/// The lateness of a frame, in milliseconds past its deadline, or 0 when it was on time. Both
/// times are on the monotonic clock of one process.
pub fn lateness_ms(cutoff_monotonic_ns: u64, done_monotonic_ns: u64) -> u64 {
    let took = done_monotonic_ns.saturating_sub(cutoff_monotonic_ns);
    let past = took.saturating_sub(FRAME_DEADLINE_NS);
    if past == 0 {
        0
    } else {
        (past / 1_000_000).clamp(1, LATE_MAX_MS)
    }
}

/// The shell's watch on the host: given each cutoff's stamp and how long each frame took, the
/// notices to write to the log before the cutoff. It holds the one rule that clears a late notice.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostWatch {
    /// The stamp of the previous cutoff of this process.
    last: Option<Stamp>,
    /// The last stamp the old run logged, until the first cutoff after a restart, and whether its
    /// log had stopped by then.
    restarted_from: Option<(Stamp, bool)>,
    /// The lateness last published, rounded up to [`LATE_STEP_MS`], 0 for none.
    late_shown: u64,
    on_time_run: u32,
    /// A late-frame record that waits for the next cutoff.
    waiting: Option<HostNotice>,
}

impl HostWatch {
    /// A watch on a first run.
    pub fn new() -> Self {
        Self::default()
    }

    /// A watch on a run rebuilt from a log whose last cutoff had stamp `last_logged`. `log_stopped`
    /// is whether the old run went on after it (`Resumed::stopped`): the time since is then more
    /// than the picture was absent.
    pub fn after_restart(last_logged: Stamp, log_stopped: bool) -> Self {
        Self {
            restarted_from: Some((last_logged, log_stopped)),
            ..Self::default()
        }
    }

    /// The records to write before the cutoff with `stamp`: the restart, the clock step across it
    /// or within the run, and a late notice the last frame raised or cleared.
    pub fn before_cutoff(&mut self, stamp: Stamp) -> [Option<HostNotice>; 3] {
        let mut out = [None, None, None];
        if let Some((old, log_stopped)) = self.restarted_from.take() {
            let absent = absence_ms(old, stamp);
            out[0] = Some(HostNotice {
                class: if log_stopped {
                    CLASS_RESTARTED_AT_MOST
                } else {
                    CLASS_RESTARTED
                },
                value: absent.max(0),
            });
            // A wall clock stepped back across the restart cannot give the time absent.
            if absent < -CLOCK_STEP_LIMIT_MS {
                out[1] = Some(HostNotice {
                    class: CLASS_CLOCK_STEP,
                    value: rounded_step(absent),
                });
            }
        } else if let Some(before) = self.last {
            let step = clock_step_ms(before, stamp);
            if step != 0 {
                out[1] = Some(HostNotice {
                    class: CLASS_CLOCK_STEP,
                    value: rounded_step(step),
                });
            }
        }
        out[2] = self.waiting.take();
        self.last = Some(stamp);
        out
    }

    /// Reads how late the frame just published was; a change of the notice waits for the next
    /// cutoff's records. `cutoff` and `done` are on the monotonic clock of this process.
    pub fn after_frame(&mut self, cutoff_monotonic_ns: u64, done_monotonic_ns: u64) {
        let late = lateness_ms(cutoff_monotonic_ns, done_monotonic_ns);
        let rounded = late.div_ceil(LATE_STEP_MS) * LATE_STEP_MS;
        let next = if late > 0 {
            self.on_time_run = 0;
            rounded
        } else {
            self.on_time_run = self.on_time_run.saturating_add(1);
            if self.on_time_run >= LATE_CLEAR_FRAMES {
                0
            } else {
                self.late_shown
            }
        };
        if next != self.late_shown {
            self.late_shown = next;
            self.waiting = Some(HostNotice {
                class: CLASS_LATE,
                value: i64::try_from(next).unwrap_or(i64::MAX),
            });
        }
    }
}

/// The notices of what an engine that takes over lacks of the one before: cutoffs (`lacking`), and what
/// it found of the old audit `chain`.
pub fn of_takeover(
    lacking: bool,
    chain: &crate::entry_chain_start::Carried,
) -> [Option<HostNotice>; 2] {
    let notice = |class, value| HostNotice { class, value };
    let ahead = i64::try_from(chain.unknown).unwrap_or(i64::MAX);
    let left = if chain.fault.is_some() { 0 } else { ahead };
    [
        lacking.then_some(notice(CLASS_CUTOFFS_LACKING, 1)),
        (left > 0 || chain.fault.is_some()).then_some(notice(CLASS_CHAIN_LEFT, left)),
    ]
}

/// What stands behind an engine if it is lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cover {
    /// A supervisor runs, which ends the engine if it hangs and starts a standby when there is none.
    pub supervisor: bool,
    /// A standby is in step, or has not been out of step for long.
    pub standby: bool,
}

impl Cover {
    pub const FULL: Self = Self {
        supervisor: true,
        standby: true,
    };
}

/// The shell's watch on the engine's cover: the notices to write to the log before a cutoff. Only a
/// change is written.
#[derive(Clone, Copy, Debug)]
pub struct CoverWatch {
    said: Cover,
    /// Whether it has been said that the session has no cover by choice.
    without: bool,
}

impl Default for CoverWatch {
    fn default() -> Self {
        Self {
            said: Cover::FULL,
            without: false,
        }
    }
}

impl CoverWatch {
    /// `cover` is none for a session that is run without a standby on purpose.
    pub fn before_cutoff(&mut self, cover: Option<Cover>) -> [Option<HostNotice>; 2] {
        let Some(cover) = cover else {
            let first = !std::mem::replace(&mut self.without, true);
            let notice = HostNotice {
                class: CLASS_STANDBY,
                value: WITHOUT_STANDBY,
            };
            return [first.then_some(notice), None];
        };
        let said = std::mem::replace(&mut self.said, cover);
        let changed = |class, was: bool, is: bool| {
            (was != is).then_some(HostNotice {
                class,
                value: i64::from(!is),
            })
        };
        [
            changed(CLASS_SUPERVISOR, said.supervisor, cover.supervisor),
            changed(CLASS_STANDBY, said.standby, cover.standby),
        ]
    }
}

#[cfg(test)]
#[path = "host_faults_tests.rs"]
mod tests;

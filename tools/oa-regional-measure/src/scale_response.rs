//! How long a controller's command takes from delivery to the pixels that show it (OA-REG-080).
//! Shell (B1, B3, B7).
//!
//! The synthetic scale load runs through the real runtime with a file-backed input log and the
//! drawn scope, one receipt cutoff per frame interval of wall time. In each interval one command
//! from a fixed list is delivered at a seeded random instant. The clock starts at that instant,
//! not when the single thread gets to the command; the command is taken through the console's
//! own parser and the same logged inputs the console applies; the clock stops when the scope's
//! pixel buffer differs from the buffer before the command. A command whose pixels never change
//! is counted as not seen, never dropped. Wall time is measured and printed, never hashed
//! (RULESET B6). After the pixels change the console's own copy of the frame into a native frame
//! is timed, and the wait for the display's flip (the next refresh) is added as its bound, not
//! measured: no display is attached to a runner. The limit on the 95th percentile of that whole
//! time is [`LIMIT_P95_NS`], enforced by `.github/scripts/check_response_limit.py`.

use crate::alert_control::{AlertControlCommand, AlertControlRequest, CA_SUPPRESS_NS};
use crate::input_log::{Evidence, LogInput, Outcome};
use crate::input_log_file::FileLog;
use crate::measure_access::ctl_label;
use crate::operator::{parse_action, Action};
use crate::runtime::{
    regional_adaptation_sha256, regional_enable_holds, regional_hold_list, regional_pixels,
};
use crate::scale_load::ScaleLoad;
use crate::scale_run::{centre_for, new_runtime, percentile, profile_for, RunConfig};
use crate::stage_clock::STAGE_COUNT;
use std::path::Path;
use std::time::{Duration, Instant};

/// The console row holds this many printable bytes.
const ROW_BYTES: usize = 128;
/// The most intervals a run takes: each uses at most 4 of the profile's 8,192 console redraws.
pub const MAX_INTERVALS: u32 = 1_500;
/// The refresh rate the display is taken to run at, hertz. Ours: the console reads no mode.
pub const REFRESH_HZ: u64 = 60;
/// The longest the display's page flip waits after the copy: one refresh period, nanoseconds.
pub const FLIP_BOUND_NS: u64 = 1_000_000_000 / REFRESH_HZ;
/// The native frame the console copies the regional frame into (centred), pixels.
pub const NATIVE_WIDTH: u32 = 1920;
pub const NATIVE_HEIGHT: u32 = 1080;
/// The limit on the 95th percentile of the time from a command being delivered to the flip that
/// shows it (waiting, computing, the copy and one refresh period), per kind, nanoseconds. Ours,
/// stated in OA-REG-088; no FAA or EUROCONTROL figure is held in this repository.
pub const LIMIT_P95_NS: u64 = 250_000_000;
/// The audit file a run writes beside its log.
pub const AUDIT_FILE: &str = "entry-audit.log";

/// The four kinds of command, in the order the fixed list runs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A query: the list of holds.
    Query,
    /// An entry the console refuses, with its reason.
    Refused,
    /// A tool entry that changes only what is drawn.
    DisplayOnly,
    /// An entry recorded on the audit chain before it takes effect.
    Audited,
}

pub const KINDS: [Kind; 4] = [Kind::Query, Kind::Refused, Kind::DisplayOnly, Kind::Audited];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Query => "query",
            Kind::Refused => "refused",
            Kind::DisplayOnly => "display-only",
            Kind::Audited => "audited",
        }
    }

    /// The console line typed for this kind, naming the load's first and second aircraft.
    pub fn line(self, first: u32, other: u32) -> String {
        match self {
            Kind::Query => "HOLDS".to_owned(),
            Kind::Refused => "ACTOR 7".to_owned(),
            Kind::DisplayOnly => format!("RBL {first:X} 42.0,-86.0"),
            Kind::Audited => format!("CA_SUPPRESS {other:X}"),
        }
    }
}

/// What to measure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResponseConfig {
    pub run: RunConfig,
    /// Wall milliseconds between receipt cutoffs.
    pub period_ms: u64,
    /// The hold limits, given by the caller as the console takes them.
    pub holds: oa_hold::Config,
    /// A display of this size with the scope drawn at the same size, as the console does on a
    /// screen (OA-REG-089); none is the 1,920 by 1,080 native frame with the 962x600 scope.
    pub native: Option<(u32, u32)>,
    /// Measurement only: the frame digests of a command's inputs are not taken on the response
    /// path (the evidence then holds none), and the tool entry's frame is copied for the one that
    /// would be taken after the flip. Shows what the screen time would be if they were.
    pub digests_after: bool,
}

impl ResponseConfig {
    /// The scope's size and the native frame's, pixels.
    pub fn sizes(&self) -> ((u32, u32), (u32, u32)) {
        match self.native {
            Some(native) => (native, native),
            None => (
                (
                    crate::surveillance::FRAME_WIDTH,
                    crate::surveillance::FRAME_HEIGHT,
                ),
                (NATIVE_WIDTH, NATIVE_HEIGHT),
            ),
        }
    }
}

/// One command's measurement. Times are nanoseconds from the delivery instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub kind: Kind,
    /// Delivery to the single thread taking the command up (behind the cutoff step).
    pub wait_ns: u64,
    /// Taking the command up to the changed pixels (or to the end of the check when unchanged).
    pub compute_ns: u64,
    /// The console's copy of the changed frame into the native frame and on into a second
    /// buffer (the display's back buffer is another copy of the same size); 0 when not seen.
    pub present_ns: u64,
    /// Whether the effect was seen: the row said what it should, its pixels changed, and for a
    /// tool entry the tool itself was drawn.
    pub seen: bool,
    /// The text the console row was given.
    pub shown: String,
    /// The text it should have been given.
    pub expected: String,
    /// Why the command was not seen; empty when it was.
    pub why: String,
    /// What each input the command applied cost, in the order applied (the stage times are zero
    /// unless the stage clock is on).
    pub inputs: Vec<InputCost>,
}

/// The wall time of one logged input and, with the stage clock on, the stages of its redraw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputCost {
    pub total_ns: u64,
    /// The interaction, tool, status and final-monitor rows appended to the list.
    pub rows_ns: u64,
    pub declutter_ns: u64,
    pub raster_ns: u64,
    pub brightness_ns: u64,
    pub digest_ns: u64,
}

impl Sample {
    pub fn total_ns(&self) -> u64 {
        self.wait_ns.saturating_add(self.compute_ns)
    }

    /// Delivery to the flip: the whole time to the pixels, the copy, and the longest the flip waits.
    pub fn screen_ns(&self) -> u64 {
        self.total_ns()
            .saturating_add(self.present_ns)
            .saturating_add(FLIP_BOUND_NS)
    }
}

/// Figures of one kind, over the commands whose effect was seen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KindStats {
    pub kind: Kind,
    pub count: u64,
    pub not_seen: u64,
    pub median_ns: u64,
    pub p95_ns: u64,
    pub max_ns: u64,
    pub wait_median_ns: u64,
    pub compute_median_ns: u64,
    pub present_median_ns: u64,
    pub screen_median_ns: u64,
    pub screen_p95_ns: u64,
    pub screen_p99_ns: u64,
    pub screen_max_ns: u64,
}

/// The measurement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseReport {
    pub variant: &'static str,
    pub aircraft: usize,
    pub intervals: u32,
    pub period_ms: u64,
    pub clock_resolution_ns: u64,
    /// Intervals whose cutoff started later than its slot because the thread was still busy.
    pub late_cutoffs: u32,
    /// Median nanoseconds of the measurement's own setup before each command.
    pub setup_median_ns: u64,
    /// Records on the entry audit chain at the end of the run.
    pub audit_records: u64,
    /// The scope's size and the native frame's, pixels.
    pub scope: (u32, u32),
    pub native: (u32, u32),
    pub samples: Vec<Sample>,
    /// The wall time of each measured interval's cutoff step, and (with the stage clock on) the
    /// time of each stage in it, in the order of [`crate::stage_clock::Stage`].
    pub steps: Vec<(u64, [u64; crate::stage_clock::STAGE_COUNT])>,
    /// Redraws of the session that drew only the rows that changed, and that drew the whole list.
    pub redraws: (u64, u64),
    /// Whether the digests of the commands' frames were taken after the frame was shown.
    pub digests_after: bool,
    /// The time each command's digests took after its frame was shown, and how many failed.
    pub settles: Vec<u64>,
    pub digest_failures: u64,
}

/// The figures of `kind` in `samples`: every sample is counted, the times are over those seen.
pub fn stats(samples: &[Sample], kind: Kind) -> KindStats {
    let of_kind: Vec<&Sample> = samples.iter().filter(|s| s.kind == kind).collect();
    let seen: Vec<&&Sample> = of_kind.iter().filter(|s| s.seen).collect();
    let mut total: Vec<u64> = seen.iter().map(|s| s.total_ns()).collect();
    let mut wait: Vec<u64> = seen.iter().map(|s| s.wait_ns).collect();
    let mut compute: Vec<u64> = seen.iter().map(|s| s.compute_ns).collect();
    let mut present: Vec<u64> = seen.iter().map(|s| s.present_ns).collect();
    let mut screen: Vec<u64> = seen.iter().map(|s| s.screen_ns()).collect();
    KindStats {
        kind,
        count: of_kind.len() as u64,
        not_seen: (of_kind.len() - seen.len()) as u64,
        median_ns: percentile(&mut total, 50),
        p95_ns: percentile(&mut total, 95),
        max_ns: total.last().copied().unwrap_or(0),
        wait_median_ns: percentile(&mut wait, 50),
        compute_median_ns: percentile(&mut compute, 50),
        present_median_ns: percentile(&mut present, 50),
        screen_median_ns: percentile(&mut screen, 50),
        screen_p95_ns: percentile(&mut screen, 95),
        screen_p99_ns: percentile(&mut screen, 99),
        screen_max_ns: screen.last().copied().unwrap_or(0),
    }
}

/// Milliseconds with three decimals.
pub fn millis_text(ns: u64) -> String {
    format!("{}.{:03}", ns / 1_000_000, ns % 1_000_000 / 1000)
}

impl ResponseReport {
    pub fn stats(&self) -> Vec<KindStats> {
        KINDS.iter().map(|k| stats(&self.samples, *k)).collect()
    }

    /// Commands whose effect never appeared.
    pub fn not_seen(&self) -> u64 {
        self.samples.iter().filter(|s| !s.seen).count() as u64
    }

    /// 0 when every command was seen, else 1; a run that measured nothing is 1.
    pub fn exit_code(&self) -> u8 {
        u8::from(self.samples.is_empty() || self.not_seen() > 0)
    }

    pub fn text(&self) -> String {
        let mut out = format!(
            "input response\tvariant {}\taircraft {}\tintervals {}\tperiod_ms {}\n\
             clock\tInstant\tresolution_ns {}\n\
             late_cutoffs\t{}\nsetup_median_ms\t{}\naudit_records\t{}\nnot_seen\t{}\n\
             flip_bound_ms\t{}\trefresh_hz {}\tnative {}x{}\tlimit_p95_ms\t{}\n\
             scope\t{}x{}\n\
             redraws\tband {}\twhole {}\tdigests_after_the_flip {}\n\
             screen_note\tscreen = delivery to the changed pixels + the copy to the native frame + the flip bound (one refresh period, not measured: no display on a runner)\n\
             audited_note\tthe audited entry is refused by the session every time on this load (no open conflict alert between the two aircraft), so its figure is for a refused entry, recorded on the audit chain\n\
             kind\tcount\tnot_seen\tmedian_ms\tp95_ms\tmax_ms\twait_median_ms\tcompute_median_ms\tcopy_median_ms\tscreen_median_ms\tscreen_p95_ms\tscreen_p99_ms\tscreen_max_ms",
            self.variant,
            self.aircraft,
            self.intervals,
            self.period_ms,
            self.clock_resolution_ns,
            self.late_cutoffs,
            millis_text(self.setup_median_ns),
            self.audit_records,
            self.not_seen(),
            millis_text(FLIP_BOUND_NS),
            REFRESH_HZ,
            self.native.0,
            self.native.1,
            millis_text(LIMIT_P95_NS),
            self.scope.0,
            self.scope.1,
            self.redraws.0,
            self.redraws.1,
            self.digests_after,
        );
        for s in self.stats() {
            out.push_str(&format!(
                "\n{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                s.kind.name(),
                s.count,
                s.not_seen,
                millis_text(s.median_ns),
                millis_text(s.p95_ns),
                millis_text(s.max_ns),
                millis_text(s.wait_median_ns),
                millis_text(s.compute_median_ns),
                millis_text(s.present_median_ns),
                millis_text(s.screen_median_ns),
                millis_text(s.screen_p95_ns),
                millis_text(s.screen_p99_ns),
                millis_text(s.screen_max_ns),
            ));
        }
        if self.digests_after {
            let mut settles = self.settles.clone();
            out.push_str(&format!(
                "\nsettled_after_the_flip\tcommands {}\tp50_ms\t{}\tp95_ms\t{}\tfailed {}",
                settles.len(),
                millis_text(percentile(&mut settles, 50)),
                millis_text(percentile(&mut settles, 95)),
                self.digest_failures
            ));
        }
        // Every sample, in the order it ran: the interval it fell in, so a slow one can be matched
        // to the command before it, the kind's own index, and the times of its parts.
        let mut of_kind = [0usize; KINDS.len()];
        for (interval, s) in self.samples.iter().enumerate() {
            let slot = KINDS.iter().position(|k| *k == s.kind).unwrap_or(0);
            let index = of_kind.get(slot).copied().unwrap_or(0);
            if let Some(count) = of_kind.get_mut(slot) {
                *count += 1;
            }
            out.push_str(&format!(
                "\nsample\t{}\t{interval}\t{index}\t{}\t{}\t{}\t{}",
                s.kind.name(),
                millis_text(s.wait_ns),
                millis_text(s.compute_ns),
                millis_text(s.present_ns),
                millis_text(s.screen_ns()),
            ));
        }
        // What each input of a command cost, so the two redraws of a tool entry can be told apart.
        for (interval, s) in self.samples.iter().enumerate() {
            for (n, c) in s.inputs.iter().enumerate() {
                out.push_str(&format!(
                    "\ninput\t{}\t{interval}\t{n}\t{}\t{}\t{}\t{}\t{}\t{}",
                    s.kind.name(),
                    millis_text(c.total_ns),
                    millis_text(c.rows_ns),
                    millis_text(c.declutter_ns),
                    millis_text(c.raster_ns),
                    millis_text(c.brightness_ns),
                    millis_text(c.digest_ns),
                ));
            }
        }
        // The cutoff step a command can wait behind: its time, and the stages the clock held.
        if !self.steps.is_empty() {
            let mut totals: Vec<u64> = self.steps.iter().map(|s| s.0).collect();
            out.push_str(&format!(
                "\nstep\tp50_ms\t{}\tp95_ms\t{}\tmax_ms\t{}",
                millis_text(percentile(&mut totals, 50)),
                millis_text(percentile(&mut totals, 95)),
                millis_text(percentile(&mut totals, 100)),
            ));
            for (index, name) in crate::stage_clock::STAGE_NAMES.iter().enumerate() {
                let mut times: Vec<u64> = self
                    .steps
                    .iter()
                    .map(|s| s.1.get(index).copied().unwrap_or(0))
                    .collect();
                let p50 = percentile(&mut times, 50);
                let p95 = percentile(&mut times, 95);
                if p95 > 0 {
                    out.push_str(&format!(
                        "\nstep_stage\t{name}\tp50_ms\t{}\tp95_ms\t{}",
                        millis_text(p50),
                        millis_text(p95),
                    ));
                }
            }
        }
        for s in self.samples.iter().filter(|s| !s.seen) {
            out.push_str(&format!(
                "\nnot seen\t{}\t{}\tshown {:?}\texpected {:?}",
                s.kind.name(),
                s.why,
                s.shown,
                s.expected
            ));
        }
        out.push_str(if self.exit_code() == 0 {
            "\nresult\tevery command's pixels were seen"
        } else {
            "\nresult\tNOT SEEN: a command's effect never appeared in the pixels, or none ran"
        });
        out
    }
}

/// The smallest nonzero step of `Instant` over 20,000 reads, in nanoseconds.
pub fn clock_resolution_ns() -> u64 {
    let mut least = u64::MAX;
    let mut last = Instant::now();
    for _ in 0..20_000 {
        let now = Instant::now();
        let step = u64::try_from(now.duration_since(last).as_nanos()).unwrap_or(u64::MAX);
        if step > 0 {
            least = least.min(step);
        }
        last = now;
    }
    if least == u64::MAX {
        0
    } else {
        least
    }
}

/// Sleeps until `at`, when it is still ahead.
pub(crate) fn sleep_until(at: Instant) {
    let now = Instant::now();
    if at > now {
        std::thread::sleep(at - now);
    }
}

fn elapsed_ns(from: Instant, to: Instant) -> u64 {
    u64::try_from(to.saturating_duration_since(from).as_nanos()).unwrap_or(u64::MAX)
}

/// What the pixels and the row showed after one command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    /// The text the console row was given.
    pub shown: String,
    /// Whether the pixel buffer differs from the buffer before the command.
    pub row_changed: bool,
    /// For a tool entry, whether the pixels differed from the baseline right after the tool's
    /// input, before the console row was redrawn; `None` for every other kind.
    pub tool_drawn: Option<bool>,
}

/// The row text the console should show for `kind` on this load: the empty list of holds, the
/// parser's refusal, the tool's label, and the pair suppression with the outcome the session gives
/// for two aircraft with no open conflict alert, which is a refusal every time.
/// The row of the audited command while its audit record is not yet on disk.
pub fn recording_row(text: &str) -> String {
    format!("{text} {}", crate::input_log_file::RECORDING_MARK)
}

/// The row an audited command is first shown as when its record is synced by the writer: the
/// recording mark, not the result.
pub fn expected_recording_text(first: u32, other: u32) -> String {
    recording_row(&format!("CA_SUPPRESS {first:08X} {other:08X}"))
}

pub fn expected_text(kind: Kind, first: u32, other: u32) -> String {
    match kind {
        Kind::Query => "HOLDS 0".to_owned(),
        Kind::Refused => "ACTOR must be 1 or 2".to_owned(),
        Kind::DisplayOnly => "RBL SET".to_owned(),
        Kind::Audited => format!(
            "CA_SUPPRESS {first:08X} {other:08X} REFUSED: no open conflict alert between those tracks; check the two ids"
        ),
    }
}

/// Whether the command was seen, and if not why. The text must be exactly the expected text, the
/// pixels must have changed, and a tool entry must also have drawn its tool.
pub fn judge(kind: Kind, expected: &str, observed: &Observed) -> (bool, String) {
    if observed.shown != expected {
        return (false, "the row said something else".to_owned());
    }
    if !observed.row_changed {
        return (false, "the pixels did not change".to_owned());
    }
    if kind == Kind::DisplayOnly && observed.tool_drawn != Some(true) {
        return (false, "the tool was not drawn".to_owned());
    }
    (true, String::new())
}

/// Times one command delivered at `delivered`: waits for that instant when it is ahead, then
/// the time to the thread taking it up is the wait. `act` applies the command and returns what
/// the row and the pixels showed; it and the judgement are inside the compute time.
pub fn time_command(
    kind: Kind,
    expected: &str,
    delivered: Instant,
    act: impl FnOnce() -> Result<Observed, String>,
) -> Result<Sample, String> {
    sleep_until(delivered);
    let taken = Instant::now();
    let observed = act()?;
    let (seen, why) = judge(kind, expected, &observed);
    let done = Instant::now();
    Ok(Sample {
        kind,
        wait_ns: elapsed_ns(delivered, taken),
        compute_ns: elapsed_ns(taken, done),
        present_ns: 0,
        seen,
        shown: observed.shown,
        expected: expected.to_owned(),
        why,
        inputs: Vec::new(),
    })
}

/// Splitmix64, for the seeded delivery instants.
pub struct Draw(u64);

impl Draw {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// An offset in `0..period_ns`.
    pub fn offset_ns(&mut self, period_ns: u64) -> u64 {
        self.next_u64() % period_ns.max(1)
    }
}

fn printable_row(text: &str) -> String {
    text.chars()
        .take(ROW_BYTES)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// The session a run drives: the runtime behind its input log, as the console holds them.
pub(crate) struct Console<'a> {
    pub(crate) runtime: &'a mut crate::runtime::RegionalRuntime,
    pub(crate) log: &'a mut FileLog,
    /// The newest frame's time, which the audited entry carries.
    pub(crate) time_ns: i64,
    /// The pixels before the command being measured.
    pub(crate) baseline: Vec<u8>,
    /// Whether the last tool entry changed the pixels before its row was redrawn.
    pub(crate) tool_drawn: Option<bool>,
    /// An aircraft on the newest frame's scope, which the tool entry draws to.
    pub(crate) target: Option<u32>,
    pub(crate) fault: Fault,
    /// What each input cost since the list was last cleared.
    pub(crate) trace: Vec<InputCost>,
    /// An audited command shown as recording: the ticket of its audit sync and the row it is shown
    /// as when that record is on disk.
    pub(crate) accepting: Option<(u64, String)>,
}

/// A deliberate fault in the measuring path, so a test can drive a command whose effect is missing
/// through the real console and runtime. A product run uses `Fault::None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    /// The tool entry is not applied, but its row is still drawn.
    ToolNotApplied,
    /// The line for this kind is replaced by another.
    Line(Kind, &'static str),
    /// The digest of every frame a command holds fails to be taken.
    DigestsFail,
}

impl Console<'_> {
    /// One logged input, as `SessionRunner::input` applies it.
    pub(crate) fn input(&mut self, input: &LogInput) -> crate::input_log::Applied {
        use crate::stage_clock::{self, stage_index, Stage};
        stage_clock::begin_step();
        let began = Instant::now();
        let applied = self.log.apply(self.runtime, input);
        let total_ns = elapsed_ns(began, Instant::now());
        let stages = stage_clock::take();
        let at = |stage: Stage| stages.get(stage_index(stage)).copied().unwrap_or(0);
        self.trace.push(InputCost {
            total_ns,
            rows_ns: at(Stage::ControlsRows).saturating_add(at(Stage::ControlsTail)),
            declutter_ns: at(Stage::DeclutterControls),
            raster_ns: at(Stage::RasterControls),
            brightness_ns: at(Stage::Brightness),
            digest_ns: at(Stage::DigestControls),
        });
        applied
    }

    /// Redraws the console row with `text`; the refusal text is an error.
    pub(crate) fn row(&mut self, text: &str) -> Result<String, String> {
        let safe = printable_row(text);
        match self.input(&LogInput::Console(safe.clone())).evidence {
            Evidence::Control(_) => Ok(safe),
            Evidence::Refused(reason) => Err(format!("console row refused: {reason}")),
            other => Err(format!("unexpected evidence {}", other.line())),
        }
    }

    /// A tool entry: the row says what it did, or why it was refused.
    pub(crate) fn tool(
        &mut self,
        command: oa_display::core::ctl_tools::CtlCommand,
    ) -> Result<String, String> {
        let applied = if self.fault == Fault::ToolNotApplied {
            Evidence::Control([0; 32])
        } else {
            self.input(&LogInput::CtlApply(command)).evidence
        };
        match applied {
            Evidence::Control(_) => {
                self.tool_drawn = Some(
                    regional_pixels(self.runtime).is_ok_and(|p| p != self.baseline.as_slice()),
                );
                self.row(&ctl_label(command))
            }
            Evidence::Refused(reason) => self.row(&reason),
            other => Err(format!("unexpected evidence {}", other.line())),
        }
    }

    /// Waits for the audit record of the command shown as recording to be on disk and shows its
    /// result, as the session's console does, no later than `until`; `Ok(true)` when there was such
    /// a command and it was shown. Past `until` the command is left shown as recording, in
    /// `accepting`, for a later call (row w2-67); with no `until` it waits for the disk.
    pub(crate) fn accept_by(&mut self, until: Option<Instant>) -> Result<bool, String> {
        let Some((ticket, line)) = self.accepting.take() else {
            return Ok(false);
        };
        loop {
            match self.log.audit_ticket_state(ticket) {
                Some(Ok(())) => break,
                Some(Err(reason)) => {
                    return Err(format!("the audit record was not recorded: {reason}"))
                }
                None if until.is_some_and(|until| Instant::now() >= until) => {
                    self.accepting = Some((ticket, line));
                    return Ok(false);
                }
                None => std::thread::sleep(Duration::from_micros(200)),
            }
        }
        self.row(&line)?;
        Ok(true)
    }

    /// The command line as the console takes it, and the text it puts on the row.
    pub(crate) fn take(&mut self, line: &str, first: u32) -> Result<String, String> {
        let action = match parse_action(line) {
            Ok(action) => action,
            Err(reason) => return self.row(&reason),
        };
        // The entry is made as the request it is, through the one entry point of the console: the
        // request is written, read back and checked, and goes on the input log before what it does
        // (OA-DIF-009, OA-DIF-010). Its cost is part of the response measured.
        let bytes = crate::entry_request::checked_request_bytes(
            &action,
            u64::try_from(self.time_ns).unwrap_or(0),
        )?;
        if let Evidence::Refused(reason) = self.input(&LogInput::EntryRequest(bytes)).evidence {
            return Err(format!("entry request refused: {reason}"));
        }
        match action {
            Action::Hold(crate::hold_console::HoldAction::List) => {
                let list = regional_hold_list(self.runtime, self.time_ns)?
                    .ok_or("the session has no table of holds")?;
                let mut shown = list.row().unwrap_or_else(|| "HOLDS 0".to_owned());
                for text in &list.lines {
                    if fits_list_row(shown.len(), text.len()) {
                        shown.push_str(" | ");
                        shown.push_str(text);
                    }
                }
                self.row(&shown)
            }
            Action::Ctl(command) => self.tool(command),
            Action::CaSuppress(other) => {
                let command = AlertControlCommand {
                    principal: 1,
                    time_ns: u64::try_from(self.time_ns).map_err(|_| "negative frame time")?,
                    reason: "CONTROLLER ENTRY".into(),
                    role: None,
                    request: AlertControlRequest::PairSuppress {
                        addr_a: first,
                        addr_b: other,
                        duration_ns: CA_SUPPRESS_NS,
                    },
                };
                let text = format!("CA_SUPPRESS {first:08X} {other:08X}");
                let applied = self.input(&LogInput::AlertControl(command));
                let Outcome::AlertControl(outcome) = applied.outcome else {
                    return Err(format!("unexpected evidence {}", applied.evidence.line()));
                };
                let line = match *outcome {
                    Ok(receipt) => format!(
                        "{text} ACCEPTED {} AUDIT {}",
                        receipt.id, receipt.audit_sequence
                    ),
                    Err(refusal) => format!("{text} REFUSED: {}", refusal.reason),
                };
                // A record the writer has still to sync is shown as recording, at once; the
                // result is shown when it is on disk (see `Console::accept_by`).
                if let Some(ticket) = self.log.take_audit_ticket() {
                    self.accepting = Some((ticket, line));
                    return self.row(&recording_row(&text));
                }
                self.row(&line)
            }
            _ => Err(format!("{line:?} is not in the measured list")),
        }
    }
}

/// Runs the load for `config.run.warmup_s` unpaced cutoffs, then `config.run.seconds` intervals
/// of `config.period_ms`, one command in each from the fixed list, with the log and the audit
/// file in `dir` (a new directory the caller names).
pub fn measure(config: &ResponseConfig, dir: &Path) -> Result<ResponseReport, String> {
    measure_with(config, dir, Fault::None)
}

/// Refuses a run that cannot be measured.
fn check_config(config: &ResponseConfig) -> Result<(), String> {
    let run = config.run;
    if run.seconds == 0 || run.seconds > MAX_INTERVALS {
        return Err(format!("intervals must be 1..={MAX_INTERVALS}"));
    }
    if config.period_ms == 0 {
        return Err("the frame interval must be at least 1 ms".into());
    }
    if run.load.aircraft < 2 {
        return Err("the audited entry needs two aircraft".into());
    }
    Ok(())
}

/// As [`measure`], with `fault` put into the measuring path.
pub fn measure_with(
    config: &ResponseConfig,
    dir: &Path,
    fault: Fault,
) -> Result<ResponseReport, String> {
    check_config(config)?;
    let run = config.run;
    let load = ScaleLoad::new(run.load);
    let addresses = load.addresses();
    let (Some(&first), Some(&other)) = (addresses.first(), addresses.get(1)) else {
        return Err("the load has fewer than two aircraft".into());
    };
    let (scope, native_size) = config.sizes();
    let mut profile = profile_for(true);
    profile.surveillance.frame_width = scope.0;
    profile.surveillance.frame_height = scope.1;
    let mut runtime = new_runtime(centre_for(run.load.variant), profile, false)?;
    regional_enable_holds(&mut runtime, config.holds)?;
    let mut log = FileLog::create(
        &dir.join("session.oalog"),
        regional_adaptation_sha256(&runtime),
    )?;
    // This run is compared byte for byte with another of the same load (the digests taken after
    // the flip), so its log must not depend on how fast the disk is: the sync stays beside the
    // step, where the "log behind" line cannot be raised (OA-REG-078).
    log.sync_beside_step();
    log.go_on_in_new_files();
    oa_regional_session::input_log_audit::start(&mut log, &mut runtime)?;
    log.side_mut().entry_audit_path = Some(dir.join(AUDIT_FILE));
    log.apply_strict(
        &mut runtime,
        &LogInput::SetAudit {
            registry: crate::entry_audit::local_unit_registry_text().to_vec(),
        },
    )?;
    let mut console = Console {
        runtime: &mut runtime,
        log: &mut log,
        time_ns: 0,
        baseline: Vec::new(),
        tool_drawn: None,
        target: None,
        fault,
        trace: Vec::new(),
        accepting: None,
    };
    let step =
        |console: &mut Console<'_>, second: u32| -> Result<(u64, [u64; STAGE_COUNT]), String> {
            let stamp = crate::measure_access::second_stamp(second);
            let batch = load.batch(second)?;
            crate::stage_clock::begin_step();
            let began = Instant::now();
            let applied = console
                .log
                .apply_strict(console.runtime, &LogInput::Step { batch, stamp })?;
            let took = elapsed_ns(began, Instant::now());
            let stages = crate::stage_clock::take();
            if let Some(frame) = applied.frame {
                console.time_ns = frame.surveillance.time_ns;
                console.target = frame.surveillance.tracks.first().map(|t| t.address);
            }
            Ok((took, stages))
        };
    for second in 1..=run.warmup_s {
        step(&mut console, second)?;
    }
    let period = Duration::from_millis(config.period_ms);
    let period_ns = u64::try_from(period.as_nanos()).map_err(|_| "period")?;
    let mut draw = Draw::new(run.load.seed);
    let mut samples = Vec::new();
    let mut steps = Vec::new();
    let mut setups = Vec::new();
    let mut late = 0u32;
    let mut settles = Vec::new();
    let mut digest_failures = 0u64;
    // The native frame and the display's second buffer, made once.
    let native_len = native_size.0 as usize * native_size.1 as usize * 4;
    let mut native = vec![0u8; native_len];
    let mut back = vec![0u8; native_len];
    let start = first_slot(Instant::now(), period);
    for k in 0..run.seconds {
        let slot = slot_at(start, period, k);
        let kind = KINDS
            .get(k as usize % KINDS.len())
            .copied()
            .ok_or("no kind")?;
        let fixture_ns = prepare(&mut console, kind, k)?;
        sleep_until(slot);
        if is_late(Instant::now().saturating_duration_since(slot), period) {
            late += 1;
        }
        steps.push(step(&mut console, run.warmup_s + 1 + k)?);
        // The pixels as they stand after the cutoff step. Kept in the buffer of the last
        // interval: a new one is a fresh frame's worth of page faults before the copy.
        let before_baseline = Instant::now();
        let pixels = regional_pixels(console.runtime)?;
        console.baseline.clear();
        console.baseline.extend_from_slice(pixels);
        setups.push(fixture_ns.saturating_add(elapsed_ns(before_baseline, Instant::now())));
        let delivered = delivered_at(slot, draw.offset_ns(period_ns));
        let line = command_line(kind, fault, console.target, (first, other))?;
        let expected = expected_text(kind, first, other);
        let console = &mut console;
        console.tool_drawn = None;
        console.trace.clear();
        // The command's redraws are hashed after the frame is shown, when asked for.
        console
            .log
            .defer_digests(console.runtime, config.digests_after)?;
        if fault == Fault::DigestsFail {
            crate::runtime::regional_fail_held_digests(console.runtime, true);
        }
        let sample = time_command(kind, &expected, delivered, || {
            let shown = console.take(&line, first)?;
            let row_changed = regional_pixels(console.runtime)
                .is_ok_and(|now| now != console.baseline.as_slice());
            Ok(Observed {
                shown,
                row_changed,
                tool_drawn: console.tool_drawn,
            })
        })?;
        let mut sample = sample;
        sample.inputs = std::mem::take(&mut console.trace);
        if sample.seen {
            sample.present_ns =
                time_present(console.runtime, scope, &mut native, native_size, &mut back)?;
        }
        if config.digests_after {
            // The frame is shown: the digests of the command's redraws are taken now, and their
            // evidence lines written, before the next input is logged.
            let began = Instant::now();
            digest_failures += console.log.settle(console.runtime) as u64;
            settles.push(elapsed_ns(began, Instant::now()));
            console.log.defer_digests(console.runtime, false)?;
        }
        samples.push(sample);
    }
    drop(console);
    let audit_records = close_log(&runtime, log, dir)?;
    setups.sort_unstable();
    Ok(ResponseReport {
        variant: run.load.variant.name(),
        aircraft: run.load.aircraft,
        intervals: run.seconds,
        period_ms: config.period_ms,
        clock_resolution_ns: clock_resolution_ns(),
        late_cutoffs: late,
        setup_median_ns: percentile(&mut setups, 50),
        audit_records,
        scope,
        native: native_size,
        samples,
        steps,
        redraws: crate::runtime::regional_redraw_counts(&runtime),
        digests_after: config.digests_after,
        settles,
        digest_failures,
    })
}

/// Counts the records on the entry audit chain and closes the log; the log must not have stopped.
fn close_log(
    runtime: &crate::runtime::RegionalRuntime,
    log: FileLog,
    dir: &Path,
) -> Result<u64, String> {
    let mut audit_records = 0u64;
    if let Some(checkpoint) = crate::runtime::regional_entry_checkpoint(runtime) {
        oa_audit_log::shell::read_records(&dir.join(AUDIT_FILE), checkpoint, &mut |_| {
            audit_records += 1;
        })
        .map_err(|error| format!("audit file: {error:?}"))?;
    }
    let summary = log.finish();
    if let Some(stop) = &summary.stop {
        return Err(format!(
            "the log stopped after {} records: {}",
            stop.records, stop.reason
        ));
    }
    Ok(audit_records)
}

/// Times what the console does with a changed frame before the flip: the copy into the centre of
/// the native frame, and the copy of that into the display's second buffer.
pub(crate) fn time_present(
    runtime: &crate::runtime::RegionalRuntime,
    scope: (u32, u32),
    native: &mut [u8],
    native_size: (u32, u32),
    back: &mut [u8],
) -> Result<u64, String> {
    let pixels = regional_pixels(runtime)?;
    let began = Instant::now();
    crate::measure_access::centre_into_native(pixels, scope, native, native_size.0, native_size.1)?;
    back.copy_from_slice(native);
    // Read one byte so the second copy is not taken as dead.
    let kept = back.first().copied().unwrap_or(0);
    let took = elapsed_ns(began, Instant::now());
    std::hint::black_box(kept);
    Ok(took)
}

/// Whether one more hold text, after `shown` bytes of the row, still fits the row: a separator
/// of 3 bytes before it and 10 bytes kept free after it.
fn fits_list_row(shown: usize, text: usize) -> bool {
    shown + 3 + text + 10 <= ROW_BYTES
}

/// Setup, outside the command and before the slot, so the thread is not busy with it when a
/// command is delivered: a row no command shows and no tool left from the last one. Returns its
/// wall time.
pub(crate) fn prepare(console: &mut Console<'_>, kind: Kind, k: u32) -> Result<u64, String> {
    let began = Instant::now();
    if kind == Kind::DisplayOnly {
        console.tool(oa_display::core::ctl_tools::CtlCommand::Clear(
            oa_display::core::ctl_tools::CtlKind::All,
        ))?;
    }
    console.row(&format!("READY {k}"))?;
    Ok(elapsed_ns(began, Instant::now()))
}

/// The line typed for `kind`: a tool entry draws to `target`, the aircraft on the newest frame's
/// scope; the others name the load's `first` and `other` aircraft. A fault for this kind
/// replaces it.
fn command_line(
    kind: Kind,
    fault: Fault,
    target: Option<u32>,
    (first, other): (u32, u32),
) -> Result<String, String> {
    let subject = match kind {
        Kind::DisplayOnly => target.ok_or("no aircraft on the scope to draw to")?,
        _ => first,
    };
    Ok(match fault {
        Fault::Line(faulty, text) if faulty == kind => text.to_owned(),
        _ => kind.line(subject, other),
    })
}

/// The slot of the first cutoff: one period after `now`.
fn first_slot(now: Instant, period: Duration) -> Instant {
    now + period
}

/// The slot of cutoff `k`, `k` periods after the first.
fn slot_at(first: Instant, period: Duration, k: u32) -> Instant {
    first + period * k
}

/// A cutoff is late when it began over a tenth of the period after its slot.
fn is_late(lag: Duration, period: Duration) -> bool {
    lag > period / 10
}

/// The moment the command of the slot is delivered: `offset_ns` after the slot begins.
fn delivered_at(slot: Instant, offset_ns: u64) -> Instant {
    slot + Duration::from_nanos(offset_ns)
}

#[cfg(test)]
#[path = "scale_response_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "scale_response_seventh_tests.rs"]
mod seventh_tests;

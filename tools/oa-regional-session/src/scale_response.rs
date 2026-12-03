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
//! (RULESET B6); no limit is enforced.

use crate::alert_control::{AlertControlCommand, AlertControlRequest, CA_SUPPRESS_NS};
use crate::entry_audit::Stamp;
use crate::input_log::{Evidence, LogInput, Outcome};
use crate::input_log_file::FileLog;
use crate::operator::{ctl_label, parse_action, Action};
use crate::runtime::{
    regional_adaptation_sha256, regional_enable_holds, regional_hold_list, regional_pixels,
};
use crate::scale_load::ScaleLoad;
use crate::scale_run::{centre_for, new_runtime, percentile, profile_for, RunConfig};
use std::path::Path;
use std::time::{Duration, Instant};

const SECOND_NS: u64 = 1_000_000_000;
/// The console row holds this many printable bytes.
const ROW_BYTES: usize = 128;
/// The most intervals a run takes: each uses at most 4 of the profile's 8,192 console redraws.
pub const MAX_INTERVALS: u32 = 1_500;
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
}

/// One command's measurement. Times are nanoseconds from the delivery instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    pub kind: Kind,
    /// Delivery to the single thread taking the command up (behind the cutoff step).
    pub wait_ns: u64,
    /// Taking the command up to the changed pixels (or to the end of the check when unchanged).
    pub compute_ns: u64,
    /// Whether the pixels changed.
    pub seen: bool,
    /// The text the console row was given.
    pub shown: String,
}

impl Sample {
    pub fn total_ns(&self) -> u64 {
        self.wait_ns.saturating_add(self.compute_ns)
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
    pub samples: Vec<Sample>,
}

/// The figures of `kind` in `samples`: every sample is counted, the times are over those seen.
pub fn stats(samples: &[Sample], kind: Kind) -> KindStats {
    let of_kind: Vec<&Sample> = samples.iter().filter(|s| s.kind == kind).collect();
    let seen: Vec<&&Sample> = of_kind.iter().filter(|s| s.seen).collect();
    let mut total: Vec<u64> = seen.iter().map(|s| s.total_ns()).collect();
    let mut wait: Vec<u64> = seen.iter().map(|s| s.wait_ns).collect();
    let mut compute: Vec<u64> = seen.iter().map(|s| s.compute_ns).collect();
    KindStats {
        kind,
        count: of_kind.len() as u64,
        not_seen: (of_kind.len() - seen.len()) as u64,
        median_ns: percentile(&mut total, 50),
        p95_ns: percentile(&mut total, 95),
        max_ns: total.last().copied().unwrap_or(0),
        wait_median_ns: percentile(&mut wait, 50),
        compute_median_ns: percentile(&mut compute, 50),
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
             late_cutoffs\t{}\nsetup_median_ms\t{}\nnot_seen\t{}\n\
             kind\tcount\tnot_seen\tmedian_ms\tp95_ms\tmax_ms\twait_median_ms\tcompute_median_ms",
            self.variant,
            self.aircraft,
            self.intervals,
            self.period_ms,
            self.clock_resolution_ns,
            self.late_cutoffs,
            millis_text(self.setup_median_ns),
            self.not_seen(),
        );
        for s in self.stats() {
            out.push_str(&format!(
                "\n{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                s.kind.name(),
                s.count,
                s.not_seen,
                millis_text(s.median_ns),
                millis_text(s.p95_ns),
                millis_text(s.max_ns),
                millis_text(s.wait_median_ns),
                millis_text(s.compute_median_ns),
            ));
        }
        for s in self.samples.iter().filter(|s| !s.seen) {
            out.push_str(&format!(
                "\nnot seen\t{}\tshown {:?}",
                s.kind.name(),
                s.shown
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
fn sleep_until(at: Instant) {
    let now = Instant::now();
    if at > now {
        std::thread::sleep(at - now);
    }
}

fn elapsed_ns(from: Instant, to: Instant) -> u64 {
    u64::try_from(to.saturating_duration_since(from).as_nanos()).unwrap_or(u64::MAX)
}

/// Times one command delivered at `delivered`: waits for that instant when it is ahead, then
/// the time to the thread taking it up is the wait. `act` applies the command and returns the
/// text it showed and whether the pixels changed; both are inside the compute time.
pub fn time_command(
    kind: Kind,
    delivered: Instant,
    act: impl FnOnce() -> Result<(String, bool), String>,
) -> Result<Sample, String> {
    sleep_until(delivered);
    let taken = Instant::now();
    let (shown, seen) = act()?;
    let done = Instant::now();
    Ok(Sample {
        kind,
        wait_ns: elapsed_ns(delivered, taken),
        compute_ns: elapsed_ns(taken, done),
        seen,
        shown,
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
struct Console {
    runtime: crate::runtime::RegionalRuntime,
    log: FileLog,
    /// The newest frame's time, which the audited entry carries.
    time_ns: i64,
}

impl Console {
    /// One logged input, as `SessionRunner::input` applies it.
    fn input(&mut self, input: &LogInput) -> crate::input_log::Applied {
        self.log.apply(&mut self.runtime, input)
    }

    /// Redraws the console row with `text`; the refusal text is an error.
    fn row(&mut self, text: &str) -> Result<String, String> {
        let safe = printable_row(text);
        match self.input(&LogInput::Console(safe.clone())).evidence {
            Evidence::Control(_) => Ok(safe),
            Evidence::Refused(reason) => Err(format!("console row refused: {reason}")),
            other => Err(format!("unexpected evidence {}", other.line())),
        }
    }

    /// A tool entry: the row says what it did, or why it was refused.
    fn tool(&mut self, command: oa_display::core::ctl_tools::CtlCommand) -> Result<String, String> {
        match self.input(&LogInput::CtlApply(command)).evidence {
            Evidence::Control(_) => self.row(&ctl_label(command)),
            Evidence::Refused(reason) => self.row(&reason),
            other => Err(format!("unexpected evidence {}", other.line())),
        }
    }

    /// The command line as the console takes it, and the text it puts on the row.
    fn take(&mut self, line: &str, first: u32) -> Result<String, String> {
        let action = match parse_action(line) {
            Ok(action) => action,
            Err(reason) => return self.row(&reason),
        };
        match action {
            Action::Hold(crate::hold_console::HoldAction::List) => {
                let list = regional_hold_list(&self.runtime, self.time_ns)?
                    .ok_or("the session has no table of holds")?;
                let mut shown = list.row().unwrap_or_else(|| "HOLDS 0".to_owned());
                for text in &list.lines {
                    if shown.len() + 3 + text.len() + 10 <= ROW_BYTES {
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
    let load = ScaleLoad::new(run.load);
    let addresses = load.addresses();
    let (Some(&first), Some(&other)) = (addresses.first(), addresses.get(1)) else {
        return Err("the load has fewer than two aircraft".into());
    };
    let mut runtime = new_runtime(centre_for(run.load.variant), profile_for(true), false)?;
    regional_enable_holds(&mut runtime, config.holds)?;
    let mut log = FileLog::create(
        &dir.join("session.oalog"),
        regional_adaptation_sha256(&runtime),
    )?;
    log.side_mut().entry_audit_path = Some(dir.join(AUDIT_FILE));
    log.apply_strict(
        &mut runtime,
        &LogInput::SetAudit {
            registry: crate::entry_audit::local_unit_registry_text().to_vec(),
        },
    )?;
    let mut console = Console {
        runtime,
        log,
        time_ns: 0,
    };
    let step = |console: &mut Console, second: u32| -> Result<(), String> {
        let stamp = Stamp {
            wall_ms: i64::from(second) * 1000,
            monotonic_ns: u64::from(second) * SECOND_NS,
        };
        let batch = load.batch(second)?;
        let applied = console
            .log
            .apply_strict(&mut console.runtime, &LogInput::Step { batch, stamp })?;
        if let Some(frame) = applied.frame {
            console.time_ns = frame.surveillance.time_ns;
        }
        Ok(())
    };
    for second in 1..=run.warmup_s {
        step(&mut console, second)?;
    }
    let period = Duration::from_millis(config.period_ms);
    let period_ns = u64::try_from(period.as_nanos()).map_err(|_| "period")?;
    let mut draw = Draw::new(run.load.seed);
    let mut samples = Vec::new();
    let mut setups = Vec::new();
    let mut late = 0u32;
    let mut baseline: Vec<u8> = Vec::new();
    let start = Instant::now() + period;
    for k in 0..run.seconds {
        let slot = start + period * k;
        sleep_until(slot);
        if Instant::now().saturating_duration_since(slot) > period / 10 {
            late += 1;
        }
        step(&mut console, run.warmup_s + 1 + k)?;
        let kind = KINDS
            .get(k as usize % KINDS.len())
            .copied()
            .ok_or("no kind")?;
        let before_setup = Instant::now();
        // Setup, outside the command: a row no command shows, no tool left from the last one,
        // and the pixels as they stand.
        if kind == Kind::DisplayOnly {
            console.tool(oa_display::core::ctl_tools::CtlCommand::Clear(
                oa_display::core::ctl_tools::CtlKind::All,
            ))?;
        }
        console.row(&format!("READY {k}"))?;
        baseline.clear();
        baseline.extend_from_slice(regional_pixels(&console.runtime)?);
        setups.push(elapsed_ns(before_setup, Instant::now()));
        let delivered = slot + Duration::from_nanos(draw.offset_ns(period_ns));
        let line = kind.line(first, other);
        let console = &mut console;
        let baseline = &baseline;
        let sample = time_command(kind, delivered, || {
            let shown = console.take(&line, first)?;
            let changed =
                regional_pixels(&console.runtime).is_ok_and(|now| now != baseline.as_slice());
            Ok((shown, changed))
        })?;
        samples.push(sample);
    }
    let summary = console.log.finish();
    if let Some(stop) = &summary.stop {
        return Err(format!(
            "the log stopped after {} records: {}",
            stop.records, stop.reason
        ));
    }
    setups.sort_unstable();
    Ok(ResponseReport {
        variant: run.load.variant.name(),
        aircraft: run.load.aircraft,
        intervals: run.seconds,
        period_ms: config.period_ms,
        clock_resolution_ns: clock_resolution_ns(),
        late_cutoffs: late,
        setup_median_ns: percentile(&mut setups, 50),
        samples,
    })
}

#[cfg(test)]
#[path = "scale_response_tests.rs"]
mod tests;

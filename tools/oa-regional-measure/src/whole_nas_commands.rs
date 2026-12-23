//! Controller commands through a day's paced run (OA-REG-097, tracker row w2-66). Shell (B1, B3,
//! B7).
//!
//! `regional-scale-load --whole-nas --pace --commands` puts the day's cutoffs through the
//! session's input log, as the console does, and delivers one command every ten seconds of the
//! run, rotating through four kinds, at an instant drawn from the run's seed inside its ten
//! seconds. Each command goes through the console's own parser and the same logged inputs the
//! console applies, and is timed as the input-response measurement times it (OA-REG-080): from
//! its delivery instant to the changed pixels, the console's copy of the frame toward the screen,
//! and the bound of the display's flip.
//!
//! No command changes a track or an alert, so the grade of the day is the grade of the same day
//! run without them:
//!
//! * the query lists the holds, of which there are none, and changes nothing;
//! * the refused entry is a console line the parser refuses;
//! * the display-only entry draws a range-bearing line from an aircraft on the scope and clears it
//!   before the next command;
//! * the audited entry asks to suppress the conflict alert between two addresses that are not
//!   in any feed, which the session refuses and records on the entry audit chain.
//!
//! A command that accepts and changes an output (a suppression of a real alert, an inhibit) is
//! not run, and so its response time is not measured.
//!
//! The log of the day is a rolling window of compressed chunks (see
//! [`crate::input_log_file::RollingConfig`]). Wall time is measured and printed, never hashed or
//! read by a decision (RULESET B6).

use crate::entry_audit::Stamp;
use crate::input_log::LogInput;
use crate::input_log_file::{FileLog, RollingConfig};
use crate::runtime::{
    regional_adaptation_sha256, regional_clock_tick, regional_enable_holds, regional_pixels,
    RegionalFrame, RegionalRuntime,
};
use crate::scale_memory::Rows;
use crate::scale_response::{
    expected_recording_text, expected_text, prepare, time_command, time_present, Console, Draw,
    Fault, Kind, KindStats, Observed, Sample, FLIP_BOUND_NS, KINDS, LIMIT_P95_NS, NATIVE_HEIGHT,
    NATIVE_WIDTH,
};
use crate::session::ReceiptBatch;
use crate::update_summary::Hist;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Seconds between two commands.
pub const EVERY_S: u64 = 10;
/// Cutoffs in one chunk of the rolling log: ten minutes.
pub const CHUNK_SYNCS: u32 = 600;
/// Chunks kept: two hours, and the one being written.
pub const KEEP_CHUNKS: u32 = 13;
/// The two addresses the audited entry names. They are not in any feed.
const FIRST: u32 = 0x00FF_FFF1;
const OTHER: u32 = 0x00FF_FFF2;
/// The hold limits of the console, as the response measurement gives them.
const HOLDS: oa_hold::Config = oa_hold::Config {
    efc_warn_ns: 600_000_000_000,
    max_efc_ahead_ns: 3_600_000_000_000,
};
/// Samples a run without a record directory keeps.
pub const KEEP_SAMPLES: usize = 3_600;
/// The limit on the 95th percentile of an audited command's acceptance screen time: delivery to the
/// row that says its audit record is on disk, with the copy and the flip bound. Ours, not the
/// standard's: the fsync of the audit file measured on the development laptop under load had a
/// 95th percentile of 187 to 690 ms, and two seconds leaves that more than twice over (OA-REG-098).
pub const LIMIT_ACCEPT_P95_NS: u64 = 2_000_000_000;
/// The header of `commands.csv`.
pub const COMMANDS_HEADER: &str =
    "command,kind,delivered_offset_ns,wait_ns,compute_ns,present_ns,seen,why\n";

/// How commands run. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandConfig {
    /// A directory that exists: the rolling log, its evidence and the entry audit chain go here.
    pub dir: PathBuf,
    /// The seed of the delivery instants.
    pub seed: u64,
    /// Seconds between two commands; [`EVERY_S`] in a day's run.
    pub every_s: u64,
    /// Whether the input log's sync runs on its writer thread behind the step (OA-REG-078); off,
    /// the step waits for it, as it did before the group commit.
    pub group_commit: bool,
}

/// The figures of one kind of command, kept in fixed-size histograms (row w2-66): the times of the
/// commands seen, and the counts of all of them. A time under 100 ms (the screen time, under one
/// second) is kept to 10 microseconds and printed to 1, so a figure is within 10 microseconds
/// of the sorted records'; over that, within 1.6 percent below. The maxima are exact.
#[derive(Clone, Debug, PartialEq, Eq)]
struct KindHists {
    count: u64,
    not_seen: u64,
    total: Hist,
    wait: Hist,
    compute: Hist,
    present: Hist,
    screen: Hist,
}

impl KindHists {
    fn new() -> Self {
        Self {
            count: 0,
            not_seen: 0,
            total: Hist::with_linear(10_000),
            wait: Hist::with_linear(10_000),
            compute: Hist::with_linear(10_000),
            present: Hist::with_linear(10_000),
            screen: Hist::with_linear(100_000),
        }
    }
}

/// Every command of a run, summarised in a size that does not depend on how many there were.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandStats {
    kinds: Vec<KindHists>,
}

impl Default for CommandStats {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandStats {
    pub fn new() -> Self {
        Self {
            kinds: KINDS.iter().map(|_| KindHists::new()).collect(),
        }
    }

    /// The summary of `samples`.
    pub fn from_samples(samples: &[Sample]) -> Self {
        let mut stats = Self::new();
        for s in samples {
            stats.add(s);
        }
        stats
    }

    pub fn add(&mut self, s: &Sample) {
        let Some(at) = KINDS.iter().position(|k| *k == s.kind) else {
            return;
        };
        let Some(h) = self.kinds.get_mut(at) else {
            return;
        };
        h.count += 1;
        if s.seen {
            h.total.add(s.total_ns());
            h.wait.add(s.wait_ns);
            h.compute.add(s.compute_ns);
            h.present.add(s.present_ns);
            h.screen.add(s.screen_ns());
        } else {
            h.not_seen += 1;
        }
    }

    /// Commands delivered.
    pub fn count(&self) -> u64 {
        self.kinds.iter().map(|h| h.count).sum()
    }

    /// Commands whose effect never appeared.
    pub fn not_seen(&self) -> u64 {
        self.kinds.iter().map(|h| h.not_seen).sum()
    }

    /// The figures of `kind`, over the commands seen.
    pub fn kind(&self, kind: Kind) -> KindStats {
        let at = KINDS.iter().position(|k| *k == kind).unwrap_or(0);
        let empty = KindHists::new();
        let h = self.kinds.get(at).unwrap_or(&empty);
        KindStats {
            kind,
            count: h.count,
            not_seen: h.not_seen,
            median_ns: h.total.percentile(50),
            p95_ns: h.total.percentile(95),
            max_ns: h.total.max(),
            wait_median_ns: h.wait.percentile(50),
            compute_median_ns: h.compute.percentile(50),
            present_median_ns: h.present.percentile(50),
            screen_median_ns: h.screen.percentile(50),
            screen_p95_ns: h.screen.percentile(95),
            screen_p99_ns: h.screen.percentile(99),
            screen_max_ns: h.screen.max(),
        }
    }

    /// The bytes the summary holds, which never change.
    pub fn bytes(&self) -> u64 {
        self.kinds
            .iter()
            .map(|h| {
                h.total.bytes()
                    + h.wait.bytes()
                    + h.compute.bytes()
                    + h.present.bytes()
                    + h.screen.bytes()
            })
            .sum()
    }
}

/// The time from `delivered` to now on the screen: with the copy and the flip bound.
fn screen_ns(delivered: Instant, present_ns: u64) -> u64 {
    u64::try_from(delivered.elapsed().as_nanos())
        .unwrap_or(u64::MAX)
        .saturating_add(present_ns)
        .saturating_add(FLIP_BOUND_NS)
}

/// What the commands did over a run. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandsRun {
    /// The newest commands: those not yet written to `commands.csv`, or without a record directory
    /// the newest [`KEEP_SAMPLES`]. Every command is in `stats`.
    pub samples: Vec<Sample>,
    /// Each of those commands' delivery instant, nanoseconds after the run's second zero.
    pub delivered_ns: Vec<u64>,
    /// Every command of the run, summarised.
    pub stats: CommandStats,
    /// Compressed bytes of the input log written, the deleted chunks included.
    pub log_bytes: u64,
    /// The entry audit chain's size at the end, bytes. It is kept whole: see [`report_lines`].
    pub audit_bytes: u64,
    /// Seconds between two commands.
    pub every_s: u64,
    /// The log's records, and why it stopped if it did.
    pub log_line: String,
    /// Where the audited commands' waits went, one line per part (empty with none).
    pub audited_split: String,
    /// The acceptance screen time of each audited command shown as recording, nanoseconds.
    pub accepts: Vec<u64>,
    /// Records on the entry audit chain, read from its first record to the runtime's last (the
    /// whole chain, so a break or a second start anywhere in it is found).
    pub audit_records: u64,
    /// Why the chain could not be read to the runtime's last record; empty when it was.
    pub audit_error: String,
}

pub struct Commands {
    config: CommandConfig,
    log: FileLog,
    written: Arc<AtomicU64>,
    draw: Draw,
    /// The instant of the run's second zero.
    zero: Option<Instant>,
    /// The next command's number, from 1, and its delivery offset from second zero.
    next: u64,
    next_at_ns: u64,
    time_ns: i64,
    target: Option<u32>,
    baseline: Vec<u8>,
    scope: (u32, u32),
    native: Vec<u8>,
    back: Vec<u8>,
    /// The commands not yet written to `commands.csv`, with the delivery instant of each.
    samples: Vec<Sample>,
    delivered_ns: Vec<u64>,
    stats: CommandStats,
    /// Commands that have left `samples`, and the samples at its front already written.
    gone: u64,
    rows_written: usize,
    /// Each audited command's waits on the log and the audit chain, and its response time.
    splits: Vec<AuditedWait>,
    /// Each audited command's acceptance screen time: delivery to the row that says its record is
    /// on disk, with the flip bound.
    accepts: Vec<u64>,
    /// The audited commands still shown as recording: their records are not yet on disk.
    recording: Vec<Recording>,
}

/// An audited command left shown as recording when the next cutoff came (row w2-67).
/// A7.2: cold struct.
struct Recording {
    /// The ticket of its record's sync, and the row it is shown as once that has run.
    waiting: (u64, String),
    delivered: Instant,
    present_ns: u64,
}

/// Sets how the load's log is driven. The load goes as fast as the machine does with nobody at its
/// picture: with a writer thread the wait for room is its back pressure, and its log is whole.
fn drive_log(log: &mut FileLog, group_commit: bool) {
    if group_commit {
        log.set_pacing(oa_regional_session::durable_sync::Pacing::Unpaced);
    } else {
        log.sync_beside_step();
    }
}

impl Commands {
    /// Starts the log over `runtime` and gives it the holds table the query reads.
    pub fn start(
        config: &CommandConfig,
        runtime: &mut RegionalRuntime,
        scope: (u32, u32),
    ) -> Result<Self, String> {
        regional_enable_holds(runtime, HOLDS)?;
        let (mut log, written) = FileLog::create_rolling(
            regional_adaptation_sha256(runtime),
            RollingConfig {
                dir: config.dir.clone(),
                chunk_syncs: CHUNK_SYNCS,
                keep: KEEP_CHUNKS,
                cap_bytes: 40 << 30,
            },
        )?;
        drive_log(&mut log, config.group_commit);
        oa_regional_session::input_log_audit::start(&mut log, runtime)?;
        log.side_mut().entry_audit_path = Some(config.dir.join(crate::scale_response::AUDIT_FILE));
        log.apply_strict(
            runtime,
            &LogInput::SetAudit {
                registry: crate::entry_audit::local_unit_registry_text().to_vec(),
            },
        )?;
        let native_len = NATIVE_WIDTH as usize * NATIVE_HEIGHT as usize * 4;
        let mut draw = Draw::new(config.seed);
        let first = draw.offset_ns(config.every_s * 1_000_000_000);
        Ok(Self {
            config: config.clone(),
            log,
            written,
            draw,
            zero: None,
            next: 1,
            next_at_ns: config.every_s * 1_000_000_000 + first,
            time_ns: 0,
            target: None,
            baseline: Vec::new(),
            scope,
            native: vec![0; native_len],
            back: vec![0; native_len],
            samples: Vec::new(),
            delivered_ns: Vec::new(),
            stats: CommandStats::new(),
            gone: 0,
            rows_written: 0,
            splits: Vec::new(),
            accepts: Vec::new(),
            recording: Vec::new(),
        })
    }

    /// The command runner's buffers and its log's, for the memory series.
    pub fn memory_rows(&self, rows: &mut Rows) {
        rows.vec(
            "run",
            "command display native frame (Commands.native)",
            &self.native,
        );
        rows.vec(
            "run",
            "command display second buffer (Commands.back)",
            &self.back,
        );
        rows.vec(
            "run",
            "command baseline frame (Commands.baseline)",
            &self.baseline,
        );
        rows.vec(
            "run",
            "command samples not yet written (Commands.samples)",
            &self.samples,
        );
        let held = self.stats.bytes();
        rows.counted(
            "run",
            "command histograms (Commands.stats, fixed)",
            crate::scale_memory::Bytes {
                reserved: held,
                used: held,
            },
        );
        rows.vec(
            "run",
            "command delivery offsets (Commands.delivered_ns)",
            &self.delivered_ns,
        );
        self.log.memory_rows(rows);
    }

    /// The cutoff of `second` through the log, as the console applies it; the frame it gives.
    pub fn step(
        &mut self,
        runtime: &mut RegionalRuntime,
        batch: &ReceiptBatch,
        index: u32,
    ) -> Result<RegionalFrame, String> {
        let stamp = Stamp {
            wall_ms: batch.receipt_ns / 1_000_000,
            monotonic_ns: u64::from(index) * 1_000_000_000,
        };
        let mut applied = self.log.apply_strict(
            runtime,
            &LogInput::Step {
                batch: batch.clone(),
                stamp,
            },
        )?;
        // A cutoff of only phase candidates that do not apply publishes no frame: the second is
        // then taken as its clock tick, through the log as well, so replay does the same.
        if applied.frame.is_none() {
            applied = self.log.apply_strict(
                runtime,
                &LogInput::Step {
                    batch: regional_clock_tick(batch),
                    stamp,
                },
            )?;
        }
        let evidence = applied.evidence.line();
        let frame = applied.frame.ok_or_else(|| {
            format!("the logged step of second {index} and its clock tick gave no frame (evidence {evidence})")
        })?;
        self.time_ns = frame.surveillance.time_ns;
        self.target = frame.surveillance.tracks.first().map(|t| t.address);
        Ok(*frame)
    }

    /// Notes the instant of second zero, once.
    pub fn zero(&mut self, zero: Instant) {
        self.zero.get_or_insert(zero);
    }

    /// The console over `runtime` and the run's log, holding nothing of an earlier command.
    fn console<'a>(&'a mut self, runtime: &'a mut RegionalRuntime) -> Console<'a> {
        Console {
            runtime,
            log: &mut self.log,
            time_ns: self.time_ns,
            baseline: std::mem::take(&mut self.baseline),
            tool_drawn: None,
            target: self.target,
            fault: Fault::None,
            trace: Vec::new(),
            accepting: None,
        }
    }

    /// Shows as accepted each command still recording whose record is on disk by `until`, or, with
    /// no `until`, waits for all of them. None waits past `until`, so no step is held by one.
    pub fn show_recorded(
        &mut self,
        runtime: &mut RegionalRuntime,
        until: Option<Instant>,
    ) -> Result<(), String> {
        while !self.recording.is_empty() {
            let next = self.recording.remove(0);
            let mut console = self.console(runtime);
            console.accepting = Some(next.waiting);
            let shown = console.accept_by(until);
            let left = console.accepting.take();
            let baseline = std::mem::take(&mut console.baseline);
            self.baseline = baseline;
            if shown? {
                self.accepts
                    .push(screen_ns(next.delivered, next.present_ns));
            }
            if let Some(waiting) = left {
                self.recording.insert(0, Recording { waiting, ..next });
                break;
            }
        }
        Ok(())
    }

    /// Delivers every command due before `deadline`: waits for its instant, then takes it up. A
    /// command that is late because the step before it ran long waits that long.
    pub fn run_due(
        &mut self,
        runtime: &mut RegionalRuntime,
        deadline: Instant,
    ) -> Result<(), String> {
        let Some(zero) = self.zero else {
            return Ok(());
        };
        loop {
            let delivered = zero + Duration::from_nanos(self.next_at_ns);
            if delivered > deadline {
                // The time left before the cutoff goes to the commands still recording.
                return self.show_recorded(runtime, Some(deadline));
            }
            // A command recorded since the last one is shown before the next is taken up.
            self.show_recorded(runtime, Some(Instant::now()))?;
            // Before the first track is on the scope there is nothing to draw to: the slot passes.
            if self.target.is_some() {
                self.deliver(runtime, delivered, deadline)?;
            }
            self.next += 1;
            let every_ns = self.config.every_s * 1_000_000_000;
            self.next_at_ns = self.next * every_ns + self.draw.offset_ns(every_ns);
        }
    }

    fn deliver(
        &mut self,
        runtime: &mut RegionalRuntime,
        delivered: Instant,
        deadline: Instant,
    ) -> Result<(), String> {
        let k = u32::try_from(self.next).unwrap_or(u32::MAX);
        let kind = KINDS
            .get(self.next as usize % KINDS.len())
            .copied()
            .ok_or("no kind")?;
        let target = self.target.ok_or("no aircraft on the scope")?;
        let mut console = Console {
            runtime,
            log: &mut self.log,
            time_ns: self.time_ns,
            baseline: std::mem::take(&mut self.baseline),
            tool_drawn: None,
            target: self.target,
            fault: Fault::None,
            trace: Vec::new(),
            accepting: None,
        };
        prepare(&mut console, kind, k)?;
        let pixels = regional_pixels(console.runtime)?;
        console.baseline.clear();
        console.baseline.extend_from_slice(pixels);
        let (line, first) = match kind {
            Kind::DisplayOnly => (kind.line(target, OTHER), target),
            _ => (kind.line(FIRST, OTHER), FIRST),
        };
        // With the sync left to the writer an audited command is first shown as recording.
        let expected = if self.config.group_commit && kind == Kind::Audited {
            expected_recording_text(FIRST, OTHER)
        } else {
            expected_text(kind, FIRST, OTHER)
        };
        console.tool_drawn = None;
        console.trace.clear();
        console.log.defer_digests(console.runtime, true)?;
        let _ = oa_regional_session::wait_split::take();
        let mut sample = time_command(kind, &expected, delivered, || {
            let shown = console.take(&line, first)?;
            let row_changed = regional_pixels(console.runtime)
                .is_ok_and(|now| now != console.baseline.as_slice());
            Ok(Observed {
                shown,
                row_changed,
                tool_drawn: console.tool_drawn,
            })
        })?;
        sample.inputs = std::mem::take(&mut console.trace);
        if sample.seen {
            sample.present_ns = time_present(
                console.runtime,
                self.scope,
                &mut self.native,
                (NATIVE_WIDTH, NATIVE_HEIGHT),
                &mut self.back,
            )?;
        }
        // The command shown as recording is shown as accepted when its record is on disk: the time
        // from delivery to that row, and the same copy and flip bound as the first display. It is
        // waited for only to the cutoff (row w2-67).
        if sample.seen {
            if console.accept_by(Some(deadline))? {
                self.accepts.push(screen_ns(delivered, sample.present_ns));
            } else if let Some(waiting) = console.accepting.take() {
                self.recording.push(Recording {
                    waiting,
                    delivered,
                    present_ns: sample.present_ns,
                });
            }
        }
        let split = oa_regional_session::wait_split::take();
        if kind == Kind::Audited {
            self.splits
                .push((split, sample.wait_ns.saturating_add(sample.compute_ns)));
        }
        // The frame is shown: the digests of the command's redraws are taken now.
        console.log.settle(console.runtime);
        console.log.defer_digests(console.runtime, false)?;
        self.baseline = std::mem::take(&mut console.baseline);
        let zero = self.zero.ok_or("no zero")?;
        self.delivered_ns.push(
            u64::try_from(delivered.saturating_duration_since(zero).as_nanos()).unwrap_or(u64::MAX),
        );
        self.stats.add(&sample);
        self.samples.push(sample);
        Ok(())
    }

    /// The rows of `commands.csv` not yet written, with the header the first time.
    pub fn new_rows(&mut self) -> String {
        let mut text = String::new();
        if self.rows_written == 0 && !self.samples.is_empty() {
            text.push_str(COMMANDS_HEADER);
        }
        for (i, s) in self.samples.iter().enumerate().skip(self.rows_written) {
            text.push_str(&format!(
                "{},{},{},{},{},{},{},{}\n",
                self.gone + i as u64 + 1,
                s.kind.name(),
                self.delivered_ns.get(i).copied().unwrap_or(0),
                s.wait_ns,
                s.compute_ns,
                s.present_ns,
                u8::from(s.seen),
                s.why.replace(',', ";")
            ));
        }
        self.rows_written = self.samples.len();
        text
    }

    /// Drops the samples already written to `commands.csv`; the figures of the run stay in `stats`.
    pub fn drop_written(&mut self) {
        let n = self.rows_written.min(self.samples.len());
        self.samples.drain(..n);
        self.delivered_ns.drain(..n.min(self.delivered_ns.len()));
        self.gone += n as u64;
        self.rows_written = 0;
    }

    /// For a run with no record directory: keeps the newest [`KEEP_SAMPLES`] samples.
    pub fn keep_newest(&mut self) {
        if self.samples.len() > 2 * KEEP_SAMPLES {
            let n = self.samples.len() - KEEP_SAMPLES;
            self.samples.drain(..n);
            self.delivered_ns.drain(..n.min(self.delivered_ns.len()));
            self.gone += n as u64;
            self.rows_written = self.rows_written.saturating_sub(n);
        }
    }

    /// What a run's record says of the log and the audit chain on disk, for the writer to read.
    pub fn disk(&self) -> OnDisk {
        OnDisk {
            dir: self.config.dir.clone(),
            written: Arc::clone(&self.written),
        }
    }

    /// Closes the log and gives what the commands did.
    pub fn finish(self, runtime: &RegionalRuntime) -> CommandsRun {
        let disk = self.disk();
        let (audit_records, audit_error) = self.read_audit_chain(runtime);
        let summary = self.log.finish();
        // Read once the log's writer has made every write.
        let (log_bytes, audit_bytes) = (disk.log_bytes(), disk.audit_bytes());
        CommandsRun {
            samples: self.samples,
            delivered_ns: self.delivered_ns,
            stats: self.stats,
            log_bytes,
            audit_bytes,
            every_s: self.config.every_s,
            log_line: summary.line(),
            audited_split: split_lines(&self.splits),
            accepts: self.accepts,
            audit_records,
            audit_error,
        }
    }

    /// Reads the entry audit chain from its first record to the last the runtime wrote: its records
    /// counted, or why it could not be read.
    fn read_audit_chain(&self, runtime: &RegionalRuntime) -> (u64, String) {
        let Some(checkpoint) = crate::runtime::regional_entry_checkpoint(runtime) else {
            return (0, String::new());
        };
        let mut records = 0u64;
        let path = self.config.dir.join(crate::scale_response::AUDIT_FILE);
        match oa_audit_log::shell::read_records(&path, checkpoint, &mut |_| records += 1) {
            Ok(_) => (records, String::new()),
            Err(error) => (records, format!("{error:?}")),
        }
    }
}

/// The files of a run's commands, read by the record writer as it writes the run's line of them,
/// so the step neither lists nor sizes them (row w2-67). A7.2: cold struct.
pub struct OnDisk {
    dir: PathBuf,
    written: Arc<AtomicU64>,
}

impl OnDisk {
    /// Compressed bytes of the log written so far.
    pub fn log_bytes(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }

    /// The entry audit chain's size now, bytes.
    pub fn audit_bytes(&self) -> u64 {
        oa_regional_session::step_io::stall_point(&self.dir, "audit-size");
        // seal-allow: sizes the audit chain this run wrote in its own record directory
        std::fs::metadata(self.dir.join(crate::scale_response::AUDIT_FILE)).map_or(0, |m| m.len())
    }

    /// The chunks on disk now and their bytes.
    pub fn window(&self) -> (u64, u64) {
        oa_regional_session::step_io::stall_point(&self.dir, "window-scan");
        // seal-allow: lists the chunks this run wrote in its own record directory
        let Ok(dir) = std::fs::read_dir(&self.dir) else {
            return (0, 0);
        };
        dir.flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".gz"))
            .filter_map(|e| e.metadata().ok())
            .fold((0, 0), |(n, b), m| (n + 1, b + m.len()))
    }
}

/// One audited command's waits on the log and the audit chain, and its response time, nanoseconds.
type AuditedWait = (oa_regional_session::wait_split::Split, u64);
/// A part of the wait, read from one command's figures.
type Part = fn(&AuditedWait) -> u64;

/// The audited commands' waits, by part: p50, p95 and max, milliseconds. `else` is the response
/// less the parts, which is the step's own wait, the command's compute and anything not timed.
fn split_lines(splits: &[AuditedWait]) -> String {
    use crate::scale_response::millis_text as m;
    if splits.is_empty() {
        return String::new();
    }
    let parts: [(&str, Part); 9] = [
        (
            "input log: writer queue (alignment with the batch and the syncs ahead)",
            |x| x.0.log_queue_ns,
        ),
        ("input log: writer fdatasync", |x| x.0.log_sync_ns),
        ("input log: step waiting for it", |x| x.0.log_wait_ns),
        ("audit chain: write by the step (no sync)", |x| x.0.audit_ns),
        ("audit chain: sync waiting in the writer's queue", |x| {
            x.0.audit_queue_ns
        }),
        ("audit chain: writer sync", |x| x.0.audit_sync_ns),
        ("audit chain: step waiting for the sync", |x| {
            x.0.audit_wait_ns
        }),
        ("else (response less the waits above)", |x| {
            x.1.saturating_sub(
                x.0.log_wait_ns
                    .saturating_add(x.0.audit_ns)
                    .saturating_add(x.0.audit_wait_ns),
            )
        }),
        ("response", |x| x.1),
    ];

    let mut out = String::from("audited wait split\tpart\tp50_ms\tp95_ms\tmax_ms\n");
    for (name, get) in parts {
        let mut v: Vec<u64> = splits.iter().map(get).collect();
        v.sort_unstable();
        let at = |p: usize| {
            v.get((v.len().saturating_mul(p) / 100).min(v.len() - 1))
                .copied()
                .unwrap_or(0)
        };
        out.push_str(&format!(
            "audited wait split\t{name}\t{}\t{}\t{}\n",
            m(at(50)),
            m(at(95)),
            m(v.last().copied().unwrap_or(0))
        ));
    }
    out
}

/// Whether the response part of the day passes: every command seen and every kind's screen time
/// at the 95th percentile under [`LIMIT_P95_NS`].
pub fn passes(run: &CommandsRun) -> bool {
    run.stats.count() > 0
        && run.stats.not_seen() == 0
        && KINDS
            .iter()
            .all(|k| run.stats.kind(*k).screen_p95_ns < LIMIT_P95_NS)
        && accept_p95(&run.accepts) < LIMIT_ACCEPT_P95_NS
        && run.audit_error.is_empty()
}

/// The acceptance figures at the 50th and 95th percentile and the largest, nanoseconds; zero for
/// no audited command shown as recording.
fn accept_figures(accepts: &[u64]) -> (u64, u64, u64) {
    let mut sorted = accepts.to_vec();
    sorted.sort_unstable();
    let at = |p: usize| {
        sorted
            .get((sorted.len().saturating_mul(p) / 100).min(sorted.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0)
    };
    (at(50), at(95), sorted.last().copied().unwrap_or(0))
}

fn accept_p95(accepts: &[u64]) -> u64 {
    accept_figures(accepts).1
}

/// The lines of the report for the commands, milliseconds.
pub fn report_lines(run: &CommandsRun) -> String {
    use crate::scale_response::millis_text as m;
    let mut out = format!(
        "commands\t{} delivered, one every {} s, rotating {}; every one seen {}; {}\n",
        run.stats.count(),
        run.every_s,
        KINDS.map(Kind::name).join(", "),
        run.stats.not_seen() == 0,
        run.log_line,
    );
    out.push_str("kind\tcount\tnot_seen\tresp_p50_ms\tresp_p95_ms\tresp_max_ms\tscreen_p50_ms\tscreen_p95_ms\tscreen_max_ms\n");
    for kind in KINDS {
        let s: KindStats = run.stats.kind(kind);
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            kind.name(),
            s.count,
            s.not_seen,
            m(s.median_ns),
            m(s.p95_ns),
            m(s.max_ns),
            m(s.screen_median_ns),
            m(s.screen_p95_ns),
            m(s.screen_max_ns),
        ));
    }
    out.push_str(&format!(
        "response\t{}: every command seen and every kind's first display, for an audited command the recording mark, with screen p95 under {} ms; an audited command's acceptance (the row that says its audit record is on disk) with screen p95 under {} ms, a limit of ours (response is delivery to the changed pixels; screen adds the copy toward the display and the flip bound of one refresh, which is not measured)\n",
        if passes(run) { "PASS" } else { "FAIL" },
        LIMIT_P95_NS / 1_000_000,
        LIMIT_ACCEPT_P95_NS / 1_000_000
    ));
    out.push_str(&format!(
        "entry audit chain\t{} records read from its first to the last the run wrote{}\n",
        run.audit_records,
        if run.audit_error.is_empty() {
            String::new()
        } else {
            format!("; FAILED: {}", run.audit_error)
        }
    ));
    if !run.accepts.is_empty() {
        let (p50, p95, max) = accept_figures(&run.accepts);
        out.push_str(&format!(
            "audited acceptance\t{}\tcommands\tscreen_p50_ms\t{}\tscreen_p95_ms\t{}\tscreen_max_ms\t{}\tlimit_p95_ms\t{} (ours: the fsync p95 under load on the development laptop was 187 to 690 ms)\n",
            run.accepts.len(),
            m(p50),
            m(p95),
            m(max),
            LIMIT_ACCEPT_P95_NS / 1_000_000
        ));
    }
    out.push_str(&run.audited_split);
    out.push_str("not measured\taccepted audited commands that change a track or an alert (a suppression or inhibit of a real alert); the audited entry here is refused by the session and recorded on the audit chain\n");
    out.push_str(&format!(
        "input log\t{} compressed bytes written in the run; a rolling window of {KEEP_CHUNKS} chunks of {} s stays on disk, with the evidence lines of the same chunks\n",
        run.log_bytes, CHUNK_SYNCS
    ));
    // The chain is verified from its first record: deleting its start would leave the rest
    // unverifiable, so it is kept whole and measured.
    out.push_str(&format!(
        "entry audit chain\t{} bytes, kept whole (a hash chain is verified from its first record)\n",
        run.audit_bytes
    ));
    out
}

/// What a frame decided, chained: the tracks and every alert list of the frame, with nothing of
/// the display in it. Two runs that decide alike give the same chain, whatever was drawn.
pub fn chain_safety(chain: &[u8; 32], frame: &RegionalFrame) -> [u8; 32] {
    let s = &frame.surveillance;
    let text = format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}",
        s.tracks, s.ca_open, s.ca_closed, s.ca_altitude_lost, s.ca_suppressed
    );
    let mut joined = chain.to_vec();
    joined.extend_from_slice(text.as_bytes());
    oa_sha256::sha256(&joined)
}

#[cfg(test)]
#[path = "whole_nas_commands_tests.rs"]
mod tests;

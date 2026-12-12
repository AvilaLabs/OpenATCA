//! File-backed input log for a session run (shell). The log file is appended and flushed per
//! record and fsynced per frame cutoff; beside it the run writes `<log>.evidence`, one line per
//! record, which a replay from the log alone is checked against.

use crate::durable_sync::{Drained, SyncJob};
use crate::fill_monitor::FillSample;
use crate::input_log::{
    defers_digest, replay_stream, Applied, Durable, Evidence, InputSide, LogFault, LogInput,
    LogStop, SessionLog,
};
use crate::runtime::{
    regional_defer_digests, regional_held_digests, regional_take_held_digests, RegionalRuntime,
};
use crate::scale_memory::{Bytes, Rows};
use oa_display::core::raster_inc::HELD_MAX;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// Records and bytes one file-backed log may hold (an hour of ticks is well inside both).
const MAX_RECORDS: u64 = 1 << 24;
const MAX_BYTES: u64 = 1 << 32;

std::thread_local! {
    static THREAD_LIMITS: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// Lowers the record and byte bounds of the logs this thread creates, so a test can reach them
/// without writing gigabytes. Nothing in the product calls it; `None` restores the bounds.
#[doc(hidden)]
pub fn set_thread_limits(limits: Option<(u64, u64)>) {
    THREAD_LIMITS.with(|cell| cell.set(limits));
}

fn limits() -> (u64, u64) {
    THREAD_LIMITS
        .with(|cell| cell.get())
        .unwrap_or((MAX_RECORDS, MAX_BYTES))
}
/// Largest log file a replay reads: what the writer may write, one bound for both sides.
pub const MAX_LOG_FILE_BYTES: u64 = MAX_BYTES;

/// The evidence file that goes with a log file.
pub fn evidence_path(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".evidence");
    PathBuf::from(name)
}

pub(crate) fn create_new(path: &Path) -> Result<File, String> {
    oa_sealed::refuse(path)?;
    // seal-allow: create-new input log output after path refusal; write only, never reads an input
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    oa_sealed::Sealed::production()
        .verify_open(path, &file)
        .map_err(|error| error.to_string())?;
    Ok(file)
}

/// Where a log's bytes go: one file, or the rolling window of compressed chunks.
// A7.2: cold enum, size guard waived; one per run.
enum Sink {
    Plain(File),
    Rolling(Box<Rolling>),
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Sink::Plain(file) => file.write(buf),
            Sink::Rolling(rolling) => rolling.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Sink::Plain(file) => file.flush(),
            Sink::Rolling(rolling) => rolling.flush(),
        }
    }
}

impl Durable for Sink {
    fn make_durable(&mut self) -> std::io::Result<()> {
        match self {
            Sink::Plain(file) => file.sync_data(),
            Sink::Rolling(rolling) => rolling.make_durable(),
        }
    }

    fn prepare_sync(&mut self) -> std::io::Result<SyncJob> {
        match self {
            Sink::Plain(file) => file.prepare_sync(),
            Sink::Rolling(rolling) => rolling.prepare_sync(),
        }
    }
}

/// How the rolling log is kept. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollingConfig {
    /// An existing directory the chunks go in: `log-000000.gz`, `log-000001.gz` and so on.
    pub dir: PathBuf,
    /// Cutoffs (fsyncs of the log) in one chunk.
    pub chunk_syncs: u32,
    /// Chunks kept on disk, the one being written included; the chunk before them is deleted
    /// each time a new one is started.
    pub keep: u32,
    /// The most compressed bytes the closed chunks may hold together. When a chunk is closed and
    /// the total is above it, the oldest chunks go first, one at a time, until it is not. The
    /// chunk being written is never deleted. `u64::MAX` is no cap.
    pub cap_bytes: u64,
}

/// A chunk of a rolling log holds at most this many records and this many bytes before the
/// cutoff that ends it, so no count is a lifetime count: the chunks bound the records, and the
/// log as a whole has none. Half of what one plain log file may hold, as the check is made at a
/// cutoff and a cutoff's inputs come after it.
// (The record count is small in this crate's own tests, so the bound is reached by one.)
const CHUNK_MAX_RECORDS: u64 = if cfg!(test) { 20 } else { MAX_RECORDS / 2 };
const CHUNK_MAX_BYTES: u64 = MAX_BYTES / 2;

/// The log as a run of gzip files, each of `chunk_syncs` cutoffs, compressed with `oa-deflate` at
/// its fastest level. The first chunk begins with the log header, so the kept chunks are a
/// window of the log, not a log that replays from its start. Every cutoff is a sync flush, so a
/// crash loses at most the inputs since the last cutoff.
// A7.2: cold struct, size guard waived; one per run.
struct Rolling {
    config: RollingConfig,
    gz: oa_deflate::GzipWriter,
    file: File,
    index: u32,
    syncs: u32,
    /// Compressed bytes written to every chunk, deleted ones included.
    written: Arc<AtomicU64>,
    /// The number of the chunk being written, for the evidence that rolls with it.
    chunk: Arc<AtomicU32>,
    /// The number of the oldest chunk still on disk, which the evidence follows.
    oldest: Arc<AtomicU32>,
    /// The closed chunks on disk, oldest first, with the compressed bytes of each.
    closed: VecDeque<(u32, u64)>,
    /// Compressed bytes and records (writes) of the chunk being written, and its uncompressed bytes.
    chunk_compressed: u64,
    chunk_records: u64,
    chunk_bytes: u64,
}

/// Where the evidence lines go: one file, or the chunks of the rolling window, which follow the
/// log's chunk number.
// A7.2: cold enum, size guard waived; one per run.
enum EvidenceSink {
    Plain(File),
    Rolling(Box<RollingEvidence>),
}

impl EvidenceSink {
    fn sync_all(&self) -> std::io::Result<()> {
        match self {
            EvidenceSink::Plain(file) => file.sync_all(),
            EvidenceSink::Rolling(rolling) => rolling.file.sync_all(),
        }
    }
}

impl Write for EvidenceSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            EvidenceSink::Plain(file) => file.write(buf),
            EvidenceSink::Rolling(rolling) => rolling.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            EvidenceSink::Plain(file) => file.flush(),
            EvidenceSink::Rolling(rolling) => rolling.flush(),
        }
    }
}

// A7.2: cold struct, size guard waived; one per run.
struct RollingEvidence {
    dir: PathBuf,
    gz: oa_deflate::GzipWriter,
    file: File,
    index: u32,
    chunk: Arc<AtomicU32>,
    oldest: Arc<AtomicU32>,
    /// The first evidence chunk not yet deleted.
    first: u32,
}

fn evidence_chunk_path(dir: &Path, index: u32) -> PathBuf {
    dir.join(format!("evidence-{index:06}.gz"))
}

impl RollingEvidence {
    fn create(
        config: &RollingConfig,
        chunk: Arc<AtomicU32>,
        oldest: Arc<AtomicU32>,
    ) -> Result<Self, String> {
        Ok(Self {
            dir: config.dir.clone(),
            gz: oa_deflate::GzipWriter::new(1),
            file: create_new(&evidence_chunk_path(&config.dir, 0))?,
            index: 0,
            chunk,
            oldest,
            first: 0,
        })
    }

    /// Moves to the log's chunk when the log has moved on, and drops the chunk that left the window.
    fn follow(&mut self) -> std::io::Result<()> {
        let now = self.chunk.load(Ordering::Relaxed);
        while self.index < now {
            let file = &mut self.file;
            self.gz.finish(&mut |bytes| file.write_all(bytes))?;
            self.index += 1;
            self.gz = oa_deflate::GzipWriter::new(1);
            self.file = create_new(&evidence_chunk_path(&self.dir, self.index))
                .map_err(std::io::Error::other)?;
        }
        // The evidence of a chunk the log no longer holds goes with it.
        let oldest = self.oldest.load(Ordering::Relaxed);
        while self.first < oldest.min(self.index) {
            std::fs::remove_file(evidence_chunk_path(&self.dir, self.first))?;
            self.first += 1;
        }
        Ok(())
    }
}

impl Write for RollingEvidence {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.follow()?;
        let file = &mut self.file;
        self.gz.write(buf, &mut |bytes| file.write_all(bytes))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let file = &mut self.file;
        self.gz.flush(&mut |bytes| file.write_all(bytes))
    }
}

impl Rolling {
    fn create(config: RollingConfig) -> Result<Self, String> {
        let file = create_new(&chunk_path(&config.dir, 0))?;
        Ok(Self {
            config,
            gz: oa_deflate::GzipWriter::new(1),
            file,
            index: 0,
            syncs: 0,
            written: Arc::new(AtomicU64::new(0)),
            chunk: Arc::new(AtomicU32::new(0)),
            oldest: Arc::new(AtomicU32::new(0)),
            closed: VecDeque::new(),
            chunk_compressed: 0,
            chunk_records: 0,
            chunk_bytes: 0,
        })
    }

    fn emit(
        file: &mut File,
        written: &AtomicU64,
        chunk_compressed: &mut u64,
        bytes: &[u8],
    ) -> std::io::Result<()> {
        written.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        *chunk_compressed = chunk_compressed.saturating_add(bytes.len() as u64);
        file.write_all(bytes)
    }

    /// Ends the chunk, starts the next, and deletes the one that has left the window.
    fn roll(&mut self, sync_now: bool) -> std::io::Result<()> {
        let (file, written, compressed) =
            (&mut self.file, &self.written, &mut self.chunk_compressed);
        self.gz
            .finish(&mut |bytes| Self::emit(file, written, compressed, bytes))?;
        if sync_now {
            self.file.sync_data()?;
        }
        self.closed.push_back((self.index, self.chunk_compressed));
        self.index += 1;
        self.chunk.store(self.index, Ordering::Relaxed);
        self.syncs = 0;
        (self.chunk_compressed, self.chunk_records, self.chunk_bytes) = (0, 0, 0);
        self.gz = oa_deflate::GzipWriter::new(1);
        self.file =
            create_new(&chunk_path(&self.config.dir, self.index)).map_err(std::io::Error::other)?;
        // Oldest first: past the window of `keep` chunks (the open one counts), then past the cap.
        let room = usize::try_from(self.config.keep.max(1) - 1).unwrap_or(usize::MAX);
        loop {
            let total = self
                .closed
                .iter()
                .fold(0u64, |sum, (_, size)| sum.saturating_add(*size));
            if self.closed.len() <= room && total <= self.config.cap_bytes {
                break;
            }
            let Some((old, _)) = self.closed.pop_front() else {
                break;
            };
            std::fs::remove_file(chunk_path(&self.config.dir, old))?;
            self.oldest.store(old + 1, Ordering::Relaxed);
        }
        Ok(())
    }
}

fn chunk_path(dir: &Path, index: u32) -> PathBuf {
    dir.join(format!("log-{index:06}.gz"))
}

impl Write for Rolling {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let (file, written, compressed) =
            (&mut self.file, &self.written, &mut self.chunk_compressed);
        self.gz.write(buf, &mut |bytes| {
            Self::emit(file, written, compressed, bytes)
        })?;
        self.chunk_records = self.chunk_records.saturating_add(1);
        self.chunk_bytes = self.chunk_bytes.saturating_add(buf.len() as u64);
        Ok(buf.len())
    }

    /// Nothing: the cutoff, not each record, flushes.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Durable for Rolling {
    fn make_durable(&mut self) -> std::io::Result<()> {
        let (file, written, compressed) =
            (&mut self.file, &self.written, &mut self.chunk_compressed);
        self.gz
            .flush(&mut |bytes| Self::emit(file, written, compressed, bytes))?;
        self.file.sync_data()?;
        self.syncs += 1;
        if self.syncs >= self.config.chunk_syncs
            || self.chunk_records >= CHUNK_MAX_RECORDS
            || self.chunk_bytes >= CHUNK_MAX_BYTES
        {
            self.roll(true)?;
        }
        Ok(())
    }

    /// As [`Rolling::make_durable`], with the wait for the disk left to the job: the compressor is
    /// flushed here, and the job syncs the chunk as it is now. A chunk that ends at this cutoff
    /// is closed here and the job syncs it, trailer and all, so the next chunk starts while the
    /// last one is still being synced.
    fn prepare_sync(&mut self) -> std::io::Result<SyncJob> {
        let (file, written, compressed) =
            (&mut self.file, &self.written, &mut self.chunk_compressed);
        self.gz
            .flush(&mut |bytes| Self::emit(file, written, compressed, bytes))?;
        let chunk = self.file.try_clone()?;
        self.syncs += 1;
        if self.syncs >= self.config.chunk_syncs
            || self.chunk_records >= CHUNK_MAX_RECORDS
            || self.chunk_bytes >= CHUNK_MAX_BYTES
        {
            self.roll(false)?;
        }
        Ok(Box::new(move || chunk.sync_data()))
    }
}

/// What a finished run wrote.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSummary {
    /// What the writer thread left on disk, for a log with a group commit.
    pub durable: Option<Drained>,
    pub records: u64,
    pub syncs: u64,
    pub failures: u64,
    pub tail: [u8; 32],
    /// Where and why logging stopped, when it did.
    pub stop: Option<LogStop>,
    /// Inputs the session applied without a record in the log.
    pub unlogged: u64,
}

impl LogSummary {
    /// The line a finished run prints about its log.
    pub fn line(&self) -> String {
        let base = format!(
            "input log: {} records, {} fsyncs, {} failures",
            self.records, self.syncs, self.failures
        );
        match &self.stop {
            None => base,
            Some(stop) => format!(
                "{base}; INPUT LOG STOPPED after {} records ({}), {} inputs not logged",
                stop.records, stop.reason, self.unlogged
            ),
        }
    }
}

/// A session's log on disk and its evidence file.
// A7.2: cold struct, size guard waived; one per run.
pub struct FileLog {
    session: SessionLog<Sink>,
    evidence: BufWriter<EvidenceSink>,
    /// The evidence line for a stop is written once, when the stop is first seen.
    stop_written: bool,
    /// Where the line that states what was durable is written when the log finishes.
    durable_path: PathBuf,
    /// Whether control redraws are hashed after the frame is shown (see [`FileLog::defer_digests`]).
    deferring: bool,
    /// The records whose evidence line waits for the digest of a held control frame, oldest first.
    pending: [u64; HELD_MAX],
    pending_len: usize,
    /// Whether the last `apply` left its digest waiting.
    last_deferred: bool,
    /// When kept, the digest of each settled line, oldest first, until the caller takes them; a
    /// digest that failed is `None`.
    keep_settled: bool,
    settled: Vec<Option<[u8; 32]>>,
}

impl FileLog {
    /// The bytes the log's and the evidence's compressors hold; 0 for a plain log.
    fn compressor_bytes(&self) -> (u64, u64) {
        let log = match self.session.sink() {
            Sink::Rolling(rolling) => rolling.gz.reserved_bytes() as u64,
            Sink::Plain(_) => 0,
        };
        let evidence = match self.evidence.get_ref() {
            EvidenceSink::Rolling(rolling) => rolling.gz.reserved_bytes() as u64,
            EvidenceSink::Plain(_) => 0,
        };
        (log, evidence)
    }

    /// What the log holds beside its files, for the memory series: the settled digests, the
    /// evidence writer's buffer and the two compressors of a rolling log. The session log's own
    /// buffers (`SessionLog`) are not itemised.
    pub fn memory_rows(&self, rows: &mut Rows) {
        rows.vec(
            "run",
            "input log settled digests (FileLog.settled)",
            &self.settled,
        );
        let evidence = self.evidence.capacity() as u64;
        rows.counted(
            "run",
            "input log evidence writer buffer (BufWriter)",
            Bytes {
                reserved: evidence,
                used: evidence,
            },
        );
        let (log_gz, evidence_gz) = self.compressor_bytes();
        for (name, bytes) in [
            ("input log compressor (GzipWriter, fixed)", log_gz),
            (
                "input log evidence compressor (GzipWriter, fixed)",
                evidence_gz,
            ),
        ] {
            rows.counted(
                "run",
                name,
                Bytes {
                    reserved: bytes,
                    used: bytes,
                },
            );
        }
    }

    /// Creates `path` and `<path>.evidence`, both new, and writes the header. A log that cannot
    /// be created refuses the run before it starts; once it runs, nothing the log does stops it.
    pub fn create(path: &Path, adaptation: [u8; 32]) -> Result<Self, String> {
        let log = create_new(path)?;
        let evidence = create_new(&evidence_path(path))?;
        let (max_records, max_bytes) = limits();
        Self::with_sink(
            Sink::Plain(log),
            EvidenceSink::Plain(evidence),
            adaptation,
            (max_records, max_bytes),
            durable_path(path),
        )
    }

    /// As [`FileLog::create`], but the log is written compressed in chunks of
    /// `rolling.chunk_syncs` cutoffs, of which only the newest `rolling.keep` stay on disk (see
    /// [`Rolling`]). Returns the log and the count of compressed bytes written so far.
    pub fn create_rolling(
        adaptation: [u8; 32],
        rolling: RollingConfig,
    ) -> Result<(Self, Arc<AtomicU64>), String> {
        let rolling_dir = rolling.dir.clone();
        let sink = Rolling::create(rolling)?;
        let written = sink.written.clone();
        // The evidence rolls with the log: its chunk of the same number, the same window.
        let evidence = EvidenceSink::Rolling(Box::new(RollingEvidence::create(
            &sink.config,
            sink.chunk.clone(),
            sink.oldest.clone(),
        )?));
        // No count is of the whole log: the chunks hold the records, and a session has no lifetime.
        let log = Self::with_sink(
            Sink::Rolling(Box::new(sink)),
            evidence,
            adaptation,
            (u64::MAX, u64::MAX),
            rolling_dir.join(DURABLE_FILE),
        )?;
        Ok((log, written))
    }

    fn with_sink(
        sink: Sink,
        evidence: EvidenceSink,
        adaptation: [u8; 32],
        (max_records, max_bytes): (u64, u64),
        durable_path: PathBuf,
    ) -> Result<Self, String> {
        let mut session = SessionLog::durable(adaptation, sink, max_records, max_bytes)
            .map_err(|error| error.text())?;
        // The sync runs behind the step (OA-REG-078). With no thread to run it on, the log keeps
        // the sync beside the step, which waits for it.
        let _ = session.group_commit();
        Ok(Self {
            session,
            evidence: BufWriter::new(evidence),
            stop_written: false,
            durable_path,
            deferring: false,
            pending: [0; HELD_MAX],
            pending_len: 0,
            last_deferred: false,
            keep_settled: false,
            settled: Vec::new(),
        })
    }

    /// The two fill samples of the log, records then bytes. Inputs applied without a record count
    /// as refused on both.
    pub fn fill(&self) -> [FillSample; 2] {
        let (records, max_records, bytes, max_bytes) = self.session.fill();
        let refused = self.session.unlogged();
        [
            FillSample {
                used: records,
                capacity: max_records,
                refused,
            },
            FillSample {
                used: bytes,
                capacity: max_bytes,
                refused,
            },
        ]
    }

    /// From now on the sync at a cutoff runs beside the step, which waits for it (the form before
    /// the group commit, OA-REG-078). Called before the first input.
    pub fn sync_beside_step(&mut self) {
        self.session.sync_beside_step();
    }

    /// The side state of the log's session.
    pub fn side_mut(&mut self) -> &mut InputSide {
        &mut self.session.side
    }

    /// Logs, applies and records the evidence line. A log or evidence failure stops the logging,
    /// states where in the evidence file, and never the session: the input is applied either way.
    pub fn apply(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
        self.apply_inner(runtime, input, true)
    }

    /// As [`FileLog::apply`], but the digest of a control redraw is taken now, whatever the log
    /// is doing for the others. Lines that wait are written first.
    pub fn apply_at_once(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
        self.apply_inner(runtime, input, false)
    }

    /// Whether the last `apply` left its digest to be taken at the next `settle`.
    pub fn last_deferred(&self) -> bool {
        self.last_deferred
    }

    /// From now on `settle` keeps the digests it takes for [`FileLog::take_settled`].
    pub fn keep_settled(&mut self) {
        self.keep_settled = true;
    }

    /// The digests settled since the last call, oldest first; `None` where the digest failed.
    pub fn take_settled(&mut self) -> Vec<Option<[u8; 32]>> {
        std::mem::take(&mut self.settled)
    }

    fn apply_inner(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
        allow_deferral: bool,
    ) -> Applied {
        self.last_deferred = false;
        // A control redraw may leave its digest for after the frame is shown; any other input
        // first writes the lines that wait, so the evidence stays in the order of the records.
        // A log that has stopped records nothing and so writes no line to wait for: the digest is
        // taken at once.
        let deferrable = allow_deferral
            && self.deferring
            && self.session.stop().is_none()
            && defers_digest(input)
            && self.pending_len < HELD_MAX;
        if !deferrable {
            self.settle(runtime);
        }
        let record = self.session.log().records();
        let held = regional_held_digests(runtime);
        // The runtime holds only while this is on; it was made ready by `defer_digests`.
        let _ = regional_defer_digests(runtime, deferrable);
        let mut applied = self.session.apply_live(runtime, input);
        let _ = regional_defer_digests(runtime, false);
        // A "log behind" record the cutoff was preceded by comes first, with its own line.
        let mut record = record;
        if let Some(notice) = self.session.take_notice_evidence() {
            self.settle(runtime);
            self.write_evidence(record, &notice);
            record = record.saturating_add(1);
        }
        // The record is in the log (its evidence belongs beside it) unless the append failed.
        if self.session.log().records() > record {
            if deferrable
                && regional_held_digests(runtime) > held
                && matches!(applied.evidence, Evidence::Control(_))
            {
                if let Some(slot) = self.pending.get_mut(self.pending_len) {
                    *slot = record;
                    self.pending_len += 1;
                    self.last_deferred = true;
                }
            } else {
                // Earlier records come first.
                self.settle(runtime);
                self.write_evidence(record, &applied.evidence);
            }
        } else if deferrable
            && regional_held_digests(runtime) > held
            && matches!(applied.evidence, Evidence::Control(_))
        {
            // The log stopped on this very input, so it has no line; the digest it was to leave
            // for later is taken now and returned in the place of the empty one.
            applied.evidence = self.settle_with_last(runtime).1.unwrap_or_else(|| {
                Evidence::Refused("the frame held for its digest is gone".into())
            });
        } else {
            self.settle(runtime);
        }
        self.note_stop();
        applied
    }

    fn write_evidence(&mut self, record: u64, evidence: &Evidence) {
        let written = writeln!(self.evidence, "{record}\t{}", evidence.line());
        if let Err(error) = written {
            self.session
                .stop_logging(format!("evidence write failed: {error}"));
        }
    }

    /// From now on a control redraw is applied and its record logged at once, and its digest is
    /// taken by [`FileLog::settle`], from the frame as it was. The evidence is the same bytes in
    /// the same order: each line is written before the line of any later record, and
    /// before the next input that is not a control redraw. The caller settles after it shows the
    /// frame. Turning it off settles.
    pub fn defer_digests(&mut self, runtime: &mut RegionalRuntime, on: bool) -> Result<(), String> {
        if on {
            regional_defer_digests(runtime, true)?;
            regional_defer_digests(runtime, false)?;
        } else {
            self.settle(runtime);
        }
        self.deferring = on;
        Ok(())
    }

    /// Takes the digests of the frames held, and writes the evidence lines that wait for them. A
    /// digest that fails is written as the refusal it would have been, so no line is dropped.
    /// Returns how many failed.
    pub fn settle(&mut self, runtime: &mut RegionalRuntime) -> usize {
        self.settle_inner(runtime, false).0
    }

    /// As [`FileLog::settle`], and the evidence of the frame held after those that wait: the one
    /// an input left that was not logged.
    fn settle_with_last(&mut self, runtime: &mut RegionalRuntime) -> (usize, Option<Evidence>) {
        self.settle_inner(runtime, true)
    }

    fn settle_inner(
        &mut self,
        runtime: &mut RegionalRuntime,
        with_last: bool,
    ) -> (usize, Option<Evidence>) {
        // A frame held for a record that was not logged has no line; it is let go here.
        if self.pending_len == 0 && regional_held_digests(runtime) == 0 {
            return (0, None);
        }
        let mut taken = regional_take_held_digests(runtime);
        let mut failed = 0;
        for i in 0..self.pending_len {
            let record = self.pending.get(i).copied().unwrap_or(0);
            let evidence = match taken.get_mut(i).and_then(Option::take) {
                Some(Ok(digest)) => Evidence::Control(digest),
                Some(Err(reason)) => Evidence::Refused(reason),
                None => Evidence::Refused("the frame held for its digest is gone".into()),
            };
            failed += usize::from(matches!(evidence, Evidence::Refused(_)));
            if self.keep_settled {
                self.settled.push(match evidence {
                    Evidence::Control(digest) => Some(digest),
                    _ => None,
                });
            }
            self.write_evidence(record, &evidence);
        }
        let last = if with_last {
            taken
                .get_mut(self.pending_len)
                .and_then(Option::take)
                .map(|digest| match digest {
                    Ok(digest) => Evidence::Control(digest),
                    Err(reason) => Evidence::Refused(reason),
                })
        } else {
            None
        };
        self.pending_len = 0;
        self.note_stop();
        (failed, last)
    }

    /// The ticket of the audit sync the last input left to the writer, if it did (see
    /// [`SessionLog::take_audit_ticket`]).
    pub fn take_audit_ticket(&mut self) -> Option<u64> {
        self.session.take_audit_ticket()
    }

    /// Where the audit sync of `ticket` stands (see [`SessionLog::audit_ticket_state`]).
    pub fn audit_ticket_state(&mut self, ticket: u64) -> Option<Result<(), String>> {
        self.session.audit_ticket_state(ticket)
    }

    /// Tests: the writer is held on a sync that ends when the returned sender is used.
    #[cfg(test)]
    pub(crate) fn hold_writer_for_test(&mut self) -> std::sync::mpsc::Sender<()> {
        self.session.hold_writer_for_test()
    }

    /// Tests: the log stops as it does at a limit or a failed write.
    #[cfg(test)]
    pub fn stop_for_test(&mut self, reason: &str) {
        self.session.stop_logging(reason.into());
    }

    /// Writes the stop line into the evidence file the first time the log is seen stopped.
    fn note_stop(&mut self) {
        if self.stop_written {
            return;
        }
        if let Some(stop) = self.session.stop() {
            self.stop_written = true;
            // Best effort: when the evidence file is what failed, this fails too.
            let _ = writeln!(
                self.evidence,
                "{STOP_MARK}\t{}\t{}",
                stop.records,
                stop.reason.replace(['\t', '\n'], " ")
            );
        }
    }

    /// As [`FileLog::apply`]; `Err` is an input the runtime refused (the live run's own error),
    /// never a log failure.
    pub fn apply_strict(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
    ) -> Result<Applied, String> {
        let applied = self.apply(runtime, input);
        match applied.evidence {
            Evidence::Refused(reason) => Err(reason),
            _ => Ok(applied),
        }
    }

    /// Flushes both files and fsyncs the evidence. A failure here is a stop like any other: it is
    /// in the summary, and the run it ends is already complete.
    pub fn finish(mut self) -> LogSummary {
        // Every handed-over sync is finished before the run is called done; a sync that failed
        // closes the log here, where it stands.
        let durable = self.session.drain_writer();
        // A frame still held has no digest to give; its line says so.
        for i in 0..self.pending_len {
            let record = self.pending.get(i).copied().unwrap_or(0);
            let evidence = Evidence::Refused("the log closed before the digest was taken".into());
            self.write_evidence(record, &evidence);
        }
        self.pending_len = 0;
        let mut flushed = self
            .evidence
            .flush()
            .map_err(|error| format!("evidence flush failed: {error}"));
        if flushed.is_ok() {
            flushed = self
                .evidence
                .get_ref()
                .sync_all()
                .map_err(|error| format!("evidence sync failed: {error}"));
        }
        if let Err(reason) = flushed {
            self.session.stop_logging(reason);
        }
        self.note_stop();
        if self.session.stop().is_some() {
            let _ = writeln!(
                self.evidence,
                "{UNLOGGED_MARK}\t{}",
                self.session.unlogged()
            );
            let _ = self.evidence.flush();
        }
        if let Some(drained) = &durable {
            // What is on disk when the writer stopped, and how far behind it ran: a file of its
            // own beside the evidence, which stays one line to a record.
            let _ = create_new(&self.durable_path).and_then(|mut file| {
                writeln!(file, "{}", durable_line(drained))
                    .and_then(|()| file.sync_all())
                    .map_err(|error| error.to_string())
            });
        }
        let stop = self.session.stop().cloned();
        let unlogged = self.session.unlogged();
        let log = self.session.into_log();
        LogSummary {
            durable,
            records: log.records(),
            syncs: log.syncs(),
            failures: log.failures(),
            tail: log.tail(),
            stop,
            unlogged,
        }
    }
}

/// What the console row says of a command whose audit record is written but not yet on disk, in
/// plain words: it is not accepted. Shown at once, and replaced by the command's result when the
/// record is durable (OA-REG-098).
pub const RECORDING_MARK: &str = "RECORDING, NOT YET ACCEPTED";

/// How long a command may show as recording before the console says the recording is late. Ours:
/// the fsync p95 under load on the development laptop was 187 to 690 ms, so ten seconds is more
/// than ten times its worst, and an operator is never left to wait on a silent mark.
pub const RECORDING_LATE_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

/// What the console does next for a command shown as recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingStep {
    /// The record is on disk: show the command's result.
    Accepted,
    /// The record's sync failed: show it as not recorded.
    Failed,
    /// Still not on disk after [`RECORDING_LATE_AFTER`], and the late row not yet shown.
    Late,
    /// Nothing to change yet.
    Wait,
}

/// The next step for a command shown as recording for `age`, given where its audit sync stands
/// (see [`SessionLog::audit_ticket_state`]) and whether the late row has been shown.
pub fn recording_step(
    state: Option<&Result<(), String>>,
    age: std::time::Duration,
    late_shown: bool,
) -> RecordingStep {
    match state {
        Some(Ok(())) => RecordingStep::Accepted,
        Some(Err(_)) => RecordingStep::Failed,
        None if !late_shown && age >= RECORDING_LATE_AFTER => RecordingStep::Late,
        None => RecordingStep::Wait,
    }
}

/// The row of command `command` while its audit record is not yet on disk.
pub fn recording_text(command: u64) -> String {
    format!("COMMAND {command} {RECORDING_MARK}")
}

/// The row of command `command` when the sync of its audit record failed.
pub fn recording_failed_text(command: u64) -> String {
    format!("COMMAND {command} NOT RECORDED, NOT ACCEPTED: LOG FAILED")
}

/// The row of command `command` when its audit record is still not on disk after ten seconds.
pub fn recording_late_text(command: u64) -> String {
    format!("COMMAND {command} RECORDING LATE, OVER 10 S, NOT ACCEPTED")
}

/// The evidence file's line where logging stopped: records held, then the first failure's reason.
pub const STOP_MARK: &str = "stopped";
/// The first word of the line a log with a group commit writes when it finishes: what was on disk
/// when the writer stopped, and how far behind the step it ran. The line is the only one in
/// `<log>.durable` (a plain log) or `durable.txt` (a rolling one), a file beside the evidence, which
/// stays one line to a record.
pub const DURABLE_MARK: &str = "durable";
/// The file of a rolling log's folder that holds the durable line.
pub const DURABLE_FILE: &str = "durable.txt";

/// The durable line's file beside a plain log.
pub fn durable_path(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".durable");
    PathBuf::from(name)
}

/// The durable line: the records and cutoffs on disk, the cutoffs handed over, the
/// times "log behind" was raised, the most cutoffs the disk was behind, whether it was still
/// raised, and how often the step waited for room.
pub fn durable_line(drained: &Drained) -> String {
    format!(
        "{DURABLE_MARK}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        drained.durable_records,
        drained.durable_cutoffs,
        drained.requested_cutoffs,
        drained.behind.episodes,
        drained.behind.max_lag,
        u8::from(drained.behind.open_at_end),
        drained.behind.full_waits
    )
}

/// The evidence file's last line after a stop: how many inputs were applied without a record.
pub const UNLOGGED_MARK: &str = "unlogged";

/// Opens the log at `path` for replay: the sealed-data guard on the open, a regular file, and no
/// larger than the writer may write. The file is read through a buffer, never whole.
pub fn open_log(path: &Path) -> Result<impl Read, String> {
    let (file, len) = oa_sealed::open_regular(path).map_err(|e| format!("guarded input: {e}"))?;
    if len > MAX_LOG_FILE_BYTES {
        return Err("input exceeds byte limit".into());
    }
    Ok(BufReader::with_capacity(1 << 16, file).take(MAX_LOG_FILE_BYTES))
}

/// One line per record from a replay of `source`, in the format of the evidence file, and the
/// fault that ended the log, if any. Lines are in the order of the records; a fault leaves the
/// lines of the records before it.
pub fn replay_lines_from<R: Read>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
) -> (Vec<String>, Option<LogFault>) {
    let mut lines = Vec::new();
    let fault = replay_stream(runtime, side, source, |record, item| {
        lines.push(format!("{record}\t{}", item.line()));
    });
    (lines, fault)
}

/// The text a refused log is reported with.
pub fn fault_text(fault: &LogFault) -> String {
    format!("log refused at record {}: {}", fault.record, fault.reason)
}

/// Compares a replay with a live run's evidence, one line at a time. The live file may end with
/// the lines a stopped log writes (where it stopped, how many inputs went unlogged); nothing else
/// may follow the last record.
// A7.2: cold struct, size guard waived; one per comparison.
pub struct EvidenceCompare<E: BufRead> {
    live: std::io::Lines<E>,
    index: usize,
    first_difference: Option<String>,
}

impl<E: BufRead> EvidenceCompare<E> {
    pub fn new(live: E) -> Self {
        Self {
            live: live.lines(),
            index: 0,
            first_difference: None,
        }
    }

    /// The next replayed line, against the next live one.
    pub fn push(&mut self, replayed: &str) {
        let index = self.index;
        self.index += 1;
        if self.first_difference.is_some() {
            return;
        }
        self.first_difference = match self.live.next() {
            Some(Ok(expected)) if expected == replayed => None,
            Some(Ok(expected)) => Some(differs(index, &expected, replayed)),
            Some(Err(error)) => Some(format!("evidence read failed: {error}")),
            None => Some(format!("record {index}: live evidence ends before it")),
        };
    }

    /// Records compared; the first difference, or a live line left after the last record, is the
    /// error. A replay that ended in a fault leaves live lines unread because of it, so they are
    /// not an error of their own and the fault is the one reported.
    pub fn finish(self) -> Result<usize, String> {
        self.finish_after(false)
    }

    /// As [`Self::finish`]; `faulted` is whether the replay ended in a fault.
    pub fn finish_after(mut self, faulted: bool) -> Result<usize, String> {
        if let Some(difference) = self.first_difference.take() {
            return Err(difference);
        }
        if faulted {
            return Ok(self.index);
        }
        for line in self.live {
            let line = line.map_err(|error| format!("evidence read failed: {error}"))?;
            let mark = line.split('\t').next().unwrap_or("");
            if mark != STOP_MARK && mark != UNLOGGED_MARK {
                return Err(format!(
                    "record {}: replay ends before the live evidence",
                    self.index
                ));
            }
        }
        Ok(self.index)
    }
}

/// Opens a live evidence file under the same guard and bound as the log it goes with.
pub fn open_evidence(path: &Path) -> Result<impl BufRead, String> {
    open_log(path).map(|source| BufReader::with_capacity(1 << 16, source))
}

/// Replays `source` into `runtime` and compares every record's line with `live` as it goes, in
/// memory bounded by the largest record. Returns the records compared. A log that ends in a
/// fault is an error that names the fault and how many records before it matched.
pub fn replay_check<R: Read, E: BufRead>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
    live: E,
) -> Result<usize, String> {
    let mut compare = EvidenceCompare::new(live);
    let fault = replay_stream(runtime, side, source, |record, item| {
        compare.push(&format!("{record}\t{}", item.line()));
    });
    let compared = compare.index;
    let matched = compare.finish_after(fault.is_some());
    match (fault, matched) {
        (_, Err(difference)) => Err(difference),
        (Some(fault), Ok(_)) => Err(format!(
            "{}; the {compared} records before it match the live evidence",
            fault_text(&fault)
        )),
        (None, Ok(records)) => Ok(records),
    }
}

fn differs(record: usize, live: &str, replayed: &str) -> String {
    let frame = live
        .split('\t')
        .nth(1)
        .filter(|_| live.split('\t').nth(1) == Some("frame"))
        .and_then(|_| live.split('\t').nth(2))
        .map(|sequence| format!(" (frame {sequence})"))
        .unwrap_or_default();
    format!("record {record}{frame} differs\n  live:   {live}\n  replay: {replayed}")
}

#[cfg(test)]
#[path = "input_log_file_summary_tests.rs"]
mod summary_tests;

#[cfg(test)]
#[path = "input_log_file_defer_tests.rs"]
mod defer_tests;

#[cfg(test)]
#[path = "input_log_file_rolling_tests.rs"]
mod rolling_tests;

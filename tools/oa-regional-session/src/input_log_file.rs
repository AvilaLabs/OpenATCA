//! File-backed input log for a session run (shell). The log file is appended and flushed per
//! record and fsynced per frame cutoff; beside it the run writes `<log>.evidence`, one line per
//! record, which a replay from the log alone is checked against. With the group commit every
//! call on these files is made by the writer thread (row w2-67).

use crate::bounded_call::{Call, CallEnd};
use crate::durable_sync::{Drained, SyncJob};
use crate::fill_monitor::FillSample;
use crate::input_log::{
    defers_digest, replay_stream, Applied, Durable, Evidence, InputSide, LogFault, LogInput,
    LogStop, SessionLog,
};
use crate::input_log_set::{
    before_path, has_later_file, numbered, EvidenceFiles, FileSet, LogFiles, LogSource,
};
use crate::log_stop::{stop_path, StopFile, StopNote, STOP_FILE};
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
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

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
enum LogFile {
    Plain(PlainFile),
    Rolling(Box<Rolling>),
}

impl LogFile {
    /// The path its file operations are named under, for the test stall points.
    fn scope(&self) -> &Path {
        match self {
            LogFile::Plain(plain) => &plain.log,
            LogFile::Rolling(rolling) => &rolling.config.dir,
        }
    }
}

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            LogFile::Plain(plain) => plain.write(buf),
            LogFile::Rolling(rolling) => rolling.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            LogFile::Plain(plain) => plain.file.flush(),
            LogFile::Rolling(rolling) => rolling.flush(),
        }
    }
}

impl Durable for LogFile {
    fn make_durable(&mut self) -> std::io::Result<()> {
        match self {
            LogFile::Plain(plain) => plain.file.make_durable(),
            LogFile::Rolling(rolling) => rolling.make_durable(),
        }
    }

    fn prepare_sync(&mut self) -> std::io::Result<SyncJob> {
        match self {
            LogFile::Plain(plain) => plain.file.prepare_sync(),
            LogFile::Rolling(rolling) => rolling.prepare_sync(),
        }
    }
}

/// The lock of a file the step and the writer thread share: the writer holds it for each call it
/// makes, and the step takes it only once the writer is drained.
fn lock<T>(file: &Mutex<T>) -> MutexGuard<'_, T> {
    file.lock().unwrap_or_else(PoisonError::into_inner)
}

/// As [`lock`], except that when the writer was given up the file may be held by a call that has
/// not returned and never will, and `None` says it is held: the closing thread must not wait for it.
fn lock_unless_held<T>(file: &Mutex<T>, abandoned: bool) -> Option<MutexGuard<'_, T>> {
    if !abandoned {
        return Some(lock(file));
    }
    match file.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// The log's side of its file: with a writer thread the bytes of each write are kept and handed to
/// it, and the whole of a cutoff's sync is its job; without one they are written at once.
// A7.2: cold struct, size guard waived; one per run.
struct Sink {
    file: Arc<Mutex<LogFile>>,
    queued: bool,
    /// The writes not yet taken for the writer, each as the log made it.
    pending: Vec<Vec<u8>>,
    /// The bytes the log's compressor holds, which never change: read once.
    compressor: u64,
}

impl Sink {
    fn new(file: LogFile) -> Self {
        let compressor = match &file {
            LogFile::Rolling(rolling) => rolling.gz.reserved_bytes() as u64,
            LogFile::Plain(..) => 0,
        };
        Self {
            file: Arc::new(Mutex::new(file)),
            queued: false,
            pending: Vec::new(),
            compressor,
        }
    }
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.queued {
            self.pending.push(buf.to_vec());
            return Ok(buf.len());
        }
        lock(&self.file).write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.queued {
            return Ok(());
        }
        lock(&self.file).flush()
    }
}

impl Durable for Sink {
    fn make_durable(&mut self) -> std::io::Result<()> {
        lock(&self.file).make_durable()
    }

    fn prepare_sync(&mut self) -> std::io::Result<SyncJob> {
        if !self.queued {
            return lock(&self.file).prepare_sync();
        }
        let file = Arc::clone(&self.file);
        Ok(Box::new(move || {
            let (sync, scope) = {
                let mut file = lock(&file);
                (file.prepare_sync()?, file.scope().to_path_buf())
            };
            crate::step_io::stall_point(&scope, "input-log-sync");
            sync()
        }))
    }

    fn set_queued(&mut self, queued: bool) {
        self.queued = queued;
    }

    fn take_write(&mut self) -> Option<(SyncJob, u64)> {
        if self.pending.is_empty() {
            return None;
        }
        let writes = std::mem::take(&mut self.pending);
        let held = writes.iter().map(|bytes| bytes.len() as u64).sum();
        let file = Arc::clone(&self.file);
        let job = Box::new(move || {
            let mut file = lock(&file);
            writes.iter().try_for_each(|bytes| file.write_all(bytes))
        });
        Some((job, held))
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
    Plain(File, PathBuf),
    Rolling(Box<RollingEvidence>),
}

impl EvidenceSink {
    fn sync_all(&self) -> std::io::Result<()> {
        match self {
            EvidenceSink::Plain(file, _) => {
                crate::input_log::require_linked(file)?;
                file.sync_all()
            }
            EvidenceSink::Rolling(rolling) => {
                crate::input_log::require_linked(&rolling.file)?;
                rolling.file.sync_all()
            }
        }
    }
}

impl Write for EvidenceSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            EvidenceSink::Plain(file, path) => {
                crate::step_io::stall_point(path, "evidence-write");
                file.write(buf)
            }
            EvidenceSink::Rolling(rolling) => rolling.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            EvidenceSink::Plain(file, _) => file.flush(),
            EvidenceSink::Rolling(rolling) => rolling.flush(),
        }
    }
}

/// The log's side of its evidence file, which the writer thread shares.
// A7.2: cold struct, size guard waived; one per run.
struct EvidenceOut {
    file: Arc<Mutex<BufWriter<EvidenceSink>>>,
    /// The path its file operations are named under, for the test stall points.
    scope: PathBuf,
    /// The first file of the log it goes with, when it can go on in a next file with it.
    log: Option<PathBuf>,
    /// The bytes of the writer's buffer and of the compressor, which never change: read once.
    buffer: u64,
    compressor: u64,
}

impl EvidenceOut {
    fn new(sink: EvidenceSink, log: Option<PathBuf>) -> Self {
        let compressor = match &sink {
            EvidenceSink::Rolling(rolling) => rolling.gz.reserved_bytes() as u64,
            EvidenceSink::Plain(..) => 0,
        };
        let scope = match &sink {
            EvidenceSink::Plain(_, path) => path.clone(),
            EvidenceSink::Rolling(rolling) => rolling.dir.clone(),
        };
        let file = BufWriter::new(sink);
        Self {
            scope,
            log,
            buffer: file.capacity() as u64,
            compressor,
            file: Arc::new(Mutex::new(file)),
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
            crate::step_io::stall_point(&self.dir, "evidence-write");
            self.gz.finish(&mut |bytes| file.write_all(bytes))?;
            self.index += 1;
            self.gz = oa_deflate::GzipWriter::new(1);
            crate::step_io::stall_point(&self.dir, "evidence-create");
            self.file = create_new(&evidence_chunk_path(&self.dir, self.index))
                .map_err(std::io::Error::other)?;
        }
        // The evidence of a chunk the log no longer holds goes with it.
        let oldest = self.oldest.load(Ordering::Relaxed);
        while self.first < oldest.min(self.index) {
            crate::step_io::stall_point(&self.dir, "evidence-remove");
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
        let dir = &self.dir;
        self.gz.write(buf, &mut |bytes| {
            crate::step_io::stall_point(dir, "evidence-write");
            file.write_all(bytes)
        })?;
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
        dir: &Path,
        file: &mut File,
        written: &AtomicU64,
        chunk_compressed: &mut u64,
        bytes: &[u8],
    ) -> std::io::Result<()> {
        crate::step_io::stall_point(dir, "input-log-write");
        written.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        *chunk_compressed = chunk_compressed.saturating_add(bytes.len() as u64);
        file.write_all(bytes)
    }

    /// Ends the chunk, starts the next, and deletes the one that has left the window.
    fn roll(&mut self, sync_now: bool) -> std::io::Result<()> {
        let (dir, file, written, compressed) = (
            &self.config.dir,
            &mut self.file,
            &self.written,
            &mut self.chunk_compressed,
        );
        self.gz
            .finish(&mut |bytes| Self::emit(dir, file, written, compressed, bytes))?;
        if sync_now {
            self.file.sync_data()?;
        }
        self.closed.push_back((self.index, self.chunk_compressed));
        self.index += 1;
        self.chunk.store(self.index, Ordering::Relaxed);
        self.syncs = 0;
        (self.chunk_compressed, self.chunk_records, self.chunk_bytes) = (0, 0, 0);
        self.gz = oa_deflate::GzipWriter::new(1);
        crate::step_io::stall_point(&self.config.dir, "input-log-create");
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
            crate::step_io::stall_point(&self.config.dir, "input-log-remove");
            std::fs::remove_file(chunk_path(&self.config.dir, old))?;
            self.oldest.store(old + 1, Ordering::Relaxed);
        }
        Ok(())
    }
}

fn chunk_path(dir: &Path, index: u32) -> PathBuf {
    dir.join(format!("log-{index:06}.gz"))
}

/// Whether `log` has the name of a chunk of a rolling log ([`chunk_path`]), with its `.gz` or
/// unpacked.
pub(crate) fn is_chunk(log: &Path) -> bool {
    let name = log.file_name().map(|name| name.to_string_lossy());
    name.as_deref()
        .and_then(|name| name.strip_prefix("log-"))
        .map(|rest| rest.strip_suffix(".gz").unwrap_or(rest))
        .is_some_and(|index| index.len() >= 6 && index.bytes().all(|b| b.is_ascii_digit()))
}

impl Write for Rolling {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let (dir, file, written, compressed) = (
            &self.config.dir,
            &mut self.file,
            &self.written,
            &mut self.chunk_compressed,
        );
        self.gz.write(buf, &mut |bytes| {
            Self::emit(dir, file, written, compressed, bytes)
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
        let (dir, file, written, compressed) = (
            &self.config.dir,
            &mut self.file,
            &self.written,
            &mut self.chunk_compressed,
        );
        self.gz
            .flush(&mut |bytes| Self::emit(dir, file, written, compressed, bytes))?;
        crate::input_log::require_linked(&self.file)?;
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
        let (dir, file, written, compressed) = (
            &self.config.dir,
            &mut self.file,
            &self.written,
            &mut self.chunk_compressed,
        );
        self.gz
            .flush(&mut |bytes| Self::emit(dir, file, written, compressed, bytes))?;
        let chunk = self.file.try_clone()?;
        self.syncs += 1;
        if self.syncs >= self.config.chunk_syncs
            || self.chunk_records >= CHUNK_MAX_RECORDS
            || self.chunk_bytes >= CHUNK_MAX_BYTES
        {
            self.roll(false)?;
        }
        Ok(Box::new(move || {
            crate::input_log::require_linked(&chunk)?;
            chunk.sync_data()
        }))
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
    /// The stop as the manifest states it (see [`crate::log_stop`]), when there was one.
    pub note: Option<StopNote>,
    /// Why the stop file beside the log is not there, when logging stopped and it could not be
    /// written.
    pub stop_file_missing: Option<String>,
    /// The files whose call at the close had not returned when the close ended (see
    /// [`FileLog::finish_within`]): what they were to hold is not there.
    pub unanswered: Vec<&'static str>,
    /// Why the log could not go on in a new file at the last try, when it could not.
    pub next_file_fault: Option<String>,
}

impl LogSummary {
    /// The line a finished run prints about its log.
    pub fn line(&self) -> String {
        let mut base = format!(
            "input log: {} records, {} fsyncs, {} failures",
            self.records, self.syncs, self.failures
        );
        if !self.unanswered.is_empty() {
            base.push_str(&format!(
                "; CLOSE INCOMPLETE: {} DID NOT ANSWER",
                self.unanswered.join(", ")
            ));
        }
        if let Some(why) = &self.next_file_fault {
            base.push_str(&format!("; NEXT FILE NOT STARTED: {why}"));
        }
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
    evidence: EvidenceOut,
    files: Files,
    /// What a state of the session holds beside its runtime (OA-REG-156).
    beside: crate::runtime::state::session::Beside,
    /// The evidence line for a stop is written once, when the stop is first seen.
    stop_written: bool,
    /// The stop as it was when it was first seen, and the file beside the log that states it.
    note: Option<StopNote>,
    stop_file: StopFile,
    /// The session's time of the last second given to a log that had not stopped before it.
    last_second: Option<i64>,
    /// The records the log held at its last sync, for a log that syncs in the step.
    synced: u64,
    /// Whether the writer was given up before the close of the session began, once it has.
    given_up_before_close: Option<bool>,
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
    /// The lock that says this process has the log. The last field, so it is let go after the log's
    /// own files are closed. A rolling log has none: no standby follows one.
    held: Option<File>,
}

impl FileLog {
    /// What the log holds beside its files, for the memory series: the settled digests, the
    /// evidence writer's buffer and the two compressors of a rolling log. The session log's own
    /// buffers (`SessionLog`) are not itemised.
    pub fn memory_rows(&self, rows: &mut Rows) {
        rows.vec(
            "run",
            "input log settled digests (FileLog.settled)",
            &self.settled,
        );
        let evidence = self.evidence.buffer;
        rows.counted(
            "run",
            "input log evidence writer buffer (BufWriter)",
            Bytes {
                reserved: evidence,
                used: evidence,
            },
        );
        let (log_gz, evidence_gz) = (self.session.sink().compressor, self.evidence.compressor);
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
        crate::log_stop::refuse_stale(&stop_path(path))?;
        let later = has_later_file(path, 0).map_err(|e| format!("{}: {e}", path.display()))?;
        if later || crate::input_log_set::before_path(path).exists() {
            return Err(format!(
                "there are later files of an earlier log at {}: move them away first",
                path.display()
            ));
        }
        let held = crate::log_lock::hold(path)?;
        let log = create_new(path)?;
        crate::host_faults::note_panic_path(crate::host_faults::panic_path(path));
        let evidence = create_new(&evidence_path(path))?;
        let (max_records, max_bytes) = limits();
        let mut log = Self::with_sink(
            LogFile::Plain(PlainFile::new(log, path, adaptation)),
            EvidenceSink::Plain(evidence, evidence_path(path)),
            adaptation,
            (max_records, max_bytes),
            (durable_path(path), stop_path(path)),
        )?;
        log.held = Some(held);
        Ok(log)
    }

    /// As [`FileLog::create`], but the log is written compressed in chunks of
    /// `rolling.chunk_syncs` cutoffs, of which only the newest `rolling.keep` stay on disk (see
    /// [`Rolling`]). Returns the log and the count of compressed bytes written so far.
    pub fn create_rolling(
        adaptation: [u8; 32],
        rolling: RollingConfig,
    ) -> Result<(Self, Arc<AtomicU64>), String> {
        let rolling_dir = rolling.dir.clone();
        crate::log_stop::refuse_stale(&rolling_dir.join(STOP_FILE))?;
        crate::host_faults::note_panic_path(rolling_dir.join("panic.txt"));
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
            LogFile::Rolling(Box::new(sink)),
            evidence,
            adaptation,
            (u64::MAX, u64::MAX),
            (rolling_dir.join(DURABLE_FILE), rolling_dir.join(STOP_FILE)),
        )?;
        Ok((log, written))
    }

    fn with_sink(
        sink: LogFile,
        evidence: EvidenceSink,
        adaptation: [u8; 32],
        (max_records, max_bytes): (u64, u64),
        (durable_path, stop_path): (PathBuf, PathBuf),
    ) -> Result<Self, String> {
        let session = SessionLog::durable(adaptation, Sink::new(sink), max_records, max_bytes)
            .map_err(|error| error.text())?;
        Ok(Self::over(session, evidence, (durable_path, stop_path)))
    }

    /// The log of `session`, whose sink has its header, with its evidence and the files beside.
    fn over(
        mut session: SessionLog<Sink>,
        evidence: EvidenceSink,
        (durable_path, stop_path): (PathBuf, PathBuf),
    ) -> Self {
        // The sync runs behind the step (OA-REG-078). With no thread to run it on, the log keeps
        // the sync beside the step, which waits for it.
        let _ = session.group_commit();
        let (mut made, mut log) = (Arc::default(), None);
        if let LogFile::Plain(plain) = &mut *lock(&session.sink().file) {
            plain.clock = session.call_clock();
            (made, log) = (Arc::clone(&plain.made), Some(plain.log.clone()));
        }
        crate::other_copy::given(Self {
            session,
            evidence: EvidenceOut::new(evidence, log),
            files: Files::new(made),
            beside: Default::default(),
            stop_written: false,
            note: None,
            stop_file: StopFile::new(stop_path),
            last_second: None,
            synced: 0,
            given_up_before_close: None,
            durable_path,
            deferring: false,
            pending: [0; HELD_MAX],
            pending_len: 0,
            last_deferred: false,
            keep_settled: false,
            settled: Vec::new(),
            held: None,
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

    /// Sets how the run is driven: a log is paced until this says otherwise, and a paced log, one
    /// with a person at its picture, holds a step for no more than
    /// [`crate::durable_sync::STEP_WAIT`] and is stopped when the disk is ten seconds behind or its
    /// queue is full. A run that goes as fast as it can with nobody at it (a recording replayed, a
    /// measurement) calls this with [`crate::durable_sync::Pacing::Unpaced`] before its first
    /// input, so that its wait for room is back pressure and not a lost log. Called before the
    /// first input.
    pub fn set_pacing(&mut self, pacing: crate::durable_sync::Pacing) {
        self.session.set_pacing(pacing);
    }

    /// How the run is driven; `None` for a log with no writer behind its step.
    pub fn pacing(&self) -> Option<crate::durable_sync::Pacing> {
        self.session.pacing()
    }

    /// The session is being rebuilt from an old log (see [`SessionLog::begin_rebuild`]).
    pub(crate) fn begin_rebuild(&mut self) {
        self.session.begin_rebuild();
    }

    /// The rebuild has ended (see [`SessionLog::end_rebuild`]).
    pub(crate) fn end_rebuild(&mut self) {
        self.session.end_rebuild();
        self.say_skipped();
        self.note_stop();
    }

    /// The name of this log.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.evidence.log.as_deref()
    }

    /// Where and why logging stopped, if it did.
    pub fn stop(&self) -> Option<&LogStop> {
        self.session.stop()
    }

    /// The stop as it was when it was first seen, if there was one: the count of the inputs not
    /// logged is not in it, as the session goes on and it grows.
    pub fn stop_note(&self) -> Option<&StopNote> {
        self.note.as_ref()
    }

    /// Where the file beside the log that states the stop stands.
    pub fn stop_file(&self) -> crate::log_stop::Progress {
        self.stop_file.progress()
    }

    /// The records the log holds, and how many of them, from the first, are known to be on disk.
    pub fn records_on_disk(&self) -> (u64, u64) {
        let on_disk = self.session.durable_watermark();
        let records = self.session.log().records();
        (records, on_disk.map_or(self.synced, |d| d.1))
    }

    /// The bytes of the log over all its files, up to the end of the last record.
    pub fn position(&self) -> u64 {
        self.session.log().position()
    }

    /// The standby's copy of the log (see [`SessionLog::other_copy`]).
    pub fn other_copy(&mut self) -> Arc<crate::other_copy::OtherCopy> {
        self.session.other_copy()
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

    /// Whether an input is due for the entries that wait for their records: their rows are
    /// written, their effect is ready or their time is up. The caller then applies a step, which
    /// settles them first and publishes the frame that shows what they came to (OA-REG-116).
    pub fn entries_due(&mut self, runtime: &mut RegionalRuntime) -> bool {
        self.session.entries_due(runtime)
    }

    /// The wake the writers ring when a row result is published or a cutoff has become durable
    /// or failed, for a loop that waits on a descriptor of its own as well (see
    /// [`SessionLog::wake`]).
    pub fn wake(&self) -> Arc<crate::loop_wake::LoopWake> {
        self.session.wake()
    }

    /// The nearest instant the entries need a look whatever the writers do; `None` when none waits.
    pub fn entry_deadline(&self, runtime: &RegionalRuntime) -> Option<std::time::Instant> {
        self.session.entry_deadline(runtime)
    }

    /// Waits for an input to be due for the entries, for at most `cap`: the writers' ring or the
    /// nearest deadline of the entries ends the wait, never a sleep. Says whether one is due.
    pub fn wait_for_entries(
        &mut self,
        runtime: &mut RegionalRuntime,
        cap: std::time::Duration,
    ) -> bool {
        self.session.wait_for_entries(runtime, cap)
    }

    /// Applies, in order, every input the entries call for now (their records taken onto the chain,
    /// the entries applied or refused) and writes the evidence of each, as an input of the session.
    /// For a loop that has no input of its own to make when an entry is due. Says whether any entry
    /// was applied or refused.
    pub fn settle_due(&mut self, runtime: &mut RegionalRuntime) -> bool {
        // The lines that wait come first, so the evidence stays in the order of the records.
        self.settle(runtime);
        let began = self.session.begin_input();
        let record = self.session.log().records();
        let resolved = self.session.settle_entries(runtime);
        self.session.end_input(began);
        self.write_notices(runtime, record);
        self.note_stop();
        resolved
    }

    /// Reads a failure of the writer with no input to find it, and states the stop it is.
    pub fn look_at_writer(&mut self) {
        self.session.take_writer_failure();
        self.note_stop();
    }

    /// Tests: a line of the evidence that the writer cannot write.
    #[cfg(test)]
    pub(crate) fn fail_a_write_for_test(&mut self) {
        let job = Box::new(|| Err(std::io::Error::other("disk gone")));
        let _ = self.session.write_behind(job, 0);
    }

    /// Tests: the lag past which the strip says the log is behind, so a run's frames do not depend
    /// on how fast the machine syncs.
    #[cfg(test)]
    pub(crate) fn set_behind_after_for_test(&mut self, lag: u64) {
        self.session.set_behind_after(lag);
    }

    /// Tests: a shorter limit on the writer than [`crate::durable_sync::WRITER_WAIT`].
    #[cfg(test)]
    pub(crate) fn set_writer_limit_for_test(&mut self, limit: std::time::Duration) {
        self.session.set_writer_limit(limit);
    }

    /// Tests: the cutoffs known to be on disk.
    #[cfg(test)]
    pub(crate) fn durable_cutoffs_for_test(&self) -> u64 {
        self.session
            .durable_watermark()
            .map_or(0, |on_disk| on_disk.0)
    }

    /// Tests: a shorter limit than [`crate::runtime::ENTRY_RECORD_LIMIT_NS`] on how long an entry
    /// waits for its record.
    #[cfg(test)]
    pub(crate) fn set_entry_limit_for_test(&mut self, limit: std::time::Duration) {
        self.session.set_entry_limit(limit);
    }

    /// What each entry applied or refused since this was last called came to (see
    /// [`SessionLog::take_resolutions`]).
    pub fn take_resolutions(&mut self) -> Vec<(u64, String)> {
        self.session.take_resolutions()
    }

    /// The receipts of the sign-ins that took effect after waiting since this was last called (see
    /// [`SessionLog::take_done`]).
    pub fn take_done(&mut self) -> Vec<(u64, Box<crate::signin::SignInReceipt>)> {
        self.session.take_done()
    }

    /// Waits for the entries that wait for their records to be applied or refused, and settles
    /// each as it is due (see [`FileLog::settle_due`]); for the end of a run, so none is left
    /// waiting. The wait is [`FileLog::wait_for_entries`] with the idle pass as its bound, and the
    /// whole is bounded by [`ENTRY_DRAIN_LIMIT`]. Says whether none is left.
    pub fn drain_entries(&mut self, runtime: &mut RegionalRuntime) -> bool {
        self.drain_entries_until(runtime, std::time::Instant::now() + ENTRY_DRAIN_LIMIT)
    }

    /// As [`FileLog::drain_entries`], ending at `until` when that is sooner than the limit: the
    /// close of a session gives each of its waits what is left of its one deadline.
    pub fn drain_entries_until(
        &mut self,
        runtime: &mut RegionalRuntime,
        until: std::time::Instant,
    ) -> bool {
        let until = until.min(std::time::Instant::now() + ENTRY_DRAIN_LIMIT);
        while self.entries_waiting(runtime) {
            if std::time::Instant::now() >= until {
                return false;
            }
            if self.wait_for_entries(runtime, ENTRY_DRAIN_LOOK) {
                self.settle_due(runtime);
            }
        }
        true
    }

    /// Whether any entry waits for its record or its effect.
    pub fn entries_waiting(&self, runtime: &RegionalRuntime) -> bool {
        self.session.entries_waiting(runtime)
    }

    /// From now on `settle` keeps the digests it takes for [`FileLog::take_settled`].
    pub fn keep_settled(&mut self) {
        self.keep_settled = true;
    }

    /// The digests settled since the last call, oldest first; `None` where the digest failed.
    pub fn take_settled(&mut self) -> Vec<Option<[u8; 32]>> {
        std::mem::take(&mut self.settled)
    }

    /// One input, under one deadline for every wait it makes on the writer: the lines that wait
    /// for it, its record and its evidence line.
    fn apply_inner(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
        allow_deferral: bool,
    ) -> Applied {
        let began = self.session.begin_input();
        self.learn_next(runtime, input);
        self.learn_state(runtime, input);
        let applied = self.apply_input(runtime, input, allow_deferral);
        self.go_on_if_due(runtime, input);
        self.session.end_input(began);
        applied
    }

    fn apply_input(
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
        if self.session.stop().is_none() {
            self.last_second = crate::input_log::second_of(input).or(self.last_second);
        }
        let (record, syncs) = (self.session.log().records(), self.session.log().syncs());
        let held = regional_held_digests(runtime);
        // The runtime holds only while this is on; it was made ready by `defer_digests`.
        let _ = regional_defer_digests(runtime, deferrable);
        let mut applied = self.session.apply_live(runtime, input);
        let _ = regional_defer_digests(runtime, false);
        // A "log behind" record the cutoff was preceded by comes first, with its own line.
        let record = self.write_notices(runtime, record);
        if self.session.log().syncs() > syncs && self.session.stop().is_none() {
            self.synced = record.saturating_add(1);
        }
        // The record is in the log (its evidence belongs beside it) unless the append failed.
        if self.session.log().records() > record {
            self.beside.carried.note(input, &applied.evidence);
            self.beside.setup.note(input, &applied.evidence);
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

    /// Writes the line of each record the log added by itself, the first of them `record`, and
    /// returns the number of the record after them.
    fn write_notices(&mut self, runtime: &mut RegionalRuntime, mut record: u64) -> u64 {
        for notice in self.session.take_notice_evidence() {
            // Counted like any record; none of them says anything a state keeps.
            self.beside.carried.records += 1;
            self.settle(runtime);
            self.write_evidence(record, &notice);
            record = record.saturating_add(1);
        }
        record
    }

    fn write_evidence(&mut self, record: u64, evidence: &Evidence) {
        let line = evidence.line();
        let file = Arc::clone(&self.evidence.file);
        let written = self.session.written();
        let abandoned = self.session.writer_abandoned();
        let held = line.len() as u64;
        let job = Box::new(move || {
            // A record the writer could not write has no line, as one that did not reach the log
            // has none.
            if written.is_some_and(|written| written.lost(record)) {
                return Ok(());
            }
            match lock_unless_held(&file, abandoned) {
                Some(mut file) => writeln!(file, "{record}\t{line}"),
                None => Err(std::io::Error::other("the evidence file is held")),
            }
        });
        let outcome = self.session.write_behind(job, held);
        if let Err(error) = outcome {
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

    /// Has the stop file written the first time the log is seen stopped, and again a while after
    /// it could not be: on a thread of its own, which is not the writer the stop may have been
    /// given up on, and which nothing here waits for.
    fn state_stop(&mut self, closing: bool) {
        if self.session.stop().is_none() || !self.stop_file.wanted(closing) {
            return;
        }
        if self.note.is_none() {
            self.note = self.stop_now(None);
        }
        if let Some(note) = &self.note {
            self.stop_file.write(note);
        }
    }

    /// The stop as the log knows it now, with the count of the inputs not logged when that is
    /// final.
    fn stop_now(&mut self, unlogged: Option<u64>) -> Option<StopNote> {
        let on_disk_ns = self.session.durable_second();
        let at_ns = self
            .note
            .as_ref()
            .map_or(self.last_second, |note| note.at_ns);
        let stop = self.session.settled_stop()?;
        Some(StopNote {
            records: Some(stop.records),
            unlogged,
            on_disk_ns,
            at_ns,
            reason: stop.reason.clone(),
        })
    }

    /// Has the stop stated the first time the log is seen stopped: in the file beside it
    /// ([`FileLog::state_stop`]) and as a line of the evidence file.
    fn note_stop(&mut self) {
        self.state_stop(false);
        // A writer that was given up takes nothing, and the step does not write to the disk it
        // hung on: the line is written when the log closes.
        if self.stop_written || self.session.writer_given_up() {
            return;
        }
        if let Some(stop) = self.session.stop() {
            self.stop_written = true;
            let line = format!(
                "{STOP_MARK}\t{}\t{}",
                stop.records,
                stop.reason.replace(['\t', '\n'], " ")
            );
            let file = Arc::clone(&self.evidence.file);
            let abandoned = self.session.writer_abandoned();
            // Best effort: when the evidence file is what failed, this fails too. A file held by
            // a call that did not return has no line.
            let held = line.len() as u64;
            let job = Box::new(move || match lock_unless_held(&file, abandoned) {
                Some(mut file) => writeln!(file, "{line}"),
                None => Err(std::io::Error::other("the evidence file is held")),
            });
            let _ = self.session.write_behind(job, held);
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

    /// The close of the session begins: a writer given up from here on is one the close did not wait
    /// longer for, and not one whose log had stopped (see [`FileLog::finish_within`]).
    pub fn note_close(&mut self) {
        let given_up = self.session.writer_abandoned();
        self.given_up_before_close.get_or_insert(given_up);
    }

    /// Flushes both files and fsyncs the evidence. A failure here is a stop like any other: it is
    /// in the summary, and the run it ends is already complete. The close ends within
    /// [`FINISH_LIMIT`] whatever file does not answer.
    pub fn finish(self) -> LogSummary {
        self.finish_within(FINISH_LIMIT)
    }

    /// As [`FileLog::finish`], with the whole of the close bounded by `limit`: the wait for the
    /// writer ends by [`crate::durable_sync::WRITER_WAIT`], and every call the close then makes on
    /// a file runs on a thread of its own, started together and waited for until one deadline,
    /// `limit` after the close began. A call that has not returned by then is left behind, its
    /// file is named in [`LogSummary::unanswered`] and the evidence it was to hold is incomplete.
    /// A writer the close gave up leaves the end of the log not known to be on disk: the log is named
    /// too, and the stop line says how much of it that is. A stop file begun with the time used up has
    /// half a second past the deadline (see [`crate::log_stop`]).
    pub fn finish_within(mut self, limit: std::time::Duration) -> LogSummary {
        let deadline = std::time::Instant::now()
            .checked_add(limit)
            .unwrap_or_else(std::time::Instant::now);
        // Every handed-over sync is finished before the run is called done; a sync that failed
        // closes the log here, where it stands.
        self.note_close();
        let half = limit.checked_div(2).unwrap_or(limit);
        self.close_in_file(deadline.checked_sub(half).unwrap_or(deadline));
        let durable = self.session.drain_writer();
        // A frame still held has no digest to give; its line says so.
        let mut lines = Vec::with_capacity(self.pending_len);
        for i in 0..self.pending_len {
            let record = self.pending.get(i).copied().unwrap_or(0);
            let evidence = Evidence::Refused("the log closed before the digest was taken".into());
            lines.push(format!("{record}\t{}", evidence.line()));
        }
        self.pending_len = 0;
        let abandoned = durable.as_ref().is_some_and(|drained| drained.abandoned);
        let mut unanswered = Vec::new();
        if let Some(drained) = durable
            .as_ref()
            .filter(|_| abandoned && self.given_up_before_close == Some(false))
        {
            unanswered.push(INPUT_LOG_FILE);
            self.session.add_to_stop(&format!(
                "; the records after the first {} are not known to be on disk, the last {} s of the \
                 session among them",
                drained.durable_records, drained.seconds_waiting
            ));
        }
        self.state_stop(true);
        // The durable line is a file of its own: its call starts with the evidence's and neither
        // waits for the other. It marks the log closed, so a stop is stated before it.
        let stated = self.stop_file.settled(deadline);
        // With no writer the records after the last cutoff are put on disk here, and all of the log
        // is; a rolling log's sync can begin a chunk, so one with no writer leaves no line.
        let tail = Arc::clone(&self.session.sink().file);
        let beside = durable.is_none() && matches!(*lock(&tail), LogFile::Plain(..));
        let log = self.session.log();
        let left = beside.then(|| Drained::beside_step(log.syncs(), log.records()));
        let durable_call = durable.as_ref().or(left.as_ref());
        let durable_call = durable_call.filter(|_| crate::standby_seat::marks_closed());
        let durable_call = durable_call.map(|drained| {
            let (path, line) = (self.durable_path.clone(), durable_line(drained));
            Call::start(deadline, "durable", move || {
                stated();
                crate::step_io::stall_point(&path, "durable-write");
                if beside {
                    lock(&tail)
                        .make_durable()
                        .map_err(|error| error.to_string())?;
                }
                create_new(&path).and_then(|mut file| {
                    writeln!(file, "{line}")
                        .and_then(|()| file.sync_all())
                        .map_err(|error| error.to_string())
                })
            })
        });
        let scope = self.evidence.scope.clone();
        let file = Arc::clone(&self.evidence.file);
        let flush = Call::start(deadline, "evidence", move || {
            crate::step_io::stall_point(&scope, "evidence-close");
            let Some(mut evidence) = lock_unless_held(&file, abandoned) else {
                return Flushed::Held;
            };
            for line in &lines {
                if let Err(error) = writeln!(evidence, "{line}") {
                    return Flushed::Failed(format!("evidence write failed: {error}"));
                }
            }
            match evidence
                .flush()
                .and_then(|()| evidence.get_ref().sync_all())
            {
                Ok(()) => Flushed::Done,
                Err(error) => Flushed::Failed(format!("evidence flush failed: {error}")),
            }
        });
        let evidence_open = match flush.wait_until(deadline) {
            Ok(Flushed::Done) => true,
            Ok(Flushed::Failed(reason)) => {
                self.session.stop_logging(reason);
                true
            }
            Ok(Flushed::Held) => {
                self.session
                    .stop_logging("evidence not flushed: a write of it did not return".to_owned());
                unanswered.push(EVIDENCE_FILE);
                false
            }
            Err(end) => {
                self.session.stop_logging(match end {
                    CallEnd::Unanswered => {
                        format!("evidence not flushed: the file did not answer within {limit:?}")
                    }
                    CallEnd::Died => "evidence flush failed: the closing thread ended".to_owned(),
                });
                unanswered.push(EVIDENCE_FILE);
                false
            }
        };
        // The stop line and the count of what was not logged, written when the evidence is there
        // to take them: a file that did not answer has neither.
        if evidence_open && self.session.stop().is_some() {
            let mut tail = Vec::with_capacity(2);
            if let (false, Some(stop)) = (self.stop_written, self.session.stop()) {
                tail.push(format!(
                    "{STOP_MARK}\t{}\t{}",
                    stop.records,
                    stop.reason.replace(['\t', '\n'], " ")
                ));
            }
            self.stop_written = true;
            tail.push(format!("{UNLOGGED_MARK}\t{}", self.session.unlogged()));
            let scope = self.evidence.scope.clone();
            let file = Arc::clone(&self.evidence.file);
            let written = Call::start(deadline, "evidence-tail", move || {
                crate::step_io::stall_point(&scope, "evidence-close");
                if let Some(mut evidence) = lock_unless_held(&file, abandoned) {
                    for line in &tail {
                        let _ = writeln!(evidence, "{line}");
                    }
                    let _ = evidence.flush();
                }
            });
            if written.wait_until(deadline).is_err() {
                unanswered.push(EVIDENCE_FILE);
            }
        }
        if let Some(call) = durable_call {
            // What is on disk when the writer stopped, and how far behind it ran: a file of its
            // own beside the evidence, which stays one line to a record. A line that was not
            // written is not an error of the run.
            if call.wait_until(deadline).is_err() {
                unanswered.push(DURABLE_LINE_FILE);
            }
        }
        // The stop file is waited for last, as everything the summary says stands without it.
        self.state_stop(true);
        let unlogged = self.session.unlogged();
        let note = self.stop_now(Some(unlogged));
        let stop_file_missing = note
            .as_ref()
            .and_then(|_| self.stop_file.wait_until(deadline).err());
        let stop = self.session.stop().cloned();
        let next_file_fault = self.next_file_fault();
        let log = self.session.into_log();
        LogSummary {
            next_file_fault,
            durable,
            records: log.records(),
            syncs: log.syncs(),
            failures: log.failures(),
            tail: log.tail(),
            stop,
            unlogged,
            note,
            stop_file_missing,
            unanswered,
        }
    }
}

/// What the evidence file's close came to.
// A7.2: cold enum, size guard waived; one per close.
enum Flushed {
    Done,
    /// The file is held by a call that never returned: nothing is written to it.
    Held,
    Failed(String),
}

/// The name [`LogSummary::unanswered`] gives the log itself, when the close gave its writer up with
/// records not known to be on disk: the stop line says which.
pub const INPUT_LOG_FILE: &str = "input log";
/// The name [`LogSummary::unanswered`] gives the evidence file.
pub const EVIDENCE_FILE: &str = "evidence file";
/// The name [`LogSummary::unanswered`] gives the file of the durable line.
pub const DURABLE_LINE_FILE: &str = "durable line file";

/// How long [`FileLog::finish`] takes at the most: the wait for the writer is bounded by
/// [`crate::durable_sync::WRITER_WAIT`] (ten seconds) and the calls on the evidence and durable
/// files, which start together, share the same time again, so twice that.
pub const FINISH_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(2 * crate::durable_sync::CHANNEL_CUTOFFS as u64);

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

/// How long [`FileLog::drain_entries`] waits for the entries at the end of a run: an entry is
/// refused five seconds after its admission ([`crate::entry_pump`]) and a call on the chain is
/// given up at five more, so thirty seconds is more than twice the longest an entry can wait, and
/// the same bound the console puts on the recordings it waits for.
pub const ENTRY_DRAIN_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The most one wait of [`FileLog::drain_entries`] lasts when no deadline is nearer: a writer's
/// ring ends it sooner, and this is the bound that is there if a ring is lost.
const ENTRY_DRAIN_LOOK: std::time::Duration = std::time::Duration::from_millis(25);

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
/// The first word of the line a log writes when it finishes, but for a rolling one with no writer: what was on disk
/// when its writer stopped, and how far behind the step it ran. The line is the only one in
/// `<log>.durable` (a plain log) or `durable.txt` (a rolling one), a file beside the evidence, which
/// stays one line to a record.
pub const DURABLE_MARK: &str = "durable";
/// The file of a rolling log's folder that holds the durable line.
pub const DURABLE_FILE: &str = "durable.txt";

/// The start of the manifest line that names the session's input log and holds its hash.
pub const INPUT_LOG_MARK: &str = "input_log\t";
/// The start of the line after it for a log that went on in later files: how many, and the length and
/// hash of the last. The chain holds those between.
pub const LATER_FILES_MARK: &str = "input_log_later_files\t";

/// The durable line's file beside a plain log.
pub fn durable_path(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".durable");
    PathBuf::from(name)
}

/// Every file the run of a log that closed leaves under the log's name, those it went on in too and
/// the states they begin with. The files a list names in other folders are those folders' own.
pub fn log_files(log: &Path) -> Vec<PathBuf> {
    let from = FileSet::of(log).map_or(0, |files| files.own_from());
    let numbers = || (from.max(1)..).take_while(|n| numbered(log, *n).exists());
    let mut files = vec![durable_path(log), crate::log_lock::lock_path(log)];
    files.extend(Some(before_path(log)).filter(|list| list.exists()));
    for file in (from == 0)
        .then(|| log.to_owned())
        .into_iter()
        .chain(numbers().map(|n| numbered(log, n)))
    {
        files.extend([evidence_path(&file), file]);
    }
    // A later file has a state or none, whatever the ones before it have.
    files.extend(numbers().map(|n| state_path(log, n)).filter(|p| p.exists()));
    crate::input_log_state_between::with_inside(files)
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

/// One file of a log or of its evidence, open for reading.
pub(crate) type OneFile = std::io::Take<BufReader<File>>;

/// Opens one file for replay: the sealed-data guard on the open, a regular file, and no larger than
/// the writer may write. The file is read through a buffer, never whole.
pub(crate) fn open_one(path: &Path) -> std::io::Result<OneFile> {
    let (file, len) = oa_sealed::open_regular(path)
        .map_err(|e| std::io::Error::new(e.kind(), format!("guarded input: {e}")))?;
    if len > MAX_LOG_FILE_BYTES {
        return Err(std::io::Error::other("input exceeds byte limit"));
    }
    Ok(BufReader::with_capacity(1 << 16, file).take(MAX_LOG_FILE_BYTES))
}

/// Opens the log at `path` for replay, with the files it goes on in.
pub fn open_log(path: &Path) -> Result<LogFiles, String> {
    LogFiles::open(path).map_err(|e| e.to_string())
}

/// One line per record from a replay of `source`, in the format of the evidence file, and the
/// fault that ended the log, if any. Lines are in the order of the records; a fault leaves the
/// lines of the records before it.
pub fn replay_lines_from<R: LogSource>(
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
    /// Whether the evidence is that of a log that stopped, which may end before the log does.
    stopped: bool,
    /// Records past the end of such evidence.
    not_compared: usize,
}

impl<E: BufRead> EvidenceCompare<E> {
    pub fn new(live: E) -> Self {
        Self {
            live: live.lines(),
            index: 0,
            first_difference: None,
            stopped: false,
            not_compared: 0,
        }
    }

    /// As [`Self::new`], for the evidence of a log that stopped. Its last lines may never have
    /// reached the disk, and the last that did may be cut off: the records from there on are
    /// counted and not compared.
    pub(crate) fn of_a_stopped_log(live: E) -> Self {
        Self {
            stopped: true,
            ..Self::new(live)
        }
    }

    /// Whether the evidence of a log that stopped ends at the line `live`, where the replay has
    /// `replayed`: there is none, it is the mark of the stop, or it is the start of the line and
    /// nothing follows it. The digests of a picture that is not compared (`pictured`) do not count.
    fn ends_at(
        &mut self,
        live: Option<&std::io::Result<String>>,
        replayed: &str,
        pictured: bool,
    ) -> bool {
        let begins = |line: &str| {
            if pictured {
                replayed.starts_with(line)
            } else {
                unpictured(replayed).starts_with(&unpictured(line))
            }
        };
        match live {
            None => true,
            Some(Ok(line)) => {
                is_stop_line(line)
                    || (line.len() < replayed.len() && begins(line) && self.live.next().is_none())
            }
            Some(Err(_)) => false,
        }
    }

    /// The next replayed line, against the next live one.
    pub fn push(&mut self, replayed: &str) {
        self.push_line(replayed, true);
    }

    /// As [`Self::push`] for a replay that could not have a weather file: the two digests that
    /// hold the picture are not compared.
    pub fn push_without_pictures(&mut self, replayed: &str) {
        self.push_line(replayed, false);
    }

    fn push_line(&mut self, replayed: &str, pictured: bool) {
        let index = self.index;
        self.index += 1;
        if self.first_difference.is_some() {
            return;
        }
        if self.not_compared > 0 {
            self.not_compared += 1;
            return;
        }
        let live = self.live.next();
        if self.stopped && self.ends_at(live.as_ref(), replayed, pictured) {
            self.not_compared = 1;
            return;
        }
        self.first_difference = match live {
            Some(Ok(expected)) if expected == replayed => None,
            Some(Ok(expected)) if !pictured && unpictured(&expected) == unpictured(replayed) => {
                None
            }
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
            if !is_stop_line(&line) {
                return Err(format!(
                    "record {}: replay ends before the live evidence",
                    self.index
                ));
            }
        }
        Ok(self.index)
    }
}

/// Opens a live evidence file under the same guard and bound as the log it goes with, with the
/// evidence of the files that log goes on in.
pub fn open_evidence(path: &Path) -> Result<impl BufRead, String> {
    EvidenceFiles::open(path)
        .map(|source| BufReader::with_capacity(1 << 16, source))
        .map_err(|e| e.to_string())
}

/// Replays `source` into `runtime` and compares every record's line with `live` as it goes, in
/// memory bounded by the largest record. Returns the records compared. A log that ends in a
/// fault is an error that names the fault and how many records before it matched.
pub fn replay_check<R: LogSource, E: BufRead>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
    live: E,
) -> Result<usize, String> {
    let mut compare = EvidenceCompare::new(live);
    let fault = replay_compared(runtime, side, source, &mut compare);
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

/// Replays `source` into `runtime` and gives each record's line to `compare`; the fault that ended the
/// log, if any.
fn replay_compared<R: LogSource, E: BufRead>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
    compare: &mut EvidenceCompare<E>,
) -> Option<LogFault> {
    // From a weather file that could not be had until a later one is shown.
    let lost = crate::runtime::regional_weather_lost(runtime);
    replay_stream(runtime, side, source, |record, item| {
        let line = format!("{record}\t{}", item.line());
        if lost.load(std::sync::atomic::Ordering::Relaxed) {
            compare.push_without_pictures(&line);
        } else {
            compare.push(&line);
        }
    })
}

/// Whether `line` of the evidence is one a stopped log ends with.
fn is_stop_line(line: &str) -> bool {
    let mark = line.split('\t').next().unwrap_or("");
    mark == STOP_MARK || mark == UNLOGGED_MARK
}

/// What a replay of a log that stopped came to against its evidence.
// A7.2: cold struct, size guard waived; one per comparison.
pub(crate) struct StoppedCheck {
    /// The records whose line is the evidence's.
    pub matched: usize,
    /// The records after the evidence ends.
    pub not_compared: usize,
    /// The fault that ended the log, if any.
    pub fault: Option<LogFault>,
}

/// As [`replay_check`], for a log that stopped (see [`EvidenceCompare::of_a_stopped_log`]). The
/// fault that ended the log is given back and is the caller's to judge.
pub(crate) fn replay_stopped_check<R: LogSource, E: BufRead>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
    live: E,
) -> Result<StoppedCheck, String> {
    let mut compare = EvidenceCompare::of_a_stopped_log(live);
    let fault = replay_compared(runtime, side, source, &mut compare);
    let not_compared = compare.not_compared;
    let records = compare.finish_after(fault.is_some())?;
    Ok(StoppedCheck {
        matched: records.saturating_sub(not_compared),
        not_compared,
        fault,
    })
}

/// An evidence line without the digests that hold the picture: a frame's bytes and its pixels,
/// and a redrawn control layer. Tracks, alerts, state and the entry chain stay.
pub(crate) fn unpictured(line: &str) -> String {
    let fields: Vec<&str> = line.split('\t').collect();
    let kept: &[usize] = match fields.get(1) {
        Some(&"frame") => &[0, 1, 2, 5, 6, 7],
        Some(&"control") => &[0, 1],
        _ => return line.to_owned(),
    };
    kept.iter()
        .filter_map(|&at| fields.get(at).copied())
        .collect::<Vec<_>>()
        .join("\t")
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

#[path = "input_log_next.rs"]
mod next;
pub(crate) use next::state_path;
use next::{Files, PlainFile};

#[cfg(test)]
#[path = "input_log_file_summary_tests.rs"]
mod summary_tests;

#[cfg(test)]
#[path = "input_log_file_defer_tests.rs"]
mod defer_tests;

#[cfg(test)]
#[path = "input_log_file_rolling_tests.rs"]
mod rolling_tests;

#[cfg(test)]
#[path = "input_log_file_step_io_tests.rs"]
mod step_io_tests;

#[cfg(test)]
#[path = "entry_live_tests.rs"]
mod entry_live_tests;

#[cfg(test)]
#[path = "input_log_file_wait_tests.rs"]
mod wait_tests;

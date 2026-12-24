//! The spare node: a separate process rebuilds a session from the input log a live session is
//! writing, to the log's last whole record, and reports the digests the live session wrote at
//! those records (OA-REG-104). Shell (B1, B3, B7).
//!
//! The log is read with the session's own replay, so the hash chain, the sequence and the
//! adaptation are checked as they are for any replay. The live session's evidence file is read
//! beside it, one line per record, and every record's line is compared with the line the replay
//! gives: frame, pixel, state, alert and entry-chain digests, and the text of every other input.
//! A live log may end in a record the writer has not finished: in live mode that torn last record
//! is cut, as the log's crash recovery cuts it, and the rebuild ends at the record before it. A
//! finished log has no such end, and the same bytes are refused. A difference stops the replay at
//! the first record that differs and names the digest. Wall time is measured by the caller and
//! never hashed (RULESET B6).

use crate::input_log::{replay_stream, Evidence, InputSide, LogFault, StreamReader};
use crate::input_log_file::{create_new, fault_text, STOP_MARK, UNLOGGED_MARK};
use crate::input_log_recover::recover_prefix;
use crate::input_log_set::LogSource;
use crate::runtime::{
    regional_adaptation_sha256, regional_terrain_volumes_sha256, RegionalRuntime,
};
use oa_sha256::{sha256, to_hex};
use std::cell::Cell;
use std::io::{BufRead, Read, Write};
use std::path::Path;

/// Bytes of a log's header: the magic, then the adaptation digest.
const HEADER_BYTES: usize = 40;
const ADAPTATION_AT: usize = 8;
/// What a frame line's tab-separated cells are, after the word `frame`.
const FRAME_CELLS: [&str; 6] = ["sequence", "frame", "pixels", "state", "alerts", "entry"];

/// Whether the log is a finished file or one a live session is still writing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The log has an end: a torn last record is a fault, and so is evidence the log lacks.
    Finished,
    /// The log may end inside a record, and the evidence file may be ahead of or behind the log.
    Live,
}

/// The digests the live session wrote at one frame, as the replay reproduced them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameDigests {
    pub record: u64,
    pub sequence: u64,
    pub frame: [u8; 32],
    pub pixels: [u8; 32],
    pub state: [u8; 32],
    /// The digest of the open conflict alerts (the safety digest).
    pub alerts: [u8; 32],
    pub entry: [u8; 32],
}

/// What a rebuild reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rebuilt {
    pub mode: Mode,
    /// Whole records applied.
    pub records: u64,
    /// Records whose evidence line equalled the live session's. Below `records` only in live mode,
    /// where the log can be ahead of the evidence file.
    pub verified: u64,
    /// Complete evidence lines after the last whole record (live mode: the evidence ran ahead).
    pub evidence_ahead: u64,
    /// Bytes after the last whole record that were cut (a torn record in live mode).
    pub cut_bytes: u64,
    /// The chain digest of the evidence lines compared, each folded into the one before it.
    pub evidence_sha256: [u8; 32],
    /// The digest of the last verified frame.
    pub last_frame: Option<FrameDigests>,
    /// The terrain volume file digest the log's session was given, if it was given one.
    pub terrain_volumes: Option<[u8; 32]>,
    /// Whether the log had stopped before its session did, and what is known of it: the session was
    /// rebuilt to there and has gone on since.
    pub stopped: Option<crate::log_stop::StopNote>,
    /// One line for each weather file the log names that could not be had, which the spare does not
    /// draw; the pictures from each to the next file shown were not compared.
    pub weather_missing: Vec<String>,
}

impl Rebuilt {
    /// The report, one `name<TAB>value` line each.
    pub fn text(&self) -> String {
        let mode = match self.mode {
            Mode::Finished => "finished",
            Mode::Live => "live",
        };
        let mut out = format!(
            "spare-rebuild\tmode {mode}\nrecords\t{}\nrecords_verified\t{}\n\
             evidence_lines_ahead_of_log\t{}\ncut_bytes\t{}\nevidence_sha256\t{}\n",
            self.records,
            self.verified,
            self.evidence_ahead,
            self.cut_bytes,
            to_hex(&self.evidence_sha256),
        );
        match &self.last_frame {
            Some(f) => out.push_str(&format!(
                "last_frame_record\t{}\nframe_sequence\t{}\nframe_sha256\t{}\npixels_sha256\t{}\n\
                 state_sha256\t{}\nsafety_alerts_sha256\t{}\nentry_chain_sha256\t{}\n",
                f.record,
                f.sequence,
                to_hex(&f.frame),
                to_hex(&f.pixels),
                to_hex(&f.state),
                to_hex(&f.alerts),
                to_hex(&f.entry),
            )),
            None => out.push_str("last_frame_record\tnone: no verified record published a frame\n"),
        }
        out.push_str(&format!(
            "terrain_volumes_sha256\t{}",
            self.terrain_volumes.map_or_else(
                || "none: the session was given no terrain file".to_owned(),
                |d| to_hex(&d)
            )
        ));
        if let Some(note) = &self.stopped {
            out.push_str(&format!("\n{}", note.line()));
        }
        for line in &self.weather_missing {
            out.push_str(&format!("\nweather_missing\t{line}"));
        }
        out
    }
}

/// A source that stops reading, with an error, once `stop` is set: a difference found ends the
/// replay at that record instead of replaying the rest of the log.
struct Stoppable<'a, R> {
    inner: R,
    stop: &'a Cell<bool>,
}

impl<R: LogSource> LogSource for Stoppable<'_, R> {
    fn next_head(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        self.inner.next_head()
    }

    fn enter_next(&mut self) -> std::io::Result<()> {
        self.inner.enter_next()
    }
}

impl<R: Read> Read for Stoppable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.get() {
            return Err(std::io::Error::other("stopped at the first difference"));
        }
        self.inner.read(buf)
    }
}

/// The comparison with the live evidence file, record by record.
// A7.2: cold struct, size guard waived; one per rebuild.
struct Compare<E: BufRead> {
    live: E,
    line: String,
    mode: Mode,
    /// The live file has no further complete line.
    exhausted: bool,
    /// Records the replay applied, compared or not.
    applied: u64,
    verified: u64,
    chain: [u8; 32],
    last_frame: Option<FrameDigests>,
    difference: Option<String>,
    /// A weather file could not be had and none after it is shown yet, so the pictures' digests are
    /// not compared.
    unpictured: bool,
}

impl<E: BufRead> Compare<E> {
    fn new(live: E, mode: Mode) -> Self {
        Self {
            live,
            line: String::new(),
            mode,
            exhausted: false,
            applied: 0,
            verified: 0,
            chain: [0; 32],
            last_frame: None,
            difference: None,
            unpictured: false,
        }
    }

    /// The next complete live line into `self.line`, without its newline; `false` at the end. In
    /// live mode a last line with no newline is one the writer has not finished.
    fn next_live(&mut self) -> Result<bool, String> {
        self.line.clear();
        if self.exhausted {
            return Ok(false);
        }
        let read = self
            .live
            .read_line(&mut self.line)
            .map_err(|error| format!("evidence read failed: {error}"))?;
        let whole = self.line.ends_with('\n');
        if read == 0 || (!whole && self.mode == Mode::Live) {
            self.exhausted = true;
            return Ok(false);
        }
        if whole {
            self.line.pop();
        }
        Ok(true)
    }

    /// Record `record`'s replayed evidence against the next live line.
    fn push(&mut self, record: u64, evidence: &Evidence, stop: &Cell<bool>) {
        self.applied = record + 1;
        if self.difference.is_some() {
            return;
        }
        let replayed = format!("{record}\t{}", evidence.line());
        let outcome = match self.next_live() {
            Err(reason) => Err(reason),
            Ok(false) if self.mode == Mode::Live => return,
            Ok(false) => Err(format!("record {record}: live evidence ends before it")),
            Ok(true) => {
                let live = std::mem::take(&mut self.line);
                if live == replayed
                    || self.unpictured
                        && crate::input_log_file::unpictured(&live)
                            == crate::input_log_file::unpictured(&replayed)
                {
                    Ok(())
                } else {
                    Err(difference(record, &live, &replayed))
                }
            }
        };
        match outcome {
            Ok(()) => {
                self.verified += 1;
                let mut bytes = self.chain.to_vec();
                bytes.extend_from_slice(replayed.as_bytes());
                bytes.push(b'\n');
                self.chain = sha256(&bytes);
                if let Evidence::Frame {
                    sequence,
                    frame,
                    pixels,
                    state,
                    alerts,
                    entry,
                } = evidence
                {
                    self.last_frame = Some(FrameDigests {
                        record,
                        sequence: *sequence,
                        frame: *frame,
                        pixels: *pixels,
                        state: *state,
                        alerts: *alerts,
                        entry: *entry,
                    });
                }
            }
            Err(reason) => {
                self.difference = Some(reason);
                stop.set(true);
            }
        }
    }

    /// Live lines left after the last whole record. A finished log may leave only the lines a
    /// stopped log writes (where it stopped, how many inputs went unlogged); in live mode any
    /// complete line is the evidence running ahead of the log.
    fn left_over(&mut self, records: u64) -> Result<u64, String> {
        let mut ahead = 0u64;
        while self.next_live()? {
            let mark = self.line.split('\t').next().unwrap_or("");
            if self.mode == Mode::Finished && mark != STOP_MARK && mark != UNLOGGED_MARK {
                return Err(format!(
                    "record {records}: replay ends before the live evidence"
                ));
            }
            ahead += 1;
        }
        Ok(ahead)
    }
}

/// The first difference of one record's line, naming the digest of a frame line that differs.
fn difference(record: u64, live: &str, replayed: &str) -> String {
    let (mut l, mut r) = (live.split('\t').skip(1), replayed.split('\t').skip(1));
    if l.next() == Some("frame") && r.next() == Some("frame") {
        let (lc, rc): (Vec<&str>, Vec<&str>) = (l.collect(), r.collect());
        if let Some(at) = (0..FRAME_CELLS.len()).find(|&i| lc.get(i) != rc.get(i)) {
            return format!(
                "record {record}: the {} digest of the frame differs\n  live:   {}\n  replay: {}",
                FRAME_CELLS.get(at).copied().unwrap_or("?"),
                lc.get(at).copied().unwrap_or("(missing)"),
                rc.get(at).copied().unwrap_or("(missing)"),
            );
        }
    }
    format!("record {record}: the evidence line differs\n  live:   {live}\n  replay: {replayed}")
}

/// The refusal of a log written for another adaptation names both digests.
pub(crate) fn named(fault: &LogFault, log: &Path, runtime: &RegionalRuntime) -> String {
    let text = fault_text(fault);
    if !fault.reason.contains("different adaptation") {
        return text;
    }
    let mut head = [0u8; HEADER_BYTES];
    let found = oa_sealed::open_regular(log)
        .ok()
        .and_then(|(mut file, _)| file.read_exact(&mut head).ok())
        .and_then(|()| head.get(ADAPTATION_AT..))
        .map(to_hex);
    match found {
        Some(found) => format!(
            "{text} (the log's adaptation is {found}, this session's is {})",
            to_hex(&regional_adaptation_sha256(runtime))
        ),
        None => text,
    }
}

/// The longest a spare following a live log waits for the log's first record to be whole.
const FIRST_RECORD_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// A file read from a place of its own, which leaves the file's cursor where it was.
struct At<'a> {
    file: &'a std::fs::File,
    offset: u64,
}

impl LogSource for At<'_> {}

impl Read for At<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = std::os::unix::fs::FileExt::read_at(self.file, buf, self.offset)?;
        self.offset = self.offset.saturating_add(n as u64);
        Ok(n)
    }
}

/// Whether the first record of the log in `file` is the mode of a training session, judged on the
/// whole, verified record. A live log whose first record is still being written is read again until
/// it is whole, for [`FIRST_RECORD_WAIT`] at most. A finished log without one, and a log with any
/// other fault, is left to the replay to name.
fn first_record_is_training(file: &std::fs::File, mode: Mode) -> Result<bool, String> {
    let start = std::time::Instant::now();
    loop {
        let mut adaptation = [0u8; 32];
        let whole_header =
            std::os::unix::fs::FileExt::read_exact_at(file, &mut adaptation, ADAPTATION_AT as u64)
                .is_ok();
        let first = whole_header.then(|| {
            StreamReader::new(At { file, offset: 0 }, &adaptation)
                .and_then(|mut reader| reader.next_record())
        });
        let waiting = match &first {
            None | Some(Ok(None)) => true,
            Some(Err(fault)) => fault.reason.starts_with("truncated"),
            Some(Ok(Some(_))) => false,
        };
        if !waiting || mode != Mode::Live {
            return Ok(matches!(
                first,
                Some(Ok(Some((_, crate::input_log::LogInput::Training))))
            ));
        }
        if start.elapsed() >= FIRST_RECORD_WAIT {
            return Err(
                "the first record of the log is not whole; nothing was rebuilt; start the spare again"
                    .into(),
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A spare following the log is a link to the node network, which a training run refuses
/// (OA-TRN-007): the log says its mode in its first record, so nothing is judged, and nothing
/// applied, until that record is whole.
pub(crate) fn refuse_training(file: &std::fs::File, log: &Path, mode: Mode) -> Result<(), String> {
    if first_record_is_training(file, mode)? {
        return Err(crate::training::refused_link(
            crate::training::SessionMode::Training,
            &crate::training::Link::Node {
                name: &log.display().to_string(),
            },
        ));
    }
    Ok(())
}

/// Rebuilds `runtime` from the log at `log` to its last whole record, against the evidence file
/// at `evidence`, and returns what it reached. `lines`, when given, is a new file that gets
/// `record<TAB>line` for every record applied, for a comparison of two rebuilds. An error names
/// the first record and digest that differ, or the fault of the log.
pub fn rebuild(
    mut runtime: RegionalRuntime,
    log: &Path,
    evidence: &Path,
    mode: Mode,
    lines: Option<&Path>,
) -> Result<Rebuilt, String> {
    if mode == Mode::Live {
        crate::runtime::package_approval::regional_may_go_on(&runtime)?;
    }
    let (file, _) = oa_sealed::open_regular(log).map_err(|e| format!("guarded input: {e}"))?;
    refuse_training(&file, log, mode)?;
    let live = crate::input_log_file::open_evidence(evidence)?;
    let mut out = lines
        .map(|path| create_new(path).map(std::io::BufWriter::new))
        .transpose()?;
    static REBUILDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = REBUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let audit_dir = std::env::temp_dir().join(format!("oa-spare-{}-{serial}", std::process::id()));
    std::fs::create_dir(&audit_dir).map_err(|e| format!("replay audit directory: {e}"))?;
    let mut side = InputSide::in_dir(&audit_dir);
    let stop = Cell::new(false);
    let source = Stoppable {
        inner: crate::input_log_file::open_log(log)?,
        stop: &stop,
    };
    let mut compare = Compare::new(live, mode);
    let mut written = Ok(());
    let weather = crate::weather::WeatherReplay::new(crate::weather::store_of(log));
    crate::runtime::regional_replay_weather(&mut runtime, Some(weather.clone()));
    let fault = replay_stream(&mut runtime, &mut side, source, |record, item| {
        compare.unpictured = weather.lost.load(std::sync::atomic::Ordering::Relaxed);
        if let (Some(sink), Ok(())) = (out.as_mut(), &written) {
            written = writeln!(sink, "{record}\t{}", item.line());
        }
        compare.push(record, &item, &stop);
    });
    let _ = std::fs::remove_dir_all(&audit_dir);
    if let Some(mut sink) = out {
        written = written.and_then(|()| sink.flush());
    }
    written.map_err(|e| format!("write the record lines: {e}"))?;
    if let Some(reason) = compare.difference.take() {
        return Err(reason);
    }
    let mut cut_bytes = 0u64;
    if let Some(fault) = &fault {
        if mode == Mode::Live && fault.reason.starts_with("truncated") {
            cut_bytes = torn_bytes(log)?;
        } else {
            return Err(named(fault, log, &runtime));
        }
    }
    let records = compare.applied;
    let evidence_ahead = compare.left_over(records)?;
    Ok(Rebuilt {
        mode,
        records,
        verified: compare.verified,
        evidence_ahead,
        cut_bytes,
        evidence_sha256: compare.chain,
        last_frame: compare.last_frame,
        terrain_volumes: regional_terrain_volumes_sha256(&runtime),
        stopped: crate::log_stop::known(log),
        weather_missing: weather.missing_lines(),
    })
}

/// Bytes after the last whole record of the log at `path`, found by reading it again as the
/// log's crash recovery does.
fn torn_bytes(path: &Path) -> Result<u64, String> {
    let files = crate::input_log_file::open_log(path)?;
    let total = files
        .total_bytes()
        .map_err(|error| format!("guarded input: {error}"))?;
    recover_prefix(files, total)
        .map(|recovery| recovery.cut_bytes)
        .map_err(|fault| fault_text(&fault))
}

#[cfg(test)]
#[path = "spare_rebuild_tests.rs"]
pub(crate) mod tests;

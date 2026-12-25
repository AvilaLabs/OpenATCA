//! The facility bundle: one directory that carries a session to another machine (OA-REG-091 to
//! OA-REG-093). Shell (B1, B3, B7).
//!
//! The bundle holds the adaptation snapshot, the input log, the evidence file the live run wrote
//! beside the log, the session settings and the build id, and a `MANIFEST` that lists each of
//! those with its SHA-256 and length, the record count of the log, and the state and pixel
//! digests of the last frame. The `MANIFEST`'s own SHA-256 is printed in the export receipt, so the
//! one number the receiver is given closes what the log's chain cannot: a log cut at a record
//! boundary is still a valid chain, but it is no longer the file the `MANIFEST` names. A log that went
//! on in later files is carried with all of them, each listed with its evidence.
//!
//! The log is read by the input log's own reader and replayed by its own replay. Nothing here
//! decodes a record.

use crate::input_log::{replay_stream, Evidence, InputSide, LogFault, StreamReader};
use crate::input_log_file::{
    create_new, evidence_path, open_evidence, open_log, open_one, EvidenceCompare, OneFile,
    MAX_LOG_FILE_BYTES,
};
use crate::input_log_set::{files_of, numbered, FileSet, LogSource, NEXT_HEADER_BYTES};
use crate::scale_load::LoadVariant;
use crate::scale_run::{centre_for, profile_for, runtime_from_snapshot, synthetic_snapshot};
use oa_sha256::{sha256, to_hex, Sha256};
use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const FILE_ADAPTATION: &str = "adaptation.snapshot";
pub const FILE_LOG: &str = "input.oalog";
pub const FILE_EVIDENCE: &str = "input.oalog.evidence";
pub const FILE_SETTINGS: &str = "settings.txt";
pub const FILE_BUILD: &str = "build-id.txt";
pub const FILE_MANIFEST: &str = "MANIFEST";
/// The files every `MANIFEST` lists, in the order it lists them; the later files of the log follow.
const LISTED: [&str; 5] = [
    FILE_ADAPTATION,
    FILE_LOG,
    FILE_EVIDENCE,
    FILE_SETTINGS,
    FILE_BUILD,
];
/// The name of the file on line `index` of the `MANIFEST`'s list: one of [`LISTED`], then the log's
/// second file, its evidence, the third and so on.
fn listed_name(index: usize) -> String {
    if let Some(name) = LISTED.get(index) {
        return (*name).to_owned();
    }
    let later = index.saturating_sub(LISTED.len());
    let number = u32::try_from(later / 2 + 1).unwrap_or(u32::MAX);
    let mut file = numbered(Path::new(FILE_LOG), number);
    if later % 2 == 1 {
        file = evidence_path(&file);
    }
    file.to_string_lossy().into_owned()
}

/// The names a run directory holds them under: the log and its evidence as the scale load writes
/// them, the others as `write_run_files` writes them.
pub const RUN_LOG: &str = "session.oalog";
pub const RUN_EVIDENCE: &str = "session.oalog.evidence";

/// Where [`LISTED`] has the log and its evidence.
const LOG: usize = 1;
const EVIDENCE: usize = 2;

const MANIFEST_MAGIC: &str = "OAFACILITYBUNDLE1";
const SETTINGS_MAGIC: &str = "OAFACILITYSETTINGS1";
/// Largest adaptation snapshot, the bound the session itself reads a snapshot under.
const MAX_ADAPTATION_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SETTINGS_BYTES: u64 = 4096;
const MAX_BUILD_BYTES: u64 = 512;

/// The most bytes the bundle accepts of each listed file.
fn limit_of(name: &str) -> u64 {
    match name {
        FILE_ADAPTATION => MAX_ADAPTATION_BYTES,
        // The log, its evidence and the later files of both.
        log if log.starts_with(FILE_LOG) => MAX_LOG_FILE_BYTES,
        FILE_SETTINGS => MAX_SETTINGS_BYTES,
        _ => MAX_BUILD_BYTES,
    }
}

/// How the session of a bundle was built. The only kind is the synthetic scale load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub variant: LoadVariant,
    /// Whether the scope was drawn, which is what gives the frames a pixel digest.
    pub render: bool,
}

impl Settings {
    pub fn text(&self) -> String {
        format!(
            "{SETTINGS_MAGIC}\nkind\tscale-load\nvariant\t{}\nrender\t{}\n",
            self.variant.name(),
            self.render
        )
    }

    /// Reads exactly what [`Settings::text`] writes; anything else is refused by line.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = |line: usize, why: &str| format!("{FILE_SETTINGS} line {line}: {why}");
        let mut lines = text.split('\n');
        if lines.next() != Some(SETTINGS_MAGIC) {
            return Err(bad(1, "not a settings file of this format"));
        }
        if lines.next() != Some("kind\tscale-load") {
            return Err(bad(2, "the only settings kind is `kind<TAB>scale-load`"));
        }
        let variant = lines
            .next()
            .and_then(|line| line.strip_prefix("variant\t"))
            .and_then(LoadVariant::parse)
            .ok_or_else(|| bad(3, "expected `variant<TAB>conus` or `variant<TAB>dense`"))?;
        let render = match lines.next() {
            Some("render\ttrue") => true,
            Some("render\tfalse") => false,
            _ => return Err(bad(4, "expected `render<TAB>true` or `render<TAB>false`")),
        };
        if lines.next() != Some("") || lines.next().is_some() {
            return Err(bad(5, "nothing may follow the render line"));
        }
        Ok(Self { variant, render })
    }
}

/// The `MANIFEST`, read.
// A7.2: cold struct, size guard waived; one per bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// SHA-256 and length of each listed file, in the order of [`listed_name`].
    pub files: Vec<([u8; 32], u64)>,
    pub records: u64,
    pub state: [u8; 32],
    pub pixels: [u8; 32],
}

impl Manifest {
    pub fn text(&self) -> String {
        let mut text = format!("{MANIFEST_MAGIC}\n");
        for (index, (digest, len)) in self.files.iter().enumerate() {
            let name = listed_name(index);
            text.push_str(&format!("file\t{}\t{len}\t{name}\n", to_hex(digest)));
        }
        text.push_str(&format!(
            "records\t{}\nstate_sha256\t{}\npixels_sha256\t{}\n",
            self.records,
            to_hex(&self.state),
            to_hex(&self.pixels)
        ));
        text
    }

    /// Reads exactly what [`Manifest::text`] writes; the first line that differs is named.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = |line: usize, why: &str| format!("{FILE_MANIFEST} line {line}: {why}");
        let mut lines = text.split('\n').peekable();
        if lines.next() != Some(MANIFEST_MAGIC) {
            return Err(bad(1, "not a manifest of this format"));
        }
        let mut files = Vec::new();
        // The later files of the log come in twos, the file and its evidence.
        while files.len() < LISTED.len()
            || files.len() % 2 == 0
            || lines.peek().is_some_and(|line| line.starts_with("file\t"))
        {
            let name = listed_name(files.len());
            let number = files.len() + 2;
            let line = lines
                .next()
                .ok_or_else(|| bad(number, "the manifest ends before this file"))?;
            let mut fields = line.split('\t');
            let parsed = (
                fields.next(),
                fields.next().and_then(parse_hex32),
                fields.next().and_then(parse_decimal),
                fields.next(),
                fields.next(),
            );
            match parsed {
                (Some("file"), Some(digest), Some(len), Some(found), None) if found == name => {
                    files.push((digest, len));
                }
                (Some("file"), Some(_), Some(_), Some(found), None) => {
                    return Err(bad(number, &format!("expected file {name}, found {found}")))
                }
                _ => {
                    return Err(bad(
                        number,
                        "expected `file<TAB>sha256<TAB>bytes<TAB>name` for each listed file",
                    ))
                }
            }
        }
        let after = files.len() + 2;
        let records = lines
            .next()
            .and_then(|line| line.strip_prefix("records\t"))
            .and_then(parse_decimal)
            .ok_or_else(|| bad(after, "expected `records<TAB>count`"))?;
        let state = lines
            .next()
            .and_then(|line| line.strip_prefix("state_sha256\t"))
            .and_then(parse_hex32)
            .ok_or_else(|| bad(after + 1, "expected `state_sha256<TAB>hex`"))?;
        let pixels = lines
            .next()
            .and_then(|line| line.strip_prefix("pixels_sha256\t"))
            .and_then(parse_hex32)
            .ok_or_else(|| bad(after + 2, "expected `pixels_sha256<TAB>hex`"))?;
        if lines.next() != Some("") || lines.next().is_some() {
            return Err(bad(after + 3, "nothing may follow the pixel digest"));
        }
        Ok(Self {
            files,
            records,
            state,
            pixels,
        })
    }
}

/// 64 lower-case hex digits as a digest.
pub fn parse_hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        let digit = |b: u8| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        };
        let (hi, lo) = (digit(*pair.first()?)?, digit(*pair.get(1)?)?);
        *slot = hi << 4 | lo;
    }
    Some(out)
}

/// Digits only, no sign, no leading zero except 0 itself: the one spelling of a count.
fn parse_decimal(text: &str) -> Option<u64> {
    let canonical = text.bytes().all(|b| b.is_ascii_digit())
        && !text.is_empty()
        && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse().ok()).flatten()
}

/// What an export or a verify found.
// A7.2: cold struct, size guard waived; one per bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub manifest_sha256: [u8; 32],
    pub records: u64,
    pub state: [u8; 32],
    pub pixels: [u8; 32],
    pub build_id: String,
    /// Whether the caller gave the SHA-256 of the receipt and the `MANIFEST` was checked against it.
    pub pinned: bool,
    /// Whether the caller accepted a build id other than this binary's.
    pub allow_build: bool,
    /// Whether the scope was drawn. A run without it has the zero pixel digest, so a match of
    /// pixels says nothing, and the output says so.
    pub rendered: bool,
}

impl Receipt {
    /// The lines `export` prints, one value to a line so a script can compare them.
    pub fn text(&self) -> String {
        format!(
            "manifest_sha256\t{}\nrecords\t{}\nstate_sha256\t{}\npixels_sha256\t{}\nbuild_id\t{}{}",
            to_hex(&self.manifest_sha256),
            self.records,
            to_hex(&self.state),
            to_hex(&self.pixels),
            self.build_id,
            not_rendered(self.rendered)
        )
    }

    /// The lines `verify` prints: the receipt's and how the bundle was checked.
    pub fn verified_text(&self) -> String {
        format!(
            "{}\n{}",
            self.text(),
            checked_lines(self.pinned, self.allow_build)
        )
    }
}

/// The line that says the pixel digest is the zero of a run with no scope, and nothing when it is not.
fn not_rendered(rendered: bool) -> &'static str {
    if rendered {
        ""
    } else {
        "\npixels\tnot rendered"
    }
}

fn checked_lines(pinned: bool, allow_build: bool) -> String {
    format!(
        "manifest_pinned\t{}\nbuild_policy\t{}",
        if pinned { "yes" } else { "no" },
        if allow_build { "allow-build" } else { "own" }
    )
}

/// Which build ids a verify accepts.
#[derive(Clone, Copy, Debug)]
pub enum BuildPolicy<'a> {
    /// Only this binary's own build id.
    Own(&'a str),
    /// Any well formed one, because the caller named `--allow-build`.
    Any,
}

/// The build id of this binary (`oa-build-info`): the commit it was built from.
pub fn own_build_id() -> &'static str {
    oa_build_info::BUILD
}

/// The suffix `oa-build-info` adds when tracked files differed from the commit at build time.
const MODIFIED: &str = " (tracked files modified)";

/// A build id is one line, `commit <40 lower-case hex digits>` and optionally the suffix above. It
/// names the commit the program was built from and nothing more: it is not a hash of the program,
/// so it does not bind the bundle to an executable.
fn build_id_of(bytes: &[u8]) -> Result<String, String> {
    let bad = || {
        format!(
            "{FILE_BUILD}: not one line `commit <40 hex digits>` with the optional `{MODIFIED}`"
        )
    };
    let text = std::str::from_utf8(bytes).map_err(|_| format!("{FILE_BUILD}: not UTF-8 text"))?;
    let line = text.strip_suffix('\n').ok_or_else(bad)?;
    let hash = line.strip_prefix("commit ").ok_or_else(bad)?;
    let hash = hash.strip_suffix(MODIFIED).unwrap_or(hash);
    let hex = hash.len() == 40 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    hex.then(|| line.to_owned()).ok_or_else(bad)
}

/// Writes the three files of a run directory that the log and evidence of a scale load do not
/// carry: the adaptation snapshot, the settings and the build id of this binary.
pub fn write_run_files(dir: &Path, variant: LoadVariant, render: bool) -> Result<(), String> {
    let snapshot = synthetic_snapshot()?;
    let settings = Settings { variant, render }.text();
    let build = format!("{}\n", own_build_id());
    for (name, bytes) in [
        (FILE_ADAPTATION, snapshot.as_slice()),
        (FILE_SETTINGS, settings.as_bytes()),
        (FILE_BUILD, build.as_bytes()),
    ] {
        write_file(&dir.join(name), bytes)?;
    }
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = create_new(path)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("write {}: {error}", path.display()))
}

/// SHA-256 and length of the file at `path`, read once through the sealed-path guard and no
/// further than `limit` bytes, and written to `copy_to` as it is read. Export only: a bundle that
/// is being read is read through [`Tee`].
fn copy_hashed(
    path: &Path,
    limit: u64,
    copy_to: &mut std::fs::File,
) -> Result<([u8; 32], u64), String> {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let (mut file, len) =
        oa_sealed::open_regular(path).map_err(|error| format!("{name}: {error}"))?;
    if len > limit {
        return Err(format!("{name}: {len} bytes, over its {limit} byte limit"));
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; oa_sha256::READ_CHUNK_LEN];
    let mut total = 0u64;
    loop {
        let have = file
            .read(&mut buffer)
            .map_err(|error| format!("{name}: read failed: {error}"))?;
        let Some(chunk) = buffer.get(..have).filter(|chunk| !chunk.is_empty()) else {
            break;
        };
        total += chunk.len() as u64;
        if total > limit {
            return Err(format!("{name}: grew past its {limit} byte limit"));
        }
        hash.update(chunk)
            .map_err(|error| format!("{name}: {error}"))?;
        copy_to
            .write_all(chunk)
            .map_err(|error| format!("{name}: copy failed: {error}"))?;
    }
    if total != len {
        return Err(format!("{name}: changed size while it was read"));
    }
    Ok((hash.finalize(), total))
}

/// What a [`Tee`] has passed on so far.
struct Seen {
    digest: [u8; 32],
    bytes: u64,
    /// Ends of line passed on, and whether the last byte was one (true of an empty file).
    newlines: u64,
    ends_in_newline: bool,
}

impl Seen {
    /// The lines of the file, counting a last one that has no end of line.
    fn lines(&self) -> u64 {
        self.newlines + u64::from(!self.ends_in_newline)
    }
}

struct TeeState {
    /// The files, in order; `done` is what the ones read to their end held.
    paths: Vec<PathBuf>,
    done: Vec<Seen>,
    /// Whether a read goes on into the next file by itself, as evidence is read. A log's reader
    /// checks the next file first and enters it.
    joined: bool,
    inner: OneFile,
    hash: Sha256,
    bytes: u64,
    newlines: u64,
    last: u8,
}

impl TeeState {
    fn next_path(&self) -> Option<&PathBuf> {
        self.paths.get(self.done.len() + 1)
    }

    fn seen(&self) -> Seen {
        Seen {
            digest: self.hash.clone().finalize(),
            bytes: self.bytes,
            newlines: self.newlines,
            ends_in_newline: self.last == b'\n',
        }
    }

    /// Reads from the file at hand, and hashes and counts what was read.
    fn read_here(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let have = self.inner.read(buf)?;
        if let Some(chunk) = buf.get(..have).filter(|chunk| !chunk.is_empty()) {
            self.hash.update(chunk).map_err(std::io::Error::other)?;
            self.bytes += chunk.len() as u64;
            self.newlines += chunk.iter().filter(|b| **b == b'\n').count() as u64;
            self.last = chunk.last().copied().unwrap_or(b'\n');
        }
        Ok(have)
    }

    /// Reads the file at hand to its end and opens the next; false when it was the last.
    fn step(&mut self) -> std::io::Result<bool> {
        let mut rest = vec![0u8; oa_sha256::READ_CHUNK_LEN];
        while self.read_here(&mut rest)? > 0 {}
        let Some(next) = self.next_path() else {
            return Ok(false);
        };
        let inner = open_one(next)?;
        let seen = self.seen();
        self.done.push(seen);
        self.inner = inner;
        self.hash = Sha256::new();
        (self.bytes, self.newlines, self.last) = (0, 0, b'\n');
        Ok(true)
    }
}

/// A reader of the files of a log, or of its evidence, that hashes and counts what it passes on, so
/// the file a check reads is the file it hashed: one read, no second open by name. Clones share the
/// one state.
#[derive(Clone)]
struct Tee(Rc<RefCell<TeeState>>);

impl Tee {
    fn open(paths: Vec<PathBuf>, joined: bool) -> std::io::Result<Self> {
        let first = paths.first().ok_or(std::io::ErrorKind::NotFound)?;
        let inner = open_one(first)?;
        Ok(Self(Rc::new(RefCell::new(TeeState {
            paths,
            done: Vec::new(),
            joined,
            inner,
            hash: Sha256::new(),
            bytes: 0,
            newlines: 0,
            last: b'\n',
        }))))
    }

    /// Reads what is left of every file, so the digests cover them whatever the consumer stopped at.
    fn drain(&self, name: &str) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        while state
            .step()
            .map_err(|error| format!("{name}: read failed: {error}"))?
        {}
        Ok(())
    }

    /// Refuses the first file that is not the one the `MANIFEST` lists, once all have been read to
    /// their ends, and gives the lines of all.
    fn check(&self, first: usize, manifest: &Manifest) -> Result<u64, String> {
        let state = self.0.borrow();
        let last = state.seen();
        let mut lines = 0;
        for (seen, index) in state.done.iter().chain([&last]).zip(set_indexes(first)) {
            if manifest.files.get(index) != Some(&(seen.digest, seen.bytes)) {
                return Err(altered(&listed_name(index)));
            }
            lines += seen.lines();
        }
        Ok(lines)
    }
}

/// Where the `MANIFEST` lists the files of the log, or those of its evidence, whose first is at `first`.
fn set_indexes(first: usize) -> impl Iterator<Item = usize> {
    std::iter::once(first).chain((LISTED.len() + first - 1..).step_by(2))
}

impl LogSource for Tee {
    fn next_head(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        let state = self.0.borrow();
        let Some(next) = state.next_path() else {
            return Ok(None);
        };
        let mut head = Vec::with_capacity(NEXT_HEADER_BYTES);
        let file = open_one(next)?;
        file.take(NEXT_HEADER_BYTES as u64).read_to_end(&mut head)?;
        Ok(Some(head))
    }

    fn enter_next(&mut self) -> std::io::Result<()> {
        if self.0.borrow_mut().step()? {
            return Ok(());
        }
        Err(std::io::ErrorKind::NotFound.into())
    }
}

impl Read for Tee {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut state = self.0.borrow_mut();
        loop {
            let have = state.read_here(buf)?;
            if have > 0 || buf.is_empty() || !state.joined || !state.step()? {
                return Ok(have);
            }
        }
    }
}

fn altered(name: &str) -> String {
    format!("{name}: sha256 or length differs from the {FILE_MANIFEST} (file altered)")
}

/// The refusal of the log at the record where its reader stopped.
fn refusal(fault: LogFault) -> String {
    format!(
        "{FILE_LOG} refused at record {}: {}",
        fault.record, fault.reason
    )
}

fn count_mismatch(found: u64, listed: u64) -> String {
    format!("{FILE_LOG} holds {found} records, the {FILE_MANIFEST} says {listed}")
}

/// The files of the log ([`LOG`]) or of its evidence ([`EVIDENCE`]) that `manifest` lists, opened under the
/// sealed-path guard and their byte bound, behind a [`Tee`].
fn open_tee(dir: &Path, first: usize, manifest: &Manifest) -> Result<Tee, String> {
    let paths = set_indexes(first)
        .take_while(|index| *index < manifest.files.len())
        .map(|index| dir.join(listed_name(index)))
        .collect();
    Tee::open(paths, first == EVIDENCE).map_err(|error| format!("{}: {error}", listed_name(first)))
}

/// Walks the chain of the log in `source` for the adaptation `adaptation` and returns its records.
/// A cut inside a record, an altered, dropped or reordered one, or another adaptation is refused
/// at its record by the input log's own reader.
fn count_records<R: LogSource>(source: R, adaptation: &[u8; 32]) -> Result<u64, String> {
    let mut reader = StreamReader::new(source, adaptation).map_err(refusal)?;
    let mut records = 0u64;
    while reader.next_record().map_err(refusal)?.is_some() {
        records += 1;
    }
    Ok(records)
}

/// The names of every file under `dir`, as the bundle sees them, with every link refused: the
/// directory itself, each directory on the way to a file, and the file.
fn present_files(dir: &Path) -> Result<Vec<String>, String> {
    oa_sealed::refuse(dir)?;
    let refuse_link = |path: &Path, shown: &str| -> Result<(), String> {
        let kind = std::fs::symlink_metadata(path).map(|m| m.file_type()); // seal-allow: lstat of a path the guard passed, to refuse a link; opens nothing
        match kind {
            Ok(kind) if kind.is_symlink() => Err(format!("{shown}: a symbolic link is refused")),
            _ => Ok(()),
        }
    };
    refuse_link(dir, &dir.display().to_string())?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let walk =
        oa_sealed::walk_unsealed(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut names = Vec::new();
    for file in &walk.files {
        let rel = file.strip_prefix(dir).unwrap_or(file);
        let mut so_far = PathBuf::new();
        for part in rel.components() {
            so_far.push(part);
            refuse_link(&dir.join(&so_far), &so_far.to_string_lossy())?;
        }
        names.push(rel.to_string_lossy().into_owned());
    }
    Ok(names)
}

/// The small files of a bundle and the `MANIFEST`, each read once and checked against it.
// A7.2: cold struct, size guard waived; one per bundle.
struct Opened {
    manifest: Manifest,
    manifest_sha256: [u8; 32],
    settings: Settings,
    build_id: String,
    adaptation: Vec<u8>,
    pinned: bool,
    allow_build: bool,
}

impl Opened {
    fn listed(&self, index: usize) -> ([u8; 32], u64) {
        self.manifest.files.get(index).copied().unwrap_or_default()
    }

    fn receipt(&self, records: u64) -> Receipt {
        Receipt {
            manifest_sha256: self.manifest_sha256,
            records,
            state: self.manifest.state,
            pixels: self.manifest.pixels,
            build_id: self.build_id.clone(),
            pinned: self.pinned,
            allow_build: self.allow_build,
            rendered: self.settings.render,
        }
    }
}

/// Reads the files of `dir` that are held in memory, each once, and refuses the first thing wrong
/// with them, in this order: a link, a missing file, a `MANIFEST` over its bound, the receipt's pin,
/// the `MANIFEST`'s form, a missing later file of the log, an unlisted file, the adaptation, settings and build id each
/// against the `MANIFEST`, the settings' form, the build id's form and the build policy.
fn open_bundle(
    dir: &Path,
    pin: Option<[u8; 32]>,
    policy: BuildPolicy<'_>,
) -> Result<Opened, String> {
    let present = present_files(dir)?;
    for name in LISTED.iter().chain([&FILE_MANIFEST]) {
        if !present.iter().any(|found| found == name) {
            return Err(format!("missing file {name}"));
        }
    }
    let manifest_bytes = crate::cli::read_guarded(
        &dir.join(FILE_MANIFEST),
        crate::bundle_signature::MAX_MANIFEST_BYTES,
    )
    .map_err(|error| format!("{FILE_MANIFEST}: {error}"))?;
    let manifest_sha256 = sha256(&manifest_bytes);
    if let Some(pin) = pin.filter(|pin| *pin != manifest_sha256) {
        return Err(format!(
            "{FILE_MANIFEST} sha256 {} does not match the receipt {}",
            to_hex(&manifest_sha256),
            to_hex(&pin)
        ));
    }
    let manifest = Manifest::parse(
        std::str::from_utf8(&manifest_bytes)
            .map_err(|_| format!("{FILE_MANIFEST}: not UTF-8 text"))?,
    )?;
    let listed: Vec<String> = (0..manifest.files.len()).map(listed_name).collect();
    if let Some(name) = listed.iter().find(|name| !present.contains(name)) {
        return Err(format!("missing file {name}"));
    }
    let mut extra: Vec<&String> = present
        .iter()
        .filter(|found| {
            found.as_str() != FILE_MANIFEST
                && !listed.contains(found)
                && !crate::bundle_signature::SIGNING_FILES.contains(&found.as_str())
        })
        .collect();
    extra.sort();
    if let Some(name) = extra.first() {
        return Err(format!("unlisted file {name}"));
    }
    let mut held = Vec::new();
    for name in [FILE_ADAPTATION, FILE_SETTINGS, FILE_BUILD] {
        let index = LISTED.iter().position(|n| *n == name).unwrap_or(0);
        let bytes = read_small(dir, name)?;
        let listed = manifest.files.get(index).copied().unwrap_or_default();
        if (sha256(&bytes), bytes.len() as u64) != listed {
            return Err(altered(name));
        }
        held.push(bytes);
    }
    // Verify, import and replay all open a bundle here: none takes a training run for a live one.
    refuse_training_log(&dir.join(FILE_LOG), "bundle")?;
    let [adaptation, settings, build] = <[Vec<u8>; 3]>::try_from(held)
        .map_err(|_| "the small files of the bundle were not all read".to_owned())?;
    let settings = Settings::parse(
        std::str::from_utf8(&settings).map_err(|_| format!("{FILE_SETTINGS}: not UTF-8 text"))?,
    )?;
    let build_id = build_id_of(&build)?;
    let allow_build = matches!(policy, BuildPolicy::Any);
    if let BuildPolicy::Own(own) = policy {
        if build_id != own {
            return Err(format!(
                "build id '{build_id}' is not this binary's '{own}' (--allow-build accepts it)"
            ));
        }
    }
    Ok(Opened {
        manifest,
        manifest_sha256,
        settings,
        build_id,
        adaptation,
        pinned: pin.is_some(),
        allow_build,
    })
}

fn read_small(dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    let limit = usize::try_from(limit_of(name)).map_err(|_| "byte limit width".to_owned())?;
    crate::cli::read_guarded(&dir.join(name), limit).map_err(|error| format!("{name}: {error}"))
}

/// Checks a bundle without applying a record. It first does what [`open_bundle`] does, then reads
/// the log once, through a hashing reader, and walks its chain for the adaptation in the bundle;
/// the file is refused as altered if its digest is not the `MANIFEST`'s (the reader runs to the
/// end of the file whatever the chain found), then the chain's own refusal, then the record count.
/// The evidence is read once the same way, and refused if it has a line that is not a record's
/// (such as the mark of a log that stopped), or a count of lines other than the records, or a last
/// frame whose digests are not the `MANIFEST`'s. The first thing wrong is the refusal.
pub fn verify(
    dir: &Path,
    pin: Option<[u8; 32]>,
    policy: BuildPolicy<'_>,
) -> Result<Receipt, String> {
    let opened = open_bundle(dir, pin, policy)?;
    let log = open_tee(dir, LOG, &opened.manifest)?;
    let adaptation = opened.listed(0).0;
    let walked = count_records(log.clone(), &adaptation);
    log.drain(FILE_LOG)?;
    log.check(LOG, &opened.manifest)?;
    let records = walked?;
    if records != opened.manifest.records {
        return Err(count_mismatch(records, opened.manifest.records));
    }
    let evidence = open_tee(dir, EVIDENCE, &opened.manifest)?;
    let scanned = scan_evidence(BufReader::new(evidence.clone()));
    evidence.drain(FILE_EVIDENCE)?;
    let lines = evidence.check(EVIDENCE, &opened.manifest)?;
    let scan = scanned?;
    if scan.lines != records || lines != records {
        return Err(lines_mismatch(lines.max(scan.lines), records));
    }
    for (what, found, listed) in [
        ("state", scan.state, opened.manifest.state),
        ("pixel", scan.pixels, opened.manifest.pixels),
    ] {
        if found != listed {
            return Err(format!(
                "{FILE_EVIDENCE}: the last frame's {what} digest {} is not the {FILE_MANIFEST}'s {}",
                to_hex(&found),
                to_hex(&listed)
            ));
        }
    }
    Ok(opened.receipt(records))
}

/// [`verify`] for an import: the bundle must also carry a `MANIFEST.sig` that `verifier` accepts
/// over this bundle's `MANIFEST`, checked first, so an unsigned bundle is refused before its files
/// are read.
pub fn verify_signed(
    dir: &Path,
    pin: Option<[u8; 32]>,
    policy: BuildPolicy<'_>,
    verifier: &dyn crate::bundle_signature::BundleVerifier,
) -> Result<Receipt, String> {
    crate::bundle_signature::check_signature(dir, verifier)?;
    verify(dir, pin, policy)
}

fn lines_mismatch(lines: u64, records: u64) -> String {
    format!("{FILE_EVIDENCE} holds {lines} lines for {records} records")
}

/// What the evidence of a run says of its last frame.
struct Scan {
    state: [u8; 32],
    pixels: [u8; 32],
    /// The position of the entry chain.
    entry: [u8; 32],
    lines: u64,
}

/// The state and pixel digests of the last published frame in a live evidence file and the lines
/// it holds, and the refusal of one that is not the evidence of a whole run: a line that is not an
/// evidence line, the mark of a log that stopped, or no frame at all.
fn scan_evidence<R: BufRead>(source: R) -> Result<Scan, String> {
    let mut last = None;
    let mut lines = 0u64;
    for line in source.lines() {
        let line = line.map_err(|error| format!("{FILE_EVIDENCE}: {error}"))?;
        if line.starts_with(crate::input_log_file::STOP_MARK)
            || line.starts_with(crate::input_log_file::UNLOGGED_MARK)
        {
            return Err(format!(
                "{FILE_EVIDENCE}: the run's log stopped, so the run is not a whole one"
            ));
        }
        let mut fields = line.split('\t');
        let (Some(_), Some(kind)) = (fields.next(), fields.next()) else {
            return Err(format!(
                "{FILE_EVIDENCE} line {}: not an evidence line",
                lines + 1
            ));
        };
        if kind == "frame" {
            let digests: Vec<&str> = fields.collect();
            let state = digests.get(3).and_then(|text| parse_hex32(text));
            let pixels = digests.get(2).and_then(|text| parse_hex32(text));
            let entry = digests.get(5).and_then(|text| parse_hex32(text));
            last = state
                .zip(pixels)
                .map(|frame| (frame, entry.unwrap_or_default()));
        }
        lines += 1;
    }
    let ((state, pixels), entry) =
        last.ok_or_else(|| format!("{FILE_EVIDENCE}: the run published no frame"))?;
    Ok(Scan {
        state,
        pixels,
        entry,
        lines,
    })
}

/// Builds the bundle `out` (a directory that does not exist yet) from the run directory `run`,
/// which holds the log and evidence a live run wrote and the adaptation snapshot, settings and
/// build id that go with them. The bundle is verified before the receipt is returned; a run that
/// does not make a good bundle leaves no directory behind, and an `out` that already exists is
/// refused and left alone.
pub fn export(run: &Path, out: &Path) -> Result<Receipt, String> {
    oa_sealed::refuse(run)?;
    oa_sealed::refuse(out)?;
    std::fs::create_dir(out).map_err(|error| format!("create {}: {error}", out.display()))?;
    let made = export_into(run, out);
    if made.is_err() {
        // The directory is the one just made here, and holds only what this call copied.
        let _ = std::fs::remove_dir_all(out);
    }
    made
}

/// A bundle goes to a consumer that takes it as a live run: the log of a training run is refused
/// (OA-TRN-006), by the mode its first record states, for `what` is being done with it.
fn refuse_training_log(log: &Path, what: &str) -> Result<(), String> {
    let mut head = Vec::with_capacity(crate::training::LOG_HEAD_BYTES);
    open_log(log)
        .map_err(|error| format!("{FILE_LOG}: {error}"))?
        .take(crate::training::LOG_HEAD_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|error| format!("{FILE_LOG}: read failed: {error}"))?;
    if crate::training::log_head_is_training(&head) {
        return Err(crate::training::refused_link(
            crate::training::SessionMode::Training,
            &crate::training::Link::Output {
                to: crate::training::OutputTo::Live,
                name: what,
            },
        ));
    }
    Ok(())
}

fn export_into(run: &Path, out: &Path) -> Result<Receipt, String> {
    // A log that stopped is a true record of a part of the run, which a bundle does not say.
    let run_log = run.join(RUN_LOG);
    let stopped = |note: crate::log_stop::StopNote| {
        format!(
            "{FILE_LOG}: the run's log stopped, so the run is not a whole one: {}",
            note.text()
        )
    };
    if let Some(note) = crate::log_stop::stated(&run_log) {
        return Err(stopped(note));
    }
    let sources = [
        FILE_ADAPTATION,
        RUN_LOG,
        RUN_EVIDENCE,
        FILE_SETTINGS,
        FILE_BUILD,
    ];
    let mut sources: Vec<PathBuf> = sources.iter().map(|name| run.join(name)).collect();
    // The run's first file may be in the folder of an engine before it.
    let first = FileSet::of(&run_log).map_err(|error| format!("{FILE_LOG}: {error}"))?;
    let first = first.file(0);
    if let [_, log, evidence, ..] = sources.as_mut_slice() {
        (*log, *evidence) = (first.clone(), evidence_path(&first));
    }
    for later in files_of(&run_log).skip(1) {
        let (file, ..) = later.map_err(|error| format!("{FILE_LOG}: {error}"))?;
        let evidence = evidence_path(&file);
        sources.extend([file, evidence]);
    }
    let mut files = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let name = listed_name(index);
        let mut copy = create_new(&out.join(&name))?;
        files.push(copy_hashed(source, limit_of(&name), &mut copy)?);
        copy.sync_all()
            .map_err(|error| format!("{name}: sync failed: {error}"))?;
    }
    refuse_training_log(&out.join(FILE_LOG), "bundle export")?;
    let adaptation = files.first().map_or([0; 32], |(digest, _)| *digest);
    let records = count_records(open_log(&out.join(FILE_LOG))?, &adaptation)?;
    let scan = scan_evidence(open_evidence(&out.join(FILE_EVIDENCE))?)?;
    if scan.lines != records {
        return Err(lines_mismatch(scan.lines, records));
    }
    // A run that was killed may have a log that stopped before it, with only the entry chain to say so.
    if !crate::cli::closed_normally(&run_log) {
        let told = crate::stopped_replay::told_by_the_files(&run_log, &adaptation, scan.entry);
        if let Some(note) = told {
            return Err(stopped(note));
        }
    }
    let manifest = Manifest {
        files,
        records,
        state: scan.state,
        pixels: scan.pixels,
    };
    write_file(&out.join(FILE_MANIFEST), manifest.text().as_bytes())?;
    // What a signer signs: the request that binds the `MANIFEST`. The signature comes back as
    // `MANIFEST.sig`, which this tool does not make.
    write_file(
        &out.join(crate::bundle_signature::FILE_REQUEST),
        &crate::bundle_signature::signing_request(manifest.text().as_bytes()),
    )?;
    verify(out, None, BuildPolicy::Any)
}

/// What a replay found: the digests of its last frame, which equal the `MANIFEST`'s, and how the
/// bundle was checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replayed {
    pub records: u64,
    pub state: [u8; 32],
    pub pixels: [u8; 32],
    pub build_id: String,
    pub pinned: bool,
    pub allow_build: bool,
    pub rendered: bool,
    /// The commands whose record is on the chain and that did not take effect, and how many older
    /// ones the list let go (see [`crate::entry_outcome`]).
    pub unapplied: (Vec<crate::entry_outcome::Unapplied>, u64),
}

impl Replayed {
    pub fn text(&self) -> String {
        let mut text = format!(
            "replay matches the bundle: {} records\nstate_sha256\t{}\npixels_sha256\t{}\nbuild_id\t{}{}\n{}",
            self.records,
            to_hex(&self.state),
            to_hex(&self.pixels),
            self.build_id,
            not_rendered(self.rendered),
            checked_lines(self.pinned, self.allow_build)
        );
        // A list, not an error: a command recorded and not applied is what the session did.
        for entry in &self.unapplied.0 {
            text.push_str(&format!("{}\n", entry.line()));
        }
        if self.unapplied.1 > 0 {
            text.push_str(&format!(
                "{}_omitted\t{}\n",
                crate::entry_outcome::LINE_MARK,
                self.unapplied.1
            ));
        }
        text
    }
}

/// Rebuilds the session cold from the bundle's adaptation snapshot and its log alone, with the
/// session's own replay, and compares what comes out with what the bundle carries. It does what
/// [`open_bundle`] does, then reads the log and the evidence once each, through hashing readers,
/// while the replay streams them. At the end, in this order, the refusals are: a log or evidence
/// file that is not the one the `MANIFEST` lists, the first record whose evidence line differs
/// (before any fault of the chain, which comes after it), the chain's fault, a count of records
/// other than the `MANIFEST`'s, a count of evidence lines other than the records (a line that is
/// not a record's, such as the mark of a log that stopped, is one more), and the digests of the
/// last frame against the `MANIFEST`'s.
pub fn replay(
    dir: &Path,
    pin: Option<[u8; 32]>,
    policy: BuildPolicy<'_>,
) -> Result<Replayed, String> {
    let opened = open_bundle(dir, pin, policy)?;
    let mut runtime = runtime_from_snapshot(
        &opened.adaptation,
        centre_for(opened.settings.variant),
        profile_for(opened.settings.render),
    )?;
    let log = open_tee(dir, LOG, &opened.manifest)?;
    let evidence = open_tee(dir, EVIDENCE, &opened.manifest)?;
    let mut compare = EvidenceCompare::new(BufReader::new(evidence.clone()));
    let mut last = None;
    let fault = replay_stream(
        &mut runtime,
        &mut InputSide::none(),
        log.clone(),
        |record, line| {
            compare.push(&format!("{record}\t{}", line.line()));
            if let Evidence::Frame { state, pixels, .. } = line {
                last = Some((record, state, pixels));
            }
        },
    );
    log.drain(FILE_LOG)?;
    evidence.drain(FILE_EVIDENCE)?;
    log.check(LOG, &opened.manifest)?;
    let lines = evidence.check(EVIDENCE, &opened.manifest)?;
    let compared = compare.finish();
    // A fault ends the replay early, which leaves live lines unmatched; that is its consequence and not
    // a difference, so the fault is reported in its place.
    let records = match (fault, compared) {
        (Some(fault), Err(why)) if why.ends_with("replay ends before the live evidence") => {
            return Err(refusal(fault))
        }
        (_, Err(why)) => return Err(why),
        (Some(fault), Ok(_)) => return Err(refusal(fault)),
        (None, Ok(count)) => count as u64,
    };
    if records != opened.manifest.records {
        return Err(count_mismatch(records, opened.manifest.records));
    }
    if lines != records {
        return Err(lines_mismatch(lines, records));
    }
    let (record, state, pixels) = last.ok_or_else(|| "the replay published no frame".to_owned())?;
    for (what, replayed, listed) in [
        ("state", state, opened.manifest.state),
        ("pixel", pixels, opened.manifest.pixels),
    ] {
        if replayed != listed {
            return Err(format!(
                "final {what} digest {} differs from the {FILE_MANIFEST}'s {} (last frame, record {record})",
                to_hex(&replayed),
                to_hex(&listed)
            ));
        }
    }
    Ok(Replayed {
        records,
        state,
        pixels,
        build_id: opened.build_id,
        pinned: opened.pinned,
        allow_build: opened.allow_build,
        rendered: opened.settings.render,
        unapplied: crate::runtime::regional_unapplied(&runtime),
    })
}
#[cfg(test)]
#[path = "bundle_tests.rs"]
mod tests;

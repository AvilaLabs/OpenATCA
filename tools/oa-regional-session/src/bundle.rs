//! The facility bundle: one directory that carries a session to another machine (OA-REG-091 to
//! OA-REG-093). Shell (B1, B3, B7).
//!
//! The bundle holds the adaptation snapshot, the input log, the evidence file the live run wrote
//! beside the log, the session settings and the build id, and a `MANIFEST` that lists each of
//! those with its SHA-256 and length, the record count of the log, and the state and pixel
//! digests of the last frame. The `MANIFEST`'s own SHA-256 is printed in the export receipt, so the
//! one number the receiver is given closes what the log's chain cannot: a log cut at a record
//! boundary is still a valid chain, but it is no longer the file the `MANIFEST` names.
//!
//! The log is read by the input log's own reader and replayed by its own replay. Nothing here
//! decodes a record.

use crate::input_log::{replay_stream, Evidence, InputSide, LogFault, StreamReader};
use crate::input_log_file::{
    create_new, open_evidence, open_log, EvidenceCompare, MAX_LOG_FILE_BYTES,
};
use crate::scale_load::LoadVariant;
use crate::scale_run::{centre_for, profile_for, runtime_from_snapshot, synthetic_snapshot};
use oa_sha256::{sha256, to_hex, Sha256};
use std::io::{BufRead, Read, Write};
use std::path::Path;

pub const FILE_ADAPTATION: &str = "adaptation.snapshot";
pub const FILE_LOG: &str = "input.oalog";
pub const FILE_EVIDENCE: &str = "input.oalog.evidence";
pub const FILE_SETTINGS: &str = "settings.txt";
pub const FILE_BUILD: &str = "build-id.txt";
pub const FILE_MANIFEST: &str = "MANIFEST";
/// The files the `MANIFEST` lists, in the order it lists them.
const LISTED: [&str; 5] = [
    FILE_ADAPTATION,
    FILE_LOG,
    FILE_EVIDENCE,
    FILE_SETTINGS,
    FILE_BUILD,
];
/// The names a run directory holds them under: the log and its evidence as the scale load writes
/// them, the others as `write_run_files` writes them.
pub const RUN_LOG: &str = "session.oalog";
pub const RUN_EVIDENCE: &str = "session.oalog.evidence";

const MANIFEST_MAGIC: &str = "OAFACILITYBUNDLE1";
const SETTINGS_MAGIC: &str = "OAFACILITYSETTINGS1";
/// Largest adaptation snapshot, the bound the session itself reads a snapshot under.
const MAX_ADAPTATION_BYTES: u64 = 64 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 4096;
const MAX_SETTINGS_BYTES: u64 = 4096;
const MAX_BUILD_BYTES: u64 = 512;

/// The most bytes the bundle accepts of each listed file.
fn limit_of(name: &str) -> u64 {
    match name {
        FILE_ADAPTATION => MAX_ADAPTATION_BYTES,
        FILE_LOG | FILE_EVIDENCE => MAX_LOG_FILE_BYTES,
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
    /// SHA-256 and length of each listed file, in [`LISTED`] order.
    pub files: [([u8; 32], u64); 5],
    pub records: u64,
    pub state: [u8; 32],
    pub pixels: [u8; 32],
}

impl Manifest {
    pub fn text(&self) -> String {
        let mut text = format!("{MANIFEST_MAGIC}\n");
        for (name, (digest, len)) in LISTED.iter().zip(&self.files) {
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
        let mut lines = text.split('\n');
        if lines.next() != Some(MANIFEST_MAGIC) {
            return Err(bad(1, "not a manifest of this format"));
        }
        let mut files = [([0u8; 32], 0u64); 5];
        for (index, (name, slot)) in LISTED.iter().zip(files.iter_mut()).enumerate() {
            let number = index + 2;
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
                (Some("file"), Some(digest), Some(len), Some(found), None) if found == *name => {
                    *slot = (digest, len);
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
        let records = lines
            .next()
            .and_then(|line| line.strip_prefix("records\t"))
            .and_then(parse_decimal)
            .ok_or_else(|| bad(7, "expected `records<TAB>count`"))?;
        let state = lines
            .next()
            .and_then(|line| line.strip_prefix("state_sha256\t"))
            .and_then(parse_hex32)
            .ok_or_else(|| bad(8, "expected `state_sha256<TAB>hex`"))?;
        let pixels = lines
            .next()
            .and_then(|line| line.strip_prefix("pixels_sha256\t"))
            .and_then(parse_hex32)
            .ok_or_else(|| bad(9, "expected `pixels_sha256<TAB>hex`"))?;
        if lines.next() != Some("") || lines.next().is_some() {
            return Err(bad(10, "nothing may follow the pixel digest"));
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
}

impl Receipt {
    /// The lines `export` and `verify` print, one value to a line so a script can compare them.
    pub fn text(&self) -> String {
        format!(
            "manifest_sha256\t{}\nrecords\t{}\nstate_sha256\t{}\npixels_sha256\t{}\nbuild_id\t{}",
            to_hex(&self.manifest_sha256),
            self.records,
            to_hex(&self.state),
            to_hex(&self.pixels),
            self.build_id
        )
    }
}

/// Which build ids a verify accepts.
#[derive(Clone, Copy, Debug)]
pub enum BuildPolicy<'a> {
    /// Only this binary's own build id.
    Own(&'a str),
    /// Any, because the caller named `--allow-build`.
    Any,
}

/// The build id of this binary (`oa-build-info`): the commit it was built from.
pub fn own_build_id() -> &'static str {
    oa_build_info::BUILD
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
/// further than `limit` bytes. With `copy_to`, the bytes are also written there.
fn hash_file(
    path: &Path,
    limit: u64,
    mut copy_to: Option<&mut std::fs::File>,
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
        if let Some(out) = copy_to.as_deref_mut() {
            out.write_all(chunk)
                .map_err(|error| format!("{name}: copy failed: {error}"))?;
        }
    }
    if total != len {
        return Err(format!("{name}: changed size while it was read"));
    }
    Ok((hash.finalize(), total))
}

fn read_small(dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    let limit = usize::try_from(limit_of(name)).map_err(|_| "byte limit width".to_owned())?;
    crate::cli::read_guarded(&dir.join(name), limit).map_err(|error| format!("{name}: {error}"))
}

fn small_text(dir: &Path, name: &str) -> Result<String, String> {
    String::from_utf8(read_small(dir, name)?).map_err(|_| format!("{name}: not UTF-8 text"))
}

/// The refusal of the log at the record where its reader stopped.
fn refusal(fault: LogFault) -> String {
    format!(
        "{FILE_LOG} refused at record {}: {}",
        fault.record, fault.reason
    )
}

/// Walks the chain of the log at `path` for the adaptation `adaptation` and returns its records.
/// A cut inside a record, an altered, dropped or reordered one, or another adaptation is refused
/// at its record by the input log's own reader.
fn count_records(path: &Path, adaptation: &[u8; 32]) -> Result<u64, String> {
    let source = open_log(path)?;
    let refused = refusal;
    let mut reader = StreamReader::new(source, adaptation).map_err(refused)?;
    let mut records = 0u64;
    while reader.next_record().map_err(refused)?.is_some() {
        records += 1;
    }
    Ok(records)
}

/// The names of every file under `dir`, as the bundle sees them.
fn present_files(dir: &Path) -> Result<Vec<String>, String> {
    oa_sealed::refuse(dir)?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let walk =
        oa_sealed::walk_unsealed(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    Ok(walk
        .files
        .iter()
        .map(|file| {
            file.strip_prefix(dir)
                .unwrap_or(file)
                .to_string_lossy()
                .into_owned()
        })
        .collect())
}

/// Checks a bundle without applying a record: the files present are exactly the six, the
/// `MANIFEST` is well formed and (given `pin`, the SHA-256 in the export receipt) is the one that
/// was exported, every listed file is the one listed, the log's chain verifies for the
/// adaptation in the bundle and holds the records the `MANIFEST` counts, and the build id is
/// accepted by `policy`. The first thing wrong is the refusal.
pub fn verify(
    dir: &Path,
    pin: Option<[u8; 32]>,
    policy: BuildPolicy<'_>,
) -> Result<Receipt, String> {
    let present = present_files(dir)?;
    for name in LISTED.iter().chain([&FILE_MANIFEST]) {
        if !present.iter().any(|found| found == name) {
            return Err(format!("missing file {name}"));
        }
    }
    let mut extra: Vec<&String> = present
        .iter()
        .filter(|found| found.as_str() != FILE_MANIFEST && !LISTED.contains(&found.as_str()))
        .collect();
    extra.sort();
    if let Some(name) = extra.first() {
        return Err(format!("unlisted file {name}"));
    }
    let manifest_bytes = crate::cli::read_guarded(
        &dir.join(FILE_MANIFEST),
        usize::try_from(MAX_MANIFEST_BYTES).map_err(|_| "byte limit width".to_owned())?,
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
    for (name, listed) in LISTED.iter().zip(&manifest.files) {
        let found = hash_file(&dir.join(name), limit_of(name), None)?;
        if found != *listed {
            return Err(format!(
                "{name}: sha256 or length differs from the {FILE_MANIFEST} (file altered)"
            ));
        }
    }
    Settings::parse(&small_text(dir, FILE_SETTINGS)?)?;
    let build_id = small_text(dir, FILE_BUILD)?
        .trim_end_matches('\n')
        .to_owned();
    if let BuildPolicy::Own(own) = policy {
        if build_id != own {
            return Err(format!(
                "build id '{build_id}' is not this binary's '{own}' (--allow-build accepts it)"
            ));
        }
    }
    let adaptation = manifest
        .files
        .first()
        .map_or([0; 32], |(digest, _)| *digest);
    let records = count_records(&dir.join(FILE_LOG), &adaptation)?;
    if records != manifest.records {
        return Err(format!(
            "{FILE_LOG} holds {records} records, the {FILE_MANIFEST} says {}",
            manifest.records
        ));
    }
    Ok(Receipt {
        manifest_sha256,
        records,
        state: manifest.state,
        pixels: manifest.pixels,
        build_id,
    })
}

/// The state and pixel digests of the last published frame in a live evidence file, the lines it
/// holds, and the refusal of one that is not the evidence of a whole run.
fn last_frame_digests(path: &Path) -> Result<([u8; 32], [u8; 32], u64), String> {
    let source = open_evidence(path)?;
    let mut last = None;
    let mut lines = 0u64;
    for line in source.lines() {
        let line = line.map_err(|error| format!("{RUN_EVIDENCE}: {error}"))?;
        let mut fields = line.split('\t');
        let (Some(_), Some(kind)) = (fields.next(), fields.next()) else {
            return Err(format!(
                "{RUN_EVIDENCE} line {}: not an evidence line",
                lines + 1
            ));
        };
        if kind == "frame" {
            let digests: Vec<&str> = fields.collect();
            let state = digests.get(3).and_then(|text| parse_hex32(text));
            let pixels = digests.get(2).and_then(|text| parse_hex32(text));
            last = state.zip(pixels);
        } else if line.starts_with(crate::input_log_file::STOP_MARK)
            || line.starts_with(crate::input_log_file::UNLOGGED_MARK)
        {
            return Err(format!(
                "{RUN_EVIDENCE}: the run's log stopped, so the run is not a whole one"
            ));
        }
        lines += 1;
    }
    let (state, pixels) =
        last.ok_or_else(|| format!("{RUN_EVIDENCE}: the run published no frame"))?;
    Ok((state, pixels, lines))
}

/// Builds the bundle `out` (a directory that does not exist yet) from the run directory `run`,
/// which holds the log and evidence a live run wrote and the adaptation snapshot, settings and
/// build id that go with them. The bundle is verified before the receipt is returned; a run that
/// does not make a good bundle leaves no directory behind.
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

fn export_into(run: &Path, out: &Path) -> Result<Receipt, String> {
    let sources = [
        FILE_ADAPTATION,
        RUN_LOG,
        RUN_EVIDENCE,
        FILE_SETTINGS,
        FILE_BUILD,
    ];
    let mut files = [([0u8; 32], 0u64); 5];
    for ((source, name), slot) in sources.iter().zip(LISTED).zip(files.iter_mut()) {
        let mut copy = create_new(&out.join(name))?;
        *slot = hash_file(&run.join(source), limit_of(name), Some(&mut copy))?;
        copy.sync_all()
            .map_err(|error| format!("{name}: sync failed: {error}"))?;
    }
    Settings::parse(&small_text(out, FILE_SETTINGS)?)?;
    let adaptation = files.first().map_or([0; 32], |(digest, _)| *digest);
    let records = count_records(&out.join(FILE_LOG), &adaptation)?;
    let (state, pixels, lines) = last_frame_digests(&out.join(FILE_EVIDENCE))?;
    if lines != records {
        return Err(format!(
            "{RUN_EVIDENCE} holds {lines} lines for {records} log records"
        ));
    }
    let manifest = Manifest {
        files,
        records,
        state,
        pixels,
    };
    write_file(&out.join(FILE_MANIFEST), manifest.text().as_bytes())?;
    verify(out, None, BuildPolicy::Any)
}

/// What a replay found: the digests of its last frame, which equal the `MANIFEST`'s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replayed {
    pub records: u64,
    pub state: [u8; 32],
    pub pixels: [u8; 32],
}

impl Replayed {
    pub fn text(&self) -> String {
        format!(
            "replay matches the bundle: {} records\nstate_sha256\t{}\npixels_sha256\t{}",
            self.records,
            to_hex(&self.state),
            to_hex(&self.pixels)
        )
    }
}

/// Verifies the bundle, then rebuilds the session cold from its adaptation snapshot and its log
/// alone, with the session's own replay, and compares what comes out with what the bundle
/// carries: every record's evidence line with the live run's, and the digests of the last frame
/// with the `MANIFEST`'s. The refusal names the first record that differs.
pub fn replay(
    dir: &Path,
    pin: Option<[u8; 32]>,
    policy: BuildPolicy<'_>,
) -> Result<Replayed, String> {
    let receipt = verify(dir, pin, policy)?;
    let settings = Settings::parse(&small_text(dir, FILE_SETTINGS)?)?;
    let snapshot = read_small(dir, FILE_ADAPTATION)?;
    let mut runtime = runtime_from_snapshot(
        &snapshot,
        centre_for(settings.variant),
        profile_for(settings.render),
    )?;
    let mut compare = EvidenceCompare::new(open_evidence(&dir.join(FILE_EVIDENCE))?);
    let mut last = None;
    let fault = replay_stream(
        &mut runtime,
        &mut InputSide::none(),
        open_log(&dir.join(FILE_LOG))?,
        |record, evidence| {
            compare.push(&format!("{record}\t{}", evidence.line()));
            if let Evidence::Frame { state, pixels, .. } = evidence {
                last = Some((record, state, pixels));
            }
        },
    );
    if let Some(fault) = fault {
        return Err(refusal(fault));
    }
    let records = compare.finish()?;
    let (record, state, pixels) = last.ok_or_else(|| "the replay published no frame".to_owned())?;
    for (what, replayed, listed) in [
        ("state", state, receipt.state),
        ("pixel", pixels, receipt.pixels),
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
        records: records as u64,
        state,
        pixels,
    })
}

#[cfg(test)]
#[path = "bundle_tests.rs"]
mod tests;

//! The states written between the files of a log (OA-REG-156): the session just before a record
//! inside file 7 is `<that file>.at<sequence>.state`. They are working copies, of which only the
//! newest two are kept, and no list of a log's files names them. A session that begins from one
//! copies the records of the file before it, and their evidence, into its own log. Shell (B1, B3).

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use crate::input_log::{header, StreamReader, HEADER_BYTES};
use crate::input_log_file::{evidence_path, open_evidence};
use crate::input_log_set::{NextHeader, NEXT_HEADER_BYTES};

/// The end of the name of a state.
const STATE: &str = ".state";
/// What is between the name of a file and the sequence of a state inside it.
const AT: &str = ".at";

/// Where the state before record `sequence` of the log file at `file` is written.
pub(crate) fn between_path(file: &Path, sequence: u64) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(format!("{AT}{sequence:012}{STATE}"));
    PathBuf::from(name)
}

/// The states there are inside the log file at `file`, the newest first, with the sequences their
/// names give. A folder that cannot be listed has none.
pub(crate) fn between(file: &Path) -> Vec<(u64, PathBuf)> {
    let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
        return Vec::new();
    };
    let start = format!("{name}{AT}");
    let folder = file.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or_else(|| Path::new("."));
    // seal-allow: lists the names in a log's own folder, which its files are read from
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let held = entry.file_name();
            let digits = held.to_str()?.strip_prefix(&start)?.strip_suffix(STATE)?;
            Some((digits.parse().ok()?, entry.path()))
        })
        .collect();
    found.sort_unstable_by_key(|(sequence, _)| std::cmp::Reverse(*sequence));
    found
}

/// `files` and the states there are inside the log files among them.
pub(crate) fn with_inside(mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    let inside = files.iter().flat_map(|file| between(file));
    let inside: Vec<_> = inside.map(|(_, path)| path).collect();
    files.extend(inside);
    files
}

/// The header of the first file of a log for `adaptation`, as that of the files after it: what it
/// says it follows is its own header.
pub(crate) fn first_header(adaptation: &[u8; 32]) -> NextHeader {
    NextHeader {
        file: 0,
        training: false,
        sequence: 0,
        previous: oa_sha256::sha256(&header(adaptation)),
    }
}

/// What a log that begins at a state inside a file takes from that file.
pub(crate) struct Prefix {
    /// The records of the file before the state, as its bytes are.
    pub(crate) records: Vec<u8>,
    /// Their lines of evidence.
    pub(crate) evidence: Vec<u8>,
    /// The sequence of the record after them, and the digest of the last.
    pub(crate) at: (u64, [u8; 32]),
    /// The bytes of the state, which the new log keeps as its own.
    pub(crate) state: Vec<u8>,
}

/// Where a state says that it is in its file: the bytes before the next record, that record's
/// sequence and the digest of the one before it.
pub(crate) type Place = (u64, u64, [u8; 32]);

/// The records and evidence of the log file at `file`, which `head` heads, before `place`. Why not,
/// when the file does not hold that place: it is shorter, or what it holds there is another's.
pub(crate) fn prefix(
    file: &Path,
    adaptation: &[u8; 32],
    head: &NextHeader,
    (offset, sequence, tail): Place,
) -> Result<Prefix, String> {
    let failed = |error: std::io::Error| format!("read the file of the state: {error}");
    let mut bytes = Vec::new();
    let held = oa_sealed::open(file).map_err(failed)?;
    held.take(offset).read_to_end(&mut bytes).map_err(failed)?;
    if bytes.len() as u64 != offset {
        return Err("newer than the last whole record of the log".to_owned());
    }
    let reader = match head.file {
        0 => StreamReader::new(bytes.as_slice(), adaptation),
        _ => StreamReader::from_file(bytes.as_slice(), adaptation, head),
    };
    let mut reader = reader.map_err(|fault| fault.reason)?;
    reader.skip_to(sequence).map_err(|fault| fault.reason)?;
    if reader.consumed_bytes() != offset || reader.tail() != tail {
        return Err("the log does not hold the state's place".to_owned());
    }
    let evidence = lines_before(&evidence_path(file), head.sequence, sequence)?;
    let header = if head.file == 0 {
        HEADER_BYTES
    } else {
        NEXT_HEADER_BYTES
    };
    let records = bytes.split_off(header.min(bytes.len()));
    Ok(Prefix {
        records,
        evidence,
        at: (sequence, tail),
        state: Vec::new(),
    })
}

/// The lines of the evidence at `path` of the records from `first` to before `end`; why not when
/// the last of them is not there.
fn lines_before(path: &Path, first: u64, end: u64) -> Result<Vec<u8>, String> {
    let failed = |error: std::io::Error| format!("read the evidence of the state's file: {error}");
    let unread = |why: String| format!("read the evidence of the state's file: {why}");
    let mut lines = BufReader::new(open_evidence(path).map_err(unread)?);
    let (mut held, mut line) = (Vec::new(), String::new());
    let mut next = first;
    while next < end {
        line.clear();
        let read = lines.read_line(&mut line).map_err(failed)?;
        let record = line
            .split_once('\t')
            .and_then(|(n, _)| n.parse::<u64>().ok());
        match record {
            Some(record) if read > 0 && line.ends_with('\n') && record < end => {
                held.extend_from_slice(line.as_bytes());
                next = record.saturating_add(1);
            }
            _ => return Err("its evidence is not whole".to_owned()),
        }
    }
    Ok(held)
}

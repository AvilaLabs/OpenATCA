//! The newest whole cutoff of a log, read from its last file alone (OA-REG-140): how far a log reaches,
//! when an operator orders that one be gone on with past the rule of OA-REG-144. Shell.

use crate::input_log::{LogInput, StreamReader, HEADER_BYTES};
use crate::input_log_set::{head_in, FileSet, LogFiles, LogSource, NextHeader, NEXT_HEADER_BYTES};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

/// A cutoff as a log holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Newest {
    /// The session's time of it.
    pub receipt_ns: i64,
    /// The wall clock of the engine that stepped it.
    pub wall_ms: i64,
}

/// The newest whole cutoff of the log at `log`, none for one that holds none. The files are looked at from
/// the last on until one has a cutoff, so a copy that begins at a later file does as well.
pub fn last_cutoff(log: &Path) -> Result<Option<Newest>, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", log.display());
    let files = FileSet::of(log).map_err(failed)?;
    for number in (0..=highest_file(log).map_err(failed)?).rev() {
        let mut head = [0; NEXT_HEADER_BYTES];
        let mut file = match oa_sealed::open_regular(&files.file(number)) {
            Ok((file, _)) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(e)),
        };
        let have = crate::input_log_reader::fill(&mut file, &mut head).map_err(failed)?;
        // Behind the format's name, in every file.
        let adaptation = head.get(..have).and_then(|h| h.get(8..HEADER_BYTES));
        let Some(adaptation) = adaptation.and_then(|a| <[u8; 32]>::try_from(a).ok()) else {
            continue;
        };
        let source = LogFiles::open_from(files.clone(), number).map_err(failed)?;
        let found = match number {
            0 => StreamReader::for_any(source).map(newest_of),
            _ => {
                let length = usize::try_from(NextHeader::LENGTH).unwrap_or(0);
                let header = head.get(..length);
                let Some(header) = header.and_then(|h| NextHeader::parse(h, &adaptation)) else {
                    continue;
                };
                StreamReader::from_file(source, &adaptation, &header).map(newest_of)
            }
        };
        if let Ok(Some(found)) = found {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// What a log wrote itself, to read on a machine that does not have the files before its own.
pub struct Own {
    pub records: StreamReader<LogFiles>,
    /// The sequence of the first of them: nought for a log that began at the first record.
    pub first: u64,
    /// The log that wrote the file before them, for one that began from a state (OA-REG-156).
    pub before: Option<PathBuf>,
}

/// The files the log at `log` wrote itself, for a log of `adaptation`.
pub fn own_files(log: &Path, adaptation: &[u8; 32]) -> Result<Own, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", log.display());
    let files = FileSet::of(log).map_err(failed)?;
    let number = files.own_from();
    let before = files.logs_before().last().map(|run| run.2.to_owned());
    let source = LogFiles::open_from(files.clone(), number).map_err(failed)?;
    let (records, first) = if number == 0 {
        (StreamReader::new(source, adaptation), 0)
    } else {
        let head = head_in(&files, number).map_err(failed)?;
        let length = usize::try_from(NextHeader::LENGTH).unwrap_or(0);
        let header = head.as_deref().and_then(|head| head.get(..length));
        let header = header.and_then(|head| NextHeader::parse(head, adaptation));
        let header =
            header.ok_or_else(|| format!("{}: no header of file {number}", log.display()))?;
        let records = StreamReader::from_file(source, adaptation, &header);
        (records, header.sequence)
    };
    let records = records.map_err(|fault| format!("{}: {}", log.display(), fault.reason))?;
    Ok(Own {
        records,
        first,
        before,
    })
}

/// The last cutoff the reader gives before its end, or before a record that is not whole.
fn newest_of<R: LogSource + Read>(mut reader: StreamReader<R>) -> Option<Newest> {
    let mut newest = None;
    while let Ok(Some((_, input))) = reader.next_record() {
        if let LogInput::Step { batch, stamp } | LogInput::StepPerformance { batch, stamp, .. } =
            input
        {
            newest = Some(Newest {
                receipt_ns: batch.receipt_ns,
                wall_ms: stamp.wall_ms,
            });
        }
    }
    newest
}

/// The highest number of a file of `log` in its folder; 0 when only the first is there, or none.
fn highest_file(log: &Path) -> std::io::Result<u32> {
    oa_sealed::refuse_io(log)?;
    let folder = log.parent().filter(|p| !p.as_os_str().is_empty());
    let first = log.file_name().unwrap_or_default().to_string_lossy();
    let mut highest = 0;
    // seal-allow: names beside a log; opens nothing
    for entry in std::fs::read_dir(folder.unwrap_or_else(|| Path::new(".")))? {
        let name = entry?.file_name();
        let number = name.to_str().and_then(|name| {
            let digits = name.strip_prefix(&*first)?.strip_prefix('.')?;
            (digits.len() >= 6).then(|| digits.parse().ok()).flatten()
        });
        highest = highest.max(number.unwrap_or(0));
    }
    Ok(highest)
}

#[cfg(test)]
#[path = "input_log_newest_tests.rs"]
mod tests;

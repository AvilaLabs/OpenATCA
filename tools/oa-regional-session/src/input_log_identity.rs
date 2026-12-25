//! What the manifest says of an input log so that a manifest and a log can be told to belong to one
//! another: the log's length in bytes and the SHA-256 of its first and last [`END_BYTES`]. It
//! names the log. It is not a check of the log's contents, which the replay and the entry chain
//! are: a log is read at most [`MOST_READ`] for it, whatever its size, because the close that
//! takes it has a limit and a log may be 4 GiB ([`crate::input_log_file`]'s plain log cap).

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// How much of each end of the log is hashed: 64 KiB, a thousand records of the log at the
/// least, more than the header and the last frame's records together.
pub const END_BYTES: u64 = 64 * 1024;

/// The most a log is read for its identity: its two ends, 128 KiB. A log of this length or less is
/// read whole.
pub const MOST_READ: u64 = 2 * END_BYTES;

/// The length and the hash of `file`, as the two manifest fields `<length>\t<hash>`: the hash is of
/// the whole file when it is [`MOST_READ`] long or less, and of its first [`END_BYTES`] followed by
/// its last [`END_BYTES`] otherwise. At most [`MOST_READ`] bytes are read.
pub fn identity_of<F: Read + Seek>(file: &mut F) -> io::Result<String> {
    let length = file.seek(SeekFrom::End(0))?;
    let mut bytes = Vec::new();
    if length <= MOST_READ {
        file.seek(SeekFrom::Start(0))?;
        file.by_ref().take(MOST_READ).read_to_end(&mut bytes)?;
    } else {
        file.seek(SeekFrom::Start(0))?;
        file.by_ref().take(END_BYTES).read_to_end(&mut bytes)?;
        file.seek(SeekFrom::Start(length.saturating_sub(END_BYTES)))?;
        file.by_ref().take(END_BYTES).read_to_end(&mut bytes)?;
    }
    Ok(format!(
        "{length}\t{}",
        oa_sha256::to_hex(&oa_sha256::sha256(&bytes))
    ))
}

/// The identity of the log at `path`; the one function the close and `closed_normally` use.
pub fn log_identity(path: &Path) -> Result<String, String> {
    let files = crate::input_log_set::FileSet::of(path).map_err(|e| e.to_string())?;
    let (mut file, _) = oa_sealed::open_regular(&files.file(0)).map_err(|e| e.to_string())?;
    identity_of(&mut file).map_err(|e| e.to_string())
}

/// The number of files the log at `path` went on in and the identity of the last, as
/// `<number>\t<length>\t<hash>`; empty for a log in one file.
pub fn later_files(path: &Path) -> Result<String, String> {
    let files = crate::input_log_set::files_of(path).zip(0u32..);
    let Some((last, number)) = files.last().filter(|(_, number)| *number > 0) else {
        return Ok(String::new());
    };
    let (_, mut file, _) = last.map_err(|e| e.to_string())?;
    let identity = identity_of(&mut file).map_err(|e| e.to_string())?;
    Ok(format!("{number}\t{identity}"))
}

/// The manifest line that names the input log with its length and the hash of its two ends
/// ([`log_identity`]), so that the log and the manifest can be told to belong to one
/// another; `-` for both when the log could not be read. It names the log and does not check its
/// contents: the replay and the entry chain do that. A log that went on in later files has a second
/// line, with their number and the length and hash of the last.
pub(crate) fn input_log_line(path: &Path) -> String {
    let identity = log_identity(path).unwrap_or_else(|_| "-\t-".to_owned());
    let line = format!(
        "{}{}\t{identity}\n",
        crate::input_log_file::INPUT_LOG_MARK,
        crate::operator::log_file_name(path)
    );
    match later_files(path).as_deref() {
        Ok("") => line,
        later => format!(
            "{line}{}{}\n",
            crate::input_log_file::LATER_FILES_MARK,
            later.unwrap_or("-\t-\t-")
        ),
    }
}

/// Whether `manifest` names `log`: the file name, and the length and the hash of the ends of the
/// bytes the log has now ([`log_identity`]; at most 128 KiB are read). This names the
/// log and does not check its contents.
pub(crate) fn manifest_is_of(manifest: &str, log: &Path) -> bool {
    let name = crate::operator::log_file_name(log);
    let Some(rest) = manifest
        .lines()
        .find_map(|line| line.strip_prefix(crate::input_log_file::INPUT_LOG_MARK))
    else {
        return false;
    };
    let Some((named, identity)) = rest.split_once('\t') else {
        return false;
    };
    if named != name {
        return false;
    }
    // A close that was given up wrote no identity: the name is all it says.
    if identity == "-\t-" {
        return true;
    }
    let later = manifest
        .lines()
        .find_map(|line| line.strip_prefix(crate::input_log_file::LATER_FILES_MARK));
    log_identity(log).as_deref() == Ok(identity)
        && later_files(log).as_deref() == Ok(later.unwrap_or(""))
}

#[cfg(test)]
#[path = "input_log_identity_tests.rs"]
mod tests;

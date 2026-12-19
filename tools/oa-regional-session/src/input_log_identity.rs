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
    let (mut file, _) = oa_sealed::open_regular(path).map_err(|e| e.to_string())?;
    identity_of(&mut file).map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "input_log_identity_tests.rs"]
mod tests;

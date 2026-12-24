//! The entry chain a session is given, looked at before anything is appended to it (OA-AUDIT-017,
//! OA-REG-078). Shell.
//!
//! A crash in the middle of an append can leave one thing: a last record cut short. That is cut off
//! and kept beside the chain. Any other fault is left as it is, and nothing is appended behind it.

use oa_audit_log::shell::{chain_end, cut_torn_tail, extend, is_legacy_chain, LogError, TornTail};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// What a session is refused with when the audit file it would start on is one a session wrote to.
const CHAIN_HOLDS_RECORDS: &str =
    "audit file already holds records; keep it and give a new file; REPORT TO TECHNICIAN";

/// What a session is refused with when a record of its audit file is whole and wrong, or damaged
/// ahead of the last.
const CHAIN_DOES_NOT_VERIFY: &str =
    "audit file has a record that does not verify; keep it as it is and give a new file; REPORT TO TECHNICIAN";

/// What is said when the end of an audit file was cut off.
const CHAIN_CUT: &str = "audit file ended in a record cut short, now cut off; REPORT TO TECHNICIAN";

/// What is said when the chain of the session before could not be gone on with.
const CHAIN_NOT_CARRIED: &str =
    "records of the audit file before this session may be missing here; REPORT TO TECHNICIAN";

/// What is said, after their count, of records of the old chain that the old log knows nothing of.
const CHAIN_AHEAD_OF_LOG: &str = "records of the old audit file are of entries not in its log and not in force; REPORT TO TECHNICIAN";

/// Makes `path` ready for the first record of a new chain, or says why a session does not start on
/// it. A file with no whole record starts one: it is not there, it is empty, or the crash of the
/// session before came in its first record.
pub(crate) fn begin(path: &Path) -> Result<(), String> {
    match is_legacy_chain(path) {
        Ok(true) => return Err(crate::entry_audit::AUDIT_CHAIN_LEGACY.into()),
        Err(LogError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(false) | Err(LogError::IncompleteRecord { .. }) => {}
        Err(_) => return Err(crate::entry_audit::AUDIT_CHAIN_UNREADABLE.into()),
    }
    let end = chain_end(path).map_err(|error| refusal(&error))?;
    let count = end.verified.checkpoint.count;
    if count > 0 {
        let torn = match end.torn_bytes {
            0 => String::new(),
            bytes => format!(", and {bytes} bytes of record {} cut short", count + 1),
        };
        return Err(format!("{CHAIN_HOLDS_RECORDS}: {count} whole{torn}"));
    }
    if end.torn_bytes > 0 {
        eprintln!("{}", cut(path)?);
    }
    Ok(())
}

/// Makes the chain at `path` ready for a restarted session to go on with. The session's log says it
/// was `at`: a chain that does not hold that position is another's and is not touched, and like one
/// that does not verify it takes no record, so no entry takes effect.
pub(crate) fn go_on(path: &Path, at: oa_audit_core::Checkpoint) {
    let said = match chain_end(path) {
        Ok(end) if end.torn_bytes == 0 => return,
        Err(LogError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => return,
        Ok(_) if !holds(path, at) => return,
        Ok(_) => cut(path),
        Err(error) => Err(refusal(&error)),
    };
    eprintln!("{}", said.unwrap_or_else(|why| why));
}

/// What a session that takes over from another found on the other's chain behind the last position the
/// other's log names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Carried {
    /// Records of entries the log holds, now on the new session's chain too.
    pub records: u64,
    /// Whole records behind them that the log knows nothing of: they stay on the old chain alone.
    pub unknown: u64,
    /// Why the old chain could not be read or the new one written: an entry refused as not recorded may
    /// then be on the old chain.
    pub fault: Option<String>,
}

/// Puts on the chain at `new`, which a rebuild left at `at`, the records of `rows` that the writer of
/// the session before left on its chain `old` after the last flush its log holds. The new chain is
/// then the old one as far as that log goes, and a row is recorded on both or on neither
/// (OA-REG-116). The old chain is not changed.
pub(crate) fn carry(
    old: Option<&Path>,
    new: &Path,
    at: oa_audit_core::Checkpoint,
    rows: &[crate::entry_pending::OutboxRow],
) -> Carried {
    let mut carried = Carried::default();
    if let Err(why) = carry_into(&mut carried, old, new, at, rows) {
        // Where no row waits and no record is expected, no chain to read is no fault.
        if !rows.is_empty() || at.count > 0 {
            let fault = format!("{CHAIN_NOT_CARRIED}: {why}");
            eprintln!("{fault}");
            carried.fault = Some(fault);
        }
    }
    if carried.unknown > 0 {
        eprintln!("{} {CHAIN_AHEAD_OF_LOG}", carried.unknown);
    }
    carried
}

fn carry_into(
    carried: &mut Carried,
    old: Option<&Path>,
    new: &Path,
    at: oa_audit_core::Checkpoint,
    rows: &[crate::entry_pending::OutboxRow],
) -> Result<(), String> {
    let old = old.ok_or("its file was not given")?;
    let (mut file, start) = crate::entry_audit::open_at(old, at, None)
        .ok_or("its file does not hold the position the log ends at")?;
    let (mut end, mut next, mut records) = (start, 0usize, 0u64);
    while let Some((lost, reached)) =
        crate::entry_audit::next_landed(&mut file, end, rows.get(next..))
    {
        end = reached;
        next = next.saturating_add(lost).saturating_add(1);
        records = records.saturating_add(1);
    }
    let mut last = end;
    while let Ok(Some((_, reached))) = crate::entry_audit::record_after(&mut file, last) {
        last = reached;
        carried.unknown = carried.unknown.saturating_add(1);
    }
    if records == 0 {
        return Ok(());
    }
    let failed = |error: std::io::Error| error.to_string();
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(start.bytes)).map_err(failed)?;
    file.take(end.bytes.saturating_sub(start.bytes))
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    extend(new, start.bytes, &bytes).map_err(failed)?;
    carried.records = records;
    Ok(())
}

/// Whether the chain at `path` has the position `at`.
fn holds(path: &Path, at: oa_audit_core::Checkpoint) -> bool {
    at == oa_audit_core::genesis() || crate::entry_audit::walk_chain(path, at, &mut |_| {}).is_ok()
}

/// Cuts the end of the chain at `path` off and says so.
fn cut(path: &Path) -> Result<String, String> {
    let TornTail {
        verified,
        cut_bytes,
        kept,
    } = cut_torn_tail(path).map_err(|error| refusal(&error))?;
    let kept = kept.map_or_else(|| "-".to_owned(), |kept| kept.display().to_string());
    Ok(format!(
        "{CHAIN_CUT}: {cut_bytes} bytes kept in {kept}, last whole record {}",
        verified.checkpoint.count
    ))
}

/// Why the chain is not gone on with, by the record that is wrong, or of a later program, where one is.
fn refusal(error: &LogError) -> String {
    if let Some(later) = oa_audit_log::sessions::unknown_kind(error) {
        return format!("{}: {later}", crate::entry_audit::AUDIT_CHAIN_UNREADABLE);
    }
    match error {
        LogError::BrokenRecord { sequence, .. } => {
            format!("{CHAIN_DOES_NOT_VERIFY}: record {sequence}")
        }
        other => format!("{}: {other:?}", crate::entry_audit::AUDIT_CHAIN_UNREADABLE),
    }
}

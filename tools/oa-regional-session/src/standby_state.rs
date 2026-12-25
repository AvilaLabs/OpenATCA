//! Where a standby begins (OA-REG-137, OA-REG-156): at the newest state of the live log that verifies
//! and is of that log's file, or at the log's first record. The files before that one stay in the live
//! log's folder and are listed beside the standby's, so that its log is still whole. Shell (B1, B3, B7).

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::input_log::InputSide;
use crate::input_log_file::create_new;
use crate::input_log_set::{head_in, FileSet, NextHeader};
use crate::runtime::state::session::{decode, Beside, Position};
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};

/// What a standby is given to begin from a state.
pub(super) struct Wanted<'a> {
    /// The live log, and the standby's own in its new directory.
    pub(super) log: &'a Path,
    pub(super) own: &'a Path,
    /// Makes the standby's directory, if it is not made yet.
    pub(super) dir: &'a dyn Fn() -> Result<(), String>,
    /// A runtime built as the live session's was, new each time: one that a state has failed in is
    /// not used again.
    pub(super) fresh: &'a dyn Fn() -> Result<Box<RegionalRuntime>, String>,
    /// The files of the standby's own audit chains.
    pub(super) side: &'a dyn Fn() -> InputSide,
    /// The entry audit chain of the live engine.
    pub(super) chain: &'a Path,
}

/// A session read from a state: the file it is followed from, and what stands beside it.
pub(super) struct Begun {
    /// Boxed, as it is wherever it is moved: a runtime is large for a thread's stack.
    pub(super) runtime: Box<RegionalRuntime>,
    pub(super) side: InputSide,
    pub(super) beside: Beside,
    pub(super) header: NextHeader,
    /// Where the state was read.
    pub(super) state: PathBuf,
}

/// Adds `line` to what the standby says of where it began, and says it now.
fn say(said: &mut Vec<String>, line: String) {
    eprintln!("{line}");
    said.push(line);
}

/// The session at the newest state that can be taken, with the standby's files ready for it; `None`
/// when the log has none, and the standby follows it from its first record. Every state refused is
/// said. An error is a fault of the standby's own directory or build.
pub(super) fn newest(
    wanted: &Wanted<'_>,
    files: &FileSet,
    said: &mut Vec<String>,
) -> Result<Option<Box<Begun>>, String> {
    // The files a list names are of the log whether their folder is there or not.
    let held = (files.own_from().max(1)..).take_while(|number| files.file(*number).exists());
    let last = held.last().unwrap_or(files.own_from().saturating_sub(1));
    let past = last.saturating_add(1);
    if last >= files.own_from() && files.state(past).exists() {
        say(said, format!("refused\t{past}\tits file is not there"));
    }
    for number in (1..=last).rev() {
        if !files.state(number).exists() {
            continue;
        }
        match take(wanted, files, number)? {
            Ok(begun) => {
                eprintln!("beginning from the state of file {number}");
                return Ok(Some(begun));
            }
            Err(why) => say(said, format!("refused\t{number}\t{why}")),
        }
    }
    say(
        said,
        "no state to begin from: following the log from its first record".to_owned(),
    );
    Ok(None)
}

/// The session at the state of file `number`, or why it is not taken.
fn take(
    wanted: &Wanted<'_>,
    files: &FileSet,
    number: u32,
) -> Result<Result<Box<Begun>, String>, String> {
    let mut runtime = (wanted.fresh)()?;
    let adaptation = regional_adaptation_sha256(&runtime);
    let head = head_in(files, number).map_err(|e| e.to_string());
    let header = match head {
        Ok(head) => head.and_then(|head| NextHeader::parse(&head, &adaptation)),
        Err(why) => return Ok(Err(why)),
    };
    let Some(header) = header else {
        return Ok(Err("its file has no header of this log".to_owned()));
    };
    let state = files.state(number);
    let bytes = match oa_sealed::read(&state) {
        Ok(bytes) => bytes,
        Err(error) => return Ok(Err(error.to_string())),
    };
    let mut side = (wanted.side)();
    // Its place is what the header of its file says it follows: a state of another log at the same
    // name is not at that place.
    let has = |at: &Position| {
        at.file == u64::from(number)
            && at.next_sequence == header.sequence
            && at.tail == header.previous
    };
    let (beside, _) = match decode(&bytes, &mut runtime, &mut side, &has) {
        Ok(read) => read,
        Err(fault) => return Ok(Err(format!("{fault:?}"))),
    };
    if beside.carried.records != header.sequence {
        return Ok(Err("its count of records is not the log's".to_owned()));
    }
    (wanted.dir)()?;
    let mut made = Vec::new();
    let ready = own_files(wanted, (&runtime, &side), &mut made).and_then(|()| {
        let listed = files.list_for(wanted.own, number, header.previous);
        listed.map_err(|why| format!("the list of the files before {number}: {why}"))
    });
    if let Err(why) = ready {
        for path in made {
            let _ = std::fs::remove_file(path);
        }
        return Ok(Err(why));
    }
    Ok(Ok(Box::new(Begun {
        runtime,
        side,
        beside,
        header,
        state,
    })))
}

/// Gives the standby's directory the chains as far as the state has them. What it makes is added to
/// `made`.
fn own_files(
    wanted: &Wanted<'_>,
    (runtime, side): (&RegionalRuntime, &InputSide),
    made: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let entry = crate::runtime::regional_entry_checkpoint(runtime);
    if let Some(to) = side.entry_audit_path.as_deref() {
        chain(wanted.chain, to, entry, made)?;
    }
    if let Some(to) = side.quarantine_audit_path.as_deref() {
        let from = wanted.log.with_file_name("quarantine.audit");
        chain(&from, to, side.quarantine_chain, made)?;
    }
    Ok(())
}

/// Copies the chain at `from` to the new file `to` as far as the position `at`, which `from` has to
/// hold; what the log records from there on is appended by following it.
fn chain(
    from: &Path,
    to: &Path,
    at: Option<oa_audit_core::Checkpoint>,
    made: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let Some(at) = at.filter(|at| at.count > 0) else {
        return Ok(());
    };
    let without = || {
        format!(
            "the chain {} does not hold the state's place",
            from.display()
        )
    };
    let (mut held, end) = crate::entry_audit::open_at(from, at, None).ok_or_else(without)?;
    let failed = |error: std::io::Error| format!("copy the chain {}: {error}", from.display());
    let mut bytes = Vec::new();
    held.seek(SeekFrom::Start(0)).map_err(failed)?;
    held.take(end.bytes)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    let mut own = create_new(to)?;
    made.push(to.to_owned());
    own.write_all(&bytes).map_err(failed)?;
    own.sync_all().map_err(failed)
}

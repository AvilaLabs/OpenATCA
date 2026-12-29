//! Where a standby and a restart begin (OA-REG-137, OA-REG-109, OA-REG-156): at the newest state of
//! the log that verifies and is of that log's place, between two files or at the start of one, or at
//! the log's first record. The files before that one stay in that log's folder and are listed beside
//! the new one, so that it is still whole.
//! Shell (B1, B3, B7).

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::input_log::InputSide;
use crate::input_log_file::create_new;
use crate::input_log_set::{head_in, FileSet, NextHeader};
use crate::input_log_state_between::{between, first_header, prefix, Prefix};
use crate::runtime::state::session::{decode, Beside, Position};
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};

/// What a standby or a restart is given to begin from a state.
pub(crate) struct Wanted<'a> {
    /// The live log, and the standby's own in its new directory.
    pub(crate) log: &'a Path,
    pub(crate) own: &'a Path,
    /// Makes the standby's directory, if it is not made yet.
    pub(crate) dir: &'a dyn Fn() -> Result<(), String>,
    /// A runtime built as the live session's was, new each time: one that a state has failed in is
    /// not used again.
    pub(crate) fresh: &'a dyn Fn() -> Result<Box<RegionalRuntime>, String>,
    /// The files of the standby's own audit chains.
    pub(crate) side: &'a dyn Fn() -> InputSide,
    /// The entry audit chain of the live engine.
    pub(crate) chain: &'a Path,
}

/// A session read from a state: the file it is followed from, and what stands beside it.
pub(crate) struct Begun {
    /// Boxed, as it is wherever it is moved: a runtime is large for a thread's stack.
    pub(crate) runtime: Box<RegionalRuntime>,
    pub(crate) side: InputSide,
    pub(crate) beside: Beside,
    pub(crate) header: NextHeader,
    /// For a state inside the file, what the new log takes from that file before it.
    pub(crate) held: Option<Prefix>,
    /// Where the state was read.
    pub(crate) state: PathBuf,
}

/// Whether the session read from a state is one the caller can begin from; why not is said as a
/// refusal of the state.
pub(crate) type Fits<'a> = &'a dyn Fn(&Begun) -> Result<(), String>;

/// The number of the last file of the log `files` is of. The files a list names are of the log
/// whether their folder is there or not.
pub(crate) fn last_file(files: &FileSet) -> u32 {
    let held = (files.own_from().max(1)..).take_while(|number| files.file(*number).exists());
    held.last().unwrap_or(files.own_from().saturating_sub(1))
}

/// Adds `line` to what the standby says of where it began, and says it now.
fn say(said: &mut Vec<String>, line: String) {
    eprintln!("{line}");
    said.push(line);
}

/// The session at the newest state that can be taken, with the standby's files ready for it; `None`
/// when the log has none, and the standby follows it from its first record. Every state refused is
/// said. An error is a fault of the standby's own directory or build.
pub(crate) fn newest(
    wanted: &Wanted<'_>,
    files: &FileSet,
    said: &mut Vec<String>,
    fits: Fits<'_>,
) -> Result<Option<Box<Begun>>, String> {
    let last = last_file(files);
    let past = last.saturating_add(1);
    if last >= files.own_from() && files.state(past).exists() {
        say(said, format!("refused\t{past}\tits file is not there"));
    }
    for number in (0..=last).rev() {
        // Inside a file the states are newer than the one it begins with. The first file of a log
        // begins with none.
        let inside = between(&files.file(number));
        let inside = inside
            .into_iter()
            .map(|(at, path)| (format!("{number} at {at}"), path));
        let start = (number > 0).then(|| (number.to_string(), files.state(number)));
        for (name, path) in inside.chain(start.filter(|(_, path)| path.exists())) {
            match take(wanted, files, (number, &path), fits)? {
                Ok(begun) => {
                    eprintln!("beginning from the state of file {name}");
                    return Ok(Some(begun));
                }
                Err(why) => say(said, format!("refused\t{name}\t{why}")),
            }
        }
    }
    say(
        said,
        "no state to begin from: following the log from its first record".to_owned(),
    );
    Ok(None)
}

/// The session at the state at `state`, of file `number`, or why it is not taken.
fn take(
    wanted: &Wanted<'_>,
    files: &FileSet,
    (number, state): (u32, &Path),
    fits: Fits<'_>,
) -> Result<Result<Box<Begun>, String>, String> {
    let mut runtime = (wanted.fresh)()?;
    let adaptation = regional_adaptation_sha256(&runtime);
    let header = match number {
        0 => Some(first_header(&adaptation)),
        _ => match head_in(files, number) {
            Ok(head) => head.and_then(|head| NextHeader::parse(&head, &adaptation)),
            Err(why) => return Ok(Err(why.to_string())),
        },
    };
    let Some(header) = header else {
        return Ok(Err("its file has no header of this log".to_owned()));
    };
    // Its input is simulated (OA-TRN-008): no state of it is taken, and no older one either.
    if header.training {
        return Err(crate::training::refused_link(
            crate::training::SessionMode::Training,
            &crate::training::Link::Node {
                name: &wanted.log.display().to_string(),
            },
        ));
    }
    let bytes = match oa_sealed::read(state) {
        Ok(bytes) => bytes,
        Err(error) => return Ok(Err(error.to_string())),
    };
    let mut side = (wanted.side)();
    // The place of a state a file begins with is what that file's header says it follows: a state of
    // another log at the same name is not at that place. One inside the file is looked for in it.
    let has = |at: &Position| {
        at.file == u64::from(number)
            && match at.offset {
                0 => at.next_sequence == header.sequence && at.tail == header.previous,
                _ => at.next_sequence >= header.sequence,
            }
    };
    let (beside, at) = match decode(&bytes, &mut runtime, &mut side, &has) {
        Ok(read) => read,
        Err(fault) => return Ok(Err(format!("{fault:?}"))),
    };
    if beside.carried.records != at.next_sequence {
        return Ok(Err("its count of records is not the log's".to_owned()));
    }
    let place = (at.offset, at.next_sequence, at.tail);
    let file = files.file(number);
    let held = match at.offset {
        0 => None,
        _ => match prefix(&file, &adaptation, &header, place) {
            Ok(held) => Some(Prefix {
                state: bytes,
                ..held
            }),
            Err(why) => return Ok(Err(why)),
        },
    };
    let begun = Begun {
        runtime,
        side,
        beside,
        header,
        held,
        state: state.to_owned(),
    };
    if let Err(why) = fits(&begun) {
        return Ok(Err(why));
    }
    (wanted.dir)()?;
    let mut made = Vec::new();
    let ready = own_files(wanted, (&begun.runtime, &begun.side), &mut made).and_then(|()| {
        // A state inside the first file has no file before its own.
        if number == 0 {
            return Ok(());
        }
        let listed = files.list_for(wanted.own, number, header.previous);
        listed.map_err(|why| format!("the list of the files before {number}: {why}"))
    });
    if let Err(why) = ready {
        for path in made {
            let _ = std::fs::remove_file(path);
        }
        return Ok(Err(why));
    }
    Ok(Ok(Box::new(begun)))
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

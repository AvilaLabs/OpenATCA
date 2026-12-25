//! Where the files of a log are (OA-REG-156). A log that begins from a state in file N did not write
//! the files before it: `<log>.before` names, for each run of them, the log that did. Every reader of a
//! log asks here for the path of a file by its number; a log writes only in its own folder. Shell.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::numbered;
use crate::input_log_file::{create_new, state_path};

/// The first line of a list.
const MARK: &str = "OABEFORE1";
/// The most bytes of a list: a line for each switch of a session, at most.
const MAX_BYTES: u64 = 1 << 20;

/// The files `first` to `last` of a log, which the log at `log` has.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Run {
    first: u32,
    last: u32,
    log: PathBuf,
    /// The digest of the last record of file `last`, as the header of the file after it has it.
    behind: [u8; 32],
}

/// The files of the log at one path.
#[derive(Clone, Debug)]
pub(crate) struct FileSet {
    /// The log itself, in whose folder it writes.
    pub(super) log: PathBuf,
    /// In order and with no gap from file 0; none for a log that wrote all its files.
    runs: Vec<Run>,
}

/// The name of the list beside the log at `log`.
pub(crate) fn before_path(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".before");
    PathBuf::from(name)
}

fn bad(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// The run of one line of a list, which follows `before` of them.
fn row(line: &str, before: &[Run]) -> Option<Run> {
    let mut fields = line.splitn(4, '\t');
    let first = fields.next()?.parse().ok()?;
    let last = fields.next()?.parse().ok()?;
    let hex = fields.next()?;
    let log = PathBuf::from(fields.next()?);
    let mut behind = [0u8; 32];
    for (at, byte) in behind.iter_mut().enumerate() {
        let two = hex.get(at * 2..at * 2 + 2)?;
        *byte = u8::from_str_radix(two, 16).ok()?;
    }
    let next = before.last().map_or(0, |run| run.last.saturating_add(1));
    (first == next && last >= first && hex.len() == 64).then_some(Run {
        first,
        last,
        log,
        behind,
    })
}

impl FileSet {
    /// Reads the list beside the log at `log`, if it has one.
    pub(crate) fn of(log: &Path) -> io::Result<Self> {
        let path = before_path(log);
        let mut runs = Vec::new();
        match oa_sealed::open_regular(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok((_, length)) if length > MAX_BYTES => {
                return Err(bad(format!("{} is over its bound", path.display())))
            }
            Ok(_) => {
                let text = String::from_utf8(oa_sealed::read(&path)?).ok();
                let mut lines = text.as_deref().unwrap_or_default().lines();
                let not_one = || bad(format!("{} is not a list of files", path.display()));
                if lines.next() != Some(MARK) {
                    return Err(not_one());
                }
                for line in lines {
                    let run = row(line, &runs).ok_or_else(not_one)?;
                    runs.push(run);
                }
                if runs.is_empty() {
                    return Err(not_one());
                }
            }
        }
        Ok(Self {
            log: log.to_owned(),
            runs,
        })
    }

    /// The logs that wrote the files before this log's own, each with its first and last file.
    pub(crate) fn logs_before(&self) -> impl Iterator<Item = (u32, u32, &Path)> {
        (self.runs.iter()).map(|run| (run.first, run.last, run.log.as_path()))
    }

    /// The first file this log wrote itself.
    pub(crate) fn own_from(&self) -> u32 {
        self.runs.last().map_or(0, |run| run.last.saturating_add(1))
    }

    fn run(&self, number: u32) -> Option<&Run> {
        (self.runs.iter()).find(|run| (run.first..=run.last).contains(&number))
    }

    /// The path of file `number`; its evidence is beside it.
    pub(crate) fn file(&self, number: u32) -> PathBuf {
        let log = self.run(number).map_or(&self.log, |run| &run.log);
        numbered(log, number)
    }

    /// The path of the state file `number` begins with, whether there is one or not. The state the
    /// log began from is where the log before had it until it is copied here.
    pub(crate) fn state(&self, number: u32) -> PathBuf {
        let own = state_path(&self.log, number);
        let held = match self.run(number) {
            Some(run) => Some(run),
            None => self.runs.last().filter(|_| number == self.own_from()),
        };
        match held {
            Some(run) if !own.exists() => state_path(&run.log, number),
            _ => own,
        }
    }

    /// What a reader that needs file `number` is told when it is in another folder and not there.
    pub(crate) fn missing(&self, number: u32) -> Option<io::Error> {
        let run = self.run(number)?;
        Some(bad(format!(
            "files {} to {} of this log are at {}, which is not there",
            run.first,
            run.last,
            run.log.display()
        )))
    }

    /// Refuses a header of file `number` that does not follow what the list says is before it.
    pub(crate) fn follows(&self, number: u32, head: &[u8]) -> io::Result<()> {
        let before = (self.runs.iter()).find(|run| run.last.checked_add(1) == Some(number));
        match before {
            Some(run) if !head.ends_with(&run.behind) => Err(bad(format!(
                "file {number} does not follow file {} of the log at {}",
                run.last,
                run.log.display()
            ))),
            _ => Ok(()),
        }
    }

    /// Where the files this log did not write are read from, to name them in a refusal.
    pub(crate) fn elsewhere(&self) -> String {
        let runs = self.runs.iter().map(|run| {
            let log = run.log.display();
            format!(" (files {} to {} are read from {log})", run.first, run.last)
        });
        runs.collect()
    }

    /// Writes the list of a log at `own` that begins with file `number` of this one, whose header
    /// follows `behind`: this list's runs, and this log's own files, up to there. It is whole and on
    /// disk when this returns, under its name or not at all.
    pub(crate) fn list_for(&self, own: &Path, number: u32, behind: [u8; 32]) -> io::Result<()> {
        let mut runs: Vec<Run> = (self.runs.iter())
            .filter(|run| run.first < number)
            .cloned()
            .collect();
        if let Some(run) = runs.last_mut().filter(|run| run.last >= number) {
            (run.last, run.behind) = (number - 1, behind);
        }
        let first = runs.last().map_or(0, |run| run.last.saturating_add(1));
        if first < number {
            runs.push(Run {
                first,
                last: number - 1,
                log: std::path::absolute(&self.log)?,
                behind,
            });
        }
        let mut text = format!("{MARK}\n");
        for run in runs {
            let log = run.log.to_str().filter(|log| !log.contains('\n'));
            let log = log.ok_or_else(|| bad("a log's path is not a line of UTF-8".to_owned()))?;
            let behind = oa_sha256::to_hex(&run.behind);
            text.push_str(&format!("{}\t{}\t{behind}\t{log}\n", run.first, run.last));
        }
        write_whole(&before_path(own), text.as_bytes())
    }
}

fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut unnamed = path.as_os_str().to_owned();
    unnamed.push(format!(".new-{}", std::process::id()));
    let unnamed = PathBuf::from(unnamed);
    let at = |label| crate::step_io::stall_point(path, label);
    at("before-create");
    let mut file = create_new(&unnamed).map_err(io::Error::other)?;
    at("before-write");
    file.write_all(bytes)?;
    file.sync_all()?;
    at("before-name");
    // A rename leaves the file one name at every moment, which the sealed guard asks of it.
    std::fs::rename(&unnamed, path)?;
    at("before-folder");
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
    oa_sealed::open(folder.unwrap_or_else(|| Path::new(".")))?.sync_all()
}

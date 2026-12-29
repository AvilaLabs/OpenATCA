//! The files of a live session that a standby reads (OA-REG-151): the one list of what is sent. The names
//! are the session's own, which a test holds this list to.

use std::path::PathBuf;

/// How the name of a log ends. A session's folder holds one.
pub const LOG_END: &str = ".oalog";
/// The entry audit chain beside the log.
pub const CHAIN: &str = "entry-audit.log";
/// The chain of the releases from quarantine, where a session keeps it beside its log, which is where a
/// standby looks for it.
pub const QUARANTINE: &str = "quarantine.audit";
/// The end of the name of the lock beside a log.
pub const LOCK: &str = ".lock";
/// The ends of the names of the keeper's two marks beside the log of a copy (the session's
/// `log_lock` reads them): that it is a copy, and that its engine is gone and it is whole.
pub const COPY: &str = ".copy";
pub const GONE: &str = ".gone";
/// The end of the name of the keeper's note of which life of the log the copy is of.
pub const LIFE: &str = ".life";
/// The end of the name of an engine's own mark that it has come to serve, which is never sent.
pub const SERVED: &str = ".served";
/// The end of the name of the folder of weather files beside a log.
pub const WEATHER: &str = ".weather";
/// The end of the name of an evidence file.
const EVIDENCE: &str = ".evidence";
/// The end of the name of the state a file of a log begins with (OA-REG-156).
const STATE: &str = ".state";
/// What is between the name of a file and the record of a state inside it, which is never sent: it
/// is a working copy, removed while the session goes on, and the other machine begins from the
/// state a file begins with.
const AT: &str = ".at";
/// The end of the name of the list beside a log of the files before its own.
pub const BEFORE: &str = ".before";
/// The ends of the names of the end marks, the mark of an ordered switch among them. They are looked at in
/// this order and sent in the other: that order is written before the log is closed, so one who sees it
/// closed sees the order too, and has it first.
pub const MARKS: [&str; 5] = [".durable", ".stopped", ".successor", ".panic", ".ordered"];
/// The mark a standby of the copy makes itself when it goes on from it.
pub const SUCCESSOR: &str = ".successor";
/// The bytes of the header of a numbered file, which it has from the moment it has its number.
pub const HEADER_BYTES: u64 = 85;
/// The longest name of a log.
const LOG_NAME_MOST: usize = 128;

/// Whether `name` is a state inside a file of the log `log`, which is not sent and not said.
pub fn is_between(log: &str, name: &str) -> bool {
    let inside = name
        .strip_prefix(log)
        .and_then(|rest| rest.strip_suffix(STATE));
    inside.is_some_and(|rest| rest.contains(AT))
}

/// A file that is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Name {
    Log(u32),
    Evidence(u32),
    Chain,
    Quarantine,
    /// An end mark, by the end of its name.
    Mark(&'static str),
    /// A weather file, by the digest its name is.
    Weather,
    /// The state that the numbered file of the log begins with.
    State(u32),
    /// The list of the files before the first the copy has.
    Before,
}

impl Name {
    /// What `wire` names beside the log `log`; `None` for a name that is not on the list.
    pub fn of(log: &str, wire: &str) -> Option<Self> {
        match wire {
            CHAIN => return Some(Self::Chain),
            QUARANTINE => return Some(Self::Quarantine),
            _ => {}
        }
        if wire.len() == 64 && wire.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Some(Self::Weather);
        }
        let rest = wire.strip_prefix(log)?;
        if let Some(&mark) = MARKS.iter().find(|mark| **mark == rest) {
            return Some(Self::Mark(mark));
        }
        if rest == BEFORE {
            return Some(Self::Before);
        }
        let (file, end) = [EVIDENCE, STATE]
            .into_iter()
            .find_map(|end| Some((rest.strip_suffix(end)?, end)))
            .unwrap_or((rest, ""));
        let number = match file.strip_prefix('.') {
            None if file.is_empty() => 0,
            None => return None,
            Some(digits) => digits.parse().ok().filter(|n| *n > 0)?,
        };
        let name = match end {
            EVIDENCE => Self::Evidence(number),
            // The first file of a log begins with no state.
            STATE if number == 0 => return None,
            STATE => Self::State(number),
            _ => Self::Log(number),
        };
        // One spelling for each file.
        (name.wire(log).as_deref() == Some(wire)).then_some(name)
    }

    /// The name on the wire; `None` for a weather file, whose digest the list does not hold.
    pub fn wire(self, log: &str) -> Option<String> {
        let numbered = |number| match number {
            0 => log.to_owned(),
            n => format!("{log}.{n:06}"),
        };
        match self {
            Self::Log(n) => Some(numbered(n)),
            Self::Evidence(n) => Some(numbered(n) + EVIDENCE),
            Self::Chain => Some(CHAIN.to_owned()),
            Self::Quarantine => Some(QUARANTINE.to_owned()),
            Self::Mark(mark) => Some(format!("{log}{mark}")),
            Self::State(n) => Some(numbered(n) + STATE),
            Self::Before => Some(format!("{log}{BEFORE}")),
            Self::Weather => None,
        }
    }

    /// Whether the file only grows; the others are made whole.
    pub fn grows(self) -> bool {
        matches!(self, Self::Log(_) | Self::Evidence(_)) || self.is_chain()
    }

    /// Whether the file is an audit chain, which the log says how far it goes.
    pub fn is_chain(self) -> bool {
        matches!(self, Self::Chain | Self::Quarantine)
    }

    /// Where the file named `wire` is, from the folder of the log.
    pub fn place(self, log: &str, wire: &str) -> PathBuf {
        match self {
            Self::Weather => PathBuf::from(format!("{log}{WEATHER}")).join(wire),
            _ => PathBuf::from(wire),
        }
    }
}

/// Whether `name` is the name of a log: a name and never a path.
pub fn is_log(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-');
    name.len() <= LOG_NAME_MOST
        && name.len() > LOG_END.len()
        && name.ends_with(LOG_END)
        && !name.starts_with('.')
        && name.bytes().all(plain)
}

/// The names in the folder `dir`, of files and of folders.
pub(crate) fn names_in(dir: &std::path::Path) -> std::io::Result<Vec<String>> {
    oa_sealed::refuse_io(dir)?;
    let mut names = Vec::new();
    // seal-allow: lists the folder of a session or of its copy, refused above; opens nothing
    for entry in std::fs::read_dir(dir)? {
        if let Ok(name) = entry?.file_name().into_string() {
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names)
}

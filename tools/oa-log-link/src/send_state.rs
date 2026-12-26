//! Where an empty copy begins, and the states that follow (OA-REG-151): the newest state of the log
//! that can be followed from, the list of the files before its file, and the bytes the log had in its
//! own files before that one, so that the keeper counts as the session does. Shell.

use super::{read_whole, End, Session};
use crate::names::{self, Name};
use crate::wire::{Message, MOST_STATE};
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The first line of a list of the files before (the session's `input_log_set`, which a test holds
/// this to).
const LIST: &str = "OABEFORE1";

/// The bytes of a state in one message. A byte of the log waits behind the pieces that are in the link, so
/// they are small and few.
const PIECE: u64 = 4 * 1024;
/// The most pieces that are on their way at once, over a link that keeps up: what a log byte waits behind
/// when such a link slows.
const MOST_AHEAD: u32 = 16;
/// A piece answered this much later than the fastest was has waited behind others.
const QUEUED: Duration = Duration::from_millis(20);

/// The pieces of a state that the keeper has not yet said it took, and how many may be: one more after each
/// that comes back about as fast as the fastest, half as many after one that had to wait.
#[derive(Default)]
pub(super) struct Ahead {
    sent: VecDeque<Instant>,
    most: u32,
    fastest: Option<Duration>,
}

impl Ahead {
    fn room(&self) -> bool {
        u32::try_from(self.sent.len()).unwrap_or(u32::MAX) < self.most.max(1)
    }

    pub(super) fn took(&mut self) {
        let Some(sent) = self.sent.pop_front() else {
            return;
        };
        let took = sent.elapsed();
        let fastest = self.fastest.map_or(took, |f| f.min(took));
        self.fastest = Some(fastest);
        self.most = if took <= fastest.saturating_add(QUEUED) {
            self.most.max(1).saturating_add(1).min(MOST_AHEAD)
        } else {
            (self.most / 2).max(1)
        };
    }
}

/// A state on its way.
pub(super) struct Going {
    number: u32,
    file: File,
    total: u64,
    at: u64,
}

/// Where an empty copy begins.
pub(super) struct Start {
    first: u32,
    before: u64,
    /// The list of the files before `first`; none for a copy that begins at the first file.
    list: Option<String>,
}

/// How far the copy is.
#[derive(Default)]
pub(super) enum Begun {
    /// It has no file of the log, and nothing is chosen.
    #[default]
    No,
    /// Its beginning is chosen, and is on the way.
    Starting(Start),
    /// The files from this number on go to it.
    From(u32),
}

/// The state at `path`, open to be sent as that of file `number`. One that is not there, or not yet
/// under one name alone, is looked for again.
fn open_state(path: &Path, number: u32) -> Option<Going> {
    let (file, total) = oa_sealed::open_regular(path).ok()?;
    (total <= MOST_STATE).then_some(Going {
        number,
        file,
        total,
        at: 0,
    })
}

fn state_wire(log: &str, number: u32) -> String {
    Name::State(number).wire(log).unwrap_or_default()
}

impl Session<'_> {
    /// Takes an empty copy to where it can have the log: says where it begins, then sends that state
    /// and the list of the files before it, a piece at a call. Whether to call again at once.
    pub(super) fn begin_copy(&mut self) -> Result<bool, End> {
        if matches!(self.begun, Begun::No) {
            let (start, state) = match self.choose()? {
                Ok(chosen) => chosen,
                Err(why) => {
                    if !std::mem::replace(&mut self.waiting_said, true) {
                        eprintln!("oa-log-link: the copy cannot begin yet: {why}");
                    }
                    return Ok(false);
                }
            };
            self.say(&Message::Begin {
                first: start.first,
                before: start.before,
            })?;
            self.state = state;
            self.begun = Begun::Starting(start);
        }
        if self.state.is_some() {
            return self.state_piece();
        }
        if let Begun::Starting(start) = std::mem::take(&mut self.begun) {
            if let Some(list) = &start.list {
                let wire = Name::Before.wire(self.log).unwrap_or_default();
                self.whole(&wire, list.as_bytes())?;
            }
            self.begun = Begun::From(start.first);
        }
        Ok(true)
    }

    /// The newest state that the copy can begin at, with what goes before its file; why there is none
    /// yet.
    fn choose(&mut self) -> Result<Result<(Start, Option<Going>), String>, End> {
        let before = Name::Before.wire(self.log).unwrap_or_default();
        let held = read_whole(&self.folder.join(before))?.unwrap_or_default();
        let held = String::from_utf8_lossy(&held);
        // The rows of the files that other logs wrote: first, last, digest behind, log.
        let rows: Vec<&str> = held.lines().skip(1).collect();
        let row = rows
            .last()
            .map(|row| row.splitn(4, '\t').collect::<Vec<_>>());
        let own_from = row.as_ref().and_then(|row| row.get(1)?.parse::<u32>().ok());
        let own_from = own_from.map_or(0, |last| last.saturating_add(1));
        // The lengths of the files this log wrote itself.
        let mut lengths = Vec::new();
        for number in own_from.. {
            let wire = Name::Log(number).wire(self.log).unwrap_or_default();
            let Some(length) = self.length(&wire)? else {
                break;
            };
            lengths.push(length);
        }
        let Some(last) = (u32::try_from(lengths.len()).unwrap_or(u32::MAX))
            .checked_sub(1)
            .map(|more| own_from.saturating_add(more))
        else {
            return Ok(Err("no file of it is there yet".into()));
        };
        for number in (own_from.max(1)..=last).rev() {
            let mut path = self.folder.join(state_wire(self.log, number));
            // The state the log began from is where the log before had it until it is brought here.
            if let Some(run) = row.as_ref().and_then(|row| row.get(3)) {
                if number == own_from && !path.exists() {
                    path = PathBuf::from(state_wire(run, number));
                }
            }
            let Some(state) = open_state(&path, number) else {
                continue;
            };
            let Some(behind) = self.behind(number, number > own_from)? else {
                continue;
            };
            let mut list = format!("{LIST}\n");
            rows.iter().for_each(|row| list += &format!("{row}\n"));
            if own_from < number {
                let log = std::path::absolute(self.folder.join(self.log))
                    .map_err(|e| End::Again(format!("the path of the log: {e}")))?;
                let log = log.to_str().filter(|log| !log.contains('\n'));
                let log = log.ok_or_else(|| {
                    End::Never("the log's path is not a line of UTF-8".to_owned())
                })?;
                let behind = oa_sha256::to_hex(&behind);
                list += &format!("{own_from}\t{}\t{behind}\t{log}\n", number - 1);
            }
            let own = usize::try_from(number - own_from).unwrap_or(usize::MAX);
            let start = Start {
                first: number,
                before: lengths.iter().take(own).sum(),
                list: Some(list),
            };
            return Ok(Ok((start, Some(state))));
        }
        if own_from > 0 {
            return Ok(Err("no state of it can be read yet".into()));
        }
        let start = Start {
            first: 0,
            before: 0,
            list: None,
        };
        Ok(Ok((start, None)))
    }

    /// The digest of the record behind which file `number` begins, from its header. With `whole`, only
    /// once the file before ends in that record, so that its length is its last.
    fn behind(&mut self, number: u32, whole: bool) -> Result<Option<[u8; 32]>, End> {
        let read = |session: &mut Self, number, end: Option<u64>| -> Result<_, End> {
            let wire = Name::Log(number).wire(session.log).unwrap_or_default();
            let length = session.length(&wire)?;
            let end = end.or(length).filter(|end| length >= Some(*end));
            let mut digest = [0; 32];
            let Some((file, at)) = session
                .open
                .get(&wire)
                .zip(end.and_then(|e| e.checked_sub(32)))
            else {
                return Ok(None);
            };
            let failed = |e: io::Error| End::Again(format!("{wire}: {e}"));
            file.read_exact_at(&mut digest, at).map_err(failed)?;
            Ok(Some(digest))
        };
        // The header ends in that digest.
        let behind = read(self, number, Some(names::HEADER_BYTES))?;
        if whole && read(self, number - 1, None)? != behind {
            return Ok(None);
        }
        Ok(behind)
    }

    /// The next piece of the state on the way, unless as many are in the link as may be. Whether it
    /// went.
    fn state_piece(&mut self) -> Result<bool, End> {
        let room = self.ahead.room();
        let Some(going) = self.state.as_mut().filter(|_| room) else {
            return Ok(false);
        };
        let most = u64::try_from(self.options.chunk).map_or(PIECE, |chunk| chunk.min(PIECE));
        let size = usize::try_from(most.min(going.total - going.at)).unwrap_or(0);
        let mut bytes = vec![0; size];
        let failed = |e: io::Error| End::Again(format!("a state: {e}"));
        going
            .file
            .read_exact_at(&mut bytes, going.at)
            .map_err(failed)?;
        let (number, total, offset) = (going.number, going.total, going.at);
        going.at = going
            .at
            .saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
        if going.at >= total {
            self.state = None;
            self.state_sent = number;
        }
        self.say(&Message::Whole {
            name: state_wire(self.log, number),
            total,
            offset,
            bytes,
        })?;
        self.ahead.sent.push_back(Instant::now());
        Ok(true)
    }

    /// One piece of the newest state the copy has not, of the `files` files of the log from `first`
    /// on. It is called when no byte of the log waits. Whether to call again at once.
    pub(super) fn later_state(&mut self, first: u32, files: usize) -> Result<bool, End> {
        if self.state.is_none() {
            let files = u32::try_from(files).unwrap_or(u32::MAX);
            let end = first.saturating_add(files);
            let next = self.state_sent.saturating_add(1).max(first).max(1);
            self.state = (next..end).rev().find_map(|number| {
                open_state(&self.folder.join(state_wire(self.log, number)), number)
            });
        }
        self.state_piece()
    }
}

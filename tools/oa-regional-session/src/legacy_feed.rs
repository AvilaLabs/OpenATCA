//! The file of legacy statements (`--legacy`, OA-MIG-505), read as it grows on the thread a
//! watched folder is read on ([`crate::weather_watch`]). A statement is a line
//! `LEGACY <sector> <second> <rows>`, that many lines
//! `<callsign> <code|-> <owner> <handoff to|-> <altitude|->`, and a line `END`. It is taken whole
//! or not at all. Only what the file gave is logged, so a replay never opens it.

use std::collections::BTreeMap;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;

use oa_flight::{Alt, ALT_BLOCK, ALT_NONE, ALT_SIMPLE, ALT_VFR, ALT_VFR_ON_TOP_PLUS};
use oa_sector_plan::{SectorId, MAX_SECTORS};

use crate::sectors::legacy::{Row, Statement, Why, MAX_ROWS};
use crate::sectors::{parse_name, SectorRequest};
use crate::weather_watch::Watch;

/// The most bytes of a line, and the most bytes read at one cutoff; the rest is read at the next.
const MAX_LINE: usize = 96;
const MAX_A_LOOK: usize = 256 * 1024;

pub(crate) type LegacyWatch = Watch<SectorRequest>;

/// Watches the file at `path`.
pub(crate) fn watch(path: PathBuf, wait: bool) -> LegacyWatch {
    let mut reader = Reader::new(path);
    let stopped = SectorRequest::LegacyRefused {
        why: Why::Stopped,
        line: 0,
    };
    Watch::spawn("oa-legacy-reader", move |at| reader.look(at), stopped, wait)
}

/// The statement being read: its first line, the rows it says it has and those it has given.
struct Open {
    line: u32,
    count: usize,
    statement: Statement,
}

struct Reader {
    path: PathBuf,
    offset: u64,
    /// The bytes of a line whose end is not yet written.
    partial: Vec<u8>,
    line: u32,
    open: Option<Open>,
    /// After a refusal: the lines of that statement are passed over.
    passing: bool,
    /// The second of the newest statement taken of each sector.
    newest: BTreeMap<SectorId, i64>,
    unreadable: bool,
}

impl Reader {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            partial: Vec::new(),
            line: 0,
            open: None,
            passing: false,
            newest: BTreeMap::new(),
            unreadable: false,
        }
    }

    /// What the file has gained since the last look, judged at the cutoff at `receipt_ns`.
    fn look(&mut self, receipt_ns: i64) -> Vec<SectorRequest> {
        let mut out = Vec::new();
        match self.gained(&mut out) {
            Ok(bytes) => {
                self.unreadable = false;
                self.take(&bytes, receipt_ns / 1_000_000_000, &mut out);
            }
            // Said once, until it can be read again.
            Err(()) if !self.unreadable => {
                self.unreadable = true;
                self.refuse(Why::Unreadable, self.line, &mut out);
            }
            Err(()) => {}
        }
        out
    }

    fn gained(&mut self, out: &mut Vec<SectorRequest>) -> Result<Vec<u8>, ()> {
        let (mut file, length) = oa_sealed::open_regular(&self.path).map_err(|_| ())?;
        if length < self.offset {
            self.refuse(Why::Shortened, self.line, out);
            (self.offset, self.line, self.open) = (0, 0, None);
            self.partial.clear();
        }
        file.seek(SeekFrom::Start(self.offset)).map_err(|_| ())?;
        let mut bytes = Vec::new();
        let most = u64::try_from(MAX_A_LOOK).map_err(|_| ())?;
        file.take(most).read_to_end(&mut bytes).map_err(|_| ())?;
        let read = u64::try_from(bytes.len()).map_err(|_| ())?;
        self.offset = self.offset.saturating_add(read);
        Ok(bytes)
    }

    fn take(&mut self, bytes: &[u8], at_s: i64, out: &mut Vec<SectorRequest>) {
        for &byte in bytes {
            if byte != b'\n' {
                // One byte over the limit is kept, so the line is known to be too long.
                if self.partial.len() <= MAX_LINE {
                    self.partial.push(byte);
                }
                continue;
            }
            self.line = self.line.saturating_add(1);
            let line = std::mem::take(&mut self.partial);
            if line.len() > MAX_LINE {
                self.give_up(Why::LineTooLong, out);
                continue;
            }
            match std::str::from_utf8(&line) {
                Ok(text) => self.read_line(text.trim_end_matches('\r'), at_s, out),
                Err(_) => self.give_up(Why::BadRow, out),
            }
        }
    }

    fn refuse(&mut self, why: Why, line: u32, out: &mut Vec<SectorRequest>) {
        out.push(SectorRequest::LegacyRefused { why, line });
    }

    /// Refuses the statement being read, once, and passes over the rest of it.
    fn give_up(&mut self, why: Why, out: &mut Vec<SectorRequest>) {
        let line = self.line;
        if self.open.take().is_some() || !self.passing {
            self.refuse(why, line, out);
        }
        self.passing = true;
    }

    fn read_line(&mut self, text: &str, at_s: i64, out: &mut Vec<SectorRequest>) {
        let words: Vec<&str> = text.split_ascii_whitespace().collect();
        match words.as_slice() {
            ["LEGACY", sector, second, count] => {
                if let Some(cut) = self.open.take() {
                    self.refuse(Why::CutShort, cut.line, out);
                }
                self.passing = false;
                let header = parse_name(sector)
                    .ok()
                    .zip(second.parse::<i64>().ok())
                    .zip(count.parse::<usize>().ok());
                match header {
                    None => self.give_up(Why::BadHeader, out),
                    Some((_, count)) if count > MAX_ROWS => self.give_up(Why::TooManyRows, out),
                    Some(((sector, second), count)) => {
                        let statement = Statement {
                            sector,
                            second,
                            rows: Vec::with_capacity(count),
                        };
                        self.open = Some(Open {
                            line: self.line,
                            count,
                            statement,
                        });
                    }
                }
            }
            ["END"] => self.close(at_s, out),
            _ if self.passing => {}
            _ => match (self.open.as_mut(), parse_row(&words)) {
                (Some(open), Some(row)) if open.statement.rows.len() < open.count => {
                    open.statement.rows.push(row);
                }
                (Some(_), Some(_)) => self.give_up(Why::TooManyRows, out),
                _ => self.give_up(Why::BadRow, out),
            },
        }
    }

    /// The end mark: the statement is taken if it is whole, in order and not from ahead.
    fn close(&mut self, at_s: i64, out: &mut Vec<SectorRequest>) {
        let passed = std::mem::replace(&mut self.passing, false);
        let Some(open) = self.open.take() else {
            if !passed {
                self.refuse(Why::CutShort, self.line, out);
            }
            return;
        };
        let statement = open.statement;
        let newest = self.newest.get(&statement.sector);
        let why = if statement.rows.len() != open.count {
            Some(Why::CutShort)
        } else if statement.second > at_s {
            Some(Why::Ahead)
        } else if newest.is_some_and(|second| statement.second <= *second) {
            Some(Why::OutOfOrder)
        } else {
            None
        };
        match why {
            Some(why) => self.refuse(why, open.line, out),
            None => {
                if self.newest.len() < MAX_SECTORS || newest.is_some() {
                    self.newest.insert(statement.sector, statement.second);
                }
                out.push(SectorRequest::Legacy(statement));
            }
        }
    }
}

fn parse_row(words: &[&str]) -> Option<Row> {
    let &[callsign, code, owner, handoff, altitude] = words else {
        return None;
    };
    let unit = |word: &str| match word {
        "-" => Some([0; 8]),
        word => parse_name(word).ok(),
    };
    let code = match code {
        "-" => 0,
        word if word.len() == 4 => u16::from_str_radix(word, 8).ok()?,
        _ => return None,
    };
    Some(Row {
        callsign: parse_name(callsign).ok()?,
        code,
        owner: unit(owner)?,
        handoff_to: unit(handoff)?,
        assigned: parse_altitude(altitude)?,
    })
}

/// `-`, feet, `VFR`, `VFR/<feet>` for VFR on top, or `<feet>B<feet>` for a block.
fn parse_altitude(word: &str) -> Option<Alt> {
    let feet = |word: &str| word.parse::<i32>().ok();
    let (form, a_ft, b_ft) = match word {
        "-" => (ALT_NONE, 0, 0),
        "VFR" => (ALT_VFR, 0, 0),
        word => match (word.strip_prefix("VFR/"), word.split_once('B')) {
            (Some(plus), _) => (ALT_VFR_ON_TOP_PLUS, feet(plus)?, 0),
            (None, Some((low, high))) => (ALT_BLOCK, feet(low)?, feet(high)?),
            (None, None) => (ALT_SIMPLE, feet(word)?, 0),
        },
    };
    Some(Alt { form, a_ft, b_ft })
}

#[cfg(test)]
#[path = "legacy_feed_tests.rs"]
mod tests;

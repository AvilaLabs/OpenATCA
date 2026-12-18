//! The recorded scenarios: a manifest and the frames it names.
//!
//! A manifest is a text file, `NAME.scenario`, one `key: value` for each line; a line that is
//! empty or starts with `#` is skipped:
//!
//! ```text
//! name: entry_round_trip
//! exercises: what the scenario is for, in one line
//! frame: entry_round_trip_1.hex
//! enter: seq=7 kind=2 position=1 principal=ALICE args=u32:10597059
//! frame: entry_round_trip_2.hex answers-entry
//! frame: unknown_required.hex refused-version
//! wait: 4999ms
//! ```
//!
//! `frame` names a hex file (any whitespace between the digits) holding one encoded frame, and may
//! end with `answers-entry` (the kit writes the sequence of the request the display sent into the
//! entry results of the frame before it sends it) or `refused-version` (the display must refuse
//! the frame with the version message). `enter` makes a controller entry at the display; its args
//! are comma separated, `u8:`, `u32:`, `i32:`, `u64:`, `name:` or `text:` and a value. `wait` lets the kit's
//! clock run on by that many milliseconds with no frame, and then asks the display what it shows
//! of the silence (`wait: 0ms` only asks); a frame or an entry is at the clock's reading.

use oa_display_interface as dif;
use std::fmt;
use std::path::{Path, PathBuf};

/// One step of a scenario.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A frame is handed to the display.
    Frame {
        /// The file the frame was read from, for the output.
        file: String,
        bytes: Vec<u8>,
        /// The frame's entry results answer the request the display last sent.
        answers_entry: bool,
        /// The display must refuse the frame with the version message.
        refused_version: bool,
    },
    /// The controller makes an entry at the display.
    Enter(dif::EntryRequest),
    /// The kit's clock runs on by this many nanoseconds with no frame, and the display is asked
    /// what it shows of the silence.
    Wait(u64),
}

/// A scenario: what it exercises and the steps in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scenario {
    pub name: String,
    pub exercises: String,
    pub steps: Vec<Step>,
}

/// Why a scenario could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScenarioError(pub String);

impl fmt::Display for ScenarioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn fail<T>(path: &Path, why: impl fmt::Display) -> Result<T, ScenarioError> {
    Err(ScenarioError(format!("{}: {why}", path.display())))
}

/// The bytes of a hex file: every hex digit in it, two to a byte.
pub fn parse_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| {
            char::from(b)
                .to_digit(16)
                .and_then(|d| u8::try_from(d).ok())
        })
        .collect::<Option<_>>()?;
    if digits.len() % 2 != 0 {
        return None;
    }
    Some(
        digits
            .chunks(2)
            .map(|pair| pair.iter().fold(0u8, |acc, d| (acc << 4) | d))
            .collect(),
    )
}

fn parse_arg(text: &str) -> Option<dif::Arg> {
    let (kind, value) = text.split_once(':')?;
    Some(match kind {
        "u8" => dif::Arg::U8(value.parse().ok()?),
        "u32" => dif::Arg::U32(value.parse().ok()?),
        "i32" => dif::Arg::I32(value.parse().ok()?),
        "u64" => dif::Arg::U64(value.parse().ok()?),
        "name" => dif::Arg::Name(name_of(value)?),
        "text" => {
            let mut t = dif::Text::EMPTY;
            t.set(value);
            dif::Arg::Text(t)
        }
        _ => return None,
    })
}

fn name_of(value: &str) -> Option<[u8; 8]> {
    if value.len() > 8 || !value.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return None;
    }
    let mut name = [0u8; 8];
    for (to, from) in name.iter_mut().zip(value.bytes()) {
        *to = from;
    }
    Some(name)
}

fn parse_enter(text: &str) -> Option<dif::EntryRequest> {
    let mut request = dif::EntryRequest {
        display_seq: 0,
        kind: 0,
        flags: 0,
        position: 0,
        principal: [0; 8],
        args: Vec::new(),
    };
    for part in text.split_whitespace() {
        let (key, value) = part.split_once('=')?;
        match key {
            "seq" => request.display_seq = value.parse().ok()?,
            "kind" => request.kind = value.parse().ok()?,
            "flags" => request.flags = value.parse().ok()?,
            "position" => request.position = value.parse().ok()?,
            "principal" => request.principal = name_of(value)?,
            "args" => {
                request.args = value
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(parse_arg)
                    .collect::<Option<_>>()?;
            }
            _ => return None,
        }
    }
    Some(request)
}

/// The nanoseconds of `4999ms`: whole milliseconds, with the unit.
fn parse_wait(text: &str) -> Option<u64> {
    text.strip_suffix("ms")?
        .trim()
        .parse::<u64>()
        .ok()?
        .checked_mul(1_000_000)
}

/// Reads the scenario in the manifest `path`; its frame files are read from the same directory.
pub fn load(path: &Path) -> Result<Scenario, ScenarioError> {
    // seal-allow: reads a scenario manifest the caller names; scenarios are synthetic and hold no data.
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => return fail(path, e),
    };
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut scenario = Scenario {
        name: String::new(),
        exercises: String::new(),
        steps: Vec::new(),
    };
    for (at, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return fail(path, format!("line {}: no key", at + 1));
        };
        let value = value.trim();
        match key.trim() {
            "name" => scenario.name = value.to_owned(),
            "exercises" => scenario.exercises = value.to_owned(),
            "frame" => {
                let mut words = value.split_whitespace();
                let file = words.next().unwrap_or("");
                let (mut answers_entry, mut refused_version) = (false, false);
                for word in words {
                    match word {
                        "answers-entry" => answers_entry = true,
                        "refused-version" => refused_version = true,
                        other => {
                            return fail(path, format!("line {}: unknown flag {other}", at + 1))
                        }
                    }
                }
                let frame_path = dir.join(file);
                // seal-allow: reads a recorded synthetic frame named by the manifest; no data.
                let bytes = match std::fs::read_to_string(&frame_path)
                    .map_err(|e| e.to_string())
                    .and_then(|t| parse_hex(&t).ok_or_else(|| "not hex".to_owned()))
                {
                    Ok(bytes) => bytes,
                    Err(e) => return fail(&frame_path, e),
                };
                scenario.steps.push(Step::Frame {
                    file: file.to_owned(),
                    bytes,
                    answers_entry,
                    refused_version,
                });
            }
            "wait" => match parse_wait(value) {
                Some(ns) => scenario.steps.push(Step::Wait(ns)),
                None => return fail(path, format!("line {}: bad wait", at + 1)),
            },
            "enter" => match parse_enter(value) {
                Some(request) => scenario.steps.push(Step::Enter(request)),
                None => return fail(path, format!("line {}: bad entry", at + 1)),
            },
            other => return fail(path, format!("line {}: unknown key {other}", at + 1)),
        }
    }
    if scenario.name.is_empty() {
        return fail(path, "no name");
    }
    if scenario.exercises.is_empty() {
        return fail(path, "no exercises line");
    }
    if !scenario
        .steps
        .iter()
        .any(|s| matches!(s, Step::Frame { .. }))
    {
        return fail(path, "no frame");
    }
    Ok(scenario)
}

/// Every scenario of a directory, in the order of their file names.
pub fn load_dir(dir: &Path) -> Result<Vec<Scenario>, ScenarioError> {
    // seal-allow: lists a directory of synthetic scenarios the caller names; no data.
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => return fail(dir, e),
    };
    let mut manifests: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "scenario"))
        .collect();
    manifests.sort();
    if manifests.is_empty() {
        return fail(dir, "no .scenario file");
    }
    manifests.iter().map(|p| load(p)).collect()
}

//! The shell's reading of the host's power (row w5-13, OA-REG-121, `docs/design/POWER_SHED.md`).
//! Shell (RULESET B1, B3, B7): it reads files, and tells the engine only through a `Power` record
//! of the input log, written before the cutoff whose frame first shows the change.
//!
//! The source is a directory in the layout of Linux's `/sys/class/power_supply`: one directory
//! for each supply, each with a `type` file. An entry of type `Mains` or `UPS` with an `online`
//! file says whether the host has mains: it has while any such entry is online. An entry of type
//! `Battery` or `UPS` gives the runtime left, from `time_to_empty_now` (seconds), or from
//! `energy_now` over `power_now` (the same unit of time on both, micro-watt-hours over micro-watts).
//! A directory with no mains entry at all means mains, with no status: a desktop reports none, and
//! a log written on one is the bytes it always was.

use std::path::{Path, PathBuf};

use crate::frame_work::Power;

/// Where the host's supplies are.
pub const DEFAULT_DIR: &str = "/sys/class/power_supply";

/// The most supplies read from one directory: a host has a few, and a directory with more is not
/// a power supply directory.
const MAX_ENTRIES: usize = 32;

/// The most bytes read from any one of the files: each holds a word or a number.
const MAX_FILE_BYTES: u64 = 64;

/// The power the host reports now, or `None` when the directory holds no mains entry (mains, with
/// no status). The runtime left is rounded down to whole minutes (a bare figure under a minute is
/// 1), so a record is written when the minute changes and not at every second of a draining battery.
#[must_use]
pub fn read_power(dir: &Path) -> Option<Power> {
    let mut mains_entries = 0u32;
    let mut online = false;
    let mut left: Option<u64> = None;
    // seal-allow: lists the host's power supplies, a fixed Linux directory that holds no data file
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten().take(MAX_ENTRIES) {
        let path = entry.path();
        let Some(kind) = read_word(&path.join("type")) else {
            continue;
        };
        if kind == "Mains" || kind == "UPS" {
            if let Some(value) = read_word(&path.join("online")) {
                mains_entries += 1;
                online |= value == "1";
            }
        }
        if kind == "Battery" || kind == "UPS" {
            left = left.or_else(|| runtime_left_s(&path));
        }
    }
    if mains_entries == 0 {
        return None;
    }
    Some(Power {
        on_mains: online,
        runtime_left_s: if online {
            0
        } else {
            minute_bucket(left.unwrap_or(0))
        },
    })
}

/// Seconds left to empty a supply says, by its own figure or by its energy over its power draw.
fn runtime_left_s(path: &Path) -> Option<u64> {
    if let Some(seconds) = read_number(&path.join("time_to_empty_now")) {
        if seconds > 0 {
            return Some(seconds);
        }
    }
    let energy = read_number(&path.join("energy_now"))?;
    let power = read_number(&path.join("power_now"))?;
    if power == 0 {
        return None;
    }
    // Micro-watt-hours over micro-watts is hours; 3,600 seconds an hour.
    Some(energy.saturating_mul(3_600) / power)
}

/// Whole minutes in seconds, and 1 for a figure under a minute (0 is "the host does not say").
fn minute_bucket(seconds: u64) -> u32 {
    match seconds {
        0 => 0,
        1..=59 => 1,
        _ => u32::try_from(seconds / 60 * 60).unwrap_or(u32::MAX),
    }
}

/// The first word of a small file, trimmed.
fn read_word(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    oa_sealed::open(path)
        .ok()?
        .take(MAX_FILE_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text.trim().to_owned())
}

/// A whole number in a small file.
fn read_number(path: &Path) -> Option<u64> {
    read_word(path)?.parse().ok()
}

/// What the shell watches: the directory, and the power the engine was last told.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug)]
pub struct PowerWatch {
    dir: PathBuf,
    told: Power,
}

impl PowerWatch {
    /// A watch on `dir`; the engine starts on mains, so mains is what it has been told.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            told: crate::frame_work::MAINS,
        }
    }

    /// The record to write before the next cutoff, when the power the directory reports differs
    /// from what the engine was last told: a mains loss or return, or the minutes left changing.
    /// None when nothing changed, and while the directory reports no mains entry at all.
    pub fn before_cutoff(&mut self) -> Option<Power> {
        let now = read_power(&self.dir)?;
        if now == self.told {
            return None;
        }
        self.told = now;
        Some(now)
    }
}

#[cfg(test)]
#[path = "power_status_tests.rs"]
mod tests;

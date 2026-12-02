//! The facility's beacon (Mode 3/A) code bank: discrete codes handed to flights and taken back
//! when the flight ends. Core (pure).
//!
//! A bank is adaptation data: a list of code ranges, parsed once ([`bank_parse`]). Everything is
//! fixed at construction: the table of holders never grows, and a request the bank cannot meet is
//! refused and counted, never met with a code that is not free. A code is never issued when it is
//! held by a flight, is one of the [`SPECIAL_CODES`], or is not discrete (the last two digits are
//! 00, a block code).
//!
//! Source for the code rules: none of the repository's references states the National Beacon Code
//! Allocation Plan (FAA Order JO 7110.66 is not among `refs/`), so every value below that is not
//! one of the five codes the task names is a GUESS, and each guess only shrinks the set of codes
//! that may be issued.

use crate::table::{flight_get, flight_is_live};
use crate::types::{FlightKey, FlightTable};
use alloc::vec::Vec;

/// The largest code, octal 7777.
pub const CODE_MAX: u16 = 0o7777;
/// Most ranges a bank takes.
pub const MAX_RANGES: usize = 64;
/// Codes never issued. 7500, 7600, 7700, 1200 and 0000 are the five the task names. GUESS: the
/// rest (1202 glider, 1255 firefighting, 1276 air defence identification zone, 1277 search and
/// rescue, 7000 VFR in Europe, 7400 lost-link unmanned aircraft, 7777 military intercept), from
/// memory of JO 7110.66, unchecked against the order.
pub const SPECIAL_CODES: [u16; 12] = [
    0o7500, 0o7600, 0o7700, 0o1200, 0o0000, 0o1202, 0o1255, 0o1276, 0o1277, 0o7000, 0o7400, 0o7777,
];
/// The synthetic bank of tests and the demo (GUESS: not a real facility's allocation): two
/// ranges of 0o100 codes each.
pub const SYNTHETIC_BANK: &str =
    "# synthetic bank, not a facility's allocation\nRANGE 4001 4077\nRANGE 4101 4177\n";

const WORDS: usize = 64;

/// Why a bank text was refused; the text names the line's problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BankError {
    /// A line that is not blank, a comment (`#`) or `RANGE lo hi`.
    BadLine(usize),
    /// A code that is not four octal digits.
    BadCode(usize),
    /// A range whose low code is above its high code.
    Reversed(usize),
    /// More than [`MAX_RANGES`] ranges.
    TooManyRanges,
    /// No code in the bank can be issued.
    Empty,
}

/// Why a code was not given. Every refusal is counted in [`BankStats`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BankRefusal {
    /// Every issuable code is held.
    Exhausted,
    /// The flight is not in the table or has ended.
    NoLiveFlight,
}

/// Counts of a bank. A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BankStats {
    pub assigned: u64,
    pub returned: u64,
    pub refused_exhausted: u64,
    pub refused_no_live_flight: u64,
}

/// The bank: which codes may be issued, which are held, and by whom. A7.2: cold struct (one per
/// facility), size guard waived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBank {
    issuable: [u64; WORDS],
    held: [u64; WORDS],
    n_issuable: u16,
    holders: Vec<(FlightKey, u16)>,
    cursor: u16,
    pub stats: BankStats,
}

/// True when `code` is a discrete code that may be issued by any bank: in range, not one of
/// [`SPECIAL_CODES`], and not a block code (last two digits 00).
pub fn code_is_discrete(code: u16) -> bool {
    code <= CODE_MAX && code & 0o77 != 0 && !SPECIAL_CODES.contains(&code)
}

fn bit(words: &[u64; WORDS], code: u16) -> bool {
    words
        .get(usize::from(code >> 6))
        .is_some_and(|w| w >> (code & 63) & 1 != 0)
}

fn set_bit(words: &mut [u64; WORDS], code: u16, on: bool) {
    if let Some(w) = words.get_mut(usize::from(code >> 6)) {
        if on {
            *w |= 1 << (code & 63);
        } else {
            *w &= !(1 << (code & 63));
        }
    }
}

fn octal4(text: &str) -> Option<u16> {
    if text.len() != 4 || !text.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return None;
    }
    u16::from_str_radix(text, 8).ok()
}

/// Parses a bank: one `RANGE <lo> <hi>` per line, codes four octal digits, both ends included;
/// blank lines and `#` comments are skipped. Codes in a range that may not be issued are left
/// out, not refused, so a facility can state its whole block.
pub fn bank_parse(text: &str) -> Result<CodeBank, BankError> {
    let mut issuable = [0u64; WORDS];
    let mut ranges = 0usize;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some("RANGE"), Some(lo), Some(hi), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(BankError::BadLine(n + 1));
        };
        let (Some(lo), Some(hi)) = (octal4(lo), octal4(hi)) else {
            return Err(BankError::BadCode(n + 1));
        };
        if lo > hi {
            return Err(BankError::Reversed(n + 1));
        }
        ranges += 1;
        if ranges > MAX_RANGES {
            return Err(BankError::TooManyRanges);
        }
        for c in lo..=hi {
            if code_is_discrete(c) {
                set_bit(&mut issuable, c, true);
            }
        }
    }
    let n_issuable = issuable.iter().map(|w| w.count_ones()).sum::<u32>();
    if n_issuable == 0 {
        return Err(BankError::Empty);
    }
    Ok(CodeBank {
        issuable,
        held: [0; WORDS],
        // At most 4096.
        n_issuable: u16::try_from(n_issuable).unwrap_or(u16::MAX),
        holders: Vec::with_capacity(usize::try_from(n_issuable).unwrap_or(0)),
        cursor: 0,
        stats: BankStats::default(),
    })
}

/// The synthetic bank ([`SYNTHETIC_BANK`]).
pub fn bank_synthetic() -> CodeBank {
    // The constant parses; an impossible failure is an empty-bank refusal, not a panic.
    bank_parse(SYNTHETIC_BANK).unwrap_or(CodeBank {
        issuable: [0; WORDS],
        held: [0; WORDS],
        n_issuable: 0,
        holders: Vec::new(),
        cursor: 0,
        stats: BankStats::default(),
    })
}

/// Codes the bank may issue, held or not.
pub fn bank_size(b: &CodeBank) -> usize {
    usize::from(b.n_issuable)
}

/// Codes held now.
pub fn bank_held(b: &CodeBank) -> usize {
    b.holders.len()
}

/// The code held by `key`, if any.
pub fn bank_code_of(b: &CodeBank, key: &FlightKey) -> Option<u16> {
    b.holders.iter().find(|h| h.0 == *key).map(|h| h.1)
}

/// Gives the live flight `key` a code: the first free one after the last one issued, so a code
/// that has just come back is the last to be reused. A flight that already holds a code gets the
/// same one. A flight that is not in `t`, or has ended, is refused, and so is a full bank; both
/// are counted.
pub fn bank_assign(b: &mut CodeBank, t: &FlightTable, key: &FlightKey) -> Result<u16, BankRefusal> {
    if !flight_get(t, key).is_some_and(|f| flight_is_live(&f)) {
        b.stats.refused_no_live_flight = b.stats.refused_no_live_flight.saturating_add(1);
        return Err(BankRefusal::NoLiveFlight);
    }
    if let Some(c) = bank_code_of(b, key) {
        return Ok(c);
    }
    let start = b.cursor;
    let mut c = start;
    loop {
        c = if c >= CODE_MAX { 0 } else { c + 1 };
        if bit(&b.issuable, c) && !bit(&b.held, c) {
            set_bit(&mut b.held, c, true);
            b.holders.push((*key, c));
            b.cursor = c;
            b.stats.assigned = b.stats.assigned.saturating_add(1);
            return Ok(c);
        }
        if c == start {
            b.stats.refused_exhausted = b.stats.refused_exhausted.saturating_add(1);
            return Err(BankRefusal::Exhausted);
        }
    }
}

/// Takes back the code of `key`; false when it held none.
pub fn bank_release(b: &mut CodeBank, key: &FlightKey) -> bool {
    let Some(at) = b.holders.iter().position(|h| h.0 == *key) else {
        return false;
    };
    let (_, c) = b.holders.swap_remove(at);
    set_bit(&mut b.held, c, false);
    b.stats.returned = b.stats.returned.saturating_add(1);
    true
}

/// Takes back the code of every flight that has left `t` or ended (completed or cancelled), and
/// returns how many. The driver calls it after it removes or sweeps flights.
pub fn bank_sync(b: &mut CodeBank, t: &FlightTable) -> u32 {
    let mut n = 0u32;
    let mut i = 0usize;
    while let Some(&(key, c)) = b.holders.get(i) {
        if flight_get(t, &key).is_some_and(|f| flight_is_live(&f)) {
            i += 1;
        } else {
            b.holders.swap_remove(i);
            set_bit(&mut b.held, c, false);
            b.stats.returned = b.stats.returned.saturating_add(1);
            n = n.saturating_add(1);
        }
    }
    n
}

/// Audits the bank: every holder holds an issuable code once, and the held set is exactly the
/// holders' codes.
pub fn bank_check(b: &CodeBank) -> bool {
    let mut seen = [0u64; WORDS];
    for &(_, c) in &b.holders {
        if !bit(&b.issuable, c) || bit(&seen, c) || !bit(&b.held, c) {
            return false;
        }
        set_bit(&mut seen, c, true);
    }
    seen == b.held
}

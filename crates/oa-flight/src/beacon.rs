//! The facility's beacon (Mode 3/A) code bank: discrete codes handed to flights and taken back
//! when the flight ends. Core (pure).
//!
//! A bank is adaptation data: a list of code ranges, parsed once ([`bank_parse`]). Everything is
//! fixed at construction: the table of holders never grows, and a request the bank cannot meet is
//! refused and counted, never met with a code that is not free. A code is never issued when it is
//! held by a flight, is in a reserved range ([`RESERVED_RANGES`]), or is not discrete (the last two digits are
//! 00, a block code).
//!
//! Source for the code rules: FAA Order JO 7110.66H, National Beacon Code Allocation Plan
//! (effective 05/06/2024). Codes ending in 00 are non-discrete (Appendix C, 2.e: 64 codes); the
//! other 4,032 are discrete (2.f). 0000 must never be assigned by ATC (body, para 8). Reserved and
//! special codes are Appendix A, Table A-1 ([`RESERVED_RANGES`]). The allocation to a facility is
//! adaptation data (JO 7110.65BB 5-2-1: the computer assigns only discrete codes unless every
//! discrete code allocated to the facility is in use).

use crate::table::{flight_get, flight_is_flying, flight_is_live};
use crate::types::{FlightKey, FlightTable};
use alloc::vec::Vec;

/// The largest code, octal 7777.
pub const CODE_MAX: u16 = 0o7777;
/// Most ranges a bank takes.
pub const MAX_RANGES: usize = 64;
/// Codes never issued, as inclusive ranges, from JO 7110.66H Appendix A, Table A-1 (reserved or
/// special) and body para 8 (0000). The xx00 codes (1000, 4400, 7500 and so on) are also barred as
/// non-discrete, by Appendix C 2.e, whether or not a row lists them.
pub const RESERVED_RANGES: [(u16, u16); 12] = [
    (0o0000, 0o0000), // must never be assigned by ATC (para 8)
    (0o1000, 0o1000), // ADS-B Mode 3A inhibit
    (0o1200, 0o1200), // VFR
    (0o1201, 0o1277), // LA and DC special flight rules areas, gliders, formations, firefighting
    //                   1255, ADIZ 1276, search and rescue 1277, unique-purpose VFR
    (0o4400, 0o4477), // reserved or allocated, incl. weather reconnaissance 4434-4437, balloons 4453
    (0o7400, 0o7400), // unmanned aircraft lost link
    (0o7500, 0o7500), // hijack
    (0o7501, 0o7577), // reserved or allocated
    (0o7600, 0o7600), // communication failure
    (0o7601, 0o7607), // reserved or allocated
    (0o7700, 0o7700), // emergency, reserved internationally
    (0o7701, 0o7707), // reserved or allocated
];
/// 7777 is also reserved or allocated (Table A-1).
const CODE_7777: u16 = 0o7777;

/// True when `code` is in a reserved or special range of Table A-1.
pub fn code_is_reserved(code: u16) -> bool {
    code == CODE_7777
        || RESERVED_RANGES
            .iter()
            .any(|&(lo, hi)| (lo..=hi).contains(&code))
}
/// The synthetic bank of tests and the demo (not a real facility's allocation): two
/// ranges of 0o100 codes each.
pub const SYNTHETIC_BANK: &str =
    "# synthetic bank, not a facility's allocation\nRANGE 4001 4077\nRANGE 4101 4177\n";

pub(crate) const WORDS: usize = 64;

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
    /// The flight is not in the table, has ended, or is dropped and holds no code.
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
    pub(crate) issuable: [u64; WORDS],
    pub(crate) held: [u64; WORDS],
    pub(crate) n_issuable: u16,
    pub(crate) holders: Vec<(FlightKey, u16)>,
    pub(crate) cursor: u16,
    pub stats: BankStats,
}

/// True when `code` is a discrete code that may be issued by any bank: in range, not one of
/// reserved by [`RESERVED_RANGES`], and not non-discrete (last two digits 00, JO 7110.66H App C 2.e).
pub fn code_is_discrete(code: u16) -> bool {
    code <= CODE_MAX && code & 0o77 != 0 && !code_is_reserved(code)
}

fn bit(words: &[u64; WORDS], code: u16) -> bool {
    words
        .get(usize::from(code >> 6))
        .is_some_and(|w| w >> (code & 63) & 1 != 0)
}

pub(crate) fn set_bit(words: &mut [u64; WORDS], code: u16, on: bool) {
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
    // A dropped plan keeps a code it holds and is given none (OA-FLT-089).
    if !flight_get(t, key).is_some_and(|f| flight_is_flying(&f)) {
        b.stats.refused_no_live_flight = b.stats.refused_no_live_flight.saturating_add(1);
        return Err(BankRefusal::NoLiveFlight);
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
    // Backwards, so the entry `swap_remove` moves into a freed place has been looked at already.
    for i in (0..b.holders.len()).rev() {
        let Some(&(key, c)) = b.holders.get(i) else {
            continue;
        };
        if !flight_get(t, &key).is_some_and(|f| flight_is_live(&f)) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_gufi;

    /// A bank whose holders and held codes are exactly the ones given, whether issuable or not.
    fn bank_with(holders: &[(u128, u16)], held: &[u16]) -> CodeBank {
        let mut b = bank_synthetic();
        for &(k, c) in holders {
            b.holders.push((key_gufi(k), c));
        }
        for &c in held {
            set_bit(&mut b.held, c, true);
        }
        b
    }

    // Each fault alone fails the audit: a held code that is not issuable, one code held twice, a
    // holder whose code is not marked held, and a held code with no holder.
    // REQ: OA-FLT-048
    #[test]
    fn the_audit_fails_on_each_fault_alone() {
        let (a, b) = (0o4001, 0o4002);
        assert!(bank_check(&bank_with(&[], &[])));
        assert!(bank_check(&bank_with(&[(1, a), (2, b)], &[a, b])));
        assert!(!bank_check(&bank_with(&[(1, 0o1200)], &[0o1200])));
        assert!(!bank_check(&bank_with(&[(1, a), (2, a)], &[a])));
        assert!(!bank_check(&bank_with(&[(1, a), (2, b)], &[a])));
        assert!(!bank_check(&bank_with(&[(1, a)], &[a, b])));
    }
}

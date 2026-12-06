//! The facility's beacon code bank as a session file (OA-FLT-065). Shell.
//!
//! The file is the bank text `oa_flight::bank_parse` reads. It is read once, bounded, and a
//! refusal names its line and stops the start, so a bank is never partly loaded. The file's
//! SHA-256 is the log's record 28, so a replay is given the same file again. The bank only
//! assigns a code to a live flight: it does not touch association, identity, the tracker or any
//! safety net, and nothing is sent to an aircraft or another system.

use oa_flight::{BankError, CodeBank, FlightKey};

/// The most bytes a bank file may hold: 64 ranges at 16 bytes each with room for comments.
pub const MAX_BANK_BYTES: usize = 2048;

/// A checked bank file: its digest and its text, kept so the bank can be built again.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeBankConfig {
    sha256: [u8; 32],
    len: u16,
    text: [u8; MAX_BANK_BYTES],
}

impl CodeBankConfig {
    /// SHA-256 of the file's bytes.
    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// A fresh bank built from the file; it was checked when the config was made.
    pub fn bank(&self) -> Result<CodeBank, String> {
        let text = self
            .text
            .get(..usize::from(self.len))
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or("code bank text is not held")?;
        oa_flight::bank_parse(text).map_err(error_text)
    }
}

/// Why the file was refused, naming the line where there is one.
fn error_text(error: BankError) -> String {
    match error {
        BankError::BadLine(n) => {
            format!("code bank line {n} is not blank, a # comment or RANGE <lo> <hi>")
        }
        BankError::BadCode(n) => {
            format!("code bank line {n} has a code that is not four octal digits")
        }
        BankError::Reversed(n) => format!("code bank line {n} has a low code above its high code"),
        BankError::TooManyRanges => {
            format!("code bank has more than {} ranges", oa_flight::MAX_RANGES)
        }
        BankError::Empty => "code bank has no code that can be issued".to_owned(),
    }
}

/// Checks the file's bytes: bounded, text, and a bank with at least one issuable code.
pub fn parse_bank_file(bytes: &[u8]) -> Result<CodeBankConfig, String> {
    if bytes.len() > MAX_BANK_BYTES {
        return Err(format!(
            "code bank is {} bytes, over the {MAX_BANK_BYTES} allowed",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "code bank line {} is not UTF-8",
            crate::input::utf8_error_line(bytes, &e)
        )
    })?;
    oa_flight::bank_parse(text).map_err(error_text)?;
    let mut held = [0u8; MAX_BANK_BYTES];
    for (slot, byte) in held.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    Ok(CodeBankConfig {
        sha256: oa_sha256::sha256(bytes),
        len: u16::try_from(bytes.len()).map_err(|_| "code bank length")?,
        text: held,
    })
}

/// What the controller reads of a flight's code: `CODE nnnn`, or `NO CODE` and why.
pub fn code_readout(bank: &CodeBank, key: &FlightKey) -> String {
    match oa_flight::bank_code_of(bank, key) {
        Some(code) => format!("CODE {code:04o}"),
        None if oa_flight::bank_held(bank) >= oa_flight::bank_size(bank) => {
            "NO CODE: EVERY ISSUABLE CODE IS HELD".to_owned()
        }
        None => "NO CODE: NOT GIVEN YET".to_owned(),
    }
}

/// The notice of live flights that hold no code now, when there are any.
pub fn no_code_notice(flights: usize) -> Option<String> {
    let word = if flights == 1 { "FLIGHT" } else { "FLIGHTS" };
    (flights > 0).then(|| format!("NO CODE {flights} {word}"))
}

/// `text` without a trailing ` | NO CODE n FLIGHT` or `... FLIGHTS` (n digits). Text that only
/// contains ` | NO CODE`, as an operator message may, is left whole.
fn without_notice(text: &str) -> &str {
    const LEAD: &str = " | NO CODE ";
    let Some(at) = text.rfind(LEAD) else {
        return text;
    };
    let tail = text.get(at.saturating_add(LEAD.len())..).unwrap_or("");
    let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
    let ends = tail
        .get(digits..)
        .is_some_and(|rest| rest == " FLIGHT" || rest == " FLIGHTS");
    if digits > 0 && ends {
        text.get(..at).unwrap_or(text)
    } else {
        text
    }
}

/// `text` cut to `width` characters with `notice` as its last part, shown once: a notice already
/// in the text, from an earlier count, is taken out first, and the text is cut before the notice,
/// never the notice. Without a notice the text is only cut to `width`.
pub fn with_notice(text: &str, notice: Option<&str>, width: usize) -> String {
    let Some(notice) = notice else {
        return text.chars().take(width).collect();
    };
    let text = without_notice(text);
    let room = width.saturating_sub(notice.len().saturating_add(3));
    let head: String = text.chars().take(room).collect();
    format!("{head} | {notice}")
}

/// The line the run's settings carry for the bank.
pub fn settings_text(config: &CodeBankConfig) -> String {
    format!("code_bank_sha256\t{}\n", oa_sha256::to_hex(&config.sha256))
}

//! The inputs that say how a session keeps its entry records, in a file of their own: the rule the
//! records follow, a record that no one waits for, queued in the outbox, and what the session itself
//! does (OA-REG-077, OA-REG-116, OA-AUDIT-017 to OA-AUDIT-019).
//!
//! A log written before the rule existed has none of them. It is replayed under the rule it ran
//! under ([`EntryRule::Before`]), so it reaches the evidence it was written with.

use crate::input_log::{Applied, Evidence, Outcome};
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::input_log_more::{decode_entry, encode_entry, record_of, EntryLog};
use crate::runtime::{regional_queue_entry, regional_set_entry_rule, RegionalRuntime};
use crate::session_change::{self, SessionChange};

/// The record kind of [`AuditInput::QueueEntry`].
pub(crate) const QUEUE_ENTRY_KIND: u8 = 55;
/// The record kind of [`AuditInput::EntryRule`].
pub(crate) const ENTRY_RULE_KIND: u8 = 56;
/// The one rule a log can name. A log that names another was written by a later program, and is
/// refused.
const RULE_NOW: u8 = 1;

/// Which rule a session's entry records follow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EntryRule {
    /// A session with no chain refuses an entry, and a record the chain does not take is counted on
    /// the strip.
    #[default]
    Now,
    /// The rule of a log with no [`AuditInput::EntryRule`]: an entry is taken with no chain, and
    /// the strip says nothing of a lost record. Only a replay runs under it.
    Before,
}

/// One input about the entry records, in the form it is logged.
// A7.2: cold enum, size guard waived; one per record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditInput {
    /// The entry records from here on follow [`EntryRule::Now`]. Written when a live session
    /// starts, before its first cutoff, and where a session resumed from an older log goes on.
    EntryRule,
    /// One entry record no one waits for (an expired take), queued in the outbox of a session that
    /// defers its records. `RecordEntry` is its form in a session that does not.
    QueueEntry(EntryLog),
    /// The session started or ended, or its terminal was left or taken back.
    Session(SessionChange),
}

pub(crate) fn encode(enc: &mut Enc, input: &AuditInput) -> Result<u8, CodecError> {
    Ok(match input {
        AuditInput::EntryRule => {
            enc.u8(RULE_NOW);
            ENTRY_RULE_KIND
        }
        AuditInput::QueueEntry(entry) => {
            encode_entry(enc, entry)?;
            QUEUE_ENTRY_KIND
        }
        AuditInput::Session(change) => session_change::encode(enc, change)?,
    })
}

/// The input of `kind`, or `None` when the kind is not one of these.
pub(crate) fn decode(dec: &mut Dec<'_>, kind: u8) -> Result<Option<AuditInput>, CodecError> {
    Ok(Some(match kind {
        QUEUE_ENTRY_KIND => AuditInput::QueueEntry(decode_entry(dec)?),
        ENTRY_RULE_KIND => match dec.u8()? {
            RULE_NOW => AuditInput::EntryRule,
            _ => return Err(CodecError::BadValue("entry record rule")),
        },
        session_change::KIND => AuditInput::Session(session_change::decode(dec)?),
        _ => return Ok(None),
    }))
}

pub(crate) fn apply(runtime: &mut RegionalRuntime, input: &AuditInput) -> Applied {
    let evidence = match input {
        AuditInput::EntryRule => {
            regional_set_entry_rule(runtime, EntryRule::Now);
            Evidence::Done(format!("entry record rule {RULE_NOW}"))
        }
        AuditInput::QueueEntry(entry) => match regional_queue_entry(runtime, &record_of(entry)) {
            Ok(()) => Evidence::Done("queued".into()),
            Err(reason) => Evidence::Refused(reason),
        },
        AuditInput::Session(change) => return session_change::apply(runtime, change),
    };
    Applied {
        evidence,
        frame: None,
        outcome: Outcome::None,
    }
}

/// Writes the rule at the start of the log of a live session, before its first cutoff, and the rules
/// the session is judged under. Every program that writes a live log calls this: without it the log
/// replays under the old rule.
pub fn start(
    log: &mut crate::input_log_file::FileLog,
    runtime: &mut RegionalRuntime,
) -> Result<(), String> {
    log.apply_strict(
        runtime,
        &crate::input_log::LogInput::Audit(AuditInput::EntryRule),
    )?;
    crate::session_rules::name_in_log(runtime, log)
}

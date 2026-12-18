//! Signing and verifying a note, behind one narrow trait (shell). The only implementation in
//! this stage is [`Unsigned`], which produces no signature line and verifies none. The real
//! signer comes from the validated cryptographic gateway (docs/NODE_NETWORK.md section 6a); no
//! signature or MAC is made by hand here.

use crate::core::note::{CheckpointBody, Note, NoteError, SignatureLine};
use std::fmt;

/// Why signing or verifying failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: error value on the refusal path
pub enum SignError {
    /// The signer could not produce or check a signature.
    Unavailable,
}

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the signer is unavailable")
    }
}

impl std::error::Error for SignError {}

/// The one trait: sign the text of a checkpoint, and count the signatures of a note that verify.
pub trait NoteSigner {
    /// The signature lines for `text`; none from [`Unsigned`].
    fn sign(&self, text: &str) -> Result<Vec<SignatureLine>, SignError>;
    /// How many of the note's signature lines verify against keys this signer trusts.
    fn verify(&self, note: &Note) -> Result<usize, SignError>;
}

/// The stage-1 signer: no signature lines, and no line it can verify.
#[derive(Clone, Copy, Debug, Default)]
// A7.2: cold struct, size guard waived: no data
pub struct Unsigned;

impl NoteSigner for Unsigned {
    fn sign(&self, _text: &str) -> Result<Vec<SignatureLine>, SignError> {
        Ok(Vec::new())
    }

    fn verify(&self, _note: &Note) -> Result<usize, SignError> {
        Ok(0)
    }
}

/// Whether an unsigned note is accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per verifier
pub enum Policy {
    /// A note with no verified signature is refused.
    Operational,
    /// Rehearsal and test runs: an unsigned note is accepted and says so.
    Rehearsal,
}

/// Why a note was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: error value on the refusal path
pub enum AcceptError {
    Note(NoteError),
    Sign(SignError),
    /// Operational mode and no signature verified.
    Unsigned,
}

/// A note that was accepted: its body and how many signatures verified.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per accepted note
pub struct Accepted {
    pub body: CheckpointBody,
    pub verified: usize,
}

/// The note of a checkpoint body, signed by `signer`.
pub fn publish(body: &CheckpointBody, signer: &dyn NoteSigner) -> Result<Note, AcceptError> {
    let text = body.to_text().map_err(AcceptError::Note)?;
    let signatures = signer.sign(&text).map_err(AcceptError::Sign)?;
    Ok(Note { text, signatures })
}

/// Reads a note and its checkpoint, and refuses it in operational mode when no signature
/// verifies. Signature lines the signer cannot verify do not count, however many there are.
pub fn accept(
    note: &Note,
    signer: &dyn NoteSigner,
    policy: Policy,
) -> Result<Accepted, AcceptError> {
    let body = CheckpointBody::parse(&note.text).map_err(AcceptError::Note)?;
    let verified = signer.verify(note).map_err(AcceptError::Sign)?;
    if policy == Policy::Operational && verified == 0 {
        return Err(AcceptError::Unsigned);
    }
    Ok(Accepted { body, verified })
}

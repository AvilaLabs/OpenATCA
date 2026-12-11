//! The bundle signature check of an import (OA-REG-091), done by a separate program. The signer
//! `oa-bundle-sign` links AWS-LC, which must never be linked into this crate or the safety crates,
//! so an import runs `oa-bundle-sign verify BUNDLE TRUST_FILE` and takes its answer. Shell.
//!
//! The program is named by an explicit path and is never looked for on `PATH`; with no path the
//! verifier refuses every bundle, as [`crate::bundle_signature::NoVerifier`] does. The pinned public
//! keys are the trust file, given by path; its SHA-256 is read before and after the program runs
//! and the check is refused if it changed, and the digest of the file that was used is what the
//! import prints.

use crate::bundle_signature::{BundleSignature, BundleVerifier};
use oa_sha256::{sha256, to_hex};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The largest trust file read for its digest, bytes (the signer's own limit).
pub const MAX_TRUST_FILE_BYTES: usize = 64 * 1024;
/// The most of the program's error text a refusal repeats, bytes.
const MAX_REASON_BYTES: usize = 200;

/// Verifies a bundle by running the signer program on it.
// A7.2: cold struct, size guard waived; one per import.
#[derive(Debug)]
pub struct ProgramVerifier {
    program: Option<PathBuf>,
    trust: Option<PathBuf>,
    bundle: PathBuf,
    trust_sha256: Cell<Option<[u8; 32]>>,
}

impl ProgramVerifier {
    /// A verifier of the bundle in `bundle` against the pinned keys in `trust`, by the program at
    /// `program`. Without the program or the key file every bundle is refused.
    pub fn new(program: Option<&Path>, trust: Option<&Path>, bundle: &Path) -> ProgramVerifier {
        ProgramVerifier {
            program: program.map(Path::to_path_buf),
            trust: trust.map(Path::to_path_buf),
            bundle: bundle.to_path_buf(),
            trust_sha256: Cell::new(None),
        }
    }

    /// The SHA-256 of the trust file the last accepted check used; `None` before one.
    pub fn trust_sha256(&self) -> Option<[u8; 32]> {
        self.trust_sha256.get()
    }

    fn trust_digest(&self, trust: &Path) -> Result<[u8; 32], String> {
        crate::cli::read_guarded(trust, MAX_TRUST_FILE_BYTES)
            .map(|bytes| sha256(&bytes))
            .map_err(|error| format!("trust file {}: {error}", trust.display()))
    }
}

/// The reason line of the signer's error text: its first line, bounded.
fn first_line(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    let line = text.lines().next().unwrap_or("").trim();
    let mut end = line.len().min(MAX_REASON_BYTES);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line.get(..end).unwrap_or("").to_owned()
}

impl BundleVerifier for ProgramVerifier {
    fn verify(&self, _request: &[u8], _signature: &BundleSignature) -> Result<(), String> {
        let Some(program) = &self.program else {
            return Err(
                "no signer program was given (--signer PATH), so no bundle signature can be accepted"
                    .to_owned(),
            );
        };
        // A bare name would be looked for on PATH; a path with a directory part never is.
        if program.components().count() < 2 {
            return Err(format!(
                "the signer program {} has no directory part: it is never looked for on PATH",
                program.display()
            ));
        }
        let Some(trust) = &self.trust else {
            return Err(
                "no pinned key file was given (--trust PATH), so no bundle signature can be accepted"
                    .to_owned(),
            );
        };
        let before = self.trust_digest(trust)?;
        // seal-allow: runs the signer program named by the operator on the bundle and key file the operator gave
        let output = Command::new(program)
            .arg("verify")
            .arg(&self.bundle)
            .arg(trust)
            .env_clear()
            .stdin(Stdio::null())
            .output()
            .map_err(|error| {
                format!(
                    "the signer program {} cannot be run: {error}",
                    program.display()
                )
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            for algorithm in crate::bundle_signature::ALGORITHMS {
                if stderr.contains(&format!("the {algorithm} signature does not verify")) {
                    return Err(format!("the {algorithm} signature does not verify"));
                }
            }
            let status = output
                .status
                .code()
                .map_or_else(|| "a signal".to_owned(), |code| format!("status {code}"));
            return Err(format!(
                "the signer program exited with {status}: {}",
                first_line(&output.stderr)
            ));
        }
        let expected = format!("{}: both signatures verify\n", self.bundle.display());
        if output.stdout != expected.as_bytes() {
            return Err(format!(
                "the signer program's output is not understood (it did not report both signatures valid): {}",
                first_line(&output.stdout)
            ));
        }
        if self.trust_digest(trust)? != before {
            return Err("the trust file changed while the signer program ran".to_owned());
        }
        self.trust_sha256.set(Some(before));
        Ok(())
    }
}

/// The text `import` prints for a bundle it accepted: the verify text and the digest of the pinned
/// public key file that the signatures were checked against.
pub fn imported_text(verified_text: &str, verifier: &ProgramVerifier) -> String {
    match verifier.trust_sha256() {
        Some(digest) => format!("{verified_text}\ntrust_key_sha256\t{}", to_hex(&digest)),
        None => verified_text.to_owned(),
    }
}

#[cfg(test)]
#[path = "bundle_program_tests.rs"]
mod tests;

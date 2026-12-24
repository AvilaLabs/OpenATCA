#![forbid(unsafe_code)]
//! oa-bundle-sig: the signature of a facility bundle (OA-REG-091): the canonical bytes a signer
//! signs, the `MANIFEST.sig` file that carries the signatures, the verifier trait and the check of a
//! signature against a `MANIFEST`. Shell. It reads and writes no file and holds no key, so the
//! session crate and the signing tool, which is built apart, share one format.
//!
//! The cryptography policy (docs/security/CRYPTOGRAPHY_POLICY_DRAFT.md) puts signing in a separate
//! gateway with its keys in the HSM, and asks for two independent signatures over the same bytes,
//! ECDSA P-384 with SHA-384 and ML-DSA-87. This module holds no key and makes no signature: it
//! writes the request a signer is given, reads what the signer returns, and refuses a bundle whose
//! signature the [`BundleVerifier`] does not accept. No verifier exists yet, so [`NoVerifier`]
//! refuses every bundle, and the import command does too until one is made.
//!
//! The request binds the `MANIFEST`'s SHA-256 and length, and the `MANIFEST` binds every other
//! file of the bundle by SHA-256, so the signatures cover the whole bundle.

use oa_sha256::{sha256, to_hex};

/// The file that holds the signatures, beside the `MANIFEST`.
pub const FILE_SIGNATURE: &str = "MANIFEST.sig";
/// The file that holds the canonical bytes to sign, written by the export.
pub const FILE_REQUEST: &str = "MANIFEST.request";
/// The files a bundle may carry beside the ones its `MANIFEST` lists.
pub const SIGNING_FILES: [&str; 2] = [FILE_SIGNATURE, FILE_REQUEST];

const REQUEST_MAGIC: &str = "OpenATCA-Bundle-Manifest-v1";
const SIGNATURE_MAGIC: &str = "OPENATCA-BUNDLE-SIGNATURE-V1";
/// The algorithms, in the order the file lists them.
pub const ALGORITHMS: [&str; 2] = ["ECDSA-P384-SHA384", "ML-DSA-87"];
/// The longest signature file: an ML-DSA-87 signature is 4,627 bytes, 9,254 hex digits.
pub const MAX_SIGNATURE_FILE_BYTES: usize = 16 * 1024;
pub const MAX_REQUEST_BYTES: usize = 256;
const MAX_KEY_ID_BYTES: usize = 64;

/// The canonical bytes a signer signs for a bundle whose `MANIFEST` is `manifest`.
pub fn signing_request(manifest: &[u8]) -> Vec<u8> {
    format!(
        "{REQUEST_MAGIC}\nmanifest_sha256\t{}\nmanifest_bytes\t{}\n",
        to_hex(&sha256(manifest)),
        manifest.len()
    )
    .into_bytes()
}

/// What the signer returned: the key and one signature for each algorithm.
// A7.2: cold struct, size guard waived; one per bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleSignature {
    pub key_id: String,
    /// SHA-256 of the request the signatures were made over.
    pub request_sha256: [u8; 32],
    /// One signature for each of [`ALGORITHMS`], in that order.
    pub signatures: [Vec<u8>; 2],
}

impl BundleSignature {
    /// The text of `MANIFEST.sig`.
    pub fn text(&self) -> String {
        let mut text = format!(
            "{SIGNATURE_MAGIC}\nkey_id\t{}\nrequest_sha256\t{}\n",
            self.key_id,
            to_hex(&self.request_sha256)
        );
        for (algorithm, signature) in ALGORITHMS.iter().zip(&self.signatures) {
            text.push_str(&format!("signature\t{algorithm}\t{}\n", hex(signature)));
        }
        text
    }

    /// Reads `MANIFEST.sig`: the exact form [`Self::text`] writes, bounded, and refused whole
    /// otherwise.
    pub fn parse(bytes: &[u8]) -> Result<BundleSignature, String> {
        let bad = |what: &str| format!("{FILE_SIGNATURE}: {what}");
        if bytes.len() > MAX_SIGNATURE_FILE_BYTES {
            return Err(bad("over its byte limit"));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| bad("not UTF-8 text"))?;
        let mut lines = text.split_inclusive('\n');
        let mut next = |what: &str| -> Result<&str, String> {
            lines
                .next()
                .and_then(|line| line.strip_suffix('\n'))
                .ok_or_else(|| bad(&format!("{what} is missing")))
        };
        if next("the first line")? != SIGNATURE_MAGIC {
            return Err(bad("is not a bundle signature"));
        }
        let key_id = next("key_id")?
            .strip_prefix("key_id\t")
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= MAX_KEY_ID_BYTES
                    && id.bytes().all(|b| b.is_ascii_graphic())
            })
            .ok_or_else(|| bad("key_id is not 1 to 64 printable characters"))?
            .to_owned();
        let request_sha256 = next("request_sha256")?
            .strip_prefix("request_sha256\t")
            .and_then(parse_hex32)
            .ok_or_else(|| bad("request_sha256 is not 64 lower-case hex digits"))?;
        let mut signatures: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
        for (algorithm, slot) in ALGORITHMS.iter().zip(signatures.iter_mut()) {
            let line = next(algorithm)?;
            let hex_text = line
                .strip_prefix("signature\t")
                .and_then(|rest| rest.strip_prefix(algorithm))
                .and_then(|rest| rest.strip_prefix('\t'))
                .ok_or_else(|| {
                    bad(&format!(
                        "the {algorithm} signature line is not in its place"
                    ))
                })?;
            *slot = unhex(hex_text)
                .filter(|bytes| !bytes.is_empty())
                .ok_or_else(|| bad(&format!("the {algorithm} signature is not lower-case hex")))?;
        }
        if lines.next().is_some() {
            return Err(bad("has text after the last signature"));
        }
        Ok(BundleSignature {
            key_id,
            request_sha256,
            signatures,
        })
    }
}

/// Lower-case hex text of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes of a lower-case hex text of even length; `None` for anything else.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Whether a signature is good for a request. The real one is the gateway's: it checks both
/// signatures against the key the trust policy names for the bundle's purpose.
pub trait BundleVerifier {
    /// `Ok` only when every signature in `signature` verifies over `request`.
    fn verify(&self, request: &[u8], signature: &BundleSignature) -> Result<(), String>;
}

/// The verifier of a build that has none: it accepts nothing.
// A7.2: cold struct, size guard waived; zero-sized.
#[derive(Clone, Copy, Debug)]
pub struct NoVerifier;

impl BundleVerifier for NoVerifier {
    fn verify(&self, _request: &[u8], _signature: &BundleSignature) -> Result<(), String> {
        Err(
            "this build has no signature verifier, so no bundle signature can be accepted"
                .to_owned(),
        )
    }
}

/// The largest `MANIFEST` a bundle may carry, bytes: two lines of some 115 bytes for each file of the
/// log, which at one in five minutes is 3 MB for 45 days.
pub const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
/// The name of the `MANIFEST` the request binds.
pub const FILE_MANIFEST: &str = "MANIFEST";

/// A lower-case hex text of 64 digits as 32 bytes.
fn parse_hex32(text: &str) -> Option<[u8; 32]> {
    let bytes = unhex(text)?;
    <[u8; 32]>::try_from(bytes.as_slice()).ok()
}

/// Checks a signature against the bytes of its bundle's `MANIFEST`: the signature file is in form,
/// it was made over the request of this `MANIFEST` as it is now, and the verifier accepts it. The
/// first thing wrong is the refusal. The caller reads the two files.
pub fn check_signature_bytes(
    manifest: &[u8],
    signature_file: &[u8],
    verifier: &dyn BundleVerifier,
) -> Result<(), String> {
    let request = signing_request(manifest);
    debug_assert!(request.len() <= MAX_REQUEST_BYTES);
    let signature = BundleSignature::parse(signature_file)?;
    if signature.request_sha256 != sha256(&request) {
        return Err(format!(
            "{FILE_SIGNATURE} was made over another {FILE_MANIFEST}"
        ));
    }
    verifier
        .verify(&request, &signature)
        .map_err(|reason| format!("{FILE_SIGNATURE}: {reason}"))
}

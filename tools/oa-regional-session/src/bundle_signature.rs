//! The signature of a facility bundle (OA-REG-091), as this crate reads it: the format and the
//! verifier trait are the `oa-bundle-sig` crate's, which the signing tool shares, and this module
//! reads the bundle's two files for the check. Shell.

pub use oa_bundle_sig::*;
use std::path::Path;

/// Checks a bundle's signature: the `MANIFEST.sig` is present and in form, it was made over the
/// request of this bundle's `MANIFEST` as it is now, and the verifier accepts it. The first thing
/// wrong is the refusal. The bundle's other checks are [`crate::bundle::verify`]'s.
pub fn check_signature(dir: &Path, verifier: &dyn BundleVerifier) -> Result<(), String> {
    let manifest =
        crate::cli::read_guarded(&dir.join(crate::bundle::FILE_MANIFEST), MAX_MANIFEST_BYTES)
            .map_err(|error| format!("{}: {error}", crate::bundle::FILE_MANIFEST))?;
    let bytes = crate::cli::read_guarded(&dir.join(FILE_SIGNATURE), MAX_SIGNATURE_FILE_BYTES)
        .map_err(|error| {
            if dir.join(FILE_SIGNATURE).exists() {
                format!("{FILE_SIGNATURE}: {error}")
            } else {
                format!("{FILE_SIGNATURE} is missing: the bundle is not signed")
            }
        })?;
    check_signature_bytes(&manifest, &bytes, verifier)
}

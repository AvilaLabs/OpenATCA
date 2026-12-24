//! The approval a live session on an issued package runs on (OA-AUDIT-025). A start, a restart, a
//! rebuild and a standby look for it before they begin, and nothing asks for it after that.

use super::RegionalRuntime;
use crate::cli::ModelSource;
use oa_adapt::approval::{find, Approval};
use std::path::Path;

const NOT_APPROVED: &str = "package not approved: a person with the configure role runs oa-adapt approve once, then start again";
const NOT_READABLE: &str = "package approval unreadable: move its chain away; a person with the configure role runs oa-adapt approve";
const NOT_LOOKED_FOR: &str =
    "this program did not look for the package's approval and does not start; REPORT TO TECHNICIAN";

/// The approval of the package at `root` with the manifest `manifest_sha256`. Without one the error is
/// one line with the command to run, for a person who stands in front of a dark console.
fn required(root: &Path, manifest_sha256: [u8; 32]) -> Result<Approval, String> {
    // A package that is not there is named so, and has nothing to approve.
    oa_adapt::approval::chain_of(root)?;
    let (why, cause) = match find(root, manifest_sha256) {
        Ok(Some(approval)) => return Ok(approval),
        Ok(None) => (NOT_APPROVED, String::new()),
        Err(cause) => (NOT_READABLE, format!(" ({cause})")),
    };
    Err(format!(
        "{why}{cause}: oa-adapt approve --package-root {} --expected-manifest-sha256 {} --audit-registry FILE --audit-registry-sha256 HEX --audit-principal ID",
        root.display(),
        oa_sha256::to_hex(&manifest_sha256)
    ))
}

/// The approval a live session on `model` needs; `None` for a model that is no issued package.
pub(crate) fn live_approval(model: &ModelSource) -> Result<Option<Approval>, String> {
    match model {
        ModelSource::IssuedPackage {
            root,
            expected_manifest_sha256,
            ..
        } => required(root, *expected_manifest_sha256).map(Some),
        ModelSource::Snapshot(_) | ModelSource::Synthetic => Ok(None),
    }
}

/// Finds the approval of the package `runtime` was made from, which is at `root`. A standby, a restart
/// and a rebuild of a live session on an issued package need it before they begin.
pub fn regional_find_package_approval(
    runtime: &mut RegionalRuntime,
    root: &Path,
) -> Result<(), String> {
    if let Some(manifest_sha256) = runtime.issued_manifest_sha256 {
        runtime.package_approval = Some(required(root, manifest_sha256)?);
    }
    Ok(())
}

/// Independent issued manifest pin retained with this runtime, if startup used an issued package.
pub fn regional_issued_manifest_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.issued_manifest_sha256
}

/// Gives `runtime` the approval its start has read, if it is a live one on an issued package.
pub(crate) fn regional_set_package_approval(
    runtime: &mut RegionalRuntime,
    approval: Option<Approval>,
) -> Result<(), String> {
    runtime.package_approval = approval;
    approval.map_or(Ok(()), |_| regional_may_go_on(runtime))
}

/// Whether `runtime` may go on with a live session: it is of no issued package, or has its approval.
pub(crate) fn regional_may_go_on(runtime: &RegionalRuntime) -> Result<(), String> {
    let approved = runtime.package_approval.map(|a| a.manifest_sha256);
    if runtime.issued_manifest_sha256.is_none() || runtime.issued_manifest_sha256 == approved {
        Ok(())
    } else {
        Err(NOT_LOOKED_FOR.to_owned())
    }
}

/// What the record of a start says of it.
pub(crate) fn regional_approval_text(runtime: &RegionalRuntime) -> String {
    match (runtime.issued_manifest_sha256, runtime.package_approval) {
        (_, Some(a)) => format!(
            "record {} of the package's chain, by principal {}, at {} ns",
            a.record, a.principal, a.time_ns
        ),
        (Some(_), None) => "not asked for, this is no live session".to_owned(),
        (None, None) => "none, the model is no issued package".to_owned(),
    }
}

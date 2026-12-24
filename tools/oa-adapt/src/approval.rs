//! The approval of an issued adaptation package (OA-AUDIT-025): a person of the principal registry with
//! the configure role approves each package once, before a live session is started on it.
//!
//! ```text
//! oa-adapt approve --package-root <dir> --expected-manifest-sha256 <hex>
//!                  --audit-registry <file> --audit-registry-sha256 <hex> --audit-principal <id>
//! ```
//!
//! The approval is a record on the audit chain beside the package, `<package>.audit`, and holds the
//! SHA-256 of its manifest, which has that of each of its files. A start reads it there and asks nobody.
//! It says who was named; with no key it proves nothing against someone who can write the files.

use crate::cli::CliError;
use crate::manifest::{parse_pin, verify_current};
use oa_audit_core::{authorize_principal, Action, Record, PACKAGE_APPROVED, PACKAGE_NOT_APPROVED};
use oa_audit_log::offline::{chain_beside, mend, plain, record_offline};
use oa_audit_log::shell::{load_principal_registry, whole_records, LogError};
use oa_sha256::{to_hex, Digest};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// One approval, as the chain has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Approval {
    pub manifest_sha256: Digest,
    /// The id the principal registry has of who approved it.
    pub principal: u64,
    pub time_ns: u64,
    /// The number of its record on the chain.
    pub record: u64,
}

/// The chain beside the package at `root`, whatever link leads to it.
pub fn chain_of(root: &Path) -> Result<PathBuf, String> {
    let real = std::fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    chain_beside(&real)
}

/// The first approval of the package `manifest_sha256` on the chain beside `root`, `None` when there is
/// none. A last record that a crash cut short takes nothing from the whole ones before it; a chain that
/// does not verify is an error.
pub fn find(root: &Path, manifest_sha256: Digest) -> Result<Option<Approval>, String> {
    let chain = chain_of(root)?;
    let mut found = None;
    let read = whole_records(&chain, &mut |record| {
        if found.is_none() {
            found = approval_in(record).filter(|a| a.manifest_sha256 == manifest_sha256);
        }
    });
    match read {
        Ok(_) => Ok(found),
        Err(LogError::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error:?}", chain.display())),
    }
}

/// The approval `record` is, if it is one.
fn approval_in(record: &Record) -> Option<Approval> {
    let event = &record.event;
    let target = event.target.get(..usize::from(event.target_len))?;
    if event.action != Action::OfflineTool || target != PACKAGE_APPROVED.as_bytes() {
        return None;
    }
    let details = event.details.get(..usize::from(event.details_len))?;
    let text = std::str::from_utf8(details).ok()?;
    let field = |name: &str| {
        let mut fields = text.lines().filter_map(|line| line.split_once('\t'));
        fields.find_map(|(key, value)| (key == name).then_some(value))
    };
    Some(Approval {
        manifest_sha256: parse_pin(field("manifest_sha256")?).ok()?,
        principal: field("approved_by")?.parse().ok()?,
        time_ns: event.time_ns,
        record: record.sequence,
    })
}

/// `oa-adapt approve`: records that the person named approves the package, once. One who may not is
/// refused, and that is recorded too.
pub fn run_approve(args: &[String], out: &mut dyn Write) -> Result<(), CliError> {
    const FIELDS: [&str; 5] = [
        "--package-root",
        "--expected-manifest-sha256",
        "--audit-registry",
        "--audit-registry-sha256",
        "--audit-principal",
    ];
    let usage = CliError::Usage;
    let mut given = std::collections::BTreeMap::<&str, &str>::new();
    let mut pairs = args.iter();
    while let Some(flag) = pairs.next() {
        let value = pairs
            .next()
            .ok_or_else(|| usage(format!("{flag} needs a value")))?;
        if !FIELDS.contains(&flag.as_str()) || given.insert(flag, value).is_some() {
            return Err(usage(format!("{flag} is unknown or is given twice")));
        }
    }
    let get = |flag: &str| {
        let value = given.get(flag).copied();
        value.ok_or_else(|| usage(format!("approve needs {flag}")))
    };
    let pin = |flag: &str| parse_pin(get(flag)?).map_err(|e| usage(format!("{flag}: {e}")));
    let root = Path::new(get(FIELDS[0])?);
    let manifest_sha256 = pin(FIELDS[1])?;
    let registry_path = Path::new(get(FIELDS[2])?);
    let registry_pin = pin(FIELDS[3])?;
    let person: u64 = get(FIELDS[4])?
        .parse()
        .map_err(|_| usage("--audit-principal is the number of a person".to_owned()))?;

    let failed = CliError::Failed;
    let package = verify_current(root, manifest_sha256)
        .map_err(|e| failed(format!("the package does not verify: {e}")))?;
    let identity = package.identity();
    if identity.issue.is_none() {
        return Err(failed(
            "the package has no issue record; approve one made by oa-adapt issue".to_owned(),
        ));
    }
    let chain = chain_of(root).map_err(failed)?;
    mend(&chain).map_err(failed)?;
    let mut fields = format!(
        "manifest_sha256\t{}\nrelease\t{}\nfacility\t{}\nregistry_sha256\t{}\n",
        to_hex(&manifest_sha256),
        plain(&identity.release),
        plain(&identity.facility),
        to_hex(&registry_pin)
    );
    let role = load_principal_registry(registry_path, registry_pin)
        .map_err(|e| format!("the principal registry cannot be used: {e}"))
        .and_then(|registry| {
            authorize_principal(&registry, person, Action::AdaptationIssue)
                .map_err(|e| format!("principal {person} may not approve a package: {e:?}"))
        });
    if let Err(why) = role {
        fields += &format!("asked_by\t{person}\nreason\t{}\n", plain(&why));
        return Err(failed(
            match record_offline(&chain, PACKAGE_NOT_APPROVED, &fields) {
                Ok(_) => why,
                Err(lost) => format!("{why}; and {lost}"),
            },
        ));
    }
    let record = if let Some(earlier) = find(root, manifest_sha256).map_err(failed)? {
        earlier.record
    } else {
        fields += &format!("approved_by\t{person}\nrole\tconfigure\n");
        let done = record_offline(&chain, PACKAGE_APPROVED, &fields).map_err(failed)?;
        done.count
    };
    writeln!(
        out,
        "approved\t{}\nrecord\t{record}\nchain\t{}",
        to_hex(&manifest_sha256),
        chain.display()
    )
    .map_err(|e| failed(format!("write output: {e}")))
}

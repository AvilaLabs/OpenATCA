//! Bounded adaptation package integrity checks. Shell only: file access and status live here.
//!
//! `OAG2ADPT` v1 is a canonical fixed-layout manifest for one airspace snapshot. Its expected
//! SHA-256 is supplied separately by the caller. Digests detect corruption and disagreement;
//! they do not authenticate an issuer. The verified snapshot bytes are decoded directly, never
//! reopened after checking.

use oa_airspace::model::Model;
use oa_airspace::snapshot::{
    decode, encode, FORMAT_VERSION, FORMAT_VERSION_NOTE, MAX_SNAPSHOT_BYTES,
};
use oa_sha256::{sha256, Digest};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"OAG2ADPT";
const LEGACY_MANIFEST_VERSION: u16 = 1;
const ISSUED_MANIFEST_VERSION: u16 = 2;
const CA_PRESET_MANIFEST_VERSION: u16 = 3;
const PVER_CATALOG_MANIFEST_VERSION: u16 = 4;
const FINAL_MONITOR_MANIFEST_VERSION: u16 = 5;
const READER_API: u16 = 1;
const MANIFEST_FILE: &str = "manifest.oag2";
const SNAPSHOT_FILE: &str = "airspace.snapshot";
const CA_PRESET_FILE: &str = "ca-preset.oaca";
const PVER_CATALOG_FILE: &str = "pver-catalog.oapv";
const FINAL_MONITOR_FILE: &str = "final-monitor.oafm";
pub const MAX_PVER_CATALOG_BYTES: usize = 16 * 1024;
const MAX_MANIFEST_BYTES: usize = 1024;
const MAX_PACKAGE_BYTES: u64 = MAX_SNAPSHOT_BYTES as u64
    + MAX_MANIFEST_BYTES as u64
    + oa_ca::CA_PRESET_MAX_BYTES as u64
    + MAX_PVER_CATALOG_BYTES as u64
    + oa_runway::adaptation::FINAL_ADAPTATION_MAX_BYTES as u64;
const MAX_RELEASE_BYTES: usize = 64;
const MAX_FACILITY_BYTES: usize = 64;
const V5_CA_PRESET: u8 = 0b01;
const V5_PVER_CATALOG: u8 = 0b10;
const V5_KNOWN_FLAGS: u8 = 0b11;
const MAX_CHANGE_REF_BYTES: usize = 128;
const MAX_PRINCIPAL_ID_BYTES: usize = 64;
const MAX_ISSUE_REASON_BYTES: usize = 256;
const FIXED_HEADER_BYTES: usize = 58;
#[cfg(test)]
const ISSUED_HEADER_BYTES: usize = FIXED_HEADER_BYTES + 45;

/// Explicit refusal reason; safe to include in operator-facing status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyError {
    Path(String),
    Read(String),
    Oversize(&'static str),
    Truncated,
    BadMagic,
    UnsupportedManifestVersion(u16),
    UnsupportedReader {
        min: u16,
        max: u16,
    },
    InvalidField(&'static str),
    /// A companion with a byte that is not text, on this 1-based line.
    InvalidFieldLine {
        name: &'static str,
        line: u32,
    },
    WrongComponentCount(u8),
    NonCanonical,
    ManifestIdentityMismatch {
        expected: String,
        actual: String,
    },
    ComponentLengthMismatch {
        expected: u64,
        actual: u64,
    },
    ComponentDigestMismatch {
        expected: String,
        actual: String,
    },
    SnapshotDecode(String),
    FacilityMismatch {
        manifest: String,
        snapshot: String,
    },
    PackageChanged(&'static str),
    Output(String),
    /// The manifest of an issue was made, and then its write, its sync or the read-back failed. The
    /// directory is as that left it, and may hold a package that verifies under this digest.
    NotCompleted {
        manifest_sha256: Digest,
        reason: String,
    },
    /// The manifest verifies but carries no issue record, so no issuer or approver stands behind
    /// it. Offline tools may read such a package; a startup refuses it.
    NotIssued,
}

/// A CA preset the core refused: a byte that is not text names its line, any other fault the
/// preset's schema or facility.
fn preset_refused(error: oa_ca::PresetError) -> VerifyError {
    match error.line {
        Some(line) => VerifyError::InvalidFieldLine {
            name: "CA preset",
            line,
        },
        None => VerifyError::InvalidField("CA preset schema or facility"),
    }
}

/// A final-monitor adaptation the core refused, as [`preset_refused`].
fn adaptation_refused(error: oa_runway::adaptation::AdaptationError) -> VerifyError {
    match error.line {
        Some(line) => VerifyError::InvalidFieldLine {
            name: "final-monitor adaptation",
            line,
        },
        None => VerifyError::InvalidField("final-monitor adaptation schema or facility"),
    }
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(e) => write!(f, "guarded path refusal: {e}"),
            Self::Read(e) => write!(f, "read refusal: {e}"),
            Self::Oversize(what) => write!(f, "{what} exceeds its fixed byte limit"),
            Self::Truncated => f.write_str("manifest is truncated"),
            Self::BadMagic => f.write_str("manifest magic is invalid"),
            Self::UnsupportedManifestVersion(v) => write!(f, "manifest schema {v} is unsupported"),
            Self::UnsupportedReader { min, max } => write!(
                f,
                "manifest reader range {min}..={max} excludes reader API {READER_API}"
            ),
            Self::InvalidField(name) => write!(f, "manifest field {name} is invalid"),
            Self::InvalidFieldLine { name, line } => {
                write!(
                    f,
                    "manifest field {name} is invalid: line {line} is not text"
                )
            }
            Self::WrongComponentCount(n) => {
                write!(
                    f,
                    "manifest component count is invalid for its schema: found {n}"
                )
            }
            Self::NonCanonical => f.write_str("manifest encoding is not canonical"),
            Self::ManifestIdentityMismatch { expected, actual } => write!(
                f,
                "pinned manifest digest mismatch: expected {expected}, got {actual}"
            ),
            Self::ComponentLengthMismatch { expected, actual } => write!(
                f,
                "snapshot length mismatch: expected {expected}, got {actual}"
            ),
            Self::ComponentDigestMismatch { expected, actual } => write!(
                f,
                "snapshot digest mismatch: expected {expected}, got {actual}"
            ),
            Self::SnapshotDecode(e) => write!(f, "snapshot decode refused: {e}"),
            Self::FacilityMismatch { manifest, snapshot } => write!(
                f,
                "facility mismatch: manifest {manifest}, snapshot {snapshot}"
            ),
            Self::PackageChanged(what) => write!(f, "package changed during verification: {what}"),
            Self::Output(e) => write!(f, "package output refused: {e}"),
            Self::NotCompleted { reason, .. } => write!(
                f,
                "the issued package was not completed; its directory is retained: {reason}"
            ),
            Self::NotIssued => {
                f.write_str("package has no issue record; startup needs an issued package")
            }
        }
    }
}

impl std::error::Error for VerifyError {}

/// Manifest identity and public version metadata for a verified package.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold activation metadata; size guard waived.
pub struct PackageIdentity {
    pub manifest_sha256: Digest,
    pub snapshot_sha256: Digest,
    pub release: String,
    pub facility: String,
    pub change_ref: String,
    pub snapshot_bytes: u64,
    /// Present only for issued v3 packages; checksum of the exact CA preset companion.
    pub ca_preset_sha256: Option<Digest>,
    /// Present only for issued v4 packages; checksum of the exact PVER catalog companion.
    pub pver_catalog_sha256: Option<Digest>,
    /// Present only for issued v5 packages; checksum of the exact parallel-final adaptation
    /// companion. A package without it names no final-monitor pair.
    pub final_monitor_sha256: Option<Digest>,
    /// Present for structured issues; the legacy package command has no issued version.
    pub adaptation_version: Option<u64>,
    /// Structured issue metadata; SHA-256 still does not authenticate these claims.
    pub issue: Option<Box<IssueMetadata>>,
}

/// Structured issuance record. Principal IDs are caller-supplied identifiers, not authenticated.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold lifecycle metadata, size bounded by manifest schema.
pub struct IssueMetadata {
    pub adaptation_version: u64,
    pub previous_manifest_sha256: Digest,
    pub change_class: ChangeClass,
    pub issuer_principal_id: String,
    pub approver_principal_id: String,
    pub reason: String,
}

/// Change classification stored in a canonical issued manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ChangeClass {
    Initial = 1,
    Routine = 2,
    FieldChange = 3,
}

/// A verified immutable model plus identity. The model came from the exact bytes that were hashed.
// A7.2: cold-start verified snapshot; size guard waived.
pub struct VerifiedPackage {
    model: Model,
    identity: PackageIdentity,
    ca_preset: Option<Vec<u8>>,
    pver_catalog: Option<Vec<u8>>,
    final_monitor: Option<Vec<u8>>,
}

impl VerifiedPackage {
    /// Borrow the model that was decoded from the bytes whose digest was checked.
    pub fn model(&self) -> &Model {
        &self.model
    }

    /// Borrow the immutable identity recorded by the successful verification.
    pub fn identity(&self) -> &PackageIdentity {
        &self.identity
    }

    /// Exact versioned CA preset bytes from the manifest-bound companion, if present.
    pub fn ca_preset_bytes(&self) -> Option<&[u8]> {
        self.ca_preset.as_deref()
    }

    /// Exact versioned PVER target catalog bytes from the manifest-bound v4 companion.
    pub fn pver_catalog_bytes(&self) -> Option<&[u8]> {
        self.pver_catalog.as_deref()
    }

    /// Exact parallel-final adaptation (`OAFM-1`) bytes from the manifest-bound v5 companion.
    pub fn final_monitor_bytes(&self) -> Option<&[u8]> {
        self.final_monitor.as_deref()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaPresetMeta {
    len: u64,
    sha256: Digest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PverCatalogMeta {
    len: u64,
    sha256: Digest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FinalMonitorMeta {
    len: u64,
    sha256: Digest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold serialized manifest model; size guard waived.
struct Manifest {
    schema_version: u16,
    reader_min: u16,
    reader_max: u16,
    release: String,
    facility: String,
    change_ref: String,
    snapshot_len: u64,
    snapshot_sha256: Digest,
    issue: Option<IssueMetadata>,
    ca_preset: Option<CaPresetMeta>,
    pver_catalog: Option<PverCatalogMeta>,
    final_monitor: Option<FinalMonitorMeta>,
}

fn field<'a>(bytes: &'a [u8], offset: &mut usize, len: usize) -> Result<&'a [u8], VerifyError> {
    let end = offset
        .checked_add(len)
        .ok_or(VerifyError::InvalidField("length"))?;
    let slice = bytes.get(*offset..end).ok_or(VerifyError::Truncated)?;
    *offset = end;
    Ok(slice)
}

fn u16_at(bytes: &[u8], offset: &mut usize) -> Result<u16, VerifyError> {
    let value = field(bytes, offset, 2)?;
    let array: [u8; 2] = value.try_into().map_err(|_| VerifyError::Truncated)?;
    Ok(u16::from_le_bytes(array))
}

fn u8_at(bytes: &[u8], offset: &mut usize) -> Result<u8, VerifyError> {
    field(bytes, offset, 1)?
        .first()
        .copied()
        .ok_or(VerifyError::Truncated)
}

fn u64_at(bytes: &[u8], offset: &mut usize) -> Result<u64, VerifyError> {
    let value = field(bytes, offset, 8)?;
    let array: [u8; 8] = value.try_into().map_err(|_| VerifyError::Truncated)?;
    Ok(u64::from_le_bytes(array))
}

fn valid_token(text: &str, limit: usize, field_name: &'static str) -> Result<(), VerifyError> {
    if text.is_empty()
        || text.len() > limit
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
        || text
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(VerifyError::InvalidField(field_name));
    }
    Ok(())
}

fn validate_issue_fields(issuer: &str, approver: &str, reason: &str) -> Result<(), VerifyError> {
    for (value, name) in [
        (issuer, "issuer principal ID"),
        (approver, "approver principal ID"),
    ] {
        if value.is_empty()
            || value.len() > MAX_PRINCIPAL_ID_BYTES
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(VerifyError::InvalidField(name));
        }
    }
    if issuer == approver {
        return Err(VerifyError::InvalidField("issuer and approver must differ"));
    }
    if reason.is_empty()
        || reason.len() > MAX_ISSUE_REASON_BYTES
        || !reason.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(VerifyError::InvalidField("issue reason"));
    }
    Ok(())
}

fn parse_manifest(bytes: &[u8]) -> Result<Manifest, VerifyError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(VerifyError::Oversize("manifest"));
    }
    if bytes.len() < FIXED_HEADER_BYTES {
        return Err(VerifyError::Truncated);
    }
    let mut offset = 0;
    if field(bytes, &mut offset, MAGIC.len())? != MAGIC {
        return Err(VerifyError::BadMagic);
    }
    let version = u16_at(bytes, &mut offset)?;
    if version != LEGACY_MANIFEST_VERSION
        && version != ISSUED_MANIFEST_VERSION
        && version != CA_PRESET_MANIFEST_VERSION
        && version != PVER_CATALOG_MANIFEST_VERSION
        && version != FINAL_MONITOR_MANIFEST_VERSION
    {
        return Err(VerifyError::UnsupportedManifestVersion(version));
    }
    let reader_min = u16_at(bytes, &mut offset)?;
    let reader_max = u16_at(bytes, &mut offset)?;
    let lengths = field(bytes, &mut offset, 4)?;
    let release_len = usize::from(*lengths.first().ok_or(VerifyError::Truncated)?);
    let facility_len = usize::from(*lengths.get(1).ok_or(VerifyError::Truncated)?);
    let change_len = usize::from(*lengths.get(2).ok_or(VerifyError::Truncated)?);
    let component_count = *lengths.get(3).ok_or(VerifyError::Truncated)?;
    let count_valid = match version {
        CA_PRESET_MANIFEST_VERSION => component_count == 2,
        PVER_CATALOG_MANIFEST_VERSION => component_count == 2 || component_count == 3,
        FINAL_MONITOR_MANIFEST_VERSION => (2..=4).contains(&component_count),
        _ => component_count == 1,
    };
    if !count_valid {
        return Err(VerifyError::WrongComponentCount(component_count));
    }
    let snapshot_len = u64_at(bytes, &mut offset)?;
    let digest: Digest = field(bytes, &mut offset, 32)?
        .try_into()
        .map_err(|_| VerifyError::Truncated)?;
    let issue = if version >= ISSUED_MANIFEST_VERSION {
        let adaptation_version = u64_at(bytes, &mut offset)?;
        let previous_manifest_sha256: Digest = field(bytes, &mut offset, 32)?
            .try_into()
            .map_err(|_| VerifyError::Truncated)?;
        let change_class = match u8_at(bytes, &mut offset)? {
            1 => ChangeClass::Initial,
            2 => ChangeClass::Routine,
            3 => ChangeClass::FieldChange,
            _ => return Err(VerifyError::InvalidField("change class")),
        };
        let issuer_len = usize::from(u8_at(bytes, &mut offset)?);
        let approver_len = usize::from(u8_at(bytes, &mut offset)?);
        let reason_len = usize::from(u16_at(bytes, &mut offset)?);
        if adaptation_version == 0
            || issuer_len > MAX_PRINCIPAL_ID_BYTES
            || approver_len > MAX_PRINCIPAL_ID_BYTES
            || reason_len > MAX_ISSUE_REASON_BYTES
        {
            return Err(VerifyError::InvalidField("issue metadata bounds"));
        }
        Some((
            adaptation_version,
            previous_manifest_sha256,
            change_class,
            issuer_len,
            approver_len,
            reason_len,
        ))
    } else {
        None
    };
    // A v5 header names which optional companions follow: bit 0 the CA preset, bit 1 the PVER
    // catalog. The final-monitor companion is always present in v5 and always last.
    let v5_flags = if version == FINAL_MONITOR_MANIFEST_VERSION {
        let flags = u8_at(bytes, &mut offset)?;
        if flags & !V5_KNOWN_FLAGS != 0 || component_count != 2 + flags.count_ones() as u8 {
            return Err(VerifyError::WrongComponentCount(component_count));
        }
        flags
    } else {
        0
    };
    let ca_preset = if version == CA_PRESET_MANIFEST_VERSION
        || (version == PVER_CATALOG_MANIFEST_VERSION && component_count == 3)
        || v5_flags & V5_CA_PRESET != 0
    {
        let len = u64_at(bytes, &mut offset)?;
        let digest = field(bytes, &mut offset, 32)?
            .try_into()
            .map_err(|_| VerifyError::Truncated)?;
        if len == 0 || len > oa_ca::CA_PRESET_MAX_BYTES as u64 {
            return Err(VerifyError::Oversize("CA preset"));
        }
        Some(CaPresetMeta {
            len,
            sha256: digest,
        })
    } else {
        None
    };
    let has_pver_catalog =
        version == PVER_CATALOG_MANIFEST_VERSION || v5_flags & V5_PVER_CATALOG != 0;
    let pver_catalog = if has_pver_catalog {
        let len = u64_at(bytes, &mut offset)?;
        let digest = field(bytes, &mut offset, 32)?
            .try_into()
            .map_err(|_| VerifyError::Truncated)?;
        if len == 0 || len > MAX_PVER_CATALOG_BYTES as u64 {
            return Err(VerifyError::Oversize("PVER catalog"));
        }
        Some(PverCatalogMeta {
            len,
            sha256: digest,
        })
    } else {
        None
    };
    let final_monitor = if version == FINAL_MONITOR_MANIFEST_VERSION {
        let len = u64_at(bytes, &mut offset)?;
        let digest = field(bytes, &mut offset, 32)?
            .try_into()
            .map_err(|_| VerifyError::Truncated)?;
        // The length bound is `push_companions`' check: the parser re-encodes what it read.
        Some(FinalMonitorMeta {
            len,
            sha256: digest,
        })
    } else {
        None
    };
    if release_len > MAX_RELEASE_BYTES
        || facility_len > MAX_FACILITY_BYTES
        || change_len > MAX_CHANGE_REF_BYTES
    {
        return Err(VerifyError::InvalidField("text length"));
    }
    let release = std::str::from_utf8(field(bytes, &mut offset, release_len)?)
        .map_err(|_| VerifyError::InvalidField("release"))?
        .to_owned();
    let facility = std::str::from_utf8(field(bytes, &mut offset, facility_len)?)
        .map_err(|_| VerifyError::InvalidField("facility"))?
        .to_owned();
    let change_ref = std::str::from_utf8(field(bytes, &mut offset, change_len)?)
        .map_err(|_| VerifyError::InvalidField("change reference"))?
        .to_owned();
    let issue = if let Some((
        adaptation_version,
        previous_manifest_sha256,
        change_class,
        issuer_len,
        approver_len,
        reason_len,
    )) = issue
    {
        let issuer_principal_id = std::str::from_utf8(field(bytes, &mut offset, issuer_len)?)
            .map_err(|_| VerifyError::InvalidField("issuer principal ID"))?
            .to_owned();
        let approver_principal_id = std::str::from_utf8(field(bytes, &mut offset, approver_len)?)
            .map_err(|_| VerifyError::InvalidField("approver principal ID"))?
            .to_owned();
        let reason = std::str::from_utf8(field(bytes, &mut offset, reason_len)?)
            .map_err(|_| VerifyError::InvalidField("issue reason"))?
            .to_owned();
        validate_issue_fields(&issuer_principal_id, &approver_principal_id, &reason)?;
        if (adaptation_version == 1) != (change_class == ChangeClass::Initial) {
            return Err(VerifyError::InvalidField(
                "initial change class/version mismatch",
            ));
        }
        Some(IssueMetadata {
            adaptation_version,
            previous_manifest_sha256,
            change_class,
            issuer_principal_id,
            approver_principal_id,
            reason,
        })
    } else {
        None
    };
    if offset != bytes.len() {
        return Err(VerifyError::NonCanonical);
    }
    valid_token(&release, MAX_RELEASE_BYTES, "release")?;
    valid_token(&facility, MAX_FACILITY_BYTES, "facility")?;
    valid_token(&change_ref, MAX_CHANGE_REF_BYTES, "change reference")?;
    if reader_min > reader_max || reader_min > READER_API || reader_max < READER_API {
        return Err(VerifyError::UnsupportedReader {
            min: reader_min,
            max: reader_max,
        });
    }
    let manifest = Manifest {
        schema_version: version,
        reader_min,
        reader_max,
        release,
        facility,
        change_ref,
        snapshot_len,
        snapshot_sha256: digest,
        issue,
        ca_preset,
        pver_catalog,
        final_monitor,
    };
    if encode_manifest(&manifest)?.as_slice() != bytes {
        return Err(VerifyError::NonCanonical);
    }
    Ok(manifest)
}

/// The schema, issue block and companion combination a manifest of its version may hold, and the
/// bounds of its text fields. The parser re-encodes every manifest it reads, so it refuses the same.
fn check_manifest_shape(manifest: &Manifest) -> Result<(), VerifyError> {
    if manifest.schema_version != LEGACY_MANIFEST_VERSION
        && manifest.schema_version != ISSUED_MANIFEST_VERSION
        && manifest.schema_version != CA_PRESET_MANIFEST_VERSION
        && manifest.schema_version != PVER_CATALOG_MANIFEST_VERSION
        && manifest.schema_version != FINAL_MONITOR_MANIFEST_VERSION
    {
        return Err(VerifyError::UnsupportedManifestVersion(
            manifest.schema_version,
        ));
    }
    let is_v5 = manifest.schema_version == FINAL_MONITOR_MANIFEST_VERSION;
    if (manifest.schema_version == LEGACY_MANIFEST_VERSION) != manifest.issue.is_none()
        || (manifest.schema_version == CA_PRESET_MANIFEST_VERSION
            && (manifest.ca_preset.is_none() || manifest.issue.is_none()))
        || (manifest.schema_version != CA_PRESET_MANIFEST_VERSION
            && manifest.schema_version != PVER_CATALOG_MANIFEST_VERSION
            && !is_v5
            && manifest.ca_preset.is_some())
        || (manifest.schema_version == PVER_CATALOG_MANIFEST_VERSION
            && manifest.pver_catalog.is_none())
        || (manifest.schema_version != PVER_CATALOG_MANIFEST_VERSION
            && !is_v5
            && manifest.pver_catalog.is_some())
        || (manifest.schema_version == PVER_CATALOG_MANIFEST_VERSION && manifest.issue.is_none())
        || is_v5 != manifest.final_monitor.is_some()
        || (is_v5 && manifest.issue.is_none())
    {
        return Err(VerifyError::InvalidField("manifest issue schema"));
    }
    if let Some(issue) = &manifest.issue {
        if issue.adaptation_version == 0 {
            return Err(VerifyError::InvalidField("adaptation version"));
        }
        if (issue.adaptation_version == 1) != (issue.change_class == ChangeClass::Initial) {
            return Err(VerifyError::InvalidField(
                "initial change class/version mismatch",
            ));
        }
        validate_issue_fields(
            &issue.issuer_principal_id,
            &issue.approver_principal_id,
            &issue.reason,
        )?;
    }
    if manifest.reader_min > manifest.reader_max
        || manifest.release.len() > MAX_RELEASE_BYTES
        || manifest.facility.len() > MAX_FACILITY_BYTES
        || manifest.change_ref.len() > MAX_CHANGE_REF_BYTES
    {
        return Err(VerifyError::InvalidField("manifest metadata"));
    }
    Ok(())
}

/// The length and digest of each companion the manifest binds, in the fixed order: CA preset,
/// PVER catalog, final-monitor adaptation.
fn push_companions(bytes: &mut Vec<u8>, manifest: &Manifest) -> Result<(), VerifyError> {
    if let Some(preset) = manifest.ca_preset {
        if preset.len == 0 || preset.len > oa_ca::CA_PRESET_MAX_BYTES as u64 {
            return Err(VerifyError::Oversize("CA preset"));
        }
        bytes.extend_from_slice(&preset.len.to_le_bytes());
        bytes.extend_from_slice(&preset.sha256);
    }
    if let Some(catalog) = manifest.pver_catalog {
        if catalog.len == 0 || catalog.len > MAX_PVER_CATALOG_BYTES as u64 {
            return Err(VerifyError::Oversize("PVER catalog"));
        }
        bytes.extend_from_slice(&catalog.len.to_le_bytes());
        bytes.extend_from_slice(&catalog.sha256);
    }
    if let Some(adaptation) = manifest.final_monitor {
        if adaptation.len == 0
            || adaptation.len > oa_runway::adaptation::FINAL_ADAPTATION_MAX_BYTES as u64
        {
            return Err(VerifyError::Oversize("final-monitor adaptation"));
        }
        bytes.extend_from_slice(&adaptation.len.to_le_bytes());
        bytes.extend_from_slice(&adaptation.sha256);
    }
    Ok(())
}

fn encode_manifest(manifest: &Manifest) -> Result<Vec<u8>, VerifyError> {
    valid_token(&manifest.release, MAX_RELEASE_BYTES, "release")?;
    valid_token(&manifest.facility, MAX_FACILITY_BYTES, "facility")?;
    valid_token(
        &manifest.change_ref,
        MAX_CHANGE_REF_BYTES,
        "change reference",
    )?;
    check_manifest_shape(manifest)?;
    let is_v5 = manifest.schema_version == FINAL_MONITOR_MANIFEST_VERSION;
    let mut bytes = Vec::new();
    // No manifest is longer than the bound the reader enforces, so one reservation covers it.
    bytes
        .try_reserve_exact(MAX_MANIFEST_BYTES)
        .map_err(|_| VerifyError::Oversize("manifest allocation"))?;
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&manifest.schema_version.to_le_bytes());
    bytes.extend_from_slice(&manifest.reader_min.to_le_bytes());
    bytes.extend_from_slice(&manifest.reader_max.to_le_bytes());
    bytes.push(
        u8::try_from(manifest.release.len())
            .map_err(|_| VerifyError::InvalidField("release length"))?,
    );
    bytes.push(
        u8::try_from(manifest.facility.len())
            .map_err(|_| VerifyError::InvalidField("facility length"))?,
    );
    bytes.push(
        u8::try_from(manifest.change_ref.len())
            .map_err(|_| VerifyError::InvalidField("change reference length"))?,
    );
    let component_count = if is_v5 {
        2 + u8::from(manifest.ca_preset.is_some()) + u8::from(manifest.pver_catalog.is_some())
    } else if manifest.schema_version == CA_PRESET_MANIFEST_VERSION {
        2
    } else if manifest.schema_version == PVER_CATALOG_MANIFEST_VERSION {
        if manifest.ca_preset.is_some() {
            3
        } else {
            2
        }
    } else {
        1
    };
    bytes.push(component_count);
    bytes.extend_from_slice(&manifest.snapshot_len.to_le_bytes());
    bytes.extend_from_slice(&manifest.snapshot_sha256);
    if let Some(issue) = &manifest.issue {
        bytes.extend_from_slice(&issue.adaptation_version.to_le_bytes());
        bytes.extend_from_slice(&issue.previous_manifest_sha256);
        bytes.push(issue.change_class as u8);
        bytes.push(
            u8::try_from(issue.issuer_principal_id.len())
                .map_err(|_| VerifyError::InvalidField("issuer principal ID length"))?,
        );
        bytes.push(
            u8::try_from(issue.approver_principal_id.len())
                .map_err(|_| VerifyError::InvalidField("approver principal ID length"))?,
        );
        bytes.extend_from_slice(
            &u16::try_from(issue.reason.len())
                .map_err(|_| VerifyError::InvalidField("issue reason length"))?
                .to_le_bytes(),
        );
    }
    if is_v5 {
        bytes.push(
            if manifest.ca_preset.is_some() {
                V5_CA_PRESET
            } else {
                0
            } + if manifest.pver_catalog.is_some() {
                V5_PVER_CATALOG
            } else {
                0
            },
        );
    }
    push_companions(&mut bytes, manifest)?;
    bytes.extend_from_slice(manifest.release.as_bytes());
    bytes.extend_from_slice(manifest.facility.as_bytes());
    bytes.extend_from_slice(manifest.change_ref.as_bytes());
    if let Some(issue) = &manifest.issue {
        bytes.extend_from_slice(issue.issuer_principal_id.as_bytes());
        bytes.extend_from_slice(issue.approver_principal_id.as_bytes());
        bytes.extend_from_slice(issue.reason.as_bytes());
    }
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(VerifyError::Oversize("manifest"));
    }
    Ok(bytes)
}

/// Parses an independently provisioned, lowercase SHA-256 pin. No manifest value can supply it.
pub fn parse_pin(text: &str) -> Result<Digest, VerifyError> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(VerifyError::InvalidField("expected manifest SHA-256 pin"));
    }
    let mut digest = [0u8; 32];
    for (i, byte) in digest.iter_mut().enumerate() {
        let hi = hex_nibble(text.as_bytes().get(i * 2).copied())
            .ok_or(VerifyError::InvalidField("expected manifest SHA-256 pin"))?;
        let lo = hex_nibble(text.as_bytes().get(i * 2 + 1).copied())
            .ok_or(VerifyError::InvalidField("expected manifest SHA-256 pin"))?;
        *byte = (hi << 4) | lo;
    }
    Ok(digest)
}

fn hex_nibble(byte: Option<u8>) -> Option<u8> {
    match byte? {
        b'0'..=b'9' => Some(byte? - b'0'),
        b'a'..=b'f' => Some(byte? - b'a' + 10),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold filesystem identity used only during verification; size guard waived.
struct FileStamp {
    device: u64,
    inode: u64,
    len: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold two-entry package inventory; size guard waived.
struct PackageInventory {
    device: u64,
    inode: u64,
    entries: Vec<(String, FileStamp)>,
}

fn stamp(metadata: &std::fs::Metadata) -> FileStamp {
    FileStamp {
        device: metadata.dev(),
        inode: metadata.ino(),
        len: metadata.len(),
    }
}

fn root_stamp(root: &Path) -> Result<(u64, u64), VerifyError> {
    oa_sealed::refuse(root).map_err(VerifyError::Path)?;
    // seal-allow: metadata follows the shared root refusal and validates its directory type.
    let metadata = fs::symlink_metadata(root)
        .map_err(|e| VerifyError::Read(format!("{}: {e}", root.display())))?;
    if !metadata.file_type().is_dir() {
        return Err(VerifyError::InvalidField(
            "package root must be a real directory",
        ));
    }
    Ok((metadata.dev(), metadata.ino()))
}

fn read_guarded(
    path: &Path,
    limit: usize,
    kind: &'static str,
    expected_len: Option<u64>,
    expected_stamp: &FileStamp,
    root: &Path,
    expected_root: (u64, u64),
) -> Result<Vec<u8>, VerifyError> {
    if root_stamp(root)? != expected_root {
        return Err(VerifyError::PackageChanged("root identity before open"));
    }
    let (file, declared_len) = oa_sealed::open_regular(path)
        .map_err(|e| VerifyError::Path(format!("{}: {e}", path.display())))?;
    let opened_metadata = file
        .metadata()
        .map_err(|e| VerifyError::Read(format!("{}: {e}", path.display())))?;
    let opened_stamp = stamp(&opened_metadata);
    if opened_stamp != *expected_stamp {
        return Err(VerifyError::PackageChanged("opened file identity"));
    }
    if let Some(expected) = expected_len {
        if declared_len != expected {
            return Err(VerifyError::ComponentLengthMismatch {
                expected,
                actual: declared_len,
            });
        }
    }
    let limit_u64 = u64::try_from(limit).map_err(|_| VerifyError::Oversize(kind))?;
    if declared_len > limit_u64 {
        return Err(VerifyError::Oversize(kind));
    }
    let bounded_len = expected_len.unwrap_or(limit_u64);
    if bounded_len > limit_u64 {
        return Err(VerifyError::Oversize(kind));
    }
    let read_limit = bounded_len
        .checked_add(1)
        .ok_or(VerifyError::Oversize(kind))?;
    let mut bytes = Vec::new();
    let reserve = usize::try_from(declared_len).map_err(|_| VerifyError::Oversize(kind))?;
    bytes
        .try_reserve_exact(reserve.checked_add(1).ok_or(VerifyError::Oversize(kind))?)
        .map_err(|_| VerifyError::Oversize(kind))?;
    (&file)
        .take(read_limit)
        .read_to_end(&mut bytes)
        .map_err(|e| VerifyError::Read(format!("{}: {e}", path.display())))?;
    if bytes.len() > limit {
        return Err(VerifyError::Oversize(kind));
    }
    if let Some(expected) = expected_len {
        let actual = u64::try_from(bytes.len()).map_err(|_| VerifyError::Oversize(kind))?;
        if actual != expected {
            return Err(VerifyError::ComponentLengthMismatch { expected, actual });
        }
    }
    let after_read = file
        .metadata()
        .map_err(|e| VerifyError::Read(format!("{}: {e}", path.display())))?;
    if stamp(&after_read) != opened_stamp {
        return Err(VerifyError::PackageChanged("file metadata during read"));
    }
    if root_stamp(root)? != expected_root {
        return Err(VerifyError::PackageChanged("root identity after read"));
    }
    Ok(bytes)
}

fn decode_verified(
    manifest: Manifest,
    manifest_digest: Digest,
    snapshot_bytes: Vec<u8>,
    ca_preset: Option<Vec<u8>>,
    pver_catalog: Option<Vec<u8>>,
    final_monitor: Option<Vec<u8>>,
) -> Result<VerifiedPackage, VerifyError> {
    let actual_len =
        u64::try_from(snapshot_bytes.len()).map_err(|_| VerifyError::Oversize("snapshot"))?;
    if actual_len != manifest.snapshot_len {
        return Err(VerifyError::ComponentLengthMismatch {
            expected: manifest.snapshot_len,
            actual: actual_len,
        });
    }
    let snapshot_sha256 = sha256(&snapshot_bytes);
    if snapshot_sha256 != manifest.snapshot_sha256 {
        return Err(VerifyError::ComponentDigestMismatch {
            expected: oa_sha256::to_hex(&manifest.snapshot_sha256),
            actual: oa_sha256::to_hex(&snapshot_sha256),
        });
    }
    let model = decode(&snapshot_bytes).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))?;
    let snapshot_facility = model.meta.artcc.as_str();
    if manifest.facility != snapshot_facility {
        return Err(VerifyError::FacilityMismatch {
            manifest: manifest.facility,
            snapshot: snapshot_facility.to_owned(),
        });
    }
    if let Some(meta) = manifest.ca_preset {
        let bytes = ca_preset
            .as_ref()
            .ok_or(VerifyError::InvalidField("CA preset component missing"))?;
        if bytes.len() as u64 != meta.len {
            return Err(VerifyError::ComponentLengthMismatch {
                expected: meta.len,
                actual: bytes.len() as u64,
            });
        }
        let actual = sha256(bytes);
        if actual != meta.sha256 {
            return Err(VerifyError::ComponentDigestMismatch {
                expected: oa_sha256::to_hex(&meta.sha256),
                actual: oa_sha256::to_hex(&actual),
            });
        }
        oa_ca::ca_preset_parse(bytes, &manifest.facility).map_err(preset_refused)?;
    } else if ca_preset.is_some() {
        return Err(VerifyError::InvalidField("unexpected CA preset component"));
    }
    if let Some(meta) = manifest.pver_catalog {
        let bytes = pver_catalog
            .as_ref()
            .ok_or(VerifyError::InvalidField("PVER catalog component missing"))?;
        if bytes.is_empty() || bytes.len() as u64 != meta.len {
            return Err(VerifyError::ComponentLengthMismatch {
                expected: meta.len,
                actual: bytes.len() as u64,
            });
        }
        let actual = sha256(bytes);
        if actual != meta.sha256 {
            return Err(VerifyError::ComponentDigestMismatch {
                expected: oa_sha256::to_hex(&meta.sha256),
                actual: oa_sha256::to_hex(&actual),
            });
        }
    } else if pver_catalog.is_some() {
        return Err(VerifyError::InvalidField(
            "unexpected PVER catalog component",
        ));
    }
    if let Some(meta) = manifest.final_monitor {
        let bytes = final_monitor.as_ref().ok_or(VerifyError::InvalidField(
            "final-monitor adaptation component missing",
        ))?;
        if bytes.len() as u64 != meta.len {
            return Err(VerifyError::ComponentLengthMismatch {
                expected: meta.len,
                actual: bytes.len() as u64,
            });
        }
        let actual = sha256(bytes);
        if actual != meta.sha256 {
            return Err(VerifyError::ComponentDigestMismatch {
                expected: oa_sha256::to_hex(&meta.sha256),
                actual: oa_sha256::to_hex(&actual),
            });
        }
        oa_runway::adaptation::final_adaptation_parse(bytes, &manifest.facility)
            .map_err(adaptation_refused)?;
    } else if final_monitor.is_some() {
        return Err(VerifyError::InvalidField(
            "unexpected final-monitor adaptation component",
        ));
    }
    Ok(VerifiedPackage {
        model,
        identity: PackageIdentity {
            manifest_sha256: manifest_digest,
            snapshot_sha256,
            release: manifest.release,
            facility: manifest.facility,
            change_ref: manifest.change_ref,
            snapshot_bytes: actual_len,
            ca_preset_sha256: manifest.ca_preset.map(|preset| preset.sha256),
            pver_catalog_sha256: manifest.pver_catalog.map(|catalog| catalog.sha256),
            final_monitor_sha256: manifest.final_monitor.map(|meta| meta.sha256),
            adaptation_version: manifest
                .issue
                .as_ref()
                .map(|issue| issue.adaptation_version),
            issue: manifest.issue.map(Box::new),
        },
        ca_preset,
        pver_catalog,
        final_monitor,
    })
}

/// Check an on-disk package against a separately provisioned manifest pin and return the model
/// decoded from those exact checked bytes. This is called before route adaptation is admitted.
/// Root and file identities plus a bounded inventory are rechecked, but the filesystem does not
/// provide an atomic multi-file snapshot here; release tooling must keep package directories
/// immutable, and this function does not promise safety against a hostile replace-and-restore race.
pub fn verify_current(
    root: &Path,
    expected_manifest_sha256: Digest,
) -> Result<VerifiedPackage, VerifyError> {
    let before = check_package_entries(root)?;
    let manifest_stamp = inventory_stamp(&before, MANIFEST_FILE)?;
    let manifest_path = root.join(MANIFEST_FILE);
    let manifest_bytes = read_guarded(
        &manifest_path,
        MAX_MANIFEST_BYTES,
        "manifest",
        Some(manifest_stamp.len),
        manifest_stamp,
        root,
        (before.device, before.inode),
    )?;
    let actual_manifest_sha256 = sha256(&manifest_bytes);
    if actual_manifest_sha256 != expected_manifest_sha256 {
        return Err(VerifyError::ManifestIdentityMismatch {
            expected: oa_sha256::to_hex(&expected_manifest_sha256),
            actual: oa_sha256::to_hex(&actual_manifest_sha256),
        });
    }
    let manifest = parse_manifest(&manifest_bytes)?;
    let has_preset_component = before
        .entries
        .iter()
        .any(|(name, _)| name == CA_PRESET_FILE);
    if has_preset_component != manifest.ca_preset.is_some() {
        return Err(VerifyError::InvalidField(
            "component set does not match manifest schema",
        ));
    }
    let has_pver_catalog = before
        .entries
        .iter()
        .any(|(name, _)| name == PVER_CATALOG_FILE);
    if has_pver_catalog != manifest.pver_catalog.is_some() {
        return Err(VerifyError::InvalidField(
            "component set does not match manifest schema",
        ));
    }
    let has_final_monitor = before
        .entries
        .iter()
        .any(|(name, _)| name == FINAL_MONITOR_FILE);
    if has_final_monitor != manifest.final_monitor.is_some() {
        return Err(VerifyError::InvalidField(
            "component set does not match manifest schema",
        ));
    }
    if manifest.snapshot_len > MAX_SNAPSHOT_BYTES as u64 {
        return Err(VerifyError::Oversize("snapshot declared by manifest"));
    }
    let snapshot_stamp = inventory_stamp(&before, SNAPSHOT_FILE)?;
    let snapshot_path = root.join(SNAPSHOT_FILE);
    let snapshot_bytes = read_guarded(
        &snapshot_path,
        MAX_SNAPSHOT_BYTES,
        "snapshot",
        Some(manifest.snapshot_len),
        snapshot_stamp,
        root,
        (before.device, before.inode),
    )?;
    let ca_preset_bytes = if let Some(meta) = manifest.ca_preset {
        let stamp = inventory_stamp(&before, CA_PRESET_FILE)?;
        Some(read_guarded(
            &root.join(CA_PRESET_FILE),
            oa_ca::CA_PRESET_MAX_BYTES,
            "CA preset",
            Some(meta.len),
            stamp,
            root,
            (before.device, before.inode),
        )?)
    } else {
        None
    };
    let pver_catalog_bytes = if let Some(meta) = manifest.pver_catalog {
        let stamp = inventory_stamp(&before, PVER_CATALOG_FILE)?;
        Some(read_guarded(
            &root.join(PVER_CATALOG_FILE),
            MAX_PVER_CATALOG_BYTES,
            "PVER catalog",
            Some(meta.len),
            stamp,
            root,
            (before.device, before.inode),
        )?)
    } else {
        None
    };
    let final_monitor_bytes = if let Some(meta) = manifest.final_monitor {
        let stamp = inventory_stamp(&before, FINAL_MONITOR_FILE)?;
        Some(read_guarded(
            &root.join(FINAL_MONITOR_FILE),
            oa_runway::adaptation::FINAL_ADAPTATION_MAX_BYTES,
            "final-monitor adaptation",
            Some(meta.len),
            stamp,
            root,
            (before.device, before.inode),
        )?)
    } else {
        None
    };
    let after = check_package_entries(root)?;
    if after != before {
        return Err(VerifyError::PackageChanged("bounded package inventory"));
    }
    decode_verified(
        manifest,
        actual_manifest_sha256,
        snapshot_bytes,
        ca_preset_bytes,
        pver_catalog_bytes,
        final_monitor_bytes,
    )
}

fn inventory_stamp<'a>(
    inventory: &'a PackageInventory,
    name: &str,
) -> Result<&'a FileStamp, VerifyError> {
    inventory
        .entries
        .iter()
        .find(|(entry, _)| entry == name)
        .map(|(_, stamp)| stamp)
        .ok_or(VerifyError::InvalidField("package component set"))
}

fn check_package_entries(root: &Path) -> Result<PackageInventory, VerifyError> {
    let (device, inode) = root_stamp(root)?;
    let entries =
        // seal-allow: list the root after refusal/identity check; component reads are guarded separately.
        fs::read_dir(root).map_err(|e| VerifyError::Read(format!("{}: {e}", root.display())))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| VerifyError::Read(format!("{}: {e}", root.display())))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| VerifyError::InvalidField("package entry name"))?;
        if name != MANIFEST_FILE
            && name != SNAPSHOT_FILE
            && name != CA_PRESET_FILE
            && name != PVER_CATALOG_FILE
            && name != FINAL_MONITOR_FILE
        {
            return Err(VerifyError::InvalidField("unreferenced package component"));
        }
        if !entry
            .file_type()
            .map_err(|e| VerifyError::Read(format!("{}: {e}", entry.path().display())))?
            .is_file()
        {
            return Err(VerifyError::InvalidField(
                "package entries must be regular files",
            ));
        }
        let entry_stamp = stamp(
            &entry
                .metadata()
                .map_err(|e| VerifyError::Read(format!("{}: {e}", entry.path().display())))?,
        );
        if names.iter().any(|(existing, _)| existing == &name) {
            return Err(VerifyError::InvalidField("duplicate package component"));
        }
        names.push((name, entry_stamp));
        if names.len() > 5 {
            return Err(VerifyError::InvalidField("unreferenced package component"));
        }
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    // Each companion is optional here and must then agree with the manifest (`verify_current`
    // checks that), so every subset of the three companions is an admissible inventory. A missing
    // snapshot or manifest is refused where each is looked up (`inventory_stamp`).
    if root_stamp(root)? != (device, inode) {
        return Err(VerifyError::PackageChanged(
            "root identity during inventory",
        ));
    }
    let total_bytes = names.iter().try_fold(0u64, |total, (_, stamp)| {
        total
            .checked_add(stamp.len)
            .ok_or(VerifyError::Oversize("package"))
    })?;
    if total_bytes > MAX_PACKAGE_BYTES {
        return Err(VerifyError::Oversize("package"));
    }
    Ok(PackageInventory {
        device,
        inode,
        entries: names,
    })
}

/// Build a canonical manifest from the exact encoded airspace snapshot bytes.
pub fn manifest_for_snapshot(
    snapshot_bytes: &[u8],
    release: &str,
    facility: &str,
    change_ref: &str,
) -> Result<(Vec<u8>, Digest), VerifyError> {
    if snapshot_bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(VerifyError::Oversize("snapshot"));
    }
    let decoded = decode(snapshot_bytes).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))?;
    if encode(&decoded).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))? != snapshot_bytes {
        return Err(VerifyError::NonCanonical);
    }
    if facility != decoded.meta.artcc {
        return Err(VerifyError::FacilityMismatch {
            manifest: facility.to_owned(),
            snapshot: decoded.meta.artcc,
        });
    }
    let manifest = Manifest {
        schema_version: LEGACY_MANIFEST_VERSION,
        reader_min: READER_API,
        reader_max: READER_API,
        release: release.to_owned(),
        facility: facility.to_owned(),
        change_ref: change_ref.to_owned(),
        snapshot_len: u64::try_from(snapshot_bytes.len())
            .map_err(|_| VerifyError::Oversize("snapshot"))?,
        snapshot_sha256: sha256(snapshot_bytes),
        issue: None,
        ca_preset: None,
        pver_catalog: None,
        final_monitor: None,
    };
    let bytes = encode_manifest(&manifest)?;
    let digest = sha256(&bytes);
    Ok((bytes, digest))
}

/// Build a version-2 canonical manifest with caller-recorded issuance metadata.
fn issued_manifest_for_snapshot(
    snapshot_bytes: &[u8],
    release: &str,
    facility: &str,
    change_ref: &str,
    issue: IssueMetadata,
) -> Result<(Vec<u8>, Digest), VerifyError> {
    if snapshot_bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(VerifyError::Oversize("snapshot"));
    }
    let decoded = decode(snapshot_bytes).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))?;
    if encode(&decoded).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))? != snapshot_bytes {
        return Err(VerifyError::NonCanonical);
    }
    if facility != decoded.meta.artcc {
        return Err(VerifyError::FacilityMismatch {
            manifest: facility.to_owned(),
            snapshot: decoded.meta.artcc,
        });
    }
    if issue.adaptation_version == 0 {
        return Err(VerifyError::InvalidField("adaptation version"));
    }
    validate_issue_fields(
        &issue.issuer_principal_id,
        &issue.approver_principal_id,
        &issue.reason,
    )?;
    let manifest = Manifest {
        schema_version: ISSUED_MANIFEST_VERSION,
        reader_min: READER_API,
        reader_max: READER_API,
        release: release.to_owned(),
        facility: facility.to_owned(),
        change_ref: change_ref.to_owned(),
        snapshot_len: u64::try_from(snapshot_bytes.len())
            .map_err(|_| VerifyError::Oversize("snapshot"))?,
        snapshot_sha256: sha256(snapshot_bytes),
        issue: Some(issue),
        ca_preset: None,
        pver_catalog: None,
        final_monitor: None,
    };
    let bytes = encode_manifest(&manifest)?;
    let digest = sha256(&bytes);
    Ok((bytes, digest))
}

/// Write a new package directory, refusing overwrite. Snapshot is written first and manifest last;
/// return the pin only after both writes, syncs and package read-back succeed. If an error occurs,
/// the directory is retained for inspection and the caller must not provision its pin. The byte
/// verifier establishes integrity against a separately supplied pin, not publication durability:
/// if the bytes form a complete valid package despite a reported write/sync error, that package
/// could still pass verification against a separately supplied pin.
pub fn write_new_package(
    root: &Path,
    snapshot_bytes: &[u8],
    release: &str,
    facility: &str,
    change_ref: &str,
) -> Result<Digest, VerifyError> {
    let (manifest_bytes, manifest_digest) =
        manifest_for_snapshot(snapshot_bytes, release, facility, change_ref)?;
    oa_sealed::refuse(root).map_err(VerifyError::Path)?;
    fs::create_dir(root).map_err(|e| VerifyError::Output(format!("{}: {e}", root.display())))?;
    let snapshot_path: PathBuf = root.join(SNAPSHOT_FILE);
    let manifest_path = root.join(MANIFEST_FILE);
    write_new_file(&snapshot_path, snapshot_bytes)?;
    write_new_file(&manifest_path, &manifest_bytes)?;
    verify_current(root, manifest_digest).map_err(|e| {
        VerifyError::Output(format!(
            "package read-back verification failed; directory retained; caller must not provision the manifest pin: {e}"
        ))
    })?;
    Ok(manifest_digest)
}

/// Issue a new immutable package only at the exact next version after a separately pinned package.
/// The principal IDs are recorded claims; this function does not authenticate or authorize them.
#[allow(clippy::too_many_arguments)]
pub fn issue_new_package(
    root: &Path,
    snapshot_bytes: &[u8],
    release: &str,
    facility: &str,
    change_ref: &str,
    previous_root: &Path,
    previous_manifest_sha256: Digest,
    change_class: ChangeClass,
    issuer_principal_id: &str,
    approver_principal_id: &str,
    reason: &str,
) -> Result<(u64, Digest), VerifyError> {
    let previous = verify_current(previous_root, previous_manifest_sha256)?;
    if previous.identity().facility != facility {
        return Err(VerifyError::InvalidField(
            "previous package facility differs from issued facility",
        ));
    }
    let prior_version = previous.identity().adaptation_version.unwrap_or(0);
    let required_version = prior_version
        .checked_add(1)
        .ok_or(VerifyError::InvalidField("adaptation version overflow"))?;
    let adaptation_version = required_version;
    if (adaptation_version == 1) != (change_class == ChangeClass::Initial) {
        return Err(VerifyError::InvalidField(
            "initial change class/version mismatch",
        ));
    }
    let issue = IssueMetadata {
        adaptation_version,
        previous_manifest_sha256,
        change_class,
        issuer_principal_id: issuer_principal_id.to_owned(),
        approver_principal_id: approver_principal_id.to_owned(),
        reason: reason.to_owned(),
    };
    let (manifest_bytes, manifest_digest) =
        issued_manifest_for_snapshot(snapshot_bytes, release, facility, change_ref, issue)?;
    oa_sealed::refuse(root).map_err(VerifyError::Path)?;
    fs::create_dir(root).map_err(|e| VerifyError::Output(format!("{}: {e}", root.display())))?;
    write_new_file(&root.join(SNAPSHOT_FILE), snapshot_bytes)?;
    land_manifest(root, &manifest_bytes, manifest_digest)?;
    Ok((adaptation_version, manifest_digest))
}

/// Issue a v3 package binding an exact, core-validated CA preset companion to its facility/version.
#[allow(clippy::too_many_arguments)]
pub fn issue_new_package_with_ca_preset(
    root: &Path,
    snapshot_bytes: &[u8],
    ca_preset: &[u8],
    release: &str,
    facility: &str,
    change_ref: &str,
    previous_root: &Path,
    previous_manifest_sha256: Digest,
    change_class: ChangeClass,
    issuer_principal_id: &str,
    approver_principal_id: &str,
    reason: &str,
) -> Result<(u64, Digest), VerifyError> {
    if ca_preset.is_empty() || ca_preset.len() > oa_ca::CA_PRESET_MAX_BYTES {
        return Err(VerifyError::Oversize("CA preset"));
    }
    oa_ca::ca_preset_parse(ca_preset, facility).map_err(preset_refused)?;
    let previous = verify_current(previous_root, previous_manifest_sha256)?;
    if previous.identity().facility != facility {
        return Err(VerifyError::InvalidField(
            "previous package facility differs from issued facility",
        ));
    }
    let adaptation_version = previous
        .identity()
        .adaptation_version
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(VerifyError::InvalidField("adaptation version overflow"))?;
    if (adaptation_version == 1) != (change_class == ChangeClass::Initial) {
        return Err(VerifyError::InvalidField(
            "initial change class/version mismatch",
        ));
    }
    let issue = IssueMetadata {
        adaptation_version,
        previous_manifest_sha256,
        change_class,
        issuer_principal_id: issuer_principal_id.to_owned(),
        approver_principal_id: approver_principal_id.to_owned(),
        reason: reason.to_owned(),
    };
    let snapshot =
        decode(snapshot_bytes).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))?;
    if encode(&snapshot).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))? != snapshot_bytes
    {
        return Err(VerifyError::NonCanonical);
    }
    if facility != snapshot.meta.artcc {
        return Err(VerifyError::FacilityMismatch {
            manifest: facility.to_owned(),
            snapshot: snapshot.meta.artcc,
        });
    }
    validate_issue_fields(
        &issue.issuer_principal_id,
        &issue.approver_principal_id,
        &issue.reason,
    )?;
    let manifest = Manifest {
        schema_version: CA_PRESET_MANIFEST_VERSION,
        reader_min: READER_API,
        reader_max: READER_API,
        release: release.to_owned(),
        facility: facility.to_owned(),
        change_ref: change_ref.to_owned(),
        snapshot_len: snapshot_bytes.len() as u64,
        snapshot_sha256: sha256(snapshot_bytes),
        issue: Some(issue),
        ca_preset: Some(CaPresetMeta {
            len: ca_preset.len() as u64,
            sha256: sha256(ca_preset),
        }),
        pver_catalog: None,
        final_monitor: None,
    };
    let manifest_bytes = encode_manifest(&manifest)?;
    let digest = sha256(&manifest_bytes);
    oa_sealed::refuse(root).map_err(VerifyError::Path)?;
    fs::create_dir(root).map_err(|e| VerifyError::Output(format!("{}: {e}", root.display())))?;
    write_new_file(&root.join(SNAPSHOT_FILE), snapshot_bytes)?;
    write_new_file(&root.join(CA_PRESET_FILE), ca_preset)?;
    land_manifest(root, &manifest_bytes, digest)?;
    Ok((adaptation_version, digest))
}

/// Issue a v4 package binding a bounded PVER catalog and optional CA preset to the issued snapshot.
#[allow(clippy::too_many_arguments)]
pub fn issue_new_package_with_pver_catalog(
    root: &Path,
    snapshot_bytes: &[u8],
    pver_catalog: &[u8],
    ca_preset: Option<&[u8]>,
    release: &str,
    facility: &str,
    change_ref: &str,
    previous_root: &Path,
    previous_manifest_sha256: Digest,
    change_class: ChangeClass,
    issuer_principal_id: &str,
    approver_principal_id: &str,
    reason: &str,
) -> Result<(u64, Digest), VerifyError> {
    if pver_catalog.is_empty() || pver_catalog.len() > MAX_PVER_CATALOG_BYTES {
        return Err(VerifyError::Oversize("PVER catalog"));
    }
    if let Some(bytes) = ca_preset {
        if bytes.is_empty() || bytes.len() > oa_ca::CA_PRESET_MAX_BYTES {
            return Err(VerifyError::Oversize("CA preset"));
        }
        oa_ca::ca_preset_parse(bytes, facility).map_err(preset_refused)?;
    }
    let previous = verify_current(previous_root, previous_manifest_sha256)?;
    if previous.identity().facility != facility {
        return Err(VerifyError::InvalidField(
            "previous package facility differs from issued facility",
        ));
    }
    let adaptation_version = previous
        .identity()
        .adaptation_version
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(VerifyError::InvalidField("adaptation version overflow"))?;
    if (adaptation_version == 1) != (change_class == ChangeClass::Initial) {
        return Err(VerifyError::InvalidField(
            "initial change class/version mismatch",
        ));
    }
    validate_issue_fields(issuer_principal_id, approver_principal_id, reason)?;
    let model = decode(snapshot_bytes).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))?;
    if encode(&model).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))? != snapshot_bytes {
        return Err(VerifyError::NonCanonical);
    }
    if facility != model.meta.artcc {
        return Err(VerifyError::FacilityMismatch {
            manifest: facility.to_owned(),
            snapshot: model.meta.artcc,
        });
    }
    let issue = IssueMetadata {
        adaptation_version,
        previous_manifest_sha256,
        change_class,
        issuer_principal_id: issuer_principal_id.to_owned(),
        approver_principal_id: approver_principal_id.to_owned(),
        reason: reason.to_owned(),
    };
    let manifest = Manifest {
        schema_version: PVER_CATALOG_MANIFEST_VERSION,
        reader_min: READER_API,
        reader_max: READER_API,
        release: release.to_owned(),
        facility: facility.to_owned(),
        change_ref: change_ref.to_owned(),
        snapshot_len: snapshot_bytes.len() as u64,
        snapshot_sha256: sha256(snapshot_bytes),
        issue: Some(issue),
        ca_preset: ca_preset.map(|bytes| CaPresetMeta {
            len: bytes.len() as u64,
            sha256: sha256(bytes),
        }),
        pver_catalog: Some(PverCatalogMeta {
            len: pver_catalog.len() as u64,
            sha256: sha256(pver_catalog),
        }),
        final_monitor: None,
    };
    let manifest_bytes = encode_manifest(&manifest)?;
    let digest = sha256(&manifest_bytes);
    oa_sealed::refuse(root).map_err(VerifyError::Path)?;
    fs::create_dir(root).map_err(|e| VerifyError::Output(format!("{}: {e}", root.display())))?;
    write_new_file(&root.join(SNAPSHOT_FILE), snapshot_bytes)?;
    if let Some(bytes) = ca_preset {
        write_new_file(&root.join(CA_PRESET_FILE), bytes)?;
    }
    write_new_file(&root.join(PVER_CATALOG_FILE), pver_catalog)?;
    land_manifest(root, &manifest_bytes, digest)?;
    Ok((adaptation_version, digest))
}

/// The companion bytes a v5 package binds beside its snapshot.
// A7.2: cold issue request; size guard waived.
#[derive(Clone, Copy, Debug)]
pub struct IssueComponents<'a> {
    pub snapshot: &'a [u8],
    /// The parallel-final adaptation (`OAFM-1`). A facility that runs no final monitor issues a
    /// body with no `pair=` line, or a package of an earlier schema.
    pub final_monitor: &'a [u8],
    pub ca_preset: Option<&'a [u8]>,
    pub pver_catalog: Option<&'a [u8]>,
}

/// The caller-recorded identity and chain position of one issue.
// A7.2: cold issue request; size guard waived.
#[derive(Clone, Copy, Debug)]
pub struct IssueRequest<'a> {
    pub release: &'a str,
    pub facility: &'a str,
    pub change_ref: &'a str,
    pub previous_root: &'a Path,
    pub previous_manifest_sha256: Digest,
    pub change_class: ChangeClass,
    pub issuer_principal_id: &'a str,
    pub approver_principal_id: &'a str,
    pub reason: &'a str,
}

fn check_issue_components(
    components: &IssueComponents<'_>,
    facility: &str,
) -> Result<(), VerifyError> {
    let adaptation = components.final_monitor;
    if adaptation.is_empty() || adaptation.len() > oa_runway::adaptation::FINAL_ADAPTATION_MAX_BYTES
    {
        return Err(VerifyError::Oversize("final-monitor adaptation"));
    }
    oa_runway::adaptation::final_adaptation_parse(adaptation, facility)
        .map_err(adaptation_refused)?;
    if let Some(bytes) = components.ca_preset {
        if bytes.is_empty() || bytes.len() > oa_ca::CA_PRESET_MAX_BYTES {
            return Err(VerifyError::Oversize("CA preset"));
        }
        oa_ca::ca_preset_parse(bytes, facility).map_err(preset_refused)?;
    }
    if let Some(bytes) = components.pver_catalog {
        if bytes.is_empty() || bytes.len() > MAX_PVER_CATALOG_BYTES {
            return Err(VerifyError::Oversize("PVER catalog"));
        }
    }
    Ok(())
}

/// Issue a v5 package binding a parallel-final adaptation, and optionally a CA preset and a PVER
/// catalog, to the issued snapshot. The chain, the principal rules and the read-back are those of
/// every issued package.
pub fn issue_new_package_with_final_monitor(
    root: &Path,
    components: &IssueComponents<'_>,
    request: &IssueRequest<'_>,
) -> Result<(u64, Digest), VerifyError> {
    check_issue_components(components, request.facility)?;
    let previous = verify_current(request.previous_root, request.previous_manifest_sha256)?;
    if previous.identity().facility != request.facility {
        return Err(VerifyError::InvalidField(
            "previous package facility differs from issued facility",
        ));
    }
    let adaptation_version = previous
        .identity()
        .adaptation_version
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(VerifyError::InvalidField("adaptation version overflow"))?;
    if (adaptation_version == 1) != (request.change_class == ChangeClass::Initial) {
        return Err(VerifyError::InvalidField(
            "initial change class/version mismatch",
        ));
    }
    validate_issue_fields(
        request.issuer_principal_id,
        request.approver_principal_id,
        request.reason,
    )?;
    let model =
        decode(components.snapshot).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))?;
    if encode(&model).map_err(|e| VerifyError::SnapshotDecode(e.to_string()))?
        != components.snapshot
    {
        return Err(VerifyError::NonCanonical);
    }
    if request.facility != model.meta.artcc {
        return Err(VerifyError::FacilityMismatch {
            manifest: request.facility.to_owned(),
            snapshot: model.meta.artcc,
        });
    }
    let manifest = Manifest {
        schema_version: FINAL_MONITOR_MANIFEST_VERSION,
        reader_min: READER_API,
        reader_max: READER_API,
        release: request.release.to_owned(),
        facility: request.facility.to_owned(),
        change_ref: request.change_ref.to_owned(),
        snapshot_len: components.snapshot.len() as u64,
        snapshot_sha256: sha256(components.snapshot),
        issue: Some(IssueMetadata {
            adaptation_version,
            previous_manifest_sha256: request.previous_manifest_sha256,
            change_class: request.change_class,
            issuer_principal_id: request.issuer_principal_id.to_owned(),
            approver_principal_id: request.approver_principal_id.to_owned(),
            reason: request.reason.to_owned(),
        }),
        ca_preset: components.ca_preset.map(|bytes| CaPresetMeta {
            len: bytes.len() as u64,
            sha256: sha256(bytes),
        }),
        pver_catalog: components.pver_catalog.map(|bytes| PverCatalogMeta {
            len: bytes.len() as u64,
            sha256: sha256(bytes),
        }),
        final_monitor: Some(FinalMonitorMeta {
            len: components.final_monitor.len() as u64,
            sha256: sha256(components.final_monitor),
        }),
    };
    let manifest_bytes = encode_manifest(&manifest)?;
    let digest = sha256(&manifest_bytes);
    oa_sealed::refuse(root).map_err(VerifyError::Path)?;
    fs::create_dir(root).map_err(|e| VerifyError::Output(format!("{}: {e}", root.display())))?;
    write_new_file(&root.join(SNAPSHOT_FILE), components.snapshot)?;
    if let Some(bytes) = components.ca_preset {
        write_new_file(&root.join(CA_PRESET_FILE), bytes)?;
    }
    if let Some(bytes) = components.pver_catalog {
        write_new_file(&root.join(PVER_CATALOG_FILE), bytes)?;
    }
    write_new_file(&root.join(FINAL_MONITOR_FILE), components.final_monitor)?;
    land_manifest(root, &manifest_bytes, digest)?;
    Ok((adaptation_version, digest))
}

/// Writes the manifest of an issue, the last file of its package, and reads the package back. An
/// error before the manifest is made leaves no package; one after it is
/// [`VerifyError::NotCompleted`], since the bytes may all be there.
fn land_manifest(root: &Path, bytes: &[u8], digest: Digest) -> Result<(), VerifyError> {
    let path = root.join(MANIFEST_FILE);
    let file = create_new_file(&path)?;
    let landed = fill_new_file(file, &path, bytes).and_then(|()| {
        #[cfg(test)]
        tests::fail_now(tests::Fault::ReadBack, root)?;
        verify_current(root, digest)
            .map(|_| ())
            .map_err(|e| VerifyError::Output(format!("package read-back verification failed: {e}")))
    });
    landed.map_err(|e| VerifyError::NotCompleted {
        manifest_sha256: digest,
        reason: e.to_string(),
    })
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), VerifyError> {
    let file = create_new_file(path)?;
    fill_new_file(file, path, bytes)
}

fn create_new_file(path: &Path) -> Result<fs::File, VerifyError> {
    oa_sealed::refuse(path).map_err(VerifyError::Path)?;
    // seal-allow: create-new output follows shared path refusal and reads no input.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| VerifyError::Output(format!("{}: {e}", path.display())))
}

fn fill_new_file(mut file: fs::File, path: &Path, bytes: &[u8]) -> Result<(), VerifyError> {
    file.write_all(bytes)
        .map_err(|e| VerifyError::Output(format!("{}: {e}", path.display())))?;
    #[cfg(test)]
    tests::fail_now(tests::Fault::Sync, path)?;
    file.sync_all()
        .map_err(|e| VerifyError::Output(format!("{}: {e}", path.display())))
}

/// The accepted snapshot formats in this reader, retained for producer-side diagnostics.
pub fn supported_snapshot_formats() -> (u32, u32) {
    (FORMAT_VERSION, FORMAT_VERSION_NOTE)
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;
    use oa_airspace::model::{empty_model, Meta};
    use oa_airspace::snapshot::encode;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Where a test makes the write of a package fail, on its own thread.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Fault {
        /// The sync of the manifest, whose bytes are written.
        Sync,
        /// The read-back: the snapshot is gone when the package is read again.
        ReadBack,
    }

    thread_local! {
        static FAULT: std::cell::Cell<Option<Fault>> = const { std::cell::Cell::new(None) };
    }

    /// Makes the next package written on this thread fail at `fault`.
    pub(crate) fn fail_next(fault: Fault) {
        FAULT.with(|next| next.set(Some(fault)));
    }

    /// The point `here` is reached for `path`: the package directory at the read-back, a file of it
    /// at its sync, where only the manifest's fails.
    pub(super) fn fail_now(here: Fault, path: &Path) -> Result<(), VerifyError> {
        let manifest = here == Fault::ReadBack || path.ends_with(MANIFEST_FILE);
        if !manifest || FAULT.with(std::cell::Cell::get) != Some(here) {
            return Ok(());
        }
        FAULT.with(|next| next.set(None));
        match here {
            Fault::Sync => Err(VerifyError::Output("the sync failed".into())),
            Fault::ReadBack => fs::remove_file(path.join(SNAPSHOT_FILE))
                .map_err(|e| VerifyError::Output(e.to_string())),
        }
    }

    // Mutation killed: move any companion's size bound at issue by one, or accept an empty one.
    // REQ: OA-ADAPT-004
    #[test]
    fn issue_bounds_each_companion_before_parsing_it() {
        let max_fm = oa_runway::adaptation::FINAL_ADAPTATION_MAX_BYTES;
        let max_ca = oa_ca::CA_PRESET_MAX_BYTES;
        let max_pver = MAX_PVER_CATALOG_BYTES;
        let body = b"OAFM-1\nfacility=ZAU\n";
        let components =
            |fm: &'static [u8], ca: Option<&'static [u8]>, pver: Option<&'static [u8]>| {
                check_issue_components(
                    &IssueComponents {
                        snapshot: b"",
                        final_monitor: fm,
                        ca_preset: ca,
                        pver_catalog: pver,
                    },
                    "ZAU",
                )
            };
        let filler =
            |len: usize| -> &'static [u8] { Box::leak(vec![b'x'; len].into_boxed_slice()) };
        let oversize = |what: &'static str| Err(VerifyError::Oversize(what));
        // The final-monitor adaptation: empty and one over are size refusals, the maximum is
        // read and refused as a bad schema instead.
        assert_eq!(
            components(b"", None, None),
            oversize("final-monitor adaptation")
        );
        assert_eq!(
            components(filler(max_fm + 1), None, None),
            oversize("final-monitor adaptation")
        );
        assert_eq!(
            components(filler(max_fm), None, None),
            Err(VerifyError::InvalidField(
                "final-monitor adaptation schema or facility"
            ))
        );
        assert_eq!(components(body, None, None), Ok(()));
        // The CA preset.
        assert_eq!(components(body, Some(b""), None), oversize("CA preset"));
        assert_eq!(
            components(body, Some(filler(max_ca + 1)), None),
            oversize("CA preset")
        );
        assert_eq!(
            components(body, Some(filler(max_ca)), None),
            Err(VerifyError::InvalidField("CA preset schema or facility"))
        );
        // The PVER catalog has no parser here: the maximum is accepted.
        assert_eq!(components(body, None, Some(b"")), oversize("PVER catalog"));
        assert_eq!(
            components(body, None, Some(filler(max_pver + 1))),
            oversize("PVER catalog")
        );
        assert_eq!(components(body, None, Some(filler(max_pver))), Ok(()));
    }

    // Mutation killed: move any companion's length bound by one, accept an empty companion, or
    // lose a v5 flag when the manifest is written.
    // REQ: OA-ADAPT-004
    #[test]
    fn each_companion_length_is_bounded_exactly_and_every_v5_flag_set_round_trips() {
        let digest = [3u8; 32];
        let fm_max = oa_runway::adaptation::FINAL_ADAPTATION_MAX_BYTES as u64;
        let ca_max = oa_ca::CA_PRESET_MAX_BYTES as u64;
        let pver_max = MAX_PVER_CATALOG_BYTES as u64;
        let sized = |version: u16, ca: u64, pver: u64, fm: u64| {
            let mut manifest = shaped(
                version,
                true,
                ca != u64::MAX,
                pver != u64::MAX,
                fm != u64::MAX,
            );
            manifest.ca_preset = (ca != u64::MAX).then_some(CaPresetMeta {
                len: ca,
                sha256: digest,
            });
            manifest.pver_catalog = (pver != u64::MAX).then_some(PverCatalogMeta {
                len: pver,
                sha256: digest,
            });
            manifest.final_monitor = (fm != u64::MAX).then_some(FinalMonitorMeta {
                len: fm,
                sha256: digest,
            });
            manifest
        };
        let none = u64::MAX;
        // Every combination of the optional companions, each at its largest length.
        for (ca, pver) in [
            (none, none),
            (ca_max, none),
            (none, pver_max),
            (ca_max, pver_max),
        ] {
            let manifest = sized(5, ca, pver, fm_max);
            let bytes = encode_manifest(&manifest).expect("the largest companions encode");
            assert_eq!(parse_manifest(&bytes), Ok(manifest), "{ca} {pver}");
        }
        // Each bound is exact, in both directions and for each companion.
        for (version, at, make) in [
            (3, "CA preset", &|len| sized(3, len, none, none) as Manifest),
            (4, "PVER catalog", &|len| sized(4, none, len, none)),
            (5, "final-monitor adaptation", &|len| {
                sized(5, none, none, len)
            }),
        ] as [(u16, &str, &dyn Fn(u64) -> Manifest); 3]
        {
            let max = match version {
                3 => ca_max,
                4 => pver_max,
                _ => fm_max,
            };
            let refusal = VerifyError::Oversize(at);
            assert!(encode_manifest(&make(max)).is_ok(), "{at}");
            assert_eq!(encode_manifest(&make(0)), Err(refusal.clone()), "{at}");
            assert_eq!(
                encode_manifest(&make(max + 1)),
                Err(refusal.clone()),
                "{at}"
            );
            // A manifest read from bytes holding either bad length is refused the same way.
            let bytes = encode_manifest(&make(max)).unwrap();
            for bad in [0, max + 1] {
                let mut patched = bytes.clone();
                let position = patched
                    .windows(8)
                    .position(|window| window == max.to_le_bytes())
                    .expect("the length field is in the manifest");
                patched[position..position + 8].copy_from_slice(&bad.to_le_bytes());
                assert_eq!(parse_manifest(&patched), Err(refusal.clone()), "{at} {bad}");
            }
        }
    }

    fn shaped(version: u16, issue: bool, ca: bool, pver: bool, fm: bool) -> Manifest {
        let digest = [7u8; 32];
        Manifest {
            schema_version: version,
            reader_min: READER_API,
            reader_max: READER_API,
            release: "r1".into(),
            facility: "ZAU".into(),
            change_ref: "chg".into(),
            snapshot_len: 1,
            snapshot_sha256: digest,
            issue: issue.then(|| IssueMetadata {
                adaptation_version: 1,
                previous_manifest_sha256: digest,
                change_class: ChangeClass::Initial,
                issuer_principal_id: "a".into(),
                approver_principal_id: "b".into(),
                reason: "why".into(),
            }),
            ca_preset: ca.then_some(CaPresetMeta {
                len: 1,
                sha256: digest,
            }),
            pver_catalog: pver.then_some(PverCatalogMeta {
                len: 1,
                sha256: digest,
            }),
            final_monitor: fm.then_some(FinalMonitorMeta {
                len: 1,
                sha256: digest,
            }),
        }
    }

    // Mutation killed: drop or weaken any one clause of the version/companion shape rule.
    // REQ: OA-ADAPT-004
    #[test]
    fn each_manifest_version_holds_only_its_own_issue_block_and_companions() {
        // (version, issue, ca, pver, final monitor): the shapes each version may hold.
        for (version, issue, ca, pver, fm) in [
            (1, false, false, false, false),
            (2, true, false, false, false),
            (3, true, true, false, false),
            (4, true, false, true, false),
            (4, true, true, true, false),
            (5, true, false, false, true),
            (5, true, true, false, true),
            (5, true, false, true, true),
            (5, true, true, true, true),
        ] {
            assert_eq!(
                check_manifest_shape(&shaped(version, issue, ca, pver, fm)),
                Ok(()),
                "v{version} {issue} {ca} {pver} {fm}"
            );
        }
        // One fault each: a legacy manifest with an issue block, an issued one without it, a
        // companion the version does not carry, or a companion it must carry and lacks.
        for (version, issue, ca, pver, fm) in [
            (1, true, false, false, false),
            (2, false, false, false, false),
            (3, true, false, false, false),
            (3, false, true, false, false),
            (2, true, true, false, false),
            (4, true, false, false, false),
            (4, false, false, true, false),
            (2, true, false, true, false),
            (1, false, false, false, true),
            (2, true, false, false, true),
            (3, true, true, false, true),
            (4, true, false, true, true),
            (5, true, false, false, false),
            (5, false, false, false, true),
        ] {
            assert_eq!(
                check_manifest_shape(&shaped(version, issue, ca, pver, fm)),
                Err(VerifyError::InvalidField("manifest issue schema")),
                "v{version} {issue} {ca} {pver} {fm}"
            );
        }
        for version in [0, 6, u16::MAX] {
            assert_eq!(
                check_manifest_shape(&shaped(version, true, false, false, false)),
                Err(VerifyError::UnsupportedManifestVersion(version))
            );
        }
        // The text-field bounds are each exact.
        let at_limit = |mutate: &dyn Fn(&mut Manifest)| {
            let mut manifest = shaped(2, true, false, false, false);
            mutate(&mut manifest);
            check_manifest_shape(&manifest)
        };
        assert_eq!(
            at_limit(&|m| m.release = "r".repeat(MAX_RELEASE_BYTES)),
            Ok(())
        );
        assert!(at_limit(&|m| m.release = "r".repeat(MAX_RELEASE_BYTES + 1)).is_err());
        assert_eq!(
            at_limit(&|m| m.facility = "F".repeat(MAX_FACILITY_BYTES)),
            Ok(())
        );
        assert!(at_limit(&|m| m.facility = "F".repeat(MAX_FACILITY_BYTES + 1)).is_err());
        assert_eq!(
            at_limit(&|m| m.change_ref = "c".repeat(MAX_CHANGE_REF_BYTES)),
            Ok(())
        );
        assert!(at_limit(&|m| m.change_ref = "c".repeat(MAX_CHANGE_REF_BYTES + 1)).is_err());
        assert!(at_limit(&|m| {
            m.reader_min = 2;
            m.reader_max = 1;
        })
        .is_err());
    }

    // Mutation killed: change the package size limit by dropping or combining one component's
    // allowance, or let the flag mask drift from the two v5 companions.
    // REQ: OA-ADAPT-004
    #[test]
    fn the_package_limit_sums_each_component_allowance_and_the_flag_mask_covers_both_flags() {
        assert_eq!(
            MAX_PACKAGE_BYTES,
            MAX_SNAPSHOT_BYTES as u64 + 1024 + oa_ca::CA_PRESET_MAX_BYTES as u64 + 16 * 1024 + 4096
        );
        assert_eq!(V5_KNOWN_FLAGS, V5_CA_PRESET | V5_PVER_CATALOG);
        assert_eq!(V5_CA_PRESET & V5_PVER_CATALOG, 0);
    }

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn sample() -> (Model, Vec<u8>) {
        let model = empty_model(Meta {
            nasr_effective: 20_261_029,
            cifp_cycle: 2611,
            artcc: "ZAU".to_owned(),
            buffer_m: 92_600,
            nasr_sha256: [0x11; 32],
            cifp_sha256: [0x22; 32],
        });
        let bytes = encode(&model).expect("synthetic empty model encodes");
        (model, bytes)
    }

    fn temp_root(label: &str) -> PathBuf {
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("oa-g2-{label}-{}-{serial}", std::process::id()))
    }

    fn make_package() -> (PathBuf, Digest) {
        let (_, bytes) = sample();
        let root = temp_root("package");
        let pin = write_new_package(&root, &bytes, "test-1", "ZAU", "CHG-17")
            .expect("synthetic package writes");
        (root, pin)
    }

    // REQ: OA-ADAPT-004, OA-CA-036, OA-SAF-022
    #[test]
    fn v3_issued_facility_preset_roundtrips_exact_body_and_refuses_identity_damage() {
        let (snapshot_model, snapshot) = sample();
        let _ = snapshot_model;
        let (previous_root, previous_pin) = make_package();
        let root = temp_root("ca-preset-v3");
        let body = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-1000,60000,9260,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\nvolume=box,400000000,450000000,-900000000,-850000000,0,60000,5556,1000\n";
        let (version, pin) = issue_new_package_with_ca_preset(
            &root,
            &snapshot,
            body,
            "release",
            "ZAU",
            "preset-change",
            &previous_root,
            previous_pin,
            ChangeClass::Initial,
            "issuer-a",
            "approver-b",
            "facility minima update",
        )
        .expect("v3 package issues and verifies by readback");
        assert_eq!(version, 1);
        let verified = verify_current(&root, pin).expect("v3 manifest and both components verify");
        assert_eq!(verified.ca_preset_bytes(), Some(body.as_slice()));
        assert_eq!(verified.identity().ca_preset_sha256, Some(sha256(body)));
        assert_eq!(verified.identity().adaptation_version, Some(1));
        assert!(oa_ca::ca_preset_parse(body, "ZNY").is_err());
        assert!(issue_new_package_with_ca_preset(
            &temp_root("bad-facility"),
            &snapshot,
            body,
            "release",
            "ZNY",
            "change",
            &previous_root,
            previous_pin,
            ChangeClass::Initial,
            "issuer-a",
            "approver-b",
            "reason",
        )
        .is_err());
        fs::write(root.join(CA_PRESET_FILE), b"corrupt").expect("corrupt synthetic component");
        assert!(verify_current(&root, pin).is_err());
        let _ = fs::remove_dir_all(previous_root);
        let _ = fs::remove_dir_all(root);
    }

    // Derivation: a preset with a byte that is not text is refused at issue, and the refusal names
    // the 1-based line that holds it: here the third, after two line breaks.
    // REQ: OA-CA-036
    #[test]
    fn an_issued_preset_with_a_byte_that_is_not_text_is_refused_with_its_line() {
        let (_, snapshot) = sample();
        let (previous_root, previous_pin) = make_package();
        let root = temp_root("ca-preset-bad-byte");
        let mut body = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-1000,60000,9260,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\n".to_vec();
        body[30] = 0xff;
        let error = issue_new_package_with_ca_preset(
            &root,
            &snapshot,
            &body,
            "release",
            "ZAU",
            "change",
            &previous_root,
            previous_pin,
            ChangeClass::Initial,
            "issuer-a",
            "approver-b",
            "reason",
        )
        .expect_err("a preset with a byte that is not text is refused");
        assert_eq!(
            error.to_string(),
            "manifest field CA preset is invalid: line 3 is not text"
        );
        let _ = fs::remove_dir_all(previous_root);
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-CERT-001
    #[test]
    fn v4_issued_pver_catalog_is_bound_and_component_damage_is_refused() {
        let (_, snapshot) = sample();
        let (previous_root, previous_pin) = make_package();
        let root = temp_root("pver-catalog-v4");
        let catalog = b"schema,synthetic-pver-v1\nsynthetic-pver-v1,full,T1,410000000,-870000000,1.0,2.0,100.0,1.0\n";
        let (version, pin) = issue_new_package_with_pver_catalog(
            &root,
            &snapshot,
            catalog,
            None,
            "release",
            "ZAU",
            "pver-catalog",
            &previous_root,
            previous_pin,
            ChangeClass::Initial,
            "issuer-a",
            "approver-b",
            "issued synthetic PVER targets",
        )
        .expect("v4 catalog package issues and verifies by readback");
        assert_eq!(version, 1);
        let verified = verify_current(&root, pin).expect("v4 package verifies");
        assert_eq!(verified.pver_catalog_bytes(), Some(catalog.as_slice()));
        assert_eq!(
            verified.identity().pver_catalog_sha256,
            Some(sha256(catalog))
        );
        assert_eq!(verified.identity().adaptation_version, Some(1));
        assert!(verified.ca_preset_bytes().is_none());
        fs::write(root.join(PVER_CATALOG_FILE), b"tampered").expect("tamper synthetic catalog");
        assert!(verify_current(&root, pin).is_err());
        let _ = fs::remove_dir_all(previous_root);
        let _ = fs::remove_dir_all(root);
    }

    const FM_BODY: &[u8] = b"OAFM-1\nfacility=ZAU\npair=KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n";
    const CA_BODY: &[u8] = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-1000,60000,9260,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\nvolume=box,400000000,450000000,-900000000,-850000000,0,60000,5556,1000\n";
    const PV_BODY: &[u8] = b"schema,synthetic-pver-v1\nsynthetic-pver-v1,full,T1,410000000,-870000000,1.0,2.0,100.0,1.0\n";

    fn issue_v5(
        label: &str,
        final_monitor: &[u8],
        ca_preset: Option<&[u8]>,
        pver_catalog: Option<&[u8]>,
    ) -> (PathBuf, Digest, PathBuf, Digest) {
        let (_, snapshot) = sample();
        let (previous_root, previous_pin) = make_package();
        let root = temp_root(label);
        let (version, pin) = issue_new_package_with_final_monitor(
            &root,
            &IssueComponents {
                snapshot: &snapshot,
                final_monitor,
                ca_preset,
                pver_catalog,
            },
            &IssueRequest {
                release: "release",
                facility: "ZAU",
                change_ref: "final-monitor",
                previous_root: &previous_root,
                previous_manifest_sha256: previous_pin,
                change_class: ChangeClass::Initial,
                issuer_principal_id: "issuer-a",
                approver_principal_id: "approver-b",
                reason: "issued parallel-final pairs",
            },
        )
        .expect("v5 package issues and verifies by readback");
        assert_eq!(version, 1);
        (root, pin, previous_root, previous_pin)
    }

    // Mutation killed: drop the companion from the bound identity, accept a changed byte, or
    // accept a companion the manifest does not name.
    // REQ: OA-RWY-014, OA-ADAPT-004
    #[test]
    fn v5_binds_the_final_monitor_companion_and_every_optional_companion_combination() {
        for (label, ca, pver) in [
            ("v5-none", None, None),
            ("v5-ca", Some(CA_BODY), None),
            ("v5-pver", None, Some(PV_BODY)),
            ("v5-both", Some(CA_BODY), Some(PV_BODY)),
        ] {
            let (root, pin, previous_root, _) = issue_v5(label, FM_BODY, ca, pver);
            let verified = verify_current(&root, pin).expect("v5 manifest and companions verify");
            assert_eq!(verified.final_monitor_bytes(), Some(FM_BODY));
            assert_eq!(
                verified.identity().final_monitor_sha256,
                Some(sha256(FM_BODY))
            );
            assert_eq!(verified.ca_preset_bytes(), ca);
            assert_eq!(verified.pver_catalog_bytes(), pver);
            assert_eq!(verified.identity().ca_preset_sha256, ca.map(sha256));
            assert_eq!(verified.identity().pver_catalog_sha256, pver.map(sha256));
            assert_eq!(verified.identity().adaptation_version, Some(1));
            fs::write(root.join(FINAL_MONITOR_FILE), b"tampered")
                .expect("tamper synthetic companion");
            assert!(verify_current(&root, pin).is_err());
            let _ = fs::remove_dir_all(previous_root);
            let _ = fs::remove_dir_all(root);
        }
    }

    // Mutation killed: skip the facility or schema check on the companion at issue or at verify.
    // REQ: OA-RWY-014, OA-ADAPT-004
    #[test]
    fn v5_refuses_a_companion_for_another_facility_or_of_another_schema() {
        let (_, snapshot) = sample();
        let (previous_root, previous_pin) = make_package();
        let components = |body: &'static [u8]| IssueComponents {
            snapshot: &snapshot,
            final_monitor: body,
            ca_preset: None,
            pver_catalog: None,
        };
        let request = |facility: &'static str| IssueRequest {
            release: "release",
            facility,
            change_ref: "final-monitor",
            previous_root: &previous_root,
            previous_manifest_sha256: previous_pin,
            change_class: ChangeClass::Initial,
            issuer_principal_id: "issuer-a",
            approver_principal_id: "approver-b",
            reason: "issued parallel-final pairs",
        };
        let wrong_facility: &[u8] = b"OAFM-1\nfacility=ZMP\n";
        let bad_schema: &[u8] = b"OAFM-2\nfacility=ZAU\n";
        let empty: &[u8] = b"";
        for (body, expected) in [
            (
                wrong_facility,
                "final-monitor adaptation schema or facility",
            ),
            (bad_schema, "final-monitor adaptation schema or facility"),
        ] {
            let root = temp_root("v5-refused");
            assert_eq!(
                issue_new_package_with_final_monitor(&root, &components(body), &request("ZAU")),
                Err(VerifyError::InvalidField(expected))
            );
            assert!(!root.exists(), "a refused issue writes no directory");
        }
        let root = temp_root("v5-empty");
        assert_eq!(
            issue_new_package_with_final_monitor(&root, &components(empty), &request("ZAU")),
            Err(VerifyError::Oversize("final-monitor adaptation"))
        );
        let big = vec![b'x'; oa_runway::adaptation::FINAL_ADAPTATION_MAX_BYTES + 1];
        let big: &'static [u8] = Box::leak(big.into_boxed_slice());
        assert_eq!(
            issue_new_package_with_final_monitor(&root, &components(big), &request("ZAU")),
            Err(VerifyError::Oversize("final-monitor adaptation"))
        );
        assert!(!root.exists());
        let _ = fs::remove_dir_all(previous_root);
    }

    // Mutation killed: accept a v5 manifest whose component flags disagree with its count or its
    // own companion metadata, or a package whose files disagree with the manifest.
    // REQ: OA-ADAPT-004
    #[test]
    fn v5_manifest_flags_and_package_files_must_agree() {
        let (root, pin, previous_root, _) = issue_v5("v5-flags", FM_BODY, Some(CA_BODY), None);
        let manifest_bytes = fs::read(root.join(MANIFEST_FILE)).expect("read manifest");
        let parsed = parse_manifest(&manifest_bytes).expect("canonical v5 manifest parses");
        assert_eq!(parsed.schema_version, FINAL_MONITOR_MANIFEST_VERSION);
        assert!(parsed.ca_preset.is_some() && parsed.pver_catalog.is_none());
        assert!(parsed.final_monitor.is_some());
        let flags_at = ISSUED_HEADER_BYTES;
        assert_eq!(manifest_bytes.get(flags_at), Some(&V5_CA_PRESET));
        // Another flag value with the same popcount is another well-formed manifest (the pin
        // would differ); the three below promise a different number of companions than counted.
        let mut other = manifest_bytes.clone();
        other[flags_at] = V5_PVER_CATALOG;
        let other = parse_manifest(&other).expect("same count, other companion, is canonical");
        assert!(other.ca_preset.is_none() && other.pver_catalog.is_some());
        for (flags, count) in [(0, 3u8), (V5_KNOWN_FLAGS, 3), (4, 3)] {
            let mut damaged = manifest_bytes.clone();
            damaged[flags_at] = flags;
            assert_eq!(
                parse_manifest(&damaged),
                Err(VerifyError::WrongComponentCount(count)),
                "flags {flags:#04b}"
            );
        }
        // One component fewer than the flags promise: the count byte is at offset 17.
        let mut short = manifest_bytes.clone();
        short[17] = 2;
        assert_eq!(
            parse_manifest(&short),
            Err(VerifyError::WrongComponentCount(2))
        );
        // A companion file the manifest does not name is refused, and a named one that is gone.
        fs::write(root.join(PVER_CATALOG_FILE), PV_BODY).expect("extra component");
        assert!(verify_current(&root, pin).is_err());
        fs::remove_file(root.join(PVER_CATALOG_FILE)).expect("remove extra component");
        verify_current(&root, pin).expect("restored package verifies");
        fs::remove_file(root.join(FINAL_MONITOR_FILE)).expect("remove named component");
        assert!(verify_current(&root, pin).is_err());
        let _ = fs::remove_dir_all(previous_root);
        let _ = fs::remove_dir_all(root);
    }

    // Mutation killed: a package of an earlier schema that carries a final-monitor file, or a v5
    // package with no pair, both must be told apart from "no final monitor".
    // REQ: OA-RWY-014, OA-ADAPT-004
    #[test]
    fn an_earlier_schema_names_no_pair_and_a_v5_body_may_name_none() {
        let (root, pin) = make_package();
        let verified = verify_current(&root, pin).expect("legacy package verifies");
        assert!(verified.final_monitor_bytes().is_none());
        assert!(verified.identity().final_monitor_sha256.is_none());
        fs::write(root.join(FINAL_MONITOR_FILE), FM_BODY).expect("unreferenced component");
        assert!(verify_current(&root, pin).is_err());
        let _ = fs::remove_dir_all(root);
        let none: &[u8] = b"OAFM-1\nfacility=ZAU\n";
        let (root, pin, previous_root, _) = issue_v5("v5-no-pair", none, None, None);
        let verified = verify_current(&root, pin).expect("a body with no pair is a valid issue");
        let parsed = oa_runway::adaptation::final_adaptation_parse(
            verified.final_monitor_bytes().expect("companion present"),
            "ZAU",
        )
        .expect("parses");
        assert_eq!(parsed.n_pairs, 0);
        let _ = fs::remove_dir_all(previous_root);
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-001, OA-ADAPT-002
    #[test]
    fn verifies_independent_pin_and_decodes_the_hashed_component() {
        let (root, pin) = make_package();
        let verified = verify_current(&root, pin).expect("package verifies");
        assert_eq!(verified.model().meta.artcc, "ZAU");
        assert_eq!(verified.identity().release, "test-1");
        assert_eq!(verified.identity().change_ref, "CHG-17");
        assert_ne!(
            verified.identity().manifest_sha256,
            verified.identity().snapshot_sha256
        );
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-003
    #[test]
    fn issue_chains_exactly_one_version_and_records_field_change_approval_claims() {
        let (baseline_model, bytes) = sample();
        let previous_root = temp_root("issue-previous");
        let previous_pin = write_new_package(&previous_root, &bytes, "legacy", "ZAU", "BASE-1")
            .expect("legacy baseline package writes");
        let first_root = temp_root("issue-first");
        let (first_version, first_pin) = issue_new_package(
            &first_root,
            &bytes,
            "adapt-1",
            "ZAU",
            "CHG-1",
            &previous_root,
            previous_pin,
            ChangeClass::Initial,
            "issuer-1",
            "approver-2",
            "initial issue",
        )
        .expect("initial issue is version one");
        assert_eq!(first_version, 1);
        let first = verify_current(&first_root, first_pin).expect("issued package verifies");
        assert_eq!(first.identity().adaptation_version, Some(1));
        assert_eq!(
            first
                .identity()
                .issue
                .as_ref()
                .map(|item| item.change_class),
            Some(ChangeClass::Initial)
        );
        assert_eq!(
            first
                .identity()
                .issue
                .as_ref()
                .map(|item| item.previous_manifest_sha256),
            Some(previous_pin)
        );

        // A real adaptation field changes: the selected NASR/CIFP buffer is one metre larger.
        // Keep this synthetic value within the ordinary valid model range and encode it through
        // the same snapshot codec used by package verification.
        let mut changed_model = baseline_model.clone();
        changed_model.meta.buffer_m += 1;
        assert_ne!(changed_model, baseline_model);
        let changed_bytes = encode(&changed_model).expect("field-changed model encodes");
        assert_ne!(changed_bytes, bytes);

        let second_root = temp_root("issue-second");
        let (second_version, second_pin) = issue_new_package(
            &second_root,
            &changed_bytes,
            "adapt-2",
            "ZAU",
            "FIELD-1",
            &first_root,
            first_pin,
            ChangeClass::FieldChange,
            "issuer-3",
            "approver-4",
            "sector field correction",
        )
        .expect("field change uses the same issue command at the next version");
        assert_eq!(second_version, 2);
        let second =
            verify_current(&second_root, second_pin).expect("second issued package verifies");
        let metadata = second
            .identity()
            .issue
            .as_ref()
            .expect("issue metadata present");
        assert_eq!(metadata.adaptation_version, 2);
        assert_eq!(metadata.change_class, ChangeClass::FieldChange);
        assert_eq!(metadata.issuer_principal_id, "issuer-3");
        assert_eq!(metadata.approver_principal_id, "approver-4");
        assert_eq!(metadata.reason, "sector field correction");
        assert_eq!(metadata.previous_manifest_sha256, first_pin);
        assert_ne!(
            second.identity().snapshot_sha256,
            first.identity().snapshot_sha256
        );
        assert_eq!(second.identity().snapshot_sha256, sha256(&changed_bytes));
        assert_eq!(second.model(), &changed_model);
        assert!(matches!(
            verify_current(&second_root, first_pin),
            Err(VerifyError::ManifestIdentityMismatch { .. })
        ));
        let _ = fs::remove_dir_all(previous_root);
        let _ = fs::remove_dir_all(first_root);
        let _ = fs::remove_dir_all(second_root);
    }

    // REQ: OA-ADAPT-003
    #[test]
    fn issue_refuses_wrong_initial_class_same_principal_and_wrong_previous_pin() {
        let (_, bytes) = sample();
        let previous_root = temp_root("issue-refusal-previous");
        let pin = write_new_package(&previous_root, &bytes, "legacy", "ZAU", "BASE-2")
            .expect("legacy baseline package writes");
        let wrong_class_root = temp_root("issue-refusal-class");
        assert!(issue_new_package(
            &wrong_class_root,
            &bytes,
            "adapt-2",
            "ZAU",
            "CHG-2",
            &previous_root,
            pin,
            ChangeClass::Routine,
            "issuer-1",
            "approver-2",
            "initial class required for first issue",
        )
        .is_err());
        assert!(!wrong_class_root.exists());
        let same_principal_root = temp_root("issue-refusal-principal");
        assert!(issue_new_package(
            &same_principal_root,
            &bytes,
            "adapt-1",
            "ZAU",
            "CHG-3",
            &previous_root,
            pin,
            ChangeClass::Initial,
            "same",
            "same",
            "distinct principals required",
        )
        .is_err());
        assert!(!same_principal_root.exists());
        let wrong_pin_root = temp_root("issue-refusal-pin");
        assert!(issue_new_package(
            &wrong_pin_root,
            &bytes,
            "adapt-1",
            "ZAU",
            "CHG-4",
            &previous_root,
            [0; 32],
            ChangeClass::Initial,
            "issuer-1",
            "approver-2",
            "pin must match",
        )
        .is_err());
        assert!(!wrong_pin_root.exists());
        let _ = fs::remove_dir_all(previous_root);
    }

    // REQ: OA-ADAPT-002
    #[test]
    fn manifest_identity_comes_only_from_the_exact_snapshot_bytes() {
        let (model, snapshot) = sample();
        let mut different_same_facility = model.clone();
        different_same_facility.meta.nasr_effective = 20_261_101;
        assert_eq!(different_same_facility.meta.artcc, model.meta.artcc);
        assert_ne!(different_same_facility, model);
        let other_bytes = encode(&different_same_facility).expect("different synthetic model");

        let (manifest_bytes, pin) = manifest_for_snapshot(&snapshot, "test-1", "ZAU", "CHG-17")
            .expect("manifest is derived from the supplied snapshot");
        let manifest = parse_manifest(&manifest_bytes).expect("canonical manifest");
        let verified = decode_verified(manifest, pin, snapshot.clone(), None, None, None)
            .expect("verified model is decoded from the exact snapshot bytes");
        assert_eq!(verified.model(), &model);
        assert_ne!(verified.model(), &different_same_facility);
        assert_ne!(sha256(&snapshot), sha256(&other_bytes));
        assert_eq!(verified.identity().snapshot_sha256, sha256(&snapshot));
    }

    // REQ: OA-ADAPT-001
    #[test]
    fn wrong_external_identity_refuses_before_component_activation() {
        let (root, pin) = make_package();
        let mut wrong = pin;
        wrong[0] ^= 1;
        assert!(matches!(
            verify_current(&root, wrong),
            Err(VerifyError::ManifestIdentityMismatch { .. })
        ));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-002
    #[test]
    fn changed_component_with_unchanged_manifest_is_refused() {
        let (root, pin) = make_package();
        let path = root.join(SNAPSHOT_FILE);
        let mut bytes = fs::read(&path).expect("read synthetic snapshot");
        let last = bytes.len().checked_sub(1).expect("nonempty snapshot");
        bytes[last] ^= 1;
        fs::write(path, bytes).expect("mutate synthetic snapshot");
        assert!(matches!(
            verify_current(&root, pin),
            Err(VerifyError::ComponentDigestMismatch { .. })
        ));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-001
    #[test]
    fn changed_local_manifest_with_unchanged_external_pin_is_refused() {
        let (root, pin) = make_package();
        let path = root.join(MANIFEST_FILE);
        let mut bytes = fs::read(&path).expect("read synthetic manifest");
        let release_start = FIXED_HEADER_BYTES;
        let release_byte = bytes
            .get_mut(release_start)
            .expect("release identifier byte");
        *release_byte = b'x';
        fs::write(path, bytes).expect("mutate local manifest");
        assert!(matches!(
            verify_current(&root, pin),
            Err(VerifyError::ManifestIdentityMismatch { .. })
        ));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-001, OA-ADAPT-002
    #[test]
    fn extra_unreferenced_file_and_missing_component_are_refused() {
        let (root, pin) = make_package();
        fs::write(root.join("extra.bin"), b"synthetic").expect("write extra file");
        assert!(matches!(
            verify_current(&root, pin),
            Err(VerifyError::InvalidField("unreferenced package component"))
        ));
        fs::remove_file(root.join("extra.bin")).expect("remove extra file");
        // Either required file missing alone is the inventory refusal, not a later one.
        let snapshot = fs::read(root.join(SNAPSHOT_FILE)).expect("read snapshot component");
        fs::remove_file(root.join(SNAPSHOT_FILE)).expect("remove snapshot component");
        assert!(matches!(
            verify_current(&root, pin),
            Err(VerifyError::InvalidField("package component set"))
        ));
        fs::write(root.join(SNAPSHOT_FILE), &snapshot).expect("restore snapshot component");
        let manifest = fs::read(root.join(MANIFEST_FILE)).expect("read manifest component");
        fs::remove_file(root.join(MANIFEST_FILE)).expect("remove manifest component");
        assert!(matches!(
            verify_current(&root, pin),
            Err(VerifyError::InvalidField("package component set"))
        ));
        fs::write(root.join(MANIFEST_FILE), manifest).expect("restore manifest component");
        assert!(verify_current(&root, pin).is_ok());
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-001
    #[test]
    fn truncation_and_unsupported_schema_are_counted_refusals() {
        let (root, _) = make_package();
        let path = root.join(MANIFEST_FILE);
        let truncated = MAGIC.to_vec();
        fs::write(&path, &truncated).expect("write truncated manifest");
        assert_eq!(parse_manifest(&truncated), Err(VerifyError::Truncated));
        let (_, snapshot) = sample();
        let (mut unsupported, _) = manifest_for_snapshot(&snapshot, "test-1", "ZAU", "CHG-17")
            .expect("valid synthetic manifest");
        unsupported[8..10].copy_from_slice(&99u16.to_le_bytes());
        assert!(matches!(
            parse_manifest(&unsupported),
            Err(VerifyError::UnsupportedManifestVersion(99))
        ));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-002
    #[test]
    fn oversized_declared_component_is_refused_before_component_read() {
        let (root, _) = make_package();
        let path = root.join(MANIFEST_FILE);
        let mut bytes = fs::read(&path).expect("read synthetic manifest");
        bytes[18..26].copy_from_slice(&u64::MAX.to_le_bytes());
        let pin = sha256(&bytes);
        fs::write(path, bytes).expect("write oversized declaration");
        assert!(matches!(
            verify_current(&root, pin),
            Err(VerifyError::Oversize("snapshot declared by manifest"))
        ));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-002
    #[test]
    fn declared_component_length_must_match_inventory_before_read() {
        let (root, _) = make_package();
        let path = root.join(MANIFEST_FILE);
        let bytes = fs::read(&path).expect("read synthetic manifest");
        let mut manifest = parse_manifest(&bytes).expect("canonical manifest");
        manifest.snapshot_len = manifest
            .snapshot_len
            .checked_add(1)
            .expect("bounded length");
        let changed = encode_manifest(&manifest).expect("encode changed synthetic manifest");
        let pin = sha256(&changed);
        fs::write(path, changed).expect("write synthetic length mismatch");
        assert!(matches!(
            verify_current(&root, pin),
            Err(VerifyError::ComponentLengthMismatch { expected, actual })
                if expected == manifest.snapshot_len && actual.checked_add(1) == Some(expected)
        ));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-001
    #[test]
    fn unsupported_reader_api_range_refuses_even_with_matching_new_pin() {
        let (root, _) = make_package();
        let path = root.join(MANIFEST_FILE);
        let mut bytes = fs::read(&path).expect("read synthetic manifest");
        bytes[10..12].copy_from_slice(&2u16.to_le_bytes());
        bytes[12..14].copy_from_slice(&2u16.to_le_bytes());
        let updated_pin = sha256(&bytes);
        fs::write(path, bytes).expect("write synthetic reader range");
        assert!(matches!(
            verify_current(&root, updated_pin),
            Err(VerifyError::UnsupportedReader { min: 2, max: 2 })
        ));
        let _ = fs::remove_dir_all(root);
    }

    // REQ: OA-ADAPT-001
    #[test]
    fn absent_package_root_is_a_named_read_refusal() {
        let root = temp_root("absent");
        assert!(matches!(
            verify_current(&root, [0; 32]),
            Err(VerifyError::Read(_))
        ));
    }

    // REQ: OA-ADAPT-001
    #[test]
    fn symlinked_component_path_is_refused_before_open() {
        use std::os::unix::fs::symlink;

        let (root, pin) = make_package();
        let source = root.join(SNAPSHOT_FILE);
        let outside = root.with_extension("snapshot-copy");
        fs::rename(&source, &outside).expect("move synthetic component");
        symlink(&outside, &source).expect("link synthetic component");
        assert!(matches!(
            verify_current(&root, pin),
            Err(VerifyError::InvalidField(
                "package entries must be regular files"
            ))
        ));
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_file(outside);
    }

    #[test]
    fn noncanonical_pin_and_facility_mismatch_refuse() {
        assert!(parse_pin(&"A".repeat(64)).is_err());
        let (_, bytes) = sample();
        assert!(matches!(
            manifest_for_snapshot(&bytes, "test-1", "ZLC", "CHG-17"),
            Err(VerifyError::FacilityMismatch { .. })
        ));
        assert!(manifest_for_snapshot(&bytes, "../bad", "ZAU", "CHG-17").is_err());
        assert!(manifest_for_snapshot(&bytes, "test-1", "ZAU", "../outside").is_err());
    }
}

//! The `oa-adapt` command line. **Shell** (B1, B7): argument parsing, file reads and writes, output.
//! All decisions are made by the core modules it calls.
//!
//! ```text
//! oa-adapt build --nasr <zip> --cifp <zip> --artcc ZAU [--buffer-nm 50]
//!                [--expect-sha256 <file>=<hex>]... --out <snapshot>
//!                [--terminal <facility> --unit <center>:<unit>... [--parent <ARTCC>]...]
//! oa-adapt diff <a> <b>
//! oa-adapt package --snapshot <snapshot> --out-root <new-directory> --release <id>
//!                   --facility <ARTCC> --change-ref <approved-record>
//! oa-adapt issue --snapshot <snapshot> --out-root <new-directory> --previous-package-root <dir>
//!                 --previous-manifest-sha256 <hex> --release <id> --facility <ARTCC>
//!                 --change-ref <record> --change-class initial|routine|field-change
//!                 --issuer <principal-id> --approver <principal-id> --reason <text>
//!                 --audit-registry <file> --audit-registry-sha256 <sha256>
//!                 --audit-log <file> --audit-count <n> --audit-tail <sha256>
//!                 --audit-principal <numeric-id> --audit-role monitor|operate|configure
//!                 --audit-time-ns <n>
//! oa-adapt approve --package-root <dir> --expected-manifest-sha256 <hex>
//!                  --audit-registry <file> --audit-registry-sha256 <hex> --audit-principal <id>
//! oa-adapt fleet-check --issued-package-root <dir> --expected-manifest-sha256 <hex>
//!                       --expected <processor-list.tsv> --reports-dir <dir>
//!                       --previous-epoch <number> --epoch <number> --clock-domain-id <number>
//!                       --query-time-ns <number> --freshness-limit-ns <number>
//! ```
//!
//! `build` writes `<snapshot>` and `<snapshot>.report.txt`. `diff` prints to standard output.

use oa_airspace::build::{BuildParams, MAX_ARTCC_LEN, MAX_BUFFER_M, NM_M};
use oa_airspace::diff::{diff_models, render_diff};
use oa_airspace::load::{parse_expectation, Expectation, LoadError};
use oa_airspace::report::{render_report, ReportInput};
use oa_airspace::snapshot::{decode, encode, MAX_SNAPSHOT_BYTES};
use oa_airspace::terminal::Unit;
use oa_airspace::terminal_build::{build_terminal, TerminalSpec};
use oa_sha256::{sha256, to_hex};
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Reads the two archives through the private path guard before passing exact bytes to the
/// reusable parser. The parser itself remains path-policy neutral.
pub fn load_files(
    nasr: &Path,
    cifp: &Path,
    expect: &[Expectation],
) -> Result<oa_airspace::sources::Sources, LoadError> {
    let name = |path: &Path| {
        path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    };
    let nasr_name = name(nasr);
    let cifp_name = name(cifp);
    let nasr_bytes = oa_sealed::open(nasr)
        .map_err(oa_zip::ZipError::Io)
        .and_then(oa_zip::read_archive)
        .map_err(|source| LoadError::Zip {
            archive: nasr_name.clone(),
            source,
        })?;
    let cifp_bytes = oa_sealed::open(cifp)
        .map_err(oa_zip::ZipError::Io)
        .and_then(oa_zip::read_archive)
        .map_err(|source| LoadError::Zip {
            archive: cifp_name.clone(),
            source,
        })?;
    oa_airspace::load::load_bytes(&nasr_name, &nasr_bytes, &cifp_name, &cifp_bytes, expect)
}

/// Default selection buffer, nautical miles.
pub const DEFAULT_BUFFER_NM: f64 = 50.0;
const MAX_PACKAGE_ARGUMENT_BYTES: usize = 4096;

/// Why a command failed; `Display` is the message printed to the user.
#[derive(Debug)]
pub enum CliError {
    /// The arguments do not match the usage.
    Usage(String),
    /// A step failed; the text names the step and the cause.
    Failed(String),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Usage(m) => write!(f, "{m}\n\n{USAGE}"),
            CliError::Failed(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for CliError {}

/// The usage text.
pub const USAGE: &str = "usage:
  oa-adapt build --nasr <zip> --cifp <zip> --artcc <ID> [--buffer-nm <NM>]
                 [--expect-sha256 <file>=<hex>]... [--allow-cycle-mismatch] [--route-reference]
                 --out <snapshot>
  oa-adapt diff <snapshot-a> <snapshot-b>
  oa-adapt package --snapshot <snapshot> --out-root <new-directory> --release <id>
                   --facility <ARTCC> --change-ref <approved-record>
  oa-adapt issue --snapshot <snapshot> --out-root <new-directory> --previous-package-root <dir>
                 --previous-manifest-sha256 <hex> --release <id> --facility <ARTCC>
                 --change-ref <record> --change-class initial|routine|field-change
                 --issuer <principal-id> --approver <principal-id> --reason <text>
                 --audit-registry <file> --audit-registry-sha256 <sha256>
                 --audit-log <file> --audit-count <n> --audit-tail <sha256>
                 --audit-principal <numeric-id> --audit-role monitor|operate|configure
                 --audit-time-ns <n>
  oa-adapt approve --package-root <dir> --expected-manifest-sha256 <hex>
                   --audit-registry <file> --audit-registry-sha256 <hex> --audit-principal <id>
  oa-adapt fleet-check --issued-package-root <dir> --expected-manifest-sha256 <hex>
                       --expected <processor-list.tsv> --reports-dir <dir>
                       --previous-epoch <number> --epoch <number> --clock-domain-id <number>
                       --query-time-ns <number> --freshness-limit-ns <number>
  oa-adapt route --snapshot <snapshot> --steps <identity-qualified instructions>
  oa-adapt route --package-root <directory> --expected-manifest-sha256 <hex> --steps <instructions>";

fn failed(step: &str, e: impl fmt::Display) -> CliError {
    CliError::Failed(format!("{step}: {e}"))
}

/// Parsed `build` arguments.
#[derive(Clone, Debug, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct BuildArgs {
    pub nasr: PathBuf,
    pub cifp: PathBuf,
    pub artcc: String,
    /// `--parent`, repeated: the further parent centers of a terminal facility.
    pub more_artccs: Vec<String>,
    pub buffer_m: u32,
    pub expect: Vec<Expectation>,
    pub out: PathBuf,
    /// `--allow-cycle-mismatch`.
    pub allow_cycle_mismatch: bool,
    /// `--route-reference`: every NASR fix, navaid, airport and airway of the country
    /// (OA-FLT-073), procedures and volumes still those of the area.
    pub route_reference: bool,
    /// `--terminal`: the model is of this terminal facility, its first parent `artcc`
    /// (OA-ASP-084).
    pub terminal: Option<TerminalSpec>,
}

/// A `--buffer-nm` value to whole metres; rejects non-finite, negative and over-limit values.
pub fn parse_buffer_nm(text: &str) -> Result<u32, CliError> {
    let nm: f64 = text
        .parse()
        .map_err(|_| CliError::Usage(format!("--buffer-nm {text:?} is not a number")))?;
    let m = nm * NM_M;
    if !m.is_finite() || m < 0.0 || m > f64::from(MAX_BUFFER_M) {
        return Err(CliError::Usage(format!(
            "--buffer-nm {text} is outside 0 to {} NM",
            f64::from(MAX_BUFFER_M) / NM_M
        )));
    }
    // In range and finite, so the rounded value fits.
    Ok(m.round() as u32)
}

fn need<T>(v: Option<T>, flag: &str) -> Result<T, CliError> {
    v.ok_or_else(|| CliError::Usage(format!("missing {flag}")))
}

/// Stores a flag's value; a flag given twice is an error, not "the last one wins".
fn set_once<T>(slot: &mut Option<T>, flag: &str, v: T) -> Result<(), CliError> {
    if slot.is_some() {
        return Err(CliError::Usage(format!("{flag} given more than once")));
    }
    *slot = Some(v);
    Ok(())
}

/// An ARTCC identifier: 1 to [`MAX_ARTCC_LEN`] ASCII letters or digits.
pub fn parse_artcc(text: &str) -> Result<String, CliError> {
    let ok = !text.is_empty()
        && text.len() <= MAX_ARTCC_LEN
        && text.bytes().all(|b| b.is_ascii_alphanumeric());
    if !ok {
        return Err(CliError::Usage(format!(
            "--artcc {text:?} is not 1 to {MAX_ARTCC_LEN} letters or digits"
        )));
    }
    Ok(text.to_string())
}

/// Parses the arguments after `build`.
pub fn parse_build_args(args: &[String]) -> Result<BuildArgs, CliError> {
    let mut nasr = None;
    let mut cifp = None;
    let mut artcc = None;
    let mut buffer_m = None;
    let mut expect = Vec::new();
    let mut out = None;
    let mut allow_cycle_mismatch = false;
    let mut route_reference = false;
    let mut facility = None;
    let mut more_artccs = Vec::new();
    let mut units = Vec::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        // A value is the next argument; a missing, empty or flag-looking one is an error (a
        // forgotten value would otherwise swallow the next flag).
        let mut value = |what: &str| match it.next() {
            None => Err(CliError::Usage(format!("{what} needs a value"))),
            Some(v) if v.is_empty() || v.starts_with("--") => Err(CliError::Usage(format!(
                "{what} needs a value, found {v:?}"
            ))),
            Some(v) => Ok(v.clone()),
        };
        match flag.as_str() {
            "--nasr" => set_once(&mut nasr, "--nasr", PathBuf::from(value("--nasr")?))?,
            "--cifp" => set_once(&mut cifp, "--cifp", PathBuf::from(value("--cifp")?))?,
            "--artcc" => set_once(&mut artcc, "--artcc", parse_artcc(&value("--artcc")?)?)?,
            "--buffer-nm" => set_once(
                &mut buffer_m,
                "--buffer-nm",
                parse_buffer_nm(&value("--buffer-nm")?)?,
            )?,
            "--expect-sha256" => {
                let v = value("--expect-sha256")?;
                let e = parse_expectation(&v).map_err(|e| CliError::Usage(e.to_string()))?;
                if expect.iter().any(|x: &Expectation| x.file == e.file) {
                    return Err(CliError::Usage(format!(
                        "--expect-sha256 given twice for {:?}",
                        e.file
                    )));
                }
                expect.push(e);
            }
            "--allow-cycle-mismatch" => allow_cycle_mismatch = true,
            "--route-reference" => route_reference = true,
            "--terminal" => {
                set_once(&mut facility, "--terminal", value("--terminal")?)?;
            }
            "--parent" => more_artccs.push(parse_artcc(&value("--parent")?)?),
            "--unit" => units.push(parse_unit(&value("--unit")?)?),
            "--out" => set_once(&mut out, "--out", PathBuf::from(value("--out")?))?,
            other => return Err(CliError::Usage(format!("unknown argument {other:?}"))),
        }
    }
    let terminal = match facility {
        Some(facility) => Some(TerminalSpec { facility, units }),
        None if more_artccs.is_empty() && units.is_empty() => None,
        None => {
            return Err(CliError::Usage(
                "--parent and --unit need --terminal".to_string(),
            ))
        }
    };
    Ok(BuildArgs {
        nasr: need(nasr, "--nasr")?,
        cifp: need(cifp, "--cifp")?,
        artcc: need(artcc, "--artcc")?,
        buffer_m: buffer_m.unwrap_or((DEFAULT_BUFFER_NM * NM_M).round() as u32),
        expect,
        out: need(out, "--out")?,
        allow_cycle_mismatch,
        route_reference,
        terminal,
        more_artccs,
    })
}

/// `<center>:<unit>`, a unit of a terminal facility as a center calls it.
fn parse_unit(text: &str) -> Result<Unit, CliError> {
    match text.split_once(':') {
        Some((center, unit)) if !center.is_empty() && !unit.is_empty() => Ok(Unit {
            center: center.to_string(),
            unit: unit.to_string(),
        }),
        _ => Err(CliError::Usage(format!(
            "--unit {text:?} is not <center>:<unit>"
        ))),
    }
}

/// `<snapshot>.report.txt`.
pub fn report_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(".report.txt");
    PathBuf::from(s)
}

/// The file of navaid magnetic variations beside a route-reference snapshot.
pub fn variations_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(".variations");
    PathBuf::from(s)
}

fn read_snapshot(path: &Path) -> Result<Vec<u8>, CliError> {
    read_bounded_file(path, MAX_SNAPSHOT_BYTES, "snapshot")
}

fn read_bounded_file(path: &Path, limit: usize, kind: &str) -> Result<Vec<u8>, CliError> {
    let (file, declared_len) = oa_sealed::open_regular(path)
        .map_err(|e| failed(&format!("open {}", path.display()), e))?;
    let max =
        u64::try_from(limit).map_err(|_| CliError::Failed(format!("{kind} byte limit width")))?;
    if declared_len > max {
        return Err(CliError::Failed(format!(
            "{} is larger than the {limit}-byte {kind} limit",
            path.display()
        )));
    }
    let capacity = usize::try_from(declared_len)
        .map_err(|_| CliError::Failed("snapshot byte limit width".into()))?;
    let mut buf = Vec::new();
    buf.try_reserve_exact(capacity)
        .map_err(|_| CliError::Failed("snapshot allocation could not be reserved".into()))?;
    // `open_regular` refuses FIFOs and other non-files before this bounded read.
    file.take(
        max.checked_add(1)
            .ok_or_else(|| CliError::Failed("snapshot byte limit overflow".into()))?,
    )
    .read_to_end(&mut buf)
    .map_err(|e| failed(&format!("read {}", path.display()), e))?;
    if buf.len() > limit {
        return Err(CliError::Failed(format!(
            "{} is larger than the {limit}-byte {kind} limit",
            path.display()
        )));
    }
    if u64::try_from(buf.len()).ok() != Some(declared_len) {
        return Err(CliError::Failed(format!(
            "{} changed length while being read",
            path.display()
        )));
    }
    Ok(buf)
}

/// `build`: load, build, write the snapshot and its report; the summary goes to `out`.
pub fn run_build(args: &[String], out: &mut dyn Write) -> Result<(), CliError> {
    let a = parse_build_args(args)?;
    oa_sealed::refuse(&a.out).map_err(|error| failed("snapshot output", error))?;
    oa_sealed::refuse(&report_path(&a.out)).map_err(|error| failed("report output", error))?;
    let src = load_files(&a.nasr, &a.cifp, &a.expect).map_err(|e| failed("load", e))?;
    let params = BuildParams {
        artcc: a.artcc.clone(),
        more_artccs: a.more_artccs.clone(),
        buffer_m: a.buffer_m,
        allow_cycle_mismatch: a.allow_cycle_mismatch,
    };
    let scope = if a.route_reference {
        oa_airspace::shell::build::Scope::RouteReference
    } else {
        oa_airspace::shell::build::Scope::Area
    };
    let built = match &a.terminal {
        Some(spec) => build_terminal(&src, &params, scope, spec),
        None => oa_airspace::shell::build::build_model_scoped(&src, &params, scope),
    }
    .map_err(|e| failed("build", e))?;
    let bytes = encode(&built.model).map_err(|e| failed("snapshot encode", e))?;
    let digest = sha256(&bytes);
    let report = render_report(&ReportInput {
        model: &built.model,
        info: &built.info,
        nasr: &src.nasr_archive,
        cifp: &src.cifp_archive,
        diag: &src.diag,
        snapshot_sha256: digest,
        snapshot_bytes: bytes.len() as u64,
    });
    std::fs::write(&a.out, &bytes).map_err(|e| failed(&format!("write {}", a.out.display()), e))?;
    let rp = report_path(&a.out);
    std::fs::write(&rp, report.as_bytes())
        .map_err(|e| failed(&format!("write {}", rp.display()), e))?;
    if a.route_reference {
        // The navaids' own NASR magnetic variations, beside the snapshot (its format has no
        // column for them); a radial-distance fix of a route text is read through them.
        let variations =
            oa_airspace::shell::nas_route::nasr_variations(&built.model, &src.nasr.navaids);
        let path = variations_path(&a.out);
        let text = oa_airspace::shell::nas_route::variations_to_text(&digest, &variations);
        std::fs::write(&path, text.as_bytes())
            .map_err(|e| failed(&format!("write {}", path.display()), e))?;
        let _ = writeln!(
            out,
            "variations {} ({} navaids)",
            path.display(),
            variations.len()
        );
    }
    let _ = writeln!(out, "snapshot {} ({} bytes)", a.out.display(), bytes.len());
    let _ = writeln!(out, "sha256   {}", to_hex(&digest));
    let _ = writeln!(out, "report   {}", rp.display());
    Ok(())
}

/// `diff`: compare two snapshots and print the change list to `out`.
pub fn run_diff(args: &[String], out: &mut dyn Write) -> Result<(), CliError> {
    if let Some(flag) = args.iter().find(|a| a.starts_with("--")) {
        return Err(CliError::Usage(format!("unknown argument {flag:?}")));
    }
    let [a, b] = args else {
        return Err(CliError::Usage("diff takes two snapshot paths".into()));
    };
    if a.is_empty() || b.is_empty() {
        return Err(CliError::Usage(
            "diff needs two snapshot paths, not empty ones".into(),
        ));
    }
    let load = |p: &String| -> Result<_, CliError> {
        let bytes = read_snapshot(Path::new(p))?;
        decode(&bytes).map_err(|e| failed(&format!("read {p}"), e))
    };
    let (ma, mb) = (load(a)?, load(b)?);
    let d = diff_models(&ma, &mb).map_err(|e| failed("diff", e))?;
    let text = render_diff(&d, a, b);
    out.write_all(text.as_bytes())
        .map_err(|e| failed("write output", e))?;
    Ok(())
}

/// `package`: wrap one validated canonical snapshot in a content-addressed adaptation package.
pub fn run_package(args: &[String], out: &mut dyn Write) -> Result<(), CliError> {
    if args.len() != 10 {
        return Err(CliError::Usage("package needs exactly --snapshot FILE --out-root DIR --release ID --facility ARTCC --change-ref REF".into()));
    }
    if args
        .iter()
        .any(|argument| argument.len() > MAX_PACKAGE_ARGUMENT_BYTES)
    {
        return Err(CliError::Usage(
            "package argument exceeds byte limit".into(),
        ));
    }
    let mut snapshot = None;
    let mut root = None;
    let mut release = None;
    let mut facility = None;
    let mut change_ref = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let value = it
            .next()
            .ok_or_else(|| CliError::Usage(format!("missing value for {flag}")))?;
        if value.is_empty() || value.starts_with("--") {
            return Err(CliError::Usage(format!("{flag} needs a value")));
        }
        let slot = match flag.as_str() {
            "--snapshot" => &mut snapshot,
            "--out-root" => &mut root,
            "--release" => &mut release,
            "--facility" => &mut facility,
            "--change-ref" => &mut change_ref,
            _ => {
                return Err(CliError::Usage(format!(
                    "unknown package argument {flag:?}"
                )));
            }
        };
        if slot.replace(value.clone()).is_some() {
            return Err(CliError::Usage(format!("{flag} given more than once")));
        }
    }
    let snapshot =
        PathBuf::from(snapshot.ok_or_else(|| CliError::Usage("package needs --snapshot".into()))?);
    let root =
        PathBuf::from(root.ok_or_else(|| CliError::Usage("package needs --out-root".into()))?);
    let release = release.ok_or_else(|| CliError::Usage("package needs --release".into()))?;
    let facility = facility.ok_or_else(|| CliError::Usage("package needs --facility".into()))?;
    let change_ref =
        change_ref.ok_or_else(|| CliError::Usage("package needs --change-ref".into()))?;
    let bytes = read_snapshot(&snapshot)?;
    let digest =
        crate::manifest::write_new_package(&root, &bytes, &release, &facility, &change_ref)
            .map_err(|e| failed("adaptation package", e))?;
    writeln!(
        out,
        "adaptation_package_status\tcreated_unverified_for_activation"
    )
    .map_err(|e| failed("write output", e))?;
    writeln!(out, "manifest_sha256\t{}", to_hex(&digest)).map_err(|e| failed("write output", e))?;
    writeln!(
        out,
        "integrity_scope\tsha256 consistency only; issuer is not authenticated"
    )
    .map_err(|e| failed("write output", e))?;
    Ok(())
}

/// `issue`: create a bounded v2, v3, v4, or v5 manifest after verifying the prior pin.
pub fn run_issue(args: &[String], out: &mut dyn Write) -> Result<(), CliError> {
    const FIELDS: [&str; 19] = [
        "--snapshot",
        "--out-root",
        "--previous-package-root",
        "--previous-manifest-sha256",
        "--release",
        "--facility",
        "--change-ref",
        "--change-class",
        "--issuer",
        "--approver",
        "--reason",
        "--audit-registry",
        "--audit-registry-sha256",
        "--audit-log",
        "--audit-count",
        "--audit-tail",
        "--audit-principal",
        "--audit-role",
        "--audit-time-ns",
    ];
    if args.len() < FIELDS.len() * 2 || args.len() > (FIELDS.len() + 3) * 2 || args.len() % 2 != 0 {
        return Err(CliError::Usage(
            "issue requires nineteen mandatory flag/value pairs and optional --ca-preset/--pver-catalog/--final-monitor pairs".into(),
        ));
    }
    if args
        .iter()
        .any(|arg| arg.len() > MAX_PACKAGE_ARGUMENT_BYTES)
    {
        return Err(CliError::Usage("issue argument exceeds byte limit".into()));
    }
    let mut values = std::collections::BTreeMap::<&str, &str>::new();
    for pair in args.chunks_exact(2) {
        let flag = pair
            .first()
            .ok_or_else(|| CliError::Usage("missing issue flag".into()))?;
        let value = pair
            .get(1)
            .ok_or_else(|| CliError::Usage("missing issue value".into()))?;
        if !FIELDS.contains(&flag.as_str())
            && flag != "--ca-preset"
            && flag != "--pver-catalog"
            && flag != "--final-monitor"
        {
            return Err(CliError::Usage(format!("unknown issue argument {flag:?}")));
        }
        if value.is_empty() || value.starts_with("--") {
            return Err(CliError::Usage(format!("{flag} needs a value")));
        }
        if values.insert(flag, value).is_some() {
            return Err(CliError::Usage(format!("{flag} given more than once")));
        }
    }
    let get = |name: &'static str| {
        values
            .get(name)
            .copied()
            .ok_or_else(|| CliError::Usage(format!("issue needs {name}")))
    };
    let change_class = match get("--change-class")? {
        "initial" => crate::manifest::ChangeClass::Initial,
        "routine" => crate::manifest::ChangeClass::Routine,
        "field-change" => crate::manifest::ChangeClass::FieldChange,
        other => {
            return Err(CliError::Usage(format!(
                "unsupported --change-class {other:?}"
            )));
        }
    };
    let snapshot_path = PathBuf::from(get("--snapshot")?);
    let output_root = PathBuf::from(get("--out-root")?);
    let previous_root = PathBuf::from(get("--previous-package-root")?);
    let release = get("--release")?;
    let facility = get("--facility")?;
    let change_ref = get("--change-ref")?;
    let issuer = get("--issuer")?;
    let approver = get("--approver")?;
    let reason = get("--reason")?;
    let previous_pin = crate::manifest::parse_pin(get("--previous-manifest-sha256")?)
        .map_err(|e| CliError::Usage(e.to_string()))?;
    let snapshot_bytes = read_snapshot(&snapshot_path)?;
    let ca_preset = values
        .get("--ca-preset")
        .map(|path| read_bounded_file(Path::new(path), oa_ca::CA_PRESET_MAX_BYTES, "CA preset"))
        .transpose()?;
    let pver_catalog = values
        .get("--pver-catalog")
        .map(|path| {
            read_bounded_file(
                Path::new(path),
                crate::manifest::MAX_PVER_CATALOG_BYTES,
                "PVER catalog",
            )
        })
        .transpose()?;
    let final_monitor = values
        .get("--final-monitor")
        .map(|path| {
            read_bounded_file(
                Path::new(path),
                oa_runway::adaptation::FINAL_ADAPTATION_MAX_BYTES,
                "final-monitor adaptation",
            )
        })
        .transpose()?;
    let audit_principal = get("--audit-principal")?
        .parse::<u64>()
        .map_err(|_| CliError::Usage("--audit-principal must be a positive numeric ID".into()))?;
    let audit_time = get("--audit-time-ns")?
        .parse::<u64>()
        .map_err(|_| CliError::Usage("--audit-time-ns must be a positive integer".into()))?;
    let audit_role_claim = match get("--audit-role")? {
        "monitor" => oa_audit_core::Role::Monitor,
        "operate" => oa_audit_core::Role::Operate,
        "configure" => oa_audit_core::Role::Configure,
        other => {
            return Err(CliError::Usage(format!(
                "unsupported --audit-role {other:?}"
            )));
        }
    };
    let registry_path = PathBuf::from(get("--audit-registry")?);
    let registry_pin = crate::manifest::parse_pin(get("--audit-registry-sha256")?)
        .map_err(|e| CliError::Usage(format!("invalid --audit-registry-sha256: {e}")))?;
    let registry = oa_audit_log::shell::load_principal_registry(&registry_path, registry_pin)
        .map_err(|error| failed("adaptation principal registry", error))?;
    let registry_role = oa_audit_core::authorize_principal(
        &registry,
        audit_principal,
        oa_audit_core::Action::AdaptationIssue,
    )
    .map_err(|error| failed("adaptation principal authorization", format!("{error:?}")))?;
    if audit_role_claim != registry_role {
        return Err(failed(
            "adaptation principal authorization",
            "claimed role does not match pinned registry role",
        ));
    }
    let audit_count = get("--audit-count")?
        .parse::<u64>()
        .map_err(|_| CliError::Usage("--audit-count must be an unsigned integer".into()))?;
    let audit_tail = crate::manifest::parse_pin(get("--audit-tail")?)
        .map_err(|e| CliError::Usage(format!("invalid --audit-tail: {e}")))?;
    let (target, target_len) = oa_audit_core::target(facility.as_bytes())
        .map_err(|e| CliError::Usage(format!("invalid audit target: {e:?}")))?;
    // A map built from sources of different cycles says so in itself, and so does its issue record.
    let cycles = decode(&snapshot_bytes)
        .map_err(|e| failed(&format!("read {}", snapshot_path.display()), e))?
        .cycle_override;
    let cycles = cycles.as_deref().map_or_else(
        || SAME_CYCLE.to_owned(),
        |note| format!("{MIXED_CYCLES}: {note}"),
    );
    let details = encode_issue_audit_details(&[
        release,
        facility,
        change_ref,
        get("--change-class")?,
        approver,
        reason,
        &cycles,
    ])?;
    let (details, details_len) = oa_audit_core::details(&details)
        .map_err(|e| CliError::Usage(format!("adaptation issue audit details invalid: {e:?}")))?;
    let event = oa_audit_core::Event {
        principal: audit_principal,
        role: registry_role,
        action: oa_audit_core::Action::AdaptationIssue,
        target,
        target_len,
        time_ns: audit_time,
        details,
        details_len,
    };
    let expected = oa_audit_core::Checkpoint {
        count: audit_count,
        tail: audit_tail,
    };
    let log_path = PathBuf::from(get("--audit-log")?);
    oa_sealed::Sealed::production()
        .check(&log_path)
        .map_err(|refusal| failed("adaptation audit path", refusal))?;
    let issue = || {
        crate::manifest::issue_new_package(
            &output_root,
            &crate::manifest::IssueComponents {
                snapshot: &snapshot_bytes,
                final_monitor: final_monitor.as_deref(),
                ca_preset: ca_preset.as_deref(),
                pver_catalog: pver_catalog.as_deref(),
            },
            &crate::manifest::IssueRequest {
                release,
                facility,
                change_ref,
                previous_root: &previous_root,
                previous_manifest_sha256: previous_pin,
                change_class,
                issuer_principal_id: issuer,
                approver_principal_id: approver,
                reason,
            },
        )
    };
    // The record of the issue is on the chain before the package is written.
    let next_audit = oa_audit_log::shell::append(&log_path, expected, event)
        .map_err(|error| failed("adaptation audit append", format!("{error:?}")))?;
    let (version, digest) = match issue() {
        Ok(issued) => issued,
        Err(error) => return Err(issue_not_made(&log_path, next_audit, event, &error)),
    };
    writeln!(
        out,
        "adaptation_issue_status\tissued_unverified_for_activation"
    )
    .map_err(|e| failed("write output", e))?;
    writeln!(out, "adaptation_version\t{version}").map_err(|e| failed("write output", e))?;
    writeln!(out, "manifest_sha256\t{}", to_hex(&digest)).map_err(|e| failed("write output", e))?;
    writeln!(out, "audit_count\t{}", next_audit.count).map_err(|e| failed("write output", e))?;
    writeln!(out, "audit_tail\t{}", to_hex(&next_audit.tail))
        .map_err(|e| failed("write output", e))?;
    writeln!(
        out,
        "integrity_scope\tsha256 consistency only; principal IDs are not authenticated"
    )
    .map_err(|e| failed("write output", e))?;
    Ok(())
}

/// What the record of an issue says of the cycles of the files its map was built from.
const SAME_CYCLE: &str = "SOURCES OF ONE CYCLE";
const MIXED_CYCLES: &str = "SOURCES OF DIFFERENT CYCLES";
/// The first field of the record that follows an issue when no package was made.
const NOT_ISSUED: &str = "NOT ISSUED";
/// The first field when the package was written and a later step failed: it may be whole.
const NOT_COMPLETED: &str = "NOT COMPLETED, DIRECTORY RETAINED";
/// The bytes of the reason that the record keeps; the operator is told all of it.
const NOT_ISSUED_REASON_MAX: usize = 160;

/// Appends the record that answers the issue record at `after`.
fn record_not_issued(
    log_path: &Path,
    after: oa_audit_core::Checkpoint,
    issue: oa_audit_core::Event,
    fields: &[&str],
) -> Result<oa_audit_core::Checkpoint, CliError> {
    let bytes = encode_issue_audit_details(fields)?;
    let (details, details_len) = oa_audit_core::details(&bytes)
        .map_err(|e| failed("adaptation issue audit details", format!("{e:?}")))?;
    let mut event = issue;
    event.details = details;
    event.details_len = details_len;
    oa_audit_log::shell::append(log_path, after, event)
        .map_err(|e| failed("adaptation audit append", format!("{e:?}")))
}

/// The refusal of an issue whose record is on the chain and that then failed. A second record says
/// what is on the disk. No package at all: `NOT ISSUED`, the number of the record it answers, and
/// why. A manifest that was made before the failure: `NOT COMPLETED, DIRECTORY RETAINED`, the
/// number, the manifest's SHA-256, and why, since that package may be whole. `after` is where the
/// first record left the chain.
fn issue_not_made(
    log_path: &Path,
    after: oa_audit_core::Checkpoint,
    issue: oa_audit_core::Event,
    error: &crate::manifest::VerifyError,
) -> CliError {
    let reason = error.to_string();
    let mut end = reason.len().min(NOT_ISSUED_REASON_MAX);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    let kept = reason.get(..end).unwrap_or_default();
    let number = after.count.to_string();
    let retained = match error {
        crate::manifest::VerifyError::NotCompleted {
            manifest_sha256, ..
        } => Some(to_hex(manifest_sha256)),
        _ => None,
    };
    let (recorded, said) = match &retained {
        Some(manifest) => (
            record_not_issued(
                log_path,
                after,
                issue,
                &[NOT_COMPLETED, &number, manifest, kept],
            ),
            format!("do not put manifest {manifest} in force"),
        ),
        None => (
            record_not_issued(log_path, after, issue, &[NOT_ISSUED, &number, kept]),
            "no package was issued".to_owned(),
        ),
    };
    match recorded {
        Ok(next) => failed(
            "adaptation issue",
            format!(
                "{reason}; {said}, and audit record {} says so of record {}; audit_count {}, audit_tail {}",
                next.count,
                after.count,
                next.count,
                to_hex(&next.tail)
            ),
        ),
        Err(lost) => failed(
            "adaptation issue",
            format!(
                "{reason}; {said}, but audit record {} says that it was issued, and the record that corrects it could not be written ({lost}); audit_count {}, audit_tail {}",
                after.count,
                after.count,
                to_hex(&after.tail)
            ),
        ),
    }
}

fn encode_issue_audit_details(fields: &[&str]) -> Result<Vec<u8>, CliError> {
    let total = fields
        .iter()
        .try_fold(0usize, |size, field| {
            size.checked_add(2)?.checked_add(field.len())
        })
        .ok_or_else(|| CliError::Usage("adaptation issue audit details are too large".into()))?;
    if total > oa_audit_core::DETAILS_CAPACITY {
        return Err(CliError::Usage(
            "adaptation issue audit details exceed the bounded record".into(),
        ));
    }
    let mut bytes = Vec::with_capacity(total);
    for field in fields {
        let len = u16::try_from(field.len())
            .map_err(|_| CliError::Usage("adaptation issue audit field is too large".into()))?;
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(field.as_bytes());
    }
    Ok(bytes)
}

/// Dispatches on the first argument; `args` excludes the program name.
pub fn run(args: &[String], out: &mut dyn Write) -> Result<(), CliError> {
    match args.split_first() {
        Some((cmd, rest)) if cmd == "build" => run_build(rest, out),
        Some((cmd, rest)) if cmd == "diff" => run_diff(rest, out),
        Some((cmd, rest)) if cmd == "package" => run_package(rest, out),
        Some((cmd, rest)) if cmd == "issue" => run_issue(rest, out),
        Some((cmd, rest)) if cmd == "approve" => crate::approval::run_approve(rest, out),
        Some((cmd, rest)) if cmd == "route" => crate::route_cli::run_route(rest, out),
        Some((cmd, _)) if cmd == "--help" || cmd == "-h" => {
            let _ = writeln!(out, "{USAGE}");
            Ok(())
        }
        Some((cmd, rest)) if cmd == "fleet-check" => {
            crate::fleet_cli::run(rest, out).map_err(|error| CliError::Failed(error.to_string()))
        }
        _ => Err(CliError::Usage(
            "expected a command: build, diff, package, issue, approve, fleet-check, or route"
                .into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;
    use crate::manifest::tests::{fail_next, Fault};
    use crate::manifest::{
        issue_new_package, parse_pin, verify_current, write_new_package, ChangeClass,
        IssueComponents, IssueRequest, VerifyError,
    };
    use crate::test_scratch::scratch_path;
    use oa_airspace::model::{empty_model, Meta};
    use oa_airspace::snapshot::encode;

    /// What an issue of version 2 of a package needs, in the directory `root`, and the arguments of
    /// the command: 103 may issue and 105 may not, the package goes to `candidate`, and the chain is
    /// `audit.log`.
    struct IssueFixture {
        root: PathBuf,
        first_pin: oa_sha256::Digest,
        args: Vec<String>,
    }

    fn issue_fixture() -> IssueFixture {
        let root = scratch_path("oa-adapt-cli-issue");
        std::fs::create_dir(&root).expect("create synthetic test directory");
        let snapshot = encode(&empty_model(Meta {
            nasr_effective: 20_261_029,
            cifp_cycle: 2611,
            artcc: "ZAU".to_owned(),
            buffer_m: 92_600,
            nasr_sha256: [0x11; 32],
            cifp_sha256: [0x22; 32],
        }))
        .expect("synthetic snapshot encodes");
        let snapshot_path = root.join("candidate.snapshot");
        std::fs::write(&snapshot_path, &snapshot).expect("write synthetic snapshot");

        let prior_root = root.join("prior");
        let prior_pin = write_new_package(&prior_root, &snapshot, "legacy", "ZAU", "BASE-1")
            .expect("legacy package writes");
        let first_root = root.join("first");
        let (_, first_pin) = issue_new_package(
            &first_root,
            &IssueComponents {
                snapshot: &snapshot,
                ..IssueComponents::default()
            },
            &IssueRequest {
                release: "adapt-1",
                facility: "ZAU",
                change_ref: "CHG-1",
                previous_root: &prior_root,
                previous_manifest_sha256: prior_pin,
                change_class: ChangeClass::Initial,
                issuer_principal_id: "issuer-1",
                approver_principal_id: "approver-2",
                reason: "initial issue",
            },
        )
        .expect("first issue establishes version one");

        let candidate_root = root.join("candidate");
        let audit_path = root.join("audit.log");
        let audit_path_text = audit_path.to_str().expect("audit path is utf8");
        let registry_path = root.join("principals.tsv");
        let registry_path_text = registry_path.to_str().expect("registry path is utf8");
        let registry_bytes = b"OACERT-LOCAL-PRINCIPALS-V1\n103\tconfigure\n105\toperate\n";
        std::fs::write(&registry_path, registry_bytes).expect("write synthetic registry");
        let registry_pin = oa_sha256::to_hex(&oa_sha256::sha256(registry_bytes));
        let empty_audit_tail = "00".repeat(32);
        let first_pin_hex = oa_sha256::to_hex(&first_pin);
        let args = [
            "issue",
            "--snapshot",
            snapshot_path.to_str().expect("snapshot path is utf8"),
            "--out-root",
            candidate_root.to_str().expect("output path is utf8"),
            "--previous-package-root",
            first_root.to_str().expect("prior path is utf8"),
            "--previous-manifest-sha256",
            first_pin_hex.as_str(),
            "--release",
            "adapt-2",
            "--facility",
            "ZAU",
            "--change-ref",
            "FIELD-1",
            "--change-class",
            "field-change",
            "--issuer",
            "issuer-3",
            "--approver",
            "approver-4",
            "--reason",
            "sector field correction",
            "--audit-registry",
            registry_path_text,
            "--audit-registry-sha256",
            registry_pin.as_str(),
            "--audit-log",
            audit_path_text,
            "--audit-count",
            "0",
            "--audit-tail",
            empty_audit_tail.as_str(),
            "--audit-principal",
            "103",
            "--audit-role",
            "configure",
            "--audit-time-ns",
            "100",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        IssueFixture {
            root,
            first_pin,
            args,
        }
    }

    fn set(args: &mut [String], flag: &str, value: &Path) {
        let at = args.iter().position(|arg| arg == flag).expect("flag");
        *args.get_mut(at + 1).expect("value") = value.to_str().expect("path is utf8").to_owned();
    }

    /// The details of the two records of the chain at `log`, which the count and tail at the end of
    /// `refused` verify.
    fn two_records(log: &Path, refused: &str) -> Vec<String> {
        let tail = refused.rsplit("audit_tail ").next().expect("a tail");
        let after = oa_audit_core::Checkpoint {
            count: 2,
            tail: parse_pin(tail).expect("the tail of the chain"),
        };
        let mut details = Vec::new();
        oa_audit_log::shell::read_records(log, after, &mut |record| {
            assert_eq!(record.event.principal, 103);
            let len = usize::from(record.event.details_len);
            details.push(String::from_utf8_lossy(&record.event.details[..len]).into_owned());
        })
        .expect("both records verify under the count and tail given");
        details
    }

    // REQ: OA-AUDIT-002, OA-AUDIT-003, OA-AUDIT-005
    #[test]
    fn issue_command_computes_next_version_and_records_field_change() {
        let IssueFixture {
            root,
            first_pin,
            args,
        } = issue_fixture();
        let candidate_root = root.join("candidate");
        let mut output = Vec::new();
        run(&args, &mut output).expect("issue CLI command succeeds without a version argument");
        let text = String::from_utf8(output).expect("CLI output is UTF-8");
        assert!(text.lines().any(|line| line == "adaptation_version\t2"));
        let manifest_hash = text
            .lines()
            .find_map(|line| line.strip_prefix("manifest_sha256\t"))
            .expect("command prints issued manifest digest");
        let pin = parse_pin(manifest_hash).expect("output pin is canonical");
        let verified = verify_current(&candidate_root, pin).expect("issued output verifies");
        let issue = verified
            .identity()
            .issue
            .as_ref()
            .expect("issued metadata exists");
        assert_eq!(issue.adaptation_version, 2);
        assert_eq!(issue.change_class, ChangeClass::FieldChange);
        assert_eq!(issue.previous_manifest_sha256, first_pin);
        assert_eq!(issue.issuer_principal_id, "issuer-3");
        assert_eq!(issue.approver_principal_id, "approver-4");
        assert_eq!(issue.reason, "sector field correction");

        let mut wrong_role_args = args.clone();
        let role_flag = wrong_role_args
            .iter()
            .position(|arg| arg == "--audit-role")
            .expect("role flag exists");
        if let Some(role) = wrong_role_args.get_mut(role_flag + 1) {
            *role = "operate".to_owned();
        }
        let wrong_output = root.join("wrong-role");
        let wrong_log = root.join("wrong-role.audit");
        let output_flag = wrong_role_args
            .iter()
            .position(|arg| arg == "--out-root")
            .expect("output flag exists");
        if let Some(path) = wrong_role_args.get_mut(output_flag + 1) {
            *path = wrong_output.to_str().expect("path is utf8").to_owned();
        }
        let log_flag = wrong_role_args
            .iter()
            .position(|arg| arg == "--audit-log")
            .expect("audit log flag exists");
        if let Some(path) = wrong_role_args.get_mut(log_flag + 1) {
            *path = wrong_log.to_str().expect("path is utf8").to_owned();
        }
        assert!(run(&wrong_role_args, &mut Vec::new()).is_err());
        assert!(!wrong_output.exists());
        assert!(!wrong_log.exists());

        let mut denied_args = args.clone();
        let principal_flag = denied_args
            .iter()
            .position(|arg| arg == "--audit-principal")
            .expect("principal flag exists");
        if let Some(principal) = denied_args.get_mut(principal_flag + 1) {
            *principal = "105".to_owned();
        }
        let denied_output = root.join("denied-principal");
        let denied_log = root.join("denied-principal.audit");
        let output_flag = denied_args
            .iter()
            .position(|arg| arg == "--out-root")
            .expect("output flag exists");
        if let Some(path) = denied_args.get_mut(output_flag + 1) {
            *path = denied_output.to_str().expect("path is utf8").to_owned();
        }
        let log_flag = denied_args
            .iter()
            .position(|arg| arg == "--audit-log")
            .expect("audit log flag exists");
        if let Some(path) = denied_args.get_mut(log_flag + 1) {
            *path = denied_log.to_str().expect("path is utf8").to_owned();
        }
        let role_flag = denied_args
            .iter()
            .position(|arg| arg == "--audit-role")
            .expect("role flag exists");
        if let Some(role) = denied_args.get_mut(role_flag + 1) {
            *role = "operate".to_owned();
        }
        assert!(run(&denied_args, &mut Vec::new()).is_err());
        assert!(!denied_output.exists());
        assert!(!denied_log.exists());

        let _ = std::fs::remove_dir_all(root);
    }

    // Derivation: the previous manifest is read as the package is written, after the record of the
    // issue. With another pin the package cannot be made, so a second record says that nothing was
    // issued, and the refusal gives the count and tail the chain now has. When the chain moves on
    // before the second record can be written, the operator is told that the first one stands.
    // REQ: OA-AUDIT-005
    #[test]
    fn an_issue_that_makes_no_package_is_followed_by_a_record_that_says_so() {
        let IssueFixture { root, args, .. } = issue_fixture();
        let (output, log) = (root.join("unmade"), root.join("unmade.audit"));
        let mut unmade = args;
        set(&mut unmade, "--out-root", &output);
        set(&mut unmade, "--audit-log", &log);
        let wrong_pin = "77".repeat(32);
        set(
            &mut unmade,
            "--previous-manifest-sha256",
            Path::new(&wrong_pin),
        );
        let refused = run(&unmade, &mut Vec::new())
            .expect_err("no package")
            .to_string();
        assert!(!output.exists());
        let details = two_records(&log, &refused);
        assert!(details[0].contains("sector field correction"));
        assert!(details[0].ends_with(SAME_CYCLE), "{}", details[0]);
        assert!(!details[0].contains(NOT_ISSUED));
        assert!(details[1].contains(NOT_ISSUED), "{}", details[1]);
        assert!(
            refused.contains("record 2 says so of record 1"),
            "{refused}"
        );

        let event = oa_audit_core::Event {
            principal: 103,
            role: oa_audit_core::Role::Configure,
            action: oa_audit_core::Action::AdaptationIssue,
            target: oa_audit_core::target(b"ZAU").expect("target").0,
            target_len: 3,
            time_ns: 100,
            details: oa_audit_core::details(b"x").expect("details").0,
            details_len: 1,
        };
        let stale = oa_audit_core::Checkpoint {
            count: 1,
            tail: [9; 32],
        };
        let error = VerifyError::Output("no room".into());
        let lost = issue_not_made(&log, stale, event, &error).to_string();
        assert!(lost.contains("no room"), "{lost}");
        assert!(lost.contains("could not be written"), "{lost}");
        let _ = std::fs::remove_dir_all(root);
    }

    // Derivation: a map whose sources were of different cycles, which the build takes only when it is
    // told to, says which in its snapshot. The record of its issue has those words, although nobody
    // gave them to the command.
    // REQ: OA-AUDIT-005
    #[test]
    fn the_record_of_an_issue_says_that_the_sources_were_of_different_cycles() {
        let IssueFixture { root, args, .. } = issue_fixture();
        let snapshot = root.join("candidate.snapshot");
        let mut model = decode(&std::fs::read(&snapshot).expect("snapshot")).expect("decodes");
        model.cycle_override = Some("NASR is cycle 2611, CIFP is cycle 2612".to_owned());
        std::fs::write(&snapshot, encode(&model).expect("encodes")).expect("write snapshot");
        run(&args, &mut Vec::new()).expect("it is issued");
        let bytes = std::fs::read(root.join("audit.log")).expect("the chain");
        let said = format!("{MIXED_CYCLES}: NASR is cycle 2611, CIFP is cycle 2612");
        assert!(String::from_utf8_lossy(&bytes).contains(&said));
        let _ = std::fs::remove_dir_all(root);
    }

    // Derivation: the manifest is the last file, so when its sync fails, or the package cannot be
    // read back, its bytes are there. After the failed sync the directory verifies as a package, so
    // the chain must not say that nothing was issued: it says the package was not completed, and
    // which one.
    // REQ: OA-AUDIT-005
    #[test]
    fn an_issue_that_fails_after_its_manifest_is_made_is_not_recorded_as_no_package() {
        let IssueFixture { root, args, .. } = issue_fixture();
        for (fault, name, stands) in [
            (Fault::Sync, "unsynced", true),
            (Fault::ReadBack, "unread", false),
        ] {
            let (output, log) = (root.join(name), root.join(format!("{name}.audit")));
            let mut args = args.clone();
            set(&mut args, "--out-root", &output);
            set(&mut args, "--audit-log", &log);
            fail_next(fault);
            let refused = run(&args, &mut Vec::new()).expect_err(name).to_string();
            let manifest = refused
                .split("do not put manifest ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .expect("the refusal names the manifest");
            let pin = parse_pin(manifest).expect("a digest");
            assert_eq!(verify_current(&output, pin).is_ok(), stands, "{refused}");
            let details = two_records(&log, &refused);
            assert!(details[1].contains(NOT_COMPLETED), "{}", details[1]);
            assert!(details[1].contains(manifest), "{}", details[1]);
            assert!(!details[1].contains(NOT_ISSUED), "{}", details[1]);
        }
        let _ = std::fs::remove_dir_all(root);
    }
}

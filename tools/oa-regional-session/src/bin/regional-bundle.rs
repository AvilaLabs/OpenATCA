//! Facility bundles: export a run, verify a bundle, replay it cold (OA-REG-091 to OA-REG-093).
//!
//! `regional-bundle export RUN_DIR OUT_DIR` copies the files of a run directory into the new
//! directory OUT_DIR with a `MANIFEST` and prints the export receipt, whose `manifest_sha256`
//! is the one number to carry beside the bundle. `regional-bundle verify BUNDLE` checks the files,
//! the `MANIFEST`, the chain of the log and the build id. `regional-bundle replay BUNDLE` verifies
//! and then rebuilds the session from the adaptation and the log alone and compares every record's
//! evidence and the final state and pixel digests with the bundle's. Exit 0 for a good bundle, 1
//! for a refusal or a difference (the reason is on the error stream), 2 for a usage error.
//!
//! An `import`, and a `verify` or `replay` with `--allow-build`, puts who took the bundle, and what
//! of it was not checked, on a chain beside the bundle before it says that it is good
//! (OA-AUDIT-022).
//!
//! Program class: offline tool (it works on a run's files; whether a facility runs it is Unknown: no
//! record in the repository says who runs it).

use oa_audit_log::offline::{chain_beside, record_offline};
use oa_regional_session::bundle::{self, BuildPolicy};
use oa_regional_session::bundle_program::{imported_text, ProgramVerifier};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: regional-bundle export RUN_DIR OUT_DIR | verify BUNDLE [--manifest-sha256 HEX] [--allow-build] | import BUNDLE [--signer PROGRAM] [--trust KEYFILE] [--manifest-sha256 HEX] [--allow-build] | replay BUNDLE [--manifest-sha256 HEX] [--allow-build]";

/// The flags `verify` and `replay` take after the bundle.
struct Checks {
    pin: Option<[u8; 32]>,
    allow_build: bool,
    /// The signer program and the pinned public key file, which `import` takes and no other command.
    signer: Option<PathBuf>,
    trust: Option<PathBuf>,
}

fn checks(mut args: impl Iterator<Item = String>) -> Result<Checks, String> {
    let mut out = Checks {
        pin: None,
        allow_build: false,
        signer: None,
        trust: None,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--manifest-sha256" if out.pin.is_none() => {
                let hex = args.next().ok_or_else(|| USAGE.to_string())?;
                out.pin = Some(bundle::parse_hex32(&hex).ok_or_else(|| {
                    format!("--manifest-sha256 takes 64 lower-case hex digits\n{USAGE}")
                })?);
            }
            "--allow-build" => out.allow_build = true,
            "--signer" if out.signer.is_none() => {
                out.signer = Some(args.next().ok_or_else(|| USAGE.to_string())?.into());
            }
            "--trust" if out.trust.is_none() => {
                out.trust = Some(args.next().ok_or_else(|| USAGE.to_string())?.into());
            }
            _ => return Err(USAGE.to_string()),
        }
    }
    Ok(out)
}

/// The lines of a report that its record keeps: they say what was checked, and a replay lists the
/// commands that had no effect behind them.
const REPORT_LINES: usize = 16;

/// `report`, once the bundle at `dir` that `command` found good is on record.
fn taken(dir: &Path, command: &str, report: String) -> Result<String, String> {
    let mut fields = format!(
        "command\t{command}\nthis_build\t{}\n",
        bundle::own_build_id()
    );
    for line in report.lines().take(REPORT_LINES) {
        fields.push_str(line);
        fields.push('\n');
    }
    record_offline(&chain_beside(dir)?, oa_audit_core::BUNDLE_TAKEN, &fields)?;
    Ok(report)
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    let first = args.next().map(PathBuf::from);
    let (Some(command), Some(first)) = (command, first) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let result = match command.as_str() {
        "export" => {
            let (Some(out), None) = (args.next().map(PathBuf::from), args.next()) else {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            };
            bundle::export(&first, &out)
                .map(|receipt| format!("export receipt\n{}", receipt.text()))
        }
        "verify" | "replay" | "import" => {
            let checks = match checks(args) {
                Ok(checks) => checks,
                Err(message) => {
                    eprintln!("{message}");
                    return ExitCode::from(2);
                }
            };
            let own = bundle::own_build_id();
            if command != "import" && (checks.signer.is_some() || checks.trust.is_some()) {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
            let policy = if checks.allow_build {
                BuildPolicy::Any
            } else {
                BuildPolicy::Own(own)
            };
            let recorded = command == "import" || checks.allow_build;
            let found = if command == "import" {
                // Without the signer program or the key file every bundle is refused; the
                // program is never looked for on PATH.
                let verifier =
                    ProgramVerifier::new(checks.signer.as_deref(), checks.trust.as_deref(), &first);
                bundle::verify_signed(&first, checks.pin, policy, &verifier).map(|receipt| {
                    format!(
                        "bundle imported\n{}",
                        imported_text(&receipt.verified_text(), &verifier)
                    )
                })
            } else if command == "verify" {
                bundle::verify(&first, checks.pin, policy)
                    .map(|receipt| format!("bundle verified\n{}", receipt.verified_text()))
            } else {
                bundle::replay(&first, checks.pin, policy).map(|found| found.text())
            };
            if recorded {
                found.and_then(|report| taken(&first, &command, report))
            } else {
                found
            }
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("refused: {reason}");
            ExitCode::from(1)
        }
    }
}

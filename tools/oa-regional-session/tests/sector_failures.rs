//! A failing audit write or a failing log write on a sector move never ends the session: the
//! audit failure is a refusal that changes nothing, and the log failure stops the log (as it does
//! for every input, holds included) while the move, already audited, is applied and counted as not
//! logged.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_regional_session::cli::synthetic_model;
use oa_regional_session::input_log::LogInput;
use oa_regional_session::input_log::{Outcome, SessionLog};
use oa_regional_session::runtime::{
    regional_enable_sectors, regional_new, regional_sector_list, regional_sector_version,
    RegionalRuntime,
};
use oa_regional_session::sectors::{parse_config, SectorCommand, SectorRequest};
use oa_regional_session::surveillance::SurveillanceConfig;
use std::io::Write;

const S: i64 = 1_000_000_000;
const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\tmonitor\n";
const CONFIG: &str = "sector A\nsector B\nposition P\nposition Q\nassign A P\nassign B Q\n";

fn runtime() -> RegionalRuntime {
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let config = SurveillanceConfig {
        centre_lat_e7: 410000000,
        centre_lon_e7: -870000000,
        range_nm: 180.0,
    };
    let mut runtime = regional_new(model, oa_sha256::sha256(&bytes), *b"ZAU1", config).unwrap();
    regional_enable_sectors(&mut runtime, &parse_config(CONFIG.as_bytes()).unwrap()).unwrap();
    runtime
}

/// A sink that takes `budget` bytes and then fails.
struct Sink {
    budget: usize,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.budget == 0 {
            return Err(std::io::Error::other("no space left on device"));
        }
        let taken = buf.len().min(self.budget);
        self.budget -= taken;
        Ok(taken)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn mv(to: &str, version: u64) -> LogInput {
    let name = |text: &str| {
        let mut n = [0u8; 8];
        for (slot, byte) in n.iter_mut().zip(text.bytes()) {
            *slot = byte;
        }
        n
    };
    LogInput::Sector(SectorCommand {
        principal: 1,
        time_ns: 10 * S,
        request: SectorRequest::Move {
            sectors: vec![name("A")],
            to: name(to),
            version,
        },
    })
}

fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("oa-sector-failure-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// Derivation: the audit file's directory does not exist, so the record cannot be appended. The move
// is refused naming the append, nothing is audited, the version stays 1 and A stays with P; the
// next input (a scope setting, then a move to the same place) is taken, so the session goes on.
// REQ: OA-FLT-063
#[test]
fn a_failing_audit_write_refuses_the_move_and_changes_nothing() {
    let mut runtime = runtime();
    let mut session = SessionLog::new([1; 32], Vec::new(), 100, 1 << 20).unwrap();
    session.side.entry_audit_path = Some(temp_dir("audit").join("missing").join("entry.audit"));
    session.apply_live(
        &mut runtime,
        &LogInput::SetAudit {
            registry: REGISTRY.to_vec(),
        },
    );
    let applied = session.apply_live(&mut runtime, &mv("Q", 1));
    let Outcome::Sector(outcome) = applied.outcome else {
        panic!("a sector outcome");
    };
    let refusal = (*outcome).unwrap_err();
    assert!(
        refusal.reason.starts_with("sector audit append:"),
        "{}",
        refusal.reason
    );
    assert!(!refusal.audited);
    assert_eq!(regional_sector_version(&runtime), 1);
    let (head, lines) = regional_sector_list(&runtime).unwrap();
    assert_eq!(head, "SECTORS V1 2");
    assert_eq!(lines, ["A P V1", "B Q V1"]);
    assert!(session.stop().is_none(), "the log is not what failed");
    // The session goes on.
    let again = session.apply_live(&mut runtime, &mv("Q", 1));
    assert!(matches!(again.outcome, Outcome::Sector(o) if o.is_err()));
}

// Derivation: the sink takes the 40 byte header and 10 bytes more, so the first record (the audit
// chain's start) tears and the log stops there. The move after it is audited on the chain and is
// applied as every input is after a log stop (holds do the same): version 2, A with Q. The log
// holds no record of it and counts it as not logged, and the session goes on.
// REQ: OA-FLT-063
#[test]
fn a_failing_log_write_stops_the_log_and_not_the_session() {
    let mut runtime = runtime();
    let mut session = SessionLog::new([1; 32], Sink { budget: 50 }, 100, 1 << 20).unwrap();
    let dir = temp_dir("log");
    session.side.entry_audit_path = Some(dir.join("entry.audit"));
    session.apply_live(
        &mut runtime,
        &LogInput::SetAudit {
            registry: REGISTRY.to_vec(),
        },
    );
    assert!(
        session.stop().is_some(),
        "the log stopped at the first record"
    );
    let applied = session.apply_live(&mut runtime, &mv("Q", 1));
    let Outcome::Sector(outcome) = applied.outcome else {
        panic!("a sector outcome");
    };
    let receipt = (*outcome).unwrap();
    assert_eq!((receipt.version, receipt.audit_sequence), (2, 1));
    assert_eq!(regional_sector_version(&runtime), 2);
    assert_eq!(session.unlogged(), 2);
    let (_, lines) = regional_sector_list(&runtime).unwrap();
    assert_eq!(lines, ["A Q V2", "B Q V2"]);
    let _ = std::fs::remove_dir_all(dir);
}

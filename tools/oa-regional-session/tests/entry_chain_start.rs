//! What a session does at its start with an entry audit file that is already there: the program's own
//! `run`, and the console's start (OA-AUDIT-017).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod common;

use common::RunCopiedBinary;
use oa_audit_core::Checkpoint;
use oa_audit_log::shell::{verify_from, Verified};
use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{run_script_session_with_files, ConsoleFiles};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const EXAMPLE: &str = "examples/synthetic-session.tsv";

/// A directory with the program and its input, and the chain a first run of them leaves.
struct Bench {
    dir: PathBuf,
    /// The whole chain of a run on a new file.
    whole: Vec<u8>,
    /// The position after each of its records.
    ends: Vec<Verified>,
}

/// What one start came to.
struct Start {
    started: bool,
    stderr: String,
    /// The audit file after it.
    left: Option<Vec<u8>>,
    /// The files whose name begins with the audit file's, and their bytes.
    beside: Vec<(String, Vec<u8>)>,
}

fn at(count: u64) -> Checkpoint {
    Checkpoint {
        count,
        tail: [0; 32],
    }
}

/// The position after `count` records of the chain at `path`.
fn end_of(path: &Path, count: u64) -> Option<Verified> {
    let mut file = oa_sealed::open_regular(path).unwrap().0;
    verify_from(
        &mut file,
        Verified::genesis(),
        at(count),
        Some(count),
        &mut |_| {},
    )
    .ok()
}

impl Bench {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("oa-chain-start-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join(EXAMPLE);
        fs::copy(example, dir.join("input.tsv")).unwrap();
        let program = env!("CARGO_BIN_EXE_oa-regional-session");
        fs::copy(program, dir.join("oa-regional-session")).unwrap();
        let mut bench = Self {
            dir,
            whole: Vec::new(),
            ends: Vec::new(),
        };
        let first = bench.run("first", None);
        assert!(first.started, "{}", first.stderr);
        bench.whole = first.left.unwrap();
        let path = bench.dir.join("first.audit");
        let whole = bench.whole.len() as u64;
        while bench.ends.last().is_none_or(|end| end.bytes < whole) {
            let next = bench.ends.len() as u64 + 1;
            bench.ends.push(end_of(&path, next).unwrap());
        }
        bench
    }

    /// `run` on an audit file that holds `bytes`, or on none.
    fn run(&self, name: &str, bytes: Option<&[u8]>) -> Start {
        let audit = self.dir.join(format!("{name}.audit"));
        if let Some(bytes) = bytes {
            fs::write(&audit, bytes).unwrap();
        }
        let out = self.dir.join(format!("{name}-out"));
        let result = Command::new(self.dir.join("oa-regional-session"))
            .args(["run", "--synthetic-model", "--input"])
            .arg(self.dir.join("input.tsv"))
            .arg("--out")
            .arg(&out)
            .arg("--entry-audit")
            .arg(&audit)
            .output_retrying()
            .unwrap();
        let prefix = format!("{name}.audit");
        let mut beside = Vec::new();
        for entry in fs::read_dir(&self.dir).unwrap() {
            let entry = entry.unwrap();
            let file = entry.file_name().into_string().unwrap();
            if file.starts_with(&prefix) && file != prefix {
                beside.push((file, fs::read(entry.path()).unwrap()));
            }
        }
        beside.sort();
        let started = result.status.success();
        assert_eq!(started, out.join("COMPLETE").exists(), "{name}");
        Start {
            started,
            stderr: String::from_utf8_lossy(&result.stderr).into_owned(),
            left: fs::read(&audit).ok(),
            beside,
        }
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

// Derivation: a run leaves a chain of five records and the same input leaves the same chain, byte for
// byte. On a file that is not there, is empty, or was cut short in its first record at any part of
// it, a run starts and leaves that chain; the bytes cut off are in a file of their own and stderr
// says how many. On a file that holds a whole record, cut short behind it or not, and on one that is
// whole and wrong or damaged ahead of its last record, it does not start, says why by the record,
// and changes no file.
// REQ: OA-AUDIT-004, OA-AUDIT-017
#[test]
fn a_run_starts_on_a_chain_with_no_whole_record_and_changes_no_other() {
    let bench = Bench::new("run");
    let whole = &bench.whole;
    assert_eq!(bench.ends.len(), 5);
    let first = bench.ends[0].bytes as usize;
    let last = bench.ends[3].bytes as usize;
    for (name, cut) in [("absent", None), ("empty", Some(0))] {
        let start = bench.run(name, cut.map(|cut| &whole[..cut]));
        assert!(start.started, "{name}: {}", start.stderr);
        assert!(start.left.as_ref() == Some(whole), "{name}: the chain");
        assert!(start.beside.is_empty(), "{name}");
        assert!(!start.stderr.contains("audit file"), "{}", start.stderr);
    }
    for cut in [9, 30, 50, first / 2, first - 60, first - 20, first - 1] {
        let name = format!("first-{cut}");
        let start = bench.run(&name, Some(&whole[..cut]));
        assert!(start.started, "{name}: {}", start.stderr);
        assert!(start.left.as_ref() == Some(whole), "{name}: the chain");
        let kept = (format!("{name}.audit.torn"), whole[..cut].to_vec());
        assert_eq!(start.beside, [kept], "{name}");
        let said = format!("{cut} bytes kept in ");
        assert!(start.stderr.contains(&said), "{name}: {}", start.stderr);
        assert!(start.stderr.contains("REPORT TO TECHNICIAN"), "{name}");
    }
    let flipped = |at: usize| {
        let mut bytes = whole.clone();
        bytes[at] ^= 0x40;
        bytes
    };
    let mut refused = vec![
        (
            "whole".to_owned(),
            whole.clone(),
            "records; keep it and give a new file; REPORT TO TECHNICIAN: 5 whole\n".to_owned(),
        ),
        (
            "digest".to_owned(),
            flipped(whole.len() - 20),
            "REPORT TO TECHNICIAN: record 5\n".to_owned(),
        ),
        (
            "before".to_owned(),
            flipped(first / 2),
            "REPORT TO TECHNICIAN: record 1\n".to_owned(),
        ),
    ];
    let length = whole.len() - last;
    for cut in [9, 30, 50, length / 2, length - 60, length - 20, length - 1] {
        let says = format!("4 whole, and {cut} bytes of record 5 cut short\n");
        refused.push((format!("last-{cut}"), whole[..last + cut].to_vec(), says));
    }
    for (name, bytes, says) in refused {
        let start = bench.run(&name, Some(&bytes));
        assert!(!start.started, "{name}");
        assert!(start.stderr.contains(&says), "{name}: {}", start.stderr);
        assert!(start.left.as_ref() == Some(&bytes), "{name}: the file");
        assert!(start.beside.is_empty(), "{name}: {:?}", start.beside);
    }
}

// Derivation: the console makes its folder and its chain in it, so it never meets a chain that is
// there: a folder left by a crashed console, with a chain cut short, is refused as it is.
// REQ: OA-AUDIT-017
#[test]
fn a_console_does_not_start_in_the_folder_of_a_crashed_one() {
    let bench = Bench::new("console");
    let out = bench.dir.join("console-out");
    fs::create_dir(&out).unwrap();
    let torn = &bench.whole[..bench.whole.len() - 20];
    fs::write(out.join("entry-audit.log"), torn).unwrap();
    let script = bench.dir.join("script");
    fs::write(&script, "NEXT\nQUIT\n").unwrap();
    let result = run_script_session_with_files(
        &bench.dir.join("input.tsv"),
        &out,
        &ModelSource::Synthetic,
        &script,
        None,
        None,
        &ConsoleFiles::default(),
    );
    let why = result.expect_err("the folder is there");
    assert!(why.starts_with("create new output: "), "{why}");
    assert!(fs::read(out.join("entry-audit.log")).unwrap() == torn);
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "nothing is added");
}

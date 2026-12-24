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

/// What the variables that name a user say to every run: whoever starts a program can set them.
const NOT_THE_USER: &str = "987654";

const EXAMPLE: &str = "examples/synthetic-session.tsv";

/// A directory with the program and its input, and the chain a first run of them leaves.
struct Bench {
    dir: PathBuf,
    /// The whole chain of a run on a new file, and what its records say.
    whole: Vec<u8>,
    told: Vec<String>,
    /// The position after each of its records.
    ends: Vec<Verified>,
}

/// What one start came to.
struct Start {
    started: bool,
    stderr: String,
    /// The audit file after it.
    left: Option<Vec<u8>>,
    /// What the records of a run that started say.
    told: Vec<String>,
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

/// The records of the whole chain at `path`: the action, the target, the time and the details of each,
/// without the clock readings that end the record of a session's start or end.
fn told(path: &Path) -> Vec<String> {
    let mut file = oa_sealed::open_regular(path).unwrap().0;
    let length = file.metadata().unwrap().len();
    let mut told = Vec::new();
    let mut end = Verified::genesis();
    while end.bytes < length {
        let next = at(end.checkpoint.count + 1);
        let mut take = |record: oa_audit_core::Record| {
            let event = record.event;
            let text = |bytes: &[u8], length: usize| {
                String::from_utf8_lossy(&bytes[..length]).into_owned()
            };
            let mut details = text(&event.details, usize::from(event.details_len));
            if event.action == oa_audit_core::Action::SessionChange {
                details.truncate(details.find("wall_ms\t").unwrap());
            }
            let target = text(&event.target, usize::from(event.target_len));
            let (action, time) = (event.action, event.time_ns);
            told.push(format!("{action:?} {target} {time}\n{details}"));
        };
        end = verify_from(&mut file, end, next, Some(1), &mut take).unwrap();
    }
    told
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
            told: Vec::new(),
            ends: Vec::new(),
        };
        let first = bench.run("first", None);
        assert!(first.started, "{}", first.stderr);
        bench.whole = first.left.unwrap();
        bench.told = first.told;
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
            .envs(["USER", "LOGNAME", "SUDO_UID"].map(|name| (name, NOT_THE_USER)))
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
            told: if started { told(&audit) } else { Vec::new() },
            beside,
        }
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

// Derivation: a run leaves a chain of seven records, its start, those of five entries and its end, and
// the same input leaves the same records but for the clock readings of the first and the last. On a file that is not there, is empty, or was cut short in its first record at any part of
// it, a run starts and leaves that chain; the bytes cut off are in a file of their own and stderr
// says how many. On a file that holds a whole record, cut short behind it or not, and on one that is
// whole and wrong, of a later program, or damaged ahead of its last record, it does not start, says why by the record,
// and changes no file.
// REQ: OA-AUDIT-004, OA-AUDIT-017
#[test]
fn a_run_starts_on_a_chain_with_no_whole_record_and_changes_no_other() {
    let bench = Bench::new("run");
    let whole = &bench.whole;
    assert_eq!(bench.ends.len(), 7);
    let first = bench.ends[0].bytes as usize;
    let last = bench.ends[5].bytes as usize;
    for (name, cut) in [("absent", None), ("empty", Some(0))] {
        let start = bench.run(name, cut.map(|cut| &whole[..cut]));
        assert!(start.started, "{name}: {}", start.stderr);
        assert_eq!(start.told, bench.told, "{name}: the chain");
        assert!(start.beside.is_empty(), "{name}");
        assert!(!start.stderr.contains("audit file"), "{}", start.stderr);
    }
    for cut in [9, 30, 50, first / 2, first - 60, first - 20, first - 1] {
        let name = format!("first-{cut}");
        let start = bench.run(&name, Some(&whole[..cut]));
        assert!(start.started, "{name}: {}", start.stderr);
        assert_eq!(start.told, bench.told, "{name}: the chain");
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
    // The last record as a later program may write it: whole, of an action this one does not know. The
    // action is behind the domain (18), the version, the sequence, the time, the principal and the role.
    let mut later = whole.clone();
    let digest = whole.len() - 36;
    later[last + 18 + 1 + 8 + 8 + 8 + 1] = 200;
    let hashed = oa_sha256::sha256(&later[last..digest]);
    later[digest..digest + 32].copy_from_slice(&hashed);
    let mut refused = vec![
        (
            "later".to_owned(),
            later,
            "record 7 is whole and of a kind this program does not know (action 200)".to_owned(),
        ),
        (
            "whole".to_owned(),
            whole.clone(),
            "records; keep it and give a new file; REPORT TO TECHNICIAN: 7 whole\n".to_owned(),
        ),
        (
            "digest".to_owned(),
            flipped(whole.len() - 20),
            "REPORT TO TECHNICIAN: record 7\n".to_owned(),
        ),
        (
            "before".to_owned(),
            flipped(first / 2),
            "REPORT TO TECHNICIAN: record 1\n".to_owned(),
        ),
    ];
    let length = whole.len() - last;
    for cut in [9, 30, 50, length / 2, length - 60, length - 20, length - 1] {
        let says = format!("6 whole, and {cut} bytes of record 7 cut short\n");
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

// Derivation: the owner of a process's files in /proc is its user. A program this test starts has the
// same user, and the same login id, which goes from a process to those it starts. The first record
// names that user in its principal and its text, and nothing of what the variables say.
// REQ: OA-AUDIT-019
#[test]
fn a_start_names_the_user_the_system_gives_and_not_the_one_a_variable_does() {
    use std::os::unix::fs::MetadataExt;
    let bench = Bench::new("user");
    let user = fs::metadata("/proc/self").unwrap().uid();
    let mut file = oa_sealed::open_regular(&bench.dir.join("first.audit"))
        .unwrap()
        .0;
    let mut first = None;
    let mut take = |record: oa_audit_core::Record| first = Some(record.event);
    verify_from(&mut file, Verified::genesis(), at(1), Some(1), &mut take).unwrap();
    assert_eq!(
        first.unwrap().principal,
        oa_audit_core::os_user_principal(user)
    );
    let start = &bench.told[0];
    let login = match fs::read_to_string("/proc/self/loginuid").ok() {
        Some(id) if id.trim() == u32::MAX.to_string() => "not set".to_owned(),
        Some(id) => format!("operating system user {}", id.trim()),
        None => "not known, the operating system did not say".to_owned(),
    };
    let said = format!("\nstarted_by\toperating system user {user}\nlogin\t{login}\n");
    assert!(start.contains(&said), "{start}");
    assert!(!start.contains(NOT_THE_USER), "{start}");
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

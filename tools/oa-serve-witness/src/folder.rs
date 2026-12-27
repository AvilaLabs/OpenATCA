//! The folder the witness, or an engine's seat (`chair`), keeps its record in (shell):
//!
//! - `record`: what it holds, as text. Written whole beside itself (`record.part`) and then renamed. An
//!   engine's seat adds which start of its machine the record was last its own in.
//! - `order-recorded`: see [`order_on_record`].
//! - `lock`: held by the program that answers for this folder.
//! - `witness.sock` or `seat.sock`: where it is asked (`serve`).

use crate::rule::Record;
use oa_sealed::Sealed;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const HEAD: &str = "oa-serve-witness 1";
/// More than a record ever has: a longer file is not one.
const MOST_BYTES: u64 = 4_096;
/// The file that keeps [`order_on_record`].
const ON_RECORD: &str = "order-recorded";

/// A folder that is held: no other program answers for it until this is dropped.
pub struct Folder {
    dir: PathBuf,
    _lock: File,
    /// The start of the machine that each write puts in the record; the witness has none.
    start: Option<String>,
}

impl Folder {
    /// Opens the folder, or makes it, holds it and reads its record.
    pub fn open(dir: &Path) -> Result<(Self, Option<Record>), String> {
        let at = |e: io::Error| format!("{}: {e}", dir.display());
        oa_sealed::refuse(dir)?;
        match DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(at(e)),
            _ => {}
        }
        // Whoever can open the folder can open its socket, and speak on it for either engine.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(at)?;
        let lock = lock_file(dir).map_err(at)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "{}: another program holds this folder",
                    dir.display()
                ))
            }
            Err(TryLockError::Error(e)) => return Err(at(e)),
        }
        let (record, start) = read_whole(dir)?.map_or((None, None), |(r, s)| (Some(r), s));
        let folder = Self {
            dir: dir.to_path_buf(),
            _lock: lock,
            start,
        };
        Ok((folder, record))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The start of the machine in the record.
    pub fn start(&self) -> Option<&str> {
        self.start.as_deref()
    }

    /// The start of the machine that the writes from now on put in the record.
    pub fn set_start(&mut self, start: Option<String>) {
        self.start = start;
    }

    /// Puts the record on the disk. It is there only when this has succeeded.
    pub fn write(&self, record: &Record) -> io::Result<()> {
        let part = self.dir.join("record.part");
        let mut file = File::create(&part)?;
        file.write_all(file_text(record, self.start.as_deref()).as_bytes())?;
        file.sync_all()?;
        fs::rename(&part, self.dir.join("record"))?;
        oa_sealed::open(&self.dir)?.sync_all()
    }
}

/// The generation of the newest order past the rule that the folder's engine has put on its audit chain;
/// 0 for none, or when it cannot be read: a second record says less wrong than none.
pub fn order_on_record(dir: &Path) -> u64 {
    let mut text = String::new();
    let file = oa_sealed::open(&dir.join(ON_RECORD));
    let read = file.and_then(|file| file.take(MOST_BYTES).read_to_string(&mut text));
    read.map_or(0, |_| text.trim().parse().unwrap_or(0))
}

/// Keeps that the order of `generation` is on the audit chain.
pub fn put_order_on_record(dir: &Path, generation: u64) -> io::Result<()> {
    let mut file = File::create(dir.join(ON_RECORD))?;
    file.write_all(format!("{generation}\n").as_bytes())?;
    file.sync_all()
}

/// The record of the folder, none when there is no file. A file that is not exactly a record is an
/// error: what was lost cannot be guessed, and an old record would let two engines serve.
pub fn read(dir: &Path) -> Result<Option<Record>, String> {
    Ok(read_whole(dir)?.map(|(record, _)| record))
}

/// Whether the record of the folder was last its own in this start of the machine, or there is none.
/// An engine's seat that finds it was not is gated (`Seat::gate`).
pub fn of_this_start(dir: &Path) -> bool {
    match read_whole(dir) {
        Ok(None) => true,
        Ok(Some((_, start))) => start.is_some() && start == boot_id(),
        Err(_) => false,
    }
}

/// The record and the start of the machine that the file has with it.
fn read_whole(dir: &Path) -> Result<Option<(Record, Option<String>)>, String> {
    let path = dir.join("record");
    let at = |e: io::Error| format!("{}: {e}", path.display());
    let file = match oa_sealed::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(at(e)),
    };
    let mut bytes = Vec::new();
    file.take(MOST_BYTES).read_to_end(&mut bytes).map_err(at)?;
    parse(&bytes).map(Some).ok_or_else(|| {
        format!(
            "{}: this is not a record. Never put an old copy back: give the witness an empty folder and let the engine that serves enrol it",
            path.display()
        )
    })
}

/// The record as its file has it, without a start of the machine.
pub fn text(record: &Record) -> String {
    file_text(record, None)
}

fn file_text(record: &Record, start: Option<&str>) -> String {
    let start = start.map(|start| format!("start {start}\n"));
    format!(
        "{HEAD}\nsession {:032x}\nterm {}\nengine {}\nalone {}\n{}end\n",
        u128::from_be_bytes(record.session),
        record.term,
        record.engine,
        u8::from(record.alone),
        start.unwrap_or_default()
    )
}

/// Another text at each start of the machine; none when it cannot be read.
pub fn boot_id() -> Option<String> {
    let mut text = String::new();
    let file = oa_sealed::open(Path::new("/proc/sys/kernel/random/boot_id")).ok()?;
    file.take(64).read_to_string(&mut text).ok()?;
    let id = text.trim();
    let sound = !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    sound.then(|| id.to_owned())
}

/// Takes the bytes only when writing what was read gives the same bytes.
fn parse(bytes: &[u8]) -> Option<(Record, Option<String>)> {
    let mut lines = std::str::from_utf8(bytes).ok()?.lines().skip(1);
    let mut value = |name: &str| lines.next()?.strip_prefix(name);
    let session = u128::from_str_radix(value("session ")?, 16).ok()?;
    let term = value("term ")?.parse().ok()?;
    let engine = value("engine ")?.parse().ok()?;
    let alone = value("alone ")? == "1";
    let start = value("start ").map(str::to_owned);
    let record = Record {
        session: session.to_be_bytes(),
        term,
        engine,
        alone,
    };
    let sound = term > 0 && matches!(engine, 1 | 2);
    let same = file_text(&record, start.as_deref()).as_bytes() == bytes;
    (sound && same && start.as_deref() != Some("")).then_some((record, start))
}

fn lock_file(dir: &Path) -> io::Result<File> {
    let path = dir.join("lock");
    oa_sealed::refuse_io(&path)?;
    // seal-allow: the witness's own lock file, refused above by name and checked again below as what was opened
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).mode(0o600);
    let file = options.open(&path)?;
    Sealed::production().verify_open(&path, &file)?;
    Ok(file)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const RECORD: Record = Record {
        session: [0x1f; 16],
        term: 12,
        engine: 2,
        alone: true,
    };

    // REQ: OA-REG-143
    #[test]
    fn a_record_that_is_cut_or_changed_refuses_the_start() {
        let dir = std::env::temp_dir().join(format!("oa-witness-{}-record", std::process::id()));
        let (folder, none) = Folder::open(&dir).unwrap();
        assert_eq!(none, None);
        folder.write(&RECORD).unwrap();
        drop(folder);
        let whole = text(&RECORD).into_bytes();
        assert_eq!(Folder::open(&dir).unwrap().1, Some(RECORD));
        let refused = |bytes: &[u8]| {
            fs::write(dir.join("record"), bytes).unwrap();
            let why = Folder::open(&dir).err().unwrap_or_default();
            assert!(
                why.contains("Never put an old copy back"),
                "{}: {why}",
                String::from_utf8_lossy(bytes)
            );
        };
        for length in 0..whole.len() {
            refused(&whole[..length]);
        }
        let digits = (0..whole.len()).filter(|at| whole[*at].is_ascii_digit());
        for at in digits {
            let mut changed = whole.clone();
            changed[at] = b'x';
            refused(&changed);
        }
        // Numbers that read as the same ones and are not written so, and ones that no record has.
        for (from, to) in [
            ("term 12", "term 012"),
            ("term 12", "term 0"),
            ("engine 2", "engine 3"),
            ("end\n", "end\n\n"),
        ] {
            refused(text(&RECORD).replace(from, to).as_bytes());
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    // REQ: OA-REG-144
    #[test]
    fn a_record_with_the_start_of_the_machine_is_read_again_and_one_without_still_is() {
        let dir = std::env::temp_dir().join(format!("oa-witness-{}-start", std::process::id()));
        let (mut folder, _) = Folder::open(&dir).unwrap();
        // As a file written before the line was added.
        fs::write(dir.join("record"), text(&RECORD)).unwrap();
        assert_eq!(read_whole(&dir), Ok(Some((RECORD, None))));
        folder.set_start(Some("0a1b-2c".into()));
        folder.write(&RECORD).unwrap();
        drop(folder);
        let whole = fs::read(dir.join("record")).unwrap();
        assert!(whole.ends_with(b"alone 1\nstart 0a1b-2c\nend\n"));
        let (folder, record) = Folder::open(&dir).unwrap();
        assert_eq!((record, folder.start()), (Some(RECORD), Some("0a1b-2c")));
        assert_eq!(read(&dir), Ok(Some(RECORD)));
        // Cut anywhere, it is refused.
        for length in 0..whole.len() {
            fs::write(dir.join("record"), &whole[..length]).unwrap();
            assert!(read(&dir).is_err(), "cut at {length}");
        }
        assert!(boot_id().is_some_and(|id| Some(id) == boot_id()));
        fs::remove_dir_all(&dir).unwrap();
    }

    // REQ: OA-REG-144
    #[test]
    fn the_order_that_is_on_record_is_read_again_and_none_is_0() {
        let dir = std::env::temp_dir().join(format!("oa-witness-{}-order", std::process::id()));
        let (folder, _) = Folder::open(&dir).unwrap();
        assert_eq!(order_on_record(folder.dir()), 0);
        put_order_on_record(folder.dir(), 4_001).unwrap();
        assert_eq!(order_on_record(folder.dir()), 4_001);
        fs::remove_dir_all(&dir).unwrap();
    }
}

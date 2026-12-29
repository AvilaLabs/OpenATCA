//! A restart that begins from the newest state of the old log (OA-REG-109, OA-REG-156).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::input_log::InputSide;
use crate::input_log_recover::{resume, resume_from_state, NewLog, Resumed};
use crate::input_log_state_between::{between, between_path};
use crate::log_lock::successor_path;
use crate::runtime::state::session::decode;

/// Restarts from `old` into a new log in the new directory `own`, from the newest state.
fn from_state(old: &Path, own: &Path) -> Result<(FileLog, Resumed), String> {
    going_on_from_state(old, own, &mut runtime(LoadVariant::Conus))
}

/// The same into `into`, which goes on with the log.
fn going_on_from_state(
    old: &Path,
    own: &Path,
    into: &mut RegionalRuntime,
) -> Result<(FileLog, Resumed), String> {
    std::fs::create_dir(own).unwrap();
    let side = || InputSide::in_dir(own);
    let fresh = || Ok(runtime(LoadVariant::Conus));
    let new = NewLog {
        path: &own.join(LOG_FILE),
        side: &side,
        fresh: &fresh,
    };
    resume_from_state(old, None, &new, into)
}

/// The same from the first record.
fn from_the_start(old: &Path, own: &Path) -> (FileLog, Resumed) {
    std::fs::create_dir(own).unwrap();
    let mut runtime = runtime(LoadVariant::Conus);
    let adaptation = regional_adaptation_sha256(&runtime);
    let mut log = FileLog::create(&own.join(LOG_FILE), adaptation).unwrap();
    *log.side_mut() = InputSide::in_dir(own);
    resume(old, None, log, &mut runtime).unwrap()
}

/// A log whose newest state, of file 2, has `seconds` of cutoffs behind it, its engine gone.
fn gone(dir: &Path, seconds: u32) -> PathBuf {
    let mut live = in_three_files(dir, None);
    if seconds > 0 {
        live.step(601 + seconds);
        // One more, so that a torn last record leaves those seconds behind the state.
        live.step(602 + seconds);
    }
    live.log.finish();
    live.path
}

/// What two restarts of one log came to.
fn came_to(resumed: &Resumed) -> (u64, u64, Option<[u8; 32]>, u64) {
    (
        resumed.records,
        resumed.cutoffs,
        resumed.last_state,
        resumed.cut_bytes,
    )
}

// Derivation: a restart from the state of file 2, with the last file whole or torn, comes to the
// records, cutoffs and state digest of a restart from the first record, having read and applied only
// what is from that file on. Its log, with the list of the files before, replays from its first
// record.
// REQ: OA-REG-109, OA-REG-156
#[test]
fn a_restart_from_a_state_is_the_restart_from_the_first_record() {
    for torn in [false, true] {
        let (dir, _) = written(&format!("standby-restart-same-{torn}"));
        let old = gone(&dir, 30);
        if torn {
            let last = FileSet::of(&old).unwrap().file(2);
            let length = oa_sealed::read(&last).unwrap().len() as u64;
            cut(&last, length - 17);
        }
        let (log, state) = from_state(&old, &dir.join("state")).unwrap();
        assert_eq!(state.from.map(|from| from.0), Some(2), "{:?}", state.said);
        assert!(state.said.is_empty(), "{:?}", state.said);
        assert_eq!(state.cut_bytes > 0, torn);
        assert_eq!(state.new_log_stop, None);
        assert!(log.finish().stop.is_none());
        let line = String::from_utf8(bytes_of(dir.join("live.oalog.recovery")).unwrap()).unwrap();
        assert!(line.ends_with("\tfrom file 2\n"), "{line}");
        // Only so that the same log can be taken up a second time.
        std::fs::remove_file(successor_path(&old)).unwrap();
        let (log, start) = from_the_start(&old, &dir.join("start"));
        assert!(log.finish().stop.is_none());
        assert_eq!(start.from, None);
        assert_eq!(came_to(&state), came_to(&start));
        assert!(dir.join("live.oalog.recovery.1").exists());
        replays_from_its_first_file(&dir.join("state").join(LOG_FILE), &dir.join("again"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: the state of file 2 has 1 s of cutoffs behind it, less than the answers carried to the
// displays reach back, so the state before it is taken and it is said.
// REQ: OA-REG-156, OA-REG-139
#[test]
fn a_restart_takes_no_state_with_less_behind_it_than_the_answers_reach_back() {
    let (dir, _) = written("standby-restart-young");
    let old = gone(&dir, 0);
    let (log, resumed) = from_state(&old, &dir.join("own")).unwrap();
    assert_eq!(resumed.from.map(|from| from.0), Some(1));
    let said = &resumed.said;
    assert!(
        said.len() == 1 && said[0].starts_with("refused\t2\tless than 20 s"),
        "{said:?}"
    );
    assert!(log.finish().stop.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the log restarted from is that of a standby that took over from a state, so its first
// files are another folder's and it names them. Both restarts read through that list.
// REQ: OA-REG-156, OA-REG-109
#[test]
fn a_log_that_lists_another_folder_is_restarted_from() {
    let (dir, _) = written("standby-restart-listed");
    let live = in_three_files(&dir, None);
    live.log.finish();
    let (one, _) = switched(&dir, &live.path, &live.load, (1..=605).chain([630, 631]));
    assert_eq!(one.from.map(|from| from.0), Some(2));
    let b = dir.join("standby").join(LOG_FILE);
    assert!(before_path(&b).exists());
    let (log, state) = from_state(&b, &dir.join("state")).unwrap();
    assert!(state.from.is_some(), "{:?}", state.said);
    assert!(log.finish().stop.is_none());
    replays_from_its_first_file(&dir.join("state").join(LOG_FILE), &dir.join("again"));
    std::fs::remove_file(successor_path(&b)).unwrap();
    let (log, start) = from_the_start(&b, &dir.join("start"));
    assert!(log.finish().stop.is_none());
    assert_eq!(came_to(&state), came_to(&start));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the restart ends at each step in turn, as a killed process would. Before it takes the
// successor name, the same old log is restarted from again. From there on the old log is refused with
// the new one's name, and the new one, which holds the whole rebuild, is restarted from. Each time
// one session goes on with every record of the old one, once.
// REQ: OA-REG-109, OA-REG-138
#[test]
fn a_restart_ended_at_any_step_is_made_again() {
    let (dir, _) = written("standby-restart-ended");
    let old = gone(&dir, 30);
    let steps = [
        ("restart-recovered", false),
        ("before-name", false),
        ("restart-rebuilt", false),
        ("restart-named", true),
        ("state-create", true),
    ];
    let (mut old, mut records) = (old, 0);
    for (step, named) in steps {
        let own = dir.join(step);
        crate::step_io::set_call_hook(
            &own,
            std::sync::Arc::new(move |label: &str| assert!(label != step, "ended at {step}")),
        );
        let (from, into) = (old.clone(), own.clone());
        let ended = std::thread::spawn(move || from_state(&from, &into).map(drop));
        // The state is brought by a thread of its own: its end leaves the restart standing.
        assert_eq!(ended.join().is_err(), step != "state-create", "{step}");
        let new = own.join(LOG_FILE);
        assert_eq!(successor_path(&old).exists(), named, "{step}");
        if named {
            let why = from_state(&old, &dir.join(format!("{step}-old"))).map(drop);
            assert!(why.unwrap_err().contains(new.to_str().unwrap()), "{step}");
        }
        let from = if named { &new } else { &old };
        let (log, resumed) = from_state(from, &dir.join(format!("{step}-again"))).unwrap();
        assert!(log.finish().stop.is_none(), "{step}");
        assert!(resumed.records >= records, "{step}");
        records = resumed.records;
        if named {
            old = dir.join(format!("{step}-again")).join(LOG_FILE);
        } else {
            std::fs::remove_file(successor_path(&old)).unwrap();
        }
    }
    replays_from_its_first_file(&old, &dir.join("again"));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a training session's log has states too. Neither a restart nor a standby begins from
// one: its input is simulated. Its first file gone to another folder changes nothing of that.
// REQ: OA-TRN-008, OA-REG-156
#[test]
fn a_training_log_is_refused_though_it_has_states() {
    let (dir, _) = written("standby-restart-training");
    let mut live = Live::new(&dir);
    live.log.apply(&mut live.runtime, &LogInput::Training);
    live.log.sync_beside_step();
    live.log.go_on_at_frame_out();
    for second in [1, 2] {
        live.step(second);
    }
    live.log.apply(&mut live.runtime, &LogInput::GoesOn);
    there(&state_path(&live.path, 1));
    live.step(30);
    live.log.finish();
    let fresh = || Ok(runtime(LoadVariant::Conus));
    let first = runtime(LoadVariant::Conus);
    let own = dir.join("standby");
    let why = stand_by_from_state(first, &fresh, &live.path, &own, None, None).map(drop);
    let why = why.unwrap_err();
    assert!(why.contains("TRAINING"), "{why}");
    std::fs::rename(&live.path, dir.join("aside")).unwrap();
    let why = from_state(&live.path, &dir.join("own"))
        .map(drop)
        .unwrap_err();
    assert!(
        why.starts_with("A LIVE SESSION REFUSES SIMULATED INPUT: "),
        "{why}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the first file is made unreadable behind the state: a byte in its middle is changed. A
// restart from the state does not read it and goes on; one from the first record cannot.
// REQ: OA-REG-109
#[test]
fn a_restart_from_a_state_does_not_read_the_files_before_it() {
    let (dir, _) = written("standby-restart-unread");
    let old = gone(&dir, 30);
    let mut bytes = bytes_of(&old).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    std::fs::write(&old, bytes).unwrap();
    let (log, resumed) = from_state(&old, &dir.join("state")).unwrap();
    assert_eq!(
        resumed.from.map(|from| from.0),
        Some(2),
        "{:?}",
        resumed.said
    );
    assert!(log.finish().stop.is_none());
    std::fs::remove_file(successor_path(&old)).unwrap();
    let own = dir.join("start");
    std::fs::create_dir(&own).unwrap();
    let mut runtime = runtime(LoadVariant::Conus);
    let adaptation = regional_adaptation_sha256(&runtime);
    let log = FileLog::create(&own.join(LOG_FILE), adaptation).unwrap();
    let whole = resume(&old, None, log, &mut runtime);
    let records = whole.as_ref().map(|(_, resumed)| resumed.records);
    assert!(!records.is_ok_and(|records| records >= resumed.records));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A log in three files with states between them too, of which the one taken at second 633 has 32 s
/// of cutoffs behind it and the one at second 663 only 2 s; its engine gone. With the path of the
/// first of the two.
fn gone_with_states_between(dir: &Path) -> (Live, PathBuf) {
    let mut live = in_three_files(dir, None);
    live.log.states_each_for_test(30);
    for second in 603..=665 {
        live.step(second);
        live.log.frame_out(&mut live.runtime);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !live.log.states_for_test().0 {
            assert!(std::time::Instant::now() < until, "the state thread");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    let file = FileSet::of(&live.path).unwrap().file(2);
    let taken = between(&file);
    assert_eq!(taken.len(), 2, "the newest two are kept");
    let older = taken[1].1.clone();
    (live, older)
}

// Derivation: the state at second 663 has too little behind it, so the one at second 633 is taken:
// the restart applies the records from there on only, and comes to what a restart from the first
// record comes to. Its log, which holds the records and evidence before the state as the old one
// had them, replays from its first record.
// REQ: OA-REG-156, OA-REG-109
#[test]
fn a_restart_from_a_state_between_files_is_the_restart_from_the_first_record() {
    let (dir, _) = written("standby-restart-between");
    let (live, taken) = gone_with_states_between(&dir);
    live.log.finish();
    let old = live.path;
    let (log, state) = from_state(&old, &dir.join("state")).unwrap();
    let (file, first) = state.from.unwrap();
    assert_eq!(file, 2, "{:?}", state.said);
    assert!(taken
        .to_str()
        .unwrap()
        .contains(&format!(".at{first:012}.")));
    assert!(
        state.said.len() == 1 && state.said[0].contains("less than 20 s"),
        "{:?}",
        state.said
    );
    assert!(log.finish().stop.is_none());
    std::fs::remove_file(successor_path(&old)).unwrap();
    let (log, start) = from_the_start(&old, &dir.join("start"));
    assert!(log.finish().stop.is_none());
    assert_eq!(came_to(&state), came_to(&start));
    replays_from_its_first_file(&dir.join("state").join(LOG_FILE), &dir.join("again"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cuts the file at `path` to its first `bytes`.
fn cut(path: &Path, bytes: u64) {
    // seal-allow: test cuts a file it wrote in its temp dir
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_len(bytes).unwrap();
}

/// What can be wrong with a state between files, and what is said of it.
#[derive(Clone, Copy, Debug)]
enum Harm {
    CutShort,
    OneByteChanged,
    /// The log was cut back behind the state's place, as a lost write leaves it.
    NewerThanTheLog,
}

// Derivation: the state at second 633 is cut off, has a byte changed, or is of records the log no
// longer holds. It is passed over, said, and the state the file begins with is taken; the restart
// comes to the records the log holds.
// REQ: OA-REG-156
#[test]
fn a_state_between_files_that_cannot_be_taken_is_passed_over_for_the_one_before() {
    for harm in [Harm::CutShort, Harm::OneByteChanged, Harm::NewerThanTheLog] {
        let (dir, _) = written(&format!("standby-restart-harm-{harm:?}"));
        let (live, taken) = gone_with_states_between(&dir);
        live.log.finish();
        let old = live.path;
        let mut bytes = oa_sealed::read(&taken).unwrap();
        let why = match harm {
            Harm::CutShort => {
                cut(&taken, bytes.len() as u64 / 2);
                "Torn"
            }
            Harm::OneByteChanged => {
                let at = bytes.len() / 2;
                bytes[at] ^= 1;
                std::fs::write(&taken, &bytes).unwrap();
                "Altered"
            }
            Harm::NewerThanTheLog => {
                let file = FileSet::of(&old).unwrap().file(2);
                let held = oa_sealed::read(&taken).unwrap();
                let mut side = InputSide::none();
                let at = decode(&held, &mut runtime(LoadVariant::Conus), &mut side, &|_| {
                    true
                });
                let place = at.unwrap().1.offset;
                cut(&file, place - 10);
                "newer than the last whole record"
            }
        };
        let (log, resumed) = from_state(&old, &dir.join("own")).unwrap();
        let said = resumed.said.join("; ");
        assert!(said.contains(why), "{harm:?}: {said}");
        assert_eq!(resumed.from.map(|from| from.0), Some(2), "{harm:?}: {said}");
        assert!(log.finish().stop.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: a standby of that log begins at the state at second 663, the newest there is, takes
// over by order and goes on. Its log, which holds the records before the state as the live one had
// them, replays from its first record.
// REQ: OA-REG-156, OA-REG-138
#[test]
fn a_standby_from_a_state_between_files_holds_the_whole_log() {
    let (dir, _) = written("standby-between");
    let (live, _) = gone_with_states_between(&dir);
    live.log.finish();
    let (followed, _) = switched(&dir, &live.path, &live.load, (1..=665).chain([670, 671]));
    let (file, first) = followed.from.unwrap();
    let newest = between(&FileSet::of(&live.path).unwrap().file(2))[0].0;
    assert_eq!((file, first), (2, newest));
    replays_from_its_first_file(&dir.join("standby").join(LOG_FILE), &dir.join("again"));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a standby follows the log from the state of file 2 and takes its own states between
// files, of its own log. It takes over at second 665 and its engine is gone 5 s later. The restart
// takes a state the standby took while it followed, which has more than 20 s behind it, and not the
// one its file begins with.
// REQ: OA-REG-156, OA-REG-109
#[test]
fn a_restart_just_after_a_switch_takes_a_state_the_standby_took_while_it_followed() {
    let (dir, _) = written("standby-between-killed");
    let mut live = in_three_files(&dir, None);
    for second in 603..=665 {
        live.step(second);
        live.log.frame_out(&mut live.runtime);
    }
    live.log.finish();
    let (followed, _) = switched(&dir, &live.path, &live.load, 1..=670);
    assert_eq!(followed.from.map(|from| from.0), Some(2));
    let own = dir.join("standby").join(LOG_FILE);
    let file = FileSet::of(&own).unwrap().file(2);
    let mut taken = between(&file);
    // The states' thread goes on behind the standby: a third is there until it has removed the oldest.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while taken.len() > 2 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(5));
        taken = between(&file);
    }
    assert!(!taken.is_empty() && taken.len() <= 2, "{}", taken.len());
    let (log, resumed) = from_state(&own, &dir.join("restarted")).unwrap();
    let (file, first) = resumed.from.unwrap();
    assert_eq!(file, 2, "{:?}", resumed.said);
    assert!(
        taken.iter().any(|held| held.0 == first),
        "{first}: {:?}",
        resumed.said
    );
    assert!(log.finish().stop.is_none());
    replays_from_its_first_file(&dir.join("restarted").join(LOG_FILE), &dir.join("again"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A restart from the state between files of the log `gone_with_states_between` leaves, that goes on
/// with the cutoffs of `seconds`, each with its frame and its states, and is then killed. With the
/// sequence of the state it began from and where its own folder has that state.
fn restarted_and_killed(
    dir: &Path,
    seconds: std::ops::RangeInclusive<u32>,
) -> (PathBuf, u64, PathBuf) {
    let (live, _) = gone_with_states_between(dir);
    live.log.finish();
    let own = dir.join("once");
    let mut runtime = runtime(LoadVariant::Conus);
    let (mut log, resumed) = going_on_from_state(&live.path, &own, &mut runtime).unwrap();
    let (file, first) = resumed.from.unwrap();
    assert_eq!(file, 2, "{:?}", resumed.said);
    let path = own.join(LOG_FILE);
    let brought = between_path(&FileSet::of(&path).unwrap().file(2), first);
    there(&brought);
    // The seconds go by faster than a disk need take them, which stops a paced log at ten.
    log.set_pacing(crate::durable_sync::Pacing::Unpaced);
    log.states_each_for_test(30);
    for second in seconds {
        let input = LogInput::Step {
            batch: fed(&live.load, second),
            stamp: second_stamp(second),
        };
        log.apply(&mut runtime, &input);
        log.frame_out(&mut runtime);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !log.states_for_test().0 {
            assert!(std::time::Instant::now() < until, "the state thread");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert_eq!(log.finish().stop, None);
    (path, first, brought)
}

// Derivation: a restarted engine is killed 5 s after its first frame. Its own newest state has too
// little behind it, so the second restart takes the one the first began from, which the new log was
// given: it comes to what a restart from the first record comes to, and its log replays from its
// first file.
// REQ: OA-REG-156, OA-REG-109
#[test]
fn a_restart_soon_after_a_restart_takes_the_state_that_one_began_from() {
    let (dir, _) = written("standby-restart-twice");
    let (old, first, _) = restarted_and_killed(&dir, 666..=671);
    let (log, state) = from_state(&old, &dir.join("state")).unwrap();
    assert_eq!(state.from, Some((2, first)), "{:?}", state.said);
    assert!(log.finish().stop.is_none());
    std::fs::remove_file(successor_path(&old)).unwrap();
    let (log, start) = from_the_start(&old, &dir.join("start"));
    assert!(log.finish().stop.is_none());
    assert_eq!(came_to(&state), came_to(&start));
    replays_from_its_first_file(&dir.join("state").join(LOG_FILE), &dir.join("again"));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the restarted engine goes on for 35 s and takes states at its first frame and 30 s
// later. The one it was given is then the third, and is removed.
// REQ: OA-REG-156
#[test]
fn the_state_a_restart_began_from_goes_when_two_newer_are_there() {
    let (dir, _) = written("standby-restart-brought-gone");
    let (path, _, brought) = restarted_and_killed(&dir, 666..=701);
    assert!(!brought.exists());
    assert_eq!(between(&FileSet::of(&path).unwrap().file(2)).len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

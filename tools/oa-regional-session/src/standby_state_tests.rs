//! A standby that begins from the newest state of the live log (OA-REG-156).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::input_log_file::state_path;
use crate::input_log_set::{before_path, head_in, FileSet, NextHeader};

/// A spoiling: its name, the states of files 1 and 2, the file then begun from and what is said.
type Case<'a> = (&'a str, [&'a [u8]; 2], Option<u32>, &'a [&'a str]);

/// The cutoffs of the live session: its log goes on in a new file at 301 and at 601.
const CUTOFFS: [u32; 8] = [1, 2, 3, 301, 302, 303, 601, 602];

/// A live session in `dir` with a log in three files, the second and third with their states.
/// `said` is a record of its own ahead of the cutoffs.
fn in_three_files(dir: &Path, said: Option<&str>) -> Live {
    let mut live = Live::new(dir);
    if let Some(row) = said {
        let row = LogInput::Console(row.to_owned());
        live.log.apply(&mut live.runtime, &row);
    }
    live.log.sync_beside_step();
    live.log.set_behind_after_for_test(u64::MAX);
    live.log.go_on_in_new_files();
    live.log.go_on_at_frame_out();
    for second in CUTOFFS {
        live.step(second);
        live.log.frame_out(&mut live.runtime);
        let until = Instant::now() + std::time::Duration::from_secs(30);
        while !live.log.states_for_test().0 {
            assert!(Instant::now() < until, "the state thread");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert!(state_path(&live.path, 1).exists() && state_path(&live.path, 2).exists());
    live
}

/// Every file of the log in `own` and its evidence, read through its list, are those of the log at
/// `live`, and with `goes_on` its last may hold records past them.
fn holds_the_live_log(own: &Path, live: &Path, goes_on: bool) {
    let (own, live) = (FileSet::of(own).unwrap(), FileSet::of(live).unwrap());
    let held = (0..).take_while(|number| live.file(*number).exists());
    let held = held.collect::<Vec<_>>();
    assert!(held.len() > 1, "{held:?}");
    for &number in &held {
        let last = Some(&number) == held.last();
        let (own, live) = (own.file(number), live.file(number));
        for (own, live) in [
            (evidence_path(&own), evidence_path(&live)),
            (own.clone(), live.clone()),
        ] {
            let (own, live) = (bytes_of(own).unwrap(), bytes_of(live).unwrap());
            assert!(own == live || goes_on && last && own.starts_with(&live));
        }
    }
}

/// Replays the log at `log` from its first file, with its own files in `dir`: every evidence line is
/// the log's own.
fn replays_from_its_first_file(log: &Path, dir: &Path) {
    let replayed = follow(runtime(LoadVariant::Conus), log, dir).unwrap();
    assert!(replayed.in_step() && replayed.from.is_none());
    holds_the_live_log(&dir.join(LOG_FILE), log, false);
}

/// Waits for the thread that writes a state to give it the name `path`.
fn there(path: &Path) {
    let until = Instant::now() + std::time::Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < until, "{}", path.display());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A standby of `log` from its newest state that takes over by order, fed `seconds`.
/// Its files are in `dir/standby`.
fn switched(
    dir: &Path,
    log: &Path,
    load: &ScaleLoad,
    seconds: impl IntoIterator<Item = u32>,
) -> (Followed, Vec<Shown>) {
    let (heard, standby) = spawned(dir, log, true, None, LONGEST_SILENT, true);
    for second in seconds {
        heard.send(fed(load, second)).unwrap();
    }
    drop(heard);
    let (followed, frames) = standby.join().unwrap();
    (followed.unwrap(), frames)
}

// Derivation: two live sessions given the same feed write the same logs. A standby of one follows
// from the start and a standby of the other from the state of the third file; the engine dies, or is
// switched by order, and both go on. The frames shown, the logs and the evidence are the same, and
// the folder of the one that began from the state replays alone from its first record.
// REQ: OA-REG-156, OA-REG-138
#[test]
fn a_standby_from_a_state_goes_on_as_one_from_the_start() {
    for ordered in [false, true] {
        let ended = [false, true].map(|from_state| {
            let name = format!("standby-state-{ordered}-{from_state}");
            let (dir, _) = written(&name);
            let live = in_three_files(&dir, None);
            let (heard, standby) =
                spawned(&dir, &live.path, ordered, None, LONGEST_SILENT, from_state);
            for second in CUTOFFS.into_iter().chain(603..=610) {
                heard.send(fed(&live.load, second)).unwrap();
            }
            if ordered {
                live.log.finish();
            } else {
                drop(live.log);
            }
            drop(heard);
            let (followed, frames) = standby.join().unwrap();
            (dir, followed.unwrap(), frames)
        });
        let [(start_dir, start, start_frames), (state_dir, state, state_frames)] = ended;
        assert_eq!((start.from, state.from.map(|from| from.0)), (None, Some(2)));
        assert!(state.said.is_empty(), "{:?}", state.said);
        assert_eq!(
            (state.records, state.cutoffs, state.took_over),
            (start.records, start.cutoffs, start.took_over)
        );
        assert_eq!(start_frames.len(), 5);
        // A frame's number after a takeover, how long it says the picture was absent and whether
        // the new log's disk is behind are by the host's clock.
        let seen = |frames: Vec<Shown>| {
            let parts = frames.into_iter();
            let parts = parts.map(|shown| {
                let said = shown.statuses.split('|');
                let said = said.filter(|line| {
                    !line.contains("PICTURE ABSENT") && !line.contains("INPUT LOG BEHIND")
                });
                let said = said.collect::<Vec<_>>().join("|");
                (shown.picture, said, shown.sounds)
            });
            format!("{:?}", parts.collect::<Vec<_>>())
        };
        assert_eq!(seen(state_frames), seen(start_frames));
        let [own_start, own_state] =
            [&start_dir, &state_dir].map(|dir| dir.join("standby").join(LOG_FILE));
        // Each holds its live log, and behind it what it wrote once it served, which is by its
        // own clock.
        for (own, dir) in [(&own_start, &start_dir), (&own_state, &state_dir)] {
            holds_the_live_log(own, &dir.join("live.oalog"), true);
        }
        // The files before are in the live log's folder alone, and it names them.
        assert!(before_path(&own_state).exists() && !own_state.exists());
        there(&state_path(&own_state, 2));
        replays_from_its_first_file(&own_state, &state_dir.join("again"));
        // And every record of the live log is read as before.
        let live = state_dir.join("live.oalog");
        let adaptation = regional_adaptation_sha256(&runtime(LoadVariant::Conus));
        let source = crate::input_log_file::open_log(&live).unwrap();
        let mut reader = StreamReader::new(source, &adaptation).unwrap();
        let mut records = 0;
        while reader.next_record().unwrap().is_some() {
            records += 1;
        }
        assert_eq!(records, state.records);
        let _ = std::fs::remove_dir_all(&start_dir);
        let _ = std::fs::remove_dir_all(&state_dir);
    }
}

// Derivation: two switches. The second engine takes over from a state of the first and goes on in a
// fourth file; the third takes over from the second's newest state. Its list names both folders, and
// it replays from its first file through them. With the first folder moved away, a replay stops and
// says where the files are not, and a standby from the own state still begins. With another session's
// log put there, the replay refuses it.
// REQ: OA-REG-156
#[test]
fn a_log_after_two_switches_lists_two_folders_and_says_what_is_missing() {
    let (dir, _) = written("standby-state-twice");
    let [first, other, second] = ["a", "other", "second"].map(|name| dir.join(name));
    for folder in [&first, &other, &second] {
        std::fs::create_dir(folder).unwrap();
    }
    let live = in_three_files(&first, None);
    live.log.finish();
    let (one, _) = switched(&dir, &live.path, &live.load, (1..=605).chain([903, 904]));
    assert_eq!(
        (one.from.map(|from| from.0), one.took_over),
        (Some(2), Some(5))
    );
    let b = dir.join("standby").join(LOG_FILE);
    there(&state_path(&b, 3));
    let (two, _) = switched(&second, &b, &live.load, 905..=912);
    assert_eq!(
        (two.from.map(|from| from.0), two.took_over),
        (Some(3), Some(5))
    );
    let c = second.join("standby").join(LOG_FILE);
    let list = String::from_utf8(bytes_of(before_path(&c)).unwrap()).unwrap();
    for named in [&live.path, &b] {
        assert!(list.contains(named.to_str().unwrap()), "{list}");
    }
    replays_from_its_first_file(&c, &dir.join("again"));

    let aside = dir.join("aside");
    std::fs::rename(&first, &aside).unwrap();
    let not_there = format!("{}, which is not there", live.path.display());
    let why = follow(runtime(LoadVariant::Conus), &b, &dir.join("none")).unwrap_err();
    assert!(why.contains(&not_there), "{why}");
    let why = crate::input_log_file::open_log(&c).map(drop).unwrap_err();
    assert!(why.contains(&not_there), "{why}");
    let fresh = || Ok(runtime(LoadVariant::Conus));
    let own = dir.join("moved");
    let begun =
        stand_by_from_state(runtime(LoadVariant::Conus), &fresh, &b, &own, None, None).unwrap();
    assert_eq!(begun.from.map(|from| from.0), Some(3));
    assert!(begun.in_step(), "{}", begun.text());

    let another = in_three_files(&other, Some("RNG 40"));
    another.log.finish();
    std::fs::rename(&other, &first).unwrap();
    let why = follow(runtime(LoadVariant::Conus), &b, &dir.join("wrong")).unwrap_err();
    assert!(why.contains("do not go together"), "{why}");
    assert!(why.contains(live.path.to_str().unwrap()), "{why}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the standby ends at each step of the writing of its list in turn, as a killed process
// would. There is no list or a whole one, and another standby then begins from the same state.
// REQ: OA-REG-156
#[test]
fn a_standby_ended_while_it_writes_its_list_leaves_none_or_a_whole_one() {
    let (dir, _) = written("standby-state-ended");
    let live = in_three_files(&dir, None);
    live.log.finish();
    let steps = [
        ("before-create", false),
        ("before-write", false),
        ("before-name", false),
        ("before-folder", true),
    ];
    for (step, whole) in steps {
        let own = dir.join(step);
        crate::step_io::set_call_hook(
            &own,
            std::sync::Arc::new(move |label: &str| assert!(label != step, "ended at {step}")),
        );
        let (log, into) = (live.path.clone(), own.clone());
        let ended = std::thread::spawn(move || {
            let fresh = || Ok(runtime(LoadVariant::Conus));
            let first = runtime(LoadVariant::Conus);
            stand_by_from_state(first, &fresh, &log, &into, None, None)
        });
        assert!(ended.join().is_err(), "{step}");
        let log = own.join(LOG_FILE);
        assert_eq!(before_path(&log).exists(), whole, "{step}");
        assert_eq!(
            FileSet::of(&log).unwrap().own_from(),
            if whole { 2 } else { 0 }
        );
        let again = dir.join(format!("{step}-again"));
        let fresh = || Ok(runtime(LoadVariant::Conus));
        let first = runtime(LoadVariant::Conus);
        let begun = stand_by_from_state(first, &fresh, &live.path, &again, None, None).unwrap();
        assert_eq!(begun.from.map(|from| from.0), Some(2), "{step}");
        holds_the_live_log(&again.join(LOG_FILE), &live.path, false);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The cutoffs of a live session that goes on in three later files, at 301, 601 and 901.
const FOUR_FILES: [u32; 10] = [1, 2, 3, 301, 302, 303, 601, 602, 603, 901];

/// The first part of a state at which `a` and `b` differ, or `head` for what is before them.
fn differing(a: &[u8], b: &[u8]) -> Option<&'static str> {
    const NAMES: [&str; 6] = [
        "tracker",
        "surveillance",
        "alerts",
        "flights",
        "presentation",
        "last frame",
    ];
    let cut = |state: &[u8]| {
        // The magic and the length in front, and the digest behind, differ when anything does.
        let mut rest = &state[16..state.len() - 32];
        let mut cut = Vec::new();
        for name in NAMES {
            let at = rest.windows(name.len()).position(|w| w == name.as_bytes());
            let (part, after) = rest.split_at(at.unwrap_or(rest.len()));
            cut.push(part.to_vec());
            rest = after;
        }
        cut.push(rest.to_vec());
        cut
    };
    let parts = cut(a).into_iter().zip(cut(b));
    let named = std::iter::once("head").chain(NAMES).zip(parts);
    let part = named.filter(|(_, (a, b))| a != b).map(|(name, _)| name);
    part.chain((a != b).then_some("length or digest")).next()
}

/// A standby of a live session from its start, given the feed as the session is, and that session.
/// The files of the standby are in `dir/standby`.
fn following(
    dir: &Path,
) -> (
    Live,
    std::sync::mpsc::Sender<ReceiptBatch>,
    std::thread::JoinHandle<Ended>,
) {
    let mut live = Live::new(dir);
    live.log.sync_beside_step();
    live.log.set_behind_after_for_test(u64::MAX);
    live.log.go_on_in_new_files();
    live.log.go_on_at_frame_out();
    let (heard, standby) = spawned(dir, &live.path, false, None, LONGEST_SILENT, false);
    (live, heard, standby)
}

/// One cutoff of the live session, its frame and its state, and the cutoff in the standby's feed.
fn both(live: &mut Live, heard: &std::sync::mpsc::Sender<ReceiptBatch>, second: u32) {
    heard.send(fed(&live.load, second)).unwrap();
    live.step(second);
    live.log.frame_out(&mut live.runtime);
    let until = Instant::now() + std::time::Duration::from_secs(30);
    while !live.log.states_for_test().0 {
        assert!(Instant::now() < until, "the state thread");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A standby of the log in `own`, a follower's that has served, begins from the state of file
/// `number` there and from no other folder, and its log replays from its first record.
fn begins_from_the_followers(dir: &Path, own: &Path, number: u32) {
    let fresh = || Ok(runtime(LoadVariant::Conus));
    let next = dir.join("next");
    let first = runtime(LoadVariant::Conus);
    let begun = stand_by_from_state(first, &fresh, own, &next, None, None).unwrap();
    assert_eq!(begun.from.map(|from| from.0), Some(number));
    assert!(begun.said.is_empty() && begun.in_step(), "{}", begun.text());
    let next = next.join(LOG_FILE);
    let list = String::from_utf8(bytes_of(before_path(&next)).unwrap()).unwrap();
    assert_eq!(list.lines().count(), 2, "{list}");
    assert!(list.contains(own.to_str().unwrap()), "{list}");
    assert!(!before_path(own).exists());
    replays_from_its_first_file(&next, &dir.join("again"));
}

// Derivation: the standby follows from the start a session that goes on in three later files. A
// state is a function of the records before it, so the one it writes for each file is the live
// engine's, byte for byte. The engine dies, the standby serves, and the next standby begins from the
// newest state in the folder of the one that serves.
// REQ: OA-REG-156, OA-REG-137
#[test]
fn a_follower_writes_the_live_engines_states_and_the_next_standby_begins_from_them() {
    let (dir, _) = written("standby-state-follower");
    let (mut live, heard, standby) = following(&dir);
    let own = dir.join("standby").join(LOG_FILE);
    let mut file = 0;
    for second in FOUR_FILES {
        both(&mut live, &heard, second);
        if second > 300 && second % 300 == 1 {
            file += 1;
            there(&state_path(&own, file));
        }
    }
    assert_eq!(file, 3);
    for number in 1..=file {
        let [theirs, ours] =
            [&live.path, &own].map(|log| bytes_of(state_path(log, number)).unwrap());
        assert_eq!(differing(&theirs, &ours), None, "file {number}");
    }
    drop(live.log);
    for second in 902..=909 {
        heard.send(fed(&live.load, second)).unwrap();
    }
    drop(heard);
    let (followed, frames) = standby.join().unwrap();
    assert!(followed.unwrap().took_over.is_some());
    assert_eq!(frames.len(), 5);
    begins_from_the_followers(&dir, &own, 3);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the engine dies while the standby is writing its first state, which is held until the
// standby serves. The state is then there whole, and the next standby begins from it.
// REQ: OA-REG-156
#[test]
fn a_follower_that_takes_over_while_its_first_state_is_written_keeps_it() {
    let (dir, _) = written("standby-state-held");
    let release = std::sync::Arc::new(AtomicBool::new(false));
    let held = std::sync::Arc::clone(&release);
    crate::step_io::set_call_hook(
        &dir.join("standby"),
        std::sync::Arc::new(move |label: &str| {
            let until = Instant::now() + std::time::Duration::from_secs(30);
            while label == "state-piece" && !held.load(Ordering::Acquire) {
                assert!(Instant::now() < until, "not released");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }),
    );
    let (mut live, heard, standby) = following(&dir);
    for second in [1, 2, 3, 301] {
        both(&mut live, &heard, second);
    }
    let taken_over = crate::log_lock::successor_path(&live.path);
    drop(live.log);
    for second in 302..=309 {
        heard.send(fed(&live.load, second)).unwrap();
    }
    there(&taken_over);
    let own = dir.join("standby").join(LOG_FILE);
    assert!(!state_path(&own, 1).exists());
    release.store(true, Ordering::Release);
    there(&state_path(&own, 1));
    drop(heard);
    assert!(standby.join().unwrap().0.unwrap().took_over.is_some());
    begins_from_the_followers(&dir, &own, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: two records that the log goes on with no cutoff between them: what came of the first
// file is not known at the second, whose number would be read as the first's. No state is taken
// there.
// REQ: OA-REG-156
#[test]
fn a_follower_takes_no_state_while_the_number_of_the_file_before_is_not_known() {
    let (dir, _) = written("standby-state-unknown");
    let mut live = Live::new(&dir);
    live.log.go_on_at_frame_out();
    live.step(1);
    for _ in 0..2 {
        live.log.apply(&mut live.runtime, &LogInput::GoesOn);
    }
    assert_eq!(live.log.states_for_test().1, 1);
    there(&state_path(&live.path, 1));
    assert!(!state_path(&live.path, 2).exists());
    live.log.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a log that begins with file 2 has that file's header and its records, and the keeper of a
// copy of it counts those bytes. A frame that shows a controller's row waits until the copy has them all.
// REQ: OA-REG-157, OA-REG-156
#[test]
fn a_log_begun_from_a_state_counts_its_places_from_its_own_first_file() {
    let (dir, _) = written("standby-state-counts");
    let mut live = in_three_files(&dir, None);
    live.log.finish();
    let adaptation = regional_adaptation_sha256(&live.runtime);
    let files = FileSet::of(&live.path).unwrap();
    let head = head_in(&files, 2).unwrap().unwrap();
    let header = NextHeader::parse(&head, &adaptation).unwrap();
    assert!(header.sequence > 1);
    let own = dir.join("own");
    std::fs::create_dir(&own).unwrap();
    let mut log = FileLog::create_later(&own.join(LOG_FILE), adaptation, &header, None).unwrap();
    let other = log.other_copy();
    let begun = log.position();
    assert_eq!(begun, head.len() as u64);
    log.apply(&mut live.runtime, &LogInput::Console("RNG 40".to_owned()));
    assert!(log.position() > begun);
    other.received(log.position() - 1);
    assert!(!other.frames_may_go());
    other.received(log.position());
    assert!(other.frames_may_go());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: each row spoils the newest state in one way. The standby says which it refused and why,
// takes the older one, or with none the first record, and ends with the live log either way.
// REQ: OA-REG-156
#[test]
fn a_state_that_cannot_be_taken_is_said_and_the_one_before_it_taken() {
    let (dir, _) = written("standby-state-refused");
    let live = in_three_files(&dir, None);
    let summary = live.log.finish();
    let other = dir.join("other");
    std::fs::create_dir(&other).unwrap();
    let another = in_three_files(&other, Some("RNG 40"));
    another.log.finish();
    let states = [1, 2].map(|number| state_path(&live.path, number));
    let [first, newest] = states.clone().map(|path| bytes_of(path).unwrap());
    let mut altered = newest.clone();
    altered[newest.len() / 2] ^= 1;
    let elsewhere = bytes_of(state_path(&another.path, 1)).unwrap();
    let cases: [Case<'_>; 5] = [
        ("good", [&first, &newest], Some(2), &[]),
        (
            "altered",
            [&first, &altered],
            Some(1),
            &["refused\t2\tAltered"],
        ),
        (
            "older",
            [&first, &first],
            Some(1),
            &["refused\t2\tPosition"],
        ),
        (
            "another",
            [&elsewhere, &altered],
            None,
            &["refused\t2\tAltered", "refused\t1\tPosition", "no state"],
        ),
        (
            "torn",
            [&first, &newest[..100]],
            Some(1),
            &["refused\t2\tTorn"],
        ),
    ];
    let taken = |name: &str, fresh: &dyn Fn() -> Result<RegionalRuntime, String>| {
        let own = dir.join(name);
        let first = runtime(LoadVariant::Conus);
        let followed = stand_by_from_state(first, fresh, &live.path, &own, None, None).unwrap();
        assert!(followed.in_step(), "{name} {}", followed.text());
        assert_eq!(followed.records, summary.records, "{name}");
        holds_the_live_log(&own.join(LOG_FILE), &live.path, false);
        (followed.from.map(|from| from.0), followed.said)
    };
    let new = || Ok(runtime(LoadVariant::Conus));
    let said_is = |said: &[String], wanted: &[&str]| {
        assert_eq!(said.len(), wanted.len(), "{said:?}");
        for (said, wanted) in said.iter().zip(wanted) {
            assert!(said.starts_with(wanted), "{said}");
        }
    };
    for (name, bytes, from, wanted) in cases {
        for (path, bytes) in states.iter().zip(bytes) {
            std::fs::write(path, bytes).unwrap();
        }
        let (found, said) = taken(name, &new);
        assert_eq!(found, from, "{name}");
        said_is(&said, wanted);
    }
    for (path, bytes) in states.iter().zip([&first, &newest]) {
        std::fs::write(path, bytes).unwrap();
    }
    // One ahead of the log: its file is not there.
    std::fs::write(state_path(&live.path, 3), &newest).unwrap();
    let (found, said) = taken("ahead", &new);
    assert_eq!(found, Some(2));
    said_is(&said, &["refused\t3\tits file is not there"]);
    std::fs::remove_file(state_path(&live.path, 3)).unwrap();
    // One deleted between being found and read: its runtime is asked for in between.
    let asked = std::cell::Cell::new(0);
    let deleting = || {
        asked.set(asked.get() + 1);
        if asked.get() == 1 {
            std::fs::remove_file(&states[1]).unwrap();
        }
        new()
    };
    let (found, said) = taken("deleted", &deleting);
    assert_eq!(found, Some(1));
    assert!(
        said.len() == 1 && said[0].starts_with("refused\t2\t"),
        "{said:?}"
    );
    // With no state at all it says so, once.
    std::fs::remove_file(&states[0]).unwrap();
    let (found, said) = taken("none", &new);
    assert_eq!(found, None);
    said_is(&said, &["no state to begin from"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[path = "standby_restart_tests.rs"]
mod restart;

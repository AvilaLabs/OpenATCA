//! The watched directory and the store (OA-WX-021).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::*;

// seal-allow: the committed public NOAA sample, compiled in; no data root is read
const SAMPLE: &[u8] = include_bytes!(
    "../../../testdata/noaa-mrms/MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz"
);
const NAME: &str = "MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz";
/// The sample's valid time, 2026-12-20 23:58:42Z.
const VALID_S: i64 = 1_797_811_122;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-watch-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn put(dir: &Path, name: &str, body: &[u8]) {
    std::fs::write(dir.join(name), body).unwrap();
}

fn at(after_s: i64) -> i64 {
    (VALID_S + after_s) * 1_000_000_000
}

/// The digests of the files among `events`, with whether each decoded.
fn files(events: &[WeatherEvent]) -> Vec<([u8; 32], bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            WeatherEvent::File(file, decoded) => {
                Some((file.sha256, matches!(decoded, Some(Ok(_)))))
            }
            WeatherEvent::Trouble(..) => None,
        })
        .collect()
}

fn troubles(events: &[WeatherEvent]) -> Vec<(Trouble, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            WeatherEvent::Trouble(trouble, on) => Some((*trouble, *on)),
            WeatherEvent::File(..) => None,
        })
        .collect()
}

// REQ: OA-WX-021
#[test]
fn the_time_in_a_file_name_is_read_exactly() {
    assert_eq!(time_of_name(NAME), Some(VALID_S));
    assert_eq!(time_of_name("a_19700101-000000.grib2.gz"), Some(0));
    assert_eq!(
        time_of_name("a_20280229-120000.grib2.gz"),
        Some(1_835_438_400)
    );
    assert_eq!(time_of_name("latest.grib2.gz"), None);
    assert_eq!(time_of_name("a_2026122x-235842.grib2.gz"), None);
}

// REQ: OA-WX-021
#[test]
fn the_watch_takes_the_newest_due_file_by_the_time_in_its_name_once() {
    // Derivation: two files due at the cutoff, the older one's name after the newer's in name
    // order, and one from the future. The newer due one is taken, the older passed over, neither
    // again; the third once the cutoff reaches it. A name that is not the product's is not read.
    // Break: pick by name order, or forget what was taken.
    let dir = temp("order");
    put(&dir, "z_20261220-235642.grib2.gz", SAMPLE);
    put(&dir, "a_20261220-235842.grib2.gz", SAMPLE);
    put(&dir, "m_20261221-001042.grib2.gz", b"later");
    put(&dir, "m_20261220-235942.grib2.gz.part", b"partial");
    let mut scanner = Scanner::new(dir.clone(), None);
    assert_eq!(
        files(&scanner.scan(at(0))),
        [(oa_sha256::sha256(SAMPLE), true)]
    );
    for s in 1..10 {
        assert!(scanner.scan(at(s)).is_empty(), "{s}");
    }
    put(&dir, "a_20261220-235942.grib2.gz", SAMPLE);
    assert_eq!(files(&scanner.scan(at(61))).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn a_directory_of_many_names_still_gives_the_newest() {
    // Derivation: 20,000 names that are not the product's and 100 older files of the product,
    // then the newest: it is the one taken, and no more than the kept names are held at a look.
    // Break: stop listing at a number of entries, or keep every name.
    let dir = temp("many");
    for n in 0..20_000 {
        put(&dir, &format!("note-{n}"), b"");
    }
    for n in 0..100 {
        put(
            &dir,
            &format!("m_20261220-{:06}.grib2.gz", 220_000 + n),
            b"old",
        );
    }
    put(&dir, NAME, SAMPLE);
    let mut scanner = Scanner::new(dir.clone(), None);
    assert_eq!(
        files(&scanner.scan(at(0))),
        [(oa_sha256::sha256(SAMPLE), true)]
    );
    assert_eq!(scanner.newest(VALID_S).unwrap().len(), MAX_NAMES);
    assert!(scanner.seen.len() <= MAX_NAMES);
    assert!(scanner.scan(at(1)).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn a_file_still_being_written_is_looked_at_until_it_is_whole_or_has_settled() {
    // Derivation: the sample grown by a tenth at each of nine looks: nothing for it while it grows,
    // however often, and it is taken when it is whole. A half file is refused at the second look at
    // which it is as it was, once; when the rest of it comes after that it is taken.
    // Break: refuse at the third change, or at the first look that finds no change.
    let dir = temp("partial");
    let mut scanner = Scanner::new(dir.clone(), None);
    for tenth in 1..10 {
        put(&dir, NAME, &SAMPLE[..SAMPLE.len() / 10 * tenth]);
        assert!(scanner.scan(at(tenth as i64)).is_empty(), "{tenth}");
    }
    put(&dir, NAME, SAMPLE);
    let whole = [(oa_sha256::sha256(SAMPLE), true)];
    assert_eq!(files(&scanner.scan(at(10))), whole);

    let left = "m_20261220-235942.grib2.gz";
    let half = &SAMPLE[..SAMPLE.len() / 2];
    put(&dir, left, half);
    assert!(scanner.scan(at(20)).is_empty());
    assert!(scanner.scan(at(21)).is_empty());
    let refused = [(oa_sha256::sha256(half), false)];
    assert_eq!(files(&scanner.scan(at(22))), refused);
    assert!(scanner.scan(at(23)).is_empty());
    put(&dir, left, SAMPLE);
    assert_eq!(files(&scanner.scan(at(24))), whole);
    assert!(scanner.scan(at(25)).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn a_fixed_name_is_read_again_when_it_changes_and_an_older_time_is_not() {
    // Derivation: `latest` alone is taken; written again with the same bytes it gives nothing, and
    // with those of a file valid 2 minutes later it is taken again, though a file whose name states a
    // time came between. The file of an older time that the newer one replaced gives nothing when it
    // changes.
    // Break: take a name once, or give the same bytes twice.
    let dir = temp("latest");
    let fixed = "latest.grib2.gz";
    let other = small((2026, 12, 21, 0, 0, 42));
    let later = |name: &str, body: &[u8], after_s: u64| {
        put(&dir, name, body);
        // seal-allow: sets the time of a file the test wrote in its temp dir
        let file = std::fs::File::options()
            .write(true)
            .open(dir.join(name))
            .unwrap();
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(after_s);
        file.set_modified(time).unwrap();
    };
    let mut scanner = Scanner::new(dir.clone(), None);
    later(fixed, SAMPLE, 1);
    assert_eq!(files(&scanner.scan(at(0))).len(), 1);
    later(fixed, SAMPLE, 2);
    assert!(scanner.scan(at(1)).is_empty());
    let older = "m_20261220-235642.grib2.gz";
    later(older, SAMPLE, 3);
    later(NAME, SAMPLE, 3);
    assert_eq!(files(&scanner.scan(at(2))).len(), 1);
    assert!(scanner.scan(at(3)).is_empty());
    later(older, &other, 4);
    assert!(scanner.scan(at(4)).is_empty());
    later(fixed, &other, 5);
    assert_eq!(
        files(&scanner.scan(at(5))),
        [(oa_sha256::sha256(&other), true)]
    );
    assert!(scanner.scan(at(6)).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file of 8 by 8 points valid at `time`.
fn small(time: (u16, u8, u8, u8, u8, u8)) -> Vec<u8> {
    let mut spec = oa_wx::testenc::Spec::small(8, 8);
    spec.time = time;
    oa_wx::testenc::gzip(&oa_wx::testenc::message(&spec, &|_, _| Some(300)))
}

// REQ: OA-WX-021
#[test]
fn a_file_older_than_the_newest_taken_is_not_given_when_it_comes_late() {
    // Derivation: the sample is taken; a file stamped two minutes before it comes after it, and then
    // a fixed name with data of that time. The engine would pass each over, and a replay without the
    // sample would show it, so neither is given, nor put in the store; a file stamped a minute after
    // the sample is.
    // Break: read any name that was not there before.
    let dir = temp("late");
    let store = dir.join("s");
    let mut scanner = Scanner::new(dir.clone(), Some(store.clone()));
    put(&dir, NAME, SAMPLE);
    assert_eq!(files(&scanner.scan(at(0))).len(), 1);
    let old = small((2026, 12, 20, 23, 56, 42));
    put(&dir, "z_20261220-235642.grib2.gz", &old);
    assert!(scanner.scan(at(1)).is_empty());
    put(&dir, "latest.grib2.gz", &old);
    assert!(scanner.scan(at(2)).is_empty());
    assert_eq!(names(&store).len(), 1);
    let new = small((2026, 12, 20, 23, 59, 42));
    put(&dir, "a_20261220-235942.grib2.gz", &new);
    let given = [(oa_sha256::sha256(&new), true)];
    assert_eq!(files(&scanner.scan(at(3))), given);
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn a_file_over_the_bound_does_not_cost_the_good_one_before_it() {
    // Derivation: a file a byte over the bound stamped a minute after the sample, both there at the
    // first look: the long one is named, and the sample is given at the next look.
    // Break: take a file that is too long for one that replaces the ones before it.
    let dir = temp("over");
    put(&dir, NAME, SAMPLE);
    let long = std::fs::File::create(dir.join("m_20261220-235942.grib2.gz")).unwrap();
    long.set_len(MAX_FILE_BYTES as u64 + 1).unwrap();
    let mut scanner = Scanner::new(dir.clone(), None);
    assert_eq!(files(&scanner.scan(at(60))), [([0; 32], false)]);
    let sample = [(oa_sha256::sha256(SAMPLE), true)];
    assert_eq!(files(&scanner.scan(at(61))), sample);
    assert!(scanner.scan(at(62)).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn a_fixed_name_beside_a_good_file_is_read_and_not_taken_for_read() {
    // Derivation: the sample and a fixed name with data a minute newer, both there at the first look:
    // the sample is given, as its name states a time, and the other at the next look.
    // Break: mark the fixed name as given without reading it.
    let dir = temp("beside");
    let new = small((2026, 12, 20, 23, 59, 42));
    put(&dir, NAME, SAMPLE);
    put(&dir, "latest.grib2.gz", &new);
    let mut scanner = Scanner::new(dir.clone(), None);
    let sample = [(oa_sha256::sha256(SAMPLE), true)];
    assert_eq!(files(&scanner.scan(at(0))), sample);
    let newer = [(oa_sha256::sha256(&new), true)];
    assert_eq!(files(&scanner.scan(at(1))), newer);
    assert!(scanner.scan(at(2)).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn a_directory_or_a_file_that_cannot_be_read_is_stated_at_once_and_once() {
    // Derivation: no directory: the trouble at the first cutoff, not again at the second, and its
    // end when the directory is there. A name that is a directory cannot be read as a file.
    // Break: give nothing and let the layer age.
    let dir = temp("unread");
    let watched = dir.join("w");
    let mut scanner = Scanner::new(watched.clone(), None);
    assert_eq!(troubles(&scanner.scan(at(0))), [(Trouble::Directory, true)]);
    assert!(scanner.scan(at(1)).is_empty());
    std::fs::create_dir_all(watched.join(NAME)).unwrap();
    assert_eq!(
        troubles(&scanner.scan(at(2))),
        [(Trouble::Directory, false), (Trouble::File, true)]
    );
    std::fs::remove_dir(watched.join(NAME)).unwrap();
    put(&watched, NAME, SAMPLE);
    let events = scanner.scan(at(3));
    assert_eq!(troubles(&events), [(Trouble::File, false)]);
    assert_eq!(files(&events).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn a_file_longer_than_the_bound_is_named_by_its_length_alone() {
    let dir = temp("long");
    let file = std::fs::File::create(dir.join(NAME)).unwrap();
    file.set_len(MAX_FILE_BYTES as u64 + 1).unwrap();
    let events = Scanner::new(dir.clone(), None).scan(at(0));
    let [WeatherEvent::File(file, None)] = events.as_slice() else {
        panic!("{events:?}");
    };
    assert_eq!(file.size, MAX_FILE_BYTES as u64 + 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn the_store_holds_each_file_once_by_digest_checks_it_and_is_bounded() {
    // Derivation: a store with room for 10 bytes: 8 bytes go in, once however often; 11 do not and
    // nothing is written. The file is read back under its digest only while its bytes have it.
    // Break: leave out the bound, or the check of the digest.
    let dir = temp("store").join("s");
    let mut store = WeatherStore::new(dir.clone(), 10);
    let (one, two) = (b"12345678", b"abcdefghijk");
    let (a, b) = (oa_sha256::sha256(one), oa_sha256::sha256(two));
    assert!(store.put(&a, one, 0));
    assert!(store.put(&a, one, 0));
    assert_eq!(store.held, 8);
    assert!(!store.put(&b, two, 0));
    // seal-allow: counts the files of the store the test wrote in its temp dir
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(fetch(&dir, &a), Ok(one.to_vec()));
    assert_eq!(fetch(&dir, &b), Err("is not in the store"));
    assert_eq!(WeatherStore::new(dir.clone(), 10).held, 8);
    put(&dir, &oa_sha256::to_hex(&a), two);
    assert_eq!(fetch(&dir, &a), Err("does not have its SHA-256"));
    let replay = WeatherReplay::new(dir.clone());
    assert!(replay.decoded(&a).is_none());
    assert!(replay.missing_lines()[0].contains("does not have its SHA-256"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The names in the store at `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    // seal-allow: lists the files of the store the test wrote in its temp dir
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

// REQ: OA-WX-021
#[test]
fn the_store_keeps_every_file_until_its_room_is_needed_and_then_drops_its_oldest() {
    // Derivation: room for 24 bytes and files of 8 given at 0, 10 and 20 s: all stay, and still do a
    // day later. The fourth takes the place of the oldest, which is the second when the first was
    // given again. A file too large for the room takes nothing out. A later store finds three files
    // it did not write: it has room for none and removes none. One whose bytes were changed since is
    // not removed either.
    // Break: remove what is an hour old, or the newest first, or a file the store did not write.
    let dir = temp("room").join("s");
    std::fs::create_dir(&dir).unwrap();
    let sha = |body: &[u8]| oa_sha256::sha256(body);
    let name = |body: &[u8]| oa_sha256::to_hex(&sha(body));
    let sorted = |bodies: &[&[u8]]| {
        let mut all: Vec<String> = bodies.iter().map(|b| name(b)).collect();
        all.sort();
        all
    };
    let (a, b, c, d) = (b"aaaaaaaa", b"bbbbbbbb", b"cccccccc", b"dddddddd");
    let mut store = WeatherStore::new(dir.clone(), 24);
    assert!(store.put(&sha(a), a, 0));
    assert!(store.put(&sha(b), b, 10));
    assert!(store.put(&sha(c), c, 20));
    assert!(store.put(&sha(a), a, 86_400));
    assert_eq!(names(&dir), sorted(&[a, b, c]));
    let large = [7_u8; 25];
    assert!(!store.put(&sha(&large), &large, 86_401));
    assert_eq!(names(&dir), sorted(&[a, b, c]));
    assert!(store.put(&sha(d), d, 86_402));
    assert_eq!(names(&dir), sorted(&[a, c, d]));
    assert_eq!(store.held, 24);

    let mut later = WeatherStore::new(dir.clone(), 24);
    assert!(later.put(&sha(a), a, 0));
    assert!(!later.put(&sha(b), b, 1));
    assert_eq!(names(&dir), sorted(&[a, c, d]));
    let mut later = WeatherStore::new(dir.clone(), 40);
    let e = b"eeeeeeee";
    assert!(later.put(&sha(b), b, 0));
    assert!(later.put(&sha(e), e, 1));
    put(&dir, &name(b), b"changed!");
    let last = b"lastlast";
    assert!(later.put(&sha(last), last, 2));
    assert_eq!(names(&dir), sorted(&[a, b, c, d, last]));
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// REQ: OA-WX-021
#[test]
fn a_store_file_that_cannot_be_removed_is_tried_again() {
    // Derivation: room for 16 bytes and two files of 8. While the directory may not be written the
    // third is not stored and none is gone. When it may be again, the oldest makes room for it: the
    // failed removal has not taken it off the list.
    // Break: take a file off the list before it is removed.
    use std::os::unix::fs::PermissionsExt;
    let dir = temp("stuck").join("s");
    std::fs::create_dir(&dir).unwrap();
    let sha = |body: &[u8]| oa_sha256::sha256(body);
    let (a, b, c) = (b"aaaaaaaa", b"bbbbbbbb", b"cccccccc");
    let mut store = WeatherStore::new(dir.clone(), 16);
    assert!(store.put(&sha(a), a, 0) && store.put(&sha(b), b, 10));
    let mode = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode));
    mode(0o555).unwrap();
    let stored = store.put(&sha(c), c, 20);
    mode(0o755).unwrap();
    assert!(!stored);
    assert_eq!((names(&dir).len(), store.held), (2, 16));
    assert!(store.put(&sha(c), c, 21));
    let mut want = [b, c].map(|body| oa_sha256::to_hex(&sha(body)));
    want.sort();
    assert_eq!((names(&dir), store.held), (want.to_vec(), 16));
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// REQ: OA-WX-021
#[test]
fn a_part_file_the_store_did_not_write_stays_as_it_was() {
    // Derivation: files of the names the store writes under, there before it: the file is stored
    // under its digest, theirs keep their bytes and no other name is left. With every such name
    // taken the file is not stored, and nothing of theirs is touched.
    // Break: remove the name before it is written.
    let dir = temp("part").join("s");
    std::fs::create_dir(&dir).unwrap();
    let body = b"12345678";
    let sha = oa_sha256::sha256(body);
    let hex = oa_sha256::to_hex(&sha);
    let parts = |n: usize| format!("{hex}.{n}.part");
    put(&dir, &parts(0), b"theirs");
    let mut store = WeatherStore::new(dir.clone(), 1_000);
    assert!(store.put(&sha, body, 0));
    let mut want = vec![hex.clone(), parts(0)];
    want.sort();
    assert_eq!(names(&dir), want);
    std::fs::remove_file(dir.join(&hex)).unwrap();
    for n in 1..PART_NAMES {
        put(&dir, &parts(n), b"theirs");
    }
    assert!(!store.put(&sha, body, 1));
    assert_eq!(names(&dir).len(), PART_NAMES);
    for n in 0..PART_NAMES {
        let (mut file, _) = oa_sealed::open_regular(&dir.join(parts(n))).unwrap();
        let mut held = Vec::new();
        file.read_to_end(&mut held).unwrap();
        assert_eq!(held, b"theirs");
    }
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

// REQ: OA-WX-021
#[test]
fn a_file_the_store_cannot_take_is_shown_and_marked_not_stored() {
    // Derivation: the store's path is a file, so nothing can be written under it.
    // Break: give up on the file.
    let dir = temp("unstored");
    let watched = dir.join("w");
    std::fs::create_dir(&watched).unwrap();
    put(&watched, NAME, SAMPLE);
    put(&dir, "store", b"in the way");
    let events = Scanner::new(watched, Some(dir.join("store"))).scan(at(0));
    let [WeatherEvent::File(file, Some(Ok(_)))] = events.as_slice() else {
        panic!("{events:?}");
    };
    assert!(!file.stored);
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-WX-021
#[test]
fn a_live_watch_never_waits_and_says_when_its_thread_has_ended() {
    // Derivation: the first cutoff of a live watch only asks; a later one takes the answer. The
    // thread ended, one cutoff says so and the later ones say nothing.
    // Break: wait for the answer at the cutoff that asks, or say nothing of the end.
    let dir = temp("live");
    put(&dir, NAME, SAMPLE);
    let mut watch = WeatherWatch::new(dir.clone(), None, false);
    assert!(watch.before_cutoff(at(0)).is_empty());
    let mut events = Vec::new();
    for _ in 0..2000 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        events = watch.before_cutoff(at(1));
        if !events.is_empty() {
            break;
        }
    }
    assert_eq!(files(&events), [(oa_sha256::sha256(SAMPLE), true)]);
    watch.end_thread();
    let mut ended = Vec::new();
    for _ in 0..2000 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        ended.extend(watch.before_cutoff(at(2)));
        if !ended.is_empty() {
            break;
        }
    }
    assert_eq!(troubles(&ended), [(Trouble::Stopped, true)]);
    assert!(watch.before_cutoff(at(3)).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

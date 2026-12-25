//! A restart whose entry chain the crash left cut short in its last record (OA-AUDIT-004,
//! OA-REG-078, OA-REG-116).

use super::*;

/// What the restarted session came to.
struct Restarted {
    /// Records the restart found of those behind the log.
    count: u64,
    pointouts: usize,
    listed: usize,
    texts: Vec<String>,
    chain: Vec<u8>,
    /// The bytes the crash left behind the first record, and those kept beside the chain.
    behind: Vec<u8>,
    kept: Option<Vec<u8>>,
}

/// What a session with one record on its chain left when it was killed with an entry waiting.
struct Killed {
    /// Its log to the entry, with no flush of its record, and to the cutoff before the entry.
    log: Vec<u8>,
    log_before: Vec<u8>,
    /// The chain with the entry's record on it, and where that begins.
    chain: Vec<u8>,
    first: usize,
    /// The second after the last it stepped.
    next: i64,
}

fn killed(name: &str) -> Killed {
    let mut live = Live::start(&format!("torn-{name}"), None, None, &[]);
    live.refused_commands(1);
    live.settle(Duration::from_secs(5));
    until_flushed(&mut live);
    let chain = live.dir.join("entry-audit.log");
    let first = bytes_of(&chain).len();
    let before = live.log.session.log().records();
    live.enter(SECOND);
    let entered = live.log.session.log().records();
    until_flushed(&mut live);
    let chain = bytes_of(&chain);
    let next = live.now_ns + SECOND;
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let log = bytes_of(&log_path);
    let _ = std::fs::remove_dir_all(dir);
    Killed {
        log: prefix(&log, entered),
        log_before: prefix(&log, before),
        chain,
        first,
        next,
    }
}

/// The session of [`killed`] goes on from its log. `left` makes the chain the crash leaves of the
/// whole one, given where the last record begins. The restart takes two more commands.
fn restarted(name: &str, left: impl Fn(&[u8], usize) -> Vec<u8>) -> Restarted {
    let Killed {
        log: kept,
        chain: whole,
        first,
        next,
        ..
    } = killed(name);
    let dir = scratch(&format!("torn-{name}-again"));
    let chain = dir.join("entry-audit.log");
    let mut side = InputSide::in_dir(&dir);
    side.entry_audit_path = Some(chain.clone());
    let mut rt = runtime();
    replay_log_with(&mut rt, &mut side, &kept).expect("replay of the prefix");
    assert_eq!(regional_pending_entries(&rt).unwrap().len(), 1, "{name}");
    let given = left(&whole, first);
    std::fs::write(&chain, &given).unwrap();
    let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
    let mut restart = FileLog::create(&dir.join("again.log"), adaptation).unwrap();
    restart.side_mut().entry_audit_path = Some(chain.clone());
    let applied = restart.apply(&mut rt, &batch(next, vec![position(next, 900)]));
    let count = crate::runtime::regional_entry_checkpoint(&rt)
        .unwrap()
        .count;
    assert!(regional_pending_entries(&rt).unwrap().is_empty(), "{name}");
    let listed = crate::runtime::regional_unapplied(&rt).0.len();
    let mut live = Live {
        log: restart,
        rt,
        dir: dir.clone(),
        now_ns: next,
        sequence: 900,
        frame: applied.frame.unwrap(),
        _alone: ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    };
    live.refused_commands(2);
    until_flushed(&mut live);
    live.step(SECOND, Vec::new());
    let kept = dir.join("entry-audit.log.torn");
    let out = Restarted {
        count,
        pointouts: live.open_pointouts(),
        listed,
        texts: live.chain_texts(),
        chain: bytes_of(&chain),
        behind: given.get(first..).unwrap_or_default().to_vec(),
        kept: kept.exists().then(|| bytes_of(&kept)),
    };
    let _ = live.finish();
    let _ = std::fs::remove_dir_all(dir);
    out
}

/// A chain of two records by another session, the second cut short.
fn another_sessions() -> Vec<u8> {
    let dir = scratch("torn-another");
    let path = dir.join("entry-audit.log");
    let (target, target_len) = oa_audit_core::target(b"ENTRY other").unwrap();
    let (details, details_len) = oa_audit_core::details(b"other").unwrap();
    let event = oa_audit_core::Event {
        principal: 1,
        role: oa_audit_core::Role::Operate,
        action: oa_audit_core::Action::ControllerEntry,
        target,
        target_len,
        time_ns: 1,
        details,
        details_len,
    };
    let at = oa_audit_log::shell::append(&path, oa_audit_core::genesis(), event).unwrap();
    oa_audit_log::shell::append(&path, at, event).unwrap();
    let mut bytes = bytes_of(&path);
    bytes.truncate(bytes.len() - 9);
    let _ = std::fs::remove_dir_all(dir);
    bytes
}

// Derivation: the record of the entry that waits is on the chain whole, not at all, or cut short in
// each of its parts. Cut short it was never recorded: the restart refuses the entry as not recorded,
// changes nothing, and leaves the chain it leaves when no byte of the record is there, byte for
// byte: one record lost, said by the marker ahead of the next. The bytes cut off are kept.
// REQ: OA-AUDIT-004, OA-REG-078, OA-REG-116
#[test]
fn an_entry_whose_record_the_crash_cut_short_is_refused_as_one_that_was_never_recorded() {
    let whole = restarted("whole", |whole, _| whole.to_vec());
    assert_eq!((whole.count, whole.listed, whole.texts.len()), (2, 1, 5));
    let absent = restarted("absent", |whole, first| whole[..first].to_vec());
    assert_eq!((absent.count, absent.listed, absent.texts.len()), (1, 0, 5));
    assert!(absent.texts[1].starts_with("CHAIN-GAP-V1\nlost\t1\n"));
    assert_eq!((whole.kept, absent.kept), (None, None));
    for (part, cut) in [
        ("domain", 9),
        ("head", 30),
        ("details", 300),
        ("digest", 390),
        ("closing", usize::MAX),
    ] {
        let torn = restarted(part, |whole, first| {
            whole[..first + cut.min(whole.len() - first - 1)].to_vec()
        });
        assert_eq!(
            (torn.count, torn.pointouts, torn.listed),
            (1, 0, 0),
            "{part}"
        );
        assert!(torn.kept == Some(torn.behind), "{part}: the bytes");
        assert_eq!(torn.texts, absent.texts, "{part}");
        assert!(torn.chain == absent.chain, "{part}");
    }
}

// Derivation: an engine is killed with an entry waiting, and another takes over on a chain file of its
// own. The entry's record is on the old chain whole, not at all, or cut short; or the old chain is
// another session's, or not given; or it holds a record its log knows nothing of. A record that is
// there is on the new chain too, whose start is then the old chain; one that is not is lost on both.
// The entry is refused once in each case and changes nothing, what could not be carried is said, and
// the old file is as it was.
// REQ: OA-REG-109, OA-REG-116
#[test]
fn the_record_of_a_waiting_entry_is_on_the_chains_of_both_engines_or_on_neither() {
    let old = killed("carry");
    let whole = old.chain.len();
    let another = another_sessions();
    // The log and the chain left, the length of the old chain that the new one has, and the records on
    // the old chain that the log does not know.
    type Case<'a> = (&'a str, &'a [u8], Option<&'a [u8]>, usize, u64);
    let cases: [Case<'_>; 6] = [
        ("whole", &old.log, Some(&old.chain), whole, 0),
        (
            "absent",
            &old.log,
            Some(&old.chain[..old.first]),
            old.first,
            0,
        ),
        (
            "torn",
            &old.log,
            Some(&old.chain[..whole - 9]),
            old.first,
            0,
        ),
        ("another", &old.log, Some(&another), old.first, 0),
        ("not-given", &old.log, None, old.first, 0),
        (
            "not-logged",
            &old.log_before,
            Some(&old.chain),
            old.first,
            1,
        ),
    ];
    let _alone = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (name, log, chain, same, unknown) in cases {
        let dir = scratch(&format!("carry-{name}"));
        let (log_path, old_chain) = (dir.join("run.log"), dir.join("old-audit.log"));
        std::fs::write(&log_path, log).unwrap();
        std::fs::write(crate::log_lock::lock_path(&log_path), "").unwrap();
        if let Some(chain) = chain {
            std::fs::write(&old_chain, chain).unwrap();
        }
        let new_chain = dir.join("entry-audit.log");
        let mut rt = runtime();
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let mut fresh = FileLog::create(&dir.join("new.log"), adaptation).unwrap();
        fresh.side_mut().entry_audit_path = Some(new_chain.clone());
        let given = chain.map(|_| old_chain.as_path());
        let (mut session, resumed) =
            crate::input_log_recover::resume(&log_path, given, fresh, &mut rt).unwrap();
        let carried = &resumed.chain;
        let landed = u64::from(same == whole);
        assert_eq!(
            (carried.records, carried.unknown),
            (landed, unknown),
            "{name}"
        );
        let faulted = matches!(name, "another" | "not-given");
        assert_eq!(carried.fault.is_some(), faulted, "{name}: {carried:?}");
        assert!(
            bytes_of(&new_chain) == old.chain[..same],
            "{name}: the new chain"
        );

        session.apply(&mut rt, &batch(old.next, vec![position(old.next, 900)]));
        let began = Instant::now();
        while regional_pending_entries(&rt).unwrap().outbox_len() > 0 {
            assert!(
                began.elapsed() < GATE_WAIT,
                "{name}: the rows were not flushed"
            );
            session.wait_for_entries(&mut rt, GATE_WAIT);
            session.settle_due(&mut rt);
        }
        assert!(regional_pending_entries(&rt).unwrap().is_empty(), "{name}");
        assert_eq!(
            oa_flight::po_open(regional_pointouts(&rt)).count(),
            0,
            "{name}"
        );
        let (listed, _) = crate::runtime::regional_unapplied(&rt);
        assert_eq!(listed.len() as u64, landed, "{name}: recorded, not applied");
        let at = crate::runtime::regional_entry_checkpoint(&rt).unwrap();
        // The first record, the entry's own or the marker of its loss, and the refusal.
        assert_eq!(at.count, if unknown > 0 { 1 } else { 3 }, "{name}");
        oa_audit_log::shell::verify(&new_chain, at).unwrap();
        assert_eq!(session.finish().stop, None, "{name}");
        if let Some(chain) = chain {
            assert!(bytes_of(&old_chain) == chain, "{name}: the old chain");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

// Derivation: a last record that is whole and wrong, damage ahead of it, and the torn chain of
// another session, which does not hold the position the log ends at. None is what a crash leaves:
// not a byte of the file changes, the entry is refused, and nothing is recorded behind it.
// REQ: OA-AUDIT-004, OA-REG-078, OA-REG-116
#[test]
fn a_restart_changes_nothing_of_a_chain_that_is_wrong_or_is_not_its_own() {
    type Left = fn(&[u8], usize) -> Vec<u8>;
    let cases: [(&str, Left); 3] = [
        ("digest", |whole, _| {
            [
                &whole[..whole.len() - 20],
                &[0; 16],
                &whole[whole.len() - 4..],
            ]
            .concat()
        }),
        ("before", |whole, first| {
            [
                &whole[..first / 2],
                &[0; 1],
                &whole[first / 2 + 1..whole.len() - 9],
            ]
            .concat()
        }),
        ("another", |_, _| another_sessions()),
    ];
    for (name, left) in cases {
        let given = std::cell::RefCell::new(Vec::new());
        let after = restarted(name, |whole, first| {
            *given.borrow_mut() = left(whole, first);
            given.borrow().clone()
        });
        assert_eq!((after.count, after.pointouts), (1, 0), "{name}");
        assert!(after.chain == *given.borrow(), "{name}: the file");
        assert_eq!(after.kept, None, "{name}");
    }
}

// Derivation: a restart writes its chain again from the log, on a new file. On the old session's
// own chain, whole or cut short, it does not go on, or it would go on with no chain; the file is as
// it was. On a file that an earlier restart left with a first record cut short it starts, and
// its chain is the old one.
// REQ: OA-AUDIT-017, OA-REG-109
#[test]
fn a_restart_given_a_chain_that_holds_records_is_refused_and_one_torn_in_its_first_is_not() {
    let mut live = Live::start("resume-used", None, None, &[]);
    live.enter(SECOND);
    live.settle(Duration::from_secs(5));
    live.refused_commands(1);
    until_flushed(&mut live);
    let (_, dir) = live.finish();
    let whole = bytes_of(&dir.join("entry-audit.log"));
    for (name, length, says) in [
        ("whole", whole.len(), Some("already holds records")),
        ("torn", whole.len() - 20, Some("of record 2 cut short")),
        ("first", 300, None),
    ] {
        // Each on a copy of the log: the restart writes beside it.
        let again = scratch(&format!("resume-used-{name}"));
        let old = again.join("run.log");
        std::fs::write(&old, bytes_of(&dir.join("run.log"))).unwrap();
        std::fs::write(crate::log_lock::lock_path(&old), "").unwrap();
        let chain = again.join("entry-audit.log");
        std::fs::write(&chain, &whole[..length]).unwrap();
        let mut rt = runtime();
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let mut fresh = FileLog::create(&again.join("new.log"), adaptation).unwrap();
        fresh.side_mut().entry_audit_path = Some(chain.clone());
        let resumed = crate::input_log_recover::resume(&old, None, fresh, &mut rt);
        let after = bytes_of(&chain);
        match (says, resumed) {
            (Some(says), Err(why)) => {
                assert!(why.contains(says), "{name}: {why}");
                assert!(after == whole[..length], "{name}: the file");
            }
            (None, Ok((log, _))) => {
                let _ = log.finish();
                assert!(after == whole, "{name}: the chain");
                let kept = bytes_of(&again.join("entry-audit.log.torn"));
                assert!(kept == whole[..length], "{name}: what was cut");
            }
            (_, other) => panic!("{name}: {:?}", other.map(|(_, resumed)| resumed)),
        }
        let _ = std::fs::remove_dir_all(again);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Copies the files of the log and its chain in `from` to the new folder `to`, as a killed engine
/// leaves them.
fn left_in(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir(to).unwrap();
    // seal-allow: lists the test's own temp folder
    for entry in std::fs::read_dir(from).unwrap() {
        let name = entry.unwrap().file_name();
        // seal-allow: test copies a file it wrote in its temp dir
        std::fs::copy(from.join(&name), to.join(&name)).unwrap();
    }
}

// Derivation: an entry's row waits for its chain record when the state is taken: the file that begins
// there is made, and the state written, only when the record is. The engine dies 25 s of cutoffs later,
// with the chain whole or its last record cut short. A restart from that state settles the row as one
// from the first record does: the same records carried or lost, the same chain byte for byte.
// REQ: OA-REG-156, OA-REG-109, OA-REG-116
#[test]
fn a_row_that_waits_when_the_state_is_taken_is_settled_as_from_the_first_record() {
    let mut live = Live::start("state-waits", None, None, &[]);
    live.refused_commands(1);
    live.settle(Duration::from_secs(5));
    until_flushed(&mut live);
    let held = crate::step_io::arm_held_after(&live.dir, "audit-write", 0);
    live.enter(SECOND);
    live.log.go_on_at_frame_out();
    live.log.apply(&mut live.rt, &LogInput::GoesOn);
    assert!(!regional_pending_entries(&live.rt).unwrap().is_empty());
    held.release();
    until_flushed(&mut live);
    let state = crate::input_log_file::state_path(&live.dir.join("run.log"), 1);
    // The state is handed over at a frame's end behind the file's making. The disk is waited for, as
    // these seconds pass faster than a slow one syncs, and ten waiting stop the log.
    for _ in 0..25 {
        live.step(SECOND, Vec::new());
        live.log.frame_out(&mut live.rt);
        live.wait_until_durable();
    }
    let until = Instant::now() + GATE_WAIT;
    while !state.exists() {
        live.log.frame_out(&mut live.rt);
        assert!(
            Instant::now() < until,
            "the state: {:?}, stop {:?}",
            live.log.states_for_test(),
            live.log.session.stop()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    live.wait_until_durable();
    let whole = scratch("state-waits-whole").join("old");
    left_in(&live.dir, &whole);
    let cut = scratch("state-waits-cut").join("old");
    left_in(&whole, &cut);
    let mut chain = bytes_of(&cut.join("entry-audit.log"));
    chain.truncate(chain.len() - 9);
    std::fs::write(cut.join("entry-audit.log"), chain).unwrap();
    let (_, dir) = live.finish();
    for old in [whole, cut] {
        let came = [true, false].map(|from_state| {
            let own = scratch(&format!("state-waits-{from_state}"));
            let mut side = InputSide::in_dir(&own);
            side.entry_audit_path = Some(own.join("entry-audit.log"));
            let side = move || InputSide {
                entry_audit_path: side.entry_audit_path.clone(),
                quarantine_audit_path: side.quarantine_audit_path.clone(),
                ..InputSide::none()
            };
            let mut rt = runtime();
            let path = own.join("run.log");
            let (old_log, old_chain) = (old.join("run.log"), old.join("entry-audit.log"));
            let fresh = || Ok(runtime());
            let (log, resumed) = if from_state {
                let new = crate::input_log_recover::NewLog {
                    path: &path,
                    side: &side,
                    fresh: &fresh,
                };
                crate::input_log_recover::resume_from_state(
                    &old_log,
                    Some(&old_chain),
                    &new,
                    &mut rt,
                )
                .unwrap()
            } else {
                let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
                let mut log = FileLog::create(&path, adaptation).unwrap();
                *log.side_mut() = side();
                crate::input_log_recover::resume(&old_log, Some(&old_chain), log, &mut rt).unwrap()
            };
            assert_eq!(resumed.from.map(|from| from.0), from_state.then_some(1));
            assert!(log.finish().stop.is_none());
            // Only so that the same log can be taken up a second time.
            std::fs::remove_file(crate::log_lock::successor_path(&old_log)).unwrap();
            let carried = (
                resumed.chain.records,
                resumed.chain.unknown,
                resumed.chain.fault,
            );
            let pending = regional_pending_entries(&rt).unwrap().len();
            let chain = bytes_of(&own.join("entry-audit.log"));
            (resumed.records, carried, pending, chain)
        });
        assert!(
            came[0] == came[1],
            "{:?}",
            (&came[0].1, &came[1].1, came[0].2, came[1].2)
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

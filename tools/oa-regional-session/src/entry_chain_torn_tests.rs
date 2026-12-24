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

/// A session with one record on its chain is killed with an entry waiting: the log holds the entry
/// and no flush of its record. `left` makes the chain the crash leaves of the whole one, given where
/// the last record begins. The restart takes two more commands.
fn restarted(name: &str, left: impl Fn(&[u8], usize) -> Vec<u8>) -> Restarted {
    let mut live = Live::start(&format!("torn-{name}"), None, None, &[]);
    live.refused_commands(1);
    live.settle(Duration::from_secs(5));
    until_flushed(&mut live);
    let chain = live.dir.join("entry-audit.log");
    let first = bytes_of(&chain).len();
    live.enter(SECOND);
    let kept_records = live.log.session.log().records();
    until_flushed(&mut live);
    let whole = bytes_of(&chain);
    let next = live.now_ns + SECOND;
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let kept = prefix(&bytes_of(&log_path), kept_records);
    let _ = std::fs::remove_dir_all(dir);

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
        let chain = again.join("entry-audit.log");
        std::fs::write(&chain, &whole[..length]).unwrap();
        let mut rt = runtime();
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let mut fresh = FileLog::create(&again.join("new.log"), adaptation).unwrap();
        fresh.side_mut().entry_audit_path = Some(chain.clone());
        let resumed = crate::input_log_recover::resume(&old, fresh, &mut rt);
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

//! The entries of a live session over a switch to its standby (OA-REG-139, OA-REG-116).

use super::*;
use crate::input_log_file::{open_evidence, open_log, replay_check};
use crate::standby::{follow, stand_by, Own, LOG_FILE};
use std::sync::atomic::AtomicBool;

/// The entries applied in the log at `path`, and the reasons of those refused.
fn outcomes(path: &std::path::Path) -> (usize, Vec<String>) {
    let bytes = bytes_of(path);
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime_with(true));
    let mut reader = crate::input_log::StreamReader::new(&bytes[..], &adaptation).unwrap();
    let (mut applied, mut refused) = (0, Vec::new());
    while let Some((_, input)) = reader.next_record().unwrap() {
        match input {
            LogInput::EntryApply { .. } => applied += 1,
            LogInput::EntryRefuse { reason, .. } => refused.push(reason),
            _ => {}
        }
    }
    (applied, refused)
}

/// The first `records` records of a log.
fn cut(bytes: &[u8], records: u64) -> &[u8] {
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime_with(true));
    let mut reader = crate::input_log::StreamReader::new(bytes, &adaptation).unwrap();
    for _ in 0..records {
        assert!(reader.next_record().unwrap().is_some());
    }
    &bytes[..usize::try_from(reader.consumed_bytes()).unwrap()]
}

/// What the disk has of an engine that died while a hold waited for its record, behind a point-out
/// that took effect: its log to the hold's admission, its chain with the record, and a free lock.
struct Died {
    /// The session's folder, and the dead engine's in it.
    dir: std::path::PathBuf,
    died: std::path::PathBuf,
    log: std::path::PathBuf,
    old_path: std::path::PathBuf,
    old_chain: Vec<u8>,
    now_ns: i64,
}

fn died_waiting(name: &str) -> Died {
    let mut live = Live::start_alerts(name, None, None, &[]);
    live.enter(SECOND);
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    until_flushed(&mut live);
    assert_eq!(live.open_pointouts(), 1);
    let recorded = bytes_of(&live.dir.join("entry-audit.log"));
    let held = live.hold_records();
    let hold = hold_enter(&live);
    let waiting = live.hold(hold);
    assert!(matches!(
        waiting.outcome,
        crate::input_log::Outcome::EntryWaiting(2)
    ));
    let died_after = live.log.session.log().records();
    held.release();
    until_flushed(&mut live);
    let old_chain = bytes_of(&live.dir.join("entry-audit.log"));
    assert!(old_chain.starts_with(&recorded) && old_chain.len() > recorded.len());
    let now_ns = live.now_ns;
    let (_, dir) = live.finish();

    // What the disk has of an engine that died there: its log to that record, and a free lock.
    let died = dir.join("died");
    std::fs::create_dir(&died).unwrap();
    let log = died.join("run.log");
    drop(crate::log_lock::hold(&log).unwrap());
    let whole = bytes_of(&dir.join("run.log"));
    std::fs::write(&log, cut(&whole, died_after)).unwrap();
    let old_path = died.join("entry-audit.log");
    std::fs::write(&old_path, &old_chain).unwrap();
    Died {
        dir,
        died,
        log,
        old_path,
        old_chain,
        now_ns,
    }
}

// Derivation: a point-out is recorded and takes effect. A hold is entered, and the engine dies while it
// waits for its record, which reaches the chain and not the log. Over the three cutoffs the standby makes,
// the point-out is open in each and the hold is in none: it is refused once, with the reason a restart
// gives. The standby's chain begins with the whole of the old one, the record of the hold included, and the
// log it left gives the whole of that chain again.
// REQ: OA-REG-139, OA-REG-116
#[test]
fn an_entry_that_took_effect_stands_over_a_switch_and_one_that_waited_is_refused_once() {
    let Died {
        dir,
        died,
        log,
        old_path,
        old_chain,
        now_ns,
    } = died_waiting("standby-entries");
    let (heard, feed) = std::sync::mpsc::channel();
    for sequence in 5_001..=5_003_u32 {
        let at = now_ns + i64::from(sequence - 5_000) * SECOND;
        let step = batch(at, vec![position(at, u64::from(sequence))]);
        if let LogInput::Step { batch, .. } = step {
            heard.send(batch).unwrap();
        }
    }
    drop(heard);
    // All three are held, and what each frame shows is read: as when a second has passed.
    crate::standby::test_clock::each_look_takes(Duration::from_secs(1));
    let mut seen = Vec::new();
    let own_dir = died.join("standby");
    // The disk does not take the refusal's record until the last cutoff has been stepped.
    let disk = std::cell::OnceCell::<crate::step_io::Release>::new();
    let own = Own {
        feed,
        at: &mut |_| {},
        ordered: &AtomicBool::new(false),
        closed: &AtomicBool::new(false),
        shown: &mut |rt, _| {
            let flight = oa_flight::key_gufi(FLIGHT);
            seen.push((
                oa_flight::po_open(regional_pointouts(rt)).count(),
                crate::runtime::regional_hold_version(rt, &flight),
            ));
            if let Some(disk) = disk.get().filter(|_| seen.len() == 3) {
                let began = Instant::now();
                while !disk.held() {
                    assert!(began.elapsed() < GATE_WAIT, "no record was written");
                    std::thread::sleep(Duration::from_millis(1));
                }
                disk.release();
            }
        },
        taken: &mut || {
            let _ = disk.set(crate::step_io::arm_held_after(&own_dir, "audit-write", 0));
        },
        old_chain: Some(&old_path),
        cover: &|| None,
        seat: None,
    };
    let ended = stand_by(runtime_with(true), &log, &own_dir, Some(own)).unwrap();
    assert_eq!(ended.took_over, Some(3), "{ended:?}");
    assert!(ended.in_step());
    assert_eq!((ended.chain.records, ended.chain.unknown), (1, 0));
    assert_eq!(seen, [(1, 0); 3]);
    let own_log = own_dir.join(LOG_FILE);
    let restarted = "the session restarted before the entry was recorded".to_owned();
    assert_eq!(outcomes(&own_log), (1, vec![restarted]));

    let chain = bytes_of(&own_dir.join("entry.audit"));
    assert!(chain.starts_with(&old_chain) && chain.len() > old_chain.len());
    let again = died.join("again");
    assert!(follow(runtime_with(true), &own_log, &again)
        .unwrap()
        .in_step());
    assert!(bytes_of(&again.join("entry.audit")) == chain);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the feed gives the standby no cutoff after it takes over. The hold that waited is still
// refused once, the refusal's record is on the chain behind the old one, and the log replays to its own
// evidence and to that chain.
// REQ: OA-REG-139, OA-REG-116
#[test]
fn a_waiting_entry_is_refused_when_no_cutoff_follows_the_take_over() {
    let Died {
        dir,
        died,
        log,
        old_path,
        old_chain,
        ..
    } = died_waiting("standby-entries-no-cutoff");
    let (heard, feed) = std::sync::mpsc::channel();
    drop(heard);
    let own = Own {
        feed,
        at: &mut |_| {},
        ordered: &AtomicBool::new(false),
        closed: &AtomicBool::new(false),
        shown: &mut |_, _| {},
        taken: &mut || (),
        old_chain: Some(&old_path),
        cover: &|| None,
        seat: None,
    };
    let own_dir = died.join("standby");
    let ended = stand_by(runtime_with(true), &log, &own_dir, Some(own)).unwrap();
    assert_eq!(ended.took_over, Some(0), "{ended:?}");
    let own_log = own_dir.join(LOG_FILE);
    let restarted = "the session restarted before the entry was recorded".to_owned();
    assert_eq!(outcomes(&own_log), (1, vec![restarted]));
    let chain = bytes_of(&own_dir.join("entry.audit"));
    assert!(chain.starts_with(&old_chain) && chain.len() > old_chain.len());

    let again = died.join("again");
    std::fs::create_dir(&again).unwrap();
    let mut side = InputSide::in_dir(&again);
    side.entry_audit_path = Some(again.join("entry.audit"));
    let evidence = open_evidence(&evidence_path(&own_log)).unwrap();
    let checked = replay_check(
        &mut runtime_with(true),
        &mut side,
        open_log(&own_log).unwrap(),
        evidence,
    );
    assert_eq!(checked, Ok(usize::try_from(ended.own.records).unwrap()));
    assert!(bytes_of(&again.join("entry.audit")) == chain);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the disk takes no record of the chain, and the session ends with a hold waiting for its
// own. The end waits its 2 s for it and no more: less than the 5 s after which the hold would be
// refused, and far less than the drain's own 30 s.
// REQ: OA-REG-139, OA-REG-116
#[test]
fn the_end_of_a_served_session_waits_for_the_chain_no_longer_than_its_bound() {
    let mut live = Live::start_alerts("standby-entries-end", None, None, &[]);
    let held = live.hold_records();
    let hold = hold_enter(&live);
    live.hold(hold);
    let began = Instant::now();
    crate::standby::serve(
        &mut live.rt,
        &mut live.log,
        crate::host_faults::HostWatch::new(),
        || None,
        &mut |_, _| {},
        &|| None,
    );
    let took = began.elapsed();
    assert!((2..5).contains(&took.as_secs()), "{took:?}");
    assert!(live.log.entries_waiting(&live.rt));
    held.release();
    until_flushed(&mut live);
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

#[path = "entry_wait_tests.rs"]
mod wait_tests;

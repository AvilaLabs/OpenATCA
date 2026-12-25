//! The entries of a live session over a switch to its standby (OA-REG-139, OA-REG-116).

use super::*;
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

// Derivation: a point-out is recorded and takes effect. A hold is entered, and the engine dies while it
// waits for its record, which reaches the chain and not the log. Over the three cutoffs the standby makes,
// the point-out is open in each and the hold is in none: it is refused once, with the reason a restart
// gives. The standby's chain begins with the whole of the old one, the record of the hold included, and the
// log it left gives the whole of that chain again.
// REQ: OA-REG-139, OA-REG-116
#[test]
fn an_entry_that_took_effect_stands_over_a_switch_and_one_that_waited_is_refused_once() {
    let mut live = Live::start_alerts("standby-entries", None, None, &[]);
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
            // The log takes a record at the first cutoff after it is on the chain. These come with no
            // second between them, so the disk is given time.
            std::thread::sleep(Duration::from_millis(100));
        },
        taken: &mut || (),
        old_chain: Some(&old_path),
        cover: &|| None,
        seat: None,
    };
    let own_dir = died.join("standby");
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

#[path = "entry_wait_tests.rs"]
mod wait_tests;

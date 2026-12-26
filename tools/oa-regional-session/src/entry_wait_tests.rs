//! The waits of a live session for a standby on another machine (OA-REG-157): an engine ended at any step of
//! an entry has shown nothing as accepted that the standby would not have.

use super::*;

/// What of an engine that died the other machine has: its log to `records`, and the chain as it then was.
struct Had {
    records: u64,
    chain: Vec<u8>,
}

/// The point-outs open at the other, which goes on from the first `had.records` records of `log`.
fn taken_over(dir: &std::path::Path, log: &[u8], had: &Had, now_ns: i64) -> usize {
    let died = dir.join(format!("died-{}", had.records));
    std::fs::create_dir(&died).unwrap();
    let path = died.join("run.log");
    drop(crate::log_lock::hold(&path).unwrap());
    std::fs::write(&path, cut(log, had.records)).unwrap();
    let old_path = died.join("entry-audit.log");
    std::fs::write(&old_path, &had.chain).unwrap();
    let (heard, feed) = std::sync::mpsc::channel();
    let at = now_ns + 10 * SECOND;
    if let LogInput::Step { batch, .. } = batch(at, vec![position(at, 9_000)]) {
        heard.send(batch).unwrap();
    }
    drop(heard);
    let mut open = None;
    let own = Own {
        feed,
        at: &mut |_| {},
        ordered: &AtomicBool::new(false),
        closed: &AtomicBool::new(false),
        shown: &mut |rt, _| open = Some(oa_flight::po_open(regional_pointouts(rt)).count()),
        taken: &mut || (),
        old_chain: Some(&old_path),
        cover: &|| None,
        seat: None,
    };
    let ended = stand_by(runtime_with(true), &path, &died.join("standby"), Some(own)).unwrap();
    assert!(ended.in_step(), "{ended:?}");
    open.unwrap()
}

fn records(live: &Live) -> u64 {
    live.log.session.log().records()
}

/// Where the log ends, as the other's copy counts it.
fn end(live: &Live) -> u64 {
    live.log.session.log().position()
}

fn chain(live: &Live) -> Vec<u8> {
    bytes_of(&live.dir.join("entry-audit.log"))
}

/// The session's loop for `how_long`, with a step only when an input is due.
fn loop_for(live: &mut Live, how_long: Duration) {
    let began = Instant::now();
    while began.elapsed() < how_long {
        if live
            .log
            .wait_for_entries(&mut live.rt, Duration::from_millis(20))
        {
            live.log.settle_due(&mut live.rt);
        }
    }
}

/// The session's loop until no entry waits.
fn until_settled(live: &mut Live) {
    let began = Instant::now();
    while live.log.entries_waiting(&live.rt) {
        assert!(began.elapsed() < GATE_WAIT, "an entry still waits");
        loop_for(live, Duration::from_millis(20));
    }
}

// Derivation: a point-out is followed through its steps, the engine ended after each. A frame that may go to
// the displays is one a controller sees; what it shows as accepted must be open at the engine that goes on
// from what the other machine has then.
// REQ: OA-REG-157
#[test]
fn an_engine_ended_at_any_step_of_an_entry_has_shown_nothing_the_other_lacks() {
    let mut live = Live::start_alerts("waits", None, None, &[]);
    let other = live.log.other_copy();
    other.on_disk(end(&live));

    // Queued, then its row written and flushed on this disk: the other has the command and no more.
    live.enter(SECOND);
    assert!(!other.frames_may_go(), "the step's frame shows the command");
    let command = records(&live);
    other.received(end(&live));
    assert!(other.frames_may_go(), "shown as recording, not accepted");
    until_flushed(&mut live);
    let queued = Had {
        records: command,
        chain: chain(&live),
    };
    loop_for(&mut live, Duration::from_millis(200));
    assert!(
        live.log.entries_waiting(&live.rt),
        "the flush is here alone"
    );
    assert_eq!(live.open_pointouts(), 0);

    // On the other's disk: the entry takes effect, and its frame waits for that record.
    let flushed = Had {
        records: records(&live),
        chain: chain(&live),
    };
    other.on_disk(end(&live));
    until_settled(&mut live);
    assert_eq!(live.open_pointouts(), 1);
    assert!(!other.frames_may_go(), "accepted, and the other lacks it");
    let shown = Had {
        records: records(&live),
        chain: chain(&live),
    };
    other.received(end(&live));
    assert!(other.frames_may_go());

    let now_ns = live.now_ns;
    let (_, dir) = live.finish();
    let log = bytes_of(&dir.join("run.log"));
    // Never shown as accepted, and not there.
    assert_eq!(taken_over(&dir, &log, &queued, now_ns), 0);
    // Not shown as accepted yet; the other has its record and applies it.
    assert_eq!(taken_over(&dir, &log, &flushed, now_ns), 1);
    // Shown as accepted, and there.
    assert_eq!(taken_over(&dir, &log, &shown, now_ns), 1);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a command that takes effect in its own step, and a sign-in, are shown by the next frame with no
// entry to wait for them; the frame waits all the same. A feed's cutoff with neither shows no outcome.
// REQ: OA-REG-157
#[test]
fn a_frame_waits_for_a_command_that_takes_effect_at_once_and_for_a_sign_in() {
    let mut live = Live::start_alerts("waits-at-once", None, None, &[]);
    let other = live.log.other_copy();
    let sign_in = LogInput::SignIn(crate::signin::SignInCommand {
        principal: 1,
        time_ns: live.now_ns,
        request: crate::signin::SignInRequest::SignOut,
    });
    for input in [LogInput::Deselect, sign_in] {
        other.received(end(&live));
        assert!(other.frames_may_go());
        live.log.apply(&mut live.rt, &input);
        assert!(!other.frames_may_go(), "{input:?}");
    }
    other.received(end(&live));
    live.step(SECOND, Vec::new());
    assert!(other.frames_may_go(), "a cutoff of the feed alone");
    // What a served session logs beside each cutoff.
    for input in [LogInput::TakeCancel, LogInput::ClearSelection] {
        live.log.apply(&mut live.rt, &input);
        assert!(other.frames_may_go(), "{input:?}");
    }
    // The console's line is waited for when it is new, not when it is said again.
    let said = LogInput::Console("SELECT then issue command".to_owned());
    live.log.apply(&mut live.rt, &said);
    assert!(!other.frames_may_go(), "a new line");
    other.received(end(&live));
    live.log.apply(&mut live.rt, &said);
    assert!(other.frames_may_go(), "the same line again");
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: an engine alone has no other to wait for. The one that fell silent with an entry waiting is
// given up after 1 s, inside the 5 s the entry has.
// REQ: OA-REG-157
#[test]
fn alone_after_a_second_of_silence_the_entry_takes_effect_and_its_frame_goes() {
    let mut live = Live::start_alerts("waits-alone", None, None, &[]);
    let other = live.log.other_copy();
    let entered = Instant::now();
    live.enter(SECOND);
    until_flushed(&mut live);
    loop_for(&mut live, Duration::from_secs(1));
    assert_eq!(live.open_pointouts(), 0);
    other.set_alone(true);
    until_settled(&mut live);
    assert!(entered.elapsed() < Duration::from_secs(5));
    assert_eq!(live.open_pointouts(), 1);
    assert!(other.frames_may_go());
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the limit of an entry's wait stands whatever it waits for. The refusal is an outcome too, so its
// frame waits for the record of it.
// REQ: OA-REG-157, OA-REG-116
#[test]
fn an_entry_the_other_never_takes_is_refused_at_its_limit_and_the_refusal_waits_too() {
    let mut live = Live::start_alerts("waits-refused", None, None, &[]);
    let other = live.log.other_copy();
    live.enter(SECOND);
    until_flushed(&mut live);
    other.received(end(&live));
    live.log
        .set_entry_limit_for_test(Duration::from_millis(100));
    until_settled(&mut live);
    assert_eq!(live.open_pointouts(), 0);
    assert_eq!(
        live.log.session.refusal_reasons(),
        [crate::input_log::entry_pump::NOT_RECORDED_IN_TIME]
    );
    assert!(!other.frames_may_go());
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

/// The log, and the state of each frame, of a session with one entry and three cutoffs after it.
fn run(name: &str, level: bool) -> (Vec<u8>, Vec<String>) {
    let mut live = Live::start_alerts(name, None, None, &[]);
    live.log.set_behind_after_for_test(1_000);
    let other = level.then(|| live.log.other_copy());
    if let Some(other) = &other {
        other.on_disk(u64::MAX);
    }
    let mut frames = vec![format!("{:?}", live.enter(SECOND).0.evidence)];
    until_flushed(&mut live);
    until_settled(&mut live);
    for _ in 0..3 {
        frames.push(format!("{:?}", live.step(SECOND, Vec::new()).0.evidence));
        assert!(other.iter().all(|other| other.frames_may_go()));
    }
    let (_, dir) = live.finish();
    let log = bytes_of(&dir.join("run.log"));
    let _ = std::fs::remove_dir_all(dir);
    (log, frames)
}

// Derivation: the waits change when a thing is done and nothing of what is judged.
// REQ: OA-REG-157
#[test]
fn a_run_with_the_other_always_level_is_the_run_with_no_other() {
    let without = run("waits-without", false);
    let with = run("waits-level", true);
    assert_eq!(with.1, without.1);
    assert!(with.0 == without.0, "the logs differ");
}

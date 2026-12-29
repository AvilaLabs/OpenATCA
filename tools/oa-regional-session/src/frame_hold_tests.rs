#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;
use crate::loop_wake::LoopWake;
use std::io::Write as _;

fn held() -> (Arc<OtherCopy>, FrameHold) {
    let other = Arc::new(OtherCopy::new(Arc::new(LoopWake::new())));
    (Arc::clone(&other), FrameHold::new(other))
}

// Derivation: the newest frame is the whole picture, so one is kept; each that will not be sent is counted,
// so that the display is told.
// REQ: OA-REG-157
#[test]
fn one_frame_is_held_the_newest_and_each_it_replaced_is_counted_as_missed() {
    let (other, mut hold) = held();
    let now = Instant::now();
    assert_eq!(hold.offer(b"a", now), Offered::Send { missed: false });
    other.need(5);
    assert_eq!(hold.offer(b"b", now), Offered::Kept { missed: false });
    assert_eq!(hold.offer(b"c", now), Offered::Kept { missed: true });
    other.received(4);
    assert_eq!(hold.look(now), Looked::Nothing);
    other.received(5);
    assert_eq!(hold.look(now), Looked::Send(b"c".to_vec()));
    assert_eq!(hold.look(now), Looked::Nothing);
    // A frame made after the other has it goes at once, in place of one still held.
    other.need(6);
    assert_eq!(hold.offer(b"d", now), Offered::Kept { missed: false });
    other.received(6);
    assert_eq!(hold.offer(b"e", now), Offered::Send { missed: true });
}

// REQ: OA-REG-157
#[test]
fn with_no_word_of_the_other_for_a_second_and_a_half_no_frame_leaves_and_the_line_is_said() {
    let (other, mut hold) = held();
    let now = Instant::now();
    other.need(1);
    assert_eq!(hold.offer(b"a", now), Offered::Kept { missed: false });
    // A newer frame does not start the wait again.
    let later = now + Duration::from_millis(1_000);
    assert_eq!(hold.offer(b"b", later), Offered::Kept { missed: true });
    assert_eq!(hold.deadline(), Some(now + HOLD_LIMIT));
    assert_eq!(
        hold.look(now + HOLD_LIMIT - Duration::from_millis(1)),
        Looked::Nothing
    );
    assert_eq!(hold.look(now + HOLD_LIMIT), Looked::GaveUp);
    assert_eq!(hold.look(now + HOLD_LIMIT), Looked::Nothing);
    assert_eq!(hold.offer(b"c", later), Offered::Kept { missed: false });
    assert_eq!(hold.deadline(), None, "it is said once");
    other.set_alone(true);
    assert_eq!(hold.offer(b"d", later), Offered::Send { missed: true });
}

// Derivation: an engine whose disk takes nothing and that cannot go keeps its picture up: nothing waits for the
// copy while that lasts, and the copy is waited for again after.
// REQ: OA-REG-157
#[test]
fn told_to_wait_for_none_the_held_frame_goes_and_the_next_until_it_waits_again() {
    let (other, mut hold) = held();
    let now = Instant::now();
    other.need(5);
    assert_eq!(hold.offer(b"a", now), Offered::Kept { missed: false });
    assert_eq!(hold.look(now), Looked::Nothing);
    hold.wait_for_none(true);
    assert_eq!(hold.look(now), Looked::Send(b"a".to_vec()));
    assert_eq!(hold.offer(b"b", now), Offered::Send { missed: false });
    assert!(!other.frames_may_go(), "the copy still lacks it");
    hold.wait_for_none(false);
    assert_eq!(hold.offer(b"c", now), Offered::Kept { missed: false });
    assert_eq!(hold.look(now), Looked::Nothing);
}

// Derivation: entries go on while a frame waits, so where the log has to be moves on all the time. A frame
// that waited for the newest place would wait for ever at a busy center with a standby that confirms all.
// REQ: OA-REG-157
#[test]
fn a_frame_waits_for_what_it_shows_and_not_for_what_was_entered_after_it() {
    let (other, mut hold) = held();
    let start = Instant::now();
    for n in 1..=10_u8 {
        let (now, place) = (start + Duration::from_secs(n.into()), u64::from(n) * 10);
        other.need(place);
        assert_eq!(hold.offer(&[n], now), Offered::Kept { missed: false });
        other.need(place + 5);
        other.received(place - 1);
        assert_eq!(hold.look(now), Looked::Nothing);
        other.received(place);
        assert_eq!(hold.look(now), Looked::Send(vec![n]));
        assert!(!other.frames_may_go());
    }
    // The same after a silence that was said.
    let now = start + Duration::from_secs(20);
    other.need(200);
    assert_eq!(hold.offer(b"a", now), Offered::Kept { missed: false });
    assert_eq!(hold.look(now + HOLD_LIMIT), Looked::GaveUp);
    assert_eq!(hold.offer(b"b", now), Offered::Kept { missed: false });
    other.need(300);
    other.received(200);
    assert_eq!(hold.look(now + HOLD_LIMIT), Looked::Send(b"b".to_vec()));
    assert_eq!(hold.deadline(), None);
}

// Derivation: when the engine stops serving alone, what took effect alone is in the log up to its end then.
// The waits apply again at once, and the other has caught up only when its disk holds all of that.
// REQ: OA-REG-157
#[test]
fn after_alone_the_waits_apply_at_once_and_the_other_catches_up_only_with_all_the_log_on_its_disk()
{
    let (other, _) = held();
    other.set_alone(true);
    other.ends_at(900);
    assert!(other.may_apply(900) && other.frames_may_go());
    other.set_alone(false);
    assert!(!other.may_apply(900));
    // Written after that moment: its own waits hold it, not the end of ALONE.
    other.ends_at(1_000);
    other.on_disk(899);
    assert!(!other.caught_up());
    other.set_alone(false);
    other.on_disk(900);
    assert!(other.caught_up(), "said again, it takes no new mark");
    assert!(other.quiet() < Duration::from_secs(1));
}

// Derivation: a link with 20 ms each way gives the record to the other 20 ms after it is written and its
// word back 20 ms later. An alert that begins in a held frame is late by the wait, which the row allows 250 ms
// at the 99th of 100.
// REQ: OA-REG-157
#[test]
fn over_a_link_of_20_ms_each_way_a_frame_waits_under_250_ms_at_the_99th_of_100() {
    let (other, mut hold) = held();
    let (ask, asked) = std::sync::mpsc::channel::<u64>();
    let far = Arc::clone(&other);
    let link = std::thread::spawn(move || {
        for records in asked {
            std::thread::sleep(Duration::from_millis(40));
            far.received(records);
        }
    });
    let mut waited = Vec::new();
    for records in 1..=100 {
        other.need(records);
        let began = Instant::now();
        assert_eq!(hold.offer(b"f", began), Offered::Kept { missed: false });
        ask.send(records).unwrap();
        loop {
            other.wait(Duration::from_millis(100));
            match hold.look(Instant::now()) {
                Looked::Send(_) => break,
                Looked::Nothing => {}
                Looked::GaveUp => panic!("no word in the limit"),
            }
        }
        waited.push(began.elapsed());
    }
    drop(ask);
    link.join().unwrap();
    waited.sort_unstable();
    let (half, most) = (waited[49], waited[98]);
    #[allow(clippy::explicit_write)]
    writeln!(
        std::io::stderr(),
        "held frame over 40 ms of link: 50th {half:?}, 99th {most:?}"
    )
    .unwrap();
    assert!(half >= Duration::from_millis(40), "{half:?}");
    assert!(most < Duration::from_millis(250), "{most:?}");
}

//! The net's state as bytes (OA-REG-153). Every value here is made up for the test (no FAA or
//! facility value).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;

use oa_field_codec::{CodecError, Dec, Enc};
use oa_msaw::*;

fn bytes(st: &MsawState) -> Vec<u8> {
    let mut enc = Enc::new();
    msaw_encode(st, &mut enc);
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<MsawState, CodecError> {
    let mut st = msaw_new(&cfg()).unwrap();
    let mut dec = Dec::new(bytes);
    msaw_decode(&mut st, &mut dec)?;
    dec.finish()?;
    Ok(st)
}

/// The tracks of a second over flat 5,000 ft terrain, floor 5,500 ft: the first stays low, the
/// second is low and then climbs out, the third loses its altitude while it has an alert, the
/// fourth has no vertical rate, and a fifth comes later.
fn rows(second: i64) -> Vec<MsawTrack> {
    let low = |addr: u32, alt: f32| tr(addr, 40.0 + f64::from(addr), -88.0, 0.0, 0.0, alt, 0.0);
    let mut rows = vec![low(1, 5_000.0)];
    rows.push(low(2, if second < 30 { 5_100.0 } else { 9_000.0 }));
    let lost = (18..50).contains(&second);
    rows.push(low(3, if lost { f32::NAN } else { 5_200.0 }));
    rows.push(MsawTrack {
        vrate_fpm: f32::NAN,
        ..low(4, 7_000.0)
    });
    if (40..55).contains(&second) {
        rows.push(low(5, 5_300.0));
    }
    rows
}

fn run(r: &mut Rig, second: i64) -> (CycleOut, String) {
    if second == 25 {
        msaw_note_lost_input(&mut r.st, 3);
    }
    let out = cycle(r, second * S, &rows(second), &flat(5000, FLOOR_NONE));
    let closed = format!("{:?}", r.alerts.items);
    alert_log_clear(&mut r.alerts);
    (out, closed)
}

// Derivation: at 20 s three or four alerts are open, one of them held for a lost altitude, and 2
// rows are told lost before the next cycle. The 60 cycles after it see an alert end by the
// hysteresis, the held one go on and a new one open and end.
// REQ: OA-REG-153
#[test]
fn the_net_read_back_raises_in_sixty_cycles_what_the_written_one_does() {
    let mut r = rig(&cfg());
    for second in 1..=20 {
        run(&mut r, second);
    }
    msaw_note_lost_input(&mut r.st, 2);
    assert!(msaw_open(&r.st).len() >= 3);
    assert!(msaw_open(&r.st).iter().any(|a| a.end_reason != END_CLEAR));
    let written = bytes(&r.st);
    let mut back = rig(&cfg());
    back.st = read(&written).unwrap();
    assert!(bytes(&back.st) == written);
    let mut closed = 0;
    for second in 21..=80 {
        let (out, ended) = run(&mut r, second);
        assert_eq!(run(&mut back, second), (out, ended), "{second} s");
        assert!(bytes(&back.st) == bytes(&r.st), "{second} s");
        closed += out.stats.closed;
    }
    assert!(closed >= 2, "{closed}");
    assert_eq!(msaw_totals(&back.st), msaw_totals(&r.st));
}

// Derivation: the first eight bytes count the open alerts, of which 8 fit. In the first alert,
// which starts at byte 8, the address (4), start and end (8 each) and the two optional times (9
// each) put the grade at byte 46; the floor kind is 29 bytes after it.
// REQ: OA-REG-153
#[test]
fn bytes_that_do_not_fit_the_net_are_refused_by_field() {
    let mut r = rig(&cfg());
    for second in 1..=5 {
        run(&mut r, second);
    }
    let written = bytes(&r.st);
    let with = |at: usize, byte: u8| {
        let mut bad = written.clone();
        bad[at] = byte;
        read(&bad).err()
    };
    assert_eq!(with(0, 9), Some(CodecError::BadValue("msaw.open")));
    assert_eq!(with(46, 3), Some(CodecError::UnknownTag("msaw.grade", 3)));
    assert_eq!(
        with(75, 5),
        Some(CodecError::UnknownTag("msaw.floor_kind", 5))
    );
    // The other grade and the other kinds of floor are read as themselves.
    for (at, byte) in [(46, 1), (46, 2), (75, 1), (75, 2), (75, 3), (75, 4)] {
        let mut other = written.clone();
        other[at] = byte;
        assert!(bytes(&read(&other).unwrap()) == other, "{byte} at {at}");
    }
    let cut = written.len() - 1;
    assert_eq!(read(&written[..cut]).err(), Some(CodecError::Truncated));
}

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::wake_session_tests::GOOD;

const S: i64 = 1_000_000_000;

fn made() -> Box<WakeSession> {
    WakeSession::new(&parse_config(GOOD.as_bytes()).unwrap(), 8).unwrap()
}

/// An aircraft on the final at `lat_e7`, `east_e7` east of its threshold, landing west too slowly
/// for a prediction.
fn on_final(address: u32, lat_e7: i32, east_e7: i32) -> ObservedTrack {
    ObservedTrack {
        state_ns: 0,
        newest_source_ns: 0,
        address,
        lat_e7,
        lon_e7: -879_000_000 + east_e7,
        altitude_ft: 3_000,
        vertical_rate_fpm: 0,
        east_mmps: -1,
        north_mmps: 0,
        r95_mm: 0,
    }
}

/// One scan: on each of the two finals a heavy leader 1 km out and a light follower that closes
/// up and drops back, the first follower's track gone for a while.
fn scan(s: &mut WakeSession, second: i64) {
    // About 4 km and 16 km behind the leader.
    let behind = |close: bool| if close { 600_000 } else { 2_100_000 };
    let first = behind((5..25).contains(&second) || (40..70).contains(&second));
    let mut tracks = vec![on_final(1, 419_000_000, 120_000)];
    if !(50..55).contains(&second) {
        tracks.push(on_final(2, 419_000_000, first));
    }
    tracks.push(on_final(3, 419_100_000, 120_000));
    tracks.push(on_final(4, 419_100_000, behind(second >= 30)));
    let types = [(1, *b"A388"), (2, *b"C172"), (3, *b"A388"), (4, *b"C172")];
    s.evaluate_rows(second * S, true, &tracks, &[0; 5][..tracks.len()], &types);
}

fn bytes(s: &WakeSession) -> Vec<u8> {
    let mut enc = Enc::new();
    s.encode(&mut enc);
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<Box<WakeSession>, CodecError> {
    let mut s = made();
    let mut dec = Dec::new(bytes);
    s.decode(&mut dec)?;
    dec.finish()?;
    Ok(s)
}

// Derivation: at 20 s the first follower is 4 km behind and alerted, one record in the log. The
// 60 scans after it see it end, begin, be lost with its track and begin again, and the second
// follower's alert begin and stand.
// REQ: OA-REG-153
#[test]
fn the_wake_cues_read_back_log_in_sixty_scans_what_the_written_ones_do() {
    let mut s = made();
    for second in 1..=20 {
        scan(&mut s, second);
    }
    assert_eq!(s.log().len(), 1);
    let written = bytes(&s);
    let mut back = read(&written).unwrap();
    assert!(bytes(&back) == written);
    for second in 21..=80 {
        scan(&mut s, second);
        scan(&mut back, second);
        assert_eq!(back.frame(), s.frame(), "{second} s");
        assert_eq!(back.log(), s.log(), "{second} s");
    }
    assert!(s.log().len() >= 6, "{}", s.log().len());
    assert!(bytes(&back) == bytes(&s));
}

// Derivation: the log's lost count is four bytes and the pairs held are counted in the eight
// after it.
// REQ: OA-REG-153
#[test]
fn bytes_that_do_not_fit_the_wake_cues_are_refused_by_field() {
    let mut s = made();
    for second in 1..=20 {
        scan(&mut s, second);
    }
    let written = bytes(&s);
    let mut bad = written.clone();
    bad[11] = 1;
    assert_eq!(read(&bad).err(), Some(CodecError::BadValue("wake.held")));
    let cut = written.len() - 1;
    assert_eq!(read(&written[..cut]).err(), Some(CodecError::Truncated));
    let mut bad = written.clone();
    bad[cut] = 2;
    assert_eq!(
        read(&bad).err(),
        Some(CodecError::UnknownTag("wake.basis", 2))
    );
}

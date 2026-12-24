//! Who holds each position, as bytes (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::core::signin::ControllerRegistry;

const ALPHA: ControllerName = *b"ALPHA\0\0\0";
const BRAVO: ControllerName = *b"BRAVO\0\0\0";

fn registry(sha: u8) -> ControllerRegistry {
    ControllerRegistry::new([sha; 32], vec![ALPHA, BRAVO])
}

/// Position 1 held with a relief offered, position 2 empty, the own settings and view noted.
fn original() -> SignInSession {
    let mut session = SignInSession::new(&registry(1));
    let own = Preferences {
        brightness_pct: Some(60),
        profile: Some((250, 700)),
        range_nm: None,
        centre: Some((410_000_000, -870_000_000)),
    };
    let view = ViewNow {
        lat_e7: 410_000_000,
        lon_e7: -870_000_000,
        range_nm: 180.0,
    };
    session.set_own(own, view);
    session.held[0] = Some(ALPHA);
    session.pending[0] = Some(PendingRelief {
        incoming: BRAVO,
        offered_ns: 5,
        brief_sha256: [3; 32],
    });
    session
}

fn written(session: &SignInSession) -> Vec<u8> {
    let mut enc = Enc::new();
    signin_encode(session, &mut enc);
    enc.bytes
}

fn read(into: &mut SignInSession, bytes: &[u8]) -> Result<(), CodecError> {
    let mut dec = Dec::new(bytes);
    signin_decode(into, &mut dec)?;
    dec.finish()
}

// REQ: OA-REG-152
#[test]
fn the_holders_and_reliefs_read_back_are_the_ones_written() {
    let session = original();
    let mut back = SignInSession::new(&registry(1));
    read(&mut back, &written(&session)).unwrap();
    assert_eq!(written(&back), written(&session));
    assert_eq!(back.held_by(1), Some(ALPHA));
    assert_eq!(back.held_by(2), None);
    assert_eq!(back.relief_open(1, 6), session.relief_open(1, 6));
}

// REQ: OA-REG-152
#[test]
fn bytes_that_do_not_fit_the_session_are_refused_by_field() {
    let field = CodecError::BadValue;
    let refused = |change: fn(&mut SignInSession)| {
        let mut session = original();
        change(&mut session);
        let mut into = SignInSession::new(&registry(1));
        read(&mut into, &written(&session)).unwrap_err()
    };
    assert_eq!(refused(|s| s.sha256 = [2; 32]), field("signin.config"));
    assert_eq!(refused(|s| s.positions = 4), field("signin.positions"));
    assert_eq!(refused(|s| s.held[1] = Some(ALPHA)), field("signin.held"));
    assert_eq!(refused(|s| s.held[2] = Some(BRAVO)), field("signin.held"));
    assert_eq!(
        refused(|s| s.held[1] = Some(*b"CHARLIE\0")),
        field("signin.held")
    );
    assert_eq!(
        refused(|s| s.pending[3] = s.pending[0]),
        field("signin.pending")
    );
}

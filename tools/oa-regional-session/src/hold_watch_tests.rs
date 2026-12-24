//! What the strip tells of a hold as its aircraft nears the fix.
#![allow(clippy::unwrap_used)]

use super::*;
use oa_hold::{HoldRecord, Leg, Turn};

fn hold(fix: &[u8; 8], altitude_ft: Option<i32>, efc: Efc) -> Hold {
    let record = HoldRecord {
        flight: 1,
        fix: *fix,
        course_deg: 90,
        turn: Turn::Right,
        leg: Leg::TimeS(60),
        altitude_ft,
        efc,
        entered_by: 1,
        entered_ns: 0,
        changed_by: 1,
        changed_ns: 0,
    };
    Hold { record, version: 1 }
}

const KUBBS: &[u8; 8] = b"KUBBS\0\0\0";

/// `minutes` and `seconds` on the clock, in milliseconds.
const fn at(minutes: i64, seconds: i64) -> i64 {
    (minutes * 60 + seconds) * 1000
}

/// One cutoff at `now_ms` of the only hold, and what the strip says then.
fn cut(watch: &mut HoldWatch, now_ms: i64, hold: Hold, time: FixTime) -> Option<String> {
    let now_ns = now_ms * 1_000_000;
    watch.cutoff(now_ns, &[(1, hold)], &[(1, time)]);
    watch.notice(now_ns, |_| "UAL123".to_owned(), |_| Some(hold))
}

// Derivation: at 0:00 a fix at 5:01 is not inside the 5 minutes and one at 5:00 is. The estimate then
// goes back to 9 minutes and is lost for a cutoff, and the row stays; the EFC entered ends it, and one
// withdrawn while the fix is again 9 minutes off does not bring it back.
// REQ: OA-FLT-087
#[test]
fn a_hold_told_of_stays_on_the_strip_when_the_estimate_goes_out_again_until_the_item_is_entered() {
    let bare = hold(KUBBS, Some(9000), Efc::NotStated);
    let full = hold(KUBBS, Some(9000), Efc::At(1));
    let mut watch = HoldWatch::default();
    let mut say = |now, hold, time| cut(&mut watch, now, hold, time);
    assert_eq!(say(0, bare, FixTime::Along(at(5, 1))), None);
    let told = Some("UAL123 KUBBS IN 5M: NO EFC ENTERED".to_owned());
    assert_eq!(say(0, bare, FixTime::Along(at(5, 0))), told);
    let told = Some("UAL123 KUBBS NOT BEFORE 9M: NO EFC ENTERED".to_owned());
    assert_eq!(say(at(1, 0), bare, FixTime::NotBefore(at(10, 0))), told);
    let told = Some("UAL123 KUBBS TIME NOT KNOWN: NO EFC ENTERED".to_owned());
    assert_eq!(say(at(1, 1), bare, FixTime::Unknown("NO TRACK")), told);
    assert_eq!(say(at(1, 2), full, FixTime::Along(at(4, 0))), None);
    assert_eq!(say(at(1, 3), bare, FixTime::Along(at(10, 3))), None);
}

// Derivation: a hold entered with the fix 2 minutes away is told of at its first cutoff; so is one with
// no time known, which nothing says is far. A time once known counts while there is no newer one: a
// track lost with the fix 9 minutes off says nothing until 4 minutes on.
// REQ: OA-FLT-087
#[test]
fn a_hold_entered_inside_the_five_minutes_or_with_no_time_known_is_told_of_at_once() {
    let bare = hold(KUBBS, None, Efc::NotStated);
    let lost = FixTime::Unknown("NO TRACK");
    let told = "UAL123 KUBBS IN 2M: NO EFC OR ALT ENTERED".to_owned();
    let first = cut(&mut HoldWatch::default(), 0, bare, FixTime::Along(at(2, 0)));
    assert_eq!(first, Some(told));
    let told = "UAL123 KUBBS TIME NOT KNOWN: NO ALT ENTERED".to_owned();
    let no_alt = hold(KUBBS, None, Efc::At(1));
    assert_eq!(cut(&mut HoldWatch::default(), 0, no_alt, lost), Some(told));
    let mut watch = HoldWatch::default();
    assert_eq!(cut(&mut watch, 0, bare, FixTime::Along(at(9, 0))), None);
    assert_eq!(cut(&mut watch, at(3, 59), bare, lost), None);
    assert!(cut(&mut watch, at(4, 0), bare, lost).is_some());
}

// Derivation: at the fix, or past it after being near it, the row ends and an aircraft that flies its
// pattern does not bring it back; a new fix begins again. A fix behind the aircraft from the first was
// not seen reached, so its row stands.
// REQ: OA-FLT-087
#[test]
fn the_row_ends_when_the_fix_is_reached_and_a_new_fix_begins_again() {
    let bare = hold(KUBBS, None, Efc::NotStated);
    let near = FixTime::Along(at(4, 0));
    for reached in [FixTime::AtFix, FixTime::NotAhead] {
        let mut watch = HoldWatch::default();
        assert!(cut(&mut watch, 0, bare, near).is_some());
        assert_eq!(cut(&mut watch, 0, bare, reached), None);
        assert_eq!(cut(&mut watch, 0, bare, near), None);
        assert_eq!(watch.line(1, 0), "FIX REACHED");
        let moved = hold(b"PAPPI\0\0\0", None, Efc::NotStated);
        assert!(cut(&mut watch, 0, moved, near).unwrap().contains(" PAPPI "));
    }
    let mut watch = HoldWatch::default();
    assert!(cut(&mut watch, 0, bare, FixTime::NotAhead).is_some());
    assert_eq!(watch.line(1, 0), "FIX TIME NOT KNOWN: BEHIND");
    // Far off when the leg was read as a later one: not reached.
    let mut watch = HoldWatch::default();
    assert_eq!(cut(&mut watch, 0, bare, FixTime::Along(at(20, 0))), None);
    assert_eq!(cut(&mut watch, 0, bare, FixTime::NotAhead), None);
    assert!(cut(&mut watch, 0, bare, near).is_some());
}

// Derivation: hold 2 is told of first, at 0:00, and stays the one named when hold 1 comes nearer; the
// other is counted. With 2 cancelled, 1 is named alone. A hold not yet seen by a cutoff says so.
// REQ: OA-FLT-087
#[test]
fn the_hold_told_of_longest_is_named_and_the_others_are_counted() {
    let bare = hold(KUBBS, None, Efc::NotStated);
    let mut watch = HoldWatch::default();
    let say = |watch: &HoldWatch| watch.notice(0, |n| format!("F{n}"), |_| Some(bare));
    let both = [(1, bare), (2, bare)];
    let near = |minutes| FixTime::Along(at(minutes, 0));
    assert_eq!(watch.line(1, 0), "FIX TIME AT NEXT FRAME");
    watch.cutoff(0, &both, &[(1, near(8)), (2, near(4))]);
    assert_eq!(
        say(&watch).unwrap(),
        "F2 KUBBS IN 4M: NO EFC OR ALT ENTERED"
    );
    assert_eq!(watch.line(1, 0), "FIX IN 8M");
    watch.cutoff(0, &both, &[(1, near(1)), (2, near(4))]);
    assert_eq!(
        say(&watch).unwrap(),
        "F2 KUBBS IN 4M: NO EFC OR ALT ENTERED +1 IN HOLDS"
    );
    watch.cutoff(0, &[(1, bare)], &[(1, near(1))]);
    assert_eq!(
        say(&watch).unwrap(),
        "F1 KUBBS IN 1M: NO EFC OR ALT ENTERED"
    );
    watch.cutoff(0, &[], &[]);
    assert_eq!(say(&watch), None);
}

//! The standing check: when two statements are the same belief, its times, and what a statement does
//! on the link and in the notices (OA-IFC-032).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use oa_ifc::link::{RETRIES, TRANSFER_REPLY_MS};
use oa_ifc::notice::{differs_notice, NOTICE_MAX};
use oa_ifc::{
    agree, HandoffId, Held, Holder, Offer, DETECT_BOUND_MS, STATE_EVERY_MS, TELL_AFTER_MS,
    TELL_AGAIN_MS,
};

const THIRD: [u8; 4] = *b"CZWG";

fn held(holder: Holder) -> Held {
    Held {
        holder,
        offer: None,
    }
}

// REQ: OA-IFC-032
#[test]
fn two_statements_agree_only_when_nobody_and_no_two_are_thought_to_have_the_flight() {
    use Holder::{Another, LetGo, Nobody, NotHeld, Unit, Unlike};
    // Ours, the neighbour's, and whether they are the same belief.
    for (ours, theirs, same) in [
        (Unit(US), Unit(US), true),
        (Unit(THEM), Unit(THEM), true),
        (Unit(THIRD), Unit(THIRD), true),
        // Both own it, neither does, or one says a third has it.
        (Unit(US), Unit(THEM), false),
        (Unit(THEM), Unit(US), false),
        (Unit(US), Unit(THIRD), false),
        (Unit(THIRD), Unit(THEM), false),
        // The one said to have it does not hold it, or knows no owner.
        (Unit(THEM), NotHeld, false),
        (Unit(THEM), Nobody, false),
        (NotHeld, Unit(US), false),
        (Nobody, Unit(US), false),
        // The one that does not hold it is not thought to.
        (Unit(US), NotHeld, true),
        (NotHeld, Unit(THEM), true),
        (Nobody, Unit(THEM), true),
        (NotHeld, NotHeld, true),
        // Nobody has it and nobody had it.
        (Nobody, NotHeld, true),
        (Nobody, Nobody, true),
        // Somebody had it and nobody has it now.
        (LetGo, NotHeld, false),
        (LetGo, Nobody, false),
        (LetGo, LetGo, false),
        (LetGo, Unit(THEM), true),
        (LetGo, Unit(US), false),
        // Another is neither of the two and is not none.
        (Another, Another, true),
        (Another, Unit(THIRD), true),
        (Another, Unit(US), false),
        (Another, Unit(THEM), false),
        (Another, NotHeld, true),
        (Another, Nobody, true),
        (Another, LetGo, true),
        (Another, Unlike, false),
        // Another flight under the name agrees with nothing.
        (Unlike, Unit(THEM), false),
        (Unit(US), Unlike, false),
        (Unlike, Unlike, false),
    ] {
        assert_eq!(
            agree(&held(ours), US, &held(theirs), THEM),
            same,
            "{ours:?} {theirs:?}"
        );
        // It is the same question from the other side.
        assert_eq!(agree(&held(theirs), THEM, &held(ours), US), same);
    }
}

// REQ: OA-IFC-032
#[test]
fn an_offer_shown_by_one_side_or_two_different_offers_do_not_agree() {
    let with = |offer| Held {
        holder: Holder::Unit(US),
        offer,
    };
    let offer = |by, count| {
        with(Some(Offer {
            by,
            id: Some(HandoffId {
                unit: by,
                session: 1,
                counter: count,
            }),
        }))
    };
    let bare = with(Some(Offer { by: US, id: None }));
    let same = |a: &Held, b: &Held| agree(a, US, b, THEM);
    assert!(same(&offer(US, 1), &offer(US, 1)));
    for other in [with(None), offer(US, 2), offer(THEM, 1), bare] {
        assert!(!same(&offer(US, 1), &other), "{other:?}");
        assert!(!same(&other, &offer(US, 1)), "{other:?}");
    }
}

// REQ: OA-IFC-032
#[test]
fn the_times_of_the_check_follow_from_the_times_of_the_exchange() {
    // Every send of an exchange in good order, and two intervals of the statements.
    let exchange = TRANSFER_REPLY_MS * (i64::from(RETRIES) + 1);
    assert_eq!((STATE_EVERY_MS, exchange), (10_000, 18_000));
    assert_eq!(TELL_AFTER_MS, 38_000);
    assert_eq!(TELL_AFTER_MS, exchange + 2 * STATE_EVERY_MS);
    // Sooner than the bound for a lost link, and told again no sooner than it was told.
    const { assert!(TELL_AFTER_MS < DETECT_BOUND_MS) };
    assert_eq!(TELL_AGAIN_MS, 60_000);
}

// REQ: OA-IFC-032
#[test]
fn the_notice_says_which_facility_each_side_believes_has_the_flight() {
    let f = dlh();
    let offered = |by, counter| {
        Some(Offer {
            by,
            id: Some(HandoffId {
                unit: by,
                session: 1,
                counter,
            }),
        })
    };
    let ours = Held {
        holder: Holder::Unit(US),
        offer: offered(US, 1),
    };
    let say = |ours: &Held, theirs: Option<&Held>| {
        differs_notice(&f, &US, ours, &THEM, theirs)
            .as_str()
            .to_owned()
    };
    assert_eq!(
        say(&held(Holder::Unit(US)), Some(&held(Holder::Unit(THEM)))),
        "CHECK DLH499: KZDC SAYS KZDC HAS IT; HERE KZMP HAS IT - COORDINATE BY VOICE"
    );
    assert_eq!(
        say(&ours, Some(&held(Holder::NotHeld))),
        "CHECK DLH499: KZDC SAYS NOT HELD; HERE KZMP HAS IT, OFFERED TO KZDC - COORDINATE BY VOICE"
    );
    assert_eq!(
        say(
            &ours,
            Some(&Held {
                offer: offered(US, 2),
                ..ours
            })
        ),
        "CHECK DLH499: KZMP AND KZDC SHOW TWO DIFFERENT OFFERS - COORDINATE BY VOICE"
    );
    assert_eq!(
        say(&held(Holder::Nobody), None),
        "CHECK DLH499: NO WORD FROM KZDC; HERE NO OWNER - COORDINATE BY VOICE"
    );
    assert_eq!(
        say(&held(Holder::Unit(US)), Some(&held(Holder::Another))),
        "CHECK DLH499: KZDC SAYS ELSEWHERE; HERE KZMP HAS IT - COORDINATE BY VOICE"
    );
    // The longest there can be fits the room for it.
    let mut long = dlh();
    long.acid = *b"ABCDEFG";
    let with = |holder, by| Held {
        holder,
        offer: offered(by, 1),
    };
    for one in [
        held(Holder::Unlike),
        held(Holder::NotHeld),
        with(Holder::Nobody, US),
        with(Holder::Another, US),
        with(Holder::Unit(US), US),
    ] {
        for theirs in [
            None,
            Some(&held(Holder::Unlike)),
            Some(&with(Holder::Nobody, THEM)),
            Some(&with(Holder::Another, THEM)),
            Some(&with(Holder::Unit(THEM), THEM)),
        ] {
            let n = differs_notice(&long, &US, &one, &THEM, theirs);
            assert!(n.as_str().len() < NOTICE_MAX, "{}", n.as_str());
            assert!(n.as_str().ends_with(" - COORDINATE BY VOICE"));
        }
    }
}

//! The feed-notice table and the banner line of a feed agree: every state of a feed that is not
//! live has one row, and the line drawn for it is the row's text.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::safety::{
    feed_line, FeedNoticeDoc, FeedState, FeedStatus, FEED_NAME_BYTES, FEED_NOTICES,
};
use oa_display::text::{text_new, text_str};

/// The variant's name, by a match with no wildcard: a new state does not compile until it is here
/// and, through the check below, in the table.
fn variant(state: FeedState) -> &'static str {
    match state {
        FeedState::Live => "Live",
        FeedState::Slow { .. } => "Slow",
        FeedState::Lost { .. } => "Lost",
        FeedState::NoMessageSeen => "NoMessageSeen",
        FeedState::RejectedInput { .. } => "RejectedInput",
        FeedState::ClockMismatch => "ClockMismatch",
        FeedState::SlowAgeOverflow => "SlowAgeOverflow",
        FeedState::LostAgeOverflow => "LostAgeOverflow",
        FeedState::Disconnected => "Disconnected",
        FeedState::CoverageLimited => "CoverageLimited",
        FeedState::InvalidHealth => "InvalidHealth",
        FeedState::RegistrationSuspect { .. } => "RegistrationSuspect",
        FeedState::RegistrationNotConverging { .. } => "RegistrationNotConverging",
        FeedState::RegistrationMore { .. } => "RegistrationMore",
        FeedState::NoticesMore { .. } => "NoticesMore",
    }
}

/// One state of each kind, with the sample numbers the text below is filled in with.
const SAMPLES: [FeedState; 15] = [
    FeedState::Live,
    FeedState::Slow { age_ms: 3200 },
    FeedState::Lost { age_ms: 12_300 },
    FeedState::NoMessageSeen,
    FeedState::RejectedInput { count: 7 },
    FeedState::ClockMismatch,
    FeedState::SlowAgeOverflow,
    FeedState::LostAgeOverflow,
    FeedState::Disconnected,
    FeedState::CoverageLimited,
    FeedState::InvalidHealth,
    FeedState::RegistrationSuspect { events: 3 },
    FeedState::RegistrationNotConverging { events: 4 },
    FeedState::RegistrationMore { radars: 5 },
    FeedState::NoticesMore { notices: 6 },
];

fn name() -> [u8; FEED_NAME_BYTES] {
    let mut name = [0u8; FEED_NAME_BYTES];
    name[..4].copy_from_slice(b"ADSB");
    name
}

fn filled(row: &FeedNoticeDoc, state: FeedState) -> String {
    let (age, count, events, radars) = match state {
        FeedState::Slow { age_ms } | FeedState::Lost { age_ms } => (
            format!("{}.{}S", age_ms / 1000, age_ms % 1000 / 100),
            0,
            0,
            0,
        ),
        FeedState::RejectedInput { count } | FeedState::NoticesMore { notices: count } => {
            (String::new(), count, 0, 0)
        }
        FeedState::RegistrationSuspect { events }
        | FeedState::RegistrationNotConverging { events } => (String::new(), 0, events, 0),
        FeedState::RegistrationMore { radars } => (String::new(), 0, 0, radars),
        _ => (String::new(), 0, 0, 0),
    };
    row.shown
        .replace("<name>", "ADSB")
        .replace("<age>", &age)
        .replace("<count>", &count.to_string())
        .replace("<notices>", &count.to_string())
        .replace("<events>", &events.to_string())
        .replace("<radars>", &radars.to_string())
}

// Derivation: a live feed draws nothing; every other state has exactly one row, in the order of
// the variants, and the line drawn for it with sample numbers is the row's text with those numbers.
// REQ: OA-DSP-064
#[test]
fn the_banner_line_of_every_feed_state_is_the_text_of_its_row() {
    let names: Vec<&str> = SAMPLES.iter().map(|s| variant(*s)).collect();
    let rows: Vec<&str> = FEED_NOTICES.iter().map(|r| r.state).collect();
    assert_eq!(names[0], "Live");
    assert_eq!(&names[1..], rows.as_slice());
    for state in SAMPLES {
        let mut b = text_new();
        feed_line(
            &mut b,
            &FeedStatus {
                name: name(),
                state,
            },
        );
        match FEED_NOTICES.iter().find(|r| r.state == variant(state)) {
            None => assert_eq!(text_str(&b), "", "a live feed draws nothing"),
            Some(row) => {
                assert_eq!(text_str(&b), filled(row, state), "{}", row.state);
                assert!(row.req.starts_with("OA-"));
            }
        }
    }
}

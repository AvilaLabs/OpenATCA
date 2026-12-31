//! The presentation frame the runtime publishes (row w2-73, step 1a).
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::runtime::regional_step;
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use crate::ReceiptBatch;
use oa_display_interface as dif;

const SEED: u64 = 20_261_201;

/// Steps `seconds` of the dense synthetic load, the first of them at `from`.
fn run(render: bool, aircraft: usize, seconds: u32) -> (RegionalRuntime, Vec<RegionalFrame>) {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft,
        variant: LoadVariant::Dense,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(render), false).expect("runtime");
    let mut frames = Vec::new();
    for second in 1..=seconds {
        let frame = regional_step(&mut runtime, &load.batch(second).expect("batch")).expect("step");
        frames.push(frame);
        let (decoded, info) = dif::decode(runtime.presentation_bytes()).expect("decodes");
        assert_eq!(info.digest, runtime.presentation_digest());
        assert_eq!(decoded.header.sequence, frames.last().unwrap().sequence);
    }
    (runtime, frames)
}

/// The number of the message of `messages.toml` whose text is exactly `text`.
fn number_of(table: &MessageTable, text: &str) -> u16 {
    let at = table
        .rows
        .iter()
        .find(|&&(_, start, len)| table.message(start, len) == text)
        .map(|row| row.0);
    at.expect("the text is a message of the table")
}

// REQ: OA-DIF-003
#[test]
fn a_text_has_a_message_number_only_by_exact_identity() {
    let table = MessageTable::parse(MESSAGES);
    assert_eq!(table.rows.len(), MESSAGES.matches("[[message]]").count());
    // A text equal to the message's text is that message.
    assert_eq!(table.number("ACCEPTED"), 1);
    let frozen = "PICTURE FROZEN, NO TRACK UPDATE - REPORT TO TECHNICIAN";
    assert_eq!(table.number(frozen), number_of(&table, frozen));
    // A text that only starts with a message, or only ends with one, is not that message: the
    // message numbered for the leading words is not the number of a longer line.
    assert_eq!(table.number("ACCEPTEDLY"), 0);
    assert_eq!(table.number("ACCEPTED 2"), 0);
    assert_eq!(table.number("WARN"), 0);
    assert_eq!(table.number(""), 0);
    // The table holds the frozen line with its age as a template: the age fits, and with no age
    // the line is not that message.
    assert_eq!(
        table.number("PICTURE FROZEN - REPORT TO TECHNICIAN, AGE 12.0S"),
        84
    );
    assert_eq!(
        table.number("PICTURE FROZEN - REPORT TO TECHNICIAN, AGE "),
        0
    );
    // A text that fits a message's template, each placeholder one or more characters, is that
    // message; with nothing where a placeholder stands it is not.
    let template = number_of(&table, "NOT SENDABLE: {}");
    // The three forms of the restart notice are one message.
    for absent in ["12.3", "UP TO 12.3", "UNKNOWN"] {
        let text = format!("ENGINE RESTARTED - PICTURE ABSENT {absent} S - REPORT TO TECHNICIAN");
        assert_eq!(table.number(&text), 700, "{text}");
    }
    assert_eq!(table.number("NOT SENDABLE: queue full"), template);
    assert_eq!(table.number("NOT SENDABLE: x"), template);
    assert_eq!(table.number("NOT SENDABLE: "), 0);
    // The lines of the banner, whose variable parts are placeholders of their rows.
    for (text, number) in [
        ("FEED ADAPT NO MESSAGE SEEN - REPORT TO TECHNICIAN", 70),
        ("FEED TRACK LOST - REPORT TO TECHNICIAN, AGE 30.1S", 68),
        ("MSAW UNAVAILABLE: NEVER REPORTED - REPORT TO TECHNICIAN, AGE --", 77),
        (
            "CONFLICT ALERT DEGRADED: DEVELOPMENT SETTINGS - REPORT TO TECHNICIAN, WHOLE, COUNT 0, AGE 0S",
            76,
        ),
        ("NOT PROVIDED - REPORT TO TECHNICIAN: AREA PROXIMITY, APPROACH PATH", 97),
        ("DATA BLOCK +2410 NOT PLACED", 551),
        ("DATA BLOCK +5 DECLUTTERED", 552),
        ("ADV  SYN00102/SYN00956", 553),
        ("CAUT SYN00055/SYN01435? OFF MAP", 554),
        ("WARN SYN00121/SYN01215?", 555),
        ("UAL123 CAUTION", 556),
        ("UAL123 WARNING? NO POSITION", 557),
    ] {
        assert_eq!(table.number(text), number, "{text}");
    }
    let two = number_of(&table, "HOLD LIST NOT SHOWN: {}");
    assert_eq!(table.number("HOLD LIST NOT SHOWN: SECTOR PLAN"), two);
    assert_eq!(table.number("HOLD LIST NOT SHOWN:"), 0);
}

// REQ: OA-DIF-003
#[test]
fn the_template_rule_is_exact_at_its_edges() {
    assert!(fits("a {} b", "a x b"));
    assert!(fits("a {} b", "a xyz b"));
    assert!(!fits("a {} b", "a  b"));
    assert!(!fits("a {} b", "a x b!"));
    assert!(!fits("a {} b", "!a x b"));
    assert!(fits("{} of {} done", "3 of 4 done"));
    assert!(!fits("{} of {} done", "3 of  done"));
    assert!(!fits("{} of {} done", "3 off 4 done"));
    // A template with next to nothing of its own words fits no text.
    assert!(!fits("{}", "anything"));
    assert!(!fits("{}x{}", "axb"));
    // A placeholder written with a question mark may be empty.
    assert!(fits("{a} CAUTION{t?}", "AB12 CAUTION"));
    assert!(fits("{a} CAUTION{t?}", "AB12 CAUTION? OFF MAP"));
    assert!(!fits("{a} CAUTION{t?}", " CAUTION"));
    assert!(!fits("{a} CAUTION{t}", "AB12 CAUTION"));
    assert!(fits("exact", "exact"));
    assert!(!fits("exact", "exact "));
}

/// The texts of a frame that carry no message number, over the alerts, statuses, lists and
/// entries.
fn unnumbered(frame: &PresentationFrame, out: &mut std::collections::BTreeSet<String>) {
    let texts = frame
        .alerts
        .iter()
        .map(|a| (a.msg, a.text, "alert"))
        .chain(frame.statuses.iter().map(|s| (s.msg, s.text, "status")))
        .chain(frame.lists.iter().map(|l| (l.msg, l.text, "list")))
        .chain(frame.entries.iter().map(|e| (e.msg, e.text, "entry")));
    for (msg, text, kind) in texts {
        if msg == 0 && !text.is_empty() {
            out.insert(format!("{kind}: {}", text.as_str()));
        }
    }
    // The conflict and terrain rows are the engine's own words with identities in them: one
    // entry for each grade word and tag, not one for each pair.
    out.retain(|t| !t.starts_with("alert: "));
    for a in &frame.alerts {
        if a.msg == 0 && !a.text.is_empty() {
            let word = a.text.as_str().split_whitespace().next().unwrap_or("");
            let tag = a
                .text
                .as_str()
                .rsplit_once(' ')
                .map_or("", |(_, tail)| tail);
            let tag = tag
                .strip_prefix("OFF")
                .or_else(|| tag.strip_prefix("NO"))
                .or_else(|| tag.strip_prefix("SUPPRESSED"))
                .map_or("", |_| " (with a place or suppressed tag)");
            out.insert(format!(
                "alert, net {} row: {word} <identity>[/<identity>][?]{tag}",
                a.net
            ));
        }
    }
}

// REQ: OA-DIF-003
#[test]
fn the_texts_sent_without_a_number_over_the_synthetic_load_are_listed() {
    let mut zero = std::collections::BTreeSet::new();
    let (drawn, _) = run(true, 2500, 25);
    unnumbered(drawn.presentation_frame().unwrap(), &mut zero);
    let (silent, _) = run(false, 300, 8);
    unnumbered(silent.presentation_frame().unwrap(), &mut zero);
    // A picture that stopped updating, and the console's entries.
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 30,
        variant: LoadVariant::Dense,
    });
    let mut stopped =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(false), false).expect("runtime");
    for second in 1..=4 {
        regional_step(&mut stopped, &load.batch(second).unwrap()).unwrap();
    }
    let mut tick = crate::runtime::regional_clock_tick(&load.batch(4).unwrap());
    tick.receipt_ns += 30 * 1_000_000_000;
    regional_step(&mut stopped, &tick).unwrap();
    unnumbered(stopped.presentation_frame().unwrap(), &mut zero);
    println!("TEXTS SENT WITH MESSAGE NUMBER 0:");
    for text in &zero {
        println!("  {text}");
    }
    // Every numbered text is exactly the text of its message or fits its template.
    let table = MessageTable::parse(MESSAGES);
    let frame = drawn.presentation_frame().unwrap();
    for status in &frame.statuses {
        assert_eq!(status.msg, table.number(status.text.as_str()));
    }
    for alert in &frame.alerts {
        assert_eq!(alert.msg, table.number(alert.text.as_str()));
    }
    // The conflict list rows are rows of the table by their grade word.
    assert!(!zero.iter().any(|t| t.starts_with("alert, net 0 row")));
}

// REQ: OA-DIF-001
#[test]
fn each_update_publishes_a_frame_that_decodes_to_the_update() {
    let (runtime, frames) = run(false, 60, 6);
    let last = frames.last().unwrap();
    let frame = runtime.presentation_frame().expect("a frame");
    assert_eq!(frame.header.engine_time_ns, last.surveillance.time_ns);
    assert_eq!(frame.header.sequence, last.sequence);
    assert_eq!(frame.header.adaptation, runtime.adaptation_sha256);
    // The tracks, then the first reports of aircraft not yet confirmed.
    let confirmed = last.surveillance.tracks.len();
    assert!(frame.tracks.len() >= confirmed);
    assert!(frame
        .tracks
        .iter()
        .skip(confirmed)
        .all(|t| t.doubt & dif::DOUBT_FIRST_REPORT != 0));
    assert!(!frame.tracks.is_empty());
    for (record, track) in frame.tracks.iter().zip(&last.surveillance.tracks) {
        assert_eq!(record.key, track.address);
        assert_eq!((record.lat_e7, record.lon_e7), (track.lat_e7, track.lon_e7));
    }
    // The bytes are the frame, and the digest in the header is that of the bytes.
    let bytes = runtime.presentation_bytes();
    assert_eq!(dif::decode(bytes).unwrap().0, *frame);
    assert_eq!(
        dif::frame_digest(bytes),
        Some(runtime.presentation_digest())
    );
    assert_eq!(runtime.presentation_clipped_texts(), 0);
}

// REQ: OA-DIF-005
#[test]
fn the_alert_order_grade_text_and_marks_are_the_scopes_list_and_marks() {
    // The dense load puts aircraft in conflict. The runtime that draws the list and the one that
    // does not publish the same alerts in the same order, by the same function.
    let (drawn, frames) = run(true, 2500, 25);
    let (silent, _) = run(false, 2500, 25);
    let conflicts = |r: &RegionalRuntime| -> Vec<(u32, u32, u8, String)> {
        r.presentation_frame()
            .unwrap()
            .alerts
            .iter()
            .filter(|a| a.net == dif::NET_CONFLICT_ALERT)
            .map(|a| (a.key_a, a.key_b, a.grade, a.text.as_str().to_owned()))
            .collect()
    };
    let published = conflicts(&drawn);
    assert!(!published.is_empty(), "the load makes a conflict alert");
    assert_eq!(published, conflicts(&silent));
    // The list order is the written order: the higher grade first, then the sooner loss.
    let open = &frames.last().unwrap().surveillance.ca_open;
    let mut expected = open.clone();
    expected.sort_by(oa_ca::grade::list_order_cmp);
    let keys: Vec<(u32, u32)> = published.iter().map(|(a, b, _, _)| (*a, *b)).collect();
    let expected_keys: Vec<(u32, u32)> = expected
        .iter()
        .filter(|alert| alert.flags & oa_ca::AF_SUPPRESSED == 0)
        .map(|alert| (alert.addr_a, alert.addr_b))
        .collect();
    assert_eq!(keys, expected_keys);
    for alert in &expected {
        let row = drawn
            .presentation_frame()
            .unwrap()
            .alerts
            .iter()
            .find(|a| a.key_a == alert.addr_a && a.key_b == alert.addr_b)
            .expect("published");
        assert_eq!(row.grade, oa_ca::grade::grade_now(alert).rank());
        assert!(row
            .text
            .as_str()
            .starts_with(oa_ca::grade::grade_now(alert).word()));
        assert_eq!(row.flags, dif::FLAG_REQUIRED);
        // The aircraft the alert marks are the ones the scope's block marks tag.
        assert_eq!((row.mark_a, row.mark_b), (alert.addr_a, alert.addr_b));
    }
    for (rank, row) in drawn
        .presentation_frame()
        .unwrap()
        .alerts
        .iter()
        .enumerate()
    {
        assert_eq!(usize::from(row.rank), rank);
    }
}

// REQ: OA-DIF-004
#[test]
fn a_picture_not_updated_for_the_frozen_limit_is_a_required_frozen_status() {
    use oa_display::core::safety::data_age_alert;
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 30,
        variant: LoadVariant::Dense,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(false), false).expect("runtime");
    let mut last = None;
    for second in 1..=4 {
        last = Some(regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap());
    }
    let fresh = runtime.presentation_frame().unwrap();
    assert!(fresh.statuses.iter().all(|s| s.kind != dif::STATUS_FROZEN));
    // A clock tick far past the limit: no track update since.
    let mut tick = crate::runtime::regional_clock_tick(&load.batch(4).unwrap());
    tick.receipt_ns += 30 * 1_000_000_000;
    let frame = regional_step(&mut runtime, &tick).unwrap();
    let published = runtime.presentation_frame().unwrap();
    let frozen: Vec<_> = published
        .statuses
        .iter()
        .filter(|s| s.kind == dif::STATUS_FROZEN)
        .collect();
    assert_eq!(frozen.len(), 1);
    assert_eq!(frozen[0].flags, dif::FLAG_REQUIRED);
    assert_eq!(frozen[0].next_step, dif::STEP_REPORT_TO_TECHNICIAN);
    // The age is the template's placeholder: MSG-084.
    assert_eq!(frozen[0].msg, 84);
    assert!(frozen[0].text.as_str().starts_with("PICTURE FROZEN"));
    // The same decision as the data-age colour on the scope.
    let (newest, limit) = (
        last.unwrap().surveillance.time_ns,
        crate::surveillance::DEFAULT_FROZEN_LIMIT_NS,
    );
    assert!(data_age_alert(
        Some(newest),
        frame.surveillance.time_ns,
        limit
    ));
    // The statuses stand in the engine's ranking: rank is the place.
    for (rank, s) in published.statuses.iter().enumerate() {
        assert_eq!(usize::from(s.rank), rank);
    }
}

// REQ: OA-DIF-038
#[test]
fn only_a_lost_flight_feed_is_a_loss_of_flight_data() {
    use oa_display::core::safety::{FeedState, FeedStatus, FEED_NAME_BYTES};
    let feed = |name: &[u8; FEED_NAME_BYTES], state| FeedStatus { name: *name, state };
    let names = [
        b"TRACK\0\0\0",
        b"FLIGHT\0\0",
        b"ROUTE\0\0\0",
        b"WEATHER\0",
        b"ADAPT\0\0\0",
    ];
    let with = |flight: FeedState| -> Vec<FeedStatus> {
        names
            .iter()
            .map(|name| {
                feed(
                    name,
                    if *name == b"FLIGHT\0\0" {
                        flight
                    } else {
                        FeedState::Lost { age_ms: 9_000 }
                    },
                )
            })
            .collect()
    };
    // The feed's loss, by silence, by its own word and by the transport, is one at its own place.
    for lost in [
        FeedState::Lost { age_ms: 0 },
        FeedState::Lost { age_ms: u32::MAX },
        FeedState::LostAgeOverflow,
        FeedState::Disconnected,
    ] {
        assert_eq!(flight_data_lost(&with(lost)), Some(1), "{lost:?}");
    }
    // Everything short of a loss, or other than a loss, is not (the other feeds are lost here and
    // do not count).
    for other in [
        FeedState::Live,
        FeedState::Slow { age_ms: 4_999 },
        FeedState::SlowAgeOverflow,
        FeedState::NoMessageSeen,
        FeedState::RejectedInput { count: 3 },
        FeedState::ClockMismatch,
        FeedState::CoverageLimited,
        FeedState::InvalidHealth,
    ] {
        assert_eq!(flight_data_lost(&with(other)), None, "{other:?}");
    }
    // A list with no flight feed has no loss of it, and the place is the feed's, not a constant.
    assert_eq!(flight_data_lost(&[]), None);
    let reordered = [
        feed(b"ROUTE\0\0\0", FeedState::Live),
        feed(b"FLIGHT\0\0", FeedState::Lost { age_ms: 6_000 }),
    ];
    assert_eq!(flight_data_lost(&reordered), Some(1));
    assert_eq!(flight_data_lost(&reordered[..1]), None);
    let first = [feed(b"FLIGHT\0\0", FeedState::Disconnected)];
    assert_eq!(flight_data_lost(&first), Some(0));
}

// REQ: OA-DIF-037, OA-DIF-040
#[test]
fn a_radar_that_loses_its_north_markers_is_a_lost_feed_named_by_its_site_until_they_return() {
    use crate::radar_input::{parse_sites, SensorFeed, SITES_HEADER};
    use crate::runtime::{regional_accept_report, regional_display_report, regional_set_radar};
    let sites = parse_sites(
        format!("{SITES_HEADER}\n1\t0\tordrdr\t40.5\t-87.8\t30.0\t5\t200\t0.0\t0.0\n").as_bytes(),
    )
    .expect("sites");
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 20,
        variant: LoadVariant::Dense,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).expect("runtime");
    let mut at = |second: u32, feed: SensorFeed, marker: Option<i64>| {
        let now = i64::from(second) * 1_000_000_000;
        regional_set_radar(&mut runtime, &sites, &[], &[feed], &[marker], now);
        regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap();
        let frame = runtime.presentation_frame().unwrap().clone();
        let report = regional_display_report(&mut runtime, 1, 5_000_000)
            .unwrap()
            .0
            .to_vec();
        let taken = regional_accept_report(&mut runtime, &report).unwrap();
        assert!(taken.on_time);
        assert_eq!(taken.not_presented.iter().sum::<u32>(), 0);
        (frame, dif::decode_report(&report).unwrap())
    };
    // The radar's markers come: nothing of it stands.
    for second in 1..=4 {
        let (frame, _) = at(
            second,
            SensorFeed::Up,
            Some(i64::from(second) * 1_000_000_000),
        );
        assert!(frame
            .statuses
            .iter()
            .all(|s| s.subject != 5 || s.kind != dif::STATUS_FEED));
    }
    // They stop after 4 s: the radar is lost when more than three of its 5 s scans have passed
    // (from 20 s), and its feed line has the age of its last marker. Until then it is not.
    for second in 5..20 {
        let (frame, _) = at(second, SensorFeed::Up, Some(4_000_000_000));
        assert!(frame
            .statuses
            .iter()
            .all(|s| s.subject != 5 || s.kind != dif::STATUS_FEED));
    }
    let (frame, report) = at(20, SensorFeed::Up, Some(4_000_000_000));
    let (place, status) = frame
        .statuses
        .iter()
        .enumerate()
        .find(|(_, s)| s.kind == dif::STATUS_FEED && s.subject == 5)
        .expect("the radar's feed status stands");
    assert_eq!(
        status.text.as_str(),
        "FEED ORDRDR LOST - REPORT TO TECHNICIAN, AGE 16.0S"
    );
    assert_eq!(
        (status.msg, status.flags, status.next_step),
        (68, dif::FLAG_REQUIRED, dif::STEP_REPORT_TO_TECHNICIAN)
    );
    assert!(report.items.iter().any(|i| {
        i.section == dif::ITEM_STATUS
            && usize::from(i.index) == place
            && i.outcome == dif::OUTCOME_PRESENTED
    }));
    // A radar not yet seen, or up, or degraded is not a lost feed.
    for (second, feed) in [
        (21, SensorFeed::Unseen),
        (22, SensorFeed::Degraded),
        (23, SensorFeed::Up),
    ] {
        let (frame, _) = at(second, feed, Some(10_000_000_000));
        assert!(frame
            .statuses
            .iter()
            .all(|s| s.subject != 5 || s.kind != dif::STATUS_FEED));
    }
}

// REQ: OA-DIF-004
#[test]
fn every_alert_and_status_is_required_except_the_isr_count() {
    let (runtime, _) = run(true, 2500, 25);
    let frame = runtime.presentation_frame().unwrap();
    // A conflict probe result is a planning aid and is not required (OA-DIF-014).
    assert!(frame
        .alerts
        .iter()
        .all(|a| if a.net == dif::NET_CONFLICT_PROBE {
            a.flags == 0
        } else {
            a.flags == dif::FLAG_REQUIRED
        }));
    assert!(frame
        .statuses
        .iter()
        .all(|s| s.flags == dif::FLAG_REQUIRED || s.kind == dif::STATUS_ISR));
}

// REQ: OA-DIF-005
#[test]
fn the_frozen_decision_of_the_banner_and_of_the_data_age_colour_are_one_function() {
    use oa_display::core::safety::{data_age_alert, picture_state, PictureState};
    let limit = 5_000_000_000;
    for (newest, now) in [
        (None, 10),
        (Some(100), 99),
        (Some(0), limit - 1),
        (Some(0), limit),
        (Some(0), limit + 1),
    ] {
        assert_eq!(
            data_age_alert(newest, now, limit),
            picture_state(newest, now, limit) != PictureState::Fresh
        );
    }
}

// REQ: OA-DIF-006
#[test]
fn a_track_states_only_what_the_engine_holds_and_marks_the_rest_not_provided() {
    let (drawn, _) = run(true, 300, 2);
    let frame = drawn.presentation_frame().unwrap();
    assert!(!frame.tracks.is_empty());
    let mut firsts = 0;
    for t in &frame.tracks {
        // The tracker keeps no per-track source set.
        assert_eq!(t.source_mix, dif::SOURCE_MIX_NOT_PROVIDED);
        // An assigned level is flight data: a track's altitude is reported or not provided.
        assert!(t.altitude_kind <= dif::ALT_REPORTED);
        // No altitude is no altitude, and no rate: never a zero.
        if t.altitude_kind == dif::ALT_UNKNOWN {
            assert_eq!(t.altitude_ft, dif::NO_ALTITUDE);
            assert_eq!(t.vertical_rate_fpm, dif::NOT_PROVIDED_I32);
        }
        // A drawn scope gave the scope's own flags.
        assert_eq!(t.doubt & dif::DOUBT_SCOPE_BITS_NOT_PROVIDED, 0);
        if t.doubt & dif::DOUBT_FIRST_REPORT != 0 {
            firsts += 1;
            assert_eq!(
                (t.east_mmps, t.north_mmps, t.vertical_rate_fpm, t.r95_mm),
                (
                    dif::NOT_PROVIDED_I32,
                    dif::NOT_PROVIDED_I32,
                    dif::NOT_PROVIDED_I32,
                    dif::R95_NOT_PROVIDED
                )
            );
            assert_eq!(t.altitude_kind, dif::ALT_UNKNOWN);
        }
    }
    assert!(
        firsts > 0,
        "the first seconds of the load hold first reports"
    );
    // A profile that draws no scope says the scope's bits were not made.
    let (silent, _) = run(false, 300, 3);
    let frame = silent.presentation_frame().unwrap();
    assert!(frame
        .tracks
        .iter()
        .filter(|t| t.doubt & dif::DOUBT_FIRST_REPORT == 0)
        .all(|t| t.doubt & dif::DOUBT_SCOPE_BITS_NOT_PROVIDED != 0));
}

// REQ: OA-DIF-006
#[test]
fn the_radius_cap_doubt_is_the_conflict_alerts_own_list() {
    let (runtime, _) = run(true, 2500, 25);
    let clamped: Vec<u32> = surv::surveillance_clamped(&runtime.surveillance).collect();
    let frame = runtime.presentation_frame().unwrap();
    for t in &frame.tracks {
        assert_eq!(
            t.doubt & dif::DOUBT_RCAP != 0,
            clamped.binary_search(&t.key).is_ok(),
            "track {}",
            t.key
        );
    }
}

// REQ: OA-DIF-004
#[test]
fn an_alert_is_ranked_within_its_own_net_and_no_order_across_nets_is_imposed() {
    let (runtime, _) = run(true, 2500, 25);
    let frame = runtime.presentation_frame().unwrap();
    let mut next = std::collections::BTreeMap::new();
    for a in &frame.alerts {
        let n = next.entry(a.net).or_insert(0u16);
        assert_eq!(a.rank, *n, "net {}", a.net);
        *n += 1;
    }
    assert!(next.contains_key(&dif::NET_CONFLICT_ALERT));
}

// REQ: OA-DIF-006
#[test]
fn a_list_the_profile_does_not_make_says_so_and_a_made_one_does_not() {
    let (drawn, _) = run(true, 300, 6);
    let coast = |r: &RegionalRuntime| -> Vec<u8> {
        r.presentation_frame()
            .unwrap()
            .lists
            .iter()
            .filter(|l| l.list == dif::LIST_COAST)
            .map(|l| l.state)
            .collect()
    };
    assert!(!coast(&drawn).contains(&dif::LIST_STATE_NOT_PROVIDED));
    let (silent, _) = run(false, 300, 6);
    assert_eq!(coast(&silent), vec![dif::LIST_STATE_NOT_PROVIDED]);
}

/// The number and state of each result in the last frame, in its order.
fn results(runtime: &RegionalRuntime) -> Vec<(u64, u8)> {
    let entries = &runtime.presentation_frame().unwrap().entries;
    let console = |entry: &&dif::EntryResult| entry.channel == dif::ENTRY_CHANNEL_CONSOLE;
    entries
        .iter()
        .filter(console)
        .map(|entry| (entry.entry_seq, entry.state))
        .collect()
}

// Derivation: a display that is not given a frame has the results of it from the next one. A result is in each
// frame of 10 s from its first, so in ten of one a second; the news of entry 7 in the frame of second 4 takes
// the place of what was said of it before and begins its own ten. A line that answers no request is said once.
// The newest news is last.
// REQ: OA-DIF-006, OA-DIF-011
#[test]
fn a_result_of_the_console_is_in_each_frame_for_ten_seconds_or_until_there_is_news_of_its_entry() {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 30,
        variant: LoadVariant::Dense,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(false), false).expect("runtime");
    regional_step(&mut runtime, &load.batch(1).unwrap()).unwrap();
    let late = "COMMAND 7 RECORDING LATE, OVER 10 S, NOT ACCEPTED";
    runtime.bind_display_seq(7, 7);
    runtime.bind_display_seq(8, 8);
    runtime.note_console_entry(7, dif::ENTRY_RECORDING_LATE, late);
    let failed = "COMMAND 8 NOT RECORDED, NOT ACCEPTED: LOG FAILED";
    runtime.note_console_entry(8, dif::ENTRY_NOT_RECORDED, failed);
    runtime.note_console_entry(9, dif::ENTRY_REFUSED, "a line no display asked about");
    let (seven, eight) = ((7, dif::ENTRY_RECORDING_LATE), (8, dif::ENTRY_NOT_RECORDED));
    let news = (7, dif::ENTRY_ACCEPTED);
    for second in 2..=14 {
        if second == 4 {
            runtime.note_console_entry(7, dif::ENTRY_ACCEPTED, "ACCEPTED");
        }
        regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap();
        let due = match second {
            2 => vec![seven, eight, (0, dif::ENTRY_REFUSED)],
            3 => vec![seven, eight],
            4..=11 => vec![eight, news],
            12..=13 => vec![news],
            _ => vec![],
        };
        assert_eq!(results(&runtime), due, "second {second}");
        if second == 3 {
            let entries = &runtime.presentation_frame().unwrap().entries;
            assert_eq!(entries[0].text.as_str(), late);
        }
    }
}

// Derivation: 40 results and then 40 more, where a frame has room for 64: the new ones are all there, behind
// the newest 24 of those before.
// REQ: OA-DIF-011
#[test]
fn new_results_have_the_room_of_a_frame_before_those_said_already() {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 30,
        variant: LoadVariant::Dense,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(false), false).expect("runtime");
    regional_step(&mut runtime, &load.batch(1).unwrap()).unwrap();
    for (second, numbers) in [(2, 1..=40), (3, 41..=80)] {
        for number in numbers {
            runtime.bind_display_seq(number, number);
            runtime.note_console_entry(number, dif::ENTRY_ACCEPTED, "ACCEPTED");
        }
        regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap();
    }
    let shown: Vec<u64> = results(&runtime).iter().map(|result| result.0).collect();
    assert_eq!(shown, (17..=80).collect::<Vec<u64>>());
}

// Derivation: 100 answers of the engine before do not fit the 64 results of a frame. The new result comes first,
// 63 of the old follow, and the next frame begins with the 64th, so both frames together have all 100. Ten
// seconds after the first frame that had them there are none. A number no request has is 0.
// REQ: OA-REG-139
#[test]
fn the_answers_of_the_engine_before_take_the_room_the_new_results_leave_for_ten_seconds() {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 30,
        variant: LoadVariant::Dense,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(false), false).expect("runtime");
    regional_step(&mut runtime, &load.batch(1).unwrap()).unwrap();
    let answer = |seq| crate::switch_answers::Answer {
        seq,
        state: dif::ENTRY_ACCEPTED,
        text: "ACCEPTED".into(),
        waits: None,
    };
    runtime.carry_answers((1_000..1_100).map(answer).collect());
    let mut given = std::collections::BTreeSet::new();
    let mut counts = Vec::new();
    runtime.note_console_entry(9, dif::ENTRY_REFUSED, "a line no display asked about");
    for second in 2..=13 {
        regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap();
        let entries = &runtime.presentation_frame().unwrap().entries;
        if second == 2 {
            assert_eq!(entries[0].entry_seq, 0);
            assert_eq!(entries[1].entry_seq, 1_000);
        }
        if second <= 3 {
            given.extend(entries.iter().map(|it| it.entry_seq).filter(|it| *it > 0));
        }
        counts.push(entries.len());
    }
    assert_eq!(given.len(), 100);
    assert_eq!(counts, [64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 0, 0]);
}

// REQ: OA-DIF-006
#[test]
fn an_alert_with_no_start_of_its_own_keeps_the_time_of_the_first_frame_that_published_it() {
    let mut book = StartBook::new();
    book.begin();
    assert_eq!(book.start(2, 10, 20, 0, 1_000), 1_000);
    assert_eq!(book.start(2, 11, 20, 0, 1_000), 1_000);
    book.finish();
    book.begin();
    // Next frame: the first alert is still open, the second is gone and a third is new.
    assert_eq!(book.start(2, 10, 20, 0, 2_000), 1_000);
    assert_eq!(book.start(2, 12, 20, 0, 2_000), 2_000);
    book.finish();
    book.begin();
    // An alert that was gone for a frame starts again.
    assert_eq!(book.start(2, 11, 20, 0, 3_000), 3_000);
    assert_eq!(book.start(2, 10, 20, 0, 3_000), 1_000);
    // A different third key is a different alert.
    assert_eq!(book.start(2, 10, 20, 5, 3_000), 3_000);
}

/// The cost of one assembly on the synthetic load, against the cost of the whole update. Run with
/// `--ignored --nocapture` in release; it prints, it asserts only that a frame is made.
#[test]
#[ignore = "timing report"]
fn assembly_cost_against_the_update() {
    for aircraft in [500, 2500] {
        let load = ScaleLoad::new(LoadSpec {
            seed: SEED,
            aircraft,
            variant: LoadVariant::Dense,
        });
        let mut runtime =
            new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).expect("runtime");
        let (mut step_ns, mut assemble_ns, mut bytes, mut n) = (0u128, 0u128, 0usize, 0u128);
        for second in 1..=60u32 {
            let batch = load.batch(second).expect("batch");
            let at = std::time::Instant::now();
            let frame = regional_step(&mut runtime, &batch).expect("step");
            let took = at.elapsed().as_nanos();
            let at = std::time::Instant::now();
            runtime.assemble_presentation(&frame).expect("assembles");
            let again = at.elapsed().as_nanos();
            if second > 20 {
                step_ns += took;
                assemble_ns += again;
                bytes = runtime.presentation_bytes().len();
                n += 1;
            }
        }
        println!(
            "aircraft {aircraft}: update {} us (includes one assembly), extra assembly {} us, frame {bytes} bytes",
            step_ns / n / 1000,
            assemble_ns / n / 1000
        );
    }
}

/// A presentation with room for a few tracks, and the frames' alerts made from `states`.
fn emergency_frame(
    p: &mut Presentation,
    now: i64,
    states: &[(u32, Emergency, Emergency)],
) -> Vec<dif::AlertRecord> {
    p.frame.alerts.clear();
    p.starts.begin();
    p.emergencies.clear();
    for &(address, code, adsb) in states {
        if let Some(state) = emergency_alerts::state_of(code, adsb) {
            p.emergencies.push(EmergencyRow {
                key: address,
                state,
                held: code,
                flags: 0,
            });
        }
    }
    emergency_rows(p, &surv::CaNames::default(), &Default::default(), now);
    p.starts.finish();
    p.frame.alerts.clone()
}

// Derivation: one alert for each track that states an emergency, in address order, on the emergency
// net, identified by the aircraft and the emergency's code, with no grade, unacknowledged and
// required, marking its aircraft, the sources in `state`, the engine's own words as a numbered
// message. Its start is the first frame it was published in and holds while it stands; a change of
// code is a new alert with a new start; a track whose state returns to none has no alert.
// REQ: OA-CA-086
#[test]
fn an_emergency_alert_is_one_aircrafts_with_its_codes_words_and_a_start_that_holds() {
    use Emergency::{General, Hijack, None as Ordinary, RadioFailure, UasLostLink};
    let mut p = Presentation::new(8, 8, 64, 0, [0; 32]);
    let t0 = 1_800_000_000_000_000_000_i64;
    let a = emergency_frame(
        &mut p,
        t0,
        &[
            (0xABCDEF, General, Ordinary),
            (0x000010, UasLostLink, Ordinary),
            (0x000020, Ordinary, Ordinary),
            (0x000030, RadioFailure, Ordinary),
            (0x000040, Ordinary, Hijack),
        ],
    );
    let key = |a: &dif::AlertRecord| (a.key_a, a.key_b, a.state);
    assert_eq!(
        a.iter().map(key).collect::<Vec<_>>(),
        [
            (0x10, 0o7400, 1),
            (0x30, 0o7600, 1),
            (0x40, 0o7500, 2),
            (0xABCDEF, 0o7700, 1)
        ]
    );
    let texts: Vec<&str> = a.iter().map(|x| x.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "000010 UAS LOST LINK 7400",
            "000030 RADIO FAILURE 7600",
            "000040 HIJACK ADS-B",
            "ABCDEF EMERGENCY 7700"
        ]
    );
    for x in &a {
        assert_eq!(x.net, dif::NET_EMERGENCY_CODE);
        assert_eq!(
            (x.grade, x.ack, x.flags),
            (0, dif::ACK_UNACKNOWLEDGED, dif::FLAG_REQUIRED)
        );
        assert_eq!((x.mark_a, x.start_ns), (x.key_a, t0));
        assert_ne!(x.msg, 0, "{}", x.text.as_str());
    }
    // The next frame: the same alerts keep their start; 7700 becomes 7500 (a new alert, a new
    // start); the radio failure ends.
    let t1 = t0 + 1_000_000_000;
    let b = emergency_frame(
        &mut p,
        t1,
        &[
            (0xABCDEF, Hijack, Ordinary),
            (0x000010, UasLostLink, Ordinary),
            (0x000040, Ordinary, Hijack),
        ],
    );
    assert_eq!(
        b.iter()
            .map(|x| (x.key_a, x.key_b, x.start_ns))
            .collect::<Vec<_>>(),
        [
            (0x10, 0o7400, t0),
            (0x40, 0o7500, t0),
            (0xABCDEF, 0o7500, t1)
        ]
    );
    // The code and the status say the same emergency: one alert, both sources, the code's words.
    let c = emergency_frame(&mut p, t1 + 1_000_000_000, &[(0x50, General, General)]);
    assert_eq!(
        (c.len(), c[0].state, c[0].text.as_str()),
        (1, 3, "000050 EMERGENCY 7700")
    );
}

// REQ: OA-DIF-052
#[test]
fn each_text_of_the_status_is_a_numbered_message_and_no_other() {
    let table = MessageTable::parse(MESSAGES);
    for (text, number) in [
        ("ON BATTERY 90 MIN, SHED: STATS VIEW ADSB QUAR PROBE", 743),
        ("ON BATTERY 1 MIN, SHED: STATS", 743),
        ("ON BATTERY, RUNTIME UNKNOWN, SHED: STATS VIEW", 744),
        ("SHED: STATS", 745),
        ("SHED: STATS VIEW ADSB QUAR PROBE", 745),
        (
            "ON BATTERY, UNDER 1 MIN, SHED: STATS VIEW ADSB QUAR PROBE",
            746,
        ),
    ] {
        assert_eq!(table.number(text), number, "{text}");
    }
}

// REQ: OA-DSP-196
#[test]
fn the_training_text_is_a_numbered_message_and_no_other_text_is() {
    let table = MessageTable::parse(MESSAGES);
    assert_eq!(table.number("TRAINING"), 763);
    assert_eq!(table.number("TRAINING "), 0);
    assert_eq!(table.number("TRAINING 1"), 0);
    assert_eq!(table.number("training"), 0);
    assert_eq!(table.number(crate::training::TRAINING_TEXT), 763);
    // The refusals have numbers of their own, with the name as their template's field.
    assert_eq!(
        table.number("TRAINING REFUSES LIVE INPUT: --input a.tsv"),
        759
    );
    assert_eq!(
        table.number("TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: bundle export"),
        760
    );
    assert_eq!(
        table.number("TRAINING REFUSES A LIVE NODE LINK: spare"),
        761
    );
    assert_eq!(
        table.number("A LIVE SESSION REFUSES SIMULATED INPUT: --input a.tsv"),
        762
    );
    assert_eq!(
        table.number("TRAINING ENTRY IN A LIVE SESSION: HEADING"),
        764
    );
}

/// The records of a served frame at the engine's own table caps, the sounds of every alert that has one
/// ending as as many start. The probe's alerts are not here: no cap on them is under the limit.
fn at_the_table_caps() -> usize {
    use crate::surveillance::{MAX_OFFLINE_TRACKS, SCALE_OPEN_ALERTS};
    let tracks = MAX_OFFLINE_TRACKS;
    let flights = crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS;
    let marked = dif::EMERGENCIES_MAX;
    // Conflict and terrain alerts, emergency codes, unrecognized emergencies and two rows a mark.
    let sounding = SCALE_OPEN_ALERTS
        + crate::msaw_bridge::MAX_REGIONAL_MSAW_OPEN
        + crate::mci_session::MAX_ALERTS
        + tracks
        + 3 * marked;
    let alerts = sounding
        // Level bust and route conformance: one of each a track.
        + 2 * tracks
        + oa_runway::final_monitor::MAX_TRACKS
        + crate::wake_session::MAX_CUES
        + crate::crda_session::MAX_GHOSTS;
    // A special use area file of its size limit holds fewer areas and corners than it has bytes.
    let sua = crate::sua::MAX_FILE_BYTES / 16;
    let lists = 2 + sua + 2 * oa_hold::MAX_HOLDS + oa_sector_plan::MAX_SECTORS + 2;
    let lists = lists + oa_flight::PO_CAPACITY + 3 + 16;
    let overlays = dif::WX_CELLS_MAX
        + 2
        + sua
        + crate::interference::MAX_AREAS
        + crate::wake_session::MAX_CUES
        + crate::crda_session::MAX_GHOSTS
        + crate::track_control::MAX_COASTS
        + oa_sector_plan::MAX_SECTORS
        + OVERLAY_ROOM;
    let records = Capacity {
        tracks,
        flights,
        alerts,
        statuses: STATUS_ROOM + dif::INHIBIT_AREAS_MAX + 2 * marked,
        lists,
        entries: ENTRY_ROOM + 1,
        routes: flights,
        route_points: ROUTE_POINT_ROOM,
        trail_points: 0,
        inhibits: dif::INHIBIT_AREAS_MAX,
        overlays,
        overlay_points: dif::OVERLAY_POINTS_MAX + crate::interference::MAX_AREAS * 4 + 64,
        aural: 2 * sounding,
    };
    // The names of the altitude and route notices are a callsign or an address, one a track each.
    let name = dif::Overlay {
        text: Text::from_str_clipped("ABCD1234").0,
        ..dif::Overlay::default()
    };
    let grown = |frame: &PresentationFrame| {
        let mut bytes = Vec::new();
        dif::encode(frame, &mut bytes).unwrap();
        bytes.len()
    };
    let mut frame = PresentationFrame::default();
    let empty = grown(&frame);
    frame.overlays.push(name);
    let names = 2 * tracks * (grown(&frame) - empty);
    frame.overlays.clear();
    let long = |_| Text::from_str_clipped(&"X".repeat(dif::TEXT_MAX)).0;
    let text = dif::EmergencyText {
        text: long(()),
        ..dif::EmergencyText::default()
    };
    frame.emergencies.push(dif::EmergencyRecord {
        nature: text,
        wishes: text,
        ..dif::EmergencyRecord::default()
    });
    let emergencies = marked * (grown(&frame) - empty);
    // As many first reports again, each shorter than a track with its scope columns.
    frame.emergencies.clear();
    frame.tracks.push(dif::TrackRecord::default());
    let first_reports = tracks * (grown(&frame) - empty);
    records.max_encoded_len() + names + emergencies + first_reports
}

// REQ: OA-DIF-024
#[test]
fn a_frame_at_the_engines_table_caps_is_under_the_limit_of_the_stream() {
    let bytes = at_the_table_caps();
    println!("a frame at the table caps: {bytes} bytes");
    assert!(bytes <= dif::MAX_FRAME_BYTES, "{bytes}");
}

// Derivation: a display that reported once is waited on. Ten frames follow that are too long to be sent
// to it, and it is not said to be silent; the same ten at a length that is sent are.
// REQ: OA-DIF-024
#[test]
fn a_frame_that_no_display_was_sent_is_not_waited_on_for_a_report() {
    let after_ten_of = |length: usize| {
        let mut p = Presentation::new(4, 4, 0, 0, [0; 32]);
        p.frame.header.sequence = 1;
        p.digest = [1; 32];
        p.note_sent();
        let report = dif::PresentationReport::default();
        p.monitor.take(&report, 1, None, None, |_| None).unwrap();
        p.bytes.resize(length, 0);
        for n in 2..12u8 {
            p.frame.header.sequence = u64::from(n);
            p.digest = [n; 32];
            p.note_sent();
        }
        p.monitor.not_presenting()
    };
    assert!(!after_ten_of(dif::MAX_FRAME_BYTES + 1));
    assert!(after_ten_of(dif::MAX_FRAME_BYTES));
}

/// The turning aircraft of [`turning_batch`].
const TURNING: u32 = 0x00AB_C123;

/// One second of the feed: a report of an aircraft going north all along, so the feed stays live,
/// and, while it is heard, one of an aircraft at 100 m/s turning right from north at 3 degrees a
/// second.
fn turning_batch(second: u32, heard: bool) -> ReceiptBatch {
    const SPEED_MPS: f64 = 100.0;
    const RATE: f64 = 3.0 * core::f64::consts::PI / 180.0;
    const M_PER_E7: f64 = 0.011_132;
    let receipt_ns = i64::from(second) * 1_000_000_000;
    let mut route_text = crate::input::RouteTexts::new();
    let mut event = |address: u32, lat: f64, lon: f64, east: f64, north: f64| {
        let [lat, lon, east, north] = [lat, lon, east, north].map(oa_ieee::round);
        let line = format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{address}{second:03}\tSURVEILLANCE\t{:032X}\t{address:06X}\t\
             ZAU1\tPOS\t{lat}\t{lon}\t25000\t{east}\t{north}\t0\tCALLSIGN\tTEST1\tACCURACY\t10000\t\
             2000\t0\tOK",
            0
        );
        crate::input::parse_event_line_into(&line, &mut route_text).expect("row")
    };
    let angle = RATE * f64::from(second);
    let radius = SPEED_MPS / RATE;
    let east_m = radius * (1.0 - oa_math::cos(angle));
    let north_m = SPEED_MPS * f64::from(second);
    let straight = event(
        TURNING + 1,
        420_000_000.0 + north_m / M_PER_E7,
        -870_000_000.0,
        0.0,
        SPEED_MPS * 1000.0,
    );
    let turning = heard.then(|| {
        event(
            TURNING,
            410_000_000.0 + radius * oa_math::sin(angle) / M_PER_E7,
            -870_000_000.0 + east_m / (M_PER_E7 * 0.7547),
            SPEED_MPS * 1000.0 * oa_math::sin(angle),
            SPEED_MPS * 1000.0 * oa_math::cos(angle),
        )
    });
    ReceiptBatch {
        receipt_ns,
        source_clock_regressions: 0,
        events: turning.into_iter().chain([straight]).collect(),
        route_text,
    }
}

// REQ: OA-TRK-493
#[test]
fn a_coasting_turn_is_published_as_held_while_the_row_the_alerts_read_turns_on() {
    let view = centre_for(LoadVariant::Dense);
    let mut runtime = new_runtime(view, profile_for(false), false).expect("runtime");
    crate::runtime::regional_set_rules(&mut runtime, 14);
    let heading =
        |east: i32, north: i32| oa_math::atan2(f64::from(east), f64::from(north)).to_degrees();
    let turned = |from: f64, to: f64| (to - from + 540.0).rem_euclid(360.0) - 180.0;
    let mut last = 0.0;
    for second in 1..=36 {
        let frame =
            regional_step(&mut runtime, &turning_batch(second, second <= 30)).expect("step");
        if second < 30 {
            continue;
        }
        let row = *frame
            .surveillance
            .tracks
            .iter()
            .find(|track| track.address == TURNING)
            .expect("the turning aircraft's row");
        let shown = runtime.presentation_frame().unwrap();
        let shown = shown.tracks.iter().find(|track| track.key == TURNING);
        let shown = shown.expect("the turning aircraft in the frame");
        let published = runtime.shown_velocity_mmps(frame.surveillance.time_ns, &row);
        assert_eq!((shown.east_mmps, shown.north_mmps), published);
        if second == 30 {
            // Heard this second: what is published is the 90 degrees it reported, and the turn of the
            // second its velocity is old at most.
            let ahead = turned(90.0, heading(published.0, published.1));
            assert!((-0.1..4.0).contains(&ahead), "{ahead:.1}");
            last = heading(row.east_mmps, row.north_mmps);
        }
        if second == 36 {
            let held = turned(last, heading(shown.east_mmps, shown.north_mmps));
            let carried = turned(last, heading(row.east_mmps, row.north_mmps));
            assert!(held.abs() < 8.0, "{held:.1}");
            assert!(carried > 15.0, "{carried:.1}");
            // A replay of a log of rules 14, which published the row's own, says so (OA-REG-136).
            let said = crate::session_rules::changes_since(&runtime);
            assert_eq!(said[14], Some(crate::session_rules::TURN_HELD_CHANGED));
        }
    }
}

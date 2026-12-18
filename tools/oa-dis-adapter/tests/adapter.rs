//! The adapter reads the backup's DIS2 text and writes frames (OA-DIF-041). The stream here is
//! written by hand from `dissimilar/FORMAT.md`, line by line.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_dis_adapter::status;
use oa_dis_adapter::{encode, Adapter, AdapterError};
use oa_display_interface as dif;

const HEAD: &str = "DIS2 dis-thread 0.1.0\nC 1300000 300000 120000\n";

fn read(adapter: &mut Adapter, text: &str) -> Vec<dif::PresentationFrame> {
    text.lines()
        .filter_map(|l| adapter.line(l).expect("a good line"))
        .collect()
}

fn block(cycle_ms: i64, tracks: &[&str], pairs: &[&str], health: &str) -> String {
    let mut out = format!("B {cycle_ms}\n");
    for t in tracks {
        out += &format!("T {t}\n");
    }
    for p in pairs {
        out += &format!("P {p}\n");
    }
    out += &format!("H {health}\n");
    out += &format!("E {cycle_ms} {} {}\n", tracks.len(), pairs.len());
    out
}

const T1: &str = "a1256a 322985749 -863690996 450 -31398 8237 A 80";
const T2: &str = "a42323 336202700 -844123407 - -62762 0 C 180";
const T3: &str = "a68690 304501345 -878924678 872 -2581 -42208 G 440";

// REQ: OA-DIF-041
#[test]
fn a_block_is_a_frame_with_the_backups_tracks_and_alert_and_nothing_filled() {
    let mut adapter = Adapter::new();
    let text = HEAD.to_owned()
        + &block(
            1_796_914_802_000,
            &[T1, T2, T3],
            &["a1256a a42323 1796914799000 1796914802000 1 301000"],
            "status=ok ca_incomplete=0",
        );
    let frames = read(&mut adapter, &text);
    assert_eq!(frames.len(), 1);
    let f = &frames[0];
    assert_eq!(f.header.sequence, 1);
    assert_eq!(f.header.engine_time_ns, 1_796_914_802_000_000_000);
    assert_eq!(f.header.build_id, [0; 32]);
    assert_eq!(f.tracks.len(), 3);
    let t = &f.tracks[0];
    assert_eq!(
        (
            t.key,
            t.key_kind,
            t.lat_e7,
            t.lon_e7,
            t.altitude_ft,
            t.altitude_kind
        ),
        (
            0xA1256A,
            dif::KEY_ADDRESS,
            322_985_749,
            -863_690_996,
            450,
            dif::ALT_REPORTED
        )
    );
    assert_eq!(
        (t.east_mmps, t.north_mmps, t.meas_age_ms),
        (-31398, 8237, 80)
    );
    // What the backup cannot give is marked, never filled.
    assert_eq!(t.vertical_rate_fpm, dif::NOT_PROVIDED_I32);
    assert_eq!(t.r95_mm, dif::R95_NOT_PROVIDED);
    assert_eq!(t.source_mix, dif::SOURCE_MIX_NOT_PROVIDED);
    assert_eq!(
        (t.beacon_code, t.beacon_state),
        (dif::NO_BEACON_CODE, dif::BEACON_NONE)
    );
    assert_eq!(t.callsign, *b"        ");
    assert_ne!(t.doubt & dif::DOUBT_SCOPE_BITS_NOT_PROVIDED, 0);
    assert!(t.scope.is_none());
    // An altitude the backup does not have stays unknown; coasting and ground are the doubt bits.
    let coasting = &f.tracks[1];
    assert_eq!(
        (coasting.altitude_ft, coasting.altitude_kind),
        (dif::NO_ALTITUDE, dif::ALT_UNKNOWN)
    );
    assert_ne!(coasting.doubt & dif::DOUBT_COAST, 0);
    assert_ne!(f.tracks[2].doubt & dif::DOUBT_ON_GROUND, 0);
    // The one alert: the pair, with no grade and no margin, since the backup states neither.
    assert_eq!(f.alerts.len(), 1);
    let a = &f.alerts[0];
    assert_eq!(
        (a.net, a.key_a, a.key_b, a.grade),
        (dif::NET_CONFLICT_ALERT, 0xA1256A, 0xA42323, 0)
    );
    assert_eq!(a.margin, dif::NOT_PROVIDED_I32);
    assert_eq!(a.start_ns, 1_796_914_799_000_000_000);
    assert_eq!(a.flags, dif::FLAG_REQUIRED);
    assert_eq!(a.text.as_str(), "A1256A A42323");
    // No flight, route or entry, and every list says it is not provided.
    assert!(f.flights.is_empty() && f.routes.is_empty() && f.entries.is_empty());
    assert_eq!(f.lists.len(), 7);
    assert!(f
        .lists
        .iter()
        .all(|l| l.state == dif::LIST_STATE_NOT_PROVIDED));
    // The statuses: whose picture it is, and what it holds.
    let kinds: Vec<_> = f
        .statuses
        .iter()
        .map(|s| (s.kind, s.subject, s.msg))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (dif::STATUS_BACKUP_TRACKING, 0, status::BACKUP_TRACKING_MSG),
            (dif::STATUS_BACKUP_TRACKING, 1, status::BACKUP_PROVIDES_MSG),
        ]
    );
    assert_eq!(f.statuses[0].text.as_str(), status::BACKUP_TRACKING);
    assert_eq!(f.statuses[0].next_step, dif::STEP_REPORT_TO_TECHNICIAN);
    assert_eq!(f.statuses[1].next_step, dif::STEP_NONE);
    assert!(f.statuses.iter().all(|s| s.flags == dif::FLAG_REQUIRED));
    // It encodes and reads back to the same frame.
    let bytes = encode(f).unwrap();
    assert_eq!(&dif::decode(&bytes).unwrap().0, f);
}

// REQ: OA-DIF-041
#[test]
fn an_incomplete_alert_cycle_is_a_third_status_and_the_sequence_goes_on_from_the_main_engines() {
    let mut adapter = Adapter::after(40);
    let text = HEAD.to_owned()
        + &block(1_000, &[T1], &[], "status=ok ca_incomplete=0")
        + &block(2_000, &[T1], &[], "status=degraded ca_incomplete=1");
    let frames = read(&mut adapter, &text);
    assert_eq!(
        frames.iter().map(|f| f.header.sequence).collect::<Vec<_>>(),
        vec![41, 42]
    );
    assert_eq!(frames[0].statuses.len(), 2);
    let third = frames[1].statuses.get(2).expect("the third status");
    assert_eq!(
        (third.subject, third.msg, third.text.as_str()),
        (
            2,
            status::BACKUP_ALERT_INCOMPLETE_MSG,
            status::BACKUP_ALERT_INCOMPLETE
        )
    );
}

// REQ: OA-DIF-041
#[test]
fn a_stream_that_is_not_dis2_is_refused_and_a_block_that_does_not_agree_is_dropped() {
    let mut adapter = Adapter::new();
    assert!(matches!(
        adapter.line("DIS1 dis-thread 0.1.0"),
        Err(AdapterError::NotDis2(_))
    ));
    let mut adapter = Adapter::new();
    adapter.line("DIS2 dis-thread 0.1.0").unwrap();
    // An unknown kind of line, the heartbeat and the minima are skipped.
    for skipped in ["C 1 2 3", "K 5 6 7", "Q anything"] {
        assert_eq!(adapter.line(skipped), Ok(None));
    }
    // The end line counts two tracks and the block held one.
    adapter.line("B 1000").unwrap();
    adapter.line(&format!("T {T1}")).unwrap();
    assert_eq!(
        adapter.line("E 1000 2 0"),
        Err(AdapterError::BlockDisagrees { cycle_ms: 1000 })
    );
    // A malformed track drops its block, and the next block is taken.
    adapter.line("B 2000").unwrap();
    assert!(matches!(
        adapter.line("T zz 1 2"),
        Err(AdapterError::BadLine(_))
    ));
    assert_eq!(adapter.dropped(), 2);
    let next = read(&mut adapter, &block(3_000, &[T1], &[], "status=ok"));
    assert_eq!(next.len(), 1);
    // The stream's own end is told.
    adapter.line("Z 3000 end_of_input").unwrap();
    assert_eq!(adapter.ended(), Some("end_of_input"));
}

// REQ: OA-DIF-041
#[test]
fn the_texts_are_the_message_rows_and_are_in_the_handbook() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let table = std::fs::read_to_string(root.join("docs/operations/messages.toml")).unwrap();
    let handbook = std::fs::read_to_string(root.join("docs/operations/MESSAGES.md")).unwrap();
    for (msg, words) in [
        (status::BACKUP_TRACKING_MSG, status::BACKUP_TRACKING),
        (status::BACKUP_PROVIDES_MSG, status::BACKUP_PROVIDES),
        (
            status::BACKUP_ALERT_INCOMPLETE_MSG,
            status::BACKUP_ALERT_INCOMPLETE,
        ),
    ] {
        assert!(
            table.contains(&format!("id = \"MSG-{msg}\"\ntext = \"{words}\"")),
            "{words}"
        );
        assert!(
            handbook.contains(&format!("| MSG-{msg} | `{words}` |")),
            "{words}"
        );
    }
}

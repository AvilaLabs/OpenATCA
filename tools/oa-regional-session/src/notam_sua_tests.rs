#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::path::Path;
use std::time::{Duration, Instant};

use super::*;
use crate::input_log::{
    decode_input, encode_input, replay_log_with, Evidence, InputSide, LoggedSession,
};
use crate::input_log_file::FileLog;
use crate::input_log_recover::{resume_from_state, NewLog};
use crate::probe_cycle::SuaListState;
use crate::runtime::regional_sua_probe_list;
use crate::standby::{stand_by_from_state, LOG_FILE};
use crate::sua::{parse_id, SuaArea, SuaSet, SuaStatus};

/// 2030-03-05T10:00:00Z, when the made-up notices begin; they end at 18:30 the next day.
const START_S: i64 = 1_898_935_200;
const END_S: i64 = 1_899_052_200;

/// A made-up message of the feed's form: NOTAM `QQA Z0042/30` unless `extra` says otherwise.
fn message(number: u32, ntype: &str, text: &str, extra: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><message:AIXMBasicMessage xmlns:message="http://www.aixm.aero/schema/5.1/message" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:aixm="http://www.aixm.aero/schema/5.1" xmlns:event="http://www.aixm.aero/schema/5.1/event" xmlns:fnse="http://www.aixm.aero/schema/5.1/extensions/FAA/FNSE" gml:id="M1"><message:hasMember><event:Event gml:id="E1"><gml:identifier codeSpace="urn:uuid:">0a1b2c3d-0000-4000-8000-00000000e001</gml:identifier><event:timeSlice><event:EventTimeSlice gml:id="ET1"><gml:validTime><gml:TimePeriod gml:id="EP1"><gml:beginPosition>2030-03-05T10:00:00.000Z</gml:beginPosition><gml:endPosition>2030-03-06T18:30:00.000Z</gml:endPosition></gml:TimePeriod></gml:validTime><aixm:interpretation>BASELINE</aixm:interpretation><event:textNOTAM><event:NOTAM gml:id="N1"><event:series>Z</event:series><event:number>{number}</event:number><event:year>2030</event:year><event:type>{ntype}</event:type><event:issued>2030-03-05T09:00:00.000Z</event:issued><event:location>QQA</event:location><event:effectiveStart>203003051000</event:effectiveStart><event:effectiveEnd>203003061830</event:effectiveEnd><event:text>{text}</event:text>{extra}</event:NOTAM></event:textNOTAM></event:EventTimeSlice></event:timeSlice></event:Event></message:hasMember></message:AIXMBasicMessage>"#
    )
}

fn read(xml: &str) -> NotamFile {
    NotamFile::read(xml.as_bytes(), START_S).0
}

fn record(acts: Vec<Act>) -> NotamRecord {
    NotamRecord::File {
        size: 900,
        sha256: [5; 32],
        stored: true,
        received_s: START_S,
        found: NotamFile { acts, refused: 0 },
    }
}

fn id(name: &str) -> SuaId {
    parse_id(name).unwrap()
}

/// A run that carries the part-time area R-2501E, from the ground to 10,000 ft.
fn areas() -> SuaSet {
    let mut set = SuaSet::from_areas(vec![SuaArea {
        id: id("R-2501E"),
        name: "R-2501E".to_owned(),
        start: SuaStatus::Unknown,
        status: SuaStatus::Unknown,
        explicit: false,
        rings: vec![vec![
            (411_000_000, -871_000_000),
            (412_000_000, -871_000_000),
            (411_000_000, -869_000_000),
        ]],
        limits: None,
        volumes_left_out: 0,
        schedule: None,
        from_schedule: false,
        hold: None,
    }]);
    let limits = ((ALT_GROUND, false), (10_000, false));
    set.notam.limits.insert(id("R-2501E"), limits);
    set
}

const TO_3000: (Alt, Alt) = ((ALT_GROUND, false), (3000, false));
/// The same circle with a ceiling the probe can compare without terrain.
fn to_level() -> String {
    CIRCLE.replace("3000FT AGL", "17999FT")
}

const ACTIVE: &str = "AIRSPACE R2501E ACT SFC-3000FT";
/// An invented restriction: a circle, its center also given from a fix.
const CIRCLE: &str = "TEMPORARY FLIGHT RESTRICTIONS WI AN AREA DEFINED AS 5NM RADIUS OF \
410000N0870000W (QQQ090010) SFC-3000FT AGL";

/// The list's rows of the areas and the count of their outlines in the last frame served.
fn served(runtime: &RegionalRuntime) -> (Vec<String>, usize) {
    let frame = runtime.presentation_frame().unwrap();
    let rows = frame
        .lists
        .iter()
        .filter(|r| r.list == oa_display_interface::LIST_SUA);
    let rings = frame.overlays.iter();
    let rings = rings.filter(|o| o.kind == oa_display_interface::OVERLAY_SUA_RING);
    (
        rows.map(|r| r.text.as_str().to_owned()).collect(),
        rings.count(),
    )
}

/// Sets an area INACTIVE for unit 2 until long after, as a controller's command with EXPIRE does.
fn hold(runtime: &mut RegionalRuntime, name: &str, second: i64) {
    let set = crate::surveillance::surveillance_sua_mut(&mut runtime.surveillance).unwrap();
    let at = (START_S + second) * 1_000_000_000;
    set.set_held(&id(name), SuaStatus::Inactive, at, 2).unwrap();
    let area = set.areas.iter_mut().find(|a| a.id == id(name)).unwrap();
    area.hold = Some(SuaHold {
        until_ns: at + 36_000 * 1_000_000_000,
        principal: 2,
    });
}

fn take(set: &mut SuaSet, xml: &str) {
    set.take_notam(&record(read(xml).acts));
}

fn status(set: &SuaSet) -> SuaStatus {
    set.areas()[0].status
}

// REQ: OA-DSP-204
#[test]
fn the_one_wording_names_an_area_and_nothing_else_does() {
    for (text, name) in [
        ("AIRSPACE R2501E ACT SFC-3000FT", "R-2501E"),
        ("AIRSPACE W105A ACT SFC-FL500", "W-105A"),
        ("AIRSPACE R2204 HIGH ACT SFC-UNL", "R-2204 HIGH"),
        (
            "AIRSPACE FOX 3 HIGH MOA ACT 8000FT UP TO BUT NOT INCLUDING FL180",
            "FOX 3 HIGH MOA",
        ),
        (
            "AIRSPACE LGT OUT/NIGHT VISION GOGGLE TRAINING HART F MOA ACT 500FT AGL-9000FT",
            "HART F MOA",
        ),
    ] {
        let found = fixed_form(text).map(|f| f.0);
        assert_eq!(found.as_deref(), Some(name), "{text}");
    }
    let limits = fixed_form("AIRSPACE X MOA ACT 500FT AGL UP TO BUT NOT INCLUDING FL180");
    assert_eq!(limits.unwrap().1, ((500, true), (17_999, false)));
    for text in [
        "AIRSPACE R2501E AND R2501W ACT SFC-3000FT",
        "AIRSPACE R2501E ACT",
        "AIRSPACE R2501E ACT SFC-3000FT EXC 1000FT",
        "AIRSPACE R2501E NOT ACT SFC-3000FT",
        "AIRSPACE CLSD WI AREA",
    ] {
        assert_eq!(fixed_form(text), None, "{text}");
    }
}

// REQ: OA-DSP-204
#[test]
fn a_message_gives_its_number_times_and_name_or_none() {
    let notice = |name: Option<&str>, readable, limits, number: &str| Act::Notice {
        number: number.to_owned(),
        issued_s: START_S - 3600,
        name: name.map(str::to_owned),
        readable,
        limits,
        start_s: START_S,
        end_s: END_S,
        shape: None,
    };
    let area = Some("R-2501E");
    let active = read(&message(42, "N", &format!("{ACTIVE}."), ""));
    assert_eq!(active.acts, [notice(area, true, TO_3000, "QQA Z0042/30")]);
    // A temporary flight restriction's area is in free text: it has no name read.
    let tfr = read(&message(
        43,
        "N",
        "TEMPORARY FLIGHT RESTRICTIONS WI AN AREA",
        "",
    ));
    let none = Default::default();
    let mut unshaped = notice(None, true, none, "QQA Z0043/30");
    if let Act::Notice { shape, .. } = &mut unshaped {
        *shape = Some(Err(crate::notam_shape::Refused::Wording));
    }
    assert_eq!(tfr.acts, [unshaped]);
    // A schedule is not read, so the times are not.
    let scheduled = "<event:schedule>DLY 1000-1200</event:schedule>";
    let found = read(&message(44, "N", ACTIVE, scheduled));
    assert_eq!(found.acts, [notice(area, false, TO_3000, "QQA Z0044/30")]);
    // A notice about a runway is none of this.
    assert_eq!(read(&message(45, "N", "RWY 09/27 CLSD", "")).acts, []);
    let tower = "OBST TOWER LGT 1499.7FT (237.9FT AGL) U/S";
    assert_eq!(read(&message(45, "N", tower, "")).acts, []);
    // A cancel that names what it ends ends it at its start.
    let referred = "<event:referredSeries>Z</event:referredSeries><event:referredNumber>42</event:referredNumber><event:referredYear>2030</event:referredYear>";
    let cancel = read(&message(46, "C", "CNL", referred));
    let ends = Act::Ends {
        number: "QQA Z0042/30".to_owned(),
        at_s: START_S,
        airspace: true,
    };
    assert_eq!(cancel.acts, [ends]);
    let broken = NotamFile::read(b"<message", START_S);
    assert_eq!((broken.0.refused, broken.1), (1, false));
}

// REQ: OA-DSP-205
#[test]
fn a_notice_end_gives_back_what_held_unless_a_controller_has_entered_the_area() {
    use SuaStatus::{Active, Inactive, Unknown};
    let at = |second: i64| (START_S + second) * 1_000_000_000;
    let end = END_S - START_S;
    for (before, during, after) in [
        (None, None, Unknown),
        (Some(Active), None, Active),
        (None, Some(Active), Active),
        (None, Some(Inactive), Inactive),
        (Some(Active), Some(Inactive), Inactive),
    ] {
        let mut set = areas();
        let enter = |set: &mut SuaSet, status, second| {
            set.set_held(&id("R-2501E"), status, at(second), 1).unwrap();
        };
        if let Some(status) = before {
            enter(&mut set, status, -100);
        }
        take(&mut set, &message(42, "N", ACTIVE, ""));
        set.advance(at(-1));
        set.advance(at(0));
        assert_eq!(status(&set), Active);
        assert_eq!(set.notam.take_said(), ["SUA R-2501E NOW ACTIVE BY NOTAM"]);
        if let Some(status) = during {
            enter(&mut set, status, 30);
            set.advance(at(60));
            assert_eq!(self::status(&set), status);
        }
        set.advance(at(end));
        assert_eq!(self::status(&set), after, "{before:?} {during:?}");
    }
}

// REQ: OA-DSP-205
#[test]
fn a_cancel_and_an_older_version_hold_whatever_the_order_of_the_files() {
    let cancel = record(vec![Act::Ends {
        number: "QQA Z0042/30".to_owned(),
        at_s: START_S,
        airspace: true,
    }]);
    let mut set = areas();
    set.take_notam(&cancel);
    take(&mut set, &message(42, "N", ACTIVE, ""));
    set.advance(START_S * 1_000_000_000);
    assert_eq!(status(&set), SuaStatus::Unknown);
    // An older issue of a number does not undo the newer one.
    let older = message(43, "N", ACTIVE, "").replace("T09:00:00.000Z", "T08:00:00.000Z");
    let newer = message(43, "N", "TEMPORARY FLIGHT RESTRICTIONS", "");
    let mut set = areas();
    take(&mut set, &newer);
    take(&mut set, &older);
    set.advance(START_S * 1_000_000_000);
    assert_eq!(status(&set), SuaStatus::Unknown);
}

// REQ: OA-DSP-206
#[test]
fn the_strip_lists_what_is_not_read_and_counts_the_areas_of_others() {
    let mut set = areas();
    take(
        &mut set,
        &message(43, "N", "TEMPORARY FLIGHT RESTRICTIONS", ""),
    );
    let scheduled = "<event:schedule>DLY 1000-1200</event:schedule>";
    take(&mut set, &message(44, "N", ACTIVE, scheduled));
    // An area of another facility: counted, not listed.
    take(
        &mut set,
        &message(45, "N", "AIRSPACE W105A ACT SFC-FL500", ""),
    );
    // Above the area's ceiling: active, and listed.
    let above = "AIRSPACE R2501E ACT SFC-FL180";
    take(&mut set, &message(46, "N", above, ""));
    set.advance(START_S * 1_000_000_000);
    assert_eq!(status(&set), SuaStatus::Active);
    assert_eq!(
        set.notam.notice().as_deref(),
        Some("NOTAM NOT DRAWN QQA Z0043/30 +1, NOTAM LIMITS NOT DRAWN QQA Z0046/30")
    );
    assert_eq!((set.notam.take_said().len(), set.notam.elsewhere), (4, 1));
    set.advance(END_S * 1_000_000_000);
    assert_eq!(set.notam.notice(), None);
}

// Derivation: the facility is ZZZ with the airport KQQQ (QQQ), so a notice at QQA is another's: counted
// and off the strip. One of an area the run carries stays on it.
// REQ: OA-DSP-206
#[test]
fn a_notice_of_another_facility_is_counted_and_not_on_the_strip() {
    use oa_airspace::core::model::StrIx;
    let mut model = crate::cli::synthetic_model().unwrap();
    let [zzz, kqqq, qqq] = ["ZZZ", "KQQQ", "QQQ"].map(|text| {
        let ix = StrIx::new(u32::try_from(model.strings.offsets.len() - 1).unwrap());
        model.strings.text.push_str(text);
        let end = u32::try_from(model.strings.text.len()).unwrap();
        model.strings.offsets.push(end);
        ix
    });
    model.boundaries.source.push(boundary_source::NASR_ARB);
    model.boundaries.facility.push(zzz);
    model.points.kind.push(point_kind::AIRPORT);
    model.points.ident.push(kqqq);
    model.points.alt_ident.push(qqq);
    let mut set = areas();
    set.notam.local = local(&model);
    assert!(["KQQQ", "QQQ", "ZZZ"]
        .iter()
        .all(|&at| set.notam.local.contains(at)));
    assert!(!set.notam.local.contains("QQA"));
    take(
        &mut set,
        &message(43, "N", "TEMPORARY FLIGHT RESTRICTIONS", ""),
    );
    let above = "AIRSPACE R2501E ACT SFC-FL180";
    take(&mut set, &message(46, "N", above, ""));
    set.advance(START_S * 1_000_000_000);
    assert_eq!(
        set.notam.notice().as_deref(),
        Some("NOTAM LIMITS NOT DRAWN QQA Z0046/30")
    );
    // Two notices and the area made active.
    assert_eq!(set.notam.take_said().len(), 3);
    assert_eq!((set.notam.at_another(), set.notam.elsewhere), (1, 0));
    let national = message(47, "N", "TEMPORARY FLIGHT RESTRICTIONS", "").replace(">QQA<", ">FDC<");
    take(&mut set, &national);
    assert_eq!(set.notam.at_another(), 1);
}

// Derivation: the notices begin at START_S, so one is on the strip from 3,600 s before it; one whose
// start is taken out of its message, from both places it is read, is on at once.
// REQ: OA-DSP-206
#[test]
fn what_is_not_drawn_is_on_the_strip_from_an_hour_before_its_start() {
    let mut set = areas();
    let tfr = "TEMPORARY FLIGHT RESTRICTIONS";
    take(&mut set, &message(43, "N", tfr, ""));
    assert_eq!(set.notam.take_said().len(), 1);
    set.advance((START_S - 3601) * 1_000_000_000);
    assert_eq!(set.notam.notice(), None);
    set.advance((START_S - 3600) * 1_000_000_000);
    assert!(set.notam.notice().is_some_and(|n| n.ends_with("Z0043/30")));
    let unread = message(44, "N", tfr, "")
        .replace(
            "<event:effectiveStart>203003051000</event:effectiveStart>",
            "",
        )
        .replace(
            "<gml:beginPosition>2030-03-05T10:00:00.000Z</gml:beginPosition>",
            "",
        );
    take(&mut set, &unread);
    set.advance((START_S - 86_400) * 1_000_000_000);
    assert!(set.notam.notice().is_some_and(|n| n.ends_with("Z0044/30")));
}

// REQ: OA-DSP-205
#[test]
fn the_records_and_the_state_come_back_as_they_went() {
    let mut set = areas();
    let trouble = NotamRecord::Trouble {
        trouble: 2,
        on: true,
    };
    let acts = [
        read(&message(42, "N", ACTIVE, "")),
        read(&message(43, "N", "TEMPORARY FLIGHT RESTRICTIONS", "")),
    ];
    let records = acts.map(|file| record(file.acts));
    for one in records.into_iter().chain([trouble]) {
        let input = LogInput::Notam(one.clone());
        let (kind, body) = encode_input(&input).unwrap();
        assert_eq!(decode_input(kind, &body).unwrap(), input);
        set.take_notam(&one);
    }
    set.advance(START_S * 1_000_000_000);
    set.notam.take_said();
    let mut enc = Enc::new();
    set.status_encode(&mut enc);
    let mut into = areas();
    let mut dec = Dec::new(&enc.bytes);
    into.status_decode(&mut dec).unwrap();
    dec.finish().unwrap();
    assert_eq!(into.notam, set.notam);
    assert_eq!(status(&into), SuaStatus::Active);
}

// REQ: OA-DSP-204
#[test]
fn the_area_file_names_the_folder() {
    let parse = |text: &str| crate::sua::parse_file(text.as_bytes()).map(drop);
    assert!(parse("ALL\nNOTAM-DIR /var/notam\n").is_ok());
    for text in [
        "ALL\nNOTAM-DIR notam\n",
        "ALL\nNOTAM-DIR /a\nNOTAM-DIR /b\n",
        "NOTAM-DIR /var/notam\n",
    ] {
        assert!(parse(text).is_err(), "{text}");
    }
}

/// A session with the area of [`areas`], its folder `dir`.
fn session(dir: Option<&Path>) -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let sha = oa_sha256::sha256(&oa_airspace::core::snapshot::encode(&model).unwrap());
    let mut runtime = crate::runtime::regional_new_with_profile(
        model,
        sha,
        *b"ZAU1",
        crate::surveillance::SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        crate::runtime::SMALL_EDGE_TEST_PROFILE,
    )
    .unwrap();
    let mut set = areas();
    set.notam.dir = dir.map(Path::to_path_buf);
    crate::surveillance::surveillance_enable_sua(&mut runtime.surveillance, set).unwrap();
    runtime
}

fn step(second: i64) -> LogInput {
    LogInput::Step {
        batch: crate::ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: (START_S + second) * 1_000_000_000,
            source_clock_regressions: 0,
            events: Vec::new(),
        },
        stamp: crate::entry_audit::Stamp {
            wall_ms: (START_S + second) * 1000,
            monotonic_ns: (second as u64) * 1_000_000_000,
        },
    }
}

// REQ: OA-DSP-205
#[test]
fn a_message_put_in_the_folder_is_shown_and_the_log_replays_without_the_folder() {
    let dir = std::env::temp_dir().join(format!("oa-notam-session-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut live = LoggedSession::new(session(Some(&dir)), Vec::new(), 1_000, 1 << 24).unwrap();
    let active = message(42, "N", "AIRSPACE R2501E ACT SFC-3000FT", "");
    let tfr = message(43, "N", "TEMPORARY FLIGHT RESTRICTIONS", "");
    let (mut evidence, mut frames) = (Vec::new(), Vec::new());
    for second in 1..=4 {
        if second == 2 {
            std::fs::write(dir.join("a.xml"), &active).unwrap();
            std::fs::write(dir.join("b.xml"), &tfr).unwrap();
            std::fs::write(dir.join("c.xml"), message(44, "N", CIRCLE, "")).unwrap();
            std::fs::write(dir.join("d.xml"), message(45, "N", &to_level(), "")).unwrap();
        }
        let receipt_ns = (START_S + second) * 1_000_000_000;
        let mut inputs = poll(&mut live.runtime, receipt_ns, None, true);
        inputs.push(step(second));
        for input in &inputs {
            let applied = live.apply(input).unwrap();
            evidence.push(applied.evidence);
            frames.extend(applied.frame);
        }
    }
    let mut again = session(Some(&dir));
    std::fs::remove_dir_all(&dir).unwrap();
    let said: Vec<&String> = frames.iter().flat_map(|f| &f.sua_expired).collect();
    assert_eq!(
        said,
        [
            "NOTAM QQA Z0043/30 NOT DRAWN: NO SHAPE IN A WORDING READ",
            "SUA R-2501E NOW ACTIVE BY NOTAM",
            "SUA T0044/30 NOW ACTIVE BY NOTAM",
            "SUA T0045/30 NOW ACTIVE BY NOTAM"
        ]
    );
    let strip = &frames.last().unwrap().surveillance.warnings;
    assert!(
        strip
            .iter()
            .any(|line| line.contains("NOTAM NOT DRAWN QQA Z0043/30")),
        "{strip:?}"
    );
    // No terrain is loaded, so a ceiling above the ground cannot be probed against.
    let (rows, rings) = served(&live.runtime);
    assert_eq!(
        rows,
        [
            "R-2501E ACTIVE",
            "T0044/30 ACTIVE SFC-3000FT AGL NOT PROBED",
            "T0045/30 ACTIVE SFC-17999FT"
        ]
    );
    assert_eq!(rings, 3);
    let bytes = live.into_log().into_inner();
    let replayed = replay_log_with(&mut again, &mut InputSide::none(), &bytes).unwrap();
    assert_eq!(replayed, evidence);
}

// REQ: OA-DSP-204
#[test]
fn a_training_session_refuses_the_notices() {
    let mut runtime = session(None);
    let training = crate::training::SessionMode::Training;
    crate::runtime::regional_set_session_mode(&mut runtime, training).unwrap();
    assert!(apply(&mut runtime, &record(Vec::new())).is_err());
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One cutoff of a live run that keeps the log at `path`.
fn cutoff(log: &mut FileLog, runtime: &mut RegionalRuntime, path: &Path, second: i64) -> Evidence {
    let receipt_ns = (START_S + second) * 1_000_000_000;
    for input in poll(runtime, receipt_ns, Some(path), true) {
        log.apply(runtime, &input);
    }
    let said = log.apply(runtime, &step(second)).evidence;
    log.frame_out(runtime);
    let until = Instant::now() + Duration::from_secs(60);
    while !log.states_for_test().0 {
        assert!(Instant::now() < until, "the state thread");
        std::thread::sleep(Duration::from_millis(5));
    }
    said
}

// REQ: OA-DSP-204
#[test]
fn a_restart_and_a_standby_have_the_notices_of_the_folder_without_it() {
    let (dir, logs) = (folder("notam-restart-folder"), folder("notam-restart"));
    let path = logs.join("live.oalog");
    let mut whole = session(Some(&dir));
    let adaptation = crate::runtime::regional_adaptation_sha256(&whole);
    let mut log = FileLog::create(&path, adaptation).unwrap();
    log.go_on_in_new_files();
    log.go_on_at_frame_out();
    log.sync_beside_step();
    log.set_behind_after_for_test(u64::MAX);
    crate::input_log_audit::start(&mut log, &mut whole).unwrap();
    for second in 1..=325 {
        // One message before the state is taken, one that only the records after it hold.
        if second == 6 {
            std::fs::write(dir.join("a.xml"), message(42, "N", ACTIVE, "")).unwrap();
            std::fs::write(dir.join("c.xml"), message(44, "N", CIRCLE, "")).unwrap();
            std::fs::write(dir.join("d.xml"), message(45, "N", &to_level(), "")).unwrap();
            std::fs::write(dir.join("e.xml"), message(46, "N", &to_level(), "")).unwrap();
        }
        // A controller's hold on one of them, put on the live session before its state is taken,
        // so that the state is what carries it over.
        if second == 20 {
            hold(&mut whole, "T0046/30", second);
        }
        if second == 310 {
            let tfr = message(43, "N", "TEMPORARY FLIGHT RESTRICTIONS", "");
            std::fs::write(dir.join("b.xml"), tfr).unwrap();
        }
        cutoff(&mut log, &mut whole, &path, second);
    }
    assert!(log.finish().stop.is_none());
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&dir).unwrap();

    let fresh = || Ok(session(Some(&dir)));
    let standby = logs.join("standby");
    let begun = session(Some(&dir));
    let followed = stand_by_from_state(begun, &fresh, &path, &standby, None, None).unwrap();
    assert!(followed.from.is_some(), "{:?}", followed.said);
    assert!(followed.in_step(), "{}", followed.text());

    let own = logs.join("own");
    std::fs::create_dir(&own).unwrap();
    let side = || InputSide::in_dir(&own);
    let new = NewLog {
        path: &own.join(LOG_FILE),
        side: &side,
        fresh: &fresh,
    };
    let mut restarted = session(Some(&dir));
    let (mut log, resumed) = resume_from_state(&path, None, &new, &mut restarted).unwrap();
    assert!(resumed.from.is_some(), "{:?}", resumed.said);
    log.set_behind_after_for_test(u64::MAX);
    for second in 326..=330 {
        let again = cutoff(&mut log, &mut restarted, &own.join(LOG_FILE), second);
        let kept = crate::input_log::apply_input(&mut whole, &step(second)).evidence;
        assert_eq!(again, kept);
    }
    let set = crate::surveillance::surveillance_sua(&restarted.surveillance).unwrap();
    assert_eq!(status(set), SuaStatus::Active);
    let kept = crate::surveillance::surveillance_sua(&whole.surveillance).unwrap();
    for name in ["T0044/30", "T0045/30", "T0046/30"] {
        // Area, status, hold and limits.
        assert_eq!(set.find(&id(name)), kept.find(&id(name)), "{name}");
    }
    let held = set.find(&id("T0046/30")).unwrap();
    assert_eq!(held.status, SuaStatus::Inactive);
    assert_eq!(held.hold.map(|h| h.principal), Some(2));
    assert_eq!(held.limits.as_ref().unwrap().stated, "SFC-17999FT");
    let probed: Vec<(String, SuaListState)> = regional_sua_probe_list(&restarted)
        .into_iter()
        .map(|(name, listed)| (name, listed.state))
        .collect();
    assert_eq!(
        probed,
        [
            ("T0045/30".to_owned(), SuaListState::Active),
            ("T0046/30".to_owned(), SuaListState::Inactive)
        ]
    );
    assert_eq!(served(&restarted), served(&whole));
    assert!(set.notam.notice().unwrap().contains("QQA Z0043/30"));
    assert!(log.finish().stop.is_none());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&logs);
}

// REQ: OA-DSP-204
#[test]
fn a_console_that_never_waits_uses_a_message_within_a_few_cutoffs() {
    let dir = folder("notam-console");
    let mut runtime = session(Some(&dir));
    std::fs::write(dir.join("a.xml"), message(42, "N", ACTIVE, "")).unwrap();
    let used = (1..=10).find(|&second| {
        let receipt_ns = (START_S + second) * 1_000_000_000;
        for input in poll(&mut runtime, receipt_ns, None, false) {
            crate::input_log::apply_input(&mut runtime, &input);
        }
        crate::input_log::apply_input(&mut runtime, &step(second));
        // The thread's time between two cutoffs of a console.
        std::thread::sleep(Duration::from_millis(200));
        let set = crate::surveillance::surveillance_sua(&runtime.surveillance).unwrap();
        status(set) == SuaStatus::Active
    });
    assert!(used.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The restriction areas of a run: their names, statuses and first outline's first corner.
fn restrictions(set: &SuaSet) -> Vec<(String, SuaStatus, (i32, i32))> {
    let areas = set.areas().iter().filter(|a| a.name != "R-2501E");
    let one = |a: &SuaArea| (crate::sua::id_text(&a.id), a.status, a.rings[0][0]);
    areas.map(one).collect()
}

/// The message that replaces or cancels number `old`.
fn referring(number: u32, ntype: &str, text: &str, old: u32) -> String {
    let referred = format!("<event:referredSeries>Z</event:referredSeries><event:referredNumber>{old}</event:referredNumber><event:referredYear>2030</event:referredYear>");
    message(number, ntype, text, &referred)
}

// REQ: OA-DSP-207
#[test]
fn a_restriction_is_an_area_from_its_start_until_replaced_cancelled_or_ended() {
    use SuaStatus::{Active, Inactive};
    let at = |second: i64| (START_S + second) * 1_000_000_000;
    let mut set = areas();
    take(&mut set, &message(44, "N", CIRCLE, ""));
    set.advance(at(-1));
    assert_eq!(restrictions(&set), []);
    set.advance(at(0));
    let first = restrictions(&set);
    assert_eq!(
        (first.len(), first[0].0.as_str(), first[0].1),
        (1, "T0044/30", Active)
    );
    assert_eq!(set.notam.take_said(), ["SUA T0044/30 NOW ACTIVE BY NOTAM"]);
    let print = set.outlines_print();
    // A controller's status holds on it as on any area.
    set.set_held(&id("T0044/30"), Inactive, at(1), 1).unwrap();
    set.advance(at(2));
    assert_eq!(restrictions(&set)[0].1, Inactive);
    // The same number with another circle moves it and leaves what was entered.
    let moved = CIRCLE.replace("410000N", "411000N");
    let later = message(44, "N", &moved, "").replace("T09:00:00.000Z", "T09:30:00.000Z");
    take(&mut set, &later);
    set.advance(at(3));
    assert_eq!(restrictions(&set)[0].1, Inactive);
    assert_ne!(restrictions(&set)[0].2, first[0].2);
    assert_ne!(set.outlines_print(), print);
    take(&mut set, &referring(45, "R", &moved, 44));
    set.advance(at(4));
    let names: Vec<String> = restrictions(&set).into_iter().map(|r| r.0).collect();
    assert_eq!(names, ["T0045/30"]);
    take(&mut set, &referring(46, "C", "CNL", 45));
    set.advance(at(5));
    assert_eq!(restrictions(&set), []);
    take(&mut set, &message(47, "N", CIRCLE, ""));
    set.advance(at(6));
    set.notam.take_said();
    set.advance(END_S * 1_000_000_000);
    assert_eq!(restrictions(&set), []);
    assert_eq!(set.notam.take_said(), ["SUA T0047/30 REMOVED BY NOTAM"]);
    assert!(set.notam.on.is_empty());
}

// Derivation: the circle's text puts its center 10 NM from the fix. 41 N 87 W is 9.1 NM from
// 41 N 87.2 W, within 2 NM of that, and 22.6 NM from 41 N 87.5 W.
// REQ: OA-DSP-207
#[test]
fn a_restriction_is_refused_for_its_fix_its_exception_elsewhere_or_a_full_room() {
    let mut set = areas();
    set.notam
        .fixes
        .insert(*b"QQQ", vec![(410_000_000, -875_000_000)]);
    take(&mut set, &message(1, "N", CIRCLE, ""));
    assert_eq!(
        set.notam.take_said(),
        ["NOTAM QQA Z0001/30 NOT DRAWN: CENTER NOT AT ITS FIX"]
    );
    set.notam
        .fixes
        .insert(*b"QQQ", vec![(410_000_000, -872_000_000)]);
    let except = format!("{CIRCLE} EXC 1000FT");
    let waters = format!("{CIRCLE} EXCLUDING AIRSPACE OVER INTERNATIONAL WATERS");
    let scheduled = "<event:schedule>DLY 1000-1200</event:schedule>";
    take(&mut set, &message(2, "N", &except, ""));
    take(&mut set, &message(3, "N", &waters, ""));
    take(&mut set, &message(4, "N", CIRCLE, scheduled));
    assert_eq!(
        set.notam.take_said(),
        [
            "NOTAM QQA Z0002/30 NOT DRAWN: AN EXCEPTION",
            "NOTAM QQA Z0003/30 LIMITS NOT DRAWN",
            "NOTAM QQA Z0004/30 NOT DRAWN: SCHEDULED OR TIMES NOT READ",
        ]
    );
    set.notam.local.insert("ZZZ".to_owned());
    take(&mut set, &message(5, "N", CIRCLE, ""));
    assert_eq!(set.notam.at_another(), 1);
    set.notam.local.clear();
    for number in 100..163 {
        take(&mut set, &message(number, "N", CIRCLE, ""));
    }
    set.notam.take_said();
    // The room's last is taken: the next is not, and a replacement of one held is.
    take(&mut set, &message(200, "N", CIRCLE, ""));
    take(&mut set, &referring(201, "R", CIRCLE, 100));
    assert_eq!(
        set.notam.take_said(),
        ["NOTAM QQA Z0200/30 NOT DRAWN: NO ROOM"]
    );
    set.advance(START_S * 1_000_000_000);
    assert_eq!(restrictions(&set).len(), ROOM);
    let strip = set.notam.notice().unwrap();
    assert!(strip.contains("NOTAM TFR ROOM FULL"), "{strip}");
    assert!(strip.contains("NOTAM NOT DRAWN QQA Z0001/30 +3"), "{strip}");
    // The room is reserved at the start only with a notice folder.
    let mut set = areas();
    assert_eq!(set.totals(), (1, 3));
    set.notam.dir = Some(PathBuf::from("/var/notam"));
    let (rings, points) = set.totals();
    assert_eq!(rings, 1 + ROOM);
    assert!(points > ROOM * crate::notam_shape::MAX_POINTS);
}

// REQ: OA-DSP-207
#[test]
fn a_log_record_of_the_form_without_a_shape_still_replays() {
    let mut enc = Enc::new();
    // As kind 63 wrote one file with one notice naming an area.
    enc.u8(0);
    enc.u64(900);
    enc.raw(&[5; 32]);
    enc.bool(true);
    enc.i64(START_S);
    enc.u32(0);
    enc.usize(1);
    enc.u8(1);
    str_encode("QQA Z0042/30", &mut enc);
    enc.i64(START_S - 3600);
    str_encode("R-2501E", &mut enc);
    enc.bool(true);
    for (ft, above_ground) in [TO_3000.0, TO_3000.1] {
        enc.i32(ft);
        enc.bool(above_ground);
    }
    enc.i64(START_S);
    enc.i64(END_S);
    let one = record(read(&message(42, "N", ACTIVE, "")).acts);
    let logged = LogInput::Notam(one.clone());
    assert_eq!(decode_input(63, &enc.bytes).unwrap(), logged);
    let mut set = areas();
    set.take_notam(&one);
    set.advance(START_S * 1_000_000_000);
    assert_eq!(status(&set), SuaStatus::Active);
}

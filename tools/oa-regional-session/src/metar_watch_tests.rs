#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

const SECOND_NS: i64 = 1_000_000_000;
/// The WMO's example METAR: YUDO, 2012-08-22T16:30:00Z, QNH 1018 hPa, at 12.34N 12.34W and 12 m.
const IWXXM: &[u8] =
    include_bytes!("../../../crates/oa-iwxxm/testdata/official-wmo-v2025-2/metar-A3-1.xml");
/// 2026-01-01T00:00:00Z.
const NOW_S: i64 = 1_767_225_600;

fn folder() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("oa-metar-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One record of the JSON form, with the report text's altimeter group agreeing with `altim`.
fn json(word: &str) -> String {
    format!(
        r#"[{{"icaoId":"KORD","receiptTime":"2025-12-31T23:51:00.000Z","obsTime":{},"temp":6.1,"altim":1023.8,"metarType":"METAR","rawOb":"METAR KORD {word}312351Z A3023 RMK COR","lat":41.98,"lon":-87.9,"elev":205}}]"#,
        NOW_S - 540
    )
}

fn files(events: &[MetarEvent]) -> Vec<&FileReports> {
    events
        .iter()
        .filter_map(|event| match event {
            MetarEvent::File { found, .. } => Some(found),
            MetarEvent::Trouble(..) => None,
        })
        .collect()
}

// REQ: OA-MSAW-094
#[test]
fn every_new_file_of_either_form_is_taken_once_and_stored_by_its_digest() {
    let dir = folder();
    std::fs::write(dir.join("a.xml"), IWXXM).unwrap();
    std::fs::write(dir.join("b.json"), json("")).unwrap();
    std::fs::write(dir.join("c.txt"), "not a report").unwrap();
    let store = dir.join("store");
    let mut scanner = Scanner::new(dir.clone(), Some(store.clone()));
    let events: Vec<MetarEvent> = scanner.scan(NOW_S * SECOND_NS);
    let found = files(&events);
    assert_eq!(found.len(), 2);
    let (iwxxm, json_file) = (found[0].reports[0], found[1].reports[0]);
    assert_eq!(oa_awc::unpack_ident(iwxxm.station), "YUDO");
    assert_eq!(
        (iwxxm.hpa, iwxxm.lat_e5, iwxxm.lon_e5),
        (1018.0, 1_234_000, -1_234_000)
    );
    assert_eq!((iwxxm.elev_m, iwxxm.obs_s), (12, 1_345_653_000));
    // The COR after RMK is not the report's own.
    assert_eq!(oa_awc::unpack_ident(json_file.station), "KORD");
    assert!(!json_file.corrected);
    // seal-allow: counts the files of the store the test made
    assert_eq!(std::fs::read_dir(&store).unwrap().count(), 2);
    assert!(scanner
        .scan::<FileReports>((NOW_S + 1) * SECOND_NS)
        .is_empty());
    // A file written again with other bytes is taken again, its report now a correction.
    std::fs::write(dir.join("b.json"), json("COR ")).unwrap();
    let events: Vec<MetarEvent> = scanner.scan((NOW_S + 2) * SECOND_NS);
    assert!(files(&events)[0].reports[0].corrected);
    std::fs::remove_dir_all(dir).unwrap();
}

// REQ: OA-MSAW-094
#[test]
fn a_file_that_does_not_parse_is_refused_once_it_stands_and_a_lost_folder_is_said() {
    let dir = folder();
    std::fs::write(dir.join("half.json"), "[{").unwrap();
    let mut scanner = Scanner::new(dir.clone(), None);
    for second in 0..2 {
        assert!(scanner
            .scan::<FileReports>((NOW_S + second) * SECOND_NS)
            .is_empty());
    }
    let events: Vec<MetarEvent> = scanner.scan((NOW_S + 2) * SECOND_NS);
    assert_eq!(files(&events)[0].refused, 1);
    assert!(scanner
        .scan::<FileReports>((NOW_S + 3) * SECOND_NS)
        .is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        scanner.scan::<FileReports>((NOW_S + 4) * SECOND_NS),
        [MetarEvent::Trouble(TROUBLE_DIRECTORY, true)]
    );
}

// REQ: OA-MSAW-096
#[test]
fn a_report_dated_past_the_cutoff_is_refused() {
    let found = decode::reports(json("").as_bytes(), NOW_S - 3600);
    assert_eq!((found.reports.len(), found.refused), (0, 1));
}

// REQ: OA-MSAW-096
#[test]
fn a_setting_outside_the_bounds_is_refused_in_either_form() {
    let iwxxm = std::str::from_utf8(IWXXM).unwrap();
    for (qnh, taken) in [("500", 0), ("850", 1), ("1090", 1), ("1200", 0)] {
        let file = iwxxm.replace(">1018<", &format!(">{qnh}<"));
        let found = decode::reports(file.as_bytes(), NOW_S);
        assert_eq!(
            (found.reports.len(), found.refused),
            (taken, 1 - taken as u32),
            "{qnh}"
        );
    }
    for qnh in ["500", "1200"] {
        let file = json("").replace("1023.8", qnh);
        let found = decode::reports(file.as_bytes(), NOW_S);
        assert_eq!((found.reports.len(), found.refused), (0, 1), "{qnh}");
    }
}

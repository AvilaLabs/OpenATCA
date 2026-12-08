//! The web demo's own sector and synthetic flight plans (OA-DEMO-012): the committed asset against its pin, what it
//! says about whose sector it is and how each plan was made, and how the plans reach the product's flight table.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::*;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
/// UAL1305, southbound through the sector at 9,000 ft in the recorded hour.
const UAL1305: u32 = 0xA5_DCDE;

fn unhex(text: &str) -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    oa_sha256::core::sha256::sha256(bytes)
}

fn sector() -> DemoSector {
    let bytes = std::fs::read(SECTOR_PATH).unwrap();
    parse_demo_sector(&bytes, unhex(SECTOR_SHA256), unhex(CUT_SHA256)).unwrap()
}

fn engine() -> DemoEngine {
    let cut = std::fs::read(CUT_PATH).unwrap();
    let sector = std::fs::read(SECTOR_PATH).unwrap();
    from_demo_assets(&cut, unhex(CUT_SHA256), &sector, unhex(SECTOR_SHA256))
        .unwrap()
        .0
}

// REQ: OA-DEMO-012
#[test]
fn the_sector_says_it_is_our_own_and_not_an_faa_sector() {
    let s = sector();
    assert_eq!(s.label, "OUR OWN SECTOR, NOT AN FAA SECTOR");
    assert_eq!(s.artcc, "ZDV");
    assert_eq!((s.floor_ft, s.ceiling_ft), (9_000, 45_000));
    assert_eq!(s.effective, "2026-10-29");
    let map = s.map(SectorPosition::LowNw);
    let label = map.label.unwrap();
    assert!(
        label.starts_with("OUR OWN SECTOR, NOT AN FAA SECTOR"),
        "{label}"
    );
    // The ring is closed and its corners are real fixes, five letters each.
    assert_eq!(s.corners.len(), 12);
    assert_eq!(map.sector.first(), map.sector.last());
    assert!(s.corners.iter().all(|c| c.2.len() == 5));
    // The two halves of a band share the line between two corner fixes and together are the whole ring: each is made
    // of corner fixes only.
    let nw = s.ring_of(SectorPosition::LowNw);
    let se = s.ring_of(SectorPosition::LowSe);
    assert_eq!(nw.len() + se.len(), s.corners.len() + 2);
    assert!(nw
        .iter()
        .chain(&se)
        .all(|p| s.corners.iter().any(|c| (c.0, c.1) == *p)));
    assert_eq!(map.sector.len(), nw.len() + 1);
    // The neighbours of the handoff entries are on the map from either half, bright from the half whose boundary
    // each lies on and dim from the other; the other half is drawn dim and named once.
    for name in ["WEST", "EAST"] {
        assert!(s.neighbours.iter().any(|n| n.0 == name), "{name}");
        let bright = |position| {
            let map = s.map(position);
            map.boundary.iter().find(|n| n.2 == name).unwrap().3
        };
        assert!(
            bright(SectorPosition::LowNw) != bright(SectorPosition::LowSe),
            "{name}"
        );
    }
    assert_eq!(map.other.len(), se.len());
    assert_eq!(
        map.neighbour.as_ref().map(|n| n.2.as_str()),
        Some("LOW SE - NEIGHBOUR")
    );
}

// REQ: OA-DEMO-012
#[test]
fn every_corner_is_inside_the_circle_of_the_cut_with_room_to_spare() {
    let s = sector();
    let centre = (39.40_f64, -104.90_f64);
    for (lat, lon, name) in &s.corners {
        let dy = (f64::from(*lat) / 1e7 - centre.0) * 60.0;
        let dx = (f64::from(*lon) / 1e7 - centre.1) * 60.0 * centre.0.to_radians().cos();
        let nm = dx.hypot(dy);
        assert!(nm < 76.0, "{name} is {nm} NM out");
    }
}

// REQ: OA-DEMO-012
#[test]
fn every_aircraft_of_the_cut_has_one_plan_and_it_says_how_it_was_made() {
    let cut = std::fs::read(CUT_PATH).unwrap();
    let (_, identities) = demo_cut_traffic(&cut, unhex(CUT_SHA256)).unwrap();
    let mut addresses: Vec<u32> = identities.iter().map(|i| i.address).collect();
    addresses.sort_unstable();
    addresses.dedup();
    let s = sector();
    let planned: Vec<u32> = s.plans.iter().map(|p| p.address).collect();
    assert_eq!(planned, addresses);
    let count = |mark| s.plans.iter().filter(|p| p.mark == mark).count();
    assert_eq!(count(PLAN_PFR) + count(PLAN_CDR) + count(PLAN_DIRECT), 257);
    assert!(count(PLAN_CDR) > 0 && count(PLAN_DIRECT) > 0);
    assert_eq!(
        s.plans
            .iter()
            .filter(|p| !p.aircraft_type.is_empty())
            .count(),
        237
    );
    assert!(s
        .plans
        .iter()
        .any(|p| p.ends & (ENDS_DEP_VRS | ENDS_ARR_VRS) != 0));
    for p in &s.plans {
        // 0 is a requested altitude that is not known (the flight climbs or descends in the circle).
        assert!(p.filed_fl == 0 || (90..=600).contains(&p.filed_fl), "{p:?}");
        assert!(
            p.aircraft_type.len() <= 4 && p.aircraft_type.is_ascii(),
            "{p:?}"
        );
        // A route is written with fixes, never with a position.
        assert!(
            !p.route.contains('\u{b0}') && !p.route.contains("N0") && !p.route.contains("W1"),
            "{p:?}"
        );
        if p.mark == PLAN_DIRECT {
            assert_eq!(p.code, "DIRECT");
            assert!(p.route.contains("DCT"), "{p:?}");
        } else {
            // A published route is used only where one end of the flight was seen or the callsign's leg is known.
            let known = ENDS_DEP_SEEN | ENDS_ARR_SEEN | ENDS_DEP_VRS | ENDS_ARR_VRS;
            assert!(p.ends & known != 0, "{p:?}");
            assert!(!p.dep.is_empty() && !p.arr.is_empty(), "{p:?}");
        }
    }
}

// REQ: OA-DEMO-012
#[test]
fn the_asset_is_refused_when_it_is_not_the_pinned_one_or_not_for_this_cut() {
    let bytes = std::fs::read(SECTOR_PATH).unwrap();
    assert!(parse_demo_sector(&bytes, [0; 32], unhex(CUT_SHA256)).is_err());
    assert!(parse_demo_sector(&bytes, unhex(SECTOR_SHA256), [0; 32]).is_err());
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(parse_demo_sector(&longer, sha(&longer), unhex(CUT_SHA256)).is_err());
    let shorter = &bytes[..bytes.len() - 1];
    assert!(parse_demo_sector(shorter, sha(shorter), unhex(CUT_SHA256)).is_err());
    let mut other = bytes.clone();
    other[0] = b'X';
    assert!(parse_demo_sector(&other, sha(&other), unhex(CUT_SHA256)).is_err());
}

// REQ: OA-DEMO-012
#[test]
fn a_plan_reaches_the_flight_table_and_the_flight_data_reads_it_from_there() {
    let s = sector();
    let plan = s
        .plans
        .iter()
        .find(|p| p.address == UAL1305)
        .unwrap()
        .clone();
    let mut session = Session::new(engine(), None).unwrap();
    session.run_to(1_000_000).unwrap();
    let lines = session.engine().flight_data(UAL1305).unwrap();
    assert!(lines[0].starts_with("UAL1305"), "{lines:?}");
    assert!(lines[0].contains("TYPE A320"), "{lines:?}");
    // The flight data carries no hex address: the controller names an aircraft by callsign or ID.
    assert!(!lines[0].contains("A5DCDE"), "{lines:?}");
    // A flight that climbs or descends in the circle has no altitude shown as requested.
    let altitude = if plan.filed_fl == 0 {
        "REQUESTED ALT NOT KNOWN".to_owned()
    } else {
        format!("RECORDED LEVEL FL{}", plan.filed_fl)
    };
    assert!(lines[0].contains(&altitude), "{lines:?}");
    assert!(lines[1].starts_with("ROUTE "), "{lines:?}");
    assert!(
        lines[2].starts_with("SYNTHETIC PLAN, NOT FILED: "),
        "{lines:?}"
    );
    // An aircraft that is not on the scope yet has no flight to read.
    assert_eq!(session.engine().flight_data(0xFF_FFFF), None);
}

// REQ: OA-DEMO-012
#[test]
fn a_selected_aircraft_shows_its_flight_data_and_the_response_says_it_without_an_address() {
    let mut session = Session::new(engine(), None).unwrap();
    session.run_to(1_000_000).unwrap();
    session.enter("SELECT A5DCDE").unwrap();
    assert_eq!(session.engine().response(), "UAL1305 101 A320");
    let first = session.engine().flight_data(UAL1305).unwrap();
    assert!(first[2].contains("NOT FILED"));
}

const POSITIONS: [SectorPosition; 4] = [
    SectorPosition::LowNw,
    SectorPosition::LowSe,
    SectorPosition::HighNw,
    SectorPosition::HighSe,
];

/// The aircraft inside the ring and the band of a position at each sample of free play, in time order.
fn counts(position: SectorPosition, step_ms: u64) -> Vec<usize> {
    let cut = std::fs::read(CUT_PATH).unwrap();
    let sector = std::fs::read(SECTOR_PATH).unwrap();
    let (engine, _) = from_demo_assets_at(
        &cut,
        unhex(CUT_SHA256),
        &sector,
        unhex(SECTOR_SHA256),
        position,
    )
    .unwrap();
    let mut session = Session::new(engine, None).unwrap();
    let mut out = Vec::new();
    let mut t = 0;
    while t <= 3_600_000 {
        session.run_to(t).unwrap();
        session.frame_digest().unwrap();
        out.push(session.engine().sector_aircraft());
        t += step_ms;
    }
    out
}

fn peak_and_median(mut v: Vec<usize>) -> (usize, usize) {
    v.sort_unstable();
    (v[v.len() - 1], v[v.len() / 2])
}

// REQ: OA-DEMO-012
#[test]
fn neither_position_works_more_than_twenty_five_aircraft_at_once() {
    for position in POSITIONS {
        let (peak, median) = peak_and_median(counts(position, 20_000));
        assert!(
            peak <= 25,
            "{} peaks at {peak} (median {median})",
            position.name()
        );
        assert!(median >= 5, "{} has a median of {median}", position.name());
    }
}

/// Prints the peak and the median of every second of the hour; run by hand to remeasure.
#[test]
#[ignore = "measurement, minutes"]
fn print_the_aircraft_each_position_works_over_the_hour() {
    for position in POSITIONS {
        let (peak, median) = peak_and_median(counts(position, 1_000));
        println!("{} peak {peak} median {median}", position.name());
    }
}

// REQ: OA-DEMO-012
#[test]
fn a_page_choice_names_its_position_and_the_scenarios_pick_the_one_with_their_pair() {
    use oa_demo_engine::web::{position_name, position_of, scenario_of};
    // Free play is LOW NW; the conflict is LOW SE and the level-off, which clears UAL2050 of LOW NW, is LOW NW; the handoff, at FL350, is HIGH NW.
    for (code, name) in [
        (0, "LOW NW"),
        (1, "LOW SE"),
        (2, "HIGH NW"),
        (3, "LOW NW"),
        (4, "LOW NW"),
        (8, "LOW SE"),
        (12, "HIGH NW"),
        (16, "HIGH SE"),
        (1 + 8, "LOW SE"),
        (2 + 4, "LOW NW"),
    ] {
        assert_eq!(position_name(code), name, "{code}");
        assert!(scenario_of(code).is_ok(), "{code}");
    }
    assert_eq!(position_of(2).unwrap(), SectorPosition::HighNw);
    assert!(position_of(20).is_err());
    assert!(scenario_of(32).is_err());
}

// REQ: OA-DEMO-012
#[test]
fn the_position_worked_decides_which_blocks_are_full() {
    let cut = std::fs::read(CUT_PATH).unwrap();
    let sector = std::fs::read(SECTOR_PATH).unwrap();
    let mut owned = Vec::new();
    for position in POSITIONS {
        let (engine, _) = from_demo_assets_at(
            &cut,
            unhex(CUT_SHA256),
            &sector,
            unhex(SECTOR_SHA256),
            position,
        )
        .unwrap();
        let mut session = Session::new(engine, None).unwrap();
        // Early in the hour, before the job has moved aircraft between positions with no controller to do it.
        session.run_to(60_000).unwrap();
        session.frame_digest().unwrap();
        let (own, other, _) = session.engine().ownership_counts();
        assert!(own > 0 && other > 0, "{}: {own} {other}", position.name());
        owned.push(own);
    }
    owned.sort_unstable();
    owned.dedup();
    assert!(
        owned.len() >= 3,
        "the four positions do not own the same aircraft: {owned:?}"
    );
}

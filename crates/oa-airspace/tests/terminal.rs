//! The build of a terminal facility's adaptation (OA-ASP-084) over the fixtures.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_airspace::build::{build_model, Scope};
use oa_airspace::model::*;
use oa_airspace::snapshot::{decode, encode};
use oa_airspace::sources::Sources;
use oa_airspace::terminal::Unit;
use oa_airspace::terminal_build::{build_terminal, TerminalSpec};

/// The fixtures with an `ATC_BASE` in which the airports `ids` name T90 as their approach control,
/// the first as its first provider and the rest as their second.
fn with_approach(ids: &[String]) -> Sources {
    let mut text =
        "\"EFF_DATE\",\"SITE_NO\",\"FACILITY_ID\",\"APCH_P_PROVIDER\",\"APCH_S_PROVIDER\"\n\
\"2026/10/29\",\"\",\"T90\",\"\",\"\"\n"
            .to_string();
    for (at, id) in ids.iter().enumerate() {
        let (first, second) = if at == 0 { ("T90", "") } else { ("ZAU", "T90") };
        text.push_str(&format!(
            "\"2026/10/29\",\"{at}.\",\"{id}\",\"{first}\",\"{second}\"\n"
        ));
    }
    let mut files = nasr_files();
    files.push(("ATC_BASE.csv".to_string(), text.into_bytes()));
    sources_from(&files, &cifp_file())
}

fn spec(units: &[(&str, &str)]) -> TerminalSpec {
    let unit = |(center, unit): &(&str, &str)| Unit {
        center: (*center).to_string(),
        unit: (*unit).to_string(),
    };
    TerminalSpec {
        facility: "T90".to_string(),
        units: units.iter().map(unit).collect(),
    }
}

/// The FAA identifiers of two airports the fixture build selects.
fn two_airports() -> Vec<String> {
    let src = fixture_sources();
    let in_model = fixture_build().model;
    let selected = |id: &str| {
        let points = &in_model.points;
        points
            .ident
            .iter()
            .chain(&points.alt_ident)
            .any(|ix| str_or_empty(&in_model.strings, *ix) == id)
    };
    let ids = src.nasr.airports.iter().map(|a| a.arpt_id.clone());
    ids.filter(|id| selected(id)).take(2).collect()
}

// Derivation: two airports of the area name T90 as their approach control, one as its first
// provider and one as its second. The section lists those two, the model is T90's, it is written
// as version 6 and read back the same, and without the section it is the center's model, written as
// version 5 as before.
// REQ: OA-ASP-084
#[test]
fn a_terminal_build_takes_the_airports_that_name_it_and_leaves_a_centers_model_as_it_was() {
    let ids = two_airports();
    let src = with_approach(&ids);
    let zau = params("ZAU", 92_600);
    let built = build_terminal(&src, &zau, Scope::Area, &spec(&[("ZAU", "TTT")])).expect("build");
    let model = built.model;
    let section = model.terminal.clone().expect("section");
    assert_eq!((model.facility(), section.parents.len()), ("T90", 1));
    assert_eq!(section.airports.len(), 2);
    let bytes = encode(&model).expect("encode");
    assert_eq!(bytes.get(11..15), Some(&6u32.to_le_bytes()[..]));
    assert_eq!(decode(&bytes).expect("decode"), model);

    let mut center = build_model(&src, &zau).expect("build").model;
    let plain = encode(&center).expect("encode");
    assert_eq!(plain.get(11..15), Some(&5u32.to_le_bytes()[..]));
    assert!(bytes.len() > plain.len());
    center.terminal = model.terminal.clone();
    assert_eq!(center, model);
}

// REQ: OA-ASP-084
#[test]
fn a_terminal_section_naming_an_unknown_airport_unit_or_center_is_refused() {
    let zau = params("ZAU", 92_600);
    let refused =
        |src: &Sources, spec: &TerminalSpec| match build_terminal(src, &zau, Scope::Area, spec) {
            Ok(_) => panic!("built"),
            Err(e) => e.to_string(),
        };
    let ids = two_airports();
    let good = spec(&[("ZAU", "TTT")]);

    let mut unknown = ids.clone();
    unknown.push("NOPE".to_string());
    assert!(refused(&with_approach(&unknown), &good).contains("NOPE"));
    assert!(refused(&with_approach(&[]), &good).contains("names \"T90\""));

    let src = with_approach(&ids);
    assert!(refused(&src, &spec(&[("ZZZ", "TTT")])).contains("no parent"));
    assert!(refused(&src, &spec(&[("ZAU", "TOOLONG")])).contains("not one"));
    assert!(refused(&src, &spec(&[])).contains("units"));
    let mut far = zau.clone();
    far.more_artccs.push("ZZZ".to_string());
    let built = build_terminal(&src, &far, Scope::Area, &good);
    assert!(built.is_err_and(|e| e.to_string().contains("ZZZ")));

    // A section read from a snapshot is checked too: an airport that is no airport is refused.
    let mut model = build_terminal(&src, &zau, Scope::Area, &good)
        .expect("build")
        .model;
    let fix = model
        .points
        .kind
        .iter()
        .position(|k| *k != point_kind::AIRPORT);
    let fix = PointIx::new(u32::try_from(fix.expect("a fix")).expect("index"));
    model.terminal.as_mut().expect("section").airports = vec![fix];
    assert!(encode(&model).is_err());
}

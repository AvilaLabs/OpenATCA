//! The SIDs and STARs a route text is expanded through are part of the adaptation snapshot, so a
//! log is bound to them by the snapshot's digest: replay under another set of procedures is
//! refused at the log's header (OA-RTE-014).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log::{InputLogWriter, LogInput, StreamReader};
use oa_airspace::core::model::{self, LegIx, Meta, Model, PointIx, RouteIx, Span, StrIx};

fn intern(m: &mut Model, value: &str) -> StrIx {
    let raw = u32::try_from(m.strings.offsets.len() - 1).unwrap();
    m.strings.text.push_str(value);
    m.strings
        .offsets
        .push(u32::try_from(m.strings.text.len()).unwrap());
    StrIx::new(raw)
}

fn point(m: &mut Model, ident: &str, kind: u8, lat: i32) -> PointIx {
    let ix = u32::try_from(m.points.kind.len()).unwrap();
    m.points.kind.push(kind);
    m.points.lat.push(lat);
    m.points.lon.push(0);
    m.points.elev_ft.push(model::ELEV_NONE);
    let ident = intern(m, ident);
    let region = intern(m, "K1");
    m.points.ident.push(ident);
    m.points.alt_ident.push(StrIx::NONE);
    m.points.region.push(region);
    m.points.scope.push(StrIx::NONE);
    m.points.name.push(StrIx::NONE);
    for bits in [
        &mut m.points.src_nasr,
        &mut m.points.src_cifp,
        &mut m.points.in_area,
        &mut m.points.cls_b,
        &mut m.points.cls_c,
        &mut m.points.cls_d,
        &mut m.points.cls_e,
    ] {
        model::bit_push(bits, false);
    }
    PointIx::new(ix)
}

/// An adaptation of one airport and three fixes, with one SID of that airport whose common route
/// ends at the fix given: two such models differ in nothing but their procedure set.
fn adaptation_with_sid_ending_at(last: &str) -> Model {
    let mut m = model::empty_model(Meta {
        nasr_effective: 20261029,
        cifp_cycle: 2611,
        artcc: "TEST".into(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    let airport = point(&mut m, "KAAA", model::point_kind::AIRPORT, 0);
    let first = point(&mut m, "S1", model::point_kind::FIX, 100);
    let a = point(&mut m, "S2", model::point_kind::FIX, 200);
    let b = point(&mut m, "S3", model::point_kind::FIX, 300);
    let end = if last == "S2" { a } else { b };
    let ident = intern(&mut m, "SID1");
    m.procs.kind.push(model::proc_kind::SID);
    m.procs.airport.push(airport);
    m.procs.ident.push(ident);
    m.procs.name.push(StrIx::NONE);
    m.procs.routes.push(Span {
        start: RouteIx::new(0),
        len: 1,
    });
    model::bit_push(&mut m.procs.src_nasr, false);
    model::bit_push(&mut m.procs.src_cifp, true);
    model::bit_push(&mut m.procs.coded, true);
    m.routes.route_type.push(b'5');
    m.routes.transition.push(StrIx::NONE);
    m.routes.legs.push(Span {
        start: LegIx::new(0),
        len: 2,
    });
    m.legs.fix.extend([first, end]);
    m.legs.center.extend([PointIx::NONE; 2]);
    m.legs.path_term.extend([15, 18]);
    m.legs.turn.extend([model::turn::NONE; 2]);
    m.legs.course_mag_cdeg.extend([model::NONE_U16; 2]);
    m.legs.dist_or_time.extend([model::NONE_U32; 2]);
    m.legs.alt_desc.extend([model::alt_desc::NONE; 2]);
    m.legs.alt1_ft.extend([model::ALT_NONE; 2]);
    m.legs.alt2_ft.extend([model::ALT_NONE; 2]);
    m.legs.speed_kt.extend([model::NONE_U16; 2]);
    model::bit_push(&mut m.legs.dist_is_time, false);
    model::bit_push(&mut m.legs.dist_is_time, false);
    m
}

fn digest(m: &Model) -> [u8; 32] {
    oa_sha256::sha256(&oa_airspace::core::snapshot::encode(m).unwrap())
}

// Derivation: two adaptations that hold the same points and differ only in where SID1 ends have
// different snapshot digests, the log header holds the digest of the adaptation it was written
// for, and a reader given the other digest refuses the log at its first record.
// REQ: OA-RTE-014
#[test]
fn a_log_is_refused_under_a_different_set_of_procedures() {
    let written = adaptation_with_sid_ending_at("S3");
    let other = adaptation_with_sid_ending_at("S2");
    assert_eq!(written.points, other.points);
    assert_ne!(written.legs, other.legs);
    let (a, b) = (digest(&written), digest(&other));
    assert_ne!(a, b, "the procedure set is part of the snapshot's digest");
    assert_eq!(a, digest(&adaptation_with_sid_ending_at("S3")));
    let mut writer = InputLogWriter::new(Vec::new(), a, 1 << 20, 1 << 32).unwrap();
    writer
        .append(&LogInput::Console("INPUT 1".to_owned()))
        .unwrap();
    let log = writer.into_inner();
    assert!(StreamReader::new(log.as_slice(), &a).is_ok());
    let refused = StreamReader::new(log.as_slice(), &b).err().unwrap();
    assert_eq!(refused.record, 0);
    assert!(
        refused.reason.contains("different adaptation"),
        "{refused:?}"
    );
}

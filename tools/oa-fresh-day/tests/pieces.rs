//! A made-up run compared whole and in two pieces of 20 minutes: the same four files. Across the
//! cut at 20:00 lie an offer and its acceptance, a change of the assigned altitude, a line the
//! session wrote four minutes late, a hole of the clip that starts before the cut and ends past
//! what the first piece reads, and a STARS record of the first piece received in the second.
#![allow(clippy::unwrap_used)]

use oa_adsb::{Reports, Row, ROW_EMPTY};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

/// 2030-01-02T03:00:00Z, a multiple of the 20 minutes the pieces are cut at.
const T0: i64 = 1_893_553_200;
const SECONDS: i64 = 2400;
/// The seconds with no report of any aircraft.
const HOLE: std::ops::Range<i64> = 1140..1380;
/// The seconds in which our record holds no track of A: what it holds after began 30 s before a
/// pair the paths judge, and its earlier life ends before the second piece's reading.
const BROKEN: std::ops::Range<i64> = 300..1440;
const GUFI: &str = "11111111-2222-3333-4444-555555555555";
const GUFI_HEX: &str = "11111111222233334444555555555555";
const A: u32 = 0x00A0_0001;
const B: u32 = 0x00A0_0002;

fn ns(s: i64) -> i64 {
    (T0 + s) * 1_000_000_000
}

fn clock(s: i64) -> String {
    format!("2030-01-02T03:{:02}:{:02}Z", s / 60, s % 60)
}

/// Where an aircraft is at second `s`: east at about 120 kt, B a tenth of a degree north of A.
fn at(addr: u32, s: i64) -> (i32, i32) {
    let north = if addr == B { 1_000_000 } else { 0 };
    (
        305_000_000 + north,
        -830_000_000 + i32::try_from(s).unwrap() * 6450,
    )
}

fn gzip(path: &Path, data: &[u8]) {
    let mut out = Vec::new();
    let mut gz = oa_deflate::GzipWriter::new(1);
    let mut put = |b: &[u8]| {
        out.extend_from_slice(b);
        Ok::<(), ()>(())
    };
    gz.write(data, &mut put).unwrap();
    gz.finish(&mut put).unwrap();
    std::fs::write(path, out).unwrap();
}

/// The frames of `payloads`, each at its receive second.
fn frames(payloads: &[(i64, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (seq, (s, payload)) in payloads.iter().enumerate() {
        let mut frame = vec![0; payload.len() + 64];
        let n = oa_feed::frame::encode_frame(
            &mut frame,
            oa_feed::frame::Kind::Message as u8,
            0,
            seq as u64,
            ns(*s),
            ns(*s) / 1_000_000,
            payload,
        )
        .unwrap();
        out.extend_from_slice(frame.get(..n).unwrap());
    }
    out
}

fn record(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let mut tracks = Vec::new();
    for s in 0..SECONDS {
        tracks.extend_from_slice(&u32::try_from(s).unwrap().to_le_bytes());
        tracks.extend_from_slice(&ns(s).to_le_bytes());
        let held: &[u32] = if BROKEN.contains(&s) { &[B] } else { &[A, B] };
        tracks.extend_from_slice(&u32::try_from(held.len()).unwrap().to_le_bytes());
        for &addr in held {
            let (lat, lon) = at(addr, s);
            tracks.extend_from_slice(&addr.to_le_bytes());
            for v in [lat, lon, 35_000, 61_733, 0, 0] {
                tracks.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    gzip(&dir.join("tracks-0000.bin.gz"), &tracks);
    let mut flights = "header\n".to_string();
    // The offer of 19:59 is in our table only at 24:00.
    for (s, alt, state, to) in [
        (60, 35_000, 0, "-"),
        (1201, 37_000, 0, "-"),
        (1440, 37_000, 1, "ZTL/10"),
    ] {
        let _ = writeln!(
            flights,
            "{}\t{GUFI_HEX}\t{A:06X}\tZJX\tTST1\t2\t1\t{alt}\t0\t0\t0\tZJX/66\t{state}\t-\t{to}\t-\t0",
            ns(s)
        );
    }
    std::fs::write(dir.join("flights.tsv"), flights).unwrap();
    let mut joins = "header\n".to_string();
    for kind in ["address", "drawn", "own-full"] {
        let _ = writeln!(
            joins,
            "{kind}\t{GUFI_HEX}\t{A:06X}\t{}\t{}",
            ns(300),
            ns(2100)
        );
    }
    std::fs::write(dir.join("joins.tsv"), joins).unwrap();
    std::fs::write(dir.join("alerts.tsv"), "header\n").unwrap();
}

fn clip(path: &Path) {
    let mut payloads = Vec::new();
    for s in (0..SECONDS).filter(|s| !HOLE.contains(s)) {
        let mut reports = Reports::default();
        for (addr, name) in [(A, *b"TST1\0\0\0\0"), (B, *b"TST2\0\0\0\0")] {
            let (lat_e7, lon_e7) = at(addr, s);
            let row = Row {
                time_ns: ns(s),
                icao: addr,
                lat_e7,
                lon_e7,
                // Every other half minute the aircraft itself says what STARS says: our tracker is
                // the suspect, which the paths judge.
                gs_dkt: if s % 120 == 30 { 2000 } else { 1200 },
                track_ddeg: 900,
                callsign: name,
                ..ROW_EMPTY
            };
            oa_adsb::reports_push(&mut reports, &row);
        }
        let mut payload = Vec::new();
        oa_adsb::encode_payload(&mut payload, &reports, 0, 2).unwrap();
        payloads.push((s, payload));
    }
    std::fs::write(path, frames(&payloads)).unwrap();
}

/// One STARS record of `addr` for second `s`, `off` e7 degrees north of the aircraft, at `kt`.
fn tais(addr: u32, s: i64, off: i32, kt: i32) -> Vec<u8> {
    let (lat, lon) = at(addr, s);
    let degrees = |v: i32| f64::from(v) * 1e-7;
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ns2:TATrackAndFlightPlan xmlns:ns2=\"urn:us:gov:dot:faa:atm:terminal:entities:v4-0:tais:terminalautomationinformation\"><src>ZZA</src><record><track><trackNum>{}</trackNum><mrtTime>{}</mrtTime><lat>{:.7}</lat><lon>{:.7}</lon><reportedAltitude>35000</reportedAltitude><vx>{kt}</vx><vy>0</vy><acAddress>{addr:06X}</acAddress><adsb>{}</adsb></track><flightPlan><acid>TST{}</acid><assignedAltitude>35000</assignedAltitude><cps>C</cps></flightPlan><enhancedData><sfdpsGufi>made.up/1</sfdpsGufi></enhancedData></record></ns2:TATrackAndFlightPlan>",
        addr & 0xFF,
        clock(s),
        degrees(lat + off),
        degrees(lon),
        u8::from(addr == B),
        addr & 0xFF,
    )
    .into_bytes()
}

fn stars(dir: &Path) {
    let mut sent: Vec<(i64, Vec<u8>)> = Vec::new();
    for s in (5..SECONDS - 5).step_by(5) {
        // Every half minute one is 3 NM off or too fast, for both sides of the cut and the paths.
        let (off, kt) = match s % 60 {
            0 => (500_000, 120),
            30 => (0, 200),
            _ => (0, 120),
        };
        sent.push((s, tais(A, s, off, kt)));
        sent.push((s, tais(B, s, 0, 120)));
    }
    // No track of ours for this one: in the hole of the clip, before the cut.
    sent.push((1170, tais(0x00A0_0003, 1170, 0, 120)));
    // Of the first piece, received in the second.
    sent.push((1500, tais(A, 1082, 800_000, 120)));
    sent.sort_by_key(|x| x.0);
    // Two recordings, the second from 21:40 on: the first 20 minutes are not all a piece opens.
    let (first, second) = sent.split_at(sent.partition_point(|x| x.0 < 1300));
    for (from, of) in [("030000", first), ("032140", second)] {
        let name = format!("scds-stdds-20300102T{from}Z-0001.oaf.gz");
        gzip(&dir.join(name), &frames(of));
    }
}

fn flight(s: i64, body: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ns5:MessageCollection xmlns:ns5=\"http://www.faa.aero/nas/3.0\" xmlns:ns2=\"http://www.fixm.aero/base/3.0\"><message xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:type=\"ns5:FlightMessageType\"><flight xsi:type=\"ns5:NasFlightType\" centre=\"ZJX\" source=\"TH\" system=\"SLC\" timestamp=\"{}\"><gufi codeSpace=\"urn:uuid\">{GUFI}</gufi>{body}<flightIdentification xsi:type=\"ns5:NasFlightIdentificationType\" aircraftIdentification=\"TST1\"/><supplementalData><additionalFlightInformation><nameValue name=\"FDPS_GUFI\" value=\"made.up/1\"/></additionalFlightInformation></supplementalData></flight></message></ns5:MessageCollection>",
        clock(s)
    )
    .into_bytes()
}

fn sfdps(dir: &Path) {
    let controlled = "<controllingUnit unitIdentifier=\"ZJX\" sectorIdentifier=\"66\"/><flightStatus fdpsFlightStatus=\"ACTIVE\"/>";
    let altitude = |ft: i32| {
        format!("<assignedAltitude><simple uom=\"FEET\">{ft}</simple></assignedAltitude>")
    };
    let handoff = |event: &str, unit: &str| {
        format!("<enRoute><boundaryCrossings><handoff event=\"{event}\"><{unit} unitIdentifier=\"ZTL\" sectorIdentifier=\"10\"/></handoff></boundaryCrossings></enRoute>")
    };
    let mut sent = vec![
        (30, format!("{controlled}{}", altitude(35_000))),
        (1199, handoff("INITIATION", "receivingUnit")),
        (1200, altitude(37_000)),
        (1202, handoff("ACCEPTANCE", "acceptingUnit")),
    ];
    for s in (60..SECONDS - 60).step_by(30) {
        let (lat, lon) = at(A, s);
        sent.push((s, format!("<enRoute><position positionTime=\"{}\"><position><location><pos>{:.6} {:.6}</pos></location></position></position></enRoute>{controlled}", clock(s), f64::from(lat) * 1e-7, f64::from(lon) * 1e-7)));
    }
    sent.sort_by_key(|x| x.0);
    let sent: Vec<_> = sent
        .iter()
        .map(|(s, body)| (*s, flight(*s, body)))
        .collect();
    let name = "scds-sfdps-20300102T030000Z-0001.oaf.gz";
    gzip(&dir.join(name), &frames(&sent));
}

/// The files of the comparison of the run under `dir` in pieces of `minutes`.
fn compare(dir: &Path, minutes: &str) -> ([String; 5], String) {
    let out = dir.join(format!("out-{minutes}"));
    // seal-allow: the built comparator, on made-up files of a temp dir
    let run = Command::new(env!("CARGO_BIN_EXE_shadow-compare"))
        .env("OPENATCA_DATA", dir.join("data"))
        .args(["--pairs", "--piece-min", minutes, "--run"])
        .arg(dir.join("run"))
        .arg("--adsb")
        .arg(dir.join("clip.oaf"))
        .arg("--stdds-capture")
        .arg(dir.join("stdds"))
        .arg("--sfdps")
        .arg(dir.join("sfdps"))
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{said}");
    let files = [
        "report.txt",
        "judged.txt",
        "judged-wrong.tsv",
        "differences.tsv",
        "pairs.tsv",
    ];
    // seal-allow: reads back the reports written into the temp dir
    let files = files.map(|f| std::fs::read_to_string(out.join(f)).unwrap());
    (files, said)
}

// REQ: OA-MEAS-007
#[test]
fn a_run_compared_in_two_pieces_gives_the_files_of_the_run_compared_whole() {
    let dir = std::env::temp_dir().join(format!("oa-pieces-{}", std::process::id()));
    for sub in ["data", "stdds", "sfdps"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    std::fs::write(
        dir.join("data/.openatca-data-root"),
        b"openatca-data-root-v1\n",
    )
    .unwrap();
    record(&dir.join("run"));
    clip(&dir.join("clip.oaf"));
    stars(&dir.join("stdds"));
    sfdps(&dir.join("sfdps"));
    let (whole, one) = compare(&dir, "1440");
    let (halves, two) = compare(&dir, "20");
    assert!(one.contains("piece 1 of 1"), "{one}");
    assert!(two.contains("piece 2 of 2"), "{two}");
    // Each of what lies across the cut is in the comparison: without these lines the files could
    // be equal for holding nothing.
    let [report, judged, _, differences, pairs] = &whole;
    // A pair counted by its verdict, and one only written out.
    for kind in ["\tsuspect\t", "\tother\t"] {
        assert!(pairs.contains(kind), "{pairs}");
    }
    for line in [
        "class\tinput gap\t",
        "handoffs the center completed",
        "distributions of every matched pair",
        "path\t",
    ] {
        assert!(report.contains(line), "{line}: {report}");
    }
    assert!(judged.contains("judged\t"), "{judged}");
    // The record received late, 5 NM off, at 18:02.
    let late = format!("\t{}\t", (T0 + 1082) * 1000);
    assert!(differences.contains(&late), "{differences}");
    // The pairs come in the order the pieces saw them.
    let sorted = |file: &str| {
        let mut lines: Vec<String> = file.lines().map(str::to_string).collect();
        lines.sort();
        lines
    };
    for (a, b) in whole.iter().zip(&halves) {
        assert_eq!(sorted(a), sorted(b));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

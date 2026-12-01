#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
//! Unit tests with hand-made fixtures.

use crate::error::Reason;
use crate::metar::*;
use crate::units::*;
use crate::*;

fn metar(id: &str, obs: i64, receipt: &str, altim: &str, raw: &str) -> String {
    format!(
        r#"{{"icaoId":"{id}","receiptTime":"{receipt}","obsTime":{obs},"temp":1.1,"dewp":-1.1,"wdir":320,"wspd":4,"visib":"10+","altim":{altim},"metarType":"METAR","rawOb":"{raw}","lat":41.98,"lon":-87.9,"elev":201,"fltCat":"MVFR"}}"#
    )
}

const T0: i64 = 1_794_657_420; // 2026-11-14T11:57:00Z
const RCPT: &str = "2026-11-14T12:00:17.091Z";

fn arr(items: &[String]) -> Vec<u8> {
    format!("[{}]", items.join(",")).into_bytes()
}

fn load_metar(files: &[Vec<u8>]) -> (MetarTable, MetarStats, DedupeReport) {
    let mut t = new_metar_table();
    let mut s = MetarStats::default();
    for f in files {
        parse_metar(f, &mut t, &mut s).unwrap();
    }
    let d = finalize_metar(&mut t);
    (t, s, d)
}

fn good_metar(id: &str, obs: i64, altim: &str, raw_alt: &str) -> String {
    metar(
        id,
        obs,
        RCPT,
        altim,
        &format!("METAR {id} 141157Z 32004KT 10SM OVC023 01/M01 {raw_alt} RMK AO2"),
    )
}

// REQ: OA-AWC-001
#[test]
fn iso_time_is_strict() {
    assert_eq!(
        parse_iso_ms("2026-11-14T18:00:00Z"),
        Some(1_794_679_200_000)
    );
    assert_eq!(
        parse_iso_ms("2026-11-14T11:57:00.091Z"),
        Some(1_794_657_420_091)
    );
    assert_eq!(
        parse_iso_ms("2026-11-14T11:57:00.1Z"),
        Some(1_794_657_420_100)
    );
    for bad in [
        "2026-11-14T18:00:00",
        "2026-11-14 18:00:00Z",
        "2026-02-30T00:00:00Z",
        "2026-11-14T24:00:00Z",
        "2026-11-14T18:00:60Z",
        "2026-11-14T18:00:00.Z",
        "2026-11-14T18:00:00.1234Z",
        "1999-12-31T23:59:59Z",
        "2026-11-14T18:00:00+00:00",
        "",
    ] {
        assert_eq!(parse_iso_ms(bad), None, "{bad}");
    }
    assert_eq!(
        pack_ident("KORD", 3).map(unpack_ident).as_deref(),
        Some("KORD")
    );
    assert!(pack_ident("kord", 3).is_none());
    assert!(pack_ident("KO", 3).is_none());
    assert!(pack_ident("KORDX", 3).is_none());
}

// REQ: OA-AWC-002
#[test]
fn metar_fields_and_units() {
    let rec = metar(
        "KORD",
        T0,
        RCPT,
        "1023.1",
        "METAR KORD 141157Z 32004KT 10SM A3021 RMK AO2",
    );
    let (t, s, _) = load_metar(&[arr(&[rec])]);
    assert_eq!((s.records, s.accepted), (1, 1));
    assert_eq!(metar_len(&t), 1);
    assert_eq!(t.altim_dhpa[0], 10231);
    assert_eq!(metar_altim_hpa(&t, 0), Some(1023.1));
    assert_eq!(t.temp_dc[0], 11);
    assert_eq!(t.dewp_dc[0], -11);
    assert_eq!(t.wdir_deg[0], 320);
    assert_eq!(t.wspd_kt[0], 4);
    assert_eq!(t.wgst_kt[0], NONE_U16);
    assert_eq!(t.visib_sm100[0], 1000);
    assert_eq!(t.flags[0] & FLAG_VISIB_PLUS, FLAG_VISIB_PLUS);
    assert_eq!(t.lat_e5[0], 4_198_000);
    assert_eq!(t.elev_m[0], 201);
    assert_eq!(FLT_CAT_NAMES[t.flt_cat[0] as usize], "MVFR");
    assert!(metar_raw(&t, 0).starts_with("METAR KORD"));
    assert_eq!(unpack_ident(t.station[0]), "KORD");
    // Variable wind, a numeric visibility, and absent optional fields.
    let rec = r#"{"icaoId":"KMSN","receiptTime":"2026-11-14T12:00:17.091Z","obsTime":1794657420,"wdir":"VRB","wspd":3,"visib":2.5,"altim":null,"metarType":"SPECI","rawOb":"SPECI KMSN 141157Z VRB03KT 2 1/2SM","lat":43.1,"lon":-89.3,"elev":262}"#;
    let (t, s, _) = load_metar(&[format!("[{rec}]").into_bytes()]);
    assert_eq!(s.accepted, 1);
    assert_eq!(t.wdir_deg[0], WDIR_VRB);
    assert_eq!(t.visib_sm100[0], 250);
    assert_eq!(t.flags[0] & FLAG_VISIB_PLUS, 0);
    assert_eq!(t.altim_dhpa[0], NONE_U16);
    assert_eq!(t.kind[0], KIND_SPECI);
    assert_eq!(t.temp_dc[0], NONE_I16);
    assert_eq!(s.altim_missing, 1);
}

// REQ: OA-AWC-003
#[test]
fn rawob_altimeter_and_cross_check() {
    assert_eq!(
        raw_altimeter_dhpa("METAR KORD 141157Z A2992 RMK AO2"),
        Some(10132)
    );
    assert_eq!(
        raw_altimeter_dhpa("METAR CYYZ 141157Z 32004KT Q1021 NOSIG"),
        Some(10210)
    );
    assert_eq!(raw_altimeter_dhpa("METAR KORD 141157Z 32004KT 10SM"), None);
    // A group after RMK is not the altimeter.
    assert_eq!(raw_altimeter_dhpa("METAR KORD 141157Z RMK A2992"), None);
    assert_eq!(raw_altimeter_dhpa("METAR KORD A1000"), None); // 33.9 hPa: out of bounds
    let items = [
        good_metar("KAAA", T0, "1023.1", "A3021"), // agrees
        good_metar("KBBB", T0, "1023.1", "A3041"), // 0.7 hPa apart: disagrees
        good_metar("KCCC", T0, "1021", "Q1021"),   // agrees
        metar("KDDD", T0, RCPT, "1020.0", "METAR KDDD 141157Z 10SM"), // no group in rawOb
    ];
    let (t, s, _) = load_metar(&[arr(&items)]);
    assert_eq!(
        (s.altim_checked, s.altim_disagree, s.altim_no_raw),
        (3, 1, 1)
    );
    // The disagreeing row keeps its other fields but has no trusted altimeter.
    let b = t
        .station
        .iter()
        .position(|&x| unpack_ident(x) == "KBBB")
        .unwrap();
    assert_eq!(t.altim_dhpa[b], NONE_U16);
    assert_eq!(t.raw_altim_dhpa[b], 10298);
    assert_eq!(t.flags[b] & FLAG_ALTIM_WITHHELD, FLAG_ALTIM_WITHHELD);
    assert_eq!(t.wspd_kt[b], 4);
    assert_eq!(metar_altim_hpa(&t, b), None);
    let a = t
        .station
        .iter()
        .position(|&x| unpack_ident(x) == "KAAA")
        .unwrap();
    assert!(metar_altim_hpa(&t, a).is_some());
}

// REQ: OA-AWC-004
#[test]
fn metar_duplicates_are_removed_deterministically() {
    let a = good_metar("KORD", T0, "1023.1", "A3021");
    let a_late = metar(
        "KORD",
        T0,
        "2026-11-14T12:05:00.000Z",
        "1023.1",
        "METAR KORD 141157Z 32004KT 10SM OVC023 01/M01 A3021 RMK AO2 CORRECTED",
    );
    let b = good_metar("KORD", T0 + 3600, "1022.0", "A3018");
    let speci =
        good_metar("KORD", T0, "1023.1", "A3021").replace("\"METAR\",\"rawOb", "\"SPECI\",\"rawOb");
    let f1 = arr(&[a.clone(), b.clone()]);
    let f2 = arr(&[a.clone(), a_late.clone(), speci]);
    let (t12, s12, d12) = load_metar(&[f1.clone(), f2.clone()]);
    let (t21, _, d21) = load_metar(&[f2, f1]);
    assert_eq!(t12, t21, "file order must not matter");
    assert_eq!(d12, d21);
    assert_eq!(s12.accepted, 5);
    assert_eq!(d12.rows_in, 5);
    // Kept: KORD METAR at T0, KORD SPECI at T0, KORD METAR at T0+3600.
    assert_eq!(
        (d12.rows_kept, d12.duplicates, d12.conflicting_keys),
        (3, 2, 1)
    );
    // The copy with the later receipt time won.
    assert!(metar_raw(&t12, 0).ends_with("CORRECTED"));
    // Finalizing again changes nothing.
    let mut again = t12.clone();
    let d = finalize_metar(&mut again);
    assert_eq!((d.duplicates, again), (0, t12));
}

// REQ: OA-AWC-006
#[test]
fn indicated_altitude_follows_the_isa_relation() {
    let same = indicated_altitude_ft(5000.0, ISA_SEA_LEVEL_HPA).unwrap();
    assert!((same - 5000.0).abs() < 0.5, "{same}");
    // 1023.1 hPa is 9.85 hPa above standard: about 270 ft more at the surface.
    let up = indicated_altitude_ft(0.0, 1023.1).unwrap();
    assert!((260.0..275.0).contains(&up), "{up}");
    // Below standard the indication is lower: 0.5 inHg is about 463 ft near the surface.
    let down = indicated_altitude_ft(0.0, 29.42 * HPA_PER_INHG).unwrap();
    assert!((-475.0..-455.0).contains(&down), "{down}");
    assert!(indicated_altitude_ft(0.0, 500.0).is_none());
    assert!(indicated_altitude_ft(0.0, f64::NAN).is_none());
    assert!(indicated_altitude_ft(40_000.0, 1013.0).is_none());
}

// REQ: OA-AWC-007
#[test]
fn bad_metar_records_are_refused_and_counted_by_reason() {
    let ok = good_metar("KORD", T0, "1023.1", "A3021");
    let items = [
        ok.clone(),
        "5".to_string(),                                            // not-object
        ok.replace("\"icaoId\":\"KORD\",", ""),                     // missing-field
        ok.replace("KORD\",\"receiptTime", "kord\",\"receiptTime"), // bad-ident
        ok.replace("\"altim\":1023.1", "\"altim\":1500.0"),         // out-of-range
        ok.replace("\"temp\":1.1", "\"temp\":\"warm\""),            // bad-type
        ok.replace("2026-11-14T12:00:17.091Z", "yesterday"),        // bad-time
        ok.replace("\"METAR\",\"rawOb", "\"TAF\",\"rawOb"),         // unknown-code
        ok.replace("\"lat\":41.98", "\"lat\":91.0"),                // out-of-range
        ok.replace("\"obsTime\":1794657420", "\"obsTime\":5"),      // out-of-range
    ];
    let (t, s, d) = load_metar(&[arr(&items)]);
    assert_eq!((s.records, s.accepted), (10, 1));
    assert_eq!(metar_len(&t), 1);
    assert_eq!(d.rows_kept, 1);
    let c = s.refused;
    assert_eq!(c[Reason::NotObject as usize], 1);
    assert_eq!(c[Reason::MissingField as usize], 1);
    assert_eq!(c[Reason::BadIdent as usize], 1);
    assert_eq!(c[Reason::OutOfRange as usize], 3);
    assert_eq!(c[Reason::BadType as usize], 1);
    assert_eq!(c[Reason::BadTime as usize], 1);
    assert_eq!(c[Reason::UnknownCode as usize], 1);
    assert_eq!(c.iter().sum::<u32>(), 9);
}

// REQ: OA-AWC-008
#[test]
fn a_bad_file_is_refused_whole_and_changes_nothing() {
    let mut t = new_metar_table();
    let mut s = MetarStats::default();
    let ok = arr(&[good_metar("KORD", T0, "1023.1", "A3021")]);
    parse_metar(&ok, &mut t, &mut s).unwrap();
    let before = (t.clone(), s);
    assert!(matches!(
        parse_metar(b"[{\"icaoId\":", &mut t, &mut s),
        Err(ParseError::Json(_))
    ));
    assert_eq!(
        parse_metar(b"{}", &mut t, &mut s),
        Err(ParseError::NotArray)
    );
    assert!(parse_metar(b"", &mut t, &mut s).is_err());
    let big = format!("[{}]", vec!["1"; MAX_RECORDS_PER_FILE + 1].join(","));
    assert_eq!(
        parse_metar(big.as_bytes(), &mut t, &mut s),
        Err(ParseError::TooManyRecords)
    );
    assert_eq!((t, s), before);
    // The table row limit is checked before anything is appended.
    let doc = oa_json::parse(b"[1,2,3]", &oa_json::DEFAULT_LIMITS).unwrap();
    assert_eq!(
        crate::pool::top_array(&doc, MAX_TABLE_ROWS - 2, 10, MAX_TABLE_ROWS),
        Err(ParseError::TableFull)
    );
    assert!(crate::pool::top_array(&doc, MAX_TABLE_ROWS - 3, 10, MAX_TABLE_ROWS).is_ok());
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn run_all(bytes: &[u8]) {
    let (mut m, mut ms) = (new_metar_table(), MetarStats::default());
    let _ = parse_metar(bytes, &mut m, &mut ms);
    let _ = finalize_metar(&mut m);
}

// REQ: OA-AWC-015
#[test]
fn no_input_panics() {
    let samples: Vec<Vec<u8>> = vec![arr(&[good_metar("KORD", T0, "1023.1", "A3021")])];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for s in &samples {
        for n in 0..s.len() {
            run_all(&s[..n]);
        }
        for _ in 0..400 {
            let mut m = s.clone();
            for _ in 0..1 + rng.next() % 4 {
                let at = (rng.next() as usize) % m.len();
                m[at] = (rng.next() & 0xFF) as u8;
            }
            run_all(&m);
        }
    }
    for junk in [
        &b"null"[..],
        b"[null,[],{},\"x\",1e999,-0]",
        b"[{\"coords\":[[[[]]]]}]",
        b"\xff\xfe",
    ] {
        run_all(junk);
    }
}

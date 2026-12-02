//! The CIFP in the product's MSAW: how a session loads it, what it refuses, what it makes of it
//! (airport terminal areas and corridors, through the same provider the net runs on) and what it
//! publishes. Every record is written by hand; no FAA file is read.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use oa_msaw::{SamplePoint, FLOOR_NONE, KB_APPROACH};

use crate::msaw_bridge::{regional_msaw_cycle, regional_msaw_new, RegionalMsaw};
use crate::msaw_provider::cifp::records::{airport, file, leg, runway, waypoint};
use crate::msaw_provider::floors::ObstacleIndex;
use crate::msaw_provider::regional::{
    load_regional_data, CifpSource, RegionalData, RegionalDataLimits, RegionalDataPaths,
    RegionalSourceKind, WeatherAdmission,
};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(1);
const MPD: f64 = 111_194.926_644_558_74;

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    /// A configuration with `extra` lines appended.
    fn new(extra: &str) -> Self {
        let id = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("oa-regional-cifp-{}-{id}", std::process::id()));
        std::fs::create_dir_all(root.join("tiles")).unwrap();
        let config = include_str!("../../../oa-msaw/testdata/dev.cfg")
            .replace("alert_log_capacity = 262144", "alert_log_capacity = 4096")
            .replace("skip_log_capacity = 262144", "skip_log_capacity = 4096");
        std::fs::write(root.join("dev.cfg"), format!("{config}\n{extra}\n")).unwrap();
        Self { root }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn load(&self, cifp: Option<CifpSource>) -> Result<RegionalData, String> {
        load_regional_data(
            &RegionalDataPaths {
                config: self.root.join("dev.cfg"),
                terrain_dir: Some(self.root.join("tiles")),
                dof_files: Vec::new(),
                metar_files: Vec::new(),
                chart: None,
                cifp,
            },
            RegionalDataLimits::default(),
            WeatherAdmission { cutoff_ms: 0 },
        )
    }

    /// The CIFP file with the digest its bytes really have.
    fn cifp(&self, bytes: &[u8]) -> CifpSource {
        CifpSource {
            path: self.write("FAACIFP18", bytes),
            sha256_hex: oa_sha256::to_hex(&oa_sha256::sha256(bytes)),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// KTST with two runways (18/36 north-south, 09/27 east-west) and approaches to 36 and 09, and a
/// second airport far south.
fn records() -> Vec<String> {
    let faf = |id: &str, fix: &str, alt: &str, angle: &str| {
        vec![
            leg(&format!("KTST F {id} I - 010 {fix} E__F @ {alt} -")),
            leg(&format!(
                "KTST F {id} I - 020 - - - - {}",
                if angle.is_empty() { "-" } else { angle }
            )),
        ]
    };
    let mut v = vec![
        airport("KTST", 'Y', "N41270000", "W087330000", "00600"),
        airport("KAAA", 'Y', "N40000000", "W087000000", "00500"),
        runway("KTST 36 06000 3560 N41240000 W087300000 00610 55 150"),
        runway("KTST 18 06000 1760 N41300000 W087300000 00600 50 150"),
        runway("KTST 09 05000 0860 N41270000 W087360000 00605 50 100"),
        runway("KTST 27 05000 2660 N41270000 W087330000 00603 50 100"),
        waypoint("KTST", "FAF36", "N41202400", "W087300000"),
        waypoint("KTST", "FAF09", "N41270000", "W087400000"),
    ];
    v.extend(faf("I36", "FAF36", "02500", "-300"));
    v.extend(faf("I09", "FAF09", "02600", "-300"));
    v
}

fn cifp_bytes() -> Vec<u8> {
    file(&records())
}

const KTST: &str = "cifp_airport = KTST";

/// Flat 100-ft terrain over 41.0 to 41.8 N and 88.0 to 87.0 W.
fn flat_terrain() -> oa_tiff::TileSet {
    oa_tiff::TileSet {
        tiles: vec![oa_tiff::Grid {
            width: 100,
            height: 80,
            lon0: -88.0,
            lat0: 41.8,
            dlon: 0.01,
            dlat: 0.01,
            elev: vec![100.0; 100 * 80],
            nodata_count: 0,
            point_registered: false,
            crs: 4269,
            vertical_cs: None,
        }],
    }
}

fn point(lat: f64, lon: f64, track_deg: i16) -> SamplePoint {
    SamplePoint {
        lat_e7: (lat * 1e7).round() as i32,
        lon_e7: (lon * 1e7).round() as i32,
        radius_m: 10.0,
        track_deg,
    }
}

fn run_cycle(service: &mut RegionalMsaw, at_ns: i64) -> crate::msaw_bridge::RegionalMsawFrame {
    let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
    let mut inhibits = oa_safety::inhibit::inhibits_new();
    regional_msaw_cycle(service, at_ns, &[], &mut states, &mut inhibits).unwrap()
}

// REQ: OA-MSAW-059, OA-MSAW-060, OA-MSAW-090
#[test]
fn the_loaded_cifp_is_published_with_its_name_digest_and_counts_on_every_frame() {
    let fixture = Fixture::new(KTST);
    let bytes = cifp_bytes();
    let data = fixture.load(Some(fixture.cifp(&bytes))).unwrap();
    let digest = oa_sha256::sha256(&bytes);
    let cifp = data.provenance.cifp.clone().unwrap();
    assert_eq!(cifp.name, "FAACIFP18");
    assert_eq!(cifp.sha256, digest);
    assert_eq!(cifp.counts.airport_areas, 2);
    assert_eq!(cifp.counts.airports_in_scope, 1);
    assert_eq!(cifp.counts.approach_corridors, 2);
    assert_eq!(cifp.counts.refused_records, 0);
    let evidence = data
        .provenance
        .sources
        .iter()
        .find(|s| s.kind == RegionalSourceKind::Cifp)
        .unwrap();
    assert_eq!(evidence.sha256, digest);
    assert_eq!(evidence.bytes, bytes.len() as u64);
    // The frame carries it every cycle.
    let mut service = regional_msaw_new(data, 8).unwrap();
    assert_eq!(
        run_cycle(&mut service, 2_000_000_000).cifp,
        Some(cifp.clone())
    );
    assert_eq!(run_cycle(&mut service, 3_000_000_000).cifp, Some(cifp));
    // It is part of the identity of the inputs.
    let other = Fixture::new("");
    assert_ne!(
        other.load(None).unwrap().provenance.manifest_sha256,
        fixture
            .load(Some(fixture.cifp(&bytes)))
            .unwrap()
            .provenance
            .manifest_sha256
    );
}

// REQ: OA-MSAW-090
#[test]
fn a_session_with_no_cifp_runs_and_publishes_none() {
    let fixture = Fixture::new("");
    let data = fixture.load(None).unwrap();
    assert!(data.provenance.cifp.is_none());
    assert!(data.settings.msaw.corridors.is_empty());
    let mut service = regional_msaw_new(data, 8).unwrap();
    assert_eq!(run_cycle(&mut service, 2_000_000_000).cifp, None);
    let mut synthetic = crate::msaw_bridge::regional_msaw_synthetic(8).unwrap();
    assert_eq!(run_cycle(&mut synthetic, 2_000_000_000).cifp, None);
}

// REQ: OA-MSAW-059
#[test]
fn an_airport_area_holds_a_point_inside_its_circle_and_the_provider_gives_its_clearance() {
    let fixture = Fixture::new("");
    let mut data = fixture.load(Some(fixture.cifp(&cifp_bytes()))).unwrap();
    data.floors
        .replace_floor_data_for_test(&flat_terrain(), None);
    // KTST: 5 NM circle at 41.45 N, 87.55 W, 3,000 ft above its 600 ft elevation, 200 ft.
    let inside = data.floors.floor_at(&point(41.45, -87.55, -1)).unwrap();
    assert_eq!(
        (inside.apt_clearance_ft, inside.apt_ceiling_ft),
        (200, 3600)
    );
    let edge_in = data
        .floors
        .floor_at(&point(41.45 + 4.0 * 1852.0 / MPD, -87.55, -1))
        .unwrap();
    assert_eq!(edge_in.apt_clearance_ft, 200);
    let outside = data
        .floors
        .floor_at(&point(41.45 + 6.0 * 1852.0 / MPD, -87.55, -1))
        .unwrap();
    assert_eq!(
        (outside.apt_clearance_ft, outside.apt_ceiling_ft),
        (FLOOR_NONE, FLOOR_NONE)
    );
    // Without the file no area exists.
    let mut bare = Fixture::new("").load(None).unwrap();
    bare.floors
        .replace_floor_data_for_test(&flat_terrain(), None);
    assert_eq!(
        bare.floors
            .floor_at(&point(41.45, -87.55, -1))
            .unwrap()
            .apt_clearance_ft,
        FLOOR_NONE
    );
}

// REQ: OA-MSAW-060
#[test]
fn the_corridors_of_the_named_airport_are_in_the_net_s_configuration_and_hold_the_approach() {
    let fixture = Fixture::new(KTST);
    let data = fixture.load(Some(fixture.cifp(&cifp_bytes()))).unwrap();
    // Two approaches, four strips (the runways with an approach and the two ends the opposite of
    // one) and two departures (those two ends).
    assert_eq!(data.settings.msaw.corridors.len(), 2 + 4 + 2);
    let index = oa_msaw::corridor_index_new(&data.settings.msaw).unwrap();
    // Inbound to runway 36, 2,000 m south of its threshold on the extended centreline: in the
    // approach corridor and no other.
    let hit = oa_msaw::corridor_hit_at(
        &data.settings.msaw,
        &index,
        &point(41.4 - 2000.0 / MPD, -87.5, 0),
    )
    .unwrap();
    assert_eq!(hit.kinds, KB_APPROACH);
    assert!(hit.surface_ft.is_some());
    // The same point for a track going the other way, and a point 3 km abeam: none.
    assert!(oa_msaw::corridor_hit_at(
        &data.settings.msaw,
        &index,
        &point(41.4 - 2000.0 / MPD, -87.5, 180)
    )
    .is_none());
    assert!(oa_msaw::corridor_hit_at(
        &data.settings.msaw,
        &index,
        &point(41.4 - 2000.0 / MPD, -87.5 + 3000.0 / (MPD * 0.75), 0)
    )
    .is_none());
}

// REQ: OA-MSAW-060, OA-MSAW-058
#[test]
fn an_obstacle_under_the_cifp_approach_surface_is_left_out_for_the_aligned_track_only() {
    let fixture = Fixture::new(KTST);
    let mut data = fixture.load(Some(fixture.cifp(&cifp_bytes()))).unwrap();
    let (lat, lon): (f64, f64) = (41.4 - 2000.0 / MPD, -87.5);
    let (la, lo) = ((lat * 1e7).round() as i32, (lon * 1e7).round() as i32);
    // One obstacle low under the surface (about 900 ft there) and one above it.
    let obstacles = ObstacleIndex::from_points([(la, lo, 500)].into_iter());
    data.floors
        .replace_floor_data_for_test(&flat_terrain(), Some(obstacles));
    let aligned = data.floors.floor_at(&point(lat, lon, 0)).unwrap();
    assert_eq!(aligned.obstacle_ft, FLOOR_NONE);
    let unaligned = data.floors.floor_at(&point(lat, lon, 90)).unwrap();
    assert_eq!(unaligned.obstacle_ft, 500);
    let tall = ObstacleIndex::from_points([(la, lo, 1500)].into_iter());
    data.floors
        .replace_floor_data_for_test(&flat_terrain(), Some(tall));
    assert_eq!(
        data.floors
            .floor_at(&point(lat, lon, 0))
            .unwrap()
            .obstacle_ft,
        1500
    );
}

// REQ: OA-MSAW-090
#[test]
fn a_cifp_whose_digest_differs_is_refused_and_so_is_a_missing_one() {
    let fixture = Fixture::new(KTST);
    let mut source = fixture.cifp(&cifp_bytes());
    source.sha256_hex = oa_sha256::to_hex(&oa_sha256::sha256(b"another file"));
    let error = fixture.load(Some(source)).err().unwrap();
    assert!(error.contains("digest differs"), "{error}");
    let missing = CifpSource {
        path: fixture.root.join("absent"),
        sha256_hex: oa_sha256::to_hex(&oa_sha256::sha256(b"x")),
    };
    let error = fixture.load(Some(missing)).err().unwrap();
    assert!(error.contains("absent"), "{error}");
}

// REQ: OA-MSAW-090
#[test]
fn a_file_that_is_not_the_declared_one_is_refused_as_that_even_if_it_is_not_a_cifp() {
    use crate::msaw_provider::regional::Hashed;
    use std::io::{BufRead, Read};
    let fixture = Fixture::new("");
    // The parser gives up at the first line; the digest is still of the whole file.
    let mut not_cifp = b"this is not a CIFP\n".to_vec();
    not_cifp.extend(std::iter::repeat_n(b'x', 200_000));
    let mut source = fixture.cifp(&not_cifp);
    let error = fixture.load(Some(source.clone())).err().unwrap();
    assert!(!error.contains("digest differs"), "{error}");
    source.sha256_hex = oa_sha256::to_hex(&oa_sha256::sha256(b"another file"));
    let error = fixture.load(Some(source)).err().unwrap();
    assert!(error.contains("digest differs"), "{error}");
    // The reader hashes what it hands on and what is left, to the byte.
    let data: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    let mut reader = Hashed::new(&data[..], 1 << 20);
    let mut first = [0u8; 100];
    reader.read_exact(&mut first).unwrap();
    assert_eq!(first[..], data[..100]);
    assert_eq!(reader.fill_buf().unwrap().first(), Some(&data[100]));
    let (len, digest) = reader.finish().unwrap();
    assert_eq!(len, 70_000);
    assert_eq!(digest, oa_sha256::sha256(&data));
    // A file past the limit is seen to be: one byte more than the limit is read and counted.
    let (len, digest) = Hashed::new(&data[..], 1000).finish().unwrap();
    assert_eq!(len, 1001);
    assert_eq!(digest, oa_sha256::sha256(&data[..1001]));
    let (len, _) = Hashed::new(&data[..1000], 1000).finish().unwrap();
    assert_eq!(len, 1000);
    // The limit itself is within it and one byte past is not.
    use crate::msaw_provider::regional::within_limit;
    assert!(within_limit(999, 1000));
    assert!(within_limit(1000, 1000));
    assert!(!within_limit(1001, 1000));
}

// REQ: OA-MSAW-090
#[test]
fn a_malformed_cifp_is_refused() {
    let fixture = Fixture::new("");
    // Not a CIFP at all.
    let error = fixture
        .load(Some(fixture.cifp(b"this is not a CIFP\n")))
        .err()
        .unwrap();
    assert!(error.contains("FAACIFP18"), "{error}");
    // An empty file.
    assert!(fixture.load(Some(fixture.cifp(b""))).is_err());
    // A header that declares more records than the file holds.
    let mut text = String::from_utf8(cifp_bytes()).unwrap();
    text.truncate(text.len() - 133);
    assert!(fixture.load(Some(fixture.cifp(text.as_bytes()))).is_err());
    // A CIFP with no airport in it is not one to run on.
    let none = file(&[waypoint("KTST", "FAF36", "N41202400", "W087300000")]);
    let error = fixture.load(Some(fixture.cifp(&none))).err().unwrap();
    assert!(error.contains("no airport"), "{error}");
}

// REQ: OA-MSAW-060
#[test]
fn a_named_airport_the_file_lacks_a_cifp_airport_line_with_no_file_and_a_margin_are_refused() {
    let fixture = Fixture::new("cifp_airport = KNOPE");
    let error = fixture
        .load(Some(fixture.cifp(&cifp_bytes())))
        .err()
        .unwrap();
    assert!(error.contains("KNOPE"), "{error}");
    // The configuration names an airport and the session declares no file.
    let fixture = Fixture::new(KTST);
    let error = fixture.load(None).err().unwrap();
    assert!(error.contains("no CIFP row"), "{error}");
    // The margin needs an area the regional session does not have.
    let fixture = Fixture::new("cifp_area_margin_nm = 10");
    let error = fixture
        .load(Some(fixture.cifp(&cifp_bytes())))
        .err()
        .unwrap();
    assert!(error.contains("cifp_area_margin_nm"), "{error}");
}

// REQ: OA-MSAW-090
#[test]
fn a_service_is_refused_for_cifp_settings_the_data_did_not_load() {
    let fixture = Fixture::new(KTST);
    let mut data = fixture.load(Some(fixture.cifp(&cifp_bytes()))).unwrap();
    data.provenance.cifp = None;
    let error = regional_msaw_new(data, 8).err().unwrap();
    assert!(error.contains("corridor-loading adapter"), "{error}");
}

// REQ: OA-MSAW-059, OA-MSAW-060
#[test]
fn what_the_cifp_left_out_is_counted_in_what_the_session_publishes() {
    let fixture = Fixture::new(KTST);
    let mut v = records();
    // A record the parser refuses, an approach naming no runway and an airport with no elevation.
    v.push(airport("KBAD", 'Y', "N4A000000", "W087000000", "00500"));
    v.push(airport("KNOE", 'Y', "N40500000", "W087000000", ""));
    v.push(leg("KTST F VOR-A I - 010 FAF36 E__F @ 02200 -"));
    let data = fixture.load(Some(fixture.cifp(&file(&v)))).unwrap();
    let counts = data.provenance.cifp.unwrap().counts;
    assert_eq!(counts.refused_records, 1);
    assert_eq!(counts.refused_airport_no_elevation, 1);
    assert_eq!(counts.refused_approach_no_runway, 1);
    assert_eq!(counts.airport_areas, 2);
}

// REQ: OA-MSAW-090
#[test]
fn the_manifest_declares_the_cifp_with_its_digest_and_refuses_a_bad_row() {
    let fixture = Fixture::new(KTST);
    let bytes = cifp_bytes();
    fixture.write("FAACIFP18", &bytes);
    let digest = oa_sha256::to_hex(&oa_sha256::sha256(&bytes));
    let manifest = |rows: &str| {
        fixture.write(
            "inputs.tsv",
            format!("OA-MSAW-INPUTS\t1\nCONFIG\tdev.cfg\nTERRAIN\ttiles\n{rows}").as_bytes(),
        )
    };
    let path = manifest(&format!("CIFP\t{digest}\tFAACIFP18\n"));
    let (data, _) = crate::msaw_bridge::load_msaw_manifest(&path, 0).unwrap();
    assert_eq!(data.provenance.cifp.unwrap().counts.airport_areas, 2);
    let wrong = oa_sha256::to_hex(&oa_sha256::sha256(b"other"));
    for (rows, why) in [
        (format!("CIFP\t{wrong}\tFAACIFP18\n"), "digest differs"),
        (
            format!("CIFP\t{}\tFAACIFP18\n", digest.to_uppercase()),
            "64 lower-case hex",
        ),
        (
            format!("CIFP\t{}\tFAACIFP18\n", &digest[..63]),
            "64 lower-case hex",
        ),
        (
            format!("CIFP\t{digest}\tFAACIFP18\nCIFP\t{digest}\tFAACIFP18\n"),
            "duplicate",
        ),
        (format!("CIFP\t{digest}\tgone\n"), "gone"),
    ] {
        let path = manifest(&rows);
        let error = crate::msaw_bridge::load_msaw_manifest(&path, 0)
            .err()
            .unwrap();
        assert!(error.contains(why), "{rows}: {error}");
    }
}

/// A figure of this process's `/proc/self/status` in kibibytes: `VmHWM` (the peak resident memory so
/// far) or `VmRSS` (the resident memory now).
fn status_kib(name: &str) -> u64 {
    // seal-allow: this process's own /proc status; it holds no sealed data.
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix(name))
                .and_then(|v| v.split_whitespace().next()?.parse().ok())
        })
        .unwrap_or(0)
}

/// Loads the FAA's whole-country CIFP named by `OPENATCA_CIFP` through the loader a session uses,
/// with the airports named by `OPENATCA_CIFP_AIRPORTS` (`3`: KORD, KMDW and KATL; `64`: the first 64
/// with an approach, the most a configuration names; `all`: every one, built without the loader), and prints aggregates only (counts, time, memory), never a record.
/// Run by hand, one per process so that the peak is its own: `OPENATCA_CIFP=<file> cargo test
/// --release -p oa-regional-session --lib real_cifp -- --ignored --nocapture`.
// REQ: OA-MSAW-059, OA-MSAW-060
#[test]
#[ignore = "needs OPENATCA_CIFP: the FAA's FAACIFP18"]
fn real_cifp_aggregates() {
    let path = std::env::var("OPENATCA_CIFP").expect("OPENATCA_CIFP");
    let which = std::env::var("OPENATCA_CIFP_AIRPORTS").unwrap_or_else(|_| "3".into());
    if which == "all" {
        // Every airport with an approach named, built from the stream (a configuration names 64 at
        // most, so this is not a session's path): the most the build ever holds.
        let start = std::time::Instant::now();
        let held = crate::msaw_provider::cifp::Held::read(
            // seal-allow: the local-only real-CIFP aggregate test reads the FAA file by hand.
            std::io::BufReader::new(std::fs::File::open(&path).unwrap()),
            "real",
        )
        .unwrap();
        let read_s = start.elapsed().as_secs_f64();
        let named = held.ifr_idents();
        let build = crate::msaw_provider::cifp::build(
            &held,
            &crate::msaw_provider::cifp::CifpParams {
                airport_area_nm: 5.0,
                airport_area_ceiling_ft_agl: 3000,
                airport_area_clearance_ft: 200,
                approach_half_width_nm: 1.0,
                named: &named,
                area: None,
                room: usize::MAX,
                max_airports: usize::MAX,
                accepts: &|_| true,
            },
        )
        .unwrap();
        let peak = status_kib("VmHWM:");
        drop(held);
        println!(
            "build with all {} airports named: read_s {read_s:.2} corridors {} peak_rss_mib {} \
             steady_rss_mib {} counts {:?}",
            named.len(),
            build.corridors.len(),
            peak / 1024,
            status_kib("VmRSS:") / 1024,
            build.counts
        );
        return;
    }
    let airports: Vec<String> = if which == "64" {
        let held = crate::msaw_provider::cifp::Held::read(
            // seal-allow: the local-only real-CIFP aggregate test reads the FAA file by hand.
            std::io::BufReader::new(std::fs::File::open(&path).unwrap()),
            "real",
        )
        .unwrap();
        held.ifr_idents().into_iter().take(64).collect()
    } else {
        ["KORD", "KMDW", "KATL"].map(String::from).to_vec()
    };
    let config: String = airports
        .iter()
        .map(|a| format!("cifp_airport = {a}\n"))
        .collect();
    let fixture = Fixture::new(&config);
    let source = CifpSource {
        path: PathBuf::from(&path),
        sha256_hex: sha256_file(&path),
    };
    let before = status_kib("VmRSS:");
    let start = std::time::Instant::now();
    let data = fixture.load(Some(source)).unwrap();
    let load_s = start.elapsed().as_secs_f64();
    let (peak, steady) = (status_kib("VmHWM:"), status_kib("VmRSS:"));
    println!(
        "loader with {which} airports ({} named): load_s {load_s:.2} corridors {} peak_rss_mib {} \
         rss_before_mib {} steady_rss_mib {} counts {:?}",
        airports.len(),
        data.settings.msaw.corridors.len(),
        peak / 1024,
        before / 1024,
        steady / 1024,
        data.provenance.cifp.unwrap().counts
    );
}

/// The lower-case hex SHA-256 of a file, read as a stream.
fn sha256_file(path: &str) -> String {
    // seal-allow: the local-only real-CIFP aggregate test reads the FAA file by hand.
    let digest = oa_sha256::sha256_reader(std::fs::File::open(path).unwrap()).unwrap();
    oa_sha256::to_hex(&digest)
}

// REQ: OA-MSAW-090
#[test]
fn cifp_settings_need_a_loaded_cifp_and_the_margin_is_never_taken() {
    use crate::msaw_bridge::refuse_unloaded_cifp;
    let config = include_str!("../../../oa-msaw/testdata/dev.cfg");
    let parse = |extra: &str| {
        crate::msaw_provider::config::parse_config(&format!("{config}\n{extra}\n")).unwrap()
    };
    let (none, named, margin) = (
        parse(""),
        parse("cifp_airport = KTST"),
        parse("cifp_area_margin_nm = 10"),
    );
    assert!(refuse_unloaded_cifp(&none, false).is_ok());
    assert!(refuse_unloaded_cifp(&none, true).is_ok());
    assert!(refuse_unloaded_cifp(&named, false).is_err());
    assert!(refuse_unloaded_cifp(&named, true).is_ok());
    assert!(refuse_unloaded_cifp(&margin, false).is_err());
    assert!(refuse_unloaded_cifp(&margin, true).is_err());
}

// REQ: OA-MSAW-060
#[test]
fn the_corridors_of_the_cifp_take_the_room_the_configuration_leaves_and_no_more() {
    use crate::msaw_provider::regional::corridor_room;
    let most = oa_msaw::MAX_CORRIDORS;
    assert_eq!(corridor_room(0), most);
    assert_eq!(corridor_room(3), most - 3);
    assert_eq!(corridor_room(most), 0);
    assert_eq!(corridor_room(most + 5), 0);
    // The configuration's own corridors come first and stay: the CIFP's are added after them.
    let fixture = Fixture::new(&format!(
        "corridor = 41.9 -87.9 90 5000 300 2000 600 2500\n{KTST}"
    ));
    let data = fixture.load(Some(fixture.cifp(&cifp_bytes()))).unwrap();
    let corridors = &data.settings.msaw.corridors;
    assert_eq!(corridors.len(), 1 + 2 + 4 + 2);
    assert_eq!(corridors[0].thr_lat_e7, 419_000_000);
    assert_eq!(corridors[1].kind, oa_msaw::CK_APPROACH);
}

// REQ: OA-MSAW-060
#[test]
fn a_corridor_the_core_refuses_is_counted_and_not_given_to_it() {
    let fixture = Fixture::new("cifp_airport = KPOL");
    let mut v = records();
    // An airport at 89 N: its corridors lie beyond the 85 degrees the core takes.
    v.extend([
        airport("KPOL", 'Y', "N89000000", "W087000000", "00100"),
        runway("KPOL 36 05000 3560 N88540000 W087000000 00100 50 100"),
        runway("KPOL 18 05000 1760 N89000000 W087000000 00100 50 100"),
        leg("KPOL F I36 I - 010 NOWHR E__F @ 03000 -"),
    ]);
    let data = fixture.load(Some(fixture.cifp(&file(&v)))).unwrap();
    let counts = data.provenance.cifp.unwrap().counts;
    // The approach (so no strip for 36 follows it), and the strip and the departure of 18.
    assert_eq!(counts.refused_corridor_invalid, 3);
    assert_eq!(
        counts.approach_corridors + counts.runway_corridors + counts.departure_corridors,
        0
    );
    assert!(data.settings.msaw.corridors.is_empty());
}

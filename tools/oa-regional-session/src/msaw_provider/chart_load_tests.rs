//! The minimum-altitude chart in the product's MSAW: how a session loads it, what it refuses and
//! what it publishes. The chart only counts and lists a track as below it; it is never an alert.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use oa_msaw::{MsawTrack, SkipWhy};
use oa_safety::net::NetReport;

use crate::msaw_bridge::{regional_msaw_cycle, regional_msaw_new, RegionalMsaw};
use crate::msaw_provider::floors::ObstacleIndex;
use crate::msaw_provider::regional::{
    load_regional_data, ChartSource, RegionalData, RegionalDataLimits, RegionalDataPaths,
    RegionalSourceKind, WeatherAdmission,
};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(1);

const NIL: &str = r#" xsi:nil="true" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;

/// One sector of the fixture chart: name, minimum altitude and its exterior ring as
/// (longitude, latitude) vertices; the builder closes the ring unless told not to.
struct Sector {
    name: &'static str,
    alt: i32,
    ring: Vec<(f64, f64)>,
}

fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<(f64, f64)> {
    vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
}

fn pos_list(ring: &[(f64, f64)]) -> String {
    let mut parts: Vec<String> = ring.iter().map(|(x, y)| format!("{x:.5} {y:.5}")).collect();
    if let Some(first) = parts.first().cloned() {
        parts.push(first);
    }
    parts.join(" ")
}

/// A ZAU MIA message in the exact shape the FAA writes it.
fn aixm_message(sectors: &[Sector]) -> String {
    let members: String = sectors
        .iter()
        .map(|s| {
            format!(
                r#"<ns8:hasMember ns2:type="simple"><ns3:Airspace ns1:id="1"><ns1:description ns2:type="simple">MINIMUM IFR ALTITUDE (MIA)</ns1:description><ns1:boundedBy{NIL}/><ns3:timeSlice><ns3:AirspaceTimeSlice><ns1:validTime ns2:type="simple"><ns1:TimePeriod><ns1:beginPosition>1980-01-01T14:00:00Z</ns1:beginPosition><ns1:endPosition indeterminatePosition="unknown"/></ns1:TimePeriod></ns1:validTime><ns3:interpretation>BASELINE</ns3:interpretation><ns3:sequenceNumber>1</ns3:sequenceNumber><ns3:type>OTHER</ns3:type><ns3:designator{NIL}/><ns3:localType{NIL}/><ns3:name>{name}</ns3:name><ns3:designatorICAO{NIL}/><ns3:controlType{NIL}/><ns3:upperLowerSeparation{NIL}/><ns3:protectedRoute{NIL}/><ns3:geometryComponent><ns3:AirspaceGeometryComponent><ns3:operation{NIL}/><ns3:operationSequence{NIL}/><ns3:theAirspaceVolume><ns3:AirspaceVolume><ns3:minimumLimit uom="FT">{alt}</ns3:minimumLimit><ns3:minimumLimitReference>MSL</ns3:minimumLimitReference><ns3:horizontalProjection><ns3:Surface srsName="urn:ogc:def:crs:OGC:1.3:CRS84" ns1:id="s"><ns1:patches><ns1:PolygonPatch interpolation="planar"><ns1:exterior><ns1:LinearRing><ns1:posList>{ring}</ns1:posList></ns1:LinearRing></ns1:exterior></ns1:PolygonPatch></ns1:patches></ns3:Surface></ns3:horizontalProjection></ns3:AirspaceVolume></ns3:theAirspaceVolume></ns3:AirspaceGeometryComponent></ns3:geometryComponent></ns3:AirspaceTimeSlice></ns3:timeSlice></ns3:Airspace></ns8:hasMember>"#,
                name = s.name,
                alt = s.alt,
                ring = pos_list(&s.ring),
            )
        })
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><ns8:AIXMBasicMessage ns1:id="m" xmlns:ns2="http://www.w3.org/1999/xlink" xmlns:ns8="http://www.aixm.aero/schema/5.1/message" xmlns:ns1="http://www.opengis.net/gml/3.2" xmlns:ns3="http://www.aixm.aero/schema/5.1"><ns1:description ns2:type="simple">ZAU_TAV_2025</ns1:description><ns1:boundedBy{NIL}/><ns3:sequenceNumber>1</ns3:sequenceNumber><ns3:messageMetadata/>{members}</ns8:AIXMBasicMessage>"#
    )
}

/// One sector, 3,000 ft, over 40.8 to 41.2 N and 87.2 to 86.8 W.
fn one_sector_chart() -> String {
    aixm_message(&[Sector {
        name: "GALO01",
        alt: 3000,
        ring: square(-87.2, 40.8, -86.8, 41.2),
    }])
}

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let id = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("oa-regional-chart-{}-{id}", std::process::id()));
        std::fs::create_dir_all(root.join("tiles")).unwrap();
        let config = include_str!("../../../oa-msaw/testdata/dev.cfg")
            .replace("alert_log_capacity = 262144", "alert_log_capacity = 4096")
            .replace("skip_log_capacity = 262144", "skip_log_capacity = 4096");
        std::fs::write(root.join("dev.cfg"), config).unwrap();
        Self { root }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn load(&self, chart: Option<ChartSource>) -> Result<RegionalData, String> {
        load_regional_data(
            &RegionalDataPaths {
                config: self.root.join("dev.cfg"),
                terrain_dir: Some(self.root.join("tiles")),
                dof_files: Vec::new(),
                metar_files: Vec::new(),
                chart,
                cifp: None,
            },
            RegionalDataLimits::default(),
            WeatherAdmission { cutoff_ms: 0 },
        )
    }

    /// The chart file with the digest its bytes really have.
    fn chart(&self, bytes: &[u8]) -> ChartSource {
        ChartSource {
            path: self.write("ZAU_TAV.xml", bytes),
            sha256_hex: oa_sha256::to_hex(&oa_sha256::sha256(bytes)),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Flat 100-ft terrain over 40.5 to 41.55 N and 87.5 to 86.45 W, so a track there is far above
/// the alert floor of terrain plus the clearance.
fn flat_terrain() -> oa_tiff::TileSet {
    oa_tiff::TileSet {
        tiles: vec![oa_tiff::Grid {
            width: 105,
            height: 105,
            lon0: -87.5,
            lat0: 41.55,
            dlon: 0.01,
            dlat: 0.01,
            elev: vec![100.0; 105 * 105],
            nodata_count: 0,
            point_registered: false,
            crs: 4269,
            vertical_cs: None,
        }],
    }
}

fn session(fixture: &Fixture, chart: Option<ChartSource>) -> RegionalMsaw {
    let mut data = fixture.load(chart).unwrap();
    // Two far-apart obstacles give the index its coverage of the whole terrain tile.
    let obstacles = ObstacleIndex::from_points(
        [
            (405_000_000, -875_000_000, 200),
            (415_000_000, -865_000_000, 200),
        ]
        .into_iter(),
    );
    data.floors
        .replace_floor_data_for_test(&flat_terrain(), Some(obstacles));
    regional_msaw_new(data, 8).unwrap()
}

fn level_track(addr: u32, lat_deg: f64, lon_deg: f64, alt_ft: f32) -> MsawTrack {
    MsawTrack {
        lat_deg,
        lon_deg,
        addr,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        r95_m: 10.0,
        alt_ft,
        vrate_fpm: 0.0,
        flags: 0,
        ground: oa_msaw::AIRBORNE,
        alt_age_s: 0.0,
        alt_change_10s_ft: f32::NAN,
        ground_ft: f32::NAN,
    }
}

/// The addresses the frame lists as below the chart.
fn below_chart_rows(frame: &crate::msaw_bridge::RegionalMsawFrame) -> Vec<u32> {
    frame
        .skipped
        .iter()
        .filter(|s| s.why == SkipWhy::BelowMva)
        .map(|s| s.addr)
        .collect()
}

fn run_cycle(
    service: &mut RegionalMsaw,
    rows: &[MsawTrack],
) -> crate::msaw_bridge::RegionalMsawFrame {
    let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
    let mut inhibits = oa_safety::inhibit::inhibits_new();
    regional_msaw_cycle(service, 2_000_000_000, rows, &mut states, &mut inhibits).unwrap()
}

// REQ: OA-MSAW-057, OA-MSAW-090
#[test]
fn a_loaded_chart_counts_a_track_below_it_and_a_point_outside_it_is_chart_absent() {
    let fixture = Fixture::new();
    let bytes = one_sector_chart();
    let mut service = session(&fixture, Some(fixture.chart(bytes.as_bytes())));
    // Inside the sector and below 3,000 ft; inside it and above; in the terrain tile but in no
    // sector of the chart. The no-QNH allowance (300 ft) puts the datum altitudes at 2,300,
    // 3,200 and 2,300 ft.
    let below = level_track(1, 41.0, -87.0, 2600.0);
    let above = level_track(2, 41.1, -87.0, 3500.0);
    let outside = level_track(3, 41.4, -87.0, 2600.0);

    let frame = run_cycle(&mut service, &[below, above]);
    let stats = frame.stats.unwrap();
    assert_eq!(stats.below_mva, 1);
    // The no-QNH rows are listed too; the below-chart list is the one row of the first track.
    let listed: Vec<u32> = below_chart_rows(&frame);
    assert_eq!(listed, vec![1]);
    assert_eq!(
        frame.chart_absent, 0,
        "every sample of both tracks is in the sector"
    );

    let mut service = session(&fixture, Some(fixture.chart(bytes.as_bytes())));
    let frame = run_cycle(&mut service, &[outside]);
    assert_eq!(frame.stats.unwrap().below_mva, 0);
    assert!(below_chart_rows(&frame).is_empty());
    assert!(
        frame.chart_absent > 0,
        "a track in no sector has no chart value"
    );
}

// REQ: OA-MSAW-057, OA-MSAW-090
#[test]
fn a_track_below_the_chart_and_above_the_terrain_floor_still_raises_no_alert() {
    let fixture = Fixture::new();
    let mut service = session(&fixture, Some(fixture.chart(one_sector_chart().as_bytes())));
    let mut states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
    let mut inhibits = oa_safety::inhibit::inhibits_new();
    let mut plain_service = session(&fixture, None);
    let mut plain_states = oa_safety::net::state_table_new(10_000_000_000, 0).unwrap();
    let mut plain_inhibits = oa_safety::inhibit::inhibits_new();
    for cycle in 1..=5_i64 {
        let frame = regional_msaw_cycle(
            &mut service,
            cycle * 1_000_000_000,
            &[level_track(1, 41.0, -87.0, 2600.0)],
            &mut states,
            &mut inhibits,
        )
        .unwrap();
        assert_eq!(frame.stats.unwrap().below_mva, 1, "cycle {cycle}");
        assert!(frame.open.is_empty() && frame.closed.is_empty());
        assert_eq!(frame.stats.unwrap().violations, 0);
        // The chart changes nothing the net reports: the same track in a session with no chart
        // reads the same (degraded for the missing altimeter setting of this fixture).
        let plain = regional_msaw_cycle(
            &mut plain_service,
            cycle * 1_000_000_000,
            &[level_track(1, 41.0, -87.0, 2600.0)],
            &mut plain_states,
            &mut plain_inhibits,
        )
        .unwrap();
        assert_eq!(frame.report, plain.report, "cycle {cycle}");
        assert_eq!(plain.stats.unwrap().below_mva, 0);
    }
}

// REQ: OA-MVA-001, OA-MSAW-090
#[test]
fn the_loaded_chart_is_published_with_its_name_digest_and_sector_count() {
    let fixture = Fixture::new();
    let bytes = aixm_message(&[
        Sector {
            name: "GALO01",
            alt: 3000,
            ring: square(-87.2, 40.8, -86.8, 41.2),
        },
        Sector {
            name: "GALO02",
            alt: 3500,
            ring: square(-86.8, 40.8, -86.4, 41.2),
        },
    ]);
    let source = fixture.chart(bytes.as_bytes());
    let data = fixture.load(Some(source.clone())).unwrap();
    let digest = oa_sha256::sha256(bytes.as_bytes());
    let chart = data.provenance.chart.clone().unwrap();
    assert_eq!(chart.name, "ZAU_TAV.xml");
    assert_eq!(chart.sha256, digest);
    assert_eq!(chart.sectors, 2);
    assert!(data.provenance.chart_available);
    let evidence = data
        .provenance
        .sources
        .iter()
        .find(|s| s.kind == RegionalSourceKind::Chart)
        .unwrap();
    assert_eq!(evidence.sha256, digest);
    // The frame carries it every cycle, with the count of samples at a point the chart lacks.
    let mut service = regional_msaw_new(data, 8).unwrap();
    let frame = run_cycle(&mut service, &[]);
    assert_eq!(frame.chart, Some(chart));
    // The chart is part of the identity of the inputs.
    let without = fixture.load(None).unwrap();
    assert_ne!(
        without.provenance.manifest_sha256,
        fixture
            .load(Some(source))
            .unwrap()
            .provenance
            .manifest_sha256
    );
}

// REQ: OA-MSAW-090
#[test]
fn a_session_with_no_chart_runs_and_publishes_no_chart() {
    let fixture = Fixture::new();
    let mut service = session(&fixture, None);
    let frame = run_cycle(&mut service, &[level_track(1, 41.0, -87.0, 2600.0)]);
    assert_eq!(frame.chart, None);
    assert_eq!(frame.chart_absent, 0);
    assert_eq!(frame.stats.unwrap().below_mva, 0);
    assert!(below_chart_rows(&frame).is_empty());
    assert!(!matches!(frame.report, NetReport::Unavailable { .. }));
    let data = fixture.load(None).unwrap();
    assert!(data.provenance.chart.is_none() && !data.provenance.chart_available);
    // The synthetic model has no chart either.
    let mut synthetic = crate::msaw_bridge::regional_msaw_synthetic(8).unwrap();
    assert_eq!(run_cycle(&mut synthetic, &[]).chart, None);
}

// REQ: OA-MVA-001, OA-MSAW-090
#[test]
fn a_chart_whose_digest_differs_from_the_declared_one_is_refused() {
    let fixture = Fixture::new();
    let mut source = fixture.chart(one_sector_chart().as_bytes());
    source.sha256_hex = oa_sha256::to_hex(&oa_sha256::sha256(b"another chart"));
    let error = fixture.load(Some(source)).err().unwrap();
    assert!(error.contains("digest differs"), "{error}");
    // A chart that is not there is refused too: the session declared one.
    let missing = ChartSource {
        path: fixture.root.join("absent.xml"),
        sha256_hex: oa_sha256::to_hex(&oa_sha256::sha256(b"x")),
    };
    assert!(fixture.load(Some(missing)).is_err());
}

// REQ: OA-MVA-001, OA-MSAW-090
#[test]
fn a_malformed_chart_is_refused_and_so_is_one_whose_rings_cross() {
    let fixture = Fixture::new();
    let error = fixture
        .load(Some(fixture.chart(b"this is not an AIXM message")))
        .err()
        .unwrap();
    assert!(error.contains("ZAU_TAV.xml"), "{error}");
    // A bow tie loads as a polygon but crosses itself: refused, not repaired.
    let bow_tie = aixm_message(&[Sector {
        name: "GALO01",
        alt: 3000,
        ring: vec![(-87.2, 40.8), (-86.8, 41.2), (-87.2, 41.2), (-86.8, 40.8)],
    }]);
    let error = fixture
        .load(Some(fixture.chart(bow_tie.as_bytes())))
        .err()
        .unwrap();
    assert!(error.contains("not sound"), "{error}");
    // A chart with no sector at all is not a chart.
    let empty = aixm_message(&[]);
    assert!(fixture.load(Some(fixture.chart(empty.as_bytes()))).is_err());
}

// A file that is not UTF-8 is refused whole, naming the file and the line of its first bad byte.
// REQ: OA-MSAW-090
#[test]
fn a_config_manifest_or_polygon_that_is_not_utf8_is_refused_naming_file_and_line() {
    let fixture = Fixture::new();
    // The MSAW config: its own path and the first bad line, not the later one.
    let config = fixture.root.join("dev.cfg");
    fixture.write("dev.cfg", b"look_ahead_s = 60\n# note\n\xFF\n\xC0\xAF\n");
    assert_eq!(
        fixture.load(None).err(),
        Some(format!("{}: line 3 is not UTF-8", config.display()))
    );
    // The inputs manifest.
    let manifest = fixture.write(
        "inputs.tsv",
        b"OA-MSAW-INPUTS\t1\nCONFIG\tdev.cfg\n\xE2\x82\n",
    );
    assert_eq!(
        crate::msaw_bridge::load_msaw_manifest(&manifest, 0).err(),
        Some(format!("{}: line 3 is not UTF-8", manifest.display()))
    );
    // A polygon file named by a `gtm_clearance` line of a valid config.
    let polygon = fixture.write("area.txt", b"41.0,-87.0\n41.0,-86.0\n\xFF\n");
    let valid = include_str!("../../../oa-msaw/testdata/dev.cfg")
        .replace("alert_log_capacity = 262144", "alert_log_capacity = 4096")
        .replace("skip_log_capacity = 262144", "skip_log_capacity = 4096");
    fixture.write(
        "dev.cfg",
        format!("{valid}\ngtm_clearance = file {} 500\n", polygon.display()).as_bytes(),
    );
    assert_eq!(
        fixture.load(None).err(),
        Some(format!("{}: line 3 is not UTF-8", polygon.display()))
    );
}

// REQ: OA-MSAW-090
#[test]
fn the_manifest_declares_the_chart_with_its_digest_and_refuses_a_bad_row() {
    let fixture = Fixture::new();
    let bytes = one_sector_chart();
    fixture.write("ZAU_TAV.xml", bytes.as_bytes());
    let digest = oa_sha256::to_hex(&oa_sha256::sha256(bytes.as_bytes()));
    let manifest = |rows: &str| {
        fixture.write(
            "inputs.tsv",
            format!("OA-MSAW-INPUTS\t1\nCONFIG\tdev.cfg\nTERRAIN\ttiles\n{rows}").as_bytes(),
        )
    };
    let path = manifest(&format!("CHART\t{digest}\tZAU_TAV.xml\n"));
    let (data, _) = crate::msaw_bridge::load_msaw_manifest(&path, 0).unwrap();
    assert_eq!(data.provenance.chart.unwrap().sectors, 1);
    // No CHART row: the session runs with no chart.
    let path = manifest("");
    let (data, _) = crate::msaw_bridge::load_msaw_manifest(&path, 0).unwrap();
    assert!(data.provenance.chart.is_none());
    // A wrong digest, a digest that is not lower-case hex or not 64 digits, a second chart and a
    // missing file; each is refused for its own reason.
    let wrong = oa_sha256::to_hex(&oa_sha256::sha256(b"other"));
    for (rows, why) in [
        (format!("CHART\t{wrong}\tZAU_TAV.xml\n"), "digest differs"),
        (
            format!("CHART\t{}\tZAU_TAV.xml\n", digest.to_uppercase()),
            "64 lower-case hex",
        ),
        (
            format!("CHART\t{}\tZAU_TAV.xml\n", &digest[..63]),
            "64 lower-case hex",
        ),
        (
            format!("CHART\t{digest}\tZAU_TAV.xml\nCHART\t{digest}\tZAU_TAV.xml\n"),
            "duplicate",
        ),
        (format!("CHART\t{digest}\tgone.xml\n"), "gone.xml"),
    ] {
        let path = manifest(&rows);
        let error = crate::msaw_bridge::load_msaw_manifest(&path, 0)
            .err()
            .unwrap();
        assert!(error.contains(why), "{rows}: {error}");
    }
}

// The chart a checkpoint copies is the one the session published.
// REQ: OA-MSAW-090
#[test]
fn a_checkpoint_keeps_the_chart_of_the_session() {
    let fixture = Fixture::new();
    let service = session(&fixture, Some(fixture.chart(one_sector_chart().as_bytes())));
    let mut copy = crate::msaw_bridge::checkpoint_clone(&service).unwrap();
    let frame = run_cycle(&mut copy, &[]);
    assert_eq!(frame.chart.unwrap().sectors, 1);
}

/// The ZAU center chart of the real data loads in the product path with sound rings.
// REQ: OA-MVA-001, OA-MSAW-090
#[test]
#[ignore = "needs OPENATCA_DATA real data"]
fn the_real_zau_chart_loads_in_the_product_path() {
    let Some(data_root) = std::env::var_os("OPENATCA_DATA").filter(|d| !d.is_empty()) else {
        panic!("OPENATCA_DATA is not set; this test needs the real ZAU chart");
    };
    let path = PathBuf::from(data_root).join("raw/mva/ZAU_TAV.xml");
    // The read goes through the sealed guard, as the product's does.
    let bytes = oa_mva::read_file(&path).unwrap();
    let digest = oa_sha256::to_hex(&oa_sha256::sha256(&bytes));
    assert_eq!(
        digest,
        "9394d3ae1e4650d12cbfdd3c6d45cba6f502a033f880b45790382a05462e13a6"
    );
    let fixture = Fixture::new();
    let data = fixture
        .load(Some(ChartSource {
            path,
            sha256_hex: digest,
        }))
        .unwrap();
    let chart = data.provenance.chart.as_ref().unwrap();
    assert_eq!(chart.name, "ZAU_TAV.xml");
    assert_eq!(chart.sectors, 37);
    assert!(data.provenance.chart_available);
}

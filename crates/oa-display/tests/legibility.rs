//! Legibility measurements of the scope (tracker row w4-23): character size as a visual angle at a
//! controller's viewing distance, colour separation under the three dichromacies, and contrast at
//! every brightness setting the display has. It reads the real font, palette and builders of the
//! crate and prints tables (to stderr, through the handle, so a passing run still shows them). It
//! asserts only what OA-DSP-016 already requires and facts about the measuring tools themselves;
//! it sets no new limit.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Write;

use oa_airspace::model::*;
use oa_display::coast_list::*;
use oa_display::font::{strokes_of, CAP_HEIGHT, MISSING};
use oa_display::list::*;
use oa_display::ownership::*;
use oa_display::palette::{self as pal, form_of, Form, PALETTE};
use oa_display::project::{projection_new, Projection};
use oa_display::raster::{frame_len, rasterize, FrameSpec};
use oa_display::safety::{build_data_age, build_surveillance_lost};
use oa_display::scene::*;
use oa_display::status_area::*;
use oa_display::status_strip::{regional_status_plan, StatusStripRow};
use oa_display::traffic::*;

const ORD: (i32, i32) = (419_786_000, -879_048_000);

/// Viewing distances, millimetres.
const DISTANCES_MM: [f64; 4] = [500.0, 600.0, 700.0, 800.0];
/// Pixel pitches, millimetres. No document in the repo names a physical display size or pitch.
const PITCHES_MM: [f64; 3] = [0.20, 0.25, 0.30];

fn out(s: &str) {
    let _ = writeln!(std::io::stderr(), "{s}");
}

// ---- Style collection from the real builders -------------------------------------------------

struct Style {
    source: &'static str,
    size: u8,
    colour: u8,
    example: String,
}

fn caps() -> ListCaps {
    ListCaps {
        lines: 1024,
        rects: 64,
        circles: 512,
        polylines: 32,
        poly_vertices: 64,
        texts: 512,
        text_bytes: 16384,
    }
}

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, 104).unwrap()
}

fn id8(s: &str) -> [u8; 8] {
    let mut c = [0u8; 8];
    for (d, b) in c.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    c
}

fn each_text(l: &DisplayList) -> Vec<(u8, u8, String)> {
    (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (
                l.texts.size[i],
                l.texts.colour[i],
                l.text[s..s + n].to_string(),
            )
        })
        .collect()
}

fn add(styles: &mut Vec<Style>, source: &'static str, l: &DisplayList) {
    assert!(!l.faulted, "{source}: the list faulted");
    for (size, colour, example) in each_text(l) {
        if !styles
            .iter()
            .any(|s| s.source == source && s.size == size && s.colour == colour)
        {
            styles.push(Style {
                source,
                size,
                colour,
                example,
            });
        }
    }
}

fn plain(lat: i32, lon: i32, addr: u32, name: &str) -> Target {
    Target {
        lat_e7: lat,
        lon_e7: lon,
        track_ddeg: 900,
        gs_dkt: 4860,
        alt_ft: 35_000,
        addr,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign: id8(name),
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

/// Three targets: owned (address 1), not owned (2) and of unknown ownership (3). Returns the list
/// and the text rows each block has, by target.
fn traffic_list() -> (DisplayList, [u8; 3]) {
    let mut set = targets_new(3).unwrap();
    for (k, name) in ["DAL56", "UAL12", "SWA99"].into_iter().enumerate() {
        let off = i32::try_from(k).unwrap() * 600_000;
        let t = plain(ORD.0 + off, ORD.1 + off, 1 + k as u32, name);
        targets_push(&mut set, &t).unwrap();
    }
    let alerts = [BlockAlertMark {
        address: 1,
        conflict: AlertState::Unacknowledged,
        terrain: AlertState::Acknowledged,
        altitude: AlertState::None,
        route: AlertState::None,
        sua: AlertState::None,
        conflict_grade: 0,
    }];
    let assigned = [AssignedAltitude {
        address: 1,
        assigned_ft: 35_000,
        interim_ft: None,
    }];
    let ownership = [
        BlockOwnership {
            address: 1,
            owner: Ownership::Owned,
        },
        BlockOwnership {
            address: 2,
            owner: Ownership::NotOwned,
        },
    ];
    let marks = BlockMarks {
        alerts: &alerts,
        assigned: &assigned,
        ownership: &ownership,
        flash: Flash::Static,
        ..BlockMarks::default()
    };
    let mut l = list_new(traffic_caps(3, &DEFAULT_STYLE).unwrap()).unwrap();
    let mut spans = block_spans_new(3);
    build_traffic_marked(
        &mut l,
        &proj(),
        &oa_geo::wgs84(),
        &set,
        &DEFAULT_STYLE,
        &mut spans,
        &marks,
    )
    .unwrap();
    let rows =
        [0, 1, 2].map(|k| block_span(&spans, k).map_or(0, |(_, r)| u8::try_from(r).unwrap()));
    (l, rows)
}

fn model_with_points() -> Model {
    let mut m = empty_model(Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".into(),
        buffer_m: 0,
        nasr_sha256: [1; 32],
        cifp_sha256: [2; 32],
    });
    let mut text = StrTable::default();
    let mut s = |t: &str| {
        text.text.push_str(t);
        text.offsets.push(text.text.len() as u32);
        StrIx::new((text.offsets.len() - 2) as u32)
    };
    let region = s("K5");
    let empty = s("");
    let pts = [
        ("AAAAA", point_kind::FIX, (423_000_000, -883_000_000)),
        ("DPA", point_kind::VOR, (419_000_000, -882_600_000)),
        ("KORD", point_kind::AIRPORT, (419_786_000, -879_048_000)),
    ];
    for (ident, kind, (lat, lon)) in pts {
        let ix = s(ident);
        let p = &mut m.points;
        p.kind.push(kind);
        p.lat.push(lat);
        p.lon.push(lon);
        p.elev_ft.push(ELEV_NONE);
        p.ident.push(ix);
        p.alt_ident.push(StrIx::NONE);
        p.region.push(region);
        p.scope.push(empty);
        p.name.push(StrIx::NONE);
    }
    let n = pts.len();
    m.points.src_nasr = bit_zeros(n);
    m.points.src_cifp = bit_zeros(n);
    m.points.in_area = bit_zeros(n);
    m.points.cls_b = bit_zeros(n);
    m.points.cls_c = bit_zeros(n);
    m.points.cls_d = bit_zeros(n);
    m.points.cls_e = bit_zeros(n);
    m.procs.src_nasr = bit_zeros(0);
    m.procs.src_cifp = bit_zeros(0);
    m.procs.coded = bit_zeros(0);
    m.boundaries.floor_agl = bit_zeros(0);
    m.boundaries.ceiling_agl = bit_zeros(0);
    m.airway_legs.gap = bit_zeros(0);
    m.airway_legs.signal_gap = bit_zeros(0);
    m.airway_legs.dogleg = bit_zeros(0);
    m.strings = text;
    m
}

fn scene_list() -> DisplayList {
    let m = model_with_points();
    validate_model(&m).unwrap();
    let mut v = view_new(ORD.0, ORD.1, 30.0, 800, 600).unwrap();
    for t in [
        &mut v.fix_max_nm,
        &mut v.terminal_wpt_max_nm,
        &mut v.runway_max_nm,
        &mut v.non_ifr_airport_max_nm,
        &mut v.minor_navaid_max_nm,
        &mut v.label_max_nm,
        &mut v.major_label_max_nm,
    ] {
        *t = 1e9;
    }
    let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
    build_scene(
        &mut l,
        &m,
        &scene_index(&m),
        &v,
        &mut scratch_for(&m, &v).unwrap(),
    )
    .unwrap();
    l
}

fn small(f: impl FnOnce(&mut DisplayList)) -> DisplayList {
    let mut l = list_new(caps()).unwrap();
    f(&mut l);
    l
}

fn handoff_lists() -> Vec<(String, u8, DisplayList)> {
    let status = |phase| OwnershipStatus {
        callsign: id8("DAL56"),
        current_owner: id8("ZAU12"),
        phase,
    };
    let phases = [
        OwnershipPhase::Current,
        OwnershipPhase::Offered { to: id8("ZMP34") },
        OwnershipPhase::Accepted { by: id8("ZMP34") },
        OwnershipPhase::StaleOffer { to: id8("ZMP34") },
    ];
    phases
        .into_iter()
        .map(|p| {
            let l = small(|l| build_ownership_status(l, &proj(), &status(p)).unwrap());
            let (_, colour, text) = each_text(&l).remove(0);
            (text, colour, l)
        })
        .collect()
}

fn collect_styles() -> Vec<Style> {
    let mut styles = Vec::new();
    let (traffic, _) = traffic_list();
    add(&mut styles, "data block / alert tags (traffic)", &traffic);
    add(&mut styles, "map labels and legend (scene)", &scene_list());
    let inputs = StatusAreaInputs {
        utc_seconds_of_day: Some(55_387),
        range_nm: 30,
        altimeter_hundredths: Some(2992),
        filter_low_hundreds: Some(50),
        filter_high_hundreds: Some(400),
        surveillance: SurveillanceState::Failed,
        unowned_tracks: 3,
    };
    add(
        &mut styles,
        "status area",
        &small(|l| build_status_area(l, &proj(), &inputs).unwrap()),
    );
    let entry = CoastEntry {
        callsign: id8("DAL56"),
        addr: 1,
        callsign_conflict: false,
        age_s: Some(30),
    };
    add(
        &mut styles,
        "coast list (list)",
        &small(|l| {
            build_coast_list(l, &proj(), &[entry], 0).unwrap();
        }),
    );
    for (_, _, l) in handoff_lists() {
        add(&mut styles, "ownership / handoff line", &l);
    }
    add(
        &mut styles,
        "surveillance lost",
        &small(|l| build_surveillance_lost(l, &proj()).unwrap()),
    );
    for (now, source) in [
        (2_000_000_000, "data age"),
        (60_000_000_000, "data age (late)"),
    ] {
        let l = small(|l| {
            build_data_age(l, &proj(), Some(0), now, 5_000_000_000, false).unwrap();
        });
        add(&mut styles, source, &l);
    }
    let plan = regional_status_plan().unwrap();
    let rows = [
        ("strip: mode", StatusStripRow::Mode),
        ("strip: MSAW heading", StatusStripRow::MsawHeading),
        ("strip: final heading", StatusStripRow::FinalHeading),
        ("strip: safety row", StatusStripRow::Safety(0)),
        ("strip: MSAW overflow", StatusStripRow::MsawOverflow),
        (
            "strip: data-block omitted",
            StatusStripRow::DataBlockOmitted,
        ),
        ("strip: track loss", StatusStripRow::TrackLoss),
        ("strip: console", StatusStripRow::Console(0)),
    ];
    for (source, row) in rows {
        let p = plan.row(row).unwrap();
        styles.push(Style {
            source,
            size: p.size(),
            colour: p.colour(),
            example: String::from("(row of the regional status plan)"),
        });
    }
    styles
}

// ---- Character size --------------------------------------------------------------------------

/// What the real rasterizer draws for a capital H at `size`: ink rows, ink columns, the
/// thickness of the crossbar and of a stem, in pixels.
fn measure_h(size: u8) -> (usize, usize, usize, usize) {
    let (w, h) = (160u32, 160u32);
    let spec = FrameSpec {
        width: w,
        height: h,
        stride: w * 4,
    };
    let mut l = list_new(caps()).unwrap();
    push_text(
        &mut l,
        (40 * 16, 40 * 16),
        size,
        ALIGN_LEFT,
        pal::TEXT,
        0,
        "H",
    )
    .unwrap();
    let mut buf = vec![0u8; frame_len(&spec)];
    rasterize(&l, &spec, &mut buf).unwrap();
    let lit = |x: usize, y: usize| {
        let o = (y * w as usize + x) * 4;
        u32::from_le_bytes(buf[o..o + 4].try_into().unwrap()) == PALETTE[usize::from(pal::TEXT)]
    };
    let (mut y0, mut y1, mut x0, mut x1) = (usize::MAX, 0, usize::MAX, 0);
    for y in 0..h as usize {
        for x in 0..w as usize {
            if lit(x, y) {
                y0 = y0.min(y);
                y1 = y1.max(y);
                x0 = x0.min(x);
                x1 = x1.max(x);
            }
        }
    }
    let (rows, cols) = (y1 - y0 + 1, x1 - x0 + 1);
    // The middle column crosses only the bar; a row just under the top crosses only the stems.
    let xm = (x0 + x1) / 2;
    let bar = (y0..=y1).filter(|&y| lit(xm, y)).count();
    let stem = (x0..=x1).filter(|&x| lit(x, y0 + 1)).count() / 2;
    (rows, cols, bar, stem)
}

/// The visual angle in minutes of arc of an extent of `px` pixels of pitch `pitch_mm` at
/// `dist_mm`.
fn arcmin(px: f64, pitch_mm: f64, dist_mm: f64) -> f64 {
    2.0 * (px * pitch_mm / (2.0 * dist_mm)).atan().to_degrees() * 60.0
}

// REQ: OA-DSP-015
#[test]
fn legibility_the_glyph_grid_the_measurement_assumes_is_the_one_the_font_has() {
    // A text size is the cap height in pixels (OA-DSP-015), and the font has glyphs for the
    // characters measured here.
    assert_eq!(CAP_HEIGHT, 6);
    for ch in ['H', '-', 'C', 'A', 'L'] {
        assert_ne!(strokes_of(ch), MISSING, "no glyph for {ch}");
    }
    for size in [7u8, 8, 10, 12] {
        let (rows, cols, _, _) = measure_h(size);
        // Strokes run from row 0 to row `size`: `size` or `size + 1` rows of ink.
        assert!(
            rows == usize::from(size) || rows == usize::from(size) + 1,
            "ink rows {rows} at size {size}"
        );
        assert!(cols >= 1);
    }
}

// REQ: OA-DSP-016
#[test]
fn legibility_print_character_size_as_visual_angle_for_every_text_style_the_scope_draws() {
    let styles = collect_styles();
    assert!(!styles.is_empty());
    out("== Text styles drawn (real builders): source | size px | colour index | example ==");
    for s in &styles {
        out(&format!(
            "  {:<38} size {:>2}  colour {:>2}  {:?}",
            s.source, s.size, s.colour, s.example
        ));
    }
    let mut sizes: Vec<u8> = styles.iter().map(|s| s.size).collect();
    sizes.sort_unstable();
    sizes.dedup();
    out("== Glyph measured by the rasterizer, per size (H): ink rows | ink columns | bar px | stem px ==");
    out("  Every text stroke is a 1 px line whatever the size (stroke width in pixels = bar/stem below).");
    for &size in &sizes {
        let (rows, cols, bar, stem) = measure_h(size);
        out(&format!(
            "  size {size:>2}: nominal cap height {size} px, ink {rows} rows x {cols} cols, bar {bar} px, stem {stem} px"
        ));
    }
    out("== Visual angle, arc minutes: cap height (nominal = size px; ink = size + 1 rows) and stroke (1 px) ==");
    out("  pitch mm | size | dist 50 cm | 60 cm | 70 cm | 80 cm   (nominal cap height / ink cap height / stroke)");
    let mut smallest = (f64::MAX, 0u8, 0.0);
    for &pitch in &PITCHES_MM {
        for &size in &sizes {
            let cells: Vec<String> = DISTANCES_MM
                .iter()
                .map(|&d| {
                    format!(
                        "{:5.1}/{:5.1}/{:4.2}",
                        arcmin(f64::from(size), pitch, d),
                        arcmin(f64::from(size) + 1.0, pitch, d),
                        arcmin(1.0, pitch, d)
                    )
                })
                .collect();
            out(&format!(
                "  {pitch:.2}     | {size:>4} | {}",
                cells.join(" | ")
            ));
            let a = arcmin(f64::from(size), pitch, 600.0);
            if a < smallest.0 {
                smallest = (a, size, pitch);
            }
        }
    }
    out(&format!(
        "== Smallest text at 60 cm: size {} px at pitch {:.2} mm = {:.1} arc min nominal cap height ==",
        smallest.1, smallest.2, smallest.0
    ));
    out("  2K / 4K pitch: no document in the repo names a physical display size or pixel pitch,");
    out("  so no 2K or 4K row is printed (docs name only the 1920 x 1080 frame size, OA-DSP-021).");
    out("  Sourced minimum: the repo's docs state no character-size minimum in arc minutes or at any");
    out("  viewing distance (searched docs/, REQUIREMENTS.md, refs/). None is asserted here.");
}

// ---- Colour separation -----------------------------------------------------------------------

/// Linear RGB (0 to 1) of palette entry `i`.
fn lin(i: u8) -> [f64; 3] {
    let c = PALETTE[usize::from(i)];
    [(c >> 16) & 255, (c >> 8) & 255, c & 255].map(|v| {
        let v = f64::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
}

type Mat = [[f64; 3]; 3];

const IDENTITY: Mat = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
// Machado, Oliveira and Fernandes, "A Physiologically-based Model for Simulation of Color Vision
// Deficiency", IEEE Transactions on Visualization and Computer Graphics 15(6), 2009, pp. 1291 to
// 1298, Table 1, severity 1.0 (dichromacy), applied to linear sRGB. (Values as tabulated at
// https://www.inf.ufrgs.br/~oliveira/pubs_files/CVD_Simulation/CVD_Simulation.html; not downloaded
// here, and the same matrices as `palette.rs`'s own test.)
const PROTAN: Mat = [
    [0.152_286, 1.052_583, -0.204_868],
    [0.114_503, 0.786_281, 0.099_216],
    [-0.003_882, -0.048_116, 1.051_998],
];
const DEUTAN: Mat = [
    [0.367_322, 0.860_646, -0.227_968],
    [0.280_085, 0.672_501, 0.047_413],
    [-0.011_820, 0.042_940, 0.968_881],
];
const TRITAN: Mat = [
    [1.255_528, -0.076_749, -0.178_779],
    [-0.078_411, 0.930_809, 0.147_602],
    [0.004_733, 0.691_367, 0.303_900],
];

/// CIE L*a*b* (D65 white, sRGB primaries, IEC 61966-2-1) of a linear RGB colour.
fn lab(c: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = c.map(|v| v.clamp(0.0, 1.0));
    let x = (0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b) / 0.950_47;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b;
    let z = (0.019_333_9 * r + 0.119_192_0 * g + 0.950_304_1 * b) / 1.088_83;
    let f = |t: f64| {
        if t > 216.0 / 24_389.0 {
            t.cbrt()
        } else {
            (24_389.0 / 27.0 * t + 16.0) / 116.0
        }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn seen(i: u8, m: &Mat) -> [f64; 3] {
    let c = lin(i);
    lab(m.map(|row| row[0] * c[0] + row[1] * c[1] + row[2] * c[2]))
}

fn de76(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// CIEDE2000, as in Sharma, Wu and Dalal, "The CIEDE2000 Color-Difference Formula:
/// Implementation Notes, Supplementary Test Data, and Mathematical Observations", Color Research
/// and Application 30(1), 2005, equations 1 to 21 (kL = kC = kH = 1).
fn de2000(p: [f64; 3], q: [f64; 3]) -> f64 {
    let (l1, a1, b1, l2, a2, b2) = (p[0], p[1], p[2], q[0], q[1], q[2]);
    let c7 = |c: f64| c.powi(7) / (c.powi(7) + 25f64.powi(7));
    let cbar = (a1.hypot(b1) + a2.hypot(b2)) / 2.0;
    let g = 0.5 * (1.0 - c7(cbar).sqrt());
    let (a1p, a2p) = ((1.0 + g) * a1, (1.0 + g) * a2);
    let (c1p, c2p) = (a1p.hypot(b1), a2p.hypot(b2));
    let hue = |b: f64, a: f64| {
        if a == 0.0 && b == 0.0 {
            0.0
        } else {
            b.atan2(a).to_degrees().rem_euclid(360.0)
        }
    };
    let (h1p, h2p) = (hue(b1, a1p), hue(b2, a2p));
    let dlp = l2 - l1;
    let dcp = c2p - c1p;
    let dhp = if c1p * c2p == 0.0 {
        0.0
    } else {
        let d = h2p - h1p;
        if d > 180.0 {
            d - 360.0
        } else if d < -180.0 {
            d + 360.0
        } else {
            d
        }
    };
    let dhh = 2.0 * (c1p * c2p).sqrt() * (dhp.to_radians() / 2.0).sin();
    let lbp = (l1 + l2) / 2.0;
    let cbp = (c1p + c2p) / 2.0;
    let hbp = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };
    let cosd = |d: f64| d.to_radians().cos();
    let t = 1.0 - 0.17 * cosd(hbp - 30.0) + 0.24 * cosd(2.0 * hbp) + 0.32 * cosd(3.0 * hbp + 6.0)
        - 0.20 * cosd(4.0 * hbp - 63.0);
    let dtheta = 30.0 * (-((hbp - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * c7(cbp).sqrt();
    let sl = 1.0 + 0.015 * (lbp - 50.0).powi(2) / (20.0 + (lbp - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * cbp;
    let sh = 1.0 + 0.015 * cbp * t;
    let rt = -(2.0 * dtheta).to_radians().sin() * rc;
    let (x, y, z) = (dlp / sl, dcp / sc, dhh / sh);
    (x * x + y * y + z * z + rt * y * z).sqrt()
}

// The tool is evidence, so it is checked against published values (V5): the first and the
// second pairs of the supplementary test data of Sharma et al. (2005), Table 1, and the CIE76
// identity.
// REQ: OA-DSP-016
#[test]
fn legibility_the_colour_difference_tool_reproduces_published_values() {
    let d = de2000([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485]);
    assert!((d - 2.0425).abs() < 1e-3, "pair 1: {d}");
    let d = de2000([50.0, 3.1571, -77.2803], [50.0, 0.0, -82.7485]);
    assert!((d - 2.8615).abs() < 1e-3, "pair 2: {d}");
    assert!((de76([50.0, 0.0, 0.0], [53.0, 4.0, 0.0]) - 5.0).abs() < 1e-12);
    // The identity matrix leaves a colour alone, and white has L* 100.
    assert!((seen(pal::TEXT, &IDENTITY)[0] - lab(lin(pal::TEXT))[0]).abs() < 1e-12);
    assert!((lab([1.0, 1.0, 1.0])[0] - 100.0).abs() < 1e-3);
}

/// One meaning the scope carries by colour: its name, palette entry, the form it is drawn in and
/// the cue other than colour (words, extent), as read from the builders' code and README. `None`
/// when the code gives no cue.
struct Meaning {
    name: &'static str,
    colour: u8,
    form: String,
    cue: Option<&'static str>,
}

fn map_form(i: u8) -> String {
    match form_of(i) {
        Some(Form::Line { width, dashed }) => {
            format!("line {width}px {}", if dashed { "dashed" } else { "solid" })
        }
        Some(Form::Symbol) => String::from("symbol"),
        Some(Form::Any) => String::from("any"),
        None => String::from("ring or dots"),
    }
}

fn meanings() -> Vec<Meaning> {
    let text = |name, colour, cue| Meaning {
        name,
        colour,
        form: String::from("text"),
        cue,
    };
    let map = |name, colour| Meaning {
        name,
        colour,
        form: map_form(colour),
        cue: None,
    };
    let hand: Vec<(String, u8)> = handoff_lists()
        .into_iter()
        .map(|(t, c, _)| (t, c))
        .collect();
    let colour_of = |word: &str| hand.iter().find(|(t, _)| t.contains(word)).unwrap().1;
    vec![
        text(
            "normal / owned block (white)",
            pal::TEXT,
            Some("full block"),
        ),
        text("unowned block (green)", pal::TARGET, Some("limited block")),
        text(
            "unknown-ownership block (green)",
            pal::TARGET,
            Some("full block"),
        ),
        text("handoff: current", colour_of("CURRENT"), Some("CURRENT")),
        text("handoff: offered", colour_of("OFFERED"), Some("OFFERED TO")),
        text(
            "handoff: accepted",
            colour_of("ACCEPTED"),
            Some("ACCEPTED BY"),
        ),
        text(
            "handoff: stale offer",
            colour_of("STALE"),
            Some("STALE OFFER TO"),
        ),
        text("CA tag", pal::ALERT, Some("CA, flashes until acknowledged")),
        text("LA tag", pal::ALERT, Some("LA, flashes until acknowledged")),
        text(
            "alert text (SURV FAILED, banner)",
            pal::ALERT,
            Some("its own words"),
        ),
        text(
            "dim text (ring labels)",
            pal::DIM_TEXT,
            Some("ring label words"),
        ),
        map("map: ARTCC HIGH", pal::ARTCC_HIGH),
        map("map: ARTCC LOW", pal::ARTCC_LOW),
        map("map: neighbour HIGH", pal::NEIGHBOUR_HIGH),
        map("map: neighbour LOW", pal::NEIGHBOUR_LOW),
        map("map: airway", pal::AIRWAY),
        map("map: fix / navaid", pal::FIX),
        map("map: airport", pal::AIRPORT),
        map("map: target symbol", pal::TARGET),
        map("map: range ring", pal::RING),
    ]
}

fn views() -> [(&'static str, Mat); 4] {
    [
        ("normal", IDENTITY),
        ("protan", PROTAN),
        ("deutan", DEUTAN),
        ("tritan", TRITAN),
    ]
}

/// Whether a form or cue tells the two meanings apart without colour.
fn told_apart_without_colour(a: &Meaning, b: &Meaning) -> Option<&'static str> {
    if a.form != b.form {
        return Some("form");
    }
    match (a.cue, b.cue) {
        (Some(x), Some(y)) if x != y => Some("words or extent"),
        _ => None,
    }
}

// REQ: OA-DSP-016
#[test]
fn legibility_print_colour_separation_of_every_pair_of_meanings_under_the_three_dichromacies() {
    let ms = meanings();
    out("== Meanings carried by colour (colour index) | form | cue other than colour ==");
    for m in &ms {
        out(&format!(
            "  {:<36} colour {:>2} #{:06X}  form {:<18} cue {:?}",
            m.name,
            m.colour,
            PALETTE[usize::from(m.colour)],
            m.form,
            m.cue
        ));
    }
    out("  No colour of its own: ALT line, CI (computer ID), DUP: these draw in the block's ink.");
    out("  No weather colour exists in the palette (entry 15 is reserved black).");
    out("== Pairs: CIEDE2000 | CIE76 under normal, protan, deutan, tritan; smallest of the four; cue ==");
    let mut colour_alone = Vec::new();
    let mut rows = Vec::new();
    for (i, a) in ms.iter().enumerate() {
        for b in &ms[i + 1..] {
            if a.colour == b.colour {
                let cue = told_apart_without_colour(a, b);
                out(&format!(
                    "  {:<34} vs {:<34} same colour {:>2}: apart by {}",
                    a.name,
                    b.name,
                    a.colour,
                    cue.unwrap_or("NOTHING (same colour, same form, no cue)")
                ));
                continue;
            }
            let d: Vec<(f64, f64)> = views()
                .iter()
                .map(|(_, m)| {
                    let (x, y) = (seen(a.colour, m), seen(b.colour, m));
                    (de2000(x, y), de76(x, y))
                })
                .collect();
            let min00 = d.iter().map(|p| p.0).fold(f64::MAX, f64::min);
            let cue = told_apart_without_colour(a, b);
            if cue.is_none() {
                colour_alone.push((a.name, b.name, min00));
            }
            rows.push((min00, a.name, b.name, d, cue));
        }
    }
    rows.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap());
    for (min00, a, b, d, cue) in &rows {
        let cells: Vec<String> = d.iter().map(|(x, y)| format!("{x:5.1}|{y:5.1}")).collect();
        out(&format!(
            "  min {min00:5.1}  {a:<34} vs {b:<34} {}  {}",
            cells.join("  "),
            cue.map_or(String::from("COLOUR ALONE"), |c| format!("also by {c}"))
        ));
    }
    out(
        "== Pairs that rely on colour alone (same form, no other cue), smallest CIEDE2000 first ==",
    );
    colour_alone.sort_by(|x, y| x.2.partial_cmp(&y.2).unwrap());
    for (a, b, d) in &colour_alone {
        out(&format!("  {d:5.1}  {a}  vs  {b}"));
    }
    out("  Threshold: none is set. Values in the literature are for large patches, not 1 to 2 px lines or");
    out("  7 to 12 px strokes, and the repo names none for the scope. Reference values, not read here:");
    out("  CIE76 about 2.3 for one just-noticeable difference (Mahy, Van Eycken and Oosterlinck, Color");
    out("  Research and Application 19(2), 1994) and CIEDE2000 about 1 (CIE 142-2001). OA-DSP-016's own");
    out("  rule (55 of 255 in RGB distance) is asserted by the palette test, not here.");
}

// ---- Contrast at each brightness setting -----------------------------------------------------

fn luminance(i: u8) -> f64 {
    let [r, g, b] = lin(i);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: u8, b: u8) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// OA-DSP-016's measure: contrast ratio against the background, as in WCAG 2 (relative
/// luminance of sRGB, (L1 + 0.05) / (L2 + 0.05)).
// REQ: OA-DSP-016
#[test]
fn legibility_contrast_at_every_brightness_setting_the_display_has() {
    // The display has no brightness control: the only setting is the fixed palette. A search of
    // the crate's sources for a brightness, dim or night setting finds none (it is printed).
    let sources = [
        include_str!("../src/core/palette.rs"),
        include_str!("../src/core/raster.rs"),
        include_str!("../src/core/workstation.rs"),
        include_str!("../src/core/scene.rs"),
    ];
    let hits: usize = sources
        .iter()
        .map(|s| s.to_lowercase().matches("brightness").count())
        .sum();
    out(&format!(
        "== Brightness controls: {hits} mention(s) of 'brightness' in palette, raster, workstation, scene =="
    ));
    out(
        "  One setting: the fixed PALETTE. Contrast against the background (OA-DSP-016's measure):",
    );
    let fg = [
        ("text", pal::TEXT, 4.5),
        ("ARTCC HIGH", pal::ARTCC_HIGH, 4.5),
        ("ARTCC LOW", pal::ARTCC_LOW, 4.5),
        ("airway", pal::AIRWAY, 4.5),
        ("fix", pal::FIX, 4.5),
        ("airport", pal::AIRPORT, 4.5),
        ("dim text", pal::DIM_TEXT, 4.5),
        ("alert", pal::ALERT, 4.5),
        ("target", pal::TARGET, 4.5),
        ("neighbour HIGH", pal::NEIGHBOUR_HIGH, 3.0),
        ("neighbour LOW", pal::NEIGHBOUR_LOW, 3.0),
    ];
    let mut lowest = (f64::MAX, "");
    for (name, i, required) in fg {
        let c = contrast(pal::BACKGROUND, i);
        out(&format!("  {name:<16} {c:6.2}:1 (required {required}:1)"));
        assert!(c >= required, "{name} has contrast {c:.2}:1");
        if c < lowest.0 {
            lowest = (c, name);
        }
    }
    out(&format!(
        "  Lowest foreground contrast: {:.2}:1 ({}). Range ring (decoration): {:.2}:1.",
        lowest.0,
        lowest.1,
        contrast(pal::BACKGROUND, pal::RING)
    ));
}

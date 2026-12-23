//! The static map over a small hand-built model near Chicago: what is drawn, in which colours and
//! layers, what is left out, overflow, determinism, and the command line end to end.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_airspace::model::*;
use oa_airspace::snapshot::{decode, encode};
use oa_display::cli;
use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::probe::list_capacities;
use oa_display::project::{project, ring_radius16, NM_M};
use oa_display::raster::{frame_digest, frame_len, rasterize, render, FrameSpec, RenderError};
use oa_display::scene::*;
use oa_sha256::{sha256, to_hex};

const ORD: (i32, i32) = (419_786_000, -879_048_000);

// REQ: OA-DSP-078
#[test]
fn inset_view_keeps_default_geometry_and_validates_reserved_header_height() {
    let default = view_new(ORD.0, ORD.1, 30.0, 800, 600).unwrap();
    let explicit_default =
        view_new_with_top_inset(ORD.0, ORD.1, 30.0, 800, 600, LEGEND_STRIP_PX).unwrap();
    assert_eq!(default, explicit_default);

    let header = view_new_with_top_inset(ORD.0, ORD.1, 30.0, 800, 600, 160).unwrap();
    assert_eq!(header.proj.top_inset, 160);
    // The map's centre is recomputed below the application header, not patched after projection.
    assert_eq!(header.proj.cy16, 380.0 * 16.0);
    assert!(matches!(
        view_new_with_top_inset(ORD.0, ORD.1, 30.0, 800, 600, LEGEND_STRIP_PX - 1),
        Err(DisplayError::BadView(_))
    ));
    // The ordinary 16px minimum map height still applies to a valid-sized inset.
    assert!(matches!(
        view_new_with_top_inset(ORD.0, ORD.1, 30.0, 800, 600, 585),
        Err(DisplayError::BadView(_))
    ));
}

fn e7(lat: f64, lon: f64) -> (i32, i32) {
    ((lat * 1e7).round() as i32, (lon * 1e7).round() as i32)
}

struct Strings(StrTable);

impl Strings {
    fn add(&mut self, s: &str) -> StrIx {
        self.0.text.push_str(s);
        self.0.offsets.push(self.0.text.len() as u32);
        StrIx::new((self.0.offsets.len() - 2) as u32)
    }
}

/// A boundary ring: source, stratum, facility and vertices.
type Ring = (u8, u8, &'static str, Vec<(i32, i32)>);

/// How the hand-built model's last airway leg ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// Two legs only.
    None,
    /// A third leg whose end is a published border crossing.
    Border,
    /// A third leg whose end is a reference that could not be found.
    Unresolved,
}

/// A valid model: six points (a non-IFR airport, two fixes, a VOR, an airport with a coded
/// approach, an NDB), own HIGH ring left open, a neighbour's HIGH ring, the own LOW ring already
/// closed, a class B ring that the map does not draw, a high airway (J80) of one leg and a low
/// one (V9) of one or two.
fn model(tail: Tail) -> Model {
    let mut m = empty_model(Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".into(),
        buffer_m: 0,
        nasr_sha256: [1; 32],
        cifp_sha256: [2; 32],
    });
    let mut s = Strings(StrTable::default());
    let pts = [
        ("1C5", point_kind::AIRPORT, e7(41.85, -87.75)),
        ("AAAAA", point_kind::FIX, e7(42.30, -88.30)),
        ("BBBBB", point_kind::FIX, e7(41.60, -87.40)),
        ("DPA", point_kind::VOR, e7(41.90, -88.26)),
        ("KORD", point_kind::AIRPORT, e7(41.9786, -87.9048)),
        ("ZNB", point_kind::NDB, e7(42.10, -87.70)),
    ];
    let region = s.add("K5");
    let empty = s.add("");
    for (ident, kind, (lat, lon)) in pts {
        let ix = s.add(ident);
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

    // KORD has a coded approach; 1C5 has none.
    m.procs.kind.push(proc_kind::APPROACH);
    m.procs.airport.push(PointIx::new(4));
    m.procs.ident.push(s.add("I28R"));
    m.procs.name.push(StrIx::NONE);
    m.procs.routes.push(Span {
        start: RouteIx::new(0),
        len: 0,
    });
    m.procs.src_nasr = bit_zeros(1);
    m.procs.src_cifp = bit_zeros(1);
    m.procs.coded = bit_zeros(1);
    bit_set(&mut m.procs.coded, 0, true);

    let square = |lat: f64, lon: f64, d: f64| {
        vec![
            e7(lat + d, lon - d),
            e7(lat + d, lon + d),
            e7(lat - d, lon + d),
            e7(lat - d, lon - d),
        ]
    };
    let mut low = square(41.9, -87.9, 0.5);
    low.push(low[0]);
    let rings: Vec<Ring> = vec![
        (
            boundary_source::NASR_ARB,
            stratum::ARTCC_HIGH,
            "ZAU",
            square(41.9, -87.9, 0.8),
        ),
        (
            boundary_source::NASR_ARB,
            stratum::ARTCC_HIGH,
            "ZMP",
            square(43.2, -87.9, 0.4),
        ),
        (boundary_source::NASR_ARB, stratum::ARTCC_LOW, "ZAU", low),
        (
            boundary_source::CIFP_UC,
            stratum::CLASS_B,
            "KORD",
            square(41.98, -87.9, 0.2),
        ),
    ];
    let b = &mut m.boundaries;
    let mut next = 0u32;
    for (source, strat, fac, ring) in &rings {
        b.source.push(*source);
        b.stratum.push(*strat);
        b.edge_interp.push(edge_interp::PER_SEGMENT);
        b.multiple.push(0);
        b.facility.push(s.add(fac));
        b.name.push(StrIx::NONE);
        b.floor_ft.push(ALT_NONE);
        b.ceiling_ft.push(ALT_NONE);
        b.time_code.push(time_code::UNKNOWN);
        b.level.push(level::UNKNOWN);
        b.vertices.push(Span {
            start: VertexIx::new(next),
            len: ring.len() as u32,
        });
        b.segs.push(Span {
            start: SegIx::new(0),
            len: 0,
        });
        next += ring.len() as u32;
        for (lat, lon) in ring {
            m.vertices.push(PosE7 {
                lat: *lat,
                lon: *lon,
            });
        }
    }
    b.floor_agl = bit_zeros(rings.len());
    b.ceiling_agl = bit_zeros(rings.len());
    b.incomplete = bit_zeros(rings.len());

    let p = PointIx::new;
    let mut legs = vec![(p(1), p(3)), (p(3), p(2))];
    if tail != Tail::None {
        legs.push((p(2), PointIx::NONE));
    }
    m.airways.designator.push(s.add("J80"));
    m.airways.designator.push(s.add("V9"));
    m.airways.location.push(b'J');
    m.airways.location.push(b'V');
    m.airways.legs.push(Span {
        start: AirwayLegIx::new(0),
        len: 1,
    });
    m.airways.legs.push(Span {
        start: AirwayLegIx::new(1),
        len: legs.len() as u32 - 1,
    });
    for (f, t) in &legs {
        let l = &mut m.airway_legs;
        l.from.push(*f);
        l.to.push(*t);
        l.mea_ft.push(ALT_NONE);
        l.mea_opp_ft.push(ALT_NONE);
        l.gps_mea_ft.push(ALT_NONE);
        l.mea_dir.push(0);
        l.gps_mea_dir.push(0);
    }
    m.airway_legs.gap = bit_zeros(legs.len());
    m.airway_legs.signal_gap = bit_zeros(legs.len());
    m.airway_legs.dogleg = bit_zeros(legs.len());
    if tail != Tail::None {
        let u = &mut m.unresolved;
        u.role.push(if tail == Tail::Border {
            unresolved_role::BORDER_CROSSING
        } else {
            unresolved_role::AIRWAY_TO
        });
        u.owner_kind.push(owner_kind::AIRWAY);
        u.owner.push(s.add("V9"));
        u.scope.push(s.add("V"));
        // Segment 2 of V9: the end of its second leg.
        u.ordinal.push(2);
        u.name.push(s.add(if tail == Tail::Border {
            "U.S. CANADIAN BORDER-1"
        } else {
            "NOWHERE"
        }));
        u.region.push(empty);
        u.wanted.push(empty);
    }
    m.strings = s.0;
    m
}

fn spec(w: u32, h: u32) -> FrameSpec {
    FrameSpec {
        width: w,
        height: h,
        stride: w * 4,
    }
}

fn texts(l: &DisplayList) -> Vec<&str> {
    l.texts
        .start
        .iter()
        .zip(&l.texts.len)
        .map(|(s, n)| &l.text[*s as usize..(*s + *n) as usize])
        .collect()
}

/// A built list, its stats and the view, for the hand-built model. The developer readouts are on
/// (the tests below read them); a controller view has them off, see
/// `a_controller_screen_has_no_developer_readouts`.
fn build(m: &Model, range: f64, tweak: impl Fn(&mut View)) -> (DisplayList, SceneStats, View) {
    let mut view = view_new(ORD.0, ORD.1, range, 800, 600).unwrap();
    view.diagnostics = true;
    tweak(&mut view);
    let mut l = list_new(scene_caps(m).unwrap()).unwrap();
    let st = build_scene(
        &mut l,
        m,
        &scene_index(m),
        &view,
        &mut scratch_for(m, &view).unwrap(),
    )
    .unwrap();
    assert!(!l.faulted);
    (l, st, view)
}

fn render_buf(l: &DisplayList, w: u32, h: u32) -> Vec<u8> {
    let sp = spec(w, h);
    let mut buf = vec![0u8; frame_len(&sp)];
    rasterize(l, &sp, &mut buf).unwrap();
    buf
}

fn pixel(buf: &[u8], w: u32, x: usize, y: usize) -> u32 {
    let o = (y * w as usize + x) * 4;
    u32::from_le_bytes(buf[o..o + 4].try_into().unwrap())
}

/// How many pixels of the frame have this palette colour.
fn count_colour(buf: &[u8], colour: u8) -> usize {
    let want = pal::PALETTE[usize::from(colour)];
    buf.as_chunks::<4>()
        .0
        .iter()
        .filter(|p| u32::from_le_bytes(**p) == want)
        .count()
}

/// Every range threshold wide open: all that the model has is shown.
fn all_open(v: &mut View) {
    v.fix_max_nm = 1e9;
    v.terminal_wpt_max_nm = 1e9;
    v.runway_max_nm = 1e9;
    v.non_ifr_airport_max_nm = 1e9;
    v.minor_navaid_max_nm = 1e9;
    v.label_max_nm = 1e9;
    v.major_label_max_nm = 1e9;
}

// REQ: OA-DSP-017
#[test]
fn the_map_draws_boundaries_airways_symbols_rings_and_legend_in_their_colours() {
    let m = model(Tail::None);
    validate_model(&m).unwrap();
    let (l, st, view) = build(&m, 50.0, all_open);
    // With every threshold open everything is drawn.
    assert_eq!((st.own_boundaries, st.neighbour_boundaries), (2, 1));
    assert_eq!((st.fixes, st.navaids, st.airports), (2, 2, 2));
    assert_eq!(st.airway_legs, 2);
    assert_eq!(
        (
            st.points_unplaced,
            st.legs_unplaced,
            st.edges_unplaced,
            st.legs_at_border
        ),
        (0, 0, 0, 0)
    );

    // Three polylines (class B is not drawn): own HIGH, neighbour HIGH, own LOW.
    assert_eq!(
        l.polylines.colour,
        vec![pal::ARTCC_HIGH, pal::NEIGHBOUR_HIGH, pal::ARTCC_LOW]
    );
    assert_eq!(
        l.polylines.layer,
        vec![LAYER_ARTCC_HIGH, LAYER_NEIGHBOUR, LAYER_ARTCC_LOW]
    );
    assert_eq!(l.polylines.width, vec![2, 1, 2 | WIDTH_DASHED]);
    // The open own HIGH ring is closed back to its first vertex; the closed LOW ring is not doubled.
    let ring = |i: usize| {
        let (s, n) = (l.polylines.start[i] as usize, l.polylines.len[i] as usize);
        (l.poly_x[s..s + n].to_vec(), l.poly_y[s..s + n].to_vec())
    };
    let (hx, hy) = ring(0);
    assert_eq!((hx[0], hy[0]), (hx[hx.len() - 1], hy[hy.len() - 1]));
    assert!(hx.len() >= 5);
    let (lx, ly) = ring(2);
    assert_eq!((lx[0], ly[0]), (lx[lx.len() - 1], ly[ly.len() - 1]));
    assert_eq!(
        project(&view.proj, m.vertices[0].lat, m.vertices[0].lon),
        Some((hx[0], hy[0]))
    );

    // Airway legs are lines in the airway colour; fixes have triangles; navaids and airports
    // rings with a dot.
    assert!(l.lines.colour.iter().filter(|&&c| c == pal::AIRWAY).count() >= 3);
    assert_eq!(
        l.lines.colour.iter().filter(|&&c| c == pal::FIX).count(),
        3 * 2 + 2,
        "two triangles and two navaid dots"
    );
    assert_eq!(
        l.circles
            .colour
            .iter()
            .filter(|&&c| c == pal::AIRPORT)
            .count(),
        2
    );
    assert_eq!(
        l.circles.colour.iter().filter(|&&c| c == pal::FIX).count(),
        2
    );

    // Rings: one per step out to the corner, each at its true radius, labelled with its range.
    assert_eq!(ring_step_nm(&view.proj), 20.0);
    let rings: Vec<i32> = l
        .circles
        .r
        .iter()
        .zip(&l.circles.colour)
        .filter(|(_, &c)| c == pal::RING)
        .map(|(r, _)| *r)
        .collect();
    assert_eq!(rings.len() as u32, st.rings);
    assert_eq!(rings[0], ring_radius16(&view.proj, 20.0 * NM_M).unwrap());
    let t = texts(&l);
    for label in ["20", "40"] {
        assert!(t.contains(&label), "no ring label {label} in {t:?}");
    }

    // Legend: facility, cycles, range, ring spacing; the boundary key in its own colours.
    let title = t
        .iter()
        .position(|text| *text == "ZAU NASR 20261029 CIFP 2611  NORTH UP  RANGE 50 NM  RINGS 20 NM")
        .unwrap();
    let own_key = t.iter().position(|text| *text == "ZAU HIGH").unwrap();
    assert_eq!((l.texts.x[title], l.texts.y[title]), (8 * 16, 8 * 16));
    assert_eq!((l.texts.x[own_key], l.texts.y[own_key]), (8 * 16, 27 * 16));
    let named = |name: &str, colour: u8| {
        t.iter()
            .zip(&l.texts.colour)
            .any(|(s, &c)| *s == name && c == colour)
    };
    assert!(named("ZAU HIGH", pal::ARTCC_HIGH) && named("ZAU LOW", pal::ARTCC_LOW));
    assert!(named("NEIGHBOUR HIGH", pal::NEIGHBOUR_HIGH));
    assert!(named("NEIGHBOUR LOW", pal::NEIGHBOUR_LOW));
    assert!(t.contains(&"HIDDEN NM: NONE"));

    // The picture: the south-east own HIGH vertex is a HIGH pixel, and the own boundary is two
    // pixels wide there (a vertical edge: two columns).
    let buf = render_buf(&l, 800, 600);
    let (sx, sy) = project(&view.proj, m.vertices[2].lat, m.vertices[2].lon).unwrap();
    let (px, py) = ((sx >> 4) as usize, (sy >> 4) as usize);
    let high = pal::PALETTE[usize::from(pal::ARTCC_HIGH)];
    assert_eq!(pixel(&buf, 800, px, py - 20), high);
    let beside = [
        pixel(&buf, 800, px - 1, py - 20),
        pixel(&buf, 800, px + 1, py - 20),
    ];
    assert!(
        beside.contains(&high),
        "no second pixel beside the edge: {beside:x?}"
    );
}

// REQ: OA-DSP-025
#[test]
fn detail_depends_on_range_with_configurable_thresholds_and_the_legend_says_what_is_hidden() {
    let m = model(Tail::None);
    let (l, st, _) = build(&m, 80.0, |_| {});
    // Above 40 NM: no fixes, no airport without an instrument procedure, no NDB, and labels only
    // for the VOR and the airport with a coded approach, which remain drawn.
    assert_eq!((st.fixes, st.navaids, st.airports, st.labels), (0, 1, 1, 2));
    let t = texts(&l);
    assert!(t.contains(
        &"HIDDEN NM:FIX>40, TERM>20, RWY/LOC>15, NON-IFR>40, NDB/DME/TACAN>40, LABEL>40"
    ));
    assert!(t.contains(&"DPA") && t.contains(&"KORD"));
    // Beyond the wider label range those two go as well, and the line says so.
    let (l, st, _) = build(&m, 120.0, |_| {});
    assert_eq!(st.labels, 0);
    assert!(texts(&l)
        .iter()
        .any(|t| t.ends_with("LABEL>40, VOR/IFR LABEL>100")));
    // Labels are on at 50 NM with the thresholds open, one per drawn symbol.
    let (l, st, _) = build(&m, 50.0, all_open);
    assert_eq!(st.labels, 6);
    let t = texts(&l);
    for name in ["1C5", "AAAAA", "BBBBB", "DPA", "KORD", "ZNB"] {
        assert!(t.contains(&name), "no label {name}");
    }
    // Every threshold is configurable, and the line follows them.
    let (l, st, _) = build(&m, 80.0, |v| {
        v.fix_max_nm = 100.0;
        v.non_ifr_airport_max_nm = 100.0;
        v.minor_navaid_max_nm = 100.0;
        v.label_max_nm = 70.0;
    });
    assert_eq!((st.fixes, st.navaids, st.airports, st.labels), (2, 2, 2, 2));
    assert!(texts(&l)
        .iter()
        .any(|t| t.ends_with("RWY/LOC>15, LABEL>70")));
    let (_, st, _) = build(&m, 80.0, |v| v.fix_max_nm = 79.0);
    assert_eq!(st.fixes, 0);
    let (_, st, _) = build(&m, 80.0, |v| v.fix_max_nm = 80.0);
    assert_eq!(st.fixes, 2, "a threshold equal to the range still shows");
}

// REQ: OA-DSP-025
#[test]
fn every_range_tier_is_visible_at_its_exact_threshold() {
    let m = model(Tail::None);
    let (list, stats, _) = build(&m, 80.0, |view| {
        view.fix_max_nm = 80.0;
        view.terminal_wpt_max_nm = 80.0;
        view.runway_max_nm = 80.0;
        view.non_ifr_airport_max_nm = 80.0;
        view.minor_navaid_max_nm = 80.0;
        view.label_max_nm = 80.0;
        view.major_label_max_nm = 80.0;
    });
    assert_eq!((stats.fixes, stats.navaids, stats.airports), (2, 2, 2));
    assert!(texts(&list).contains(&"HIDDEN NM: NONE"));
}

// REQ: OA-DSP-025
#[test]
fn a_multi_item_hidden_line_keeps_each_disclosure_and_delimiter() {
    let m = model(Tail::None);
    let (list, _, _) = build(&m, 80.0, |view| {
        view.fix_max_nm = 70.0;
        view.terminal_wpt_max_nm = 60.0;
        view.runway_max_nm = 50.0;
        view.non_ifr_airport_max_nm = 40.0;
        view.minor_navaid_max_nm = 30.0;
        view.label_max_nm = 20.0;
        view.major_label_max_nm = 10.0;
    });
    assert!(texts(&list).contains(
        &"HIDDEN NM:FIX>70, TERM>60, RWY/LOC>50, NON-IFR>40, NDB/DME/TACAN>30, LABEL>20, VOR/IFR LABEL>10"
    ));
}

// REQ: OA-DSP-025
#[test]
fn a_single_range_and_disabled_layer_are_both_counted_in_hidden_line() {
    let m = model(Tail::None);
    let (list, _, _) = build(&m, 80.0, |view| {
        view.fix_max_nm = 40.0;
        view.terminal_wpt_max_nm = 100.0;
        view.runway_max_nm = 100.0;
        view.non_ifr_airport_max_nm = 100.0;
        view.minor_navaid_max_nm = 100.0;
        view.label_max_nm = 100.0;
        view.major_label_max_nm = 100.0;
        assert!(layer_set(&mut view.layers, "own-boundary", false));
    });
    assert!(texts(&list).contains(&"HIDDEN NM:FIX>40;OFF:OWN BOUNDARY"));
}

// REQ: OA-DSP-025
#[test]
fn every_layer_can_be_switched_off_and_the_legend_says_so() {
    let m = model(Tail::None);
    let (_, base, _) = build(&m, 50.0, all_open);
    for name in LAYER_NAMES {
        let (l, st, _) = build(&m, 50.0, |v| {
            all_open(v);
            assert!(layer_set(&mut v.layers, name, false));
        });
        let label = match name {
            "own-boundary" => "OWN BOUNDARY",
            "neighbour-boundaries" => "NEIGHBOUR BOUNDARY",
            "high-airways" => "HIGH AIRWAYS",
            "low-airways" => "LOW AIRWAYS",
            "vors" => "VORS",
            "airports" => "AIRPORTS",
            "fixes" => "FIXES",
            "labels" => "LABELS",
            "rings" => "RINGS",
            other => panic!("unexpected layer {other}"),
        };
        let want = format!("HIDDEN NM:;OFF:{label}");
        assert!(
            texts(&l).contains(&want.as_str()),
            "{want} not in {:?}",
            texts(&l)
        );
        match name {
            "own-boundary" => assert_eq!(st.own_boundaries, 0),
            "neighbour-boundaries" => assert_eq!(st.neighbour_boundaries, 0),
            "high-airways" => assert_eq!(st.airway_legs, base.airway_legs - 1),
            "low-airways" => assert_eq!(st.airway_legs, base.airway_legs - 1),
            "vors" => assert_eq!(st.navaids, 0),
            "airports" => assert_eq!(st.airports, 0),
            "fixes" => assert_eq!(st.fixes, 0),
            "labels" => assert_eq!(st.labels, 0),
            "rings" => {
                assert_eq!(st.rings, 0);
                let range_legend = texts(&l)
                    .into_iter()
                    .find(|line| line.contains(" RANGE "))
                    .expect("range legend remains visible");
                assert!(
                    !range_legend.contains(" RINGS "),
                    "disabled ring layer must not advertise ring spacing: {range_legend}"
                );
            }
            other => panic!("{other}"),
        }
    }
    let mut ls = layers_all();
    assert!(!layer_set(&mut ls, "bogus", false));
    assert_eq!(layers_flags(&ls), [true; 9]);
    // Several at once are all named.
    let (l, _, _) = build(&m, 50.0, |v| {
        all_open(v);
        layer_set(&mut v.layers, "fixes", false);
        layer_set(&mut v.layers, "rings", false);
    });
    assert!(texts(&l).contains(&"HIDDEN NM:;OFF:FIXES, RINGS"));
}

// REQ: OA-DSP-026
#[test]
fn the_own_boundary_is_two_pixels_in_full_colour_and_neighbours_one_pixel_and_dimmer() {
    let m = model(Tail::None);
    let (l, _, _) = build(&m, 50.0, |_| {});
    // ZAU's HIGH and LOW: width 2, strata colours; ZMP's HIGH: width 1, the dim colour, under it.
    let by_colour = |c: u8| l.polylines.colour.iter().position(|&x| x == c).unwrap();
    assert_eq!(l.polylines.width[by_colour(pal::ARTCC_HIGH)], 2);
    assert_eq!(
        l.polylines.width[by_colour(pal::ARTCC_LOW)],
        2 | WIDTH_DASHED
    );
    assert_eq!(l.polylines.width[by_colour(pal::NEIGHBOUR_HIGH)], 1);
    assert!(
        l.polylines.layer[by_colour(pal::NEIGHBOUR_HIGH)]
            < l.polylines.layer[by_colour(pal::ARTCC_LOW)]
    );
    // Only the neighbour: the own boundary off leaves no width-2 polyline.
    let (l, _, _) = build(&m, 50.0, |v| {
        layer_set(&mut v.layers, "own-boundary", false);
    });
    assert_eq!(l.polylines.colour, vec![pal::NEIGHBOUR_HIGH]);
    // The facility is the model's: a model built for another ARTCC draws the other one thick.
    let mut other = model(Tail::None);
    other.meta.artcc = "ZMP".into();
    let (l, st, _) = build(&other, 50.0, |_| {});
    assert_eq!((st.own_boundaries, st.neighbour_boundaries), (1, 2));
    assert!(l.polylines.colour.contains(&pal::NEIGHBOUR_LOW));
}

// The form table the colour-blind palette test relies on matches what the scene draws.
// REQ: OA-DSP-016
#[test]
fn the_drawn_forms_match_the_palette_form_table() {
    use oa_display::palette::{form_of, Form};
    let m = model(Tail::None);
    let mut other = model(Tail::None);
    other.meta.artcc = "ZMP".into();
    for model in [&m, &other] {
        let (l, _, _) = build(model, 50.0, |_| {});
        let mut seen = 0;
        for (i, colour) in l.polylines.colour.iter().enumerate() {
            let stored = l.polylines.width[i];
            let drawn = Form::Line {
                width: stored & !WIDTH_DASHED,
                dashed: stored & WIDTH_DASHED != 0,
            };
            assert_eq!(form_of(*colour), Some(drawn), "colour {colour}");
            seen += 1;
        }
        assert!(seen >= 3);
        for (i, colour) in l.lines.colour.iter().enumerate() {
            if *colour == pal::AIRWAY {
                let drawn = Form::Line {
                    width: l.lines.width[i],
                    dashed: false,
                };
                assert_eq!(form_of(pal::AIRWAY), Some(drawn));
            }
        }
    }
    // Every strata combination was drawn: both own and neighbour, HIGH and LOW.
    let colours: Vec<u8> = [&m, &other]
        .into_iter()
        .flat_map(|model| build(model, 50.0, |_| {}).0.polylines.colour)
        .collect();
    for c in [
        pal::ARTCC_HIGH,
        pal::ARTCC_LOW,
        pal::NEIGHBOUR_HIGH,
        pal::NEIGHBOUR_LOW,
    ] {
        assert!(colours.contains(&c), "colour {c} was not drawn");
    }
}

// A LOW boundary is a dashed polyline, a HIGH boundary a solid one.
// REQ: OA-DSP-017
#[test]
fn low_boundaries_are_dashed_and_high_boundaries_solid() {
    let m = model(Tail::None);
    let (l, _, _) = build(&m, 50.0, |_| {});
    for (i, colour) in l.polylines.colour.iter().enumerate() {
        let dashed = l.polylines.width[i] & WIDTH_DASHED != 0;
        let low = *colour == pal::ARTCC_LOW || *colour == pal::NEIGHBOUR_LOW;
        assert_eq!(dashed, low, "colour {colour}");
    }
}

// REQ: OA-DSP-023
#[test]
fn border_crossings_are_reported_in_the_normal_colour_and_never_raise_the_alert() {
    let m = model(Tail::Border);
    validate_model(&m).unwrap();
    let (l, st, _) = build(&m, 50.0, |_| {});
    // The third leg ends at a published border crossing: counted, not drawn, not an alert.
    assert_eq!(
        (
            st.legs_at_border,
            st.legs_unplaced,
            st.points_unplaced,
            st.edges_unplaced
        ),
        (1, 0, 0, 0)
    );
    assert_eq!(st.airway_legs, 2, "the border leg is counted, not drawn");
    let t = texts(&l);
    let i = t
        .iter()
        .position(|s| *s == "1 LEGS END AT BORDER CROSSINGS")
        .unwrap();
    assert_eq!(l.texts.colour[i], pal::TEXT);
    assert!(!t.iter().any(|s| s.starts_with("NOT PLACED")));
    // Without a border row the same leg is a real unplaced leg.
    let m = model(Tail::Unresolved);
    validate_model(&m).unwrap();
    let (l, st, _) = build(&m, 50.0, |_| {});
    assert_eq!((st.legs_at_border, st.legs_unplaced), (0, 1));
    let t = texts(&l);
    let i = t
        .iter()
        .position(|s| *s == "NOT PLACED 0 PTS 1 LEGS 0 EDGES")
        .unwrap();
    assert_eq!(l.texts.colour[i], pal::ALERT);
}

// REQ: OA-DSP-027
#[test]
fn the_alert_colour_is_used_only_when_something_needs_attention() {
    let alerts = |l: &DisplayList| {
        l.lines.colour.iter().filter(|&&c| c == pal::ALERT).count()
            + l.rects.colour.iter().filter(|&&c| c == pal::ALERT).count()
            + l.circles
                .colour
                .iter()
                .filter(|&&c| c == pal::ALERT)
                .count()
            + l.polylines
                .colour
                .iter()
                .filter(|&&c| c == pal::ALERT)
                .count()
            + l.texts.colour.iter().filter(|&&c| c == pal::ALERT).count()
    };
    for (tail, needs) in [
        (Tail::None, false),
        (Tail::Border, false),
        (Tail::Unresolved, true),
    ] {
        let m = model(tail);
        for range in [3.0, 50.0, 80.0, 400.0, 3000.0] {
            let (l, st, _) = build(&m, range, |_| {});
            let unplaced = st.points_unplaced + st.legs_unplaced + st.edges_unplaced;
            assert_eq!(unplaced > 0, needs, "range {range}");
            assert_eq!(alerts(&l) > 0, unplaced > 0, "range {range}");
            let buf = render_buf(&l, 800, 600);
            assert_eq!(count_colour(&buf, pal::ALERT) > 0, needs, "range {range}");
        }
    }
}

/// Text boxes of a list in pixels: (x0, y0, x1, y1, colour, layer, text), from the font metrics.
fn boxes(l: &DisplayList) -> Vec<(i64, i64, i64, i64, u8, u8, String)> {
    let t = texts(l);
    (0..t.len())
        .map(|i| {
            let size = i64::from(l.texts.size[i]);
            let units = (t[i].chars().count() as i64) * 6 - 2;
            let (x, y) = (i64::from(l.texts.x[i]) / 16, i64::from(l.texts.y[i]) / 16);
            (
                x,
                y,
                x + units * size / 6,
                y + size,
                l.texts.colour[i],
                l.texts.layer[i],
                t[i].to_string(),
            )
        })
        .collect()
}

fn overlap(
    a: &(i64, i64, i64, i64, u8, u8, String),
    b: &(i64, i64, i64, i64, u8, u8, String),
) -> bool {
    a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3
}

// REQ: OA-DSP-028
#[test]
fn the_legend_strip_hides_no_map_data_and_its_rows_never_overlap() {
    let m = model(Tail::Border);
    for range in [20.0, 50.0, 250.0] {
        let view = view_new(ORD.0, ORD.1, range, 1920, 1080).unwrap();
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        build_scene(
            &mut l,
            &m,
            &scene_index(&m),
            &view,
            &mut scratch_for(&m, &view).unwrap(),
        )
        .unwrap();
        // The strip: everything of the map within the range is below it.
        let strip = LEGEND_STRIP_PX as i64;
        let (_, y) = project(&view.proj, ORD.0 + (range / 60.5 * 1e7) as i32, ORD.1).unwrap();
        assert!(
            i64::from(y) / 16 >= strip - 2,
            "range {range} reaches row {}",
            y / 16
        );
        // Pixels below the strip are the same with and without the legend.
        let with = render_buf(&l, 1920, 1080);
        let mut bare = l.clone();
        bare.layers_used &= !((1 << LAYER_LEGEND_BG) | (1 << LAYER_LEGEND));
        let without = render_buf(&bare, 1920, 1080);
        let below = strip as usize * 1920 * 4;
        assert_eq!(
            with[below..],
            without[below..],
            "range {range}: the legend covers map pixels"
        );
        // Above it, only legend colours: background, text colours, the rule.
        let legend_colours = [
            pal::BACKGROUND,
            pal::TEXT,
            pal::ARTCC_HIGH,
            pal::ARTCC_LOW,
            pal::NEIGHBOUR_HIGH,
            pal::NEIGHBOUR_LOW,
            pal::ALERT,
            pal::RING,
            pal::DIM_TEXT,
            pal::TARGET,
        ];
        for px in with[..below].as_chunks::<4>().0 {
            let v = u32::from_le_bytes(*px);
            assert!(legend_colours
                .iter()
                .any(|&c| pal::PALETTE[usize::from(c)] == v));
        }
        // The legend rows sit inside the strip and no two overlap.
        let rows: Vec<_> = boxes(&l)
            .into_iter()
            .filter(|b| b.5 == LAYER_LEGEND)
            .collect();
        assert!(rows.len() >= 6);
        for (i, a) in rows.iter().enumerate() {
            assert!(
                a.3 < strip - 2 && a.0 >= 0 && a.2 < 1920,
                "{a:?} leaves the strip"
            );
            for b in &rows[i + 1..] {
                assert!(!overlap(a, b), "{a:?} overlaps {b:?}");
            }
        }
    }
}

// REQ: OA-DSP-029
#[test]
fn ring_labels_sit_on_the_diagonal_and_never_overlap_at_any_spacing() {
    let m = model(Tail::None);
    let mut checked = 0;
    for (w, h) in [(800, 600), (1920, 1080), (640, 480), (1200, 900)] {
        for range in [
            0.5, 1.0, 3.0, 7.0, 10.0, 20.0, 35.0, 60.0, 120.0, 250.0, 400.0, 1000.0, 5000.0,
            20000.0,
        ] {
            let mut view = view_new(ORD.0, ORD.1, range, w, h).unwrap();
            view.label_max_nm = 0.0;
            let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
            let st = build_scene(
                &mut l,
                &m,
                &scene_index(&m),
                &view,
                &mut scratch_for(&m, &view).unwrap(),
            )
            .unwrap();
            let labels: Vec<_> = boxes(&l)
                .into_iter()
                .filter(|b| b.4 == pal::DIM_TEXT && b.5 == LAYER_TEXT)
                .collect();
            assert!(labels.len() as u32 <= st.rings);
            for (i, a) in labels.iter().enumerate() {
                // On the ray 45 degrees east of north from the centre, just beside the ring.
                let (cx, cy) = (view.proj.cx16 / 16.0, view.proj.cy16 / 16.0);
                let (dx, dy) = (a.0 as f64 - 5.0 - cx, cy - (a.1 as f64 + 12.0));
                assert!(
                    (dx - dy).abs() < 1.5,
                    "{a:?} is off the diagonal ({dx}, {dy})"
                );
                for b in &labels[i + 1..] {
                    assert!(
                        !overlap(a, b),
                        "{w}x{h} range {range}: {a:?} overlaps {b:?}"
                    );
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 100, "only {checked} labels checked");
}

/// A valid model of bare points `(kind, ident, lat_e7, lon_e7)` only.
fn points_model(pts: &[(u8, String, i32, i32)]) -> Model {
    let mut m = empty_model(Meta {
        nasr_effective: 20_261_029,
        cifp_cycle: 2611,
        artcc: "ZAU".into(),
        buffer_m: 0,
        nasr_sha256: [1; 32],
        cifp_sha256: [2; 32],
    });
    let mut s = Strings(StrTable::default());
    let region = s.add("K5");
    let empty = s.add("");
    for (kind, ident, lat, lon) in pts {
        let ix = s.add(ident);
        let p = &mut m.points;
        p.kind.push(*kind);
        p.lat.push(*lat);
        p.lon.push(*lon);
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
    m.strings = s.0;
    m
}

fn lcg(seed: &mut u64) -> u32 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    (*seed >> 33) as u32
}

/// Detail by zoom: each kind appears at its own range and not before, whatever its distance from
/// the centre.
// REQ: OA-DSP-025
#[test]
fn terminal_waypoints_runways_and_localizers_follow_the_display_range_not_the_distance() {
    let at = |d: f64| e7(41.9786 + d, -87.9048);
    // The same three symbols near the centre and 0.1 degree (6 NM) north of it.
    let mut pts = Vec::new();
    for (i, d) in [0.0, 0.1].into_iter().enumerate() {
        pts.push((
            point_kind::TERMINAL_WAYPOINT,
            format!("TW{i}"),
            at(d).0,
            at(d).1,
        ));
        pts.push((
            point_kind::THRESHOLD,
            format!("RW{i}"),
            at(d + 0.001).0,
            at(d + 0.001).1,
        ));
        pts.push((
            point_kind::LOCALIZER,
            format!("IL{i}"),
            at(d + 0.002).0,
            at(d + 0.002).1,
        ));
        pts.push((
            point_kind::FIX,
            format!("FX{i}"),
            at(d + 0.003).0,
            at(d + 0.003).1,
        ));
    }
    pts.sort_by(|a, b| a.1.cmp(&b.1));
    let m = points_model(&pts);
    validate_model(&m).unwrap();
    // (range, terminal waypoints, runway symbols, fixes) with the default thresholds.
    for (range, tw, rw, fx) in [
        (10.0, 2, 4, 2),
        (15.0, 2, 4, 2),
        (18.0, 2, 0, 2),
        (20.0, 2, 0, 2),
        (30.0, 0, 0, 2),
        (40.0, 0, 0, 2),
        (41.0, 0, 0, 0),
    ] {
        let (l, st, _) = build(&m, range, |_| {});
        // Both of each kind, or none: the position on screen does not matter.
        let _ = l;
        assert_eq!(
            (st.terminal_waypoints, st.runway_symbols, st.fixes),
            (tw, rw, fx),
            "range {range}"
        );
    }
    // The line says what a range hides, and the thresholds are configurable.
    let (l, _, _) = build(&m, 30.0, |_| {});
    assert!(texts(&l)
        .iter()
        .any(|t| t.starts_with("HIDDEN NM:TERM>20, RWY/LOC>15")));
    let (_, st, _) = build(&m, 30.0, |v| {
        v.terminal_wpt_max_nm = 30.0;
        v.runway_max_nm = 30.0;
    });
    assert_eq!((st.terminal_waypoints, st.runway_symbols), (2, 4));
}

/// Label boxes of the list in pixels, text layer only (point labels and ring labels).
fn label_boxes(l: &DisplayList) -> Vec<(i64, i64, i64, i64, u8, u8, String)> {
    let size = i64::from(LABEL_SIZE_PX);
    let t = texts(l);
    (0..t.len())
        .filter(|&i| l.texts.layer[i] == LAYER_TEXT)
        .map(|i| {
            let w = ((t[i].chars().count() as i64) * 6 - 2) * size / 8;
            let (x, y) = (i64::from(l.texts.x[i]) / 16, i64::from(l.texts.y[i]) / 16);
            let x0 = match l.texts.align[i] {
                ALIGN_LEFT => x,
                _ => x - w,
            };
            (
                x0,
                y,
                x0 + w,
                y + size,
                l.texts.colour[i],
                l.texts.layer[i],
                t[i].to_string(),
            )
        })
        .collect()
}

const LABEL_SIZE_PX: u8 = 12;

// REQ: OA-DSP-032
#[test]
fn labels_in_a_dense_scene_never_overlap_keep_clear_of_the_legend_and_are_counted_when_dropped() {
    let mut seed = 7;
    let mut pts = Vec::new();
    for i in 0..600 {
        let kind = [
            point_kind::FIX,
            point_kind::TERMINAL_WAYPOINT,
            point_kind::AIRPORT,
            point_kind::VOR,
            point_kind::NDB,
        ][lcg(&mut seed) as usize % 5];
        let lat = 41.9786 + (f64::from(lcg(&mut seed) % 1000) - 500.0) / 2500.0;
        let lon = -87.9048 + (f64::from(lcg(&mut seed) % 1000) - 500.0) / 1800.0;
        let (la, lo) = e7(lat, lon);
        pts.push((kind, format!("P{i:03}"), la, lo));
    }
    let m = points_model(&pts);
    validate_model(&m).unwrap();
    for (w, h, range) in [
        (1920u32, 1080u32, 20.0),
        (1920, 1080, 12.0),
        (800, 600, 15.0),
        (1200, 900, 30.0),
    ] {
        let mut view = view_new(ORD.0, ORD.1, range, w, h).unwrap();
        view.diagnostics = true;
        all_open(&mut view);
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        let st = build_scene(
            &mut l,
            &m,
            &scene_index(&m),
            &view,
            &mut scratch_for(&m, &view).unwrap(),
        )
        .unwrap();
        let shown = st.fixes + st.terminal_waypoints + st.navaids + st.airports;
        assert!(shown > 100 && st.labels_dropped > 0, "{st:?}");
        assert_eq!(
            st.labels + st.labels_dropped,
            shown,
            "every shown symbol had a candidate"
        );
        // Every label, the ring labels included, is clear of every other, of the strip and of
        // the screen edge.
        let bx = label_boxes(&l);
        assert!(bx.len() as u32 >= st.labels);
        for (i, a) in bx.iter().enumerate() {
            assert!(
                a.0 >= 0 && a.2 <= i64::from(w) && a.3 <= i64::from(h),
                "{a:?} leaves the screen"
            );
            if a.4 != pal::DIM_TEXT {
                assert!(a.1 >= i64::from(LEGEND_STRIP_PX), "{a:?} is in the strip");
            }
            for b in &bx[i + 1..] {
                assert!(!overlap(a, b), "{w}x{h} {range}: {a:?} overlaps {b:?}");
            }
        }
        // The dropped count is on the legend, in the normal colour.
        let t = texts(&l);
        let want = format!("LABELS DROPPED: {}", st.labels_dropped);
        let i = t.iter().position(|s| *s == want).unwrap();
        assert_eq!(l.texts.colour[i], pal::TEXT);
    }
}

// REQ: OA-DSP-032
#[test]
fn a_navaid_label_is_drawn_ahead_of_every_lower_priority_label_it_overlaps() {
    // A VOR with 40 fixes and 10 airports piled on it, away from the centre.
    let (la, lo) = e7(41.99, -87.80);
    let mut pts = vec![(point_kind::VOR, "ZZVOR".to_string(), la, lo)];
    for i in 0..40 {
        pts.push((
            point_kind::FIX,
            format!("AAF{i:02}"),
            la + i * 20,
            lo + (i % 5) * 20,
        ));
    }
    for i in 0..10 {
        pts.push((
            point_kind::AIRPORT,
            format!("AAA{i}"),
            la - i * 30,
            lo - 100,
        ));
    }
    let m = points_model(&pts);
    let (l, st, _) = build(&m, 10.0, all_open);
    let t = texts(&l);
    // Named last by ident and with the lowest number priority: placed first, so it is drawn.
    assert!(t.contains(&"ZZVOR"), "the VOR label was dropped: {t:?}");
    assert!(st.labels_dropped > 20, "{st:?}");
    // Every drawn label is clear of the VOR's, which is first in the list.
    let bx = label_boxes(&l);
    let v = bx.iter().find(|b| b.6 == "ZZVOR").unwrap();
    for b in bx.iter().filter(|b| b.6 != "ZZVOR") {
        assert!(!overlap(v, b), "{b:?} overlaps the VOR label");
    }
    // The labels are in priority order in the list: the VOR before any airport before any fix.
    let pos = |name: &str| t.iter().position(|s| *s == name).unwrap();
    let first_fix = t.iter().position(|s| s.starts_with("AAF"));
    let first_apt = t.iter().position(|s| s.starts_with("AAA"));
    assert!(pos("ZZVOR") < first_apt.unwrap_or(usize::MAX));
    if let (Some(a), Some(f)) = (first_apt, first_fix) {
        assert!(a < f);
    }
}

/// Padded overlap, as the placer sees it.
fn padded_overlap(a: &[i32; 4], b: &[i32; 4]) -> bool {
    let p = LABEL_PAD16;
    a[0] - p < b[2] + p && b[0] - p < a[2] + p && a[1] - p < b[3] + p && b[1] - p < a[3] + p
}

/// Random candidates in a 1920 by 1080 map area, a scratch holding them, placed.
fn random_scratch(seed: &mut u64, n: usize) -> Scratch {
    let pts: Vec<_> = (0..n)
        .map(|i| (point_kind::FIX, format!("P{i}"), 0, 0))
        .collect();
    let m = points_model(&pts);
    let view = view_new(ORD.0, ORD.1, 50.0, 1920, 1080).unwrap();
    let mut s = scratch_for(&m, &view).unwrap();
    s.bounds = [0, LEGEND_STRIP_PX as i32 * 16, 1920 * 16, 1080 * 16];
    s.used = n;
    for i in 0..n {
        let chars = 2 + lcg(seed) as usize % 7;
        s.prio[i] = 1 + (lcg(seed) % 5) as u8;
        s.x[i] = (lcg(seed) % (1920 * 16)) as i32;
        s.y[i] = (lcg(seed) % (1080 * 16)) as i32;
        s.gap[i] = 8 * 16;
        s.w[i] = ((chars * 6 - 2) * 24) as i32;
        s.point[i] = i as u32;
    }
    // Priority, then the candidate number as the stable key.
    let mut order: Vec<u32> = (0..n as u32).collect();
    order.sort_by_key(|&i| (s.prio[i as usize], i));
    s.order[..n].copy_from_slice(&order);
    s
}

// REQ: OA-DSP-032
#[test]
fn placement_property_no_overlap_and_a_drop_means_every_offset_is_blocked_by_an_equal_or_higher_priority_label(
) {
    let mut seed = 99;
    let mut dropped_total = 0;
    for round in 0..60 {
        let n = 20 + round * 9;
        let mut s = random_scratch(&mut seed, n);
        let placed_n = place_labels(&mut s);
        let boxes_of =
            |s: &Scratch, i: usize, k: u8| label_geom(s.gap[i], s.w[i], s.x[i], s.y[i], k).2;
        let placed: Vec<usize> = (0..n).filter(|&i| s.outcome[i] < 4).collect();
        assert_eq!(placed.len() as u32, placed_n);
        // No two placed labels overlap, padding included.
        for (a, &i) in placed.iter().enumerate() {
            let bi = boxes_of(&s, i, s.outcome[i]);
            let bd = s.bounds;
            assert!(bi[0] >= bd[0] && bi[1] >= bd[1] && bi[2] <= bd[2] && bi[3] <= bd[3]);
            for &j in &placed[a + 1..] {
                assert!(
                    !padded_overlap(&bi, &boxes_of(&s, j, s.outcome[j])),
                    "round {round}: {i} and {j}"
                );
            }
        }
        // Every drop (with room in the grid) is justified at all four offsets: out of bounds or
        // overlapping a label placed earlier, which has equal or higher priority.
        let pos: Vec<usize> = {
            let mut p = vec![0; n];
            for (o, &i) in s.order[..n].iter().enumerate() {
                p[i as usize] = o;
            }
            p
        };
        for i in (0..n).filter(|&i| s.outcome[i] >= 4) {
            assert_eq!(
                s.outcome[i], DROPPED_NO_ROOM,
                "cells never fill at this density"
            );
            dropped_total += 1;
            for k in 0..4 {
                let b = boxes_of(&s, i, k);
                let bd = s.bounds;
                let p = LABEL_PAD16;
                let outside =
                    b[0] - p < bd[0] || b[1] - p < bd[1] || b[2] + p > bd[2] || b[3] + p > bd[3];
                // Some label placed earlier, so of equal or higher priority, takes the offset.
                let blocker = placed.iter().find(|&&j| {
                    pos[j] < pos[i] && padded_overlap(&b, &boxes_of(&s, j, s.outcome[j]))
                });
                if let Some(&j) = blocker {
                    assert!(s.prio[j] <= s.prio[i]);
                } else {
                    assert!(outside, "round {round}: {i} dropped with offset {k} free");
                }
            }
        }
    }
    assert!(
        dropped_total > 100,
        "the property was never exercised: {dropped_total}"
    );
}

// REQ: OA-DSP-032
#[test]
fn a_full_grid_cell_drops_the_label_and_counts_it_without_overflowing() {
    // Thin labels in one 64 pixel cell: more fit by space than the cell holds.
    let n = 90;
    let pts: Vec<_> = (0..n)
        .map(|i| (point_kind::FIX, format!("P{i}"), 0, 0))
        .collect();
    let m = points_model(&pts);
    let view = view_new(ORD.0, ORD.1, 50.0, 1920, 1080).unwrap();
    let mut s = scratch_for(&m, &view).unwrap();
    s.bounds = [0, 104 * 16, 1920 * 16, 1080 * 16];
    s.used = n;
    for i in 0..n {
        s.prio[i] = 4;
        s.x[i] = (i as i32 % 12) * 5 * 16 + 64 * 16 * 3;
        s.y[i] = (i as i32 / 12) * 16 * 16 + 64 * 16 * 3;
        s.gap[i] = 0;
        s.w[i] = 16;
        s.point[i] = i as u32;
    }
    for (i, o) in s.order.iter_mut().enumerate() {
        *o = i as u32;
    }
    let placed = place_labels(&mut s);
    let full = s
        .outcome
        .iter()
        .filter(|&&o| o == DROPPED_CELL_FULL)
        .count();
    assert!(full > 0, "no cell filled");
    assert_eq!(
        placed as usize + full + s.outcome.iter().filter(|&&o| o == DROPPED_NO_ROOM).count(),
        n
    );
    for c in &s.cell_n {
        assert!(usize::from(*c) <= CELL_CAP);
    }
    // The cells are all the allocation there was: nothing grew.
    assert_eq!(s.cell_box.len(), s.cols * s.rows * CELL_CAP);
}

// REQ: OA-DSP-032
#[test]
fn label_placement_is_deterministic_and_does_not_depend_on_the_order_of_the_points() {
    let mut seed = 5;
    let mut pts = Vec::new();
    for i in 0..300 {
        let kind =
            [point_kind::FIX, point_kind::AIRPORT, point_kind::VOR][lcg(&mut seed) as usize % 3];
        let (la, lo) = e7(
            41.9786 + (f64::from(lcg(&mut seed) % 600) - 300.0) / 3000.0,
            -87.9048 + (f64::from(lcg(&mut seed) % 600) - 300.0) / 2200.0,
        );
        pts.push((kind, format!("N{i:03}"), la, lo));
    }
    let labels_of = |pts: &[(u8, String, i32, i32)]| {
        let m = points_model(pts);
        let mut view = view_new(ORD.0, ORD.1, 20.0, 1920, 1080).unwrap();
        all_open(&mut view);
        let index = scene_index(&m);
        let mut sc = scratch_for(&m, &view).unwrap();
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        let st = build_scene(&mut l, &m, &index, &view, &mut sc).unwrap();
        // The same scratch, a second frame: the same list.
        let mut l2 = list_new(scene_caps(&m).unwrap()).unwrap();
        build_scene(&mut l2, &m, &index, &view, &mut sc).unwrap();
        assert_eq!(l, l2);
        let mut v: Vec<_> = (0..l.texts.x.len())
            .filter(|&i| l.texts.layer[i] == LAYER_TEXT)
            .map(|i| {
                (
                    l.texts.x[i],
                    l.texts.y[i],
                    l.texts.align[i],
                    l.texts.colour[i],
                    texts(&l)[i].to_string(),
                )
            })
            .collect();
        v.sort();
        (v, st.labels, st.labels_dropped)
    };
    let first = labels_of(&pts);
    assert!(first.1 > 50 && first.2 > 0);
    let mut shuffled = pts.clone();
    for i in (1..shuffled.len()).rev() {
        shuffled.swap(i, lcg(&mut seed) as usize % (i + 1));
    }
    assert_eq!(labels_of(&shuffled), first);
    assert_eq!(labels_of(&pts), first);
}

// REQ: OA-DSP-030
#[test]
fn rejecting_positions_by_bounding_box_changes_nothing_on_screen() {
    let m = model(Tail::Border);
    for (lat, lon) in [
        ORD,
        e7(42.3, -88.3),
        e7(41.6, -87.4),
        e7(30.0, -100.0),
        e7(0.0, 179.9),
    ] {
        for range in [0.5, 5.0, 50.0, 80.0, 300.0, 3000.0] {
            let mut view = view_new(lat, lon, range, 800, 600).unwrap();
            view.fix_max_nm = 1e9;
            view.non_ifr_airport_max_nm = 1e9;
            view.minor_navaid_max_nm = 1e9;
            let index = scene_index(&m);
            let mut a = list_new(scene_caps(&m).unwrap()).unwrap();
            let mut b = list_new(scene_caps(&m).unwrap()).unwrap();
            let sa = build_scene(
                &mut a,
                &m,
                &index,
                &view,
                &mut scratch_for(&m, &view).unwrap(),
            )
            .unwrap();
            view.bbox = None;
            let sb = build_scene(
                &mut b,
                &m,
                &index,
                &view,
                &mut scratch_for(&m, &view).unwrap(),
            )
            .unwrap();
            assert_eq!(a, b, "{lat},{lon} range {range}: the box changed the list");
            assert_eq!(
                (sa.fixes, sa.navaids, sa.airports, sa.airway_legs, sa.labels),
                (sb.fixes, sb.navaids, sb.airports, sb.airway_legs, sb.labels)
            );
        }
    }
}

// REQ: OA-DSP-018
#[test]
fn an_overflowing_scene_is_an_error_and_the_list_is_never_drawn() {
    let m = model(Tail::None);
    let (_, _, view) = build(&m, 50.0, |_| {});
    let index = scene_index(&m);
    let full = scene_caps(&m).unwrap();
    // Each table, one row short of what the scene needs, fails by name.
    let mut l = list_new(full).unwrap();
    build_scene(
        &mut l,
        &m,
        &index,
        &view,
        &mut scratch_for(&m, &view).unwrap(),
    )
    .unwrap();
    let used = (
        l.lines.x0.len(),
        l.circles.x.len(),
        l.polylines.start.len(),
        l.poly_x.len(),
        l.texts.x.len(),
        l.text.len(),
    );
    for (what, caps) in [
        (
            "lines",
            ListCaps {
                lines: used.0 - 1,
                ..full
            },
        ),
        (
            "circles",
            ListCaps {
                circles: used.1 - 1,
                ..full
            },
        ),
        (
            "polylines",
            ListCaps {
                polylines: used.2 - 1,
                ..full
            },
        ),
        (
            "polyline vertices",
            ListCaps {
                poly_vertices: used.3 - 1,
                ..full
            },
        ),
        (
            "texts",
            ListCaps {
                texts: used.4 - 1,
                ..full
            },
        ),
        (
            "text bytes",
            ListCaps {
                text_bytes: used.5 - 1,
                ..full
            },
        ),
        ("rects", ListCaps { rects: 0, ..full }),
    ] {
        let mut l = list_new(caps).unwrap();
        match build_scene(
            &mut l,
            &m,
            &index,
            &view,
            &mut scratch_for(&m, &view).unwrap(),
        ) {
            Err(DisplayError::Full { table, .. }) => assert_eq!(table, what),
            other => panic!("{what}: {other:?}"),
        }
        assert!(l.faulted);
        let sp = spec(800, 600);
        let mut buf = vec![7u8; frame_len(&sp)];
        assert_eq!(render(&l, &sp, &mut buf), Err(RenderError::FaultedList));
        assert!(buf.iter().all(|&b| b == 7));
        // The next frame, with room, recovers: clearing resets the fault.
        list_clear(&mut l);
        assert!(!l.faulted);
    }
    // The capacities scene_caps gives hold at every range, extreme centres, and a huge zoom, with
    // every threshold wide open so the most is drawn.
    for tail in [Tail::None, Tail::Border, Tail::Unresolved] {
        let m = model(tail);
        let index = scene_index(&m);
        let full = scene_caps(&m).unwrap();
        for (lat, lon) in [
            ORD,
            (899_000_000, 0),
            (-899_000_000, 1_800_000_000),
            (0, -1_800_000_000),
            (0, 0),
        ] {
            for range in [0.05, 1.0, 60.0, 500.0, 5_000.0, 20_000.0] {
                let mut view = view_new(lat, lon, range, 640, 480).unwrap();
                view.fix_max_nm = 1e9;
                view.non_ifr_airport_max_nm = 1e9;
                view.minor_navaid_max_nm = 1e9;
                view.label_max_nm = 1e9;
                view.terminal_wpt_max_nm = 1e9;
                view.runway_max_nm = 1e9;
                view.major_label_max_nm = 1e9;
                let mut l = list_new(full).unwrap();
                build_scene(
                    &mut l,
                    &m,
                    &index,
                    &view,
                    &mut scratch_for(&m, &view).unwrap(),
                )
                .unwrap_or_else(|e| panic!("{lat},{lon} {range}: {e}"));
                let mut buf = vec![0u8; 640 * 480 * 4];
                rasterize(&l, &spec(640, 480), &mut buf).unwrap();
            }
        }
    }
}

// REQ: OA-DSP-019
#[test]
fn frames_are_identical_and_never_change_the_lists_capacity() {
    let m = model(Tail::Border);
    let index = scene_index(&m);
    let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
    let caps = list_capacities(&l);
    let sp = spec(800, 600);
    let mut buf = vec![0u8; frame_len(&sp)];
    let mut digests = Vec::new();
    for range in [60.0, 250.0, 5.0, 60.0, 1000.0, 60.0] {
        let view = view_new(ORD.0, ORD.1, range, 800, 600).unwrap();
        build_scene(
            &mut l,
            &m,
            &index,
            &view,
            &mut scratch_for(&m, &view).unwrap(),
        )
        .unwrap();
        let d = render(&l, &sp, &mut buf).unwrap();
        assert_eq!(
            list_capacities(&l),
            caps,
            "range {range} changed a capacity"
        );
        digests.push(d);
    }
    // The same view gives the same list and the same bytes, however many frames came between.
    assert_eq!(digests[0], digests[3]);
    assert_eq!(digests[0], digests[5]);
    assert_ne!(digests[0], digests[1]);
    let view = view_new(ORD.0, ORD.1, 60.0, 800, 600).unwrap();
    let mut fresh = list_new(scene_caps(&m).unwrap()).unwrap();
    build_scene(
        &mut fresh,
        &m,
        &index,
        &view,
        &mut scratch_for(&m, &view).unwrap(),
    )
    .unwrap();
    build_scene(
        &mut l,
        &m,
        &index,
        &view,
        &mut scratch_for(&m, &view).unwrap(),
    )
    .unwrap();
    assert_eq!(fresh, l);
}

// REQ: OA-DSP-012
#[test]
fn the_hand_built_map_renders_to_a_pinned_hash() {
    // The projection uses the platform's trigonometry, which may differ in the last bit between
    // libm versions; this scene is built so no vertex lies near a 1/16 pixel rounding boundary on
    // the machines checked. A mismatch here with the raster goldens (in `raster.rs`) intact means
    // the projection moved, not the rasterizer.
    let m = model(Tail::Border);
    let (l, _, _) = build(&m, 50.0, |_| {});
    let sp = spec(800, 600);
    let mut buf = vec![0u8; frame_len(&sp)];
    let d = render(&l, &sp, &mut buf).unwrap();
    if let Some(dir) = std::env::var_os("OA_DISPLAY_DUMP") {
        let mut out = Vec::new();
        oa_display::ppm::write_ppm(&mut out, &sp, &buf).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("hand-built-map.ppm"), out).unwrap();
    }
    // The renderer-derived 19-pixel legend pitch moves row anchors from 8/26/44/62/80 to
    // 8/27/46/65/84, so the legend furniture and this raster digest change together. The HIDDEN
    // row remains wider than 800 pixels at 50 NM and is marked at the right edge by a bar.
    assert_eq!(
        to_hex(&d),
        "f3a6ed508e68c27d1d109dcaebd2caa36a926eb2c1d842756240c92d2503905d"
    );
}

// REQ: OA-DSP-025, OA-DSP-107
#[test]
fn a_controller_screen_has_no_developer_readouts() {
    let m = model(Tail::Border);
    // Everything that raises a readout: ranges past every threshold, labels dropped, and a leg
    // that cannot be placed.
    let (on, st, _) = build(&m, 50.0, |_| {});
    assert!(texts(&on).iter().any(|t| t.starts_with("HIDDEN NM:")));
    let (off, st_off, view) = build(&m, 50.0, |v| v.diagnostics = false);
    assert!(!view.diagnostics);
    assert_eq!(
        st, st_off,
        "the scene itself does not change, only the legend"
    );
    let t = texts(&off);
    assert!(!t.iter().any(|s| s.starts_with("HIDDEN")), "{t:?}");
    assert!(!t.iter().any(|s| s.starts_with("LABELS DROPPED")), "{t:?}");
    assert!(!t.iter().any(|s| s.starts_with("NOT PLACED")), "{t:?}");
    // The facility and range line, and the boundary key, stay.
    assert!(t.iter().any(|s| s.contains("RANGE 50 NM")), "{t:?}");
    let default = view_new(ORD.0, ORD.1, 50.0, 800, 600).unwrap();
    assert!(!default.diagnostics, "off by default");
    // The controller frame, pinned. The diagnostics frame is pinned above.
    let sp = spec(800, 600);
    let mut buf = vec![0u8; frame_len(&sp)];
    let d = render(&off, &sp, &mut buf).unwrap();
    assert_eq!(
        to_hex(&d),
        "e338becac5b1f7b8029217c72a9f3c0b26eb3a3fa9f895a2cdf487a711943bec"
    );
}

fn tmp(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name)
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

// REQ: OA-DSP-022
#[test]
fn the_command_line_renders_a_snapshot_to_a_ppm_whose_hash_it_reports() {
    let snap = tmp("hand-built.snapshot");
    let ppm = tmp("hand-built.ppm");
    let bytes = encode(&model(Tail::Border)).unwrap();
    std::fs::write(&snap, &bytes).unwrap();
    assert!(decode(&bytes).is_ok());
    let mut out = Vec::new();
    cli::run(
        &args(&[
            "render",
            "--snapshot",
            snap.to_str().unwrap(),
            "--centre",
            "41.9786,-87.9048",
            "--range-nm",
            "60",
            "--size",
            "800x600",
            "--out",
            ppm.to_str().unwrap(),
            "--hash",
        ]),
        &mut out,
    )
    .unwrap();
    let said = String::from_utf8(out).unwrap();
    let file = std::fs::read(&ppm).unwrap();
    let header = b"P6\n800 600\n255\n";
    assert_eq!(&file[..header.len()], header);
    assert_eq!(file.len(), header.len() + 800 * 600 * 3);
    // The printed hash is the SHA-256 of the XRGB frame: rebuild it from the file's RGB.
    let mut xrgb = Vec::new();
    for px in file[header.len()..].as_chunks::<3>().0 {
        xrgb.extend_from_slice(&[px[2], px[1], px[0], 0]);
    }
    let want = to_hex(&sha256(&xrgb));
    assert!(said.contains(&format!("sha256   {want}")), "{said}");
    // And the same picture the library gives for the same model and view.
    let view = view_new(ORD.0, ORD.1, 60.0, 800, 600).unwrap();
    let m = decode(&bytes).unwrap();
    let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
    build_scene(
        &mut l,
        &m,
        &scene_index(&m),
        &view,
        &mut scratch_for(&m, &view).unwrap(),
    )
    .unwrap();
    let sp = spec(800, 600);
    let mut buf = vec![0u8; frame_len(&sp)];
    rasterize(&l, &sp, &mut buf).unwrap();
    assert_eq!(to_hex(&frame_digest(&sp, &buf).unwrap()), want);
    assert!(said.contains("boundaries") && said.contains("time     build"));
}

// REQ: OA-DSP-022, OA-DSP-035
#[test]
fn oa_scope_binary_renders_and_refuses_malformed_cli_input() {
    let snapshot = tmp("built-oa-scope.snapshot");
    let ppm = tmp("built-oa-scope.ppm");
    std::fs::write(&snapshot, encode(&model(Tail::Border)).unwrap()).unwrap();
    let snapshot_path = snapshot.to_str().unwrap();
    let ppm_path = ppm.to_str().unwrap();
    let run_binary = |argv: &[&str]| {
        // seal-allow: execute the package's built binary on this test's synthetic snapshot and temp output.
        std::process::Command::new(env!("CARGO_BIN_EXE_oa-scope"))
            .args(argv)
            .output()
            .expect("run test-owned oa-scope invocation")
    };
    let valid = [
        "render",
        "--snapshot",
        snapshot_path,
        "--centre",
        "41.9786,-87.9048",
        "--range-nm",
        "60",
        "--size",
        "800x600",
        "--out",
        ppm_path,
        "--hash",
    ];
    let rendered = run_binary(&valid);
    assert!(
        rendered.status.success(),
        "{}",
        String::from_utf8_lossy(&rendered.stderr)
    );
    // seal-allow: read back only the PPM created by this test in its target temp directory.
    let bytes = std::fs::read(&ppm).unwrap();
    let header = b"P6\n800 600\n255\n";
    assert!(bytes.starts_with(header));
    assert_eq!(bytes.len(), header.len() + 800 * 600 * 3);
    assert!(String::from_utf8_lossy(&rendered.stdout).contains("sha256"));

    let malformed = [
        "render",
        "--snapshot",
        snapshot_path,
        "--centre",
        "NaN,-87.9048",
        "--range-nm",
        "60",
        "--size",
        "800x600",
        "--out",
        ppm_path,
    ];
    let refused = run_binary(&malformed);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--centre"));
}

// REQ: OA-DSP-022
#[test]
fn bad_command_lines_are_usage_errors_that_name_the_problem() {
    let ok = [
        "render",
        "--snapshot",
        "a",
        "--centre",
        "41.9,-87.9",
        "--range-nm",
        "50",
        "--size",
        "640x480",
        "--out",
        "o",
    ];
    assert!(cli::parse_render_args(&args(&ok[1..])).is_ok());
    let with = |flag: &str, value: &str| {
        let mut v = args(&ok[1..]);
        let i = v.iter().position(|a| a == flag).unwrap();
        v[i + 1] = value.to_string();
        cli::parse_render_args(&v).unwrap_err().to_string()
    };
    assert!(with("--centre", "41.9").contains("--centre"));
    assert!(with("--centre", "91,0").contains("outside"));
    assert!(with("--centre", "x,y").contains("--centre"));
    assert!(with("--size", "640").contains("--size"));
    assert!(with("--size", "10x10").contains("outside"));
    assert!(with("--size", "9000x480").contains("outside"));
    assert!(with("--range-nm", "far").contains("--range-nm"));
    let missing = cli::parse_render_args(&args(&ok[1..ok.len() - 2]))
        .unwrap_err()
        .to_string();
    assert!(missing.contains("missing --out"));
    let twice = cli::parse_render_args(&args(&[&ok[1..], &["--out", "p"]].concat()))
        .unwrap_err()
        .to_string();
    assert!(twice.contains("more than once"));
    let unknown = cli::parse_render_args(&args(&["--bogus"]))
        .unwrap_err()
        .to_string();
    assert!(unknown.contains("unknown argument"));
    assert!(cli::parse_render_args(&args(&["--snapshot"]))
        .unwrap_err()
        .to_string()
        .contains("missing value"));
    // A range outside the projection's limits fails at the view, not in a panic.
    let mut sink = Vec::new();
    let e = cli::run(
        &args(&[
            "render",
            "--snapshot",
            "/nonexistent",
            "--centre",
            "0,0",
            "--range-nm",
            "50",
            "--size",
            "640x480",
            "--out",
            "o",
        ]),
        &mut sink,
    );
    assert!(e.unwrap_err().to_string().contains("read"));
    assert!(cli::run(&args(&[]), &mut sink).is_err());
    assert!(cli::run(&args(&["--help"]), &mut sink).is_ok());
}

// REQ: OA-DSP-031
#[test]
fn the_frame_hash_is_computed_only_on_request_and_layers_come_from_the_command_line() {
    let snap = tmp("hand-built-hash.snapshot");
    std::fs::write(&snap, encode(&model(Tail::Border)).unwrap()).unwrap();
    let run = |extra: &[&str]| {
        let ppm = tmp("hand-built-hash.ppm");
        let mut v = vec![
            "render",
            "--snapshot",
            snap.to_str().unwrap(),
            "--centre",
            "41.9786,-87.9048",
            "--range-nm",
            "50",
            "--size",
            "800x600",
            "--out",
            ppm.to_str().unwrap(),
        ];
        v.extend_from_slice(extra);
        let mut out = Vec::new();
        cli::run(&args(&v), &mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    let plain = run(&[]);
    assert!(!plain.contains("sha256"), "{plain}");
    assert!(run(&["--hash"]).contains("sha256 "));
    // Hiding layers and moving thresholds go through, and a bad layer name is a usage error.
    let hidden = run(&[
        "--hide",
        "fixes,rings",
        "--fix-max-nm",
        "10",
        "--label-max-nm",
        "5",
    ]);
    assert!(hidden.contains("0 fixes"), "{hidden}");
    let e = cli::run(
        &args(&[
            "render",
            "--snapshot",
            "a",
            "--centre",
            "0,0",
            "--range-nm",
            "5",
            "--size",
            "640x480",
            "--out",
            "o",
            "--hide",
            "bogus",
        ]),
        &mut Vec::new(),
    );
    assert!(e.unwrap_err().to_string().contains("bogus"));
}

/// Renders the hand-built model through the command line at `size` with some layers hidden.
fn render_text(name: &str, size: &str) -> String {
    let snap = tmp(&format!("{name}.snapshot"));
    let ppm = tmp(&format!("{name}.ppm"));
    std::fs::write(&snap, encode(&model(Tail::Border)).unwrap()).unwrap();
    let mut out = Vec::new();
    cli::run(
        &args(&[
            "render",
            "--snapshot",
            snap.to_str().unwrap(),
            "--centre",
            "41.9786,-87.9048",
            "--range-nm",
            "60",
            "--size",
            size,
            "--out",
            ppm.to_str().unwrap(),
            "--hide",
            "fixes",
            "--hide",
            "labels",
            "--diagnostics",
        ]),
        &mut out,
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

// REQ: OA-DSP-034
#[test]
fn a_legend_cut_by_a_narrow_screen_is_marked_and_given_whole_in_the_text_output() {
    let hidden = "HIDDEN NM:RWY/LOC>15, NON-IFR>40, NDB/DME/TACAN>40;OFF:FIXES, LABELS";
    let narrow = render_text("legend-narrow", "64x120");
    assert!(narrow.contains(hidden), "{narrow}");
    assert!(narrow.contains("RANGE 60 NM"), "{narrow}");
    assert!(narrow.contains("legend   "), "{narrow}");
    // A screen wide enough for every row says nothing about the legend.
    let wide = render_text("legend-wide", "1600x600");
    assert!(!wide.contains("legend   "), "{wide}");
    assert!(!wide.contains(hidden), "{wide}");
}

// REQ: OA-DSP-034
#[test]
fn every_legend_text_past_the_edge_gets_a_bar_at_the_narrowest_width() {
    let m = model(Tail::Border);
    let mut view = view_new(ORD.0, ORD.1, 60.0, 64, 120).unwrap();
    layer_set(&mut view.layers, "fixes", false);
    let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
    let st = build_scene(
        &mut l,
        &m,
        &scene_index(&m),
        &view,
        &mut scratch_for(&m, &view).unwrap(),
    )
    .unwrap();
    assert!(!l.faulted);
    let over = |l: &DisplayList| {
        let t = texts(l);
        (0..t.len())
            .filter(|&i| l.texts.layer[i] == LAYER_LEGEND)
            .filter(|&i| l.texts.x[i] / 16 + 12 * t[i].chars().count() as i32 - 4 > 64)
            .count()
    };
    assert!(st.legend_cut > 0);
    assert_eq!(st.legend_cut as usize, over(&l));
    let bars = l
        .lines
        .layer
        .iter()
        .zip(&l.lines.x0)
        .filter(|(&la, &x)| la == LAYER_LEGEND && x == 63 * 16)
        .count();
    assert_eq!(bars, st.legend_cut as usize);
}

// REQ: OA-DSP-025
#[test]
fn compact_hidden_legend_uses_nine_pixel_text_and_fits_its_full_line() {
    let expected = "HIDDEN NM:FIX>19999.9, TERM>19999.9, RWY/LOC>19999.9, NON-IFR>19999.9, NDB/DME/TACAN>19999.9, LABEL>19999.9, VOR/IFR LABEL>19999.9;OFF:BOUNDARIES, AIRWAYS, RINGS";
    let m = model(Tail::None);
    let expected_chars = expected.chars().count() as i32;
    let bounds = (6, 44, 8 + expected_chars * 9 + 2, 59);
    assert_eq!(bounds, (6, 44, 1_459, 59));
    assert!(bounds.2 <= 1_500);
    assert!(8 + expected_chars * 12 + 2 > 1_500);
    for (width, expected_cuts) in [(1_500, 0u32), (1_450, 1u32)] {
        let mut view = view_new(ORD.0, ORD.1, 20_000.0, width, 600).unwrap();
        view.diagnostics = true;
        view.fix_max_nm = 19_999.9;
        view.terminal_wpt_max_nm = 19_999.9;
        view.runway_max_nm = 19_999.9;
        view.non_ifr_airport_max_nm = 19_999.9;
        view.minor_navaid_max_nm = 19_999.9;
        view.label_max_nm = 19_999.9;
        view.major_label_max_nm = 19_999.9;
        for layer in [
            "own-boundary",
            "neighbour-boundaries",
            "high-airways",
            "low-airways",
            "rings",
        ] {
            assert!(layer_set(&mut view.layers, layer, false));
        }
        let mut list = list_new(scene_caps(&m).unwrap()).unwrap();
        let stats = build_scene(
            &mut list,
            &m,
            &scene_index(&m),
            &view,
            &mut scratch_for(&m, &view).unwrap(),
        )
        .unwrap();
        let row = texts(&list)
            .iter()
            .position(|text| *text == expected)
            .expect("complete hidden legend row is present");
        // Nothing was labelled or dropped on this scene, so the readout is not drawn.
        assert_eq!(stats.labels + stats.labels_dropped, 0);
        assert!(!texts(&list).iter().any(|t| t.starts_with("LABELS DROPPED")));
        assert!(!texts(&list).iter().any(|t| t.starts_with("NOT PLACED")));
        assert_eq!(list.texts.size[row], 9);
        assert_eq!((list.texts.x[row], list.texts.y[row]), (8 * 16, 84 * 16));
        assert_eq!(stats.legend_cut, expected_cuts);
        let bars: Vec<_> = (0..list.lines.layer.len())
            .filter(|&index| {
                list.lines.layer[index] == LAYER_LEGEND
                    && list.lines.x0[index] == (width as i32 - 1) * 16
            })
            .map(|index| (list.lines.y0[index], list.lines.y1[index]))
            .collect();
        if expected_cuts == 0 {
            assert!(bars.is_empty());
        } else {
            assert_eq!(bars.as_slice(), &[(84 * 16, 93 * 16)]);
        }
    }
}

// REQ: OA-DSP-035
#[test]
fn a_non_finite_or_out_of_range_command_line_number_is_refused_when_parsed() {
    let ok = [
        "--snapshot",
        "a",
        "--centre",
        "41.9,-87.9",
        "--range-nm",
        "50",
        "--size",
        "640x480",
        "--out",
        "o",
    ];
    let with = |flag: &str, value: &str| {
        let mut v = args(&ok);
        let i = v.iter().position(|a| a == flag).unwrap();
        v[i + 1] = value.to_string();
        cli::parse_render_args(&v)
    };
    for bad in ["nan", "inf", "-inf", "1e999", "0", "0.01", "20001", "-5"] {
        let e = with("--range-nm", bad).unwrap_err().to_string();
        assert!(e.contains("--range-nm"), "{bad}: {e}");
    }
    assert!(with("--range-nm", "0.05").is_ok());
    assert!(with("--range-nm", "20000").is_ok());
    for bad in ["nan,0", "0,inf", "inf,-inf", "1e999,0"] {
        let e = with("--centre", bad).unwrap_err().to_string();
        assert!(e.contains("--centre"), "{bad}: {e}");
    }
    let mut v = args(&ok);
    v.extend(args(&["--fix-max-nm", "nan"]));
    assert!(cli::parse_render_args(&v).is_err());
}

// REQ: OA-DSP-036
#[test]
fn a_boundary_that_asks_for_a_huge_list_is_refused_before_anything_is_allocated() {
    let mut m = model(Tail::None);
    // One more ARTCC boundary claiming 10 million vertices: 640 million polyline vertices, about
    // 2.5 GB per column, more than the display limit. The model never holds those vertices.
    m.boundaries.stratum.push(stratum::ARTCC_HIGH);
    m.boundaries.vertices.push(Span {
        start: VertexIx::new(0),
        len: 10_000_000,
    });
    match scene_caps(&m) {
        Err(DisplayError::TooLarge {
            what,
            requested,
            limit,
        }) => {
            assert_eq!(what, "boundary polyline vertices");
            assert_eq!(limit, MAX_LIST_ROWS as u128);
            assert!(requested > limit, "{requested}");
        }
        other => panic!("{other:?}"),
    }
    // A list asked for by hand above the limit is refused too, not allocated.
    let caps = ListCaps {
        lines: 1,
        rects: 1,
        circles: 1,
        polylines: 1,
        poly_vertices: usize::MAX,
        texts: 1,
        text_bytes: 1,
    };
    assert!(matches!(list_new(caps), Err(DisplayError::TooLarge { .. })));
    let caps = ListCaps {
        poly_vertices: 1,
        text_bytes: MAX_LIST_TEXT_BYTES + 1,
        ..caps
    };
    assert!(matches!(
        list_new(caps),
        Err(DisplayError::TooLarge {
            what: "text bytes",
            ..
        })
    ));
}

// REQ: OA-DSP-036
#[test]
fn a_screen_that_asks_for_a_huge_label_grid_is_refused() {
    let m = model(Tail::None);
    let mut view = view_new(ORD.0, ORD.1, 50.0, 800, 600).unwrap();
    view.proj.width = 1 << 16;
    view.proj.height = 1 << 16;
    assert!(matches!(
        scratch_for(&m, &view),
        Err(DisplayError::TooLarge {
            what: "label grid boxes",
            ..
        })
    ));
}

// REQ: OA-DSP-036
#[test]
fn the_model_and_screens_the_display_is_built_for_are_within_the_limits() {
    let m = model(Tail::Border);
    let caps = scene_caps(&m).unwrap();
    assert!(caps.poly_vertices <= MAX_LIST_ROWS);
    let view = view_new(ORD.0, ORD.1, 50.0, 8192, 8192).unwrap();
    assert!(scratch_for(&m, &view).is_ok());
}

type Setter = fn(&mut View, f64);
type Poke = fn(&mut View);

// REQ: OA-DSP-037
#[test]
fn a_threshold_that_is_not_a_finite_non_negative_number_is_refused_by_build_scene() {
    let m = model(Tail::None);
    let index = scene_index(&m);
    let fields: [(&str, Setter); 7] = [
        ("fix_max_nm", |v, x| v.fix_max_nm = x),
        ("terminal_wpt_max_nm", |v, x| v.terminal_wpt_max_nm = x),
        ("runway_max_nm", |v, x| v.runway_max_nm = x),
        ("non_ifr_airport_max_nm", |v, x| {
            v.non_ifr_airport_max_nm = x
        }),
        ("minor_navaid_max_nm", |v, x| v.minor_navaid_max_nm = x),
        ("label_max_nm", |v, x| v.label_max_nm = x),
        ("major_label_max_nm", |v, x| v.major_label_max_nm = x),
    ];
    for (name, set) in fields {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            let mut view = view_new(ORD.0, ORD.1, 50.0, 800, 600).unwrap();
            set(&mut view, bad);
            let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
            let r = build_scene(
                &mut l,
                &m,
                &index,
                &view,
                &mut scratch_for(&m, &view).unwrap(),
            );
            assert!(
                matches!(r, Err(DisplayError::BadView(_))),
                "{name} = {bad}: {r:?}"
            );
        }
        // Zero is a valid threshold: nothing of that kind is shown.
        let mut view = view_new(ORD.0, ORD.1, 50.0, 800, 600).unwrap();
        set(&mut view, 0.0);
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        build_scene(
            &mut l,
            &m,
            &index,
            &view,
            &mut scratch_for(&m, &view).unwrap(),
        )
        .unwrap();
    }
}

// REQ: OA-DSP-037
#[test]
fn a_projection_with_non_finite_numbers_is_refused_by_build_scene() {
    let m = model(Tail::None);
    let index = scene_index(&m);
    let good = view_new(ORD.0, ORD.1, 50.0, 800, 600).unwrap();
    let fields: [(&str, Poke); 5] = [
        ("range_nm", |v| v.proj.range_nm = f64::NAN),
        ("scale", |v| v.proj.scale = f64::INFINITY),
        ("cx16", |v| v.proj.cx16 = f64::NAN),
        ("cy16", |v| v.proj.cy16 = f64::NAN),
        ("radius_m", |v| v.proj.radius_m = f64::NAN),
    ];
    for (name, set) in fields {
        let mut view = good;
        set(&mut view);
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        let r = build_scene(
            &mut l,
            &m,
            &index,
            &view,
            &mut scratch_for(&m, &good).unwrap(),
        );
        assert!(matches!(r, Err(DisplayError::BadView(_))), "{name}: {r:?}");
    }
}

fn three_named_points() -> Vec<(u8, String, i32, i32)> {
    let (la, lo) = ORD;
    vec![
        (point_kind::VOR, "ABC".into(), la + 1_200_000, lo + 900_000),
        (point_kind::FIX, "DEF".into(), la - 900_000, lo + 2_400_000),
        (
            point_kind::AIRPORT,
            "GHI".into(),
            la + 600_000,
            lo - 2_000_000,
        ),
    ]
}

fn render_with(m: &Model, view: &View, sc: &mut Scratch) -> (DisplayList, SceneStats) {
    let index = scene_index(m);
    let mut l = list_new(scene_caps(m).unwrap()).unwrap();
    let st = build_scene(&mut l, m, &index, view, sc).unwrap();
    (l, st)
}

fn open_view() -> View {
    let mut view = view_new(ORD.0, ORD.1, 20.0, 1920, 1080).unwrap();
    all_open(&mut view);
    view
}

// REQ: OA-DSP-054
#[test]
fn a_cloned_scratch_renders_named_candidates_exactly_like_a_fresh_one() {
    let m = points_model(&three_named_points());
    let view = open_view();
    let (fresh_list, fresh_st) = render_with(&m, &view, &mut scratch_for(&m, &view).unwrap());
    assert!(fresh_st.labels == 3, "{fresh_st:?}");
    let sized = scratch_for(&m, &view).unwrap();
    let mut cloned = sized.clone();
    let (cloned_list, cloned_st) = render_with(&m, &view, &mut cloned);
    assert_eq!(cloned_list, fresh_list);
    assert_eq!(cloned_st, fresh_st);
    assert_eq!(cloned.used, 3);
    // Cloning after a frame, and rendering again, still gives the same list.
    let mut again = cloned.clone();
    assert_eq!(render_with(&m, &view, &mut again).0, fresh_list);
}

// REQ: OA-DSP-054
#[test]
fn a_reused_scratch_ignores_stale_entries_beyond_the_candidates_it_is_given() {
    let big = points_model(&three_named_points());
    let small = points_model(&three_named_points()[1..2]);
    let view = open_view();
    let mut sc = scratch_for(&big, &view).unwrap();
    assert_eq!(render_with(&big, &view, &mut sc).1.labels, 3);
    assert_eq!(sc.used, 3);
    let (reused_list, reused_st) = render_with(&small, &view, &mut sc);
    let (fresh_list, fresh_st) =
        render_with(&small, &view, &mut scratch_for(&small, &view).unwrap());
    assert_eq!(reused_list, fresh_list);
    assert_eq!(reused_st, fresh_st);
    assert_eq!(sc.used, 1);
    // And back to the larger frame on the same scratch.
    let (back, _) = render_with(&big, &view, &mut sc);
    assert_eq!(
        back,
        render_with(&big, &view, &mut scratch_for(&big, &view).unwrap()).0
    );
}

// REQ: OA-DSP-054
#[test]
fn a_shortened_label_buffer_is_refused_on_a_model_with_named_candidates() {
    let m = points_model(&three_named_points());
    let view = open_view();
    let index = scene_index(&m);
    let good = scratch_for(&m, &view).unwrap();
    type Cut = fn(&mut Scratch);
    let cuts: [(&str, Cut); 9] = [
        ("prio", |s| s.prio.truncate(2)),
        ("x", |s| s.x.truncate(2)),
        ("y", |s| s.y.truncate(2)),
        ("gap", |s| s.gap.truncate(2)),
        ("w", |s| s.w.truncate(2)),
        ("point", |s| s.point.truncate(2)),
        ("order", |s| s.order.truncate(2)),
        ("order_tmp", |s| s.order_tmp.truncate(2)),
        ("outcome", |s| s.outcome.truncate(2)),
    ];
    for (name, cut) in cuts {
        let mut broken = good.clone();
        cut(&mut broken);
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        assert!(
            matches!(
                build_scene(&mut l, &m, &index, &view, &mut broken),
                Err(DisplayError::BadView(_))
            ),
            "{name}"
        );
    }
}

// REQ: OA-SEAL-006
#[test]
fn a_sealed_snapshot_path_is_refused_by_the_guard_before_its_size_is_read() {
    // The file does not exist: a size read first would say "No such file"; the guard says why.
    let a = args(&[
        "--snapshot",
        "/nonexistent/scds/stdds-20261119-holdout.bak",
        "--centre",
        "41.9,-87.9",
        "--range-nm",
        "50",
        "--size",
        "640x480",
        "--out",
        "o",
    ]);
    let e = cli::run_render(&a, &mut Vec::new())
        .unwrap_err()
        .to_string();
    assert!(e.contains("OA-SEAL-001"), "{e}");
}

// REQ: OA-DSP-007
#[test]
fn the_legend_names_source_cycles_only_when_the_model_has_one() {
    let title = |nasr: u32, cifp: u32| {
        let mut m = model(Tail::None);
        m.meta.nasr_effective = nasr;
        m.meta.cifp_cycle = cifp;
        let (l, _, _) = build(&m, 50.0, |_| {});
        texts(&l)
            .into_iter()
            .find(|t| t.starts_with("ZAU"))
            .unwrap()
            .to_string()
    };
    assert_eq!(title(0, 0), "ZAU  NORTH UP  RANGE 50 NM  RINGS 20 NM");
    assert_eq!(
        title(20_261_029, 2611),
        "ZAU NASR 20261029 CIFP 2611  NORTH UP  RANGE 50 NM  RINGS 20 NM"
    );
    // One cycle alone is still a source: it is named, with the other as 0.
    assert_eq!(
        title(20_261_029, 0),
        "ZAU NASR 20261029 CIFP 0  NORTH UP  RANGE 50 NM  RINGS 20 NM"
    );
    assert_eq!(
        title(0, 2611),
        "ZAU NASR 0 CIFP 2611  NORTH UP  RANGE 50 NM  RINGS 20 NM"
    );
}

// The colour key is on the legend in every frame, named in the colours it names, and never uses
// the alert colour (which is drawn only when something needs attention).
// REQ: OA-DSP-025, OA-DSP-110
#[test]
fn the_legend_has_a_colour_key_that_does_not_use_the_alert_colour() {
    let m = model(Tail::Border);
    for diagnostics in [false, true] {
        let (l, _, _) = build(&m, 30.0, |v| v.diagnostics = diagnostics);
        let key: Vec<(&str, u8)> = texts(&l)
            .into_iter()
            .zip(l.texts.colour.iter().copied())
            .filter(|(t, _)| {
                [
                    "KEY",
                    "WHITE OWNED TRACK",
                    "GREEN OTHER TRACK",
                    "RED ALERT ONLY",
                    "DASHED LOW BOUNDARY",
                ]
                .contains(t)
            })
            .collect();
        assert_eq!(
            key,
            [
                ("KEY", pal::DIM_TEXT),
                ("WHITE OWNED TRACK", pal::TEXT),
                ("GREEN OTHER TRACK", pal::TARGET),
                ("RED ALERT ONLY", pal::TEXT),
                ("DASHED LOW BOUNDARY", pal::DIM_TEXT),
            ],
            "diagnostics {diagnostics}"
        );
    }
}

// Derivation: with the key narrowed to what a frame shows, an entry the frame does not show is not
// listed and the others keep their order; with none shown the word KEY goes too; the default
// (None) lists all five, as the test above pins.
// REQ: OA-DSP-025
#[test]
fn a_key_narrowed_to_the_frame_lists_only_the_entries_it_shows() {
    use oa_display::scene::KeyEntries;
    let m = model(Tail::Border);
    let names = [
        "KEY",
        "WHITE OWNED TRACK",
        "GREEN OTHER TRACK",
        "RED ALERT ONLY",
        "DASHED LOW BOUNDARY",
    ];
    let listed = |entries: Option<KeyEntries>| {
        let (l, _, _) = build(&m, 30.0, |v| v.key_present = entries);
        texts(&l)
            .into_iter()
            .filter(|t| names.contains(t))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(listed(None), names);
    let shown = KeyEntries {
        owned_track: false,
        other_track: true,
        alert: false,
        dashed_low_boundary: true,
    };
    assert_eq!(
        listed(Some(shown)),
        ["KEY", "GREEN OTHER TRACK", "DASHED LOW BOUNDARY"]
    );
    let none = KeyEntries {
        other_track: false,
        dashed_low_boundary: false,
        ..shown
    };
    assert!(listed(Some(none)).is_empty());
}

// ---- The map labels, legend and hidden legend take their sizes from TextSizes ----------------------

mod text_sizes {
    use super::*;
    use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};

    const SEVENTEEN: TextSizes = TextSizes {
        map_label: 17,
        legend: 17,
        hidden_legend: 17,
        ..TEXT_SIZES_TODAY
    };

    fn built(sizes: Option<&TextSizes>, hidden: bool) -> DisplayList {
        let m = points_model(&[
            (
                point_kind::VOR,
                "DPA".into(),
                e7(41.9, -88.0).0,
                e7(41.9, -88.0).1,
            ),
            (
                point_kind::VOR,
                "JOT".into(),
                e7(41.7, -88.3).0,
                e7(41.7, -88.3).1,
            ),
        ]);
        let mut v = view_new(ORD.0, ORD.1, 30.0, 1200, 800).unwrap();
        all_open(&mut v);
        if hidden {
            v.layers.rings = false;
        }
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        let mut sc = scratch_for(&m, &v).unwrap();
        let idx = scene_index(&m);
        match sizes {
            Some(s) => build_scene_with(&mut l, &m, &idx, &v, &mut sc, s).unwrap(),
            None => build_scene(&mut l, &m, &idx, &v, &mut sc).unwrap(),
        };
        assert!(!l.faulted);
        l
    }

    // REQ: OA-DSP-122
    #[test]
    fn at_todays_sizes_the_scene_is_the_no_argument_scene_byte_for_byte() {
        for hidden in [false, true] {
            let (a, b) = (built(None, hidden), built(Some(&TEXT_SIZES_TODAY), hidden));
            assert_eq!(a, b);
            assert!(a.texts.size.contains(&12));
        }
    }

    // REQ: OA-DSP-122
    #[test]
    fn at_17_px_the_ring_labels_point_labels_and_legend_are_17() {
        let l = built(Some(&SEVENTEEN), false);
        let sizes_on = |layer: u8| -> Vec<u8> {
            (0..l.texts.size.len())
                .filter(|&i| l.texts.layer[i] == layer)
                .map(|i| l.texts.size[i])
                .collect()
        };
        let (map, legend) = (sizes_on(LAYER_TEXT), sizes_on(LAYER_LEGEND));
        assert!(map.len() >= 3 && map.iter().all(|&s| s == 17), "{map:?}");
        assert!(
            legend.len() >= 2 && legend.iter().all(|&s| s == 17),
            "{legend:?}"
        );
        // The two points are named, and both are drawn at 17.
        let t = texts(&l);
        assert!(t.contains(&"DPA") && t.contains(&"JOT"), "{t:?}");
    }

    // REQ: OA-DSP-122
    #[test]
    fn the_label_geometry_follows_the_size_by_number() {
        // Size 12 and 17, offset 0 (north east) and 3 (south west), gap 80, width 160, at (1000, 2000).
        let at = |size: u8, k: u8| label_geom_with(80, 160, 1000, 2000, k, size);
        assert_eq!(
            at(12, 0),
            (
                (1080, 2000 - 80 - 192),
                ALIGN_LEFT,
                [1080, 1728, 1240, 1920]
            )
        );
        assert_eq!(
            at(17, 0),
            (
                (1080, 2000 - 80 - 272),
                ALIGN_LEFT,
                [1080, 1648, 1240, 1920]
            )
        );
        assert_eq!(
            at(12, 3),
            ((920, 2080), ALIGN_RIGHT, [760, 2080, 920, 2272])
        );
        assert_eq!(
            at(17, 3),
            ((920, 2080), ALIGN_RIGHT, [760, 2080, 920, 2352])
        );
        assert_eq!(label_geom(80, 160, 1000, 2000, 0), at(12, 0));
    }

    // REQ: OA-DSP-122
    #[test]
    fn the_legend_strip_and_the_strip_anchor_below_it_follow_the_legend_size_by_number() {
        use oa_display::status_strip::{regional_status_plan_with, StatusStripRow};
        // 104 px at today's 12 px legend. A row is 17 px at 12 px text and 22 px at 17 px (size * 7 / 6
        // + 1, and 2 px of clearance each side), and the legend has 5 rows: 104 + 5 * 5 = 129.
        assert_eq!(legend_strip_px(&TEXT_SIZES_TODAY).unwrap(), 104);
        assert_eq!(legend_strip_px(&SEVENTEEN).unwrap(), 129);
        // The first strip row starts 2 px under the legend strip.
        let first = |sizes: &TextSizes| {
            let plan = regional_status_plan_with(sizes).unwrap();
            plan.row(StatusStripRow::Mode).unwrap().y_px()
        };
        assert_eq!(first(&TEXT_SIZES_TODAY), 106);
        assert_eq!(first(&SEVENTEEN), 131);
    }
}

// REQ: OA-DSP-054
#[test]
fn a_view_keeps_what_lies_within_64_pixels_of_the_screen() {
    let view = view_new(ORD.0, ORD.1, 20.0, 1920, 1080).unwrap();
    let box_at = |px: i32| oa_display::project::view_bbox(&view.proj, px);
    assert!(view.bbox.is_some());
    assert_eq!(view.bbox, box_at(64));
    assert_ne!(view.bbox, box_at(63));
}

fn refusal_fixture() -> (Model, SceneIndex, View) {
    let m = model(Tail::None);
    let index = scene_index(&m);
    let (_, _, view) = build(&m, 50.0, |_| {});
    (m, index, view)
}

fn refusal_bad(text: &'static str) -> Result<(), DisplayError> {
    Err(DisplayError::BadView(text))
}

/// Builds the scene of `m` with the index of the fixture model and returns what it answered; a
/// refused build has drawn nothing.
fn refusal_run(
    m: &Model,
    index: &SceneIndex,
    v: &View,
    sc: &mut Scratch,
) -> Result<(), DisplayError> {
    let mut l = list_new(scene_caps(&model(Tail::None)).unwrap()).unwrap();
    let empty = l.clone();
    let r = build_scene(&mut l, m, index, v, sc).map(|_| ());
    if r.is_err() {
        assert_eq!(l, empty);
    }
    r
}

// Derivation: each constant of a view the scene needs (a range in bounds, a finite and positive
// projection, a screen with a map area), each part of a scratch (its grid and every buffer of the
// model's point count) and each count of rows (points, boundaries, text bytes) is refused with its
// own text and nothing is drawn.
// REQ: OA-DSP-017
#[test]
fn a_view_the_scene_cannot_serve_is_refused_by_its_own_text() {
    let (m, index, view) = refusal_fixture();
    type ViewEdit = fn(&mut View);
    let views: [(ViewEdit, &str); 12] = [
        (
            |v| v.proj.range_nm = f64::NAN,
            "range is outside 0.05 to 20000 NM",
        ),
        (
            |v| v.proj.range_nm = 1e9,
            "range is outside 0.05 to 20000 NM",
        ),
        (
            |v| v.proj.scale = f64::NAN,
            "the projection has a non-finite or non-positive constant",
        ),
        (
            |v| v.proj.scale = 0.0,
            "the projection has a non-finite or non-positive constant",
        ),
        (
            |v| v.proj.radius_m = 0.0,
            "the projection has a non-finite or non-positive constant",
        ),
        (
            |v| v.proj.radius_m = f64::INFINITY,
            "the projection has a non-finite or non-positive constant",
        ),
        (
            |v| v.proj.ecc = f64::NAN,
            "the projection has a non-finite or non-positive constant",
        ),
        (|v| v.proj.width = 0, "the screen or its map area is empty"),
        (|v| v.proj.height = 0, "the screen or its map area is empty"),
        (
            |v| v.proj.top_inset = v.proj.height,
            "the screen or its map area is empty",
        ),
        (
            |v| v.proj.top_inset = v.proj.height + 1,
            "the screen or its map area is empty",
        ),
        (
            |v| v.proj.c = f64::NEG_INFINITY,
            "the projection has a non-finite or non-positive constant",
        ),
    ];
    for (n, (edit, text)) in views.iter().enumerate() {
        let mut v = view;
        edit(&mut v);
        let mut sc = scratch_for(&m, &view).unwrap();
        assert_eq!(
            refusal_run(&m, &index, &v, &mut sc),
            refusal_bad(text),
            "view case {n}"
        );
    }
}

// Derivation: each part of a scratch (its grid and every buffer of the model's point count) is
// refused with its own text.
// REQ: OA-DSP-017
#[test]
fn a_scratch_the_scene_cannot_use_is_refused_by_its_own_text() {
    let (m, index, view) = refusal_fixture();

    let grid = "label scratch does not match the view";
    type ScratchEdit = fn(&mut Scratch);
    let scratches: [(ScratchEdit, &str); 13] = [
        (|s| s.cols += 1, grid),
        (|s| s.rows += 1, grid),
        (
            |s| {
                let _ = s.cell_n.pop();
            },
            grid,
        ),
        (
            |s| {
                let _ = s.cell_box.pop();
            },
            grid,
        ),
        (
            |s| s.cap = 0,
            "label scratch capacity is below the model point count",
        ),
        (
            |s| s.prio.clear(),
            "label scratch capacity is below the model point count",
        ),
        (
            |s| s.x.clear(),
            "label scratch capacity is below the model point count",
        ),
        (
            |s| s.y.clear(),
            "label scratch capacity is below the model point count",
        ),
        (
            |s| s.gap.clear(),
            "label scratch capacity is below the model point count",
        ),
        (
            |s| s.w.clear(),
            "label scratch capacity is below the model point count",
        ),
        (
            |s| s.point.clear(),
            "label scratch capacity is below the model point count",
        ),
        (
            |s| s.order.clear(),
            "label scratch capacity is below the model point count",
        ),
        (
            |s| {
                s.order_tmp.clear();
                s.outcome.clear()
            },
            "label scratch capacity is below the model point count",
        ),
    ];
    for (n, (edit, text)) in scratches.iter().enumerate() {
        let mut sc = scratch_for(&m, &view).unwrap();
        edit(&mut sc);
        assert_eq!(
            refusal_run(&m, &index, &view, &mut sc),
            refusal_bad(text),
            "scratch case {n}"
        );
    }
    // The outcome column alone is also checked.
    let mut sc = scratch_for(&m, &view).unwrap();
    sc.outcome.clear();
    assert_eq!(
        refusal_run(&m, &index, &view, &mut sc),
        refusal_bad("label scratch capacity is below the model point count")
    );
}

// Derivation: more point rows or boundary rows than the display holds, or more identifier text
// than a list holds, are refused before anything is drawn.
// REQ: OA-DSP-017
#[test]
fn a_model_with_more_rows_or_text_than_a_list_holds_is_refused() {
    let (m, index, view) = refusal_fixture();

    // More point rows or boundary rows than the display holds, or more identifier text than a list
    // holds, are refused before anything is drawn.
    let mut many_points = model(Tail::None);
    many_points.points.kind.resize(MAX_LIST_ROWS + 1, 0);
    let mut sc = scratch_for(&m, &view).unwrap();
    assert_eq!(
        refusal_run(&many_points, &index, &view, &mut sc),
        Err(DisplayError::TooLarge {
            what: "scene point rows",
            requested: MAX_LIST_ROWS as u128 + 1,
            limit: MAX_LIST_ROWS as u128
        })
    );
    assert!(matches!(
        scratch_for(&many_points, &view),
        Err(DisplayError::TooLarge {
            what: "label candidates",
            ..
        })
    ));
    let mut many_boundaries = model(Tail::None);
    many_boundaries
        .boundaries
        .stratum
        .resize(MAX_LIST_ROWS + 1, 0);
    let mut sc = scratch_for(&m, &view).unwrap();
    assert_eq!(
        refusal_run(&many_boundaries, &index, &view, &mut sc),
        Err(DisplayError::TooLarge {
            what: "scene boundary rows",
            requested: MAX_LIST_ROWS as u128 + 1,
            limit: MAX_LIST_ROWS as u128
        })
    );
    let mut long_idents = model(Tail::None);
    let long = long_idents.strings.text.len();
    long_idents.strings.text.push_str(&"A".repeat(70_000));
    long_idents
        .strings
        .offsets
        .push(long_idents.strings.text.len() as u32);
    let ix = StrIx::new((long_idents.strings.offsets.len() - 2) as u32);
    assert_eq!(long, long_idents.strings.text.len() - 70_000);
    long_idents.points.ident = vec![ix; 1000];
    long_idents.points.kind = vec![point_kind::FIX; 1000];
    assert!(matches!(
        scene_caps(&long_idents),
        Err(DisplayError::TooLarge {
            what: "text bytes",
            ..
        })
    ));
}

// Derivation: an airway leg end is a border only where the unresolved row names that airway, by
// its designator and its location letter, at that leg's ordinal or the next; an ordinal of zero has
// no leg before it; a border at a leg's start stands only where the leg has no start; and an
// airport is marked instrument only where its procedure has coded legs.
// REQ: OA-DSP-017
#[test]
fn the_scene_index_marks_borders_by_location_and_ordinal_and_only_coded_airports() {
    // The unresolved row names V9 but under another scope: no leg is marked.
    let mut m = model(Tail::Border);
    m.unresolved.scope[0] = m.unresolved.owner[0];
    assert_eq!(scene_index(&m).leg_border, [0, 0, 0]);
    // Ordinal zero: the first leg of V9, with nothing before it; its start is present, so no bit stays.
    let mut m = model(Tail::Border);
    m.unresolved.ordinal[0] = 0;
    assert_eq!(scene_index(&m).leg_border, [0, 0, 0]);
    // Ordinal 1 marks the start of V9's second leg and the end of its first; the second leg has no
    // start here, so that bit stays, and the first leg's end is present, so its bit does not.
    let mut m = model(Tail::Border);
    m.unresolved.ordinal[0] = 1;
    m.airway_legs.from[2] = PointIx::NONE;
    assert_eq!(scene_index(&m).leg_border, [0, 0, 1]);
    // A procedure without coded legs does not make its airport an instrument airport.
    let mut m = model(Tail::None);
    assert_eq!(scene_index(&m).point_ifr, [0, 0, 0, 0, 1, 0]);
    bit_set(&mut m.procs.coded, 0, false);
    assert_eq!(scene_index(&m).point_ifr, [0; 6]);
}

// Derivation: a list that holds one row fewer than the scene needs, at every row of every table,
// is refused by the push that needs the row, for the hand-built model and for one with runway,
// localizer, navaid and fix symbols and their labels.
// REQ: OA-DSP-017
#[test]
fn a_list_short_by_any_row_is_refused_at_the_row_that_needs_it() {
    let at = |d: f64| e7(41.9786 + d, -87.9048);
    let mut pts = vec![
        (
            point_kind::THRESHOLD,
            "RW".to_string(),
            at(0.001).0,
            at(0.001).1,
        ),
        (
            point_kind::LOCALIZER,
            "IL".to_string(),
            at(0.002).0,
            at(0.002).1,
        ),
        (
            point_kind::TERMINAL_WAYPOINT,
            "TW".to_string(),
            at(0.0).0,
            at(0.0).1,
        ),
        (point_kind::FIX, "FX".to_string(), at(0.003).0, at(0.003).1),
        (point_kind::VOR, "VR".to_string(), at(0.004).0, at(0.004).1),
        (point_kind::NDB, "NB".to_string(), at(0.005).0, at(0.005).1),
        (
            point_kind::AIRPORT,
            "KX".to_string(),
            at(0.006).0,
            at(0.006).1,
        ),
    ];
    pts.sort_by(|a, b| a.1.cmp(&b.1));
    let models = [model(Tail::None), points_model(&pts)];
    for (n, m) in models.iter().enumerate() {
        let index = scene_index(m);
        let mut view = view_new(ORD.0, ORD.1, 10.0, 800, 600).unwrap();
        all_open(&mut view);
        let full = scene_caps(m).unwrap();
        let mut l = list_new(full).unwrap();
        build_scene(
            &mut l,
            m,
            &index,
            &view,
            &mut scratch_for(m, &view).unwrap(),
        )
        .unwrap();
        let used = [
            l.lines.x0.len(),
            l.circles.x.len(),
            l.polylines.start.len(),
            l.poly_x.len(),
            l.texts.x.len(),
        ];
        for (table, rows) in used.iter().enumerate() {
            for k in 0..*rows {
                let caps = match table {
                    0 => ListCaps { lines: k, ..full },
                    1 => ListCaps { circles: k, ..full },
                    2 => ListCaps {
                        polylines: k,
                        ..full
                    },
                    3 => ListCaps {
                        poly_vertices: k,
                        ..full
                    },
                    _ => ListCaps { texts: k, ..full },
                };
                let mut l = list_new(caps).unwrap();
                let r = build_scene(
                    &mut l,
                    m,
                    &index,
                    &view,
                    &mut scratch_for(m, &view).unwrap(),
                );
                assert!(
                    matches!(r, Err(DisplayError::Full { .. })),
                    "model {n} table {table} rows {k}: {r:?}"
                );
            }
        }
    }
}

// Derivation: a point with no position, a point or leg end the chart cannot place (latitude past
// 90 degrees), and a point with no identifier are each counted or skipped, never drawn; a boundary ring with no vertices draws nothing, and one whose
// vertices cannot be placed counts each edge it lost; a leg between points opposite one another
// is drawn straight; and at the widest range the rings stop at the globe.
// REQ: OA-DSP-017
#[test]
fn points_legs_and_rings_the_chart_cannot_place_are_counted_and_the_widest_range_is_served() {
    // The bounding box rejects such a position quietly, before it is placed; it is left off here.
    let open_no_box = |v: &mut View| {
        all_open(v);
        v.bbox = None;
    };
    let at = |d: f64| e7(41.9786 + d, -87.9048);
    let pts = vec![
        (point_kind::FIX, "AA".to_string(), POS_NONE, 0),
        (point_kind::FIX, "BB".to_string(), 900_000_001, 0),
        (point_kind::FIX, String::new(), at(0.001).0, at(0.001).1),
        (point_kind::FIX, "DD".to_string(), at(0.002).0, at(0.002).1),
    ];
    let m = points_model(&pts);
    let (_, st, _) = build(&m, 10.0, open_no_box);
    assert_eq!(st.points_unplaced, 2);

    let mut m = model(Tail::None);
    // The leg of J80 is between points 1 and 3 and the leg of V9 between 3 and 2.
    m.points.lat[1] = 900_000_001;
    m.points.lat[2] = POS_NONE;
    let (_, st, _) = build(&m, 50.0, open_no_box);
    assert_eq!(st.legs_unplaced, 2);

    // A boundary ring with no vertices, and one whose first vertex is off the globe.
    let mut m = model(Tail::None);
    m.boundaries.vertices[0].len = 0;
    let (_, base, _) = build(&model(Tail::None), 50.0, open_no_box);
    let (_, st, _) = build(&m, 50.0, open_no_box);
    assert_eq!(
        st.own_boundaries + st.neighbour_boundaries + 1,
        base.own_boundaries + base.neighbour_boundaries
    );
    let mut m = model(Tail::None);
    m.vertices[0].lat = 900_000_001;
    let (_, st, _) = build(&m, 50.0, open_no_box);
    assert!(st.edges_unplaced >= 2, "{}", st.edges_unplaced);

    // Points half the globe apart, at a range that holds both.
    let mut m = model(Tail::None);
    m.points.lat[1] = 0;
    m.points.lon[1] = -900_000_000;
    m.points.lat[3] = 0;
    m.points.lon[3] = 900_000_000;
    let mut view = view_new(0, 0, 9_000.0, 800, 600).unwrap();
    view.diagnostics = true;
    all_open(&mut view);
    let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
    let st = build_scene(
        &mut l,
        &m,
        &scene_index(&m),
        &view,
        &mut scratch_for(&m, &view).unwrap(),
    )
    .unwrap();
    assert!(st.airway_legs >= 1);

    // The widest range: the rings are those that fit on the globe.
    for range in [5_000.0, 10_000.0, 20_000.0] {
        let m = model(Tail::None);
        let (_, st, _) = build(&m, range, open_no_box);
        assert!(st.rings >= 1, "{range}");
    }
}

// Derivation: rings stop at the first one whose radius the projection cannot give (past 1.5 radians
// of arc, about 10 320 NM), and a ring whose label would fall past the right edge of a narrow frame
// is drawn without its label. In a 60 000 x 100 frame at 20 000 NM the rings are 5 000 and
// 10 000 NM and the third has no radius, so there are two; in a 64 x 600 frame at 1 NM the label
// of a ring wider than the frame is left out.
// REQ: OA-DSP-025
#[test]
fn rings_stop_where_the_projection_has_no_radius_and_a_label_past_the_edge_is_left_out() {
    let m = model(Tail::None);
    let draw = |range: f64, w: u32, h: u32| {
        let mut view = view_new(ORD.0, ORD.1, range, w, h).unwrap();
        view.diagnostics = true;
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        let st = build_scene(
            &mut l,
            &m,
            &scene_index(&m),
            &view,
            &mut scratch_for(&m, &view).unwrap(),
        )
        .unwrap();
        (l.circles.x.len(), st.rings)
    };
    assert_eq!(draw(20_000.0, 60_000, 200).1, 2);
    let narrow: Vec<_> = [0.5, 1.0, 2.0, 5.0]
        .iter()
        .map(|r| draw(*r, 64, 600))
        .collect();
    assert!(narrow.iter().all(|(_, r)| *r >= 1), "{narrow:?}");
}

// Derivation: the legend line that counts what the map could not place is the last text a view
// with unplaced points draws, so a list one text short of what that view needs is refused by that
// line; every shorter list is refused earlier.
// REQ: OA-DSP-025
#[test]
fn a_list_short_of_the_not_placed_legend_line_is_refused() {
    let pts = vec![(point_kind::FIX, "AA".to_string(), POS_NONE, 0)];
    let m = points_model(&pts);
    let mut view = view_new(ORD.0, ORD.1, 10.0, 800, 600).unwrap();
    view.diagnostics = true;
    all_open(&mut view);
    view.bbox = None;
    let full = scene_caps(&m).unwrap();
    let mut l = list_new(full).unwrap();
    let ix = scene_index(&m);
    let st = build_scene(&mut l, &m, &ix, &view, &mut scratch_for(&m, &view).unwrap()).unwrap();
    assert_eq!(st.points_unplaced, 1);
    let used = l.texts.x.len();
    for k in (0..used).rev().take(3) {
        let mut l = list_new(ListCaps { texts: k, ..full }).unwrap();
        let r = build_scene(&mut l, &m, &ix, &view, &mut scratch_for(&m, &view).unwrap());
        assert!(matches!(r, Err(DisplayError::Full { .. })), "{k}: {r:?}");
    }
}

// Derivation: a terminal waypoint and a runway threshold are drawn only inside their own range
// limits, and a point with a latitude and no longitude is counted as not placed, as one with no
// latitude is.
// REQ: OA-DSP-025
#[test]
fn a_terminal_waypoint_and_a_threshold_past_their_range_limits_are_not_drawn() {
    let at = |d: f64| e7(41.9786 + d, -87.9048);
    let pts = vec![
        (
            point_kind::TERMINAL_WAYPOINT,
            "TW".to_string(),
            at(0.001).0,
            at(0.001).1,
        ),
        (
            point_kind::THRESHOLD,
            "RW".to_string(),
            at(0.002).0,
            at(0.002).1,
        ),
        (point_kind::FIX, "NL".to_string(), at(0.003).0, POS_NONE),
    ];
    let m = points_model(&pts);
    let (l_open, st_open, _) = build(&m, 10.0, all_open);
    let (l_shut, st_shut, _) = build(&m, 10.0, |v: &mut View| {
        all_open(v);
        v.terminal_wpt_max_nm = 0.01;
        v.runway_max_nm = 0.01;
    });
    assert_eq!((st_open.points_unplaced, st_shut.points_unplaced), (1, 1));
    assert!(l_shut.texts.x.len() < l_open.texts.x.len());
    // With the layers off, the same two are not drawn, whatever the range.
    let (l_off, _, _) = build(&m, 10.0, |v: &mut View| {
        all_open(v);
        v.layers.fixes = false;
        v.layers.airports = false;
    });
    assert!(l_off.texts.x.len() < l_open.texts.x.len());
}

// Derivation: seen from (0, 0) the projection has no place for the point opposite the centre, which its
// longitude factor puts at 179.3965 west (the figure `tests/safety.rs` uses). A leg and a boundary edge
// from 10 degrees one side of it to 10 degrees the other are cut in 16 and in 64 pieces. In both the
// middle cut is that point, and one more (cut 9 of 16 and 36 of 64) lies within 0.06 degree of 179.3965
// east, where the same factor brings the far meridian round again. Those two cuts are left out and the
// pieces on each side of them are joined, so there are two pieces fewer than cuts.
// REQ: OA-DSP-017
#[test]
fn a_leg_and_an_edge_through_the_point_opposite_the_centre_leave_its_cuts_out() {
    let opposite = -1_793_964_941;
    let (west, east) = (
        (0, opposite + 100_000_000),
        (0, opposite - 100_000_000 + 1_800_000_000 + 1_800_000_000),
    );
    let mut m = model(Tail::None);
    (m.points.lat[1], m.points.lon[1]) = west;
    (m.points.lat[3], m.points.lon[3]) = east;
    // The second leg has no length, and is off the screen.
    (m.points.lat[2], m.points.lon[2]) = east;
    // The own HIGH ring: over and back along the same edge.
    m.boundaries.vertices[0].len = 2;
    for (vertex, (lat, lon)) in m.vertices.iter_mut().zip([west, east]) {
        *vertex = PosE7 { lat, lon };
    }
    let (l, st, view) = build(&m, 9_000.0, |v: &mut View| {
        *v = view_new(0, 0, 9_000.0, 800, 600).unwrap();
        v.bbox = None;
    });
    assert_eq!(project(&view.proj, 0, opposite), None);
    assert!(project(&view.proj, west.0, west.1).is_some());
    assert!(project(&view.proj, east.0, east.1).is_some());
    assert_eq!((st.airway_legs, st.airway_legs_off_screen), (1, 1));
    assert_eq!(
        l.lines.layer.iter().filter(|y| **y == LAYER_AIRWAY).count(),
        14
    );
    // The first vertex, then 62 of the 64 cuts each way.
    assert_eq!(st.edges_unplaced, 0);
    assert_eq!(l.polylines.len[0], 1 + 62 + 62);
}

// Derivation: `build_scene` takes any `Model` value, and one that was not read from a checked snapshot may
// name rows its tables do not have. A ring past the vertex table is counted in `edges_unplaced` and not
// drawn; an airway span or a border row past its table marks nothing; nothing panics.
// REQ: OA-DSP-017
#[test]
fn a_model_whose_spans_pass_their_tables_is_drawn_without_those_rows() {
    let (_, base, _) = build(&model(Tail::None), 50.0, all_open);
    let mut m = model(Tail::None);
    m.boundaries.vertices[0].len = 1_000;
    m.boundaries.vertices[1].start = VertexIx::new(u32::MAX - 1);
    let (_, st, _) = build(&m, 50.0, all_open);
    assert_eq!(st.edges_unplaced, base.edges_unplaced + 2);
    assert_eq!(st.own_boundaries + 1, base.own_boundaries);
    assert_eq!(st.neighbour_boundaries + 1, base.neighbour_boundaries);

    // An airway whose span runs past the legs, and an unresolved row short of its columns.
    let mut m = model(Tail::Border);
    m.airways.legs[0].len = 1_000;
    let whole = scene_index(&m);
    assert_eq!(whole.leg_high.len(), m.airway_legs.from.len());
    m.unresolved.ordinal.clear();
    let index = scene_index(&m);
    assert!(index.leg_border.iter().all(|b| *b == 0));
}

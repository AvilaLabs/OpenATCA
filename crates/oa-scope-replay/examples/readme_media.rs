//! Writes the two inputs of the README pictures: a fully synthetic airspace snapshot and a fully
//! synthetic ADS-B clip. Every name, position, address and callsign is invented; no FAA data is
//! read or copied. Both files are seeded and repeat byte for byte.
//!
//! `cargo run --release -p oa-scope-replay --example readme_media -- <out.snap> <out.oaf>`
//!
//! `docs/media/make-readme-media.sh` runs this, then `oa-scope-replay`, then ImageMagick.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use oa_adsb::{encode_payload, reports_push, Reports, Row, ROW_EMPTY};
use oa_airspace::model::{
    bit_zeros, boundary_source, empty_model, point_kind, stratum, AirwayIx, AirwayLegIx, Meta,
    Model, PointIx, PosE7, SegIx, Span, StrIx, VertexIx, ALT_NONE,
};
use std::collections::BTreeMap;

/// Where the picture is centred. The numbers are arbitrary; nothing real is drawn there.
pub const CENTRE_LAT: f64 = 40.0;
pub const CENTRE_LON: f64 = -100.0;

const S: i64 = 1_000_000_000;
/// Clip time zero, Unix seconds. The README run starts 300 s in.
const T0: i64 = 1_794_772_800 * S;
const CLIP_S: i64 = 600;
/// Fake ICAO addresses: the block F00000 to F0FFFF is not assigned to any state or operator.
const ICAO_BASE: u32 = 0xF0_0100;
const AIRCRAFT: usize = 20;

/// An east/north offset in nautical miles from the centre.
type Nm = (f64, f64);

fn e7(deg: f64) -> i32 {
    (deg * 1e7).round() as i32
}

/// Latitude and longitude (1e-7 degree) of an offset from the centre, on a flat patch.
fn latlon(p: Nm) -> (i32, i32) {
    let lat = CENTRE_LAT + p.1 / 60.0;
    let lon = CENTRE_LON + p.0 / (60.0 * CENTRE_LAT.to_radians().cos());
    (e7(lat), e7(lon))
}

/// xorshift64*, seeded: the whole clip follows from the seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in `[lo, hi)`.
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * ((self.next() >> 11) as f64 / (1u64 << 53) as f64)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

// ---------------------------------------------------------------------------------------------
// The airspace
// ---------------------------------------------------------------------------------------------

/// Fixes: invented names at invented places, nm from the centre.
const FIXES: [(&str, Nm); 10] = [
    ("ALPHA", (-56.0, -12.0)),
    ("BRAVO", (-24.0, -4.0)),
    ("CHRLY", (6.0, 2.0)),
    ("DELTA", (36.0, 10.0)),
    ("ECHOX", (56.0, 16.0)),
    ("FOXTR", (-40.0, 26.0)),
    ("GOLFX", (30.0, -20.0)),
    ("HOTLX", (52.0, -29.0)),
    ("INDIX", (-30.0, -26.0)),
    ("JULTT", (-10.0, 24.0)),
];
/// The one airport.
const AIRPORT: (&str, Nm) = ("XAMP", (14.0, -14.0));

/// Airways, as fix names in order. J is high, V is low.
const AIRWAYS: [(&str, &[&str]); 4] = [
    ("J100", &["ALPHA", "BRAVO", "CHRLY", "DELTA", "ECHOX"]),
    ("J200", &["FOXTR", "CHRLY", "GOLFX", "HOTLX"]),
    ("V10", &["INDIX", "BRAVO", "JULTT"]),
    ("V20", &["DELTA", "GOLFX"]),
];

fn fix_pos(name: &str) -> Nm {
    FIXES.iter().find(|f| f.0 == name).unwrap().1
}

/// Sector rings, nm from the centre. High sectors are drawn solid, low sectors dashed.
fn sectors() -> Vec<(u8, &'static str, Vec<Nm>)> {
    let high = |name, ring: &[Nm]| (stratum::ARTCC_HIGH, name, ring.to_vec());
    let low = |name, ring: &[Nm]| (stratum::ARTCC_LOW, name, ring.to_vec());
    vec![
        high(
            "SYN HIGH 1",
            &[
                (-54.0, -30.0),
                (-14.0, -30.0),
                (-8.0, -6.0),
                (-18.0, 14.0),
                (-10.0, 30.0),
                (-54.0, 30.0),
            ],
        ),
        high(
            "SYN HIGH 2",
            &[
                (-14.0, -30.0),
                (26.0, -30.0),
                (20.0, -2.0),
                (30.0, 30.0),
                (-10.0, 30.0),
                (-18.0, 14.0),
                (-8.0, -6.0),
            ],
        ),
        high(
            "SYN HIGH 3",
            &[
                (26.0, -30.0),
                (54.0, -30.0),
                (54.0, 30.0),
                (30.0, 30.0),
                (20.0, -2.0),
            ],
        ),
        low(
            "SYN LOW 1",
            &[
                (-50.0, 12.0),
                (-20.0, 8.0),
                (18.0, 14.0),
                (50.0, 8.0),
                (50.0, 26.0),
                (-50.0, 26.0),
            ],
        ),
        low(
            "SYN LOW 2",
            &[
                (-50.0, -14.0),
                (-30.0, -18.0),
                (30.0, -14.0),
                (50.0, -20.0),
                (50.0, 8.0),
                (18.0, 14.0),
                (-20.0, 8.0),
                (-50.0, 12.0),
            ],
        ),
        low(
            "SYN LOW 3",
            &[
                (-50.0, -26.0),
                (50.0, -26.0),
                (50.0, -20.0),
                (30.0, -14.0),
                (-30.0, -18.0),
                (-50.0, -14.0),
            ],
        ),
    ]
}

struct Strings {
    text: String,
    offsets: Vec<u32>,
    seen: BTreeMap<String, u32>,
}

impl Strings {
    fn new() -> Strings {
        Strings {
            text: String::new(),
            offsets: vec![0],
            seen: BTreeMap::new(),
        }
    }
    fn intern(&mut self, s: &str) -> StrIx {
        if let Some(&i) = self.seen.get(s) {
            return StrIx::new(i);
        }
        let i = (self.offsets.len() - 1) as u32;
        self.text.push_str(s);
        self.offsets.push(self.text.len() as u32);
        self.seen.insert(s.to_string(), i);
        StrIx::new(i)
    }
}

fn model() -> Model {
    let mut m = empty_model(Meta {
        // No source cycles: the legend then names none (it would otherwise claim FAA cycles).
        nasr_effective: 0,
        cifp_cycle: 0,
        artcc: "SYNTHETIC".into(),
        buffer_m: 0,
        nasr_sha256: [0; 32],
        cifp_sha256: [0; 32],
    });
    let mut st = Strings::new();

    // Points, in identity order: the table is sorted by ident.
    let mut pts: Vec<(&str, u8, Nm)> = FIXES.iter().map(|f| (f.0, point_kind::FIX, f.1)).collect();
    pts.push((AIRPORT.0, point_kind::AIRPORT, AIRPORT.1));
    pts.sort_by_key(|p| p.0);
    let mut ix_of = BTreeMap::new();
    for (i, (name, kind, pos)) in pts.iter().enumerate() {
        let (lat, lon) = latlon(*pos);
        m.points.kind.push(*kind);
        m.points.lat.push(lat);
        m.points.lon.push(lon);
        m.points.elev_ft.push(if *kind == point_kind::AIRPORT {
            1_200
        } else {
            ALT_NONE
        });
        m.points.ident.push(st.intern(name));
        m.points.alt_ident.push(StrIx::NONE);
        m.points.region.push(StrIx::NONE);
        m.points.scope.push(StrIx::NONE);
        m.points.name.push(StrIx::NONE);
        ix_of.insert(*name, PointIx::new(i as u32));
    }
    let n = pts.len();
    m.points.src_nasr = bit_zeros(n);
    m.points.src_cifp = bit_zeros(n);
    m.points.in_area = bit_zeros(n);
    m.points.cls_b = bit_zeros(n);
    m.points.cls_c = bit_zeros(n);
    m.points.cls_d = bit_zeros(n);
    m.points.cls_e = bit_zeros(n);

    // Sectors: sorted by stratum then name; every one belongs to this facility.
    let mut secs = sectors();
    secs.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    let facility = st.intern("SYNTHETIC");
    for (kind, name, ring) in &secs {
        let start = m.vertices.len() as u32;
        for p in ring {
            // Drawn a little inside the picture so the whole outline shows.
            let (lat, lon) = latlon((p.0 * 0.96, p.1 * 0.86));
            m.vertices.push(PosE7 { lat, lon });
        }
        m.boundaries.source.push(boundary_source::NASR_ARB);
        m.boundaries.stratum.push(*kind);
        m.boundaries.edge_interp.push(0);
        m.boundaries.multiple.push(0);
        m.boundaries.facility.push(facility);
        m.boundaries.name.push(st.intern(name));
        let high = *kind == stratum::ARTCC_HIGH;
        m.boundaries.floor_ft.push(if high { 24_000 } else { 0 });
        m.boundaries
            .ceiling_ft
            .push(if high { 60_000 } else { 24_000 });
        m.boundaries.vertices.push(Span {
            start: VertexIx::new(start),
            len: ring.len() as u32,
        });
        m.boundaries.segs.push(Span {
            start: SegIx::new(0),
            len: 0,
        });
        m.boundaries.time_code.push(0);
        m.boundaries.level.push(0);
    }
    let nb = secs.len();
    m.boundaries.floor_agl = bit_zeros(nb);
    m.boundaries.ceiling_agl = bit_zeros(nb);
    m.boundaries.incomplete = bit_zeros(nb);

    // Airways, sorted by designator; each leg joins two consecutive fixes.
    let mut airways = AIRWAYS.to_vec();
    airways.sort_by_key(|a| a.0);
    for (desig, route) in &airways {
        let start = m.airway_legs.from.len() as u32;
        for pair in route.windows(2) {
            m.airway_legs.from.push(ix_of[pair[0]]);
            m.airway_legs.to.push(ix_of[pair[1]]);
            m.airway_legs.mea_ft.push(ALT_NONE);
            m.airway_legs.mea_opp_ft.push(ALT_NONE);
            m.airway_legs.gps_mea_ft.push(ALT_NONE);
            m.airway_legs.mea_dir.push(0);
            m.airway_legs.gps_mea_dir.push(0);
        }
        m.airways.designator.push(st.intern(desig));
        m.airways.location.push(b'S');
        m.airways.legs.push(Span {
            start: AirwayLegIx::new(start),
            len: (route.len() - 1) as u32,
        });
    }
    let nl = m.airway_legs.from.len();
    m.airway_legs.gap = bit_zeros(nl);
    m.airway_legs.signal_gap = bit_zeros(nl);
    m.airway_legs.dogleg = bit_zeros(nl);
    let _ = AirwayIx::NONE;

    m.strings.text = st.text;
    m.strings.offsets = st.offsets;
    m
}

// ---------------------------------------------------------------------------------------------
// The traffic
// ---------------------------------------------------------------------------------------------

/// One aircraft's flight: the position at its anchor time, then a path of constant speed with
/// gentle turns, and an altitude that is level or a steady climb or descent.
struct Flight {
    callsign: String,
    icao: u32,
    speed_kt: f64,
    heading0: f64,
    /// Turn rate, degrees a second, by 60 s leg.
    turns: [f64; 10],
    anchor_t: f64,
    anchor: Nm,
    alt_ft: f64,
    vrate_fpm: f64,
}

/// Position, heading and altitude at second `t`: integrated from zero, then shifted so the
/// flight is at its anchor at the anchor time.
fn state_at(f: &Flight, t: i64) -> (Nm, f64, f64) {
    let path = |upto: i64| {
        let (mut x, mut y, mut h) = (0.0f64, 0.0f64, f.heading0);
        for s in 0..upto {
            let v = f.speed_kt / 3600.0;
            x += v * h.to_radians().sin();
            y += v * h.to_radians().cos();
            h += f.turns[(s / 60) as usize % f.turns.len()];
        }
        (x, y, h)
    };
    let (ax, ay, _) = path(f.anchor_t as i64);
    let (x, y, h) = path(t);
    let alt = f.alt_ft + f.vrate_fpm * (t as f64 - f.anchor_t) / 60.0;
    (
        (x - ax + f.anchor.0, y - ay + f.anchor.1),
        h.rem_euclid(360.0),
        alt,
    )
}

fn flights() -> Vec<Flight> {
    let mut rng = Rng(0x5EED_0A7C_A001);
    let mut out: Vec<Flight> = Vec::new();
    // The converging pair, level at 35,000 ft, closest at 400 s about 1.7 nm apart. That is after
    // the pictured minute, so the alert opens partway through it and both blocks stay readable.
    let m = (-8.0, 4.0);
    for (n, speed, heading, anchor) in [
        (201, 420.0, 90.0, (m.0, m.1 + 1.2)),
        (202, 380.0, 0.0, (m.0 - 1.2, m.1)),
    ] {
        out.push(Flight {
            callsign: format!("SYN{n}"),
            icao: ICAO_BASE + out.len() as u32,
            speed_kt: speed,
            heading0: heading,
            turns: [0.0; 10],
            anchor_t: 400.0,
            anchor,
            alt_ft: 35_000.0,
            vrate_fpm: 0.0,
        });
    }
    // The rest: most follow an airway leg, the others wander. Placed at 330 s in the view with
    // room around each one.
    let legs: Vec<(Nm, Nm)> = AIRWAYS
        .iter()
        .flat_map(|(_, r)| r.windows(2).map(|w| (fix_pos(w[0]), fix_pos(w[1]))))
        .collect();
    let mut n = 101;
    let mut tries = 0u32;
    while out.len() < AIRCRAFT {
        tries += 1;
        assert!(tries < 200_000, "no room for {AIRCRAFT} aircraft");
        let on_airway = rng.below(10) < 6;
        let (pos, heading) = if on_airway {
            let (a, b) = legs[rng.below(legs.len())];
            let f = rng.range(0.0, 1.0);
            let mut hd = (b.0 - a.0).atan2(b.1 - a.1).to_degrees();
            if rng.below(2) == 0 {
                hd += 180.0;
            }
            let side = rng.range(-1.2, 1.2);
            (
                (
                    a.0 + (b.0 - a.0) * f + side * 0.7,
                    a.1 + (b.1 - a.1) * f + side * 0.7,
                ),
                hd.rem_euclid(360.0) + rng.range(-2.0, 2.0),
            )
        } else {
            (
                (rng.range(-54.0, 54.0), rng.range(-28.0, 28.0)),
                rng.range(0.0, 360.0),
            )
        };
        if pos.0.abs() > 54.0 || pos.1.abs() > 28.0 {
            continue;
        }
        let mut turns = [0.0; 10];
        if !on_airway {
            for t in &mut turns {
                *t = if rng.below(3) == 0 {
                    rng.range(-0.3, 0.3)
                } else {
                    0.0
                };
            }
        }
        let speed = if on_airway {
            rng.range(380.0, 480.0)
        } else {
            rng.range(250.0, 440.0)
        };
        // Keep the picture legible: no two data blocks touching and none over a fix label, at
        // the start, middle and end of the pictured minute. A candidate is moved to each of
        // those times by the same flight rule it will fly.
        let cand = Flight {
            callsign: String::new(),
            icao: 0,
            speed_kt: speed,
            heading0: heading,
            turns,
            anchor_t: 330.0,
            anchor: pos,
            alt_ft: 0.0,
            vrate_fpm: 0.0,
        };
        let crowded = [300, 330, 360].into_iter().any(|t| {
            let (p, _, _) = state_at(&cand, t);
            // The symbol and its data block stay inside the picture for the whole minute.
            if !(-56.0..=48.0).contains(&p.0) || !(-27.0..=25.0).contains(&p.1) {
                return true;
            }
            // A data block is about 9 nm wide and 5 nm tall at this scale: at the middle time
            // no two blocks may touch, at the other two the symbols must still be apart.
            let (bx, by) = if t == 330 { (9.0, 5.0) } else { (5.0, 3.0) };
            let near_other = out.iter().any(|o| {
                let (q, _, _) = state_at(o, t);
                (p.0 - q.0).abs() < bx && (p.1 - q.1).abs() < by
            });
            let over_label =
                FIXES.iter().map(|f| f.1).chain([AIRPORT.1]).any(|f| {
                    (-10.0..8.0).contains(&(p.0 - f.0)) && (-7.0..2.0).contains(&(p.1 - f.1))
                });
            near_other || over_label
        });
        if crowded {
            continue;
        }
        let eastbound = heading < 180.0;
        let level = if eastbound { 33_000.0 } else { 34_000.0 } + 2_000.0 * rng.below(3) as f64;
        let climbing = rng.below(6) == 0;
        let (alt, vr) = if on_airway && !climbing {
            (level, 0.0)
        } else if climbing {
            (
                rng.range(14_000.0, 28_000.0),
                [-1_800.0, 1_500.0][rng.below(2)],
            )
        } else {
            (rng.range(20_000.0, 31_000.0), 0.0)
        };
        out.push(Flight {
            callsign: format!("SYN{n}"),
            icao: ICAO_BASE + out.len() as u32,
            speed_kt: speed,
            heading0: heading,
            turns,
            anchor_t: 330.0,
            anchor: pos,
            alt_ft: alt,
            vrate_fpm: vr,
        });
        n += 1;
    }
    out
}

fn calls(s: &str) -> [u8; 8] {
    let mut c = [0u8; 8];
    for (d, b) in c.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    c
}

/// The clip: one OAF1 frame a second, every aircraft reporting each second.
fn clip() -> Vec<u8> {
    let fl = flights();
    let mut file = Vec::new();
    for sec in 0..CLIP_S {
        let mut r = Reports::default();
        for f in &fl {
            let (pos, hdg, alt) = state_at(f, sec);
            let (lat, lon) = latlon(pos);
            let mut row: Row = ROW_EMPTY;
            row.time_ns = T0 + sec * S;
            row.icao = f.icao;
            row.lat_e7 = lat;
            row.lon_e7 = lon;
            row.baro_alt_ft = alt.round() as i32;
            row.vrate_fpm = f.vrate_fpm as i32;
            row.gs_dkt = (f.speed_kt * 10.0).round() as u16;
            row.track_ddeg = (hdg * 10.0).round() as u16 % 3600;
            row.callsign = calls(&f.callsign);
            row.nic = 8;
            row.nac_p = 10;
            row.nac_v = 2;
            row.sil = 3;
            row.version = 2;
            reports_push(&mut r, &row);
        }
        let mut payload = Vec::new();
        encode_payload(&mut payload, &r, 0, fl.len()).unwrap();
        let mut buf = vec![0u8; payload.len() + 256];
        let n =
            oa_feed::encode_frame(&mut buf, 1, 0, sec as u64, T0 + sec * S, 0, &payload).unwrap();
        file.extend_from_slice(&buf[..n]);
    }
    file
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [snap, oaf] = args.as_slice() else {
        eprintln!("usage: readme_media <out.snap> <out.oaf>");
        std::process::exit(2);
    };
    let m = model();
    oa_airspace::model::validate_model(&m).expect("the synthetic model is valid");
    std::fs::write(snap, oa_airspace::snapshot::encode(&m).unwrap()).unwrap();
    std::fs::write(oaf, clip()).unwrap();
    println!(
        "centre {CENTRE_LAT},{CENTRE_LON}  aircraft {AIRCRAFT}  clip start {}",
        T0 / S
    );
}

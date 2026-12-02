//! A busy synthetic scope for the static-map cache tests and the stage timing: a model with
//! points, boundaries and airways around Chicago, and any number of tracker rows. No operational
//! data.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_airspace::model::*;
use oa_scope_replay::adapt::{row_columns, ColumnBuf};
use oa_scope_replay::frame::ReplayConfig;
use oa_scope_replay::rows::{RowStore, DEFAULT_CONVERT};
use oa_scope_replay::store::{store_add, store_finish};
use oa_track::{output_new, TrackOutput, O_HAS_ALT, O_TICK};

pub const ORD: (i32, i32) = (419_786_000, -879_048_000);
pub const S: i64 = 1_000_000_000;
pub const T0: i64 = 1_794_772_800 * S;

pub fn lcg(seed: &mut u64) -> u32 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    (*seed >> 33) as u32
}

struct Strings(StrTable);

impl Strings {
    fn add(&mut self, s: &str) -> StrIx {
        self.0.text.push_str(s);
        self.0.offsets.push(self.0.text.len() as u32);
        StrIx::new((self.0.offsets.len() - 2) as u32)
    }
}

fn e7(lat: f64, lon: f64) -> (i32, i32) {
    ((lat * 1e7).round() as i32, (lon * 1e7).round() as i32)
}

/// `points` fixes, VORs and airports scattered over about six degrees, three boundary rings of
/// `ring_vertices` vertices each (own high, own low, a neighbour) and a chain of airway legs.
pub fn busy_model(points: usize, ring_vertices: usize, seed: u64) -> Model {
    let mut seed = seed;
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
    for n in 0..points {
        let kind = match n % 7 {
            0 => point_kind::VOR,
            1 => point_kind::AIRPORT,
            2 => point_kind::NDB,
            _ => point_kind::FIX,
        };
        let lat = 39.0 + f64::from(lcg(&mut seed) % 6000) / 1000.0;
        let lon = -91.0 + f64::from(lcg(&mut seed) % 6000) / 1000.0;
        let (lat, lon) = e7(lat, lon);
        let ix = s.add(&format!("P{n:04}"));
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
    m.points.src_nasr = bit_zeros(points);
    m.points.src_cifp = bit_zeros(points);
    m.points.in_area = bit_zeros(points);
    m.points.cls_b = bit_zeros(points);
    m.points.cls_c = bit_zeros(points);
    m.points.cls_d = bit_zeros(points);
    m.points.cls_e = bit_zeros(points);
    m.procs.src_nasr = bit_zeros(0);
    m.procs.src_cifp = bit_zeros(0);
    m.procs.coded = bit_zeros(0);

    let rings = [
        (stratum::ARTCC_HIGH, "ZAU", 41.9, -87.9, 2.2),
        (stratum::ARTCC_LOW, "ZAU", 41.9, -87.9, 1.4),
        (stratum::ARTCC_HIGH, "ZMP", 44.5, -87.9, 1.8),
    ];
    let b = &mut m.boundaries;
    let mut next = 0u32;
    for (strat, fac, clat, clon, radius) in rings {
        let mut ring = Vec::new();
        for v in 0..ring_vertices {
            let a = std::f64::consts::TAU * v as f64 / ring_vertices as f64;
            ring.push(e7(clat + radius * a.sin(), clon + radius * 1.3 * a.cos()));
        }
        ring.push(ring[0]);
        b.source.push(boundary_source::NASR_ARB);
        b.stratum.push(strat);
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
            m.vertices.push(PosE7 { lat, lon });
        }
    }
    b.floor_agl = bit_zeros(3);
    b.ceiling_agl = bit_zeros(3);
    b.incomplete = bit_zeros(3);

    // Airways: chains of legs between points, a high one and a low one per eight points.
    let mut legs = 0u32;
    for chain in 0..(points / 8) {
        let len = 6u32;
        m.airways.designator.push(s.add(&format!("A{chain}")));
        m.airways
            .location
            .push(if chain % 2 == 0 { b'J' } else { b'V' });
        m.airways.legs.push(Span {
            start: AirwayLegIx::new(legs),
            len,
        });
        for k in 0..len {
            let from = (chain * 8 + k as usize) % points;
            let to = (chain * 8 + k as usize + 1) % points;
            let l = &mut m.airway_legs;
            l.from.push(PointIx::new(from as u32));
            l.to.push(PointIx::new(to as u32));
            l.mea_ft.push(ALT_NONE);
            l.mea_opp_ft.push(ALT_NONE);
            l.gps_mea_ft.push(ALT_NONE);
            l.mea_dir.push(0);
            l.gps_mea_dir.push(0);
        }
        legs += len;
    }
    m.airway_legs.gap = bit_zeros(legs as usize);
    m.airway_legs.signal_gap = bit_zeros(legs as usize);
    m.airway_legs.dogleg = bit_zeros(legs as usize);
    m.strings = s.0;
    m
}

pub fn config(width: u32, height: u32, range_nm: f64, max_targets: usize) -> ReplayConfig {
    ReplayConfig {
        centre_lat_e7: ORD.0,
        centre_lon_e7: ORD.1,
        range_nm,
        width,
        height,
        max_targets,
        style: oa_display::traffic::DEFAULT_STYLE,
        convert: DEFAULT_CONVERT,
    }
}

/// `n` aircraft with one row each, scattered across `spread_e7` either side of Chicago.
pub fn traffic(n: usize, spread_e7: i32, seed: u64) -> RowStore {
    let mut seed = seed;
    let mut o: TrackOutput = output_new(n.max(1));
    for k in 0..n {
        let dlat = (lcg(&mut seed) % (2 * spread_e7 as u32)) as i32 - spread_e7;
        let dlon = (lcg(&mut seed) % (2 * spread_e7 as u32)) as i32 - spread_e7;
        o.t_ns.push(T0);
        o.addr.push(1 + k as u32);
        o.ident.push(u16::MAX);
        o.ident_ns.push(i64::MIN);
        o.ident_conflict.push(0);
        o.lat_e7.push(ORD.0 + dlat);
        o.lon_e7.push(ORD.1 + dlon);
        o.vel_east_mps.push(120.0);
        o.vel_north_mps.push(40.0);
        o.pos_cov_m2.push([100.0, 0.0, 100.0]);
        o.vel_cov_m2s2.push([1.0, 0.0, 1.0]);
        o.turn_rate_rps.push(0.0);
        o.alt_ft
            .push(2000.0 + (lcg(&mut seed) % 400) as f32 * 100.0);
        o.alt_var_ft2.push(100.0);
        o.vrate_fpm.push(0.0);
        o.vrate_var_fps2.push(1.0);
        o.mu_h.push([1.0, 0.0]);
        o.mu_v.push([1.0, 0.0]);
        o.flags.push(O_HAS_ALT | O_TICK);
    }
    let mut s = RowStore::default();
    let mut buf = ColumnBuf::default();
    let mut cols = row_columns(&o, &mut buf);
    cols.meas_ns = Some(&o.t_ns);
    store_add(&mut s, &cols, i64::MIN).unwrap();
    assert_eq!(store_finish(&mut s), 0);
    s
}

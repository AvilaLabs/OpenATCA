#![forbid(unsafe_code)]
//! Allocation fixture for the CAT048 radar-plot adapter. Shell (B3): the site table, the session
//! window, the hand-built blocks and the output buffers are prepared before the allocator
//! window is armed; the armed part is `cat048_to_plots` on them.

use crate::allocator::{self, Counts};
use oa_track::cat048::{
    cat048_to_plots, RadarSiteTable, SensorPlot, SessionWindow, SiteSpec, TOD_COUNT_NS,
};
use oa_track::radar::RadarSite;

const RUNS: u64 = 8;
const DAY_NS: i64 = 86_400_000_000_000;
const NOON: u32 = 12 * 3600 * 128;

// A7.2: cold report for the named deterministic allocation fixture.
pub struct RadarEvidence {
    pub counts: Counts,
    pub calls: u64,
    pub plots: u64,
    pub refused: u64,
    pub output_full: u64,
    pub malformed_blocks: u64,
    pub other_category_records: u64,
    pub codes_dropped: u64,
    pub injected: bool,
}

struct Rec {
    sac: u8,
    sic: u8,
    tod: Option<u32>,
    polar: Option<(u16, u16)>,
    mode_a: Option<u16>,
    fl: Option<u16>,
    addr: Option<u32>,
}

fn rec(tod: Option<u32>, polar: Option<(u16, u16)>) -> Rec {
    Rec {
        sac: 7,
        sic: 9,
        tod,
        polar,
        mode_a: None,
        fl: None,
        addr: None,
    }
}

/// One record: FSPEC (FRN 1, 2, 4, 5, 6, 8 are all in the first two octets) and its items.
fn record(r: &Rec) -> Vec<u8> {
    let (mut f0, mut f1) = (0x80u8 | 0x01, 0u8);
    let mut body = vec![r.sac, r.sic];
    if let Some(t) = r.tod {
        f0 |= 0x40;
        body.extend_from_slice(&t.to_be_bytes()[1..]);
    }
    if let Some((rho, theta)) = r.polar {
        f0 |= 0x10;
        body.extend_from_slice(&rho.to_be_bytes());
        body.extend_from_slice(&theta.to_be_bytes());
    }
    if let Some(m) = r.mode_a {
        f0 |= 0x08;
        body.extend_from_slice(&m.to_be_bytes());
    }
    if let Some(l) = r.fl {
        f0 |= 0x04;
        body.extend_from_slice(&l.to_be_bytes());
    }
    if let Some(a) = r.addr {
        f1 |= 0x80;
        body.extend_from_slice(&a.to_be_bytes()[1..]);
    }
    let mut v = if f1 == 0 {
        vec![f0 & !0x01]
    } else {
        vec![f0, f1]
    };
    v.extend_from_slice(&body);
    v
}

fn block(cat: u8, recs: &[Rec]) -> Vec<u8> {
    let body: Vec<u8> = recs.iter().flat_map(record).collect();
    let mut v = vec![cat];
    v.extend_from_slice(&((3 + body.len()) as u16).to_be_bytes());
    v.extend_from_slice(&body);
    v
}

fn site() -> RadarSite {
    RadarSite {
        lat_deg: 41.0,
        lon_deg: -88.0,
        height_m: 30.0,
        sigma_range_m: 70.0,
        sigma_az_deg: 0.08,
        range_quantum_m: 0.0,
        alt_quantum_ft: 100,
        period_ns: 4_800_000_000,
        epoch_ns: 1_700_000_000_000_000_000,
        sensor: 5,
    }
}

/// Exercise the adapter on a block with two plots (one with a garbled code pair) and one record
/// of each refusal, then a short output, a malformed block and a recovery. All storage is
/// built before arming.
pub fn radar_window(inject: bool) -> Result<RadarEvidence, &'static str> {
    let table = RadarSiteTable::new(&[SiteSpec {
        sac: 7,
        sic: 9,
        site: site(),
    }])
    .map_err(|_| "radar site table")?;
    let now = 19_000 * DAY_NS + i64::from(NOON) * TOD_COUNT_NS;
    let win = SessionWindow::new(now, 3_600_000_000_000).map_err(|_| "radar session window")?;
    let mut good = rec(Some(NOON), Some((1000, 16384)));
    good.mode_a = Some(0o1234);
    good.fl = Some(1320);
    good.addr = Some(0xABCDEF);
    let mut garbled = rec(Some(NOON + 128), Some((2000, 100)));
    garbled.mode_a = Some(0x4000 | 0o4321);
    garbled.fl = Some(0x8000 | 100);
    let mut unknown = rec(Some(NOON), Some((1000, 0)));
    unknown.sac = 8;
    let mut bytes = block(
        48,
        &[
            good,
            garbled,
            unknown,
            rec(None, Some((1000, 0))),
            rec(Some(NOON), None),
            rec(Some(NOON), Some((69, 0))),
            rec(Some(2 * 3600 * 128), Some((1000, 0))),
        ],
    );
    bytes.extend_from_slice(&[21, 0, 6, 0x80, 7, 9]);
    let bad = [48u8, 0, 2];
    let mut out = [SensorPlot::EMPTY; 8];
    let mut short = [SensorPlot::EMPTY; 1];

    // Warm-up outside the window, as the other fixtures do.
    core::hint::black_box(cat048_to_plots(&bytes, &table, &win, &mut out));
    if !allocator::start() {
        return Err("radar allocation window did not arm");
    }
    let (mut calls, mut plots, mut refused, mut output_full) = (0u64, 0u64, 0u64, 0u64);
    let (mut malformed_blocks, mut other_category_records, mut codes_dropped) = (0u64, 0u64, 0u64);
    let mut add = |c: oa_track::cat048::Cat048Counts| {
        calls += 1;
        plots += c.plots;
        refused += c.unknown_source
            + c.missing_position
            + c.missing_time
            + c.out_of_range
            + c.outside_window;
        output_full += c.output_full;
        malformed_blocks += c.malformed_blocks;
        other_category_records += c.other_category_records;
        codes_dropped += c.mode_a_unusable + c.altitude_unusable;
    };
    for _ in 0..RUNS {
        add(cat048_to_plots(&bytes, &table, &win, &mut out));
    }
    add(cat048_to_plots(&bytes, &table, &win, &mut short));
    add(cat048_to_plots(&bad, &table, &win, &mut out));
    add(cat048_to_plots(&bytes, &table, &win, &mut out));
    let injection_observed = !inject || allocator::inject_core_allocation();
    if !injection_observed {
        let _ = allocator::stop();
        return Err("radar allocation injection failed");
    }
    let counts = allocator::stop().ok_or("radar allocation window did not disarm")?;
    Ok(RadarEvidence {
        counts,
        calls,
        plots,
        refused,
        output_full,
        malformed_blocks,
        other_category_records,
        codes_dropped,
        injected: inject,
    })
}

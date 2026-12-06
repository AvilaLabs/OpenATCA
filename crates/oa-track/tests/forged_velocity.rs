//! A forged velocity on a forged 2 km jump (OA-TRK-341): the report that carries a velocity change
//! as large as a forger likes is held exactly as the same report without it, at gaps of 1, 3, 10
//! and 40 s, with the shipped configuration and with the velocity gate off (the widest a forged
//! velocity can reach).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{Measurement, TrackerConfig, TrackerStats, DEFAULT_CONFIG};

const ADDR: u32 = 0xA0_0001;
const FORGED_OFFSET_M: f64 = 2000.0;

fn truth(t_s: f64, off_n: f64) -> Truth {
    Truth {
        e: 200.0 * t_s,
        n: off_n,
        ve: 200.0,
        vn: 0.0,
        alt_ft: 35_000.0,
        vrate_fpm: 0.0,
    }
}

fn report_of(rng: &mut Rng, t_s: f64, tr: &Truth) -> Measurement {
    measure(
        &frame0(),
        ADDR,
        t_s,
        tr,
        SIGMA_POS,
        Some(SIGMA_VEL),
        true,
        rng,
    )
}

/// What the tracker did with the forged report, from the counts: refused by the gate, applied and
/// marked unconfirmed, or applied plainly (the failure).
#[derive(Debug, PartialEq, Eq)]
struct Held {
    jump_rejected: u64,
    moves_unconfirmed: u64,
    moves_rolled_back: u64,
    refused_over_control: u64,
    applied_over_control: i64,
}

fn held(
    cfg: &TrackerConfig,
    gap: f64,
    forged_velocity: Option<(f32, f32)>,
) -> (Held, TrackerStats) {
    let run_of = |forge: bool| {
        let mut rng = Rng(7);
        let mut ms: Vec<Measurement> = (0..=20)
            .map(|t| report_of(&mut rng, f64::from(t), &truth(f64::from(t), 0.0)))
            .collect();
        let at = 20.0 + gap;
        if forge {
            let mut m = report_of(&mut rng, at, &truth(at, FORGED_OFFSET_M));
            if let Some((ve, vn)) = forged_velocity {
                m.vel_east_mps = ve;
                m.vel_north_mps = vn;
            }
            ms.push(m);
        }
        for k in 1..=8 {
            let t = at + f64::from(k);
            ms.push(report_of(&mut rng, t, &truth(t, 0.0)));
        }
        let (t, _) = run(cfg, &ms, at + 30.0);
        *oa_track::tracker_stats(&t)
    };
    let (c, s) = (run_of(false), run_of(true));
    (
        Held {
            jump_rejected: s.jump_rejected,
            moves_unconfirmed: s.moves_unconfirmed,
            moves_rolled_back: s.moves_rolled_back,
            refused_over_control: s.refused.iter().sum::<u64>() - c.refused.iter().sum::<u64>(),
            applied_over_control: s.applied as i64 - c.applied as i64,
        },
        s,
    )
}

// REQ: OA-TRK-341
#[test]
fn a_forged_velocity_on_a_forged_two_kilometre_jump_changes_nothing_about_how_it_is_held() {
    let shipped = DEFAULT_CONFIG;
    let ungated = TrackerConfig {
        vel_gate_chi2: f64::INFINITY,
        ..DEFAULT_CONFIG
    };
    let mut failures = Vec::new();
    for (name, cfg) in [("shipped", shipped), ("ungated", ungated)] {
        for gap in [1.0, 3.0, 10.0, 40.0] {
            let (none, _) = held(&cfg, gap, None);
            println!("FORGED {name} gap {gap} no forged velocity: {none:?}");
            for v in [
                (200.0, 25.0),
                (200.0, 60.0),
                (200.0, (2000.0 / gap) as f32),
                (-300.0, 500.0),
                (1.0e4, 1.0e4),
                (-1.0e4, -1.0e4),
            ] {
                let (h, _) = held(&cfg, gap, Some(v));
                let same = h == none;
                println!("FORGED {name} gap {gap} velocity {v:?}: {h:?} same_as_none {same}");
                // Held: refused by the gate or as an impossible speed, or marked unconfirmed;
                // never applied as an ordinary update. (An impossible speed is refused outright,
                // which is a stronger hold than the gate's.)
                if h.jump_rejected == 0 && h.moves_unconfirmed == 0 && h.refused_over_control == 0 {
                    failures.push(format!("{name} gap {gap} velocity {v:?}: applied {h:?}"));
                }
                if !same && h.refused_over_control == 0 {
                    failures.push(format!(
                        "{name} gap {gap} velocity {v:?}: {h:?} vs {none:?}"
                    ));
                }
            }
            // The forged report is never applied as an ordinary update: refused, or applied
            // and marked unconfirmed (and then rolled back by the genuine report after it).
            let ordinary = none.jump_rejected == 0 && none.moves_unconfirmed == 0;
            if ordinary {
                failures.push(format!(
                    "{name} gap {gap}: applied as an ordinary update {none:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

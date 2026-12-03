//! The table against the reference model in `common`: 20,000 seeded random sequences, and every
//! sequence of depth 3 over a small universe.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_hold::*;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len() as u64) as usize]
    }
}

#[derive(Default, Debug)]
struct Cov {
    refused: [u64; REFUSAL_COUNT],
    accepted: [u64; 5],
    lists_ok: u64,
    states: [u64; 4],
    shared: u64,
    stack_multi: u64,
    stack_none_alt: u64,
    due_multi: u64,
    full_table: u64,
    kept_passed: u64,
    kept_amends: u64,
}

fn gen_efc(r: &mut Rng, t: i64) -> Efc {
    if r.below(4) == 0 {
        return Efc::NotStated;
    }
    let d = r.pick(&[
        -2,
        -1,
        0,
        1,
        2,
        5,
        WARN - 1,
        WARN,
        WARN + 1,
        AHEAD - 1,
        AHEAD,
        AHEAD + 1,
        40,
    ]);
    Efc::At(t + d)
}

fn gen_entry(r: &mut Rng, flights: u64, t: i64) -> HoldEntry {
    HoldEntry {
        flight: 1 + r.below(flights),
        fix: if r.below(20) == 0 {
            [0; 8]
        } else {
            fix(1 + r.below(3) as u8)
        },
        course_deg: r.pick(&[1, 90, 180, 360, 360, 90, 0, 361]),
        turn: r.pick(&[Turn::Right, Turn::Left]),
        leg: match r.below(12) {
            0 => Leg::TimeS(0),
            1 => Leg::DistanceTenthNm(0),
            2..=6 => Leg::TimeS(60),
            _ => Leg::DistanceTenthNm(50),
        },
        altitude_ft: r.pick(&[
            None,
            Some(0),
            Some(5000),
            Some(5000),
            Some(6000),
            Some(-200),
        ]),
        efc: gen_efc(r, t),
    }
}

fn version_for(r: &mut Rng, m: &Model, f: u64) -> u64 {
    let cur = m.holds.iter().find(|h| h.0.flight == f).map_or(1, |h| h.1);
    match r.below(12) {
        0 => cur + 1,
        1 => cur.wrapping_sub(1),
        _ => cur,
    }
}

fn gen_op(r: &mut Rng, m: &Model, clock: &mut i64, flights: u64, enter_heavy: bool) -> Op {
    *clock += r.below(6) as i64;
    let mut t = if r.below(15) == 0 {
        *clock - 1 - r.below(8) as i64
    } else {
        *clock
    };
    let by = 1 + r.below(3);
    let mut e = gen_entry(r, flights, t);
    if enter_heavy {
        // Mostly valid, so that the table fills.
        e.fix = fix(1 + r.below(3) as u8);
        e.course_deg = 90;
        e.leg = Leg::TimeS(60);
        e.efc = if r.below(2) == 0 {
            Efc::NotStated
        } else {
            Efc::At(t + 5)
        };
    }
    let f = e.flight;
    let kind = if enter_heavy {
        r.below(3) * 2
    } else {
        r.below(14)
    };
    if matches!(kind, 3..=4) && r.below(3) == 0 {
        // An amendment that keeps the stored EFC, whatever the time.
        if let Some(h) = m.holds.iter().find(|h| h.0.flight == f) {
            e.efc = h.0.efc;
            if let (Efc::At(a), true) = (h.0.efc, r.below(2) == 0) {
                // Let the clock run to around the stored EFC, so the hold is passed or about to be.
                *clock = i64::max(*clock, a - 2 + r.below(8) as i64);
                t = *clock;
            }
        }
    }
    match kind {
        0..=2 => Op::Enter(e, by, t),
        3..=4 => Op::Amend(e, version_for(r, m, f), by, t),
        5 => Op::Revise(
            f,
            version_for(r, m, f),
            t + r.pick(&[-1, 0, 1, 7, 10, 11, 100, 101]),
            by,
            t,
        ),
        6 => Op::Withdraw(f, version_for(r, m, f), by, t),
        7 => Op::Cancel(f, version_for(r, m, f), by, t),
        8..=10 => {
            let n = m.holds.len();
            let cap = r.pick(&[0, n.saturating_sub(1), n, n, n + 2]);
            Op::Due(*clock + r.pick(&[-3, 0, 0, 2, 9, 30]), cap)
        }
        _ => {
            let n = m.holds.len();
            let fx = if r.below(15) == 0 {
                [0; 8]
            } else {
                fix(1 + r.below(3) as u8)
            };
            Op::Stack(
                fx,
                r.pick(&[0, n.saturating_sub(1), n, usize::min(n, 2), n + 1]),
            )
        }
    }
}

fn note(c: &mut Cov, op: &Op, out: Outcome, m: &Model, t: &mut HoldTable) {
    match out {
        Outcome::Accepted(k) => c.accepted[k] += 1,
        Outcome::Refused(r) => c.refused[r.index()] += 1,
        Outcome::ListOk => c.lists_ok += 1,
    }
    if let (Op::Amend(x, _, _, at), Outcome::Accepted(_)) = (op, out) {
        if let Efc::At(a) = x.efc {
            // Accepted with an EFC not after the amend time can only be an unchanged EFC.
            c.kept_passed += u64::from(a <= *at);
            c.kept_amends += u64::from(a > *at);
        }
    }
    if m.holds.len() == MAX_HOLDS {
        c.full_table += 1;
    }
    if let (Op::Due(now, _), Outcome::ListOk) = (op, out) {
        let mut buf = vec![Due::BLANK; m.holds.len()];
        let n = t.due_list(*now, &mut buf).unwrap();
        c.due_multi += u64::from(n > 1);
        for d in &buf[..n] {
            c.states[match d.state {
                DueState::Passed { .. } => 0,
                DueState::Due { .. } => 1,
                DueState::NoEfc => 2,
                DueState::Ahead { .. } => 3,
            }] += 1;
        }
    }
    if let (Op::Stack(fx, _), Outcome::ListOk) = (op, out) {
        let mut buf = vec![StackEntry::BLANK; m.holds.len()];
        let n = t.stack(fx, &mut buf).unwrap();
        c.stack_multi += u64::from(n > 1);
        c.shared += buf[..n]
            .iter()
            .filter(|s| s.flag == StackFlag::SharedAltitude)
            .count() as u64;
        c.stack_none_alt += buf[..n].iter().filter(|s| s.altitude_ft.is_none()).count() as u64;
    }
}

// REQ: OA-FLT-054
#[test]
fn twenty_thousand_random_sequences_match_the_reference_model() {
    let mut cov = Cov::default();
    let mut ops = 0u64;
    for seed in 0..20_000u64 {
        let mut r = Rng(seed.wrapping_mul(7919).wrapping_add(1));
        let mut t = HoldTable::new(config()).unwrap();
        let mut m = Model::default();
        let mut clock = 0i64;
        let flights = 2 + r.below(5);
        for k in 0..40 {
            let op = gen_op(&mut r, &m, &mut clock, flights, false);
            let ctx = format!("seed {seed} op {k} {op:?}");
            let out = step(&mut t, &mut m, &op, &ctx);
            note(&mut cov, &op, out, &m, &mut t);
            ops += 1;
        }
    }
    // Wide sequences, enter-heavy, so the table reaches its capacity.
    for seed in 0..6u64 {
        let mut r = Rng(1_000_000 + seed);
        let mut t = HoldTable::new(config()).unwrap();
        let mut m = Model::default();
        let mut clock = 0i64;
        for k in 0..6_000 {
            let op = gen_op(&mut r, &m, &mut clock, 1_100, true);
            let ctx = format!("wide seed {seed} op {k} {op:?}");
            let out = step(&mut t, &mut m, &op, &ctx);
            note(&mut cov, &op, out, &m, &mut t);
            ops += 1;
        }
    }
    let msg = format!("coverage {cov:?} ops {ops}");
    println!("{msg}");
    // Floors are about half of the counts of a passing run (see `Cov` printed above). The
    // version-exhausted refusal cannot be reached by operations; `table.rs` tests it.
    let refused = [
        98_000, 8_000, 0, 300, 2_900, 36_000, 9_300, 17_400, 8_700, 1_600, 8_800, 3_300, 215,
        1_000, 31_000,
    ];
    for (i, f) in refused.iter().enumerate() {
        assert!(cov.refused[i] >= *f, "refusal {i} under floor {f}: {msg}");
    }
    for (i, f) in [29_000, 9_600, 4_700, 4_700, 7_400].iter().enumerate() {
        assert!(cov.accepted[i] >= *f, "accepted {i} under floor {f}: {msg}");
    }
    for (i, f) in [24_000, 3_200, 22_500, 9_200].iter().enumerate() {
        assert!(cov.states[i] >= *f, "state {i} under floor {f}: {msg}");
    }
    assert!(cov.shared >= 1_360, "{msg}");
    assert!(cov.stack_multi >= 3_200, "{msg}");
    assert!(cov.stack_none_alt >= 3_740, "{msg}");
    assert!(cov.due_multi >= 17_400, "{msg}");
    assert!(cov.full_table >= 4_560, "{msg}");
    assert!(cov.lists_ok >= 133_000, "{msg}");
    assert!(cov.kept_passed >= 2_100, "{msg}");
    assert!(cov.kept_amends >= 4_800, "{msg}");
    assert!(ops >= 800_000, "{msg}");
}

/// All operations of the small universe at time `t`, against the model's current versions.
fn universe_ops(m: &Model, t: i64) -> Vec<Op> {
    let mut v = Vec::new();
    for f in 1..=2u64 {
        let ver = m.holds.iter().find(|h| h.0.flight == f).map_or(1, |h| h.1);
        for fx in 1..=2u8 {
            for alt in [None, Some(1000)] {
                for efc in [Efc::NotStated, Efc::At(t + 5)] {
                    v.push(Op::Enter(entry(f, fx, alt, efc), 1, t));
                    v.push(Op::Amend(entry(f, fx, alt, efc), ver, 2, t));
                }
                // An amendment that keeps whatever EFC the hold has.
                if let Some(h) = m.holds.iter().find(|h| h.0.flight == f) {
                    v.push(Op::Amend(entry(f, fx, alt, h.0.efc), ver, 2, t));
                }
            }
        }
        v.push(Op::Revise(f, ver, t + 5, 3, t));
        v.push(Op::Revise(f, ver, t + 50, 3, t));
        v.push(Op::Withdraw(f, ver, 3, t));
        v.push(Op::Cancel(f, ver, 3, t));
    }
    v.push(Op::Due(t, 2));
    for fx in 1..=2u8 {
        v.push(Op::Stack(fix(fx), 2));
    }
    v
}

// REQ: OA-FLT-054
#[test]
fn every_sequence_of_depth_three_over_two_flights_two_fixes_three_times() {
    fn go(t: &HoldTable, m: &Model, depth: u32, path: &mut Vec<Op>, c: &mut (u64, u64, u64)) {
        if depth == 3 {
            return;
        }
        for time in [10i64, 20, 30] {
            for op in universe_ops(m, time) {
                let mut t2 = t.clone();
                let mut m2 = m.clone();
                path.push(op.clone());
                let out = step(&mut t2, &mut m2, &op, &format!("{path:?}"));
                c.0 += 1;
                match out {
                    Outcome::Accepted(_) => c.1 += 1,
                    Outcome::Refused(_) => c.2 += 1,
                    Outcome::ListOk => {}
                }
                go(&t2, &m2, depth + 1, path, c);
                path.pop();
            }
        }
    }
    let mut c = (0, 0, 0);
    go(
        &HoldTable::new(config()).unwrap(),
        &Model::default(),
        0,
        &mut Vec::new(),
        &mut c,
    );
    let (visited, accepted, refused) = c;
    println!("exhaustive: {visited} calls, {accepted} accepted, {refused} refused");
    // About half of the counts of a passing run: 2,378,883 calls, 855,360 accepted,
    // 1,379,352 refused.
    assert!(visited >= 1_189_000, "{visited}");
    assert!(accepted >= 427_000, "{accepted}");
    assert!(refused >= 689_000, "{refused}");
    assert!(accepted >= 1 && refused >= 1);
}

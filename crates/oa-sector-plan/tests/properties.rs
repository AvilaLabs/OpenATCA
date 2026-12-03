//! The required properties, checked exhaustively on a small universe and on 20,000 seeded
//! random sequences against the reference model in `common`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use std::collections::BTreeSet;

use common::*;
use oa_sector_plan::*;

fn owned(flights: &[FlightRecord]) -> BTreeSet<u64> {
    flights
        .iter()
        .filter(|f| f.owner != Owner::None)
        .map(|f| f.flight)
        .collect()
}

/// Property 1 for the plan as it stands: each registered sector is held by exactly one
/// registered position.
fn assert_each_sector_once(p: &SectorPlan, ns: u32, np: u32) {
    let lines = config_of(p);
    assert_eq!(lines.len(), ns as usize);
    let sectors: BTreeSet<SectorId> = lines.iter().map(|a| a.sector).collect();
    assert_eq!(sectors.len(), ns as usize, "a sector appears twice");
    let want: BTreeSet<SectorId> = (0..ns).map(sid).collect();
    assert_eq!(sectors, want);
    let positions: BTreeSet<PositionId> = (0..np).map(pid).collect();
    assert!(lines.iter().all(|a| positions.contains(&a.position)));
}

/// All flights of a small universe: every sector and every owner kind, one handle each.
fn universe(ns: u32, np: u32) -> Vec<FlightRecord> {
    let mut v = Vec::new();
    let mut h = 1;
    for s in 0..ns {
        v.push(fl(h, s, Owner::None));
        h += 1;
        for p in 0..np {
            v.push(fl(h, s, own(p)));
            h += 1;
            for q in 0..np {
                v.push(fl(h, s, ho(p, q)));
                h += 1;
            }
        }
    }
    v
}

fn all_configs(ns: u32, np: u32) -> Vec<Vec<Assignment>> {
    let total = (np as usize).pow(ns);
    (0..total)
        .map(|mut code| {
            (0..ns)
                .map(|s| {
                    let p = (code % np as usize) as u32;
                    code /= np as usize;
                    asg(s, p)
                })
                .collect()
        })
        .collect()
}

#[test]
fn exhaustive_three_sectors_three_positions() {
    let (ns, np) = (3, 3);
    let flights = universe(ns, np);
    let configs = all_configs(ns, np);
    assert_eq!(configs.len(), 27);
    let mut changes = 0;
    for from in &configs {
        for to in &configs {
            let mut p = SectorPlan::new(5);
            for s in 0..ns {
                p.add_sector(sid(s)).unwrap();
            }
            for q in 0..np {
                p.add_position(pid(q)).unwrap();
            }
            p.configure(from).unwrap();
            let mut out = blank(flights.len());
            let a = p.change(&req(to, 5), &flights, &mut out).unwrap();
            changes += 1;
            assert_each_sector_once(&p, ns, np);
            let items = &out[..a.plan_len];
            let mut after = flights.clone();
            apply(&mut after, items);

            let old = |s: &SectorId| from.iter().find(|a| a.sector == *s).unwrap().position;
            let new = |s: &SectorId| to.iter().find(|a| a.sector == *s).unwrap().position;
            // Property 2: the same flights have an owner.
            assert_eq!(owned(&flights), owned(&after));
            let mut handoffs_seen = 0;
            for (b, f) in flights.iter().zip(&after) {
                let item = items.iter().find(|i| match i {
                    PlanItem::Transfer { flight, .. } | PlanItem::Handoff { flight, .. } => {
                        *flight == b.flight
                    }
                });
                match b.owner {
                    Owner::None => {
                        assert!(item.is_none());
                        assert_eq!(f.owner, Owner::None);
                    }
                    Owner::Position(q) => {
                        let moves = old(&b.sector) == q && new(&b.sector) != q;
                        assert_eq!(item.is_some(), moves);
                        let want = if moves {
                            Owner::Position(new(&b.sector))
                        } else {
                            b.owner
                        };
                        assert_eq!(f.owner, want);
                    }
                    Owner::Handoff { from: a_, to: b_ } => {
                        // Property 5: listed once, never changed.
                        handoffs_seen += 1;
                        assert_eq!(f.owner, b.owner);
                        match item {
                            Some(PlanItem::Handoff { from, to, .. }) => {
                                assert_eq!((*from, *to), (a_, b_));
                            }
                            other => panic!("handoff not listed: {other:?}"),
                        }
                    }
                }
            }
            let listed = items
                .iter()
                .filter(|i| matches!(i, PlanItem::Handoff { .. }))
                .count();
            assert_eq!(listed, handoffs_seen);
        }
    }
    assert_eq!(changes, 729);
}

#[test]
fn exhaustive_refusals_change_nothing() {
    // Every target of two sectors over two positions plus every wrong shape of three lines.
    let (ns, np) = (2, 2);
    let mut lines = Vec::new();
    for s in 0..3 {
        for q in 0..3 {
            lines.push(asg(s, q));
        }
    }
    let flights = universe(ns, np);
    let mut refused_n = 0;
    let mut accepted_n = 0;
    for a in 0..=lines.len() {
        for b in 0..lines.len() {
            for c in 0..lines.len() {
                let mut target: Vec<Assignment> = Vec::new();
                if a < lines.len() {
                    target.push(lines[a]);
                }
                target.push(lines[b]);
                target.push(lines[c]);
                let mut p = plan_of(ns, np);
                let before = p.clone();
                let mut out = vec![SENTINEL; flights.len()];
                match p.change(&req(&target, 10), &flights, &mut out) {
                    Ok(_) => {
                        accepted_n += 1;
                        assert_each_sector_once(&p, ns, np);
                    }
                    Err(_) => {
                        refused_n += 1;
                        assert!(p.same_state(&before));
                        assert!(out.iter().all(|i| *i == SENTINEL));
                    }
                }
            }
        }
    }
    // Two-line targets that are valid: sector 0 and sector 1 in either order, each at one of two
    // positions (8). Three-line targets for two sectors are always refused.
    assert_eq!(accepted_n, 8);
    assert_eq!(refused_n + accepted_n, 10 * 9 * 9);
}

#[test]
fn the_plan_does_not_depend_on_input_order() {
    let (ns, np) = (4, 3);
    let mut rng = Rng(0x5EED_0004);
    for _ in 0..300 {
        let mut flights = Vec::new();
        for h in 0..10 {
            let owner = match rng.below(3) {
                0 => Owner::None,
                1 => own(rng.below(np as usize) as u32),
                _ => ho(rng.below(np as usize) as u32, rng.below(np as usize) as u32),
            };
            flights.push(fl(h, rng.below(ns as usize) as u32, owner));
        }
        let target: Vec<Assignment> = (0..ns)
            .map(|s| asg(s, rng.below(np as usize) as u32))
            .collect();
        let mut first: Option<(Applied, Vec<PlanItem>)> = None;
        for _ in 0..6 {
            let mut f = flights.clone();
            let mut t = target.clone();
            rng.shuffle(&mut f);
            rng.shuffle(&mut t);
            let mut p = plan_of(ns, np);
            let mut out = blank(16);
            let a = p.change(&req(&t, 10), &f, &mut out).unwrap();
            let got = (a, out);
            match &first {
                None => first = Some(got),
                Some(want) => assert_eq!(&got, want),
            }
        }
    }
}

fn random_flights(rng: &mut Rng, ns: u32, np: u32, n: usize) -> Vec<FlightRecord> {
    (0..n)
        .map(|h| {
            let owner = match rng.below(4) {
                0 => Owner::None,
                1 | 2 => own(rng.below(np as usize) as u32),
                _ => ho(rng.below(np as usize) as u32, rng.below(np as usize) as u32),
            };
            fl(h as u64 + 1, rng.below(ns as usize) as u32, owner)
        })
        .collect()
}

fn random_target(rng: &mut Rng, ns: u32, np: u32) -> Vec<Assignment> {
    let mut t: Vec<Assignment> = (0..ns)
        .map(|s| asg(s, rng.below(np as usize) as u32))
        .collect();
    match rng.below(100) {
        0..=69 => {}
        70..=73 => {
            t.remove(rng.below(t.len()));
        }
        74..=77 => {
            let i = rng.below(t.len());
            let q = rng.below(np as usize) as u32;
            t.push(Assignment {
                sector: t[i].sector,
                position: pid(q),
            });
        }
        78..=81 => {
            let i = rng.below(t.len());
            t[i].sector = sid(900);
        }
        82..=85 => {
            let i = rng.below(t.len());
            t[i].position = pid(900);
        }
        _ => {
            let i = rng.below(t.len());
            t.swap_remove(i);
            t.push(asg(rng.below(ns as usize) as u32, 0));
        }
    }
    rng.shuffle(&mut t);
    t
}

#[derive(Default)]
struct Stats {
    accepted: u64,
    refused: u64,
    handoffs: u64,
}

/// One random world: two plans that were registered in opposite orders, the reference model and
/// the flights the caller holds.
struct World {
    rng: Rng,
    a: SectorPlan,
    b: SectorPlan,
    model: Model,
    pool: Vec<FlightRecord>,
    ns: u32,
    np: u32,
}

fn new_world(seq: u64) -> World {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (seq + 1).wrapping_mul(0xD1B5_4A32_D192_ED03));
    let ns = 1 + rng.below(8) as u32;
    let np = 1 + rng.below(5) as u32;
    let a = plan_of(ns, np);
    let mut b = SectorPlan::new(10);
    for s in (0..ns).rev() {
        b.add_sector(sid(s)).unwrap();
    }
    for q in (0..np).rev() {
        b.add_position(pid(q)).unwrap();
    }
    let init: Vec<Assignment> = (0..ns).map(|s| asg(s, s % np)).collect();
    b.configure(&init).unwrap();
    let model = model_of(&a, ns, np);
    let n_flights = rng.below(13);
    let pool = random_flights(&mut rng, ns, np, n_flights);
    World {
        rng,
        a,
        b,
        model,
        pool,
        ns,
        np,
    }
}

impl World {
    /// The flights the caller passes: the pool, sometimes with one bad record, in random order.
    fn input(&mut self) -> Vec<FlightRecord> {
        let mut input = self.pool.clone();
        if self.rng.pct(3) && !input.is_empty() {
            let i = self.rng.below(input.len());
            match self.rng.below(3) {
                0 => input[i].sector = sid(900),
                1 => input[i].owner = own(900),
                _ => {
                    let dup = input[self.rng.below(input.len())];
                    input.push(dup);
                }
            }
        }
        self.rng.shuffle(&mut input);
        input
    }

    /// Between changes the world moves: flights change sector and controllers act.
    fn world_moves(&mut self) {
        let (ns, np) = (self.ns, self.np);
        for f in self.pool.iter_mut() {
            if self.rng.pct(20) {
                f.sector = sid(self.rng.below(ns as usize) as u32);
            }
            let o = f.owner;
            match o {
                Owner::Handoff { to, .. } if self.rng.pct(30) => f.owner = Owner::Position(to),
                Owner::Position(p) if self.rng.pct(10) => {
                    f.owner = Owner::Handoff {
                        from: p,
                        to: pid(self.rng.below(np as usize) as u32),
                    }
                }
                _ => {}
            }
        }
    }

    /// One attempted change, on both plans and the model.
    fn step(&mut self, seq: u64, st: &mut Stats) {
        let (ns, np) = (self.ns, self.np);
        let mut target = random_target(&mut self.rng, ns, np);
        let expected = if self.rng.pct(8) {
            if self.rng.pct(50) {
                self.model.version + 1
            } else {
                self.model.version - 1
            }
        } else {
            self.model.version
        };
        let mut input = self.input();
        let out_len = if self.rng.pct(60) {
            64
        } else {
            self.rng.below(self.pool.len() + 1)
        };

        let want = self.model.change(&target, expected, &input, out_len);
        let mut out_a = vec![SENTINEL; out_len];
        let before = self.a.clone();
        let got_a = self.a.change(&req(&target, expected), &input, &mut out_a);
        // The second plan sees the same call with the inputs reordered again.
        self.rng.shuffle(&mut target);
        self.rng.shuffle(&mut input);
        let mut out_b = vec![SENTINEL; out_len];
        let got_b = self.b.change(&req(&target, expected), &input, &mut out_b);

        match (&want, &got_a) {
            (Ok(items), Ok(app)) => {
                st.accepted += 1;
                assert_eq!(&out_a[..app.plan_len], &items[..], "seq {seq}");
                assert!(out_a[app.plan_len..].iter().all(|i| *i == SENTINEL));
                assert_eq!(app.audit.version_before + 1, app.audit.version_after);
                assert_each_sector_once(&self.a, ns, np);
                // Properties 2 and 5, on the caller's side.
                let mut after = self.pool.clone();
                apply(&mut after, &out_a[..app.plan_len]);
                assert_eq!(owned(&self.pool), owned(&after), "seq {seq}");
                for (x, y) in self.pool.iter().zip(&after) {
                    if matches!(x.owner, Owner::Handoff { .. }) {
                        assert_eq!(x.owner, y.owner);
                        st.handoffs += 1;
                    }
                }
                self.pool = after;
            }
            (Err(r), Err(e)) => {
                st.refused += 1;
                assert_eq!(r, e, "seq {seq}");
                // Property 3.
                assert!(self.a.same_state(&before), "seq {seq}");
                assert!(out_a.iter().all(|i| *i == SENTINEL), "seq {seq}");
                assert_eq!(self.a.counts().refused(*e), before.counts().refused(*e) + 1);
                assert_eq!(self.a.counts().accepted, before.counts().accepted);
            }
            other => panic!("seq {seq}: model and crate disagree: {other:?}"),
        }
        assert!(self.model.agrees(&self.a), "seq {seq}");
        // Property 4: the other registration and input order gave the same answer.
        assert_eq!(got_a, got_b, "seq {seq}");
        assert_eq!(out_a, out_b);
        assert!(self.a.same_state(&self.b), "seq {seq}");
        assert_eq!(self.a.counts(), self.b.counts());
    }
}

#[test]
fn twenty_thousand_random_sequences_against_the_reference_model() {
    let mut st = Stats::default();
    for seq in 0..20_000u64 {
        let mut w = new_world(seq);
        let steps = 1 + w.rng.below(6);
        for _ in 0..steps {
            w.step(seq, &mut st);
            w.world_moves();
        }
    }
    // The run must have exercised both outcomes and open handoffs.
    assert!(st.accepted > 10_000, "accepted {}", st.accepted);
    assert!(st.refused > 2_000, "refused {}", st.refused);
    assert!(st.handoffs > 2_000, "handoffs {}", st.handoffs);
}

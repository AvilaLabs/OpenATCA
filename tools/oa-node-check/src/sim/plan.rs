//! The fault plan (shell): an explicit, printable list, made from the seed alone.
//!
//! Every fault names the nodes and the times it touches, so a failure is read from the plan and
//! the plan is reduced by dropping faults. All faults end by `stop_ms` (a crashed node is back
//! by then), and the run goes on past it: the checks of the simulator ask what the nodes did
//! with the faults over.

use super::rng::Rng;
use super::world::{END_MS, FEED_END_MS};
use crate::machine::KEEP_WINDOWS;
use std::fmt;

/// Longest a run's faults go on: they all end by here (virtual milliseconds).
pub const STOP_MS: u64 = 120_000;
/// The earliest a fault starts.
pub const FIRST_FAULT_MS: u64 = 10_000;

/// The links a link fault touches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per fault
pub enum Scope {
    All,
    /// Both directions between two nodes.
    Pair(usize, usize),
    /// Every link into or out of the node.
    Node(usize),
}

impl Scope {
    pub fn touches(self, from: usize, to: usize) -> bool {
        match self {
            Self::All => true,
            Self::Pair(a, b) => (from == a && to == b) || (from == b && to == a),
            Self::Node(n) => from == n || to == n,
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => write!(f, "all links"),
            Self::Pair(a, b) => write!(f, "n{a}<->n{b}"),
            Self::Node(n) => write!(f, "links of n{n}"),
        }
    }
}

/// What a crash does to the disk and what is found when the node restarts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per fault
pub enum Flip {
    None,
    /// A bit of a stored record of the log is flipped.
    Log,
    /// A bit of a stored record of the marks is flipped.
    Marks,
}

/// What a bit flip in memory hits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per fault
pub enum Target {
    /// The engine's state: the node is wrong from then until it restarts.
    State,
    /// A report held for serving and adopting.
    Report,
}

/// One fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per fault
pub enum Fault {
    Loss {
        scope: Scope,
        from: u64,
        to: u64,
        permille: u16,
        salt: u64,
    },
    Delay {
        scope: Scope,
        from: u64,
        to: u64,
        add_ms: u32,
        jitter_ms: u32,
        salt: u64,
    },
    Dup {
        scope: Scope,
        from: u64,
        to: u64,
        permille: u16,
        salt: u64,
    },
    Reorder {
        scope: Scope,
        from: u64,
        to: u64,
        permille: u16,
        extra_ms: u32,
        salt: u64,
    },
    FeedLoss {
        node: usize,
        from: u64,
        to: u64,
        permille: u16,
        salt: u64,
    },
    FeedDup {
        node: usize,
        from: u64,
        to: u64,
        permille: u16,
        salt: u64,
    },
    FeedDelay {
        node: usize,
        from: u64,
        to: u64,
        add_ms: u32,
    },
    FeedReorder {
        node: usize,
        from: u64,
        to: u64,
        permille: u16,
        salt: u64,
    },
    /// The nodes of `side` (a bit per node) cannot reach the others, and the others cannot reach them.
    Partition { side: u32, from: u64, to: u64 },
    /// The node's clock is `skew_ms` off and runs `drift_ppm` fast, for the whole run.
    Clock {
        node: usize,
        skew_ms: i64,
        drift_ppm: i64,
    },
    SlowDisk {
        node: usize,
        from: u64,
        to: u64,
        latency_ms: u32,
    },
    /// The node stops at `at`, loses `1000 - keep_permille` of the writes not yet synced (the
    /// rest reach the disk, the last of them possibly torn), and restarts `down_ms` later.
    Crash {
        node: usize,
        at: u64,
        down_ms: u64,
        keep_permille: u16,
        torn: bool,
        flip: Flip,
        salt: u64,
    },
    MemoryFlip {
        node: usize,
        at: u64,
        target: Target,
        pick: u64,
    },
    /// The node sends each peer a different checkpoint of its own.
    Equivocate { node: usize, from: u64, to: u64 },
    /// The node computes wrong on every cycle from `from` on, and after any restart.
    Compute { node: usize, from: u64 },
    /// The node stops at `at` and never comes back: the rest go on without it.
    Dead { node: usize, at: u64 },
    /// The node sends some peers one summary of its own and the others another, for each window.
    TwoSummaries { node: usize, from: u64, to: u64 },
    /// The node sends peers a summary and a relayed checkpoint it says are another member's.
    ForgedRelay { node: usize, from: u64, to: u64 },
    /// The node lists a report whose measurement time is in another window.
    WrongWindowReport { node: usize, from: u64, to: u64 },
    /// The node lists a report it gives to one peer only.
    PartialReports { node: usize, from: u64, to: u64 },
    /// The node sends no comparison checkpoint, and goes on sending everything else.
    WithholdClaim { node: usize, from: u64, to: u64 },
    /// The node sends every second many messages that no honest node sends: far windows, too many
    /// leaves, many different checkpoints.
    Flood { node: usize, from: u64, to: u64 },
    /// The node signs checkpoints whose cover says a member is void for the first window, which
    /// no node has a proof of.
    InflatedCover { node: usize, from: u64, to: u64 },
    /// The node gives each window a report of its own, and a second summary of it that it keeps
    /// from `from` to `to` and then releases, one a second to each peer, the oldest the peer
    /// still accepts first: each makes it void for a window, and the peers adopt it again.
    DripSummaries { node: usize, from: u64, to: u64 },
    /// The node gives no summary of any window from `from` to `to`, and then, in one burst, a
    /// valid first summary of every window it kept back that a peer still holds, in an order of
    /// its own for each peer. With `two`, it gives some peers one summary of each window and the
    /// others another (it is void for each, which it signed). With `split_ms`, the older half of
    /// the windows is given at `to` and the newer half that long after. The plans of seeds never
    /// make it: it is for the test of what a member that has said nothing for the whole memory
    /// can do at once. The run is longer, so that a whole memory of windows has passed
    /// (`Plan::end_ms`).
    Hoard {
        node: usize,
        from: u64,
        to: u64,
        two: bool,
        split_ms: u64,
    },
    /// The nodes keep `keep` windows and the run is `run_ms` long, with the feed going on to 30 s
    /// before its end: for the tests of what a memory of that size can do. The plans of seeds never
    /// make it.
    Memory { keep: u64, run_ms: u64 },
    /// The host of the node loses mains power at `from` and has it back at `to` (`WHOLE_RUN` for
    /// battery to the end of the run): the node runs standalone in between (OA-NOD-048). The
    /// plans of seeds never make it (row w5-13).
    Power { node: usize, from: u64, to: u64 },
    /// The live frames of the node's session are late from `from` to `to`: each cutoff the node
    /// is told so and takes no comparison step through the next tick (OA-NOD-051). The plans of
    /// seeds never make it.
    Late { node: usize, from: u64, to: u64 },
}

/// The runtime the host says is left in a power fault, in seconds: 90 minutes, as the status of
/// `docs/design/POWER_SHED.md` shows it.
pub const POWER_LEFT_S: u32 = 5_400;

/// How long the run is, and how long the feed goes on, when a member hoards summaries: a
/// memory of windows (64 of 5 s, so a hoard of 345 s), and a release of it, a split of 30 s and
/// the time to compare again (`flood_lag_ms`) after.
pub const HOARD_FEED_END_MS: u64 = 480_000;
pub const HOARD_END_MS: u64 = 510_000;

/// Windows a node keeps when the plan has a node that drips summaries: enough that one summary
/// released late makes the others replay far more windows than the replay budget gives a minute.
pub const DRIP_KEEP_WINDOWS: u64 = 40;

/// The end of a lie that goes on to the end of the run.
pub const WHOLE_RUN: u64 = u64::MAX;

fn until(to: u64) -> String {
    if to == WHOLE_RUN {
        "for the whole run".to_string()
    } else {
        format!("to {to} ms")
    }
}

impl Fault {
    /// The node of a lie, and nothing for any other fault.
    pub fn liar(&self) -> Option<usize> {
        match self {
            Self::TwoSummaries { node, .. }
            | Self::ForgedRelay { node, .. }
            | Self::WrongWindowReport { node, .. }
            | Self::PartialReports { node, .. }
            | Self::WithholdClaim { node, .. }
            | Self::Flood { node, .. }
            | Self::InflatedCover { node, .. }
            | Self::DripSummaries { node, .. }
            | Self::Hoard { node, .. } => Some(*node),
            _ => None,
        }
    }
}

impl Fault {
    /// The faults of the host's power and of its frames.
    fn fmt_power(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Power { node, from, to } => {
                write!(f, "battery n{node} from {from} ms {}", until(to))
            }
            Self::Late { node, from, to } => {
                write!(f, "late frames n{node} from {from} ms {}", until(to))
            }
            _ => Ok(()),
        }
    }

    /// The line of a lie of a member.
    fn fmt_lie(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, node, from, to) = match *self {
            Self::TwoSummaries { node, from, to } => ("two summaries", node, from, to),
            Self::ForgedRelay { node, from, to } => ("forged relay", node, from, to),
            Self::WrongWindowReport { node, from, to } => {
                ("report of another window", node, from, to)
            }
            Self::PartialReports { node, from, to } => ("partial reports", node, from, to),
            Self::WithholdClaim { node, from, to } => ("withheld checkpoints", node, from, to),
            Self::Flood { node, from, to } => ("flood", node, from, to),
            Self::InflatedCover { node, from, to } => ("inflated cover", node, from, to),
            Self::DripSummaries { node, from, to } => ("dripped summaries", node, from, to),
            Self::Hoard { node, from, to, .. } => ("hoarded summaries", node, from, to),
            _ => return Ok(()),
        };
        write!(f, "{what} n{node} from {from} ms {}", until(to))
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Loss {
                scope,
                from,
                to,
                permille,
                ..
            } => {
                write!(f, "loss {scope} {from}..{to} ms {permille} per mille")
            }
            Self::Delay {
                scope,
                from,
                to,
                add_ms,
                jitter_ms,
                ..
            } => {
                write!(
                    f,
                    "delay {scope} {from}..{to} ms +{add_ms} ms jitter {jitter_ms} ms"
                )
            }
            Self::Dup {
                scope,
                from,
                to,
                permille,
                ..
            } => {
                write!(
                    f,
                    "duplication {scope} {from}..{to} ms {permille} per mille"
                )
            }
            Self::Reorder {
                scope,
                from,
                to,
                permille,
                extra_ms,
                ..
            } => {
                write!(
                    f,
                    "reordering {scope} {from}..{to} ms {permille} per mille by {extra_ms} ms"
                )
            }
            Self::FeedLoss {
                node,
                from,
                to,
                permille,
                ..
            } => {
                write!(f, "feed loss n{node} {from}..{to} ms {permille} per mille")
            }
            Self::FeedDup {
                node,
                from,
                to,
                permille,
                ..
            } => {
                write!(
                    f,
                    "feed duplication n{node} {from}..{to} ms {permille} per mille"
                )
            }
            Self::FeedDelay {
                node,
                from,
                to,
                add_ms,
            } => {
                write!(f, "feed delay n{node} {from}..{to} ms +{add_ms} ms")
            }
            Self::FeedReorder {
                node,
                from,
                to,
                permille,
                ..
            } => {
                write!(
                    f,
                    "feed reordering n{node} {from}..{to} ms {permille} per mille"
                )
            }
            Self::Partition { side, from, to } => {
                let names: Vec<String> = (0..32)
                    .filter(|i| side & (1 << i) != 0)
                    .map(|i| format!("n{i}"))
                    .collect();
                write!(
                    f,
                    "partition {} from the rest {from}..{to} ms",
                    names.join(",")
                )
            }
            Self::Clock {
                node,
                skew_ms,
                drift_ppm,
            } => {
                write!(f, "clock n{node} skew {skew_ms} ms drift {drift_ppm} ppm")
            }
            Self::SlowDisk {
                node,
                from,
                to,
                latency_ms,
            } => {
                write!(
                    f,
                    "slow disk n{node} {from}..{to} ms sync takes {latency_ms} ms"
                )
            }
            Self::Crash {
                node,
                at,
                down_ms,
                keep_permille,
                torn,
                flip,
                ..
            } => {
                write!(
                    f,
                    "crash n{node} at {at} ms down {down_ms} ms keeps {keep_permille} per mille of unsynced writes torn {torn} flip {flip:?}"
                )
            }
            Self::MemoryFlip {
                node, at, target, ..
            } => write!(f, "memory bit flip n{node} at {at} ms in {target:?}"),
            Self::Equivocate { node, from, to } => write!(f, "equivocate n{node} {from}..{to} ms"),
            Self::Memory { keep, run_ms } => write!(f, "memory {keep} windows run {run_ms} ms"),
            Self::Power { .. } | Self::Late { .. } => self.fmt_power(f),
            Self::Compute { node, from } => write!(f, "compute fault n{node} from {from} ms"),
            Self::Dead { node, at } => write!(f, "dead n{node} from {at} ms for the whole run"),
            Self::TwoSummaries { .. }
            | Self::ForgedRelay { .. }
            | Self::WrongWindowReport { .. }
            | Self::PartialReports { .. }
            | Self::WithholdClaim { .. }
            | Self::Flood { .. }
            | Self::InflatedCover { .. }
            | Self::DripSummaries { .. }
            | Self::Hoard { .. } => self.fmt_lie(f),
        }
    }
}

/// The plan of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per run
pub struct Plan {
    pub seed: u64,
    pub members: usize,
    pub faults: Vec<Fault>,
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "seed {} members {} faults {}",
            self.seed,
            self.members,
            self.faults.len()
        )?;
        for (i, fault) in self.faults.iter().enumerate() {
            writeln!(f, "  [{i}] {fault}")?;
        }
        Ok(())
    }
}

impl Plan {
    /// The plan the seed makes.
    pub fn generate(seed: u64) -> Self {
        let mut rng = Rng::new(seed ^ 0x504c_414e);
        let members = 3 + usize::try_from(rng.below(3)).unwrap_or(0);
        let mut plan = Self {
            seed,
            members,
            faults: Vec::new(),
        };
        for node in 0..members {
            if rng.chance(300) {
                let skew_ms = i64::try_from(rng.range(0, 4_000)).unwrap_or(0) - 2_000;
                let drift_ppm = i64::try_from(rng.range(0, 600)).unwrap_or(0) - 300;
                plan.faults.push(Fault::Clock {
                    node,
                    skew_ms,
                    drift_ppm,
                });
            }
        }
        let count = rng.range(0, 9);
        for _ in 0..count {
            let fault = random_fault(&mut rng, members);
            let mut with = plan.faults.clone();
            with.push(fault);
            if admissible(members, &with) {
                plan.faults = with;
            }
        }
        // Now and then two nodes compute wrong the same way, with two healthy nodes against
        // them: an even split.
        if members >= 4 && rng.chance(80) {
            let a = usize::try_from(rng.below(members as u64)).unwrap_or(0);
            let b = (a + 1 + usize::try_from(rng.below(members as u64 - 1)).unwrap_or(0)) % members;
            let mut with = plan.faults.clone();
            with.push(Fault::Compute { node: a, from: 0 });
            with.push(Fault::Compute { node: b, from: 0 });
            if admissible(members, &with) {
                plan.faults = with;
            }
        }
        // One member that is gone for the whole run.
        if rng.chance(120) {
            let node = usize::try_from(rng.below(members as u64)).unwrap_or(0);
            let mut with = plan.faults.clone();
            with.push(Fault::Dead {
                node,
                at: rng.range(0, 30_000),
            });
            if admissible(members, &with) {
                plan.faults = with;
            }
        }
        // One member that lies, for the whole run or for a stretch of it, in one way or several.
        if rng.chance(250) {
            let taken: Vec<usize> = plan
                .compute_nodes()
                .into_iter()
                .chain(plan.state_flip_nodes())
                .chain(plan.equivocators())
                .chain(plan.disk_flip_nodes())
                .chain(plan.dead_nodes().into_iter().map(|(n, _)| n))
                .collect();
            let free: Vec<usize> = (0..members).filter(|n| !taken.contains(n)).collect();
            let pick = usize::try_from(rng.below((free.len() as u64).max(1))).unwrap_or(0);
            if let Some(node) = free.get(pick).copied() {
                let from = rng.range(0, 30_000);
                let to = if rng.chance(600) {
                    WHOLE_RUN
                } else {
                    from + rng.range(20_000, 90_000)
                };
                let first = rng.below(6);
                let mut with = plan.faults.clone();
                for kind in 0..6u64 {
                    if kind == first || rng.chance(250) {
                        with.push(match kind {
                            0 => Fault::TwoSummaries { node, from, to },
                            1 => Fault::ForgedRelay { node, from, to },
                            2 => Fault::WrongWindowReport { node, from, to },
                            3 => Fault::PartialReports { node, from, to },
                            4 => Fault::WithholdClaim { node, from, to },
                            _ => Fault::Flood { node, from, to },
                        });
                    }
                }
                if admissible(members, &with) {
                    plan.faults = with;
                }
            }
        }
        // A member that makes the others read their log for nothing, or replay their windows
        // again and again: the lie of a member that lies already, or of a free one.
        if rng.chance(120) {
            let liar = plan.liars().first().copied();
            let taken: Vec<usize> = plan
                .compute_nodes()
                .into_iter()
                .chain(plan.state_flip_nodes())
                .chain(plan.equivocators())
                .chain(plan.disk_flip_nodes())
                .chain(plan.dead_nodes().into_iter().map(|(n, _)| n))
                .collect();
            let free: Vec<usize> = (0..members).filter(|n| !taken.contains(n)).collect();
            let pick = usize::try_from(rng.below((free.len() as u64).max(1))).unwrap_or(0);
            let node = liar.or_else(|| free.get(pick).copied());
            let drip = rng.chance(500);
            let from = rng.range(0, 30_000);
            let (from_drip, to_drip) = (rng.range(0, 15_000), rng.range(100_000, STOP_MS));
            let to = if rng.chance(600) {
                WHOLE_RUN
            } else {
                from + rng.range(20_000, 90_000)
            };
            if let Some(node) = node {
                let mut with = plan.faults.clone();
                with.push(if drip {
                    Fault::DripSummaries {
                        node,
                        from: from_drip,
                        to: to_drip,
                    }
                } else {
                    Fault::InflatedCover { node, from, to }
                });
                if admissible(members, &with) {
                    plan.faults = with;
                }
            }
        }
        plan.add_cut_off(&mut rng);
        plan.add_cut_from_wrong(&mut rng);
        plan
    }

    /// A member that gives two summaries while one node of odd number, which it gives the other
    /// of the two, is cut off from the healthy nodes for longer than their memory (the liar
    /// reaches all of them): each side holds one of the two summaries of every window, and when
    /// the cut-off heals the windows older than memory are held differently, with the same
    /// members, unless something finds them.
    fn add_cut_off(&mut self, rng: &mut Rng) {
        let members = self.members;
        let plan = self;
        let taken: Vec<usize> = plan
            .compute_nodes()
            .into_iter()
            .chain(plan.state_flip_nodes())
            .chain(plan.equivocators())
            .chain(plan.disk_flip_nodes())
            .chain(plan.dead_nodes().into_iter().map(|(n, _)| n))
            .collect();
        if members >= 4 && rng.chance(150) {
            let free: Vec<usize> = (0..members).filter(|n| !taken.contains(n)).collect();
            let pick = usize::try_from(rng.below((free.len() as u64).max(1))).unwrap_or(0);
            let liar = plan
                .liars()
                .first()
                .copied()
                .or_else(|| free.get(pick).copied());
            let cut = rng.range(10_000, 40_000);
            let end = (cut + rng.range(45_000, 75_000)).min(STOP_MS);
            let two_from = rng.range(0, cut);
            let two_to = if rng.chance(500) {
                WHOLE_RUN
            } else {
                end + 10_000
            };
            let victim = [1usize, 3]
                .into_iter()
                .find(|v| Some(*v) != liar && !taken.contains(v) && *v < members);
            if let (Some(liar), Some(victim)) = (liar, victim) {
                let mut with = plan.faults.clone();
                for other in (0..members).filter(|n| *n != liar && *n != victim) {
                    with.push(Fault::Loss {
                        scope: Scope::Pair(victim, other),
                        from: cut,
                        to: end,
                        permille: 1_000,
                        salt: rng.next_u64(),
                    });
                }
                with.push(Fault::TwoSummaries {
                    node: liar,
                    from: two_from,
                    to: two_to,
                });
                if admissible(members, &with) {
                    plan.faults = with;
                }
            }
        }
    }

    /// A node that is not corrupted is cut off, for a stretch, from the member that computes
    /// wrong (or from every other node): it sees the wrong member's claims only as the others
    /// pass them on, or not at all, and must not name from the ones it sees (a naming that waited
    /// for a member that is only unreachable, or for none, is the fault this finds).
    fn add_cut_from_wrong(&mut self, rng: &mut Rng) {
        let members = self.members;
        let wrong: Vec<usize> = self
            .compute_nodes()
            .into_iter()
            .chain(self.state_flip_nodes())
            .collect();
        let taken: Vec<usize> = wrong
            .iter()
            .copied()
            .chain(self.equivocators())
            .chain(self.disk_flip_nodes())
            .chain(self.dead_nodes().into_iter().map(|(n, _)| n))
            .chain(self.liars())
            .collect();
        if members < 4 || wrong.is_empty() || !rng.chance(250) {
            return;
        }
        let free: Vec<usize> = (0..members).filter(|n| !taken.contains(n)).collect();
        let pick = usize::try_from(rng.below((free.len() as u64).max(1))).unwrap_or(0);
        let Some(victim) = free.get(pick).copied() else {
            return;
        };
        let from = rng.range(10_000, 40_000);
        let to = (from + rng.range(40_000, 75_000)).min(STOP_MS);
        let whole = rng.chance(300);
        let mut with = self.faults.clone();
        for other in (0..members).filter(|n| *n != victim && (whole || wrong.contains(n))) {
            with.push(Fault::Loss {
                scope: Scope::Pair(victim, other),
                from,
                to,
                permille: 1_000,
                salt: rng.next_u64(),
            });
        }
        if admissible(members, &with) {
            self.faults = with;
        }
    }

    /// Windows of snapshots, reports and summaries a node keeps in this run: the scenario's, and
    /// more when a member drips summaries.
    pub fn keep_windows(&self, scenario: u64) -> u64 {
        if let Some(keep) = self.faults.iter().find_map(|f| match f {
            Fault::Memory { keep, .. } => Some(*keep),
            _ => None,
        }) {
            keep
        } else if self.faults.iter().any(|f| matches!(f, Fault::Hoard { .. })) {
            scenario.max(KEEP_WINDOWS)
        } else if self
            .faults
            .iter()
            .any(|f| matches!(f, Fault::DripSummaries { .. }))
        {
            scenario.max(DRIP_KEEP_WINDOWS)
        } else {
            scenario
        }
    }

    /// Where the run ends and where the feed gives its last cutoff, in virtual ms.
    pub fn end_ms(&self) -> (u64, u64) {
        if let Some(run_ms) = self.faults.iter().find_map(|f| match f {
            Fault::Memory { run_ms, .. } => Some(*run_ms),
            _ => None,
        }) {
            (run_ms, run_ms.saturating_sub(30_000))
        } else if self.faults.iter().any(|f| matches!(f, Fault::Hoard { .. })) {
            (HOARD_END_MS, HOARD_FEED_END_MS)
        } else {
            (END_MS, FEED_END_MS)
        }
    }

    /// Whether the faults keep enough nodes honest for the checks to mean something.
    pub fn admissible(&self) -> bool {
        admissible(self.members, &self.faults)
    }

    /// The plan without the faults at these places.
    pub fn without(&self, dropped: &[usize]) -> Self {
        Self {
            seed: self.seed,
            members: self.members,
            faults: self
                .faults
                .iter()
                .enumerate()
                .filter(|(i, _)| !dropped.contains(i))
                .map(|(_, f)| *f)
                .collect(),
        }
    }

    /// The nodes the plan makes compute wrong from the start of a cycle on every cycle.
    pub fn compute_nodes(&self) -> Vec<usize> {
        self.nodes(|f| match f {
            Fault::Compute { node, .. } => Some(*node),
            _ => None,
        })
    }

    /// The nodes with a bit flip in the engine's memory.
    pub fn state_flip_nodes(&self) -> Vec<usize> {
        self.nodes(|f| match f {
            Fault::MemoryFlip {
                node,
                target: Target::State,
                ..
            } => Some(*node),
            _ => None,
        })
    }

    pub fn equivocators(&self) -> Vec<usize> {
        self.nodes(|f| match f {
            Fault::Equivocate { node, .. } => Some(*node),
            _ => None,
        })
    }

    /// The nodes that lie about what they hold or say (not those that only equivocate on a
    /// checkpoint, see `equivocators`).
    pub fn liars(&self) -> Vec<usize> {
        self.nodes(|f| f.liar())
    }

    /// The nodes whose lies can void them: two summaries of a window, or a report of another.
    pub fn summary_liars(&self) -> Vec<usize> {
        self.nodes(|f| match f {
            Fault::TwoSummaries { node, .. }
            | Fault::WrongWindowReport { node, .. }
            | Fault::DripSummaries { node, .. }
            | Fault::Hoard {
                node, two: true, ..
            } => Some(*node),
            Fault::Flood { node, .. } => Some(*node),
            _ => None,
        })
    }

    /// The nodes that stop for good, with the time they stop.
    pub fn dead_nodes(&self) -> Vec<(usize, u64)> {
        self.faults
            .iter()
            .filter_map(|f| match f {
                Fault::Dead { node, at } => Some((*node, *at)),
                _ => None,
            })
            .collect()
    }

    /// The nodes the plan puts on battery and takes back (with the span), and, apart, those it
    /// leaves on battery to the end of the run (with the time they go on it).
    pub fn battery_spans(&self) -> Vec<(usize, u64, u64)> {
        self.faults
            .iter()
            .filter_map(|f| match f {
                Fault::Power { node, from, to } => Some((*node, *from, *to)),
                _ => None,
            })
            .collect()
    }

    /// The spans in which each node's frames are late: the node, from and to.
    pub fn late_spans(&self) -> Vec<(usize, u64, u64)> {
        self.faults
            .iter()
            .filter_map(|f| match f {
                Fault::Late { node, from, to } => Some((*node, *from, *to)),
                _ => None,
            })
            .collect()
    }

    /// The nodes that stay on battery to the end of the run, with the time they go on it: to the
    /// others they are a member that has said nothing since.
    pub fn battery_to_end(&self) -> Vec<(usize, u64)> {
        self.battery_spans()
            .into_iter()
            .filter(|(_, _, to)| *to == WHOLE_RUN)
            .map(|(node, from, _)| (node, from))
            .collect()
    }

    /// Whether the node is on battery at virtual time `t`.
    pub fn on_battery(&self, node: usize, t: u64) -> bool {
        self.battery_spans()
            .iter()
            .any(|(n, from, to)| *n == node && t >= *from && t < *to)
    }

    /// Whether the node's frames are late at virtual time `t`.
    pub fn frames_late(&self, node: usize, t: u64) -> bool {
        self.faults.iter().any(|f| {
            matches!(f, Fault::Late { node: n, from, to } if *n == node && t >= *from && t < *to)
        })
    }

    /// The plan with `fault` added at the end.
    #[must_use]
    pub fn with(mut self, fault: Fault) -> Self {
        self.faults.push(fault);
        self
    }

    /// The nodes with a crash that damages the disk.
    pub fn disk_flip_nodes(&self) -> Vec<usize> {
        self.nodes(|f| match f {
            Fault::Crash { node, flip, .. } if *flip != Flip::None => Some(*node),
            _ => None,
        })
    }

    fn nodes(&self, pick: impl Fn(&Fault) -> Option<usize>) -> Vec<usize> {
        let mut nodes: Vec<usize> = self.faults.iter().filter_map(pick).collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    }

    /// The clock of a node: skew and drift.
    pub fn clock_of(&self, node: usize) -> (i64, i64) {
        self.faults
            .iter()
            .find_map(|f| match f {
                Fault::Clock {
                    node: n,
                    skew_ms,
                    drift_ppm,
                } if *n == node => Some((*skew_ms, *drift_ppm)),
                _ => None,
            })
            .unwrap_or((0, 0))
    }
}

fn span(rng: &mut Rng, lo: u64, shortest: u64, longest: u64) -> (u64, u64) {
    let from = rng.range(lo, STOP_MS - shortest);
    let to = (from + rng.range(shortest, longest)).min(STOP_MS);
    (from, to)
}

fn random_scope(rng: &mut Rng, members: usize) -> Scope {
    let m = u64::try_from(members).unwrap_or(3);
    match rng.below(3) {
        0 => Scope::All,
        1 => {
            let a = usize::try_from(rng.below(m)).unwrap_or(0);
            let b = (a + 1 + usize::try_from(rng.below(m - 1)).unwrap_or(0)) % members;
            Scope::Pair(a, b)
        }
        _ => Scope::Node(usize::try_from(rng.below(m)).unwrap_or(0)),
    }
}

fn random_fault(rng: &mut Rng, members: usize) -> Fault {
    let m = u64::try_from(members).unwrap_or(3);
    let node = usize::try_from(rng.below(m)).unwrap_or(0);
    let salt = rng.next_u64();
    let (from, to) = span(rng, FIRST_FAULT_MS, 5_000, 40_000);
    let permille = u16::try_from(rng.range(50, 500)).unwrap_or(100);
    match rng.below(16) {
        0 => Fault::Loss {
            scope: random_scope(rng, members),
            from,
            to,
            permille,
            salt,
        },
        1 => Fault::Delay {
            scope: random_scope(rng, members),
            from,
            to,
            add_ms: u32::try_from(rng.range(50, 3_000)).unwrap_or(100),
            jitter_ms: u32::try_from(rng.range(0, 500)).unwrap_or(0),
            salt,
        },
        2 => Fault::Dup {
            scope: random_scope(rng, members),
            from,
            to,
            permille,
            salt,
        },
        3 => Fault::Reorder {
            scope: random_scope(rng, members),
            from,
            to,
            permille,
            extra_ms: u32::try_from(rng.range(100, 2_500)).unwrap_or(500),
            salt,
        },
        4 => Fault::FeedLoss {
            node,
            from,
            to,
            permille,
            salt,
        },
        5 => Fault::FeedDup {
            node,
            from,
            to,
            permille,
            salt,
        },
        6 => Fault::FeedDelay {
            node,
            from,
            to,
            add_ms: u32::try_from(rng.range(200, 9_000)).unwrap_or(500),
        },
        7 => Fault::FeedReorder {
            node,
            from,
            to,
            permille,
            salt,
        },
        8 => {
            let full = (1u32 << members) - 1;
            let side = 1 + u32::try_from(rng.below(u64::from(full) - 1)).unwrap_or(0);
            Fault::Partition { side, from, to }
        }
        9 => Fault::SlowDisk {
            node,
            from,
            to,
            latency_ms: u32::try_from(rng.range(100, 1_500)).unwrap_or(500),
        },
        10 | 11 => {
            // Half the crashes come just after a window closes, when a checkpoint is made and
            // its sync is still under way.
            let at = if rng.chance(500) {
                5_000 * rng.range(4, 19) + rng.range(20, 220)
            } else {
                rng.range(15_000, 100_000)
            };
            let down_ms = rng.range(2_000, (STOP_MS - at).min(20_000));
            let flip = match rng.below(6) {
                0 => Flip::Log,
                1 => Flip::Marks,
                _ => Flip::None,
            };
            Fault::Crash {
                node,
                at,
                down_ms,
                keep_permille: u16::try_from(rng.range(0, 1000)).unwrap_or(500),
                torn: rng.chance(500),
                flip,
                salt,
            }
        }
        12 | 15 => Fault::MemoryFlip {
            node,
            at: rng.range(15_000, 100_000),
            target: if rng.chance(500) {
                Target::State
            } else {
                Target::Report
            },
            pick: salt,
        },
        13 => Fault::Equivocate { node, from, to },
        _ => Fault::Compute {
            node,
            from: rng.range(0, 60_000),
        },
    }
}

/// The members that are not computing wrong and that can be off the list a majority is counted
/// of: one whose log a crash or a flipped bit can damage, which the authority then takes off the
/// list, and one that lies, which can be void for a window. A member that is only silent (dead,
/// cut off, on the smaller side of a partition) stays on the list and counts in it.
fn off_list_members(plan: &Plan, lying: &[usize], compute: &[usize]) -> Vec<usize> {
    let mut off: Vec<usize> = plan
        .faults
        .iter()
        .filter_map(|fault| match *fault {
            Fault::Crash { node, .. } => Some(node),
            _ => None,
        })
        .collect();
    off.extend(plan.disk_flip_nodes());
    off.extend(lying);
    off.retain(|n| !compute.contains(n));
    off.sort_unstable();
    off.dedup();
    off
}

/// Whether a plan keeps enough nodes honest for the checks to mean something: at least two
/// nodes the plan does not corrupt, at most one member that lies (an equivocator is one), one memory flip of the state, one
/// damaging crash and two compute faults, and no two crashes of a node that overlap.
fn admissible(members: usize, faults: &[Fault]) -> bool {
    let plan = Plan {
        seed: 0,
        members,
        faults: faults.to_vec(),
    };
    let (compute, flips, equivocators, disk) = (
        plan.compute_nodes(),
        plan.state_flip_nodes(),
        plan.equivocators(),
        plan.disk_flip_nodes(),
    );
    let liars = plan.liars();
    let mut lying: Vec<usize> = [liars.clone(), equivocators.clone()].concat();
    lying.sort_unstable();
    lying.dedup();
    let mut bad: Vec<usize> = [
        compute.clone(),
        flips.clone(),
        equivocators.clone(),
        disk.clone(),
        liars.clone(),
    ]
    .concat();
    bad.sort_unstable();
    bad.dedup();
    let count = |f: fn(&Fault) -> bool| faults.iter().filter(|x| f(x)).count();
    let crashes_overlap = faults.iter().enumerate().any(|(i, a)| {
        faults.iter().skip(i + 1).any(|b| match (a, b) {
            (
                Fault::Crash {
                    node: n1,
                    at: a1,
                    down_ms: d1,
                    ..
                },
                Fault::Crash {
                    node: n2,
                    at: a2,
                    down_ms: d2,
                    ..
                },
            ) => n1 == n2 && *a1 < a2 + d2 + 10_000 && *a2 < a1 + d1 + 10_000,
            _ => false,
        })
    });
    let dead: Vec<usize> = plan.dead_nodes().iter().map(|(n, _)| *n).collect();
    let touched_dead = faults.iter().any(|f| match f {
        Fault::Crash { node, .. } | Fault::MemoryFlip { node, .. } => dead.contains(node),
        _ => false,
    });
    let mut gone = bad.clone();
    gone.extend(&dead);
    gone.sort_unstable();
    gone.dedup();
    // More than half of the list computing wrong the same way would be the majority, and the
    // honest ones would be named: the plan makes at most half of the members compute wrong, and
    // at most half of those that are left when each member that can be off the list is off it.
    let off = off_list_members(&plan, &lying, &compute);
    compute.len() * 2 <= members - off.len().min(members)
        && members - gone.len().min(members) >= 2
        && dead.len() <= 1
        && lying.len() <= 1
        && !liars.iter().any(|l| {
            compute.contains(l) || flips.contains(l) || disk.contains(l) || dead.contains(l)
        })
        && !touched_dead
        && compute.len() <= 2
        && count(|f| matches!(f, Fault::Equivocate { .. })) <= 1
        && count(|f| {
            matches!(
                f,
                Fault::MemoryFlip {
                    target: Target::State,
                    ..
                }
            )
        }) <= 1
        && count(|f| {
            matches!(
                f,
                Fault::MemoryFlip {
                    target: Target::Report,
                    ..
                }
            )
        }) <= 4
        && disk.len() <= 1
        && count(|f| matches!(f, Fault::Compute { .. })) <= 2
        && !crashes_overlap
}

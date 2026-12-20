//! Comparing checkpoints (core, pure): the fault classes of section 6 of docs/NODE_NETWORK.md,
//! which checkpoint is agreed, whether a snapshot may be accepted, and the count of matches a
//! rebuilt node must make in shadow before it is trusted.

use crate::core::merkle::Hash;
use crate::core::note::CheckpointBody;

/// Peers that must hold the same checkpoint for it to be agreed (section 6a: "at least two
/// peers, agreeing with each other"). A node never agrees with itself alone.
pub const AGREEING_PEERS: usize = 2;

/// Consecutive agreeing checkpoints before a rebuilt node is trusted: 12 windows of 5 s, which
/// is 60 s, the tracker's drop time. After that time every track the node holds was fed, or
/// dropped, wholly since the snapshot it began from, so a fault in the snapshot cannot hide in
/// an old track. Ours, to be revised by the fault-injection run of section 11.
pub const SHADOW_MATCHES: u32 = 12;

/// What two checkpoints of one window say about each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per comparison
pub enum Verdict {
    Agree,
    /// The inputs differ (or the record's history does): a loss, a delay past the window or a
    /// feed problem. The node fetches what it missed.
    DataPath,
    /// The same inputs and a different picture: hardware, memory or an install.
    Compute,
    /// Not the same window or origin-independent shape; nothing to say.
    Unaligned,
}

/// Classifies checkpoint `a` against `b`. The input hash decides the class, as section 6 says;
/// the record's size and root are part of it, so a difference in an earlier window is found too.
pub fn compare(a: &CheckpointBody, b: &CheckpointBody) -> Verdict {
    if a.window.number != b.window.number {
        return Verdict::Unaligned;
    }
    if a.inputs != b.inputs || a.size != b.size || a.root != b.root || a.window != b.window {
        return Verdict::DataPath;
    }
    if a.state != b.state {
        return Verdict::Compute;
    }
    Verdict::Agree
}

fn same_claim(a: &CheckpointBody, b: &CheckpointBody) -> bool {
    a.window == b.window
        && a.size == b.size
        && a.root == b.root
        && a.inputs == b.inputs
        && a.state == b.state
}

/// What the checkpoints several peers gave for one window add up to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per window
pub enum Agreement {
    /// One claim is held by [`AGREEING_PEERS`] peers or more and no other claim is; the index is
    /// the first place in the set where that claim stands.
    Agreed(usize),
    /// Two different claims are each held by [`AGREEING_PEERS`] peers or more. Count cannot
    /// decide; the nodes replay (section 6) and no node rebuilds from either side meanwhile.
    Split,
    /// No claim has [`AGREEING_PEERS`] peers behind it yet.
    None,
}

/// Which claim of `set` is agreed. Peers are counted by origin: one origin listed twice is one
/// peer, and an origin that gives two different claims for the window is counted for neither (it
/// has contradicted itself). A claim is agreed when [`AGREEING_PEERS`] origins hold it; when two
/// different claims each reach that, the answer is [`Agreement::Split`], whatever the order of
/// `set`. Each peer gives one checkpoint of one window.
///
/// Two peers are enough here because the answer is only which record a node is rebuilt from, and
/// the snapshot is then checked against that claim and shadowed for [`SHADOW_MATCHES`] windows;
/// it is not a charge against a member. Naming a member for a compute fault asks for more than
/// half of the member list, [`majority_checkpoint`].
pub fn agreed_checkpoint(set: &[CheckpointBody]) -> Agreement {
    let contradicts = |body: &CheckpointBody| {
        set.iter()
            .any(|other| other.origin == body.origin && !same_claim(body, other))
    };
    let mut agreed: Option<usize> = None;
    let mut counted: Vec<&CheckpointBody> = Vec::new();
    for (index, body) in set.iter().enumerate() {
        if counted.iter().any(|seen| same_claim(seen, body)) {
            continue;
        }
        counted.push(body);
        let mut origins: Vec<&str> = Vec::new();
        for other in set {
            if same_claim(body, other)
                && !contradicts(other)
                && !origins.contains(&other.origin.as_str())
            {
                origins.push(other.origin.as_str());
            }
        }
        if origins.len() >= AGREEING_PEERS {
            if agreed.is_some() {
                return Agreement::Split;
            }
            agreed = Some(index);
        }
    }
    agreed.map_or(Agreement::None, Agreement::Agreed)
}

/// What the claims of one window, all of the same inputs, add up to when the answer is a
/// majority of the member list and not the word of two peers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per window
pub enum Majority {
    /// One claim is held by more than half of the members; the index is the first place in the
    /// set where that claim stands. Every member holding another claim is at fault.
    Decided(usize),
    /// Two different claims are each held by [`AGREEING_PEERS`] members or more, and neither has
    /// more than half: nobody is named, and the nodes replay.
    Split,
    /// Two different claims are held and neither has more than half: nobody is named yet.
    Disagree,
    /// No two claims differ, and no claim has more than half of the members behind it yet.
    Same,
}

/// Which claim of `set` more than half of `members` hold. The members are those the window has
/// that no proof is held against, the ones not heard from counted among them whatever the time:
/// a claim that comes later can only add holders, so a claim decided stays decided and a node
/// named for it is never unnamed, and a member is named only when more than half of the members
/// make the same other result. Origins are counted as in [`agreed_checkpoint`]: one origin listed
/// twice is one member, and an origin that gives two different claims is counted for neither.
///
/// This differs from [`agreed_checkpoint`], which agrees a claim on two peers and is used to
/// rebuild a node from a peer's snapshot, where two peers of the list that agree are the most a
/// node can ask for and the claim is checked against the record it comes with; naming a member
/// for a fault is a charge, and two of five that agree are not enough for one.
pub fn majority_checkpoint(set: &[CheckpointBody], members: usize) -> Majority {
    let contradicts = |body: &CheckpointBody| {
        set.iter()
            .any(|other| other.origin == body.origin && !same_claim(body, other))
    };
    let mut claims: Vec<(usize, usize)> = Vec::new();
    let mut seen: Vec<&CheckpointBody> = Vec::new();
    for (index, body) in set.iter().enumerate() {
        if seen.iter().any(|s| same_claim(s, body)) {
            continue;
        }
        seen.push(body);
        let mut origins: Vec<&str> = Vec::new();
        for other in set {
            if same_claim(body, other)
                && !contradicts(other)
                && !origins.contains(&other.origin.as_str())
            {
                origins.push(other.origin.as_str());
            }
        }
        claims.push((index, origins.len()));
    }
    if let Some((index, _)) = claims.iter().find(|(_, holders)| holders * 2 > members) {
        return Majority::Decided(*index);
    }
    let held: Vec<&(usize, usize)> = claims.iter().filter(|(_, h)| *h > 0).collect();
    if held.len() < 2 {
        return Majority::Same;
    }
    if held.iter().filter(|(_, h)| *h >= AGREEING_PEERS).count() >= 2 {
        Majority::Split
    } else {
        Majority::Disagree
    }
}

/// What a snapshot says it is: the window and record position it was taken at and the hashes it
/// carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per snapshot
pub struct SnapshotClaim {
    pub window: u64,
    /// Records the snapshot covers: the tree size it was taken at.
    pub size: u64,
    /// The root of the record over those records.
    pub root: Hash,
    /// The picture hash at that position.
    pub picture: Hash,
}

/// Why a snapshot is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: error value on the refusal path
pub enum SnapshotRefusal {
    Window,
    Size,
    Root,
    Picture,
}

/// Accepts a snapshot only if its position and hashes are those of the agreed checkpoint.
pub fn check_snapshot(
    claim: &SnapshotClaim,
    agreed: &CheckpointBody,
) -> Result<(), SnapshotRefusal> {
    if claim.window != agreed.window.number {
        return Err(SnapshotRefusal::Window);
    }
    if claim.size != agreed.size {
        return Err(SnapshotRefusal::Size);
    }
    if claim.root != agreed.root {
        return Err(SnapshotRefusal::Root);
    }
    if claim.picture != agreed.state {
        return Err(SnapshotRefusal::Picture);
    }
    Ok(())
}

/// The count of a rebuilt node in shadow: it serves no position until it has matched
/// `required` checkpoints in a row; any other result starts the count again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per rebuilt node
pub struct Shadow {
    matched: u32,
    required: u32,
}

impl Shadow {
    pub const fn new(required: u32) -> Self {
        Self {
            matched: 0,
            required,
        }
    }

    pub fn observe(&mut self, verdict: Verdict) {
        self.matched = if verdict == Verdict::Agree {
            self.matched.saturating_add(1)
        } else {
            0
        };
    }

    pub const fn matched(&self) -> u32 {
        self.matched
    }

    pub const fn trusted(&self) -> bool {
        self.matched >= self.required
    }
}

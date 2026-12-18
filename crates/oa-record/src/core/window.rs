//! Comparison windows and the hashes a checkpoint carries (core, pure).
//!
//! A window is a fixed span of receipt time, so two nodes cut their records into the same windows
//! whatever each has received, and a record one node lacks does not move the boundary of the
//! next window.

use crate::core::merkle::Hash;
use oa_sha256::core::sha256::Sha256;

/// The length of a comparison window: 5 seconds in nanoseconds. Section 4 of
/// docs/NODE_NETWORK.md has a checkpoint "every few seconds"; the receipt cutoff of a session is
/// one second, so a window holds five cutoffs, and the 60 s tracker drop time is twelve windows
/// (see [`crate::SHADOW_MATCHES`]).
pub const WINDOW_NS: i64 = 5_000_000_000;

const INPUTS_DOMAIN: &[u8] = b"openatca.node.window-inputs.v1\0";
const PICTURE_DOMAIN: &[u8] = b"openatca.node.picture.v1\0";

/// The window a receipt time falls in; none for a time before the epoch.
pub fn window_number(receipt_ns: i64) -> Option<u64> {
    u64::try_from(i64::div_euclid(receipt_ns, WINDOW_NS)).ok()
}

fn feed(hasher: &mut Sha256, bytes: &[u8]) {
    // The hash fails only past its message bound (2^61 bytes), which no window reaches.
    let _ = hasher.update(bytes);
}

/// The running hash of the inputs of one window: the hash of every leaf hash in order, so it
/// is bound to what was consumed and to its order, and holds constant memory.
// A7.2: cold struct, size guard waived: one per node
#[derive(Clone)]
pub struct InputHasher {
    hasher: Sha256,
    count: u64,
}

impl Default for InputHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl InputHasher {
    pub fn new() -> Self {
        let mut hasher = Sha256::new();
        feed(&mut hasher, INPUTS_DOMAIN);
        Self { hasher, count: 0 }
    }

    /// Adds the next leaf hash.
    pub fn add(&mut self, leaf: &Hash) {
        feed(&mut self.hasher, leaf);
        self.count = self.count.saturating_add(1);
    }

    /// Leaves added.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The hash of the window; the hasher starts again.
    pub fn finish(&mut self) -> Hash {
        let done = std::mem::take(self);
        done.hasher.finalize()
    }
}

/// The picture hash: one digest over the digests the engine reports for a frame (frame, pixels,
/// state, alerts and entry chain), so a difference in any of them is a difference in the picture.
pub fn picture_hash(parts: &[Hash]) -> Hash {
    let mut hasher = Sha256::new();
    feed(&mut hasher, PICTURE_DOMAIN);
    for part in parts {
        feed(&mut hasher, part);
    }
    hasher.finalize()
}

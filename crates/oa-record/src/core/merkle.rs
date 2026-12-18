//! The append-only Merkle tree of RFC 9162 section 2.1 (core, pure): leaf hash `SHA-256(0x00 ||
//! data)`, node hash `SHA-256(0x01 || left || right)`, the empty tree's root `SHA-256("")`, the
//! left subtree of an n-leaf tree holding the largest power of two below n leaves. Inclusion and
//! consistency proofs are made by the algorithms of sections 2.1.3.1 and 2.1.4.1 and checked by
//! those of 2.1.3.2 and 2.1.4.2.
//!
//! The tree is bounded. It holds the hash of each leaf (32 bytes), in a vector whose capacity is
//! fixed when the tree is made and never grows, plus the roots of the perfect subtrees that end
//! its last leaf (at most one per level), so an append is a few hashes and no allocation and the
//! root at the current size is read from those roots. A proof or a root at an earlier size is
//! recomputed from the leaves: work linear in the size asked for, once per proof.

use oa_sha256::core::sha256::{sha256, Sha256};
use std::fmt;

/// A 32-byte SHA-256 hash.
pub type Hash = [u8; 32];

/// Base-2 logarithm of [`MAX_LEAVES`].
pub const LOG2_MAX_LEAVES: u32 = 24;
/// The most leaves one tree holds: 2^24 = 16,777,216, the most records the input log's own
/// bound allows a log (`MAX_RECORDS` of `oa-regional-session::input_log_file`), so a record never
/// holds an input the log cannot. At 32 bytes a leaf the largest tree is 512 MiB; a node sets
/// the capacity of each tree it makes from the length of the run it records, which for a day of
/// one cutoff a second is about a tenth of a million leaves.
pub const MAX_LEAVES: u64 = 1 << LOG2_MAX_LEAVES;
/// The most hashes a proof holds: one per tree level, which is [`LOG2_MAX_LEAVES`], and one more
/// for a consistency proof (the root of the older tree when it is not a perfect subtree of the
/// newer).
pub const MAX_PROOF_HASHES: usize = LOG2_MAX_LEAVES as usize + 1;
/// Perfect-subtree roots kept for the root: one per bit of a size up to [`MAX_LEAVES`].
const PEAK_SLOTS: usize = LOG2_MAX_LEAVES as usize + 1;

const LEAF_PREFIX: u8 = 0x00;
const NODE_PREFIX: u8 = 0x01;

/// What the tree refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: error value on the refusal path
pub enum MerkleError {
    /// The tree holds as many leaves as its capacity; counted and published by the caller, never
    /// a reallocation or a silent drop (RULESET C2).
    Full,
    /// A capacity above [`MAX_LEAVES`].
    CapacityTooLarge,
    /// A leaf index at or past the size.
    IndexOutOfRange,
    /// A size of zero where a proof needs a leaf, or past the tree.
    SizeOutOfRange,
    /// A proof grew past [`MAX_PROOF_HASHES`]; no tree within [`MAX_LEAVES`] makes one.
    ProofTooLong,
}

impl fmt::Display for MerkleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "the record is at its capacity",
            Self::CapacityTooLarge => "capacity above MAX_LEAVES",
            Self::IndexOutOfRange => "leaf index past the size",
            Self::SizeOutOfRange => "tree size out of range",
            Self::ProofTooLong => "proof longer than MAX_PROOF_HASHES",
        })
    }
}

impl std::error::Error for MerkleError {}

fn hash_parts(prefix: u8, parts: &[&[u8]]) -> Hash {
    let mut hasher = Sha256::new();
    // The hash fails only past its message bound (2^61 bytes), which no leaf or node reaches.
    let _ = hasher.update(&[prefix]);
    for part in parts {
        let _ = hasher.update(part);
    }
    hasher.finalize()
}

/// The root of the empty tree: SHA-256 of the empty string.
pub fn empty_root() -> Hash {
    sha256(&[])
}

/// The hash of a leaf holding `data`.
pub fn leaf_hash(data: &[u8]) -> Hash {
    hash_parts(LEAF_PREFIX, &[data])
}

/// The hash of a leaf whose data is the concatenation of `parts`, without joining them.
pub fn leaf_hash_parts(parts: &[&[u8]]) -> Hash {
    hash_parts(LEAF_PREFIX, parts)
}

/// The hash of an interior node over `left` and `right`.
pub fn node_hash(left: &Hash, right: &Hash) -> Hash {
    hash_parts(NODE_PREFIX, &[left, right])
}

/// The largest power of two strictly below `n`, for `n` of 2 or more (RFC 9162 section 2.1.1).
fn split(n: usize) -> usize {
    let below = n.saturating_sub(1).max(1);
    // `below` is at least 1, so its highest set bit is a valid shift of a 64-bit word.
    1usize << (63 - u64::try_from(below).unwrap_or(1).leading_zeros())
}

fn len_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// A proof: the hashes of a path or a consistency proof, in the order of the RFC, held inline.
// A7.2: cold struct, size guard waived: one per proof asked for
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof {
    len: usize,
    hashes: [Hash; MAX_PROOF_HASHES],
}

impl Default for Proof {
    fn default() -> Self {
        Self::new()
    }
}

impl Proof {
    pub const fn new() -> Self {
        Self {
            len: 0,
            hashes: [[0; 32]; MAX_PROOF_HASHES],
        }
    }

    fn push(&mut self, hash: Hash) -> Result<(), MerkleError> {
        let slot = self
            .hashes
            .get_mut(self.len)
            .ok_or(MerkleError::ProofTooLong)?;
        *slot = hash;
        self.len += 1;
        Ok(())
    }

    /// The hashes, first to last.
    pub fn hashes(&self) -> &[Hash] {
        self.hashes.get(..self.len).unwrap_or(&[])
    }
}

/// The record's tree. Capacity is fixed at construction; see the module text.
// A7.2: cold struct, size guard waived: one per node
#[derive(Clone, Debug)]
pub struct MerkleTree {
    leaves: Vec<Hash>,
    capacity: usize,
    /// `peaks[level]` is the root of the perfect subtree of 2^level leaves that ends the last
    /// leaf, present when bit `level` of the size is set.
    peaks: [Hash; PEAK_SLOTS],
}

impl MerkleTree {
    /// An empty tree that will hold at most `capacity` leaves, reserved now.
    pub fn new(capacity: u64) -> Result<Self, MerkleError> {
        if capacity > MAX_LEAVES {
            return Err(MerkleError::CapacityTooLarge);
        }
        let capacity = usize::try_from(capacity).map_err(|_| MerkleError::CapacityTooLarge)?;
        Ok(Self {
            leaves: Vec::with_capacity(capacity),
            capacity,
            peaks: [[0; 32]; PEAK_SLOTS],
        })
    }

    /// A tree over leaves already hashed, such as the prefix a snapshot carries.
    pub fn from_leaf_hashes(leaves: &[Hash], capacity: u64) -> Result<Self, MerkleError> {
        let mut tree = Self::new(capacity)?;
        for leaf in leaves {
            tree.append(*leaf)?;
        }
        Ok(tree)
    }

    /// Leaves held.
    pub fn size(&self) -> u64 {
        len_u64(self.leaves.len())
    }

    /// Leaves it may hold.
    pub fn capacity(&self) -> u64 {
        len_u64(self.capacity)
    }

    /// The hash of leaf `index`.
    pub fn leaf(&self, index: u64) -> Option<Hash> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.leaves.get(i))
            .copied()
    }

    /// The hashes of leaves `from` up to but not including `to`; empty when the range is not
    /// inside the tree.
    pub fn leaves(&self, from: u64, to: u64) -> &[Hash] {
        let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) else {
            return &[];
        };
        self.leaves.get(from..to).unwrap_or(&[])
    }

    /// Appends the hash of one leaf and returns its index. No allocation: the vector was
    /// reserved at its capacity.
    pub fn append(&mut self, leaf: Hash) -> Result<u64, MerkleError> {
        if self.leaves.len() >= self.capacity {
            return Err(MerkleError::Full);
        }
        let index = self.size();
        let mut carry = leaf;
        let mut level = 0usize;
        let mut bits = index;
        while bits & 1 == 1 {
            let left = self.peaks.get(level).ok_or(MerkleError::Full)?;
            carry = node_hash(left, &carry);
            bits >>= 1;
            level += 1;
        }
        let slot = self.peaks.get_mut(level).ok_or(MerkleError::Full)?;
        *slot = carry;
        self.leaves.push(leaf);
        Ok(index)
    }

    /// The root at the current size, from the kept subtree roots.
    pub fn root(&self) -> Hash {
        let size = self.size();
        if size == 0 {
            return empty_root();
        }
        let mut acc: Option<Hash> = None;
        for (level, peak) in self.peaks.iter().enumerate() {
            if (size >> level) & 1 == 1 {
                acc = Some(match acc {
                    None => *peak,
                    Some(right) => node_hash(peak, &right),
                });
            }
        }
        acc.unwrap_or_else(empty_root)
    }

    /// The root the tree had when it held `size` leaves.
    pub fn root_at(&self, size: u64) -> Result<Hash, MerkleError> {
        if size > self.size() {
            return Err(MerkleError::SizeOutOfRange);
        }
        if size == self.size() {
            return Ok(self.root());
        }
        let n = usize::try_from(size).map_err(|_| MerkleError::SizeOutOfRange)?;
        Ok(self.mth(0, n))
    }

    /// The Merkle tree hash of `n` leaves from `start` (RFC 9162 section 2.1.1). Callers check
    /// the range; a leaf outside it hashes as zeros.
    fn mth(&self, start: usize, n: usize) -> Hash {
        match n {
            0 => empty_root(),
            1 => self.leaves.get(start).copied().unwrap_or([0; 32]),
            _ => {
                let k = split(n);
                node_hash(&self.mth(start, k), &self.mth(start + k, n - k))
            }
        }
    }

    /// The inclusion proof of leaf `index` in the tree of the first `size` leaves (section
    /// 2.1.3.1).
    pub fn inclusion_proof(&self, index: u64, size: u64) -> Result<Proof, MerkleError> {
        if size == 0 || size > self.size() {
            return Err(MerkleError::SizeOutOfRange);
        }
        if index >= size {
            return Err(MerkleError::IndexOutOfRange);
        }
        let m = usize::try_from(index).map_err(|_| MerkleError::IndexOutOfRange)?;
        let n = usize::try_from(size).map_err(|_| MerkleError::SizeOutOfRange)?;
        let mut proof = Proof::new();
        self.path(m, 0, n, &mut proof)?;
        Ok(proof)
    }

    fn path(&self, m: usize, start: usize, n: usize, out: &mut Proof) -> Result<(), MerkleError> {
        if n <= 1 {
            return Ok(());
        }
        let k = split(n);
        if m < k {
            self.path(m, start, k, out)?;
            out.push(self.mth(start + k, n - k))
        } else {
            self.path(m - k, start + k, n - k, out)?;
            out.push(self.mth(start, k))
        }
    }

    /// The consistency proof that the tree of the first `second` leaves extends the tree of the
    /// first `first` leaves (section 2.1.4.1). Empty when the two are the same size. `first` of
    /// zero has no proof.
    pub fn consistency_proof(&self, first: u64, second: u64) -> Result<Proof, MerkleError> {
        if first == 0 || first > second || second > self.size() {
            return Err(MerkleError::SizeOutOfRange);
        }
        let m = usize::try_from(first).map_err(|_| MerkleError::SizeOutOfRange)?;
        let n = usize::try_from(second).map_err(|_| MerkleError::SizeOutOfRange)?;
        let mut proof = Proof::new();
        self.subproof(m, 0, n, true, &mut proof)?;
        Ok(proof)
    }

    fn subproof(
        &self,
        m: usize,
        start: usize,
        n: usize,
        complete: bool,
        out: &mut Proof,
    ) -> Result<(), MerkleError> {
        if m == n {
            return if complete {
                Ok(())
            } else {
                out.push(self.mth(start, n))
            };
        }
        let k = split(n);
        if m <= k {
            self.subproof(m, start, k, complete, out)?;
            out.push(self.mth(start + k, n - k))
        } else {
            self.subproof(m - k, start + k, n - k, false, out)?;
            out.push(self.mth(start, k))
        }
    }
}

/// Whether `proof` shows leaf `leaf` at `index` in the tree of `size` leaves whose root is `root`
/// (RFC 9162 section 2.1.3.2).
pub fn verify_inclusion(leaf: &Hash, index: u64, size: u64, proof: &[Hash], root: &Hash) -> bool {
    if index >= size {
        return false;
    }
    let (mut fnode, mut snode) = (index, size - 1);
    let mut running = *leaf;
    for step in proof {
        if snode == 0 {
            return false;
        }
        if fnode & 1 == 1 || fnode == snode {
            running = node_hash(step, &running);
            if fnode & 1 == 0 {
                while fnode & 1 == 0 && fnode != 0 {
                    fnode >>= 1;
                    snode >>= 1;
                }
            }
        } else {
            running = node_hash(&running, step);
        }
        fnode >>= 1;
        snode >>= 1;
    }
    snode == 0 && running == *root
}

/// Whether `proof` shows that the tree of `second` leaves with root `second_root` extends the
/// tree of `first` leaves with root `first_root` (RFC 9162 section 2.1.4.2). A `first` of zero is
/// refused: the RFC defines no proof from the empty tree.
pub fn verify_consistency(
    first: u64,
    second: u64,
    first_root: &Hash,
    second_root: &Hash,
    proof: &[Hash],
) -> bool {
    if first == 0 || first > second {
        return false;
    }
    if first == second {
        return proof.is_empty() && first_root == second_root;
    }
    let power_of_two = first & (first - 1) == 0;
    let lead = if power_of_two { Some(first_root) } else { None };
    let mut hashes = lead.into_iter().chain(proof.iter());
    let Some(head) = hashes.next() else {
        return false;
    };
    let (mut fnode, mut snode) = (first - 1, second - 1);
    while fnode & 1 == 1 {
        fnode >>= 1;
        snode >>= 1;
    }
    let (mut first_run, mut second_run) = (*head, *head);
    for step in hashes {
        if snode == 0 {
            return false;
        }
        if fnode & 1 == 1 || fnode == snode {
            first_run = node_hash(step, &first_run);
            second_run = node_hash(step, &second_run);
            if fnode & 1 == 0 {
                while fnode & 1 == 0 && fnode != 0 {
                    fnode >>= 1;
                    snode >>= 1;
                }
            }
        } else {
            second_run = node_hash(&second_run, step);
        }
        fnode >>= 1;
        snode >>= 1;
    }
    first_run == *first_root && second_run == *second_root && snode == 0
}

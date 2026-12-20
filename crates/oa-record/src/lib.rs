#![forbid(unsafe_code)]
//! oa-record: the record a node keeps of its inputs and the checkpoints nodes compare
//! (docs/NODE_NETWORK.md sections 3 to 6). Class `split` (B7).
//!
//! - `core` (pure): the append-only Merkle tree of RFC 9162 with inclusion and consistency
//!   proofs and their verifiers, the checkpoint body in the C2SP signed-note text format, the
//!   window and picture hashes, and the rules that classify two checkpoints, accept a snapshot
//!   and count a node in shadow.
//! - `shell`: the one narrow trait that signs and verifies a note, and the policy that refuses an
//!   unsigned note in operational mode. The only implementation here produces no signature.

// B10: the pointer-width guard of split crates.
#[cfg(not(target_pointer_width = "64"))]
compile_error!("this crate supports 64-bit targets only");

pub mod core;
pub mod shell;

pub use crate::core::compare::{
    agreed_checkpoint, check_snapshot, compare, majority_checkpoint, Agreement, Majority, Shadow,
    SnapshotClaim, SnapshotRefusal, Verdict, AGREEING_PEERS, SHADOW_MATCHES,
};
pub use crate::core::merkle::{
    empty_root, leaf_hash, leaf_hash_parts, node_hash, verify_consistency, verify_inclusion, Hash,
    MerkleError, MerkleTree, Proof, LOG2_MAX_LEAVES, MAX_LEAVES, MAX_PROOF_HASHES,
};
pub use crate::core::note::{
    base64_decode, base64_encode, CheckpointBody, Note, NoteError, SignatureLine, Window,
    MAX_NOTE_BYTES, MAX_ORIGIN_BYTES, MAX_SIGNATURES,
};
pub use crate::core::window::{picture_hash, window_number, InputHasher, WINDOW_NS};
pub use crate::shell::signer::{
    accept, publish, AcceptError, Accepted, NoteSigner, Policy, SignError, Unsigned,
};

//! The simulator's stand-in for a signature (shell): an authority that knows what each node
//! really signed. A tag is a keyed mix of the member and a digest of the bytes, and `verify`
//! accepts it only if that member did sign those bytes, so a node cannot make a tag for another
//! member's name, and a liar's tag on what it really signed verifies for whoever asks. It
//! implements no cryptography; the real key arrives with the signing of stage 2.

use crate::machine::{Auth, Tag};
use crate::sim::rng::mix_all;
use std::collections::BTreeSet;
use std::sync::Mutex;

/// The authority of one run.
pub struct SimAuth {
    salt: u64,
    signed: Mutex<BTreeSet<(usize, u64)>>,
}

fn digest(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

impl SimAuth {
    pub fn new(seed: u64) -> Self {
        Self {
            salt: mix_all(&[seed, 0x7a65]),
            signed: Mutex::new(BTreeSet::new()),
        }
    }

    fn tag_of(&self, member: usize, digest: u64) -> Tag {
        mix_all(&[self.salt, member as u64, digest]).to_le_bytes()
    }
}

impl Auth for SimAuth {
    fn sign(&self, member: usize, bytes: &[u8]) -> Tag {
        let d = digest(bytes);
        self.signed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((member, d));
        self.tag_of(member, d)
    }

    fn verify(&self, member: usize, bytes: &[u8], tag: &Tag) -> bool {
        let d = digest(bytes);
        *tag == self.tag_of(member, d)
            && self
                .signed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&(member, d))
    }
}

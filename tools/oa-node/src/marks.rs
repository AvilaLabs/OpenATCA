//! What stands where a signature will (shell). A mark is the start of a SHA-256 over the member and
//! the bytes, with no key. It tells a damaged message, or one member's words given as another's by
//! mistake. It does not show who made it: whoever can write to a node can make any member's mark.

use oa_node_check::machine::{Auth, Tag};
use oa_record::leaf_hash_parts;

/// The marks of a test network.
pub struct Marks;

fn mark(member: usize, bytes: &[u8]) -> Tag {
    let member = u64::try_from(member).unwrap_or(u64::MAX).to_le_bytes();
    let hash = leaf_hash_parts(&[b"openatca.test.mark\0", &member, bytes]);
    let mut tag = Tag::default();
    tag.iter_mut().zip(hash).for_each(|(t, h)| *t = h);
    tag
}

impl Auth for Marks {
    fn sign(&self, member: usize, bytes: &[u8]) -> Tag {
        mark(member, bytes)
    }

    fn verify(&self, member: usize, bytes: &[u8], tag: &Tag) -> bool {
        mark(member, bytes) == *tag
    }
}

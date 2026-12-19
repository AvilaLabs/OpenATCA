//! Who said it (shell): the interface a node signs and checks with.
//!
//! A summary and a checkpoint carry a tag of the member they are of, and a node keeps nothing a
//! peer says about a member unless the tag checks against that member, whoever sent it on. The
//! machine writes no cryptography: it is given an [`Auth`]. The simulator's is an authority that
//! knows what each node really signed, so a tag made up by another node does not verify; its tag
//! stands in for a signature. The real key arrives with the signing of stage 2.

pub use super::types::Tag;

/// Signs for members and checks what they signed.
pub trait Auth: Send + Sync {
    /// The tag of `member` over `bytes`. A node calls this for itself only.
    fn sign(&self, member: usize, bytes: &[u8]) -> Tag;
    /// Whether `tag` is what `member` signed over `bytes`.
    fn verify(&self, member: usize, bytes: &[u8], tag: &Tag) -> bool;
}

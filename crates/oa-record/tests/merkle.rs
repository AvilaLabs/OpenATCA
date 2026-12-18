//! The tree of RFC 9162 against its own definitions: the hash of an empty tree and an empty leaf,
//! the shapes of the proofs the RFC gives for seven leaves, and a brute-force recomputation for
//! every tree size from 1 to 64 and every pair of sizes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_record::{
    empty_root, leaf_hash, node_hash, verify_consistency, verify_inclusion, Hash, MerkleError,
    MerkleTree, MAX_LEAVES, MAX_PROOF_HASHES,
};
use oa_sha256::sha256;

fn data(i: u64) -> Vec<u8> {
    format!("input {i}").into_bytes()
}

fn tree(n: u64) -> MerkleTree {
    let mut t = MerkleTree::new(64).unwrap();
    for i in 0..n {
        t.append(leaf_hash(&data(i))).unwrap();
    }
    t
}

/// RFC 9162 section 2.1.1 written out on leaf data, independent of the tree's own code.
fn mth(leaves: &[Vec<u8>]) -> Hash {
    match leaves.len() {
        0 => sha256(&[]),
        1 => {
            let mut m = vec![0u8];
            m.extend_from_slice(&leaves[0]);
            sha256(&m)
        }
        n => {
            let k = (1..n).rev().find(|k| k.is_power_of_two()).unwrap();
            let mut m = vec![1u8];
            m.extend_from_slice(&mth(&leaves[..k]));
            m.extend_from_slice(&mth(&leaves[k..]));
            sha256(&m)
        }
    }
}

fn path(m: usize, d: &[Vec<u8>]) -> Vec<Hash> {
    let n = d.len();
    if n <= 1 {
        return vec![];
    }
    let k = (1..n).rev().find(|k| k.is_power_of_two()).unwrap();
    if m < k {
        let mut p = path(m, &d[..k]);
        p.push(mth(&d[k..]));
        p
    } else {
        let mut p = path(m - k, &d[k..]);
        p.push(mth(&d[..k]));
        p
    }
}

fn sub(m: usize, d: &[Vec<u8>], b: bool) -> Vec<Hash> {
    let n = d.len();
    if m == n {
        return if b { vec![] } else { vec![mth(d)] };
    }
    let k = (1..n).rev().find(|k| k.is_power_of_two()).unwrap();
    if m <= k {
        let mut p = sub(m, &d[..k], b);
        p.push(mth(&d[k..]));
        p
    } else {
        let mut p = sub(m - k, &d[k..], false);
        p.push(mth(&d[..k]));
        p
    }
}

// REQ: OA-NOD-001
#[test]
fn the_empty_tree_and_the_empty_leaf_hash_as_rfc_9162_defines() {
    // SHA-256 of the empty string, and of the single byte 0x00 (the leaf prefix over no data).
    assert_eq!(
        oa_sha256::to_hex(&empty_root()),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        oa_sha256::to_hex(&leaf_hash(&[])),
        "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d"
    );
    assert_eq!(MerkleTree::new(4).unwrap().root(), empty_root());
}

// REQ: OA-NOD-001
#[test]
fn the_proofs_of_a_seven_leaf_tree_have_the_shapes_the_rfc_gives() {
    let t = tree(7);
    let l: Vec<Hash> = (0..7).map(|i| leaf_hash(&data(i))).collect();
    let (h01, h23, h45) = (
        node_hash(&l[0], &l[1]),
        node_hash(&l[2], &l[3]),
        node_hash(&l[4], &l[5]),
    );
    let h0123 = node_hash(&h01, &h23);
    let h456 = node_hash(&h45, &l[6]);
    assert_eq!(t.root(), node_hash(&h0123, &h456));
    let p = |i| t.inclusion_proof(i, 7).unwrap().hashes().to_vec();
    assert_eq!(p(0), vec![l[1], h23, h456]);
    assert_eq!(p(3), vec![l[2], h01, h456]);
    assert_eq!(p(4), vec![l[5], l[6], h0123]);
    assert_eq!(p(6), vec![h45, h0123]);
    let c = |m| t.consistency_proof(m, 7).unwrap().hashes().to_vec();
    assert_eq!(c(3), vec![l[2], l[3], h01, h456]);
    assert_eq!(c(4), vec![h456]);
    assert_eq!(c(6), vec![h45, l[6], h0123]);
}

// REQ: OA-NOD-001
#[test]
fn every_size_to_64_has_the_brute_force_root_and_every_inclusion_proof() {
    let all: Vec<Vec<u8>> = (0..64).map(data).collect();
    let t = tree(64);
    for n in 1..=64usize {
        let root = t.root_at(n as u64).unwrap();
        assert_eq!(root, mth(&all[..n]), "root of {n}");
        // The incremental root equals the recomputed one at each size.
        assert_eq!(tree(n as u64).root(), root, "incremental root of {n}");
        for i in 0..n {
            let proof = t.inclusion_proof(i as u64, n as u64).unwrap();
            assert_eq!(
                proof.hashes(),
                path(i, &all[..n]).as_slice(),
                "path {i} of {n}"
            );
            assert!(proof.hashes().len() <= MAX_PROOF_HASHES);
            let leaf = leaf_hash(&all[i]);
            assert!(verify_inclusion(
                &leaf,
                i as u64,
                n as u64,
                proof.hashes(),
                &root
            ));
            // Wrong leaf, index, root and a changed path all fail.
            assert!(!verify_inclusion(
                &leaf_hash(b"x"),
                i as u64,
                n as u64,
                proof.hashes(),
                &root
            ));
            assert!(!verify_inclusion(
                &leaf,
                (i + 1) as u64,
                n as u64,
                proof.hashes(),
                &root
            ));
            // A smaller size than the tree's is refused outright for an index past it.
            assert!(!verify_inclusion(
                &leaf,
                n as u64,
                n as u64,
                proof.hashes(),
                &root
            ));
            assert!(!verify_inclusion(
                &leaf,
                i as u64,
                n as u64,
                proof.hashes(),
                &leaf_hash(b"y")
            ));
            if let Some((first, rest)) = proof.hashes().split_first() {
                let mut bent = first.to_owned();
                bent[0] ^= 1;
                let mut changed = vec![bent];
                changed.extend_from_slice(rest);
                assert!(!verify_inclusion(
                    &leaf, i as u64, n as u64, &changed, &root
                ));
                assert!(!verify_inclusion(&leaf, i as u64, n as u64, rest, &root));
            }
        }
    }
}

// REQ: OA-NOD-001
#[test]
fn every_pair_of_sizes_to_64_has_the_brute_force_consistency_proof() {
    let all: Vec<Vec<u8>> = (0..64).map(data).collect();
    let t = tree(64);
    for second in 1..=64usize {
        let second_root = mth(&all[..second]);
        for first in 1..=second {
            let first_root = mth(&all[..first]);
            let proof = t.consistency_proof(first as u64, second as u64).unwrap();
            assert_eq!(
                proof.hashes(),
                sub(first, &all[..second], true).as_slice(),
                "proof {first} to {second}"
            );
            assert!(verify_consistency(
                first as u64,
                second as u64,
                &first_root,
                &second_root,
                proof.hashes()
            ));
            let other = leaf_hash(b"other");
            assert!(!verify_consistency(
                first as u64,
                second as u64,
                &other,
                &second_root,
                proof.hashes()
            ));
            assert!(!verify_consistency(
                first as u64,
                second as u64,
                &first_root,
                &other,
                proof.hashes()
            ));
            if first < second {
                assert!(!verify_consistency(
                    first as u64,
                    second as u64,
                    &first_root,
                    &second_root,
                    &[]
                ));
                let mut extra = proof.hashes().to_vec();
                extra.push(other);
                assert!(!verify_consistency(
                    first as u64,
                    second as u64,
                    &first_root,
                    &second_root,
                    &extra
                ));
                assert!(!verify_consistency(
                    second as u64,
                    first as u64,
                    &second_root,
                    &first_root,
                    proof.hashes()
                ));
            }
        }
    }
}

// REQ: OA-NOD-001
#[test]
fn a_history_that_was_rewritten_has_no_consistency_proof_that_verifies() {
    let honest = tree(20);
    let mut forged = MerkleTree::new(64).unwrap();
    for i in 0..30u64 {
        // Entry 5 is altered.
        let d = if i == 5 { b"altered".to_vec() } else { data(i) };
        forged.append(leaf_hash(&d)).unwrap();
    }
    let proof = forged.consistency_proof(20, 30).unwrap();
    assert!(!verify_consistency(
        20,
        30,
        &honest.root(),
        &forged.root(),
        proof.hashes()
    ));
}

// REQ: OA-NOD-002
#[test]
fn the_tree_is_bounded_and_refuses_what_is_past_its_bounds() {
    let mut t = MerkleTree::new(3).unwrap();
    for i in 0..3 {
        assert_eq!(t.append(leaf_hash(&data(i))), Ok(i));
    }
    assert_eq!(t.append(leaf_hash(&data(3))), Err(MerkleError::Full));
    assert_eq!(t.size(), 3);
    assert_eq!(t.capacity(), 3);
    assert_eq!(
        MerkleTree::new(MAX_LEAVES + 1).err(),
        Some(MerkleError::CapacityTooLarge)
    );
    assert!(MerkleTree::new(MAX_LEAVES).is_ok());
    assert_eq!(
        t.inclusion_proof(3, 3).err(),
        Some(MerkleError::IndexOutOfRange)
    );
    assert_eq!(
        t.inclusion_proof(0, 4).err(),
        Some(MerkleError::SizeOutOfRange)
    );
    assert_eq!(
        t.inclusion_proof(0, 0).err(),
        Some(MerkleError::SizeOutOfRange)
    );
    assert_eq!(
        t.consistency_proof(0, 3).err(),
        Some(MerkleError::SizeOutOfRange)
    );
    assert_eq!(
        t.consistency_proof(3, 2).err(),
        Some(MerkleError::SizeOutOfRange)
    );
    assert_eq!(t.root_at(4).err(), Some(MerkleError::SizeOutOfRange));
    // Equal sizes: an empty proof and equal roots.
    let p = t.consistency_proof(3, 3).unwrap();
    assert!(p.hashes().is_empty());
    assert!(verify_consistency(3, 3, &t.root(), &t.root(), &[]));
    assert!(!verify_consistency(0, 3, &t.root(), &t.root(), &[]));
    // The leaves a snapshot carries rebuild the same tree.
    let rebuilt = MerkleTree::from_leaf_hashes(t.leaves(0, 3), 8).unwrap();
    assert_eq!(rebuilt.root(), t.root());
    assert!(t.leaves(2, 9).is_empty());
}

// REQ: OA-NOD-002
#[test]
fn the_longest_proof_of_a_large_tree_fits_the_inline_bound() {
    let mut t = MerkleTree::new(4097).unwrap();
    for i in 0..4097u64 {
        t.append(leaf_hash(&data(i))).unwrap();
    }
    let root = t.root();
    let proof = t.inclusion_proof(4096, 4097).unwrap();
    assert!(verify_inclusion(
        &leaf_hash(&data(4096)),
        4096,
        4097,
        proof.hashes(),
        &root
    ));
    let c = t.consistency_proof(2049, 4097).unwrap();
    assert!(verify_consistency(
        2049,
        4097,
        &t.root_at(2049).unwrap(),
        &root,
        c.hashes()
    ));
    assert!(c.hashes().len() <= MAX_PROOF_HASHES);
}

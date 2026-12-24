//! The bytes of what a node logs, sends and signs.

use super::store::{Reader, Writer};
use super::types::{Cell, Cover, LaneKind, Proof, Run, Signed, SignedHeader, SummaryHeader, Tag};
use super::{summary_of, Engine};
use crate::lane::Summary;
use oa_record::{CheckpointBody, Window};

pub(super) fn put_body(w: &mut Writer, body: &CheckpointBody) {
    w.bytes(body.origin.as_bytes())
        .u64(body.size)
        .hash(&body.root)
        .u64(body.window.number)
        .u64(body.window.first)
        .u64(body.window.end)
        .hash(&body.inputs)
        .hash(&body.state);
}

pub(super) fn get_body(r: &mut Reader) -> Option<CheckpointBody> {
    Some(CheckpointBody {
        origin: String::from_utf8(r.bytes()?.to_vec()).ok()?,
        size: r.u64()?,
        root: r.hash()?,
        window: Window {
            number: r.u64()?,
            first: r.u64()?,
            end: r.u64()?,
        },
        inputs: r.hash()?,
        state: r.hash()?,
    })
}

pub(super) fn put_cover(w: &mut Writer, cover: &Cover) {
    w.u32(u32::try_from(cover.runs().len()).unwrap_or(u32::MAX));
    cover.runs().iter().for_each(|run| {
        w.u32(run.count).u64(run.cell.present).u64(run.cell.void);
    });
}

pub(super) fn get_cover(r: &mut Reader) -> Option<Cover> {
    let count = r.u32()? as usize;
    let mut runs = Vec::new();
    for _ in 0..count {
        runs.push(Run {
            count: r.u32()?,
            cell: Cell {
                present: r.u64()?,
                void: r.u64()?,
            },
        });
    }
    Some(Cover::from_runs(runs))
}

/// The header of a summary: what a member signs for it.
pub fn header_of(summary: &Summary) -> SummaryHeader {
    SummaryHeader {
        window: summary.window,
        count: u32::try_from(summary.leaves.len()).unwrap_or(u32::MAX),
        inputs: summary.inputs,
    }
}

/// The bytes a member signs for a header: a domain string, the window, the number of leaves and
/// the hash of them. `InputHasher` is SHA-256 over a domain string and the leaf hashes, 32 bytes
/// each, in the order of the sorted list, so two lists of different content give different
/// hashes unless SHA-256 collides; it is not a sum or an XOR of the leaves, and the order is part
/// of it. The hash does not hold the count, so the header carries it beside the hash (lists of
/// different lengths are different byte strings at 32 bytes a leaf, so they hash differently
/// too). A node that holds the leaves checks them against the hash (`summary_ok`), so the
/// signature covers the leaf list as much as a signature over all of it would.
pub fn header_bytes(header: &SummaryHeader) -> Vec<u8> {
    let mut w = Writer::default();
    w.bytes(b"openatca.node.summary-header\0")
        .u64(header.window)
        .u32(header.count)
        .hash(&header.inputs);
    w.0
}

/// The bytes a member signs for a summary of a window.
pub fn summary_bytes(summary: &Summary) -> Vec<u8> {
    header_bytes(&header_of(summary))
}

/// The bytes a member signs for a checkpoint it publishes.
pub fn claim_bytes(lane: LaneKind, body: &CheckpointBody, cover: &Cover) -> Vec<u8> {
    let mut w = Writer::default();
    w.bytes(b"openatca.node.claim\0").u8(lane.tag());
    put_body(&mut w, body);
    put_cover(&mut w, cover);
    w.0
}

pub(super) fn put_summary(w: &mut Writer, summary: &Summary) {
    w.u64(summary.window)
        .u32(u32::try_from(summary.leaves.len()).unwrap_or(u32::MAX));
    summary.leaves.iter().for_each(|leaf| {
        w.hash(leaf);
    });
}

pub(super) fn get_summary(r: &mut Reader) -> Option<Summary> {
    let window = r.u64()?;
    let count = r.u32()? as usize;
    let mut leaves = Vec::new();
    for _ in 0..count {
        leaves.push(r.hash()?);
    }
    Some(summary_of(window, leaves))
}

pub(super) fn put_tag(w: &mut Writer, tag: &Tag) {
    w.bytes(tag);
}

pub(super) fn get_tag(r: &mut Reader) -> Option<Tag> {
    r.bytes()?.try_into().ok()
}

pub(super) fn put_signed(w: &mut Writer, signed: &Signed) {
    put_summary(w, &signed.summary);
    put_tag(w, &signed.tag);
}

pub(super) fn get_signed(r: &mut Reader) -> Option<Signed> {
    Some(Signed {
        summary: get_summary(r)?,
        tag: get_tag(r)?,
    })
}

pub(super) fn put_header(w: &mut Writer, signed: &SignedHeader) {
    w.u64(signed.header.window)
        .u32(signed.header.count)
        .hash(&signed.header.inputs);
    put_tag(w, &signed.tag);
}

pub(super) fn get_header(r: &mut Reader) -> Option<SignedHeader> {
    Some(SignedHeader {
        header: SummaryHeader {
            window: r.u64()?,
            count: r.u32()?,
            inputs: r.hash()?,
        },
        tag: get_tag(r)?,
    })
}

/// The header a member signed in a summary, with its tag.
pub(super) fn signed_header(signed: &Signed) -> SignedHeader {
    SignedHeader {
        header: header_of(&signed.summary),
        tag: signed.tag,
    }
}

pub(super) fn put_proof<E: Engine>(
    w: &mut Writer,
    member: usize,
    window: u64,
    proof: &Proof<E::Item>,
) {
    w.u8(u8::try_from(member).unwrap_or(u8::MAX)).u64(window);
    match proof {
        Proof::Two { a, b } => {
            w.u8(0);
            put_header(w, a);
            put_header(w, b);
        }
        Proof::Wrong { summary, item } => {
            w.u8(1);
            put_signed(w, summary);
            w.bytes(&E::encode_item(item));
        }
    }
}

pub(super) fn get_proof<E: Engine>(r: &mut Reader) -> Option<(usize, u64, Proof<E::Item>)> {
    let member = usize::from(r.u8()?);
    let window = r.u64()?;
    let proof = match r.u8()? {
        0 => Proof::Two {
            a: get_header(r)?,
            b: get_header(r)?,
        },
        1 => Proof::Wrong {
            summary: get_signed(r)?,
            item: E::decode_item(r.bytes()?)?,
        },
        _ => return None,
    };
    Some((member, window, proof))
}

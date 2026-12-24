//! The bytes of a message between nodes: a kind and its fields, in the forms `codec` has them in
//! the log. What reads them is given bytes a peer chose, so a list grows only as its bytes are
//! read, and anything short, over, unknown or left at the end is no message.

use super::codec::{
    get_body, get_cover, get_header, get_proof, get_summary, get_tag, put_body, put_cover,
    put_header, put_proof, put_summary, put_tag,
};
use super::store::{Reader, Writer};
use super::types::{BlockDigest, ClaimHead, LaneKind, Message, Point};
use super::{Engine, MAX_MEMBERS};

/// The bytes of a message.
pub fn message_bytes<E: Engine>(message: &Message<E::Item>) -> Vec<u8> {
    let mut w = Writer::default();
    put_message::<E>(&mut w, message);
    w.0
}

/// The message of these bytes, if they are one from the first to the last.
pub fn message_of<E: Engine>(bytes: &[u8]) -> Option<Message<E::Item>> {
    let mut r = Reader::new(bytes);
    let message = get_message::<E>(&mut r)?;
    r.done().then_some(message)
}

fn put_member(w: &mut Writer, member: usize) {
    w.u8(u8::try_from(member).unwrap_or(u8::MAX));
}

fn get_member(r: &mut Reader) -> Option<usize> {
    Some(usize::from(r.u8()?)).filter(|member| *member < MAX_MEMBERS)
}

fn get_lane(r: &mut Reader) -> Option<LaneKind> {
    LaneKind::from_tag(r.u8()?)
}

fn get_bool(r: &mut Reader) -> Option<bool> {
    match r.u8()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn put_list<T>(w: &mut Writer, list: &[T], put: impl Fn(&mut Writer, &T)) {
    w.u32(u32::try_from(list.len()).unwrap_or(u32::MAX));
    list.iter().for_each(|entry| put(w, entry));
}

fn get_list<'a, T>(
    r: &mut Reader<'a>,
    get: impl Fn(&mut Reader<'a>) -> Option<T>,
) -> Option<Vec<T>> {
    let count = r.u32()?;
    let mut list = Vec::new();
    for _ in 0..count {
        list.push(get(r)?);
    }
    Some(list)
}

fn put_message<E: Engine>(w: &mut Writer, message: &Message<E::Item>) {
    match message {
        Message::Checkpoint {
            lane,
            body,
            cover,
            tag,
            reply,
        }
        | Message::Relay {
            lane,
            body,
            cover,
            tag,
            reply,
        } => {
            let relayed = matches!(message, Message::Relay { .. });
            w.u8(u8::from(relayed)).u8(lane.tag()).u8(u8::from(*reply));
            put_body(w, body);
            put_cover(w, cover);
            put_tag(w, tag);
        }
        Message::Summary {
            member,
            summary,
            tag,
        } => {
            put_member(w.u8(2), *member);
            put_summary(w, summary);
            put_tag(w, tag);
        }
        Message::Void {
            member,
            window,
            proof,
        } => put_proof::<E>(w.u8(3), *member, *window, proof),
        Message::Probe { windows } => put_list(w.u8(4), windows, |w, window| {
            w.u64(*window);
        }),
        Message::Points { entries } => put_list(w.u8(5), entries, |w, (window, point)| {
            w.u64(*window)
                .u64(point.size)
                .hash(&point.root)
                .hash(&point.inputs);
        }),
        Message::HeadsAsk { windows } => put_list(w.u8(6), windows, |w, window| {
            w.u64(*window);
        }),
        Message::Heads { entries } => put_list(w.u8(7), entries, |w, (member, header)| {
            put_member(w, *member);
            put_header(w, header);
        }),
        Message::DigestAsk { first, count } => {
            w.u8(8).u64(*first).u32(*count);
        }
        Message::Digests { first, entries } => {
            put_list(w.u8(9).u64(*first), entries, |w, digest| {
                w.hash(&digest.inputs).hash(&digest.claims);
            });
        }
        Message::ClaimsAsk { block } => {
            w.u8(10).u64(*block);
        }
        Message::ClaimHeads { block, entries } => {
            put_list(w.u8(11).u64(*block), entries, |w, head| {
                put_member(w, head.member);
                w.u8(head.lane.tag()).u64(head.window).hash(&head.hash);
                put_tag(w, &head.tag);
                put_cover(w, &head.cover);
            });
        }
        Message::ClaimsTooLarge { block } => {
            w.u8(12).u64(*block);
        }
        Message::ClaimAsk {
            member,
            lane,
            window,
            hash,
        } => {
            put_member(w.u8(13), *member);
            w.u8(lane.tag()).u64(*window).hash(hash);
        }
        Message::ClaimGive {
            member,
            lane,
            body,
            cover,
            tag,
        } => {
            put_member(w.u8(14), *member);
            w.u8(lane.tag());
            put_body(w, body);
            put_cover(w, cover);
            put_tag(w, tag);
        }
        Message::LogWait { ticks } => {
            w.u8(15).u64(*ticks);
        }
        Message::Request { window, leaves } => {
            put_list(w.u8(16).u64(*window), leaves, |w, leaf| {
                w.hash(leaf);
            });
        }
        Message::Report { window, items } => put_list(w.u8(17).u64(*window), items, |w, item| {
            w.bytes(&E::encode_item(item));
        }),
        Message::SummariesAsk { window, held } => {
            put_list(w.u8(18).u64(*window), held, |w, (member, inputs)| {
                put_member(w, *member);
                w.u8(u8::from(inputs.is_some()));
                if let Some(inputs) = inputs {
                    w.hash(inputs);
                }
            });
        }
    }
}

fn get_message<E: Engine>(r: &mut Reader) -> Option<Message<E::Item>> {
    Some(match r.u8()? {
        0 => {
            let (lane, reply) = (get_lane(r)?, get_bool(r)?);
            Message::Checkpoint {
                lane,
                body: get_body(r)?,
                cover: get_cover(r)?,
                tag: get_tag(r)?,
                reply,
            }
        }
        1 => {
            let (lane, reply) = (get_lane(r)?, get_bool(r)?);
            Message::Relay {
                lane,
                body: get_body(r)?,
                cover: get_cover(r)?,
                tag: get_tag(r)?,
                reply,
            }
        }
        2 => Message::Summary {
            member: get_member(r)?,
            summary: get_summary(r)?,
            tag: get_tag(r)?,
        },
        3 => {
            let (member, window, proof) = get_proof::<E>(r)?;
            if member >= MAX_MEMBERS {
                return None;
            }
            Message::Void {
                member,
                window,
                proof,
            }
        }
        4 => Message::Probe {
            windows: get_list(r, Reader::u64)?,
        },
        5 => Message::Points {
            entries: get_list(r, |r| {
                let window = r.u64()?;
                let point = Point {
                    size: r.u64()?,
                    root: r.hash()?,
                    inputs: r.hash()?,
                };
                Some((window, point))
            })?,
        },
        6 => Message::HeadsAsk {
            windows: get_list(r, Reader::u64)?,
        },
        7 => Message::Heads {
            entries: get_list(r, |r| Some((get_member(r)?, get_header(r)?)))?,
        },
        8 => Message::DigestAsk {
            first: r.u64()?,
            count: r.u32()?,
        },
        9 => Message::Digests {
            first: r.u64()?,
            entries: get_list(r, |r| {
                Some(BlockDigest {
                    inputs: r.hash()?,
                    claims: r.hash()?,
                })
            })?,
        },
        10 => Message::ClaimsAsk { block: r.u64()? },
        11 => Message::ClaimHeads {
            block: r.u64()?,
            entries: get_list(r, |r| {
                Some(ClaimHead {
                    member: get_member(r)?,
                    lane: get_lane(r)?,
                    window: r.u64()?,
                    hash: r.hash()?,
                    tag: get_tag(r)?,
                    cover: get_cover(r)?,
                })
            })?,
        },
        12 => Message::ClaimsTooLarge { block: r.u64()? },
        13 => Message::ClaimAsk {
            member: get_member(r)?,
            lane: get_lane(r)?,
            window: r.u64()?,
            hash: r.hash()?,
        },
        14 => Message::ClaimGive {
            member: get_member(r)?,
            lane: get_lane(r)?,
            body: get_body(r)?,
            cover: get_cover(r)?,
            tag: get_tag(r)?,
        },
        15 => Message::LogWait { ticks: r.u64()? },
        16 => Message::Request {
            window: r.u64()?,
            leaves: get_list(r, Reader::hash)?,
        },
        17 => Message::Report {
            window: r.u64()?,
            items: get_list(r, |r| E::decode_item(r.bytes()?))?,
        },
        18 => Message::SummariesAsk {
            window: r.u64()?,
            held: get_list(r, |r| {
                let member = get_member(r)?;
                let inputs = if get_bool(r)? { Some(r.hash()?) } else { None };
                Some((member, inputs))
            })?,
        },
        _ => return None,
    })
}

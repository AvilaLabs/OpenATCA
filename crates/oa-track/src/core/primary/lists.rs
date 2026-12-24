//! The lists the paths of the pool are in, linked through the paths themselves (OA-TRK-492).
//! Core (pure).

use super::{Path, BUCKETS, NIL};

/// The two lists every path is in: its radar's, and that of the paths of its length.
pub(super) const OF_RADAR: usize = 0;
pub(super) const OF_LENGTH: usize = 1;

#[derive(Debug, Clone, Copy)]
pub(super) struct Link {
    pub(super) prev: u32,
    pub(super) next: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct List {
    pub(super) head: u32,
    pub(super) tail: u32,
}

pub(super) const EMPTY: List = List {
    head: NIL,
    tail: NIL,
};

pub(super) const NO_LINK: Link = Link {
    prev: NIL,
    next: NIL,
};

pub(super) fn unlink(slots: &mut [Path], list: &mut List, which: usize, slot: u32) {
    let link = match slots.get(slot as usize).and_then(|p| p.links.get(which)) {
        Some(l) => *l,
        None => return,
    };
    let mut set = |at: u32, f: &dyn Fn(&mut Link)| {
        let p = slots.get_mut(at as usize);
        if let Some(l) = p.and_then(|p| p.links.get_mut(which)) {
            f(l);
        }
    };
    if link.prev == NIL {
        list.head = link.next;
    } else {
        set(link.prev, &|l| l.next = link.next);
    }
    if link.next == NIL {
        list.tail = link.prev;
    } else {
        set(link.next, &|l| l.prev = link.prev);
    }
}

pub(super) fn push_back(slots: &mut [Path], list: &mut List, which: usize, slot: u32) {
    let tail = list.tail;
    let mut set = |at: u32, f: &dyn Fn(&mut Link)| {
        let p = slots.get_mut(at as usize);
        if let Some(l) = p.and_then(|p| p.links.get_mut(which)) {
            f(l);
        }
    };
    set(slot, &|l| {
        *l = Link {
            prev: tail,
            next: NIL,
        }
    });
    if tail == NIL {
        list.head = slot;
    } else {
        set(tail, &|l| l.next = slot);
    }
    list.tail = slot;
}

/// The list of the paths of `count` plots.
pub(super) fn bucket(count: u32) -> usize {
    (count as usize).clamp(1, BUCKETS) - 1
}

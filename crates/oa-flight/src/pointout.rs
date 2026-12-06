//! Point-out between positions: a request to another position, which approves or refuses it.
//! Core (pure, no I/O, no clock: the caller supplies the time).
//!
//! A point-out is a coordination object that never changes ownership: the owner's record, its
//! handoff and every stamp of the flight table are untouched by it (`docs/M4_DESIGN.md` section
//! 5). The requesting position owns the flight and asks a receiving position to accept that the
//! flight will or may enter its airspace; the radio stays with the owner. The receiving position
//! approves or refuses; the requesting position may cancel; an unanswered request expires.
//!
//! The wording of the behaviour is ours. No definition of a point-out from the controller
//! handbook is quoted in this repository, and none is claimed here.
//!
//! * One open point-out per flight per receiving position ([`PoRefusal::AlreadyOpen`]); the
//!   same flight may have an open point-out to another position at the same time.
//! * A request is open until it is approved, refused, cancelled or expires. Each of those ends
//!   it and frees its slot; the ending is returned as a [`PoTransition`] for the caller to audit,
//!   and every transition, including a refused entry's cause, has one.
//! * The time limit is [`PO_TIMEOUT_MS`]. It is ours, not a figure from any controller
//!   procedure. A request is expired when `now - requested >= PO_TIMEOUT_MS`: the limit itself is
//!   expired, one millisecond before it is open.
//! * Memory is fixed: [`PO_CAPACITY`] slots. A full book refuses a request and drops nothing.
//!
//! No function allocates, none panics, and the same calls in the same order give the same book.

/// How long a request waits for an answer, milliseconds. OpenATCA's own value (60 s); the
/// controller handbook gives no time limit for a point-out that this repository quotes.
pub const PO_TIMEOUT_MS: i64 = 60_000;

/// Open point-outs a book holds.
pub const PO_CAPACITY: usize = 64;

/// The full identity of the flight a point-out is about, compared in full (RULESET E7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct PoSubject {
    pub gufi: u128,
    pub address: u32,
    pub centre: [u8; 4],
    pub plan_id: [u8; 12],
}

/// Where a point-out is in its life. `None` is before a request and the state of a free slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoState {
    None,
    Open,
    Approved,
    Refused,
    Cancelled,
    Expired,
}

/// What caused a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoEvent {
    Request,
    Approve,
    Refuse,
    Cancel,
    Expire,
}

/// One transition of a point-out, for the caller's audit record: the flight, the two positions,
/// the state before and after, when it was requested and when this happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoTransition {
    pub event: PoEvent,
    pub before: PoState,
    pub after: PoState,
    pub subject: PoSubject,
    pub from: [u8; 8],
    pub to: [u8; 8],
    pub requested_ms: i64,
    pub at_ms: i64,
}

/// Why an entry was refused. The book is unchanged by a refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoRefusal {
    /// A position named no unit, or the same position on both sides.
    BadPosition,
    /// The time is before the epoch.
    BadTime,
    /// The flight already has an open point-out to that position.
    AlreadyOpen,
    /// The book has no free slot.
    BookFull,
    /// The flight has no open point-out to or from this position, as the entry needs.
    NoneOpen,
    /// The open point-out is older than [`PO_TIMEOUT_MS`] and awaits its expiry record.
    TimedOut,
}

impl PoRefusal {
    /// The text the controller reads. Fixed wording, upper case, no variable parts.
    pub const fn message(self) -> &'static str {
        match self {
            Self::BadPosition => "INVALID POINT-OUT POSITION",
            Self::BadTime => "POINT-OUT TIME BEFORE THE EPOCH",
            Self::AlreadyOpen => "POINT-OUT ALREADY OPEN TO THAT POSITION",
            Self::BookFull => "POINT-OUT CAPACITY REACHED",
            Self::NoneOpen => "NO POINT-OUT FOR THIS FLIGHT AND POSITION",
            Self::TimedOut => "POINT-OUT TIMED OUT",
        }
    }
}

/// One open point-out. A free slot has `state == PoState::None`.
// A7.1: one record per open point-out, 80 bytes; 64 of them are one book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct PointOut {
    pub subject: PoSubject,
    pub from: [u8; 8],
    pub to: [u8; 8],
    pub requested_ms: i64,
    pub state: PoState,
}
const _: () = assert!(core::mem::size_of::<PointOut>() == 80);

const FREE: PointOut = PointOut {
    subject: PoSubject {
        gufi: 0,
        address: 0,
        centre: [0; 4],
        plan_id: [0; 12],
    },
    from: [0; 8],
    to: [0; 8],
    requested_ms: 0,
    state: PoState::None,
};

/// The open point-outs of one console. Fixed size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointOutBook {
    slots: [PointOut; PO_CAPACITY],
}

/// An empty book.
pub const fn po_new() -> PointOutBook {
    PointOutBook {
        slots: [FREE; PO_CAPACITY],
    }
}

impl Default for PointOutBook {
    fn default() -> Self {
        po_new()
    }
}

/// The open point-outs, in the order of their slots.
pub fn po_open(book: &PointOutBook) -> impl Iterator<Item = &PointOut> {
    book.slots.iter().filter(|s| s.state == PoState::Open)
}

/// How many point-outs are open.
pub fn po_len(book: &PointOutBook) -> usize {
    po_open(book).count()
}

fn is_unit(unit: &[u8; 8]) -> bool {
    unit.first().is_some_and(|b| *b != 0)
}

/// True when the open `entry` has waited [`PO_TIMEOUT_MS`] or more at `now_ms`. A clock that reads before
/// the request never expires it.
pub fn po_due(entry: &PointOut, now_ms: i64) -> bool {
    now_ms
        .checked_sub(entry.requested_ms)
        .is_some_and(|waited| waited >= PO_TIMEOUT_MS)
}

fn transition(entry: &PointOut, event: PoEvent, after: PoState, at_ms: i64) -> PoTransition {
    PoTransition {
        event,
        before: entry.state,
        after,
        subject: entry.subject,
        from: entry.from,
        to: entry.to,
        requested_ms: entry.requested_ms,
        at_ms,
    }
}

/// The slot holding the open point-out of `subject` to `to`.
fn find(book: &PointOutBook, subject: &PoSubject, to: &[u8; 8]) -> Option<usize> {
    book.slots
        .iter()
        .position(|s| s.state == PoState::Open && s.subject == *subject && s.to == *to)
}

/// Opens a point-out of `subject` from `from` to `to`. The caller has checked that `from` owns
/// the flight; the core knows nothing of ownership.
pub fn po_request(
    book: &mut PointOutBook,
    subject: PoSubject,
    from: [u8; 8],
    to: [u8; 8],
    now_ms: i64,
) -> Result<PoTransition, PoRefusal> {
    if !is_unit(&from) || !is_unit(&to) || from == to {
        return Err(PoRefusal::BadPosition);
    }
    if now_ms < 0 {
        return Err(PoRefusal::BadTime);
    }
    if find(book, &subject, &to).is_some() {
        return Err(PoRefusal::AlreadyOpen);
    }
    let slot = book
        .slots
        .iter_mut()
        .find(|s| s.state == PoState::None)
        .ok_or(PoRefusal::BookFull)?;
    *slot = PointOut {
        subject,
        from,
        to,
        requested_ms: now_ms,
        state: PoState::Open,
    };
    Ok(PoTransition {
        event: PoEvent::Request,
        before: PoState::None,
        after: PoState::Open,
        subject,
        from,
        to,
        requested_ms: now_ms,
        at_ms: now_ms,
    })
}

/// Ends the open point-out of `subject` to `to` by the entry of `actor`, who is the receiving
/// position for an approval or a refusal and the requesting one for a cancel.
fn po_end(
    book: &mut PointOutBook,
    subject: &PoSubject,
    to: &[u8; 8],
    actor: &[u8; 8],
    now_ms: i64,
    event: PoEvent,
) -> Result<PoTransition, PoRefusal> {
    let at = find(book, subject, to).ok_or(PoRefusal::NoneOpen)?;
    let slot = book.slots.get_mut(at).ok_or(PoRefusal::NoneOpen)?;
    let acts_for = if event == PoEvent::Cancel {
        slot.from
    } else {
        slot.to
    };
    if acts_for != *actor {
        return Err(PoRefusal::NoneOpen);
    }
    if po_due(slot, now_ms) {
        return Err(PoRefusal::TimedOut);
    }
    let after = match event {
        PoEvent::Approve => PoState::Approved,
        PoEvent::Refuse => PoState::Refused,
        _ => PoState::Cancelled,
    };
    let done = transition(slot, event, after, now_ms);
    *slot = FREE;
    Ok(done)
}

/// The receiving position `actor` approves the open point-out of `subject` to it.
pub fn po_approve(
    book: &mut PointOutBook,
    subject: &PoSubject,
    actor: &[u8; 8],
    now_ms: i64,
) -> Result<PoTransition, PoRefusal> {
    po_end(book, subject, actor, actor, now_ms, PoEvent::Approve)
}

/// The receiving position `actor` refuses the open point-out of `subject` to it.
pub fn po_refuse(
    book: &mut PointOutBook,
    subject: &PoSubject,
    actor: &[u8; 8],
    now_ms: i64,
) -> Result<PoTransition, PoRefusal> {
    po_end(book, subject, actor, actor, now_ms, PoEvent::Refuse)
}

/// The requesting position `actor` cancels its open point-out of `subject` to `to`.
pub fn po_cancel(
    book: &mut PointOutBook,
    subject: &PoSubject,
    actor: &[u8; 8],
    to: &[u8; 8],
    now_ms: i64,
) -> Result<PoTransition, PoRefusal> {
    po_end(book, subject, to, actor, now_ms, PoEvent::Cancel)
}

/// Expires the first open point-out that has waited [`PO_TIMEOUT_MS`] at `now_ms`, if any. The
/// caller calls it until it returns `None`, auditing each transition.
pub fn po_next_expired(book: &mut PointOutBook, now_ms: i64) -> Option<PoTransition> {
    let slot = book
        .slots
        .iter_mut()
        .find(|s| s.state == PoState::Open && po_due(s, now_ms))?;
    let done = transition(slot, PoEvent::Expire, PoState::Expired, now_ms);
    *slot = FREE;
    Some(done)
}

/// Audits the book: every slot is free or open, with two distinct positions, and no flight has
/// two open point-outs to one position. True when the book is sound.
pub fn po_check(book: &PointOutBook) -> bool {
    book.slots.iter().enumerate().all(|(i, s)| match s.state {
        PoState::None => *s == FREE,
        PoState::Open => {
            is_unit(&s.from)
                && is_unit(&s.to)
                && s.from != s.to
                && s.requested_ms >= 0
                && book
                    .slots
                    .iter()
                    .skip(i.saturating_add(1))
                    .all(|o| o.state != PoState::Open || o.subject != s.subject || o.to != s.to)
        }
        _ => false,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const A: [u8; 8] = *b"SECTOR1\0";
    const B: [u8; 8] = *b"SECTOR2\0";

    fn open_one() -> PointOutBook {
        let mut book = po_new();
        po_request(&mut book, PoSubject::default(), A, B, 1_000).unwrap();
        book
    }

    // REQ: OA-FLT-070
    #[test]
    fn the_check_names_each_way_a_book_can_be_unsound() {
        assert!(po_check(&po_new()));
        assert!(po_check(&open_one()));
        let broken: [fn(&mut PointOut); 7] = [
            |s| s.state = PoState::Approved,
            |s| s.state = PoState::None,
            |s| s.from = [0; 8],
            |s| s.to = [0; 8],
            |s| s.to = s.from,
            |s| s.requested_ms = -1,
            |s| s.state = PoState::Expired,
        ];
        for (n, change) in broken.into_iter().enumerate() {
            let mut book = open_one();
            change(&mut book.slots[0]);
            assert!(!po_check(&book), "case {n}");
        }
        // A free slot that holds leftovers is unsound too.
        let mut book = po_new();
        book.slots[3].requested_ms = 7;
        assert!(!po_check(&book));
        // Two open point-outs of one flight to one position.
        let mut book = open_one();
        book.slots[1] = book.slots[0];
        assert!(!po_check(&book));
        // The same flight to another position is sound.
        book.slots[1].to = *b"SECTOR3\0";
        assert!(po_check(&book));
    }
}

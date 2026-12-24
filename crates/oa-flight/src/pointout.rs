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
//!   procedure: NAS-IC-21009205 Rev G (3.7, B.1.8) leaves point-out procedures to bilateral
//!   agreements and gives no answer time (its only 60 s is the LAM and LRM response time of 6.1),
//!   and JO 7110.65BB 5-4-7 gives none; JO 7210.3 and ICAO Docs 4444 and 10037 were not
//!   consulted. A request is expired when `now - requested >= PO_TIMEOUT_MS`: the limit itself is
//!   expired, one millisecond before it is open.
//! * Memory is fixed: [`PO_CAPACITY`] slots. A full book refuses a request and drops nothing.
//!
//! No function allocates, none panics, and the same calls in the same order give the same book.

/// How long a request waits for an answer, milliseconds. OpenATCA's own value (60 s); neither
/// the ICD nor the controller handbook this repository cites gives a point-out answer time (see
/// the module notes).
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
    /// Ended because what it was about changed (see [`PoEnd`]).
    Ended,
}

/// What caused a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoEvent {
    Request,
    Approve,
    Refuse,
    Cancel,
    Expire,
    End,
}

/// Why an open point-out ended with no answer: what it was about is no longer so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoEnd {
    /// The flight is no longer owned by the position that asked.
    OwnerChanged,
    /// The flight's handoff state is not what it was when the point-out was asked.
    HandedOff,
    /// The flight's plan is not the one asked about, or it no longer holds that address.
    PlanReplaced,
    /// The flight is no longer in the table.
    FlightDropped,
    /// The flight is in the table but holds no view for this centre.
    NoView,
}

impl PoEnd {
    /// The reason the audit record carries. Fixed wording, upper case.
    pub const fn text(self) -> &'static str {
        match self {
            Self::OwnerChanged => "OWNER CHANGED",
            Self::HandedOff => "HANDED OFF",
            Self::PlanReplaced => "PLAN REPLACED",
            Self::FlightDropped => "FLIGHT DROPPED",
            Self::NoView => "NO VIEW AT THIS CENTRE",
        }
    }
}

/// What the flight table says now about the flight of an open point-out, as the caller reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoBasis {
    pub owner: [u8; 8],
    pub handoff: u8,
    pub plan_id: [u8; 12],
    pub address: u32,
}

/// What the flight table says now about one flight, with the flight it names. `no_view` is set when
/// the flight is in the table but holds no view for the centre; `basis` is then not read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoGround {
    pub gufi: u128,
    pub centre: [u8; 4],
    pub basis: PoBasis,
    pub no_view: bool,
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
    /// The flight's handoff state when this was asked (0 is none).
    pub handoff: u8,
}
const _: () = assert!(core::mem::size_of::<PointOut>() == 80);

pub(crate) const FREE: PointOut = PointOut {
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
    handoff: 0,
};

/// The open point-outs of one console. Fixed size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointOutBook {
    pub(crate) slots: [PointOut; PO_CAPACITY],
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
    po_request_during(book, subject, from, to, 0, now_ms)
}

/// [`po_request`] for a flight whose handoff state is `handoff`: the point-out ends if it changes.
pub fn po_request_during(
    book: &mut PointOutBook,
    subject: PoSubject,
    from: [u8; 8],
    to: [u8; 8],
    handoff: u8,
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
        handoff,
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
    po_next_expired_except(book, now_ms, &[])
}

/// As [`po_next_expired`], passing over the entries in `kept`: those the caller could not record
/// and so keeps open. With them named, one that cannot be recorded does not hide the ones after it.
pub fn po_next_expired_except(
    book: &mut PointOutBook,
    now_ms: i64,
    kept: &[PointOut],
) -> Option<PoTransition> {
    let slot = book.slots.iter_mut().find(|s| {
        let entry: &PointOut = s;
        entry.state == PoState::Open && po_due(entry, now_ms) && !kept.contains(entry)
    })?;
    let done = transition(slot, PoEvent::Expire, PoState::Expired, now_ms);
    *slot = FREE;
    Some(done)
}

/// Why the open `entry` has ended, given what the flight table says now (`None` when the flight is
/// gone). The first that holds, in this order: no flight, a plan or address that is not the one
/// asked about, an owner that is not the requester, a handoff state that moved.
pub fn po_stale_reason(entry: &PointOut, now: Option<&PoBasis>) -> Option<PoEnd> {
    let Some(now) = now else {
        return Some(PoEnd::FlightDropped);
    };
    if now.plan_id != entry.subject.plan_id || now.address != entry.subject.address {
        Some(PoEnd::PlanReplaced)
    } else if now.owner != entry.from {
        Some(PoEnd::OwnerChanged)
    } else if now.handoff != entry.handoff {
        Some(PoEnd::HandedOff)
    } else {
        None
    }
}

/// Ends the first open point-out whose flight no longer is what it was asked about, by
/// [`po_stale_reason`], if any. `grounds` holds what the table says of each flight that is still
/// in it (a flight with no row there is gone). The caller calls it until it returns `None`,
/// auditing each transition with its reason.
pub fn po_next_stale(
    book: &mut PointOutBook,
    now_ms: i64,
    grounds: &[PoGround],
) -> Option<(PoTransition, PoEnd)> {
    po_next_stale_except(book, now_ms, grounds, &[])
}

/// As [`po_next_stale`], passing over the entries in `kept`: those the caller could not record and
/// so keeps open. With them named, one that cannot be recorded does not hide the ones after it.
pub fn po_next_stale_except(
    book: &mut PointOutBook,
    now_ms: i64,
    grounds: &[PoGround],
    kept: &[PointOut],
) -> Option<(PoTransition, PoEnd)> {
    let (at, why) = book.slots.iter().enumerate().find_map(|(at, s)| {
        if s.state != PoState::Open || kept.contains(s) {
            return None;
        }
        let ground = grounds
            .iter()
            .find(|g| g.gufi == s.subject.gufi && g.centre == s.subject.centre);
        if ground.is_some_and(|g| g.no_view) {
            return Some((at, PoEnd::NoView));
        }
        po_stale_reason(s, ground.map(|g| &g.basis)).map(|why| (at, why))
    })?;
    let slot = book.slots.get_mut(at)?;
    let done = transition(slot, PoEvent::End, PoState::Ended, now_ms);
    *slot = FREE;
    Some((done, why))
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

    // REQ: OA-FLT-070
    #[test]
    fn the_check_takes_a_request_at_the_epoch_and_finds_a_twin_at_any_distance() {
        let mut book = po_new();
        po_request(&mut book, PoSubject::default(), A, B, 0).unwrap();
        assert!(po_check(&book), "a request at time 0 is sound");
        // The twin of slot 0 in the next slot, a far one, and the last one.
        for twin in [1, 5, PO_CAPACITY - 1] {
            let mut broken = book.clone();
            broken.slots[twin] = broken.slots[0];
            assert!(!po_check(&broken), "twin in slot {twin}");
        }
        // A twin whose first copy is not slot 0: the pair 3 and 62 is found from slot 3.
        let mut broken = po_new();
        broken.slots[3] = book.slots[0];
        broken.slots[62] = book.slots[0];
        assert!(!po_check(&broken));
        // Different flights in neighbouring slots are sound, as are two positions of one flight.
        let mut sound = po_new();
        sound.slots[3] = book.slots[0];
        sound.slots[4] = book.slots[0];
        sound.slots[4].subject.gufi = 1;
        sound.slots[5] = book.slots[0];
        sound.slots[5].to = *b"SECTOR3\0";
        assert!(po_check(&sound));
        // An ended point-out is not a state a book keeps.
        let mut ended = open_one();
        ended.slots[0].state = PoState::Ended;
        assert!(!po_check(&ended));
    }
}

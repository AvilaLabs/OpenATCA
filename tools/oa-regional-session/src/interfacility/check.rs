//! The standing check of each flight with each neighbour (OA-IFC-032). Each side states what its
//! own table holds of a flight when that changes and every [`STATE_EVERY_MS`], and compares each
//! statement of the other with its own table as it then is. A flight that goes [`TELL_AFTER_MS`]
//! without a statement that agrees is told to our controller and marked in doubt, and told again
//! every [`TELL_AGAIN_MS`] until one agrees, settled by voice or not. The check knows nothing of
//! the exchange: how the two came to differ, or what was told of it before, changes nothing here.
//!
//! A flight a neighbour states that is not bound here is answered from the table all the same: by
//! its GUFI, else by its whole identity. One found by neither is not held, unless a flight here
//! has all but one of the four parts of the identity: that is said to be another flight, which
//! agrees with nothing. While such a flight is in doubt we state it too, so that the doubt ends
//! though the neighbour has it bound no longer.
//!
//! A flight that ends here is bound no longer, but its check goes on: we state that we do not hold
//! it till the neighbour answers that, or states the flight itself, with a statement that agrees, or our
//! controller has been told. The neighbour may not have it bound, and would else go on believing that
//! we have it. With a neighbour that never spoke of it we go on, but tell of it once.

use super::find::Found;
use super::notices::Telling;
use super::state::{flight_id_put, flight_id_take, handoff_put, handoff_take};
use super::{picture, Interfacility};
use crate::flight::{flight_record, FlightDriver};
use crate::state_column::{option_decode, option_encode};
use crate::FlightOperation;
use oa_field_codec::{CodecError, Dec, Enc};
use oa_flight::{flight_is_live, Flight, FlightKey, DOUBT_HANDOFF, HO_NONE, HO_OFFERED};
use oa_flight::{flight_key_decode, flight_key_encode};
use oa_ifc::notice::differs_notice;
use oa_ifc::{
    agree, Body, FlightId, Held, Holder, LinkState, Message, Offer, Outbox, Unit, STATE_EVERY_MS,
    TELL_AFTER_MS, TELL_AGAIN_MS,
};

/// The most flights a neighbour states that are not bound here (our own limit: what a neighbour
/// can have bound at once).
const MAX_ASKED: usize = super::MAX_BOUND;

const NOT_HELD: Held = Held {
    holder: Holder::NotHeld,
    offer: None,
};

fn held_put(enc: &mut Enc, held: &Held) {
    let Held { holder, offer } = held;
    let (tag, unit) = match holder {
        Holder::NotHeld => (0, None),
        Holder::Nobody => (1, None),
        Holder::LetGo => (2, None),
        Holder::Another => (3, None),
        Holder::Unlike => (4, None),
        Holder::Unit(unit) => (5, Some(unit)),
    };
    enc.u8(tag);
    if let Some(unit) = unit {
        enc.raw(unit);
    }
    option_encode(enc, offer.as_ref(), |enc, Offer { by, id }| {
        enc.raw(by);
        option_encode(enc, *id, handoff_put);
    });
}

fn held_take(dec: &mut Dec<'_>) -> Result<Held, CodecError> {
    let holder = match dec.u8()? {
        0 => Holder::NotHeld,
        1 => Holder::Nobody,
        2 => Holder::LetGo,
        3 => Holder::Another,
        4 => Holder::Unlike,
        5 => Holder::Unit(dec.arr()?),
        tag => return Err(CodecError::UnknownTag("neighbours.holder", tag)),
    };
    let offer = option_decode(dec, |dec| {
        Ok(Offer {
            by: dec.arr()?,
            id: option_decode(dec, handoff_take)?,
        })
    })?;
    Ok(Held { holder, offer })
}

/// The check of one flight with one neighbour.
#[derive(Clone, Copy, Debug)]
pub(super) struct Check {
    /// The flight of our table it is about, none when the neighbour states one we do not find.
    key: Option<FlightKey>,
    /// The flight is bound here: we state it. Else the neighbour does, and we answer; we state it
    /// too while it is in doubt or `ending`.
    bound: bool,
    /// It was bound here and has ended, which the neighbour is not known to have heard.
    ending: bool,
    /// The flight as our statements name it, or as the neighbour's do when it is not bound here.
    pub(super) named: (u128, FlightId),
    /// When a statement last agreed, or the check began; none until the time is known.
    agreed_ms: Option<i64>,
    /// The last statement heard did not agree.
    differs: bool,
    /// The neighbour's latest statement on this connection, by its count.
    theirs: Option<(u32, Held)>,
    heard_ms: i64,
    /// What we last stated, or answered.
    ours: Option<Held>,
    /// The number of the last statement we made that is not an answer.
    number: Option<u16>,
    due_ms: i64,
    told_ms: Option<i64>,
    /// The handoff is held in doubt on account of this neighbour.
    doubt: bool,
    /// Somebody has had the flight since the check began, by our table or the neighbour's word.
    had: bool,
}

impl Check {
    /// The flight of a check of a flight bound here.
    pub(super) fn bound_flight(&self) -> Option<FlightKey> {
        self.key.filter(|_| self.bound)
    }

    pub(super) fn state_encode(&self, enc: &mut Enc) {
        // Taken apart with no `..`, so that a new field is judged.
        let Check {
            key,
            bound,
            ending,
            named,
            agreed_ms,
            differs,
            theirs,
            heard_ms,
            ours,
            number,
            due_ms,
            told_ms,
            doubt,
            had,
        } = self;
        option_encode(enc, key.as_ref(), |enc, key| flight_key_encode(key, enc));
        enc.bool(*bound);
        enc.bool(*ending);
        enc.u128(named.0);
        flight_id_put(enc, &named.1);
        option_encode(enc, *agreed_ms, Enc::i64);
        enc.bool(*differs);
        option_encode(enc, theirs.as_ref(), |enc, (count, held)| {
            enc.u32(*count);
            held_put(enc, held);
        });
        enc.i64(*heard_ms);
        option_encode(enc, ours.as_ref(), held_put);
        option_encode(enc, *number, Enc::u16);
        enc.i64(*due_ms);
        option_encode(enc, *told_ms, Enc::i64);
        enc.bool(*doubt);
        enc.bool(*had);
    }

    pub(super) fn state_decode(dec: &mut Dec<'_>) -> Result<Check, CodecError> {
        Ok(Check {
            key: option_decode(dec, flight_key_decode)?,
            bound: dec.bool()?,
            ending: dec.bool()?,
            named: (dec.u128()?, flight_id_take(dec)?),
            agreed_ms: option_decode(dec, Dec::i64)?,
            differs: dec.bool()?,
            theirs: option_decode(dec, |dec| Ok((dec.u32()?, held_take(dec)?)))?,
            heard_ms: dec.i64()?,
            ours: option_decode(dec, held_take)?,
            number: option_decode(dec, Dec::u16)?,
            due_ms: dec.i64()?,
            told_ms: option_decode(dec, Dec::i64)?,
            doubt: dec.bool()?,
            had: dec.bool()?,
        })
    }

    /// A tick states it, and its flight is found by what it is called.
    pub(super) const fn looked_for(&self) -> bool {
        !self.bound && (self.ending || self.doubt)
    }
}

impl Interfacility {
    /// Starts the check of a bound flight with every neighbour that has none, and gives those it
    /// has the flight's present name. A check of the flight from before it was bound goes on: its
    /// times, its doubt and what was told of it are kept, and what is held is stated again.
    pub(super) fn watch(&mut self, key: FlightKey, flight: FlightId) {
        let named = (key.gufi, flight);
        for n in &mut self.neighbours {
            let mut before: Option<Check> = None;
            n.checks.retain(|c| {
                let same = !c.bound && (c.key == Some(key) || c.named == named);
                if same && before.is_none_or(|b| c.agreed_ms < b.agreed_ms) {
                    before = Some(*c);
                }
                !same
            });
            match n.checks.iter_mut().find(|c| c.key == Some(key)) {
                Some(check) => check.named = named,
                None => n.checks.push(Check {
                    key: Some(key),
                    bound: true,
                    ending: false,
                    named,
                    agreed_ms: before.and_then(|b| b.agreed_ms),
                    differs: before.is_some_and(|b| b.differs),
                    theirs: None,
                    heard_ms: before.map_or(0, |b| b.heard_ms),
                    ours: None,
                    number: None,
                    due_ms: 0,
                    told_ms: before.and_then(|b| b.told_ms),
                    doubt: before.is_some_and(|b| b.doubt),
                    had: false,
                }),
            }
        }
    }

    /// The bound flight has ended. A neighbour's check of it stays till it is over; past
    /// [`super::MAX_BOUND`] of them the oldest goes, and is told if it was not.
    pub(super) fn unwatch(&mut self, key: FlightKey) {
        for neighbour in 0..self.neighbours.len() {
            let Some(n) = self.neighbours.get_mut(neighbour) else {
                return;
            };
            let full = n.checks.iter().filter(|c| c.ending).count() >= super::MAX_BOUND;
            let oldest = n.checks.iter().position(|c| full && c.ending);
            let gone = oldest.map(|at| n.checks.remove(at));
            for check in n
                .checks
                .iter_mut()
                .filter(|c| c.bound && c.key == Some(key))
            {
                check.bound = false;
                check.ending = true;
                if check.heard_ms == 0 {
                    check.told_ms = None;
                }
            }
            if let Some(check) = gone.filter(|c| c.told_ms.is_none()) {
                let peer = self.peer(neighbour);
                self.tell_no_room(peer, &check.named.1);
            }
        }
    }

    /// There is no room for the check of a flight.
    fn tell_no_room(&mut self, peer: Unit, flight: &FlightId) {
        let what = (super::Kind::HandoffFail, true);
        self.tell(peer, what, flight, super::NO_ROOM);
    }

    /// The link is lost or closed: what was stated on it is no longer the neighbour's word. How
    /// long ago a flight was agreed is kept.
    pub(super) fn forget_statements(&mut self, neighbour: usize) {
        if let Some(n) = self.neighbours.get_mut(neighbour) {
            for check in &mut n.checks {
                check.theirs = None;
                check.ours = None;
            }
        }
    }

    /// What our table holds of a flight, as far as it concerns the neighbour.
    fn held(&self, neighbour: usize, record: Option<&Flight>) -> Held {
        let Some(f) = record.filter(|f| flight_is_live(f)) else {
            return NOT_HELD;
        };
        let holder = self.holder(f);
        let peer = self.peer(neighbour);
        let offer = Some((f.ho_state, f.ho_from, f.ho_to))
            .filter(|p| p.0 == HO_OFFERED)
            .and_then(|p| self.between(peer, p))
            .map(|ours| Offer {
                by: if ours { self.local } else { peer },
                id: self
                    .entries(neighbour)
                    .iter()
                    .find(|o| o.key == f.key && o.ours == ours && o.pending())
                    .and_then(|o| o.hid),
            });
        Held { holder, offer }
    }

    /// The flight of our table a check is about, and what we hold of it. A flight that nobody has
    /// and somebody had is let go of.
    fn here(
        &self,
        neighbour: usize,
        flights: &FlightDriver,
        check: &Check,
        found: Found,
    ) -> (Option<FlightKey>, Held) {
        let found = match check.key {
            Some(key) if check.bound => Found::Here(key),
            _ => found,
        };
        match found {
            Found::Here(key) => {
                let record = flight_record(flights, &key);
                let mut held = self.held(neighbour, record.as_ref());
                if check.had && held.holder == Holder::Nobody {
                    held.holder = Holder::LetGo;
                }
                (Some(key), held)
            }
            Found::Unlike => (
                None,
                Held {
                    holder: Holder::Unlike,
                    offer: None,
                },
            ),
            Found::Nowhere => (None, NOT_HELD),
        }
    }

    /// The neighbour states what it holds of a flight.
    pub(super) fn stated(
        &mut self,
        neighbour: usize,
        message: &Message,
        flights: &mut FlightDriver,
    ) {
        let Body::Holding {
            gufi,
            flight,
            count,
            held,
        } = message.body
        else {
            return;
        };
        let named = (gufi, flight);
        let answers_us = message.header.reference.is_some();
        let found = self.find(flights, named);
        let here = match found {
            Found::Here(key) => Some(key),
            _ => None,
        };
        let now = self.served();
        let Some(n) = self.neighbours.get_mut(neighbour) else {
            return;
        };
        // The bound check of the flight has the statement, whatever name it carries; else the check
        // of that name or GUFI, which takes the name: the neighbour may have amended the flight. An
        // answer names it as we did.
        let place = |is: &dyn Fn(&Check) -> bool| n.checks.iter().position(is);
        let at = place(&|c| c.bound && here.is_some() && c.key == here)
            .or_else(|| place(&|c| (answers_us || !c.bound) && c.named == named))
            .or_else(|| place(&|c| !c.bound && gufi != 0 && c.named.0 == gufi));
        let at = match at {
            Some(at) => at,
            None if answers_us => return,
            None if n.checks.iter().filter(|c| !c.bound && !c.ending).count() >= MAX_ASKED => {
                let peer = n.name;
                self.tell_no_room(peer, &flight);
                return;
            }
            None => {
                n.checks.push(Check {
                    key: here,
                    bound: false,
                    ending: false,
                    named,
                    agreed_ms: Some(now),
                    differs: false,
                    theirs: None,
                    heard_ms: now,
                    ours: None,
                    number: None,
                    due_ms: 0,
                    told_ms: None,
                    doubt: false,
                    had: false,
                });
                n.checks.len() - 1
            }
        };
        // Another check of that name, from before the flight was found here, is no longer kept.
        for (i, other) in n.checks.iter_mut().enumerate() {
            other.differs &= i == at || other.named != named;
        }
        let Some(mut check) = self.check(neighbour, at) else {
            return;
        };
        // A statement overtaken by a later one says nothing but that somebody had the flight.
        check.had |= somebody(&held);
        if check.theirs.is_some_and(|(last, _)| !later(count, last)) {
            self.set_check(neighbour, at, check);
            return;
        }
        let (key, ours) = self.here(neighbour, flights, &check, found);
        check.had |= somebody(&ours);
        check.key = key;
        check.theirs = Some((count, held));
        check.heard_ms = now;
        if !check.bound && !answers_us {
            check.named = named;
        }
        let agreed = agree(&ours, self.local, &held, self.peer(neighbour));
        check.differs = !agreed;
        if agreed {
            check.agreed_ms = Some(now);
            check.told_ms = None;
        }
        // Over for a flight that has ended here: the answer to our last statement agrees (one to an
        // earlier statement may be from before the end), or what the neighbour states by itself does.
        let last = message.header.reference == check.number;
        check.ending &= !(agreed && (last || !answers_us));
        let settled = agreed && std::mem::take(&mut check.doubt);
        let answer = !check.bound && !answers_us;
        if answer {
            check.ours = Some(ours);
        }
        self.set_check(neighbour, at, check);
        if settled {
            self.unmark(flights, check.key);
        }
        if answer {
            self.state(neighbour, Some(message.header.number), named, ours);
        }
    }

    fn check(&self, neighbour: usize, at: usize) -> Option<Check> {
        self.neighbours.get(neighbour)?.checks.get(at).copied()
    }

    fn set_check(&mut self, neighbour: usize, at: usize, check: Check) {
        if let Some(slot) = self
            .neighbours
            .get_mut(neighbour)
            .and_then(|n| n.checks.get_mut(at))
        {
            *slot = check;
        }
    }

    fn state(
        &mut self,
        neighbour: usize,
        answers: Option<u16>,
        named: (u128, FlightId),
        held: Held,
    ) -> Option<u16> {
        let mut out = Outbox::new();
        let number = self.neighbours.get_mut(neighbour).and_then(|n| {
            n.stated = n.stated.wrapping_add(1);
            n.link
                .state_held(answers, named, n.stated, held, &mut out)
                .ok()
        });
        self.flush(neighbour, &out, None);
        number
    }

    /// The standing check of every flight with every neighbour.
    pub(super) fn check_all(&mut self, flights: &mut FlightDriver) {
        self.drop_checks();
        let found = self.find_all(flights);
        for (neighbour, found) in found.iter().enumerate() {
            self.run_checks(neighbour, found, flights);
        }
    }

    /// A flight not bound here is the neighbour's to state; one it states no longer goes, but for one
    /// in doubt, one on which the two last differed, or one that has ended here and is not over.
    fn drop_checks(&mut self) {
        let now = self.served();
        let up = |n: &&mut super::Neighbour| n.link.state() == LinkState::Up;
        for n in self.neighbours.iter_mut().filter(up) {
            n.checks.retain(|c| {
                let kept = c.bound || c.ending || c.doubt || c.differs;
                kept || now.saturating_sub(c.heard_ms) < TELL_AFTER_MS
            });
        }
    }

    /// The time has come: states what is due or has changed, marks each flight that has gone too
    /// long without a statement that agrees, and tells of those that have waited longest for a
    /// telling, as many as there is room for; the others wait for the next tick. Nothing is stated
    /// or told on a link that is not up: that is told as a lost link. `found` has the place of each
    /// check's flight in our table.
    fn run_checks(&mut self, neighbour: usize, found: &[Found], flights: &mut FlightDriver) {
        let now = self.served();
        let Some(n) = self.neighbours.get(neighbour) else {
            return;
        };
        if n.link.state() != LinkState::Up {
            return;
        }
        let up_ms = n.up_ms;
        let mut waiting = Vec::new();
        let mut at = 0;
        while let Some(mut check) = self.check(neighbour, at) {
            if check.bound || check.ending || check.doubt {
                let found = found.get(at).copied().unwrap_or(Found::Nowhere);
                let (key, ours) = self.here(neighbour, flights, &check, found);
                check.had |= somebody(&ours);
                check.key = key;
                if check.ours != Some(ours) || now >= check.due_ms {
                    check.ours = Some(ours);
                    check.due_ms = now.saturating_add(STATE_EVERY_MS);
                    check.number = self.state(neighbour, None, check.named, ours);
                }
            }
            let agreed = *check.agreed_ms.get_or_insert(now);
            // With no word yet on this connection, the time runs from when it came up.
            let since = if check.theirs.is_some() {
                agreed
            } else {
                agreed.max(up_ms)
            };
            // One that has ended here and the neighbour never spoke of is told of once.
            let every = if check.ending && check.heard_ms == 0 {
                i64::MAX
            } else {
                TELL_AGAIN_MS
            };
            let again = check
                .told_ms
                .map_or(i64::MIN, |told| told.saturating_add(every));
            let due = since.saturating_add(TELL_AFTER_MS).max(again);
            let marked = check.doubt;
            check.doubt |= now >= due;
            self.set_check(neighbour, at, check);
            if now >= due {
                waiting.push((due, at));
                if !marked {
                    self.mark(flights, check.key);
                }
            }
            at += 1;
        }
        waiting.sort_unstable();
        waiting.truncate(self.notice_room(self.peer(neighbour)));
        for (_, at) in waiting {
            self.tell_apart(neighbour, at, now);
        }
    }

    fn tell_apart(&mut self, neighbour: usize, at: usize, now: i64) {
        let Some(mut check) = self.check(neighbour, at) else {
            return;
        };
        check.told_ms = Some(now);
        check.ending &= check.heard_ms == 0;
        self.set_check(neighbour, at, check);
        let peer = self.peer(neighbour);
        let ours = check.ours.unwrap_or(NOT_HELD);
        let theirs = check.theirs.map(|t| t.1);
        let notice = differs_notice(&check.named.1, &self.local, &ours, &peer, theirs.as_ref());
        let telling = Telling {
            key: check.key,
            named: check.named,
            told_ms: now,
        };
        self.push_telling(peer, notice.as_str(), telling);
    }

    /// The telling was pushed out before it was taken: the flight is told of again, before any that
    /// has waited less.
    pub(super) fn untell(&mut self, peer: Unit, telling: &Telling) {
        let checks = self.neighbours.iter_mut().filter(|n| n.name == peer);
        for check in checks.flat_map(|n| &mut n.checks) {
            let same =
                check.named == telling.named || check.key.is_some() && check.key == telling.key;
            if same && check.told_ms == Some(telling.told_ms) {
                check.told_ms = None;
            }
        }
    }

    // ---- the mark on the flight ----

    /// The handoff of a bound flight is in doubt with this neighbour until a statement of its
    /// agrees, or the controller settles it.
    pub(super) fn doubt_handoff(
        &mut self,
        flights: &mut FlightDriver,
        neighbour: usize,
        key: FlightKey,
    ) {
        if let Some(check) = self
            .neighbours
            .get_mut(neighbour)
            .and_then(|n| n.checks.iter_mut().find(|c| c.key == Some(key)))
        {
            check.doubt = true;
        }
        self.mark(flights, Some(key));
    }

    /// Marks the flight in the table. A handoff the table holds with a unit we have no exchange
    /// with is left alone: the notice alone says it.
    fn mark(&mut self, flights: &mut FlightDriver, key: Option<FlightKey>) {
        let Some(key) = key else { return };
        let anothers = picture(flights, &key)
            .is_some_and(|p| p.0 != HO_NONE && self.with_neighbour(p).is_none());
        let live = flight_record(flights, &key).is_some_and(|f| flight_is_live(&f));
        // One that stands already is ours, or a source's own.
        let stands = in_doubt(flights, &key);
        if live && !anothers && !stands && self.write_mark(flights, key, true) {
            self.marked.retain(|k| *k != key);
            self.marked.push(key);
        }
    }

    /// Takes our mark off a flight whose doubt with one neighbour has ended; a mark a source of the
    /// table set stays. Where the doubt stands with another neighbour, [`Self::hold_doubts`] puts it
    /// back before the call returns.
    fn unmark(&mut self, flights: &mut FlightDriver, key: Option<FlightKey>) {
        if let Some(key) = key.filter(|key| self.marked.contains(key) && in_doubt(flights, key)) {
            self.write_mark(flights, key, false);
        }
    }

    fn write_mark(&mut self, flights: &mut FlightDriver, key: FlightKey, stands: bool) -> bool {
        self.apply(
            flights,
            FlightOperation::DoubtByKey {
                key,
                mask: DOUBT_HANDOFF,
                stands,
            },
        )
    }

    /// Marks again each doubt that stands, which an operation restating the handoff has taken off
    /// the table.
    pub(super) fn hold_doubts(&mut self, flights: &mut FlightDriver) {
        self.marked.retain(|key| in_doubt(flights, key));
        let standing: Vec<FlightKey> = self
            .neighbours
            .iter()
            .flat_map(|n| &n.checks)
            .filter(|c| c.doubt)
            .filter_map(|c| c.key)
            .filter(|key| flight_record(flights, key).is_some_and(|f| f.doubt & DOUBT_HANDOFF == 0))
            .collect();
        for key in standing {
            self.mark(flights, Some(key));
        }
    }

    /// The controller settles the flight's handoff: the mark comes off, and what still differs is
    /// told again after [`TELL_AGAIN_MS`]. Whether there was a mark and the table took it off.
    pub(super) fn settle(
        &mut self,
        flights: &mut FlightDriver,
        key: FlightKey,
    ) -> Result<(), super::IfcError> {
        if !in_doubt(flights, &key) {
            return Err(super::IfcError::NothingOpen);
        }
        if !self.write_mark(flights, key, false) {
            return Err(super::IfcError::Refused);
        }
        let now = self.served();
        for check in self.neighbours.iter_mut().flat_map(|n| &mut n.checks) {
            if check.key == Some(key) {
                check.doubt = false;
                check.differs = false;
                check.told_ms = Some(now);
            }
        }
        Ok(())
    }
}

/// Whether a live flight's handoff is marked in doubt, by whomever.
fn in_doubt(flights: &FlightDriver, key: &FlightKey) -> bool {
    flight_record(flights, key).is_some_and(|f| flight_is_live(&f) && f.doubt & DOUBT_HANDOFF != 0)
}

/// Whether a statement was made after another, by their counts, which begin again after the last.
const fn later(count: u32, last: u32) -> bool {
    let ahead = count.wrapping_sub(last);
    ahead != 0 && ahead < 1 << 31
}

/// Whether a statement has somebody with the flight, or says that somebody had it.
const fn somebody(held: &Held) -> bool {
    matches!(
        held.holder,
        Holder::Unit(_) | Holder::Another | Holder::LetGo
    )
}

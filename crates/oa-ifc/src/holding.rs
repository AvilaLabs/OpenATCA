//! The standing check of a flight between two facilities (OA-IFC-032): what each states of it,
//! when two statements are the same belief, and the times of the check.
//!
//! Each side states what its own table holds of a flight, on every change and at a fixed interval,
//! whatever was sent before. The other compares it with its own table. A flight that has gone
//! [`TELL_AFTER_MS`] without a statement that agrees is told to the controller, whether the
//! statements differ or none came, and told again every [`TELL_AGAIN_MS`] until one agrees. How the
//! two came to differ is not asked.

use crate::link::{RETRIES, TRANSFER_REPLY_MS};
use crate::message::{Held, Holder, Unit};

/// How often each flight is stated (ours): 64 flights are 6.4 statements a second on a link, about
/// one kilobyte a second.
pub const STATE_EVERY_MS: i64 = 10_000;
/// How long a flight may go with no statement that agrees (ours, from the times of the exchange).
/// An exchange in good order may take every one of its sends, 18 s, during which the tables differ;
/// the last statement that agreed may be one interval older than its start, and the first after
/// its end may be lost.
pub const TELL_AFTER_MS: i64 = TRANSFER_REPLY_MS * (RETRIES as i64 + 1) + 2 * STATE_EVERY_MS;
/// How often it is told again while it stands, settled by voice or not (ours).
pub const TELL_AGAIN_MS: i64 = 60_000;

/// Whether what we hold and what the neighbour states are the same belief about who has the
/// flight, with the same handoff open between us.
///
/// A side that does not hold the flight, or knows no owner, agrees with any holder but itself: it
/// need not know who has the flight, only not be thought to. With no holder on either side they
/// agree, unless one of them says that somebody had it: then the flight was let go of.
///
/// Another facility is neither of the two, so it agrees with no statement that one of them has the
/// flight. Two sides that both say another, or one that says it and one that names a third, are
/// taken to mean the same one.
pub fn agree(ours: &Held, us: Unit, theirs: &Held, them: Unit) -> bool {
    let holder = match (ours.holder, theirs.holder) {
        (Holder::Unlike, _) | (_, Holder::Unlike) => false,
        (Holder::Unit(a), Holder::Unit(b)) => a == b,
        (Holder::Unit(named), Holder::Another) | (Holder::Another, Holder::Unit(named)) => {
            named != us && named != them
        }
        (Holder::Unit(named), _) => named != them,
        (_, Holder::Unit(named)) => named != us,
        (Holder::Another, _) | (_, Holder::Another) => true,
        (Holder::LetGo, _) | (_, Holder::LetGo) => false,
        (Holder::NotHeld | Holder::Nobody, Holder::NotHeld | Holder::Nobody) => true,
    };
    holder && ours.offer == theirs.offer
}

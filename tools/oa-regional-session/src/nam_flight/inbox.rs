//! The MIS messages received (OA-NAM-042): a free-text message to a functional position or to
//! the position responsible for a flight at another facility (NAS-IC-21009205 Rev G, Part II
//! 3.3.1 Table 10). The flight core models no message, so the runtime holds the last few here,
//! reads them through [`nam_flight_notices`] and publishes them on every frame
//! (`RegionalFrame::nam_notices`).

use super::*;

/// The most MIS messages held. A new one past it takes the room of the oldest, which is counted
/// ([`nam_flight_notices_overwritten`]) and shown beside the list, so a message is never lost
/// without a trace. Ours: the ICD gives no bound; a message is a line to a controller, and a
/// controller who has not read 32 of them has other things to coordinate by voice.
pub const MAX_MIS_HELD: usize = 32;

/// To whom a MIS is addressed: Field 07(a) is a flight identification or a functional address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MisAddressee {
    /// The position responsible for this flight. The callsign is as the message wrote it: it is
    /// never used to find or join a flight.
    Flight(String),
    /// A functional position, as the message wrote it after the oblique stroke.
    Functional(String),
}

/// One MIS received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MisNotice {
    /// The facility that sent it.
    pub sender: [u8; 4],
    /// Its message number.
    pub number: u16,
    /// When it was received, milliseconds since 1970-01-01 UTC.
    pub received_ms: i64,
    pub addressee: MisAddressee,
    /// The text after `RMK/` in Field 18.
    pub text: String,
}

impl MisNotice {
    /// The notice of `message`, a MIS received at `received_ms`, or `None` when it has no usable
    /// Field 07 or no remark.
    pub(super) fn from_message(message: &Message, received_ms: i64) -> Option<Self> {
        let addressee = match &message.f07.as_ref()?.ident {
            model::Ident::Acid(text) => MisAddressee::Flight(text.clone()),
            model::Ident::Functional(text) => MisAddressee::Functional(text.clone()),
        };
        let model::Field18::Items(items) = message.f18.as_ref()? else {
            return None;
        };
        let remark = items.iter().find(|item| item.name == "RMK")?;
        Some(Self {
            sender: message.header.id.sender.0,
            number: message.header.id.number,
            received_ms,
            addressee,
            text: remark.text.clone(),
        })
    }
}

impl NamFlightRuntime {
    /// Holds `notice` as the newest, dropping the oldest when [`MAX_MIS_HELD`] are held.
    pub(super) fn commit_notice(&mut self, notice: MisNotice) {
        if self.notices.len() >= MAX_MIS_HELD {
            self.notices.remove(0);
            self.notices_overwritten = self.notices_overwritten.saturating_add(1);
        }
        self.notices.push(notice);
    }
}

/// The MIS messages held, oldest first.
pub fn nam_flight_notices(runtime: &NamFlightRuntime) -> &[MisNotice] {
    &runtime.notices
}

/// How many MIS messages have been dropped from the list for a newer one.
pub fn nam_flight_notices_overwritten(runtime: &NamFlightRuntime) -> u64 {
    runtime.notices_overwritten
}

impl NamFlightRuntime {
    /// Whether no NAM message has left anything here: no plan and nothing hung on one, no notice,
    /// no count and no message number.
    pub(crate) fn holds_nothing(&self) -> bool {
        let Self {
            plans,
            estimates,
            aircraft,
            notices,
            notices_overwritten,
            transfers,
            abi_refused_after_transfer,
            capacity: _,
            last_applied_number,
        } = self;
        plans.is_empty()
            && estimates.is_empty()
            && aircraft.is_empty()
            && notices.is_empty()
            && *notices_overwritten == 0
            && transfers.is_empty()
            && *abi_refused_after_transfer == 0
            && last_applied_number.is_none()
    }
}

#[cfg(test)]
impl NamFlightRuntime {
    /// For the state's refusal table: as after a MIS notice that was overwritten, so that the
    /// table needs no peer session.
    pub(crate) fn mark_received(&mut self) {
        self.notices_overwritten = 1;
    }
}

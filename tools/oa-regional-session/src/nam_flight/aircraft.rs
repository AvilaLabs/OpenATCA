//! The aircraft data of a filed plan, from the NAM messages that carry it (OA-NAM-041,
//! OA-NAM-040): Field 08 (flight rules and type of flight), Field 09 (number, type and wake
//! category), Field 10 (equipment) and Field 18 (other information), each held as the message
//! wrote it. The flight core models none of them, so they are held here beside the plan and read
//! through [`nam_flight_aircraft`]. A plan's callsign is a fixed field of the plan itself.

use super::*;

/// The longest callsign kept: Field 07(a) holds two to seven characters, so none is cut.
pub(super) const CALLSIGN_BYTES: usize = 8;

/// The aircraft data of one plan: each part is `None` until a message carries it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AircraftData {
    pub rules: Option<model::Field08>,
    pub aircraft: Option<model::Field09>,
    pub equipment: Option<model::Field10>,
    pub other: Option<model::Field18>,
}

impl AircraftData {
    /// The parts a message carries in its own Fields 08, 09, 10 and 18: an FPL or a CPL.
    pub(super) fn from_fields(message: &Message) -> Self {
        Self {
            rules: message.f08,
            aircraft: message.f09.clone(),
            equipment: message.f10.clone(),
            other: message.f18.clone(),
        }
    }

    /// The parts a message carries as Field 22 amendments: a CHG, a MOD or an ABI.
    pub(super) fn from_amendments(message: &Message) -> Self {
        let mut data = Self::default();
        for amendment in &message.f22 {
            match &amendment.data {
                model::AmendData::F08(field) => data.rules = Some(*field),
                model::AmendData::F09(field) => data.aircraft = Some(field.clone()),
                model::AmendData::F10(field) => data.equipment = Some(field.clone()),
                model::AmendData::F18(field) => data.other = Some(field.clone()),
                _ => {}
            }
        }
        data
    }

    /// Replaces each part `update` carries with it, and says whether any part then differs from
    /// what was held. A part the message does not carry is left as it was: Field 22 replaces the
    /// whole content of a field, never part of it (NAS-IC-21009205 Rev G, Part II B.1.3).
    pub(super) fn replace_with(&mut self, update: Self) -> bool {
        let mut changed = false;
        if let Some(rules) = update.rules {
            changed |= self.rules != Some(rules);
            self.rules = Some(rules);
        }
        if let Some(aircraft) = update.aircraft {
            changed |= self.aircraft.as_ref() != Some(&aircraft);
            self.aircraft = Some(aircraft);
        }
        if let Some(equipment) = update.equipment {
            changed |= self.equipment.as_ref() != Some(&equipment);
            self.equipment = Some(equipment);
        }
        if let Some(other) = update.other {
            changed |= self.other.as_ref() != Some(&other);
            self.other = Some(other);
        }
        changed
    }
}

/// The callsign of a message's Field 07, zero padded; `None` when it names a functional address
/// or no aircraft.
pub(super) fn message_callsign(message: &Message) -> Option<[u8; CALLSIGN_BYTES]> {
    let model::Ident::Acid(text) = &message.f07.as_ref()?.ident else {
        return None;
    };
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > CALLSIGN_BYTES {
        return None;
    }
    let mut callsign = [0u8; CALLSIGN_BYTES];
    callsign.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some(callsign)
}

/// The callsign a Field 22 amendment of Field 07 gives, if the message carries one.
pub(super) fn amended_callsign(message: &Message) -> Option<[u8; CALLSIGN_BYTES]> {
    message.f22.iter().find_map(|amendment| {
        let model::AmendData::F07(field) = &amendment.data else {
            return None;
        };
        let model::Ident::Acid(text) = &field.ident else {
            return None;
        };
        let bytes = text.as_bytes();
        let mut callsign = [0u8; CALLSIGN_BYTES];
        callsign.get_mut(..bytes.len())?.copy_from_slice(bytes);
        (!bytes.is_empty()).then_some(callsign)
    })
}

/// One plan's aircraft data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AircraftRow {
    key: FlightKey,
    plan_id: [u8; 12],
    data: AircraftData,
}

impl NamFlightRuntime {
    /// Holds `data` for the plan as its aircraft data, replacing any held. Only a held plan has
    /// a row and a cancelled plan loses its own, so there are never more rows than plans.
    pub(super) fn set_aircraft(&mut self, key: FlightKey, plan_id: [u8; 12], data: AircraftData) {
        if let Some(row) = self
            .aircraft
            .iter_mut()
            .find(|row| row.key == key && row.plan_id == plan_id)
        {
            row.data = data;
        } else {
            self.aircraft.push(AircraftRow { key, plan_id, data });
        }
    }

    /// Replaces the parts of the plan's aircraft data that `update` carries and says whether any
    /// part changed; with no row yet the update becomes the row and counts as changed when it
    /// carries anything.
    pub(super) fn amend_aircraft(
        &mut self,
        key: FlightKey,
        plan_id: [u8; 12],
        update: AircraftData,
    ) -> bool {
        if let Some(row) = self
            .aircraft
            .iter_mut()
            .find(|row| row.key == key && row.plan_id == plan_id)
        {
            return row.data.replace_with(update);
        }
        let changed = update != AircraftData::default();
        self.aircraft.push(AircraftRow {
            key,
            plan_id,
            data: update,
        });
        changed
    }

    /// Forgets the plan's aircraft data: its plan was cancelled.
    pub(super) fn drop_aircraft(&mut self, key: FlightKey, plan_id: [u8; 12]) {
        self.aircraft
            .retain(|row| !(row.key == key && row.plan_id == plan_id));
    }
}

/// The aircraft data held for the plan, if any.
pub fn nam_flight_aircraft(
    runtime: &NamFlightRuntime,
    key: FlightKey,
    plan_id: [u8; 12],
) -> Option<AircraftData> {
    runtime
        .aircraft
        .iter()
        .find(|row| row.key == key && row.plan_id == plan_id)
        .map(|row| row.data.clone())
}

/// The callsign held for the plan (zero padded), if it has one.
pub fn nam_flight_callsign(
    runtime: &NamFlightRuntime,
    key: FlightKey,
    plan_id: [u8; 12],
) -> Option<[u8; 8]> {
    let index = runtime.plan_index(key, plan_id)?;
    let callsign = runtime.plans.get(index)?.callsign;
    (callsign != [0; CALLSIGN_BYTES]).then_some(callsign)
}

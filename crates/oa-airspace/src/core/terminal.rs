//! The section of a terminal facility's adaptation (OA-ASP-084): the facility, the centers it
//! works under, the codes they call its units by, and the airports it serves. **Core** (B1, B7).

use super::model::{point_kind, PointIx, Points};

/// Limit: longest facility or center identifier, the length of a session's center code.
pub const MAX_FACILITY_BYTES: usize = 4;
/// Limit: longest code a center calls a unit by.
pub const MAX_UNIT_BYTES: usize = 4;
/// Limit: most parent centers.
pub const MAX_PARENTS: usize = 8;
/// Limit: most units.
pub const MAX_UNITS: usize = 64;

/// One of the facility's units as a center calls it. A code alone is not one facility: two
/// centers may call different facilities by it.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Unit {
    pub center: String,
    pub unit: String,
}

/// The terminal facility an adaptation is of.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Terminal {
    /// The facility's own identifier (`PCT`).
    pub facility: String,
    /// The centers it works under, the preferred first; the first is the model's `artcc`.
    pub parents: Vec<String>,
    pub units: Vec<Unit>,
    /// The airport points whose approach control it provides, in order of their index.
    pub airports: Vec<PointIx>,
}

fn code(text: &str, longest: usize) -> bool {
    !text.is_empty() && text.len() <= longest && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Whether the section agrees with the model it is in: `artcc` and `points`. `Err` says what does
/// not.
pub fn check(terminal: &Terminal, artcc: &str, points: &Points) -> Result<(), String> {
    let Terminal {
        facility,
        parents,
        units,
        airports,
    } = terminal;
    if !code(facility, MAX_FACILITY_BYTES) {
        return Err(format!("facility {facility:?} is not an identifier"));
    }
    if parents.len() > MAX_PARENTS || parents.first().map(String::as_str) != Some(artcc) {
        return Err(format!(
            "the parent centers must begin with {artcc:?} and be at most {MAX_PARENTS}"
        ));
    }
    for (at, parent) in parents.iter().enumerate() {
        if !code(parent, MAX_FACILITY_BYTES) || parents.iter().skip(at + 1).any(|p| p == parent) {
            return Err(format!("parent center {parent:?} is not one, or is twice"));
        }
    }
    if units.is_empty() || units.len() > MAX_UNITS {
        return Err(format!("there must be 1 to {MAX_UNITS} units"));
    }
    for (at, unit) in units.iter().enumerate() {
        let (center, name) = (&unit.center, &unit.unit);
        if !parents.contains(center) {
            return Err(format!(
                "unit {center}:{name} is of a center that is no parent"
            ));
        }
        if !code(name, MAX_UNIT_BYTES) || units.iter().skip(at + 1).any(|u| u == unit) {
            return Err(format!("unit {center}:{name} is not one, or is twice"));
        }
    }
    let increasing = airports.windows(2).all(|w| matches!(w, [a, b] if a < b));
    if airports.is_empty() || !increasing {
        return Err("the airports must be at least one, each once, in order".to_string());
    }
    let airport = |ix: &PointIx| points.kind.get(ix.row()) == Some(&point_kind::AIRPORT);
    if !airports.iter().all(airport) {
        return Err("a served airport is not an airport of the model".to_string());
    }
    Ok(())
}

impl crate::core::model::Model {
    /// The facility the model is of: a terminal facility's own identifier, else the center's.
    pub fn facility(&self) -> &str {
        match &self.terminal {
            Some(terminal) => &terminal.facility,
            None => &self.meta.artcc,
        }
    }
}

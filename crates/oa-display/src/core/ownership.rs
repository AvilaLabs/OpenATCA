//! Controller ownership and handoff evidence (**core**, B1, B2): a caller supplies a typed,
//! already-decided ownership snapshot, and this module draws one fixed-budget status line.
//! Transport acknowledgments are deliberately absent from the input type; the supplied
//! `current_owner` is rendered unchanged in every phase.

use crate::core::font::{text_width_units, CAP_HEIGHT};
use crate::core::list::{push_text, DisplayError, DisplayList, ListCaps, ALIGN_RIGHT};
use crate::core::palette;
use crate::core::profile::{follow_size, TextSizes, TEXT_SIZES_TODAY};
use crate::core::project::Projection;
use crate::core::text::{text_clipped, text_new, text_push_char, text_push_str, text_str, TextBuf};

/// Bytes in a flight callsign or unit designator supplied to the ownership display.
pub const OWNERSHIP_ID_BYTES: usize = 8;
/// Text budget for the longest ownership status line: the stale phase with two eight-byte IDs.
/// A7.1: 64 bytes covers its 56 ASCII characters plus margin; the line is always one list text.
pub const OWNERSHIP_TEXT_BYTES: usize = 64;
/// Ownership status text, above map and traffic data.
pub const LAYER_OWNERSHIP: u8 = 13;

pub const STATUS_SIZE: u8 = 10;
const RIGHT_PAD_PX: i32 = 8;
const STATUS_TEXT_FROM_BOTTOM_PX: i32 = 42;

/// The distance of the line's top from the frame bottom at `size`: 42 px at today's size, and
/// larger text starts higher by [`follow_size`], so its bottom edge stays where today's is.
pub(crate) fn from_bottom_px(size: u8) -> Result<i32, DisplayError> {
    follow_size(STATUS_TEXT_FROM_BOTTOM_PX as u32, STATUS_SIZE, size)
        .and_then(|p| i32::try_from(p).ok())
        .ok_or(DisplayError::BadView("ownership row anchor overflows"))
}

/// The transfer state that belongs to a flight, with its current owner supplied separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold display input, one per rendered scope frame.
pub enum OwnershipPhase {
    /// No handoff is pending.
    Current,
    /// The owner offered the flight to the receiving unit; ownership has not moved.
    Offered { to: [u8; OWNERSHIP_ID_BYTES] },
    /// The receiving unit accepted, but has not yet taken control.
    Accepted { by: [u8; OWNERSHIP_ID_BYTES] },
    /// A stale offer was refused; the supplied current owner remains authoritative.
    StaleOffer { to: [u8; OWNERSHIP_ID_BYTES] },
}

/// A single flight's controller-facing ownership line. IDs are uppercase ASCII letters/digits,
/// zero padded on the right; all three IDs must be nonempty. `current_owner` always comes from the
/// ownership record, including in offered, accepted, and stale states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold display input, one per rendered scope frame.
pub struct OwnershipStatus {
    pub callsign: [u8; OWNERSHIP_ID_BYTES],
    pub current_owner: [u8; OWNERSHIP_ID_BYTES],
    pub phase: OwnershipPhase,
}

/// How the owner reads on the line. A value the source called unknown is marked, never dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold display input, one per rendered scope frame.
pub enum OwnerField {
    /// The record's owner.
    Stated([u8; OWNERSHIP_ID_BYTES]),
    /// The owner is in doubt: the last held value if there is one (`OWNER SECTOR1?`), else `OWNER ?`.
    Doubtful(Option<[u8; OWNERSHIP_ID_BYTES]>),
    /// No owner has been stated: `OWNER NONE`.
    Unstated,
}

/// How the handoff reads on the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold display input, one per rendered scope frame.
pub enum HandoffField {
    Phase(OwnershipPhase),
    /// The handoff is in doubt: `HANDOFF ?`.
    Doubtful,
}

/// What the line says, including the cases where the record cannot give a plain owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold display input, one per rendered scope frame.
pub enum OwnershipLine {
    Flight {
        callsign: [u8; OWNERSHIP_ID_BYTES],
        owner: OwnerField,
        handoff: HandoffField,
    },
    /// The flight the controller is watching is no longer held: `FLIGHT ABC101 NOT IN VIEW`.
    NotInView { callsign: [u8; OWNERSHIP_ID_BYTES] },
}

impl From<OwnershipStatus> for OwnershipLine {
    fn from(status: OwnershipStatus) -> Self {
        Self::Flight {
            callsign: status.callsign,
            owner: OwnerField::Stated(status.current_owner),
            handoff: HandoffField::Phase(status.phase),
        }
    }
}

/// Capacity for one ownership line; add this to the map's existing caps.
pub const fn ownership_caps() -> ListCaps {
    ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 1,
        text_bytes: OWNERSHIP_TEXT_BYTES,
    }
}

/// Reports whether a valid ownership line fits the supplied projection. `false` means the
/// frame is too short or too narrow; malformed status data remains an explicit error.
pub fn ownership_status_fits(
    proj: &Projection,
    status: &OwnershipStatus,
) -> Result<bool, DisplayError> {
    ownership_line_fits(proj, &OwnershipLine::from(*status))
}

/// [`ownership_status_fits`] with the line drawn at `sizes.ownership`.
pub fn ownership_status_fits_with(
    proj: &Projection,
    status: &OwnershipStatus,
    sizes: &TextSizes,
) -> Result<bool, DisplayError> {
    ownership_line_fits_with(proj, &OwnershipLine::from(*status), sizes)
}

/// [`ownership_status_fits`] for any line.
pub fn ownership_line_fits(proj: &Projection, line: &OwnershipLine) -> Result<bool, DisplayError> {
    ownership_line_fits_with(proj, line, &TEXT_SIZES_TODAY)
}

/// [`ownership_line_fits`] with the line drawn at `sizes.ownership`.
pub fn ownership_line_fits_with(
    proj: &Projection,
    line: &OwnershipLine,
    sizes: &TextSizes,
) -> Result<bool, DisplayError> {
    check_identifiers(line)?;
    if i64::from(proj.height) - i64::from(from_bottom_px(sizes.ownership)?)
        < i64::from(proj.top_inset) + 8
    {
        return Ok(false);
    }
    let mut text = text_new();
    line_text(line, &mut text);
    let content = text_str(&text);
    if text_clipped(&text) || content.len() > OWNERSHIP_TEXT_BYTES {
        return Err(DisplayError::BadView(
            "ownership status exceeds its text budget",
        ));
    }
    Ok(left16(proj, content.len(), sizes.ownership) >= 0)
}

fn check_identifiers(line: &OwnershipLine) -> Result<(), DisplayError> {
    let ok = match *line {
        OwnershipLine::NotInView { callsign } => valid_identifier(&callsign),
        OwnershipLine::Flight {
            callsign,
            owner,
            handoff,
        } => {
            let owner_ok = match owner {
                OwnerField::Stated(id) | OwnerField::Doubtful(Some(id)) => valid_identifier(&id),
                OwnerField::Doubtful(None) | OwnerField::Unstated => true,
            };
            let phase_ok = match handoff {
                HandoffField::Doubtful | HandoffField::Phase(OwnershipPhase::Current) => true,
                HandoffField::Phase(
                    OwnershipPhase::Offered { to }
                    | OwnershipPhase::StaleOffer { to }
                    | OwnershipPhase::Accepted { by: to },
                ) => valid_identifier(&to),
            };
            valid_identifier(&callsign) && owner_ok && phase_ok
        }
    };
    if ok {
        Ok(())
    } else {
        Err(DisplayError::BadView(
            "ownership identifiers must be uppercase ASCII",
        ))
    }
}

/// Sixteenths of a pixel left of the text's left edge at the right margin; negative: too wide.
fn left16(proj: &Projection, len: usize, size: u8) -> i32 {
    let text_width16 = text_width_units(len)
        .saturating_mul(i32::from(size))
        .saturating_mul(16)
        / CAP_HEIGHT;
    i32::try_from(proj.width)
        .unwrap_or(i32::MAX)
        .saturating_mul(16)
        .saturating_sub(RIGHT_PAD_PX * 16)
        .saturating_sub(text_width16)
}

fn valid_identifier(id: &[u8; OWNERSHIP_ID_BYTES]) -> bool {
    let mut ended = false;
    let mut present = false;
    for &byte in id {
        if byte == 0 {
            ended = true;
        } else if ended || !(byte.is_ascii_uppercase() || byte.is_ascii_digit()) {
            return false;
        } else {
            present = true;
        }
    }
    present
}

fn add_identifier(b: &mut TextBuf, id: &[u8; OWNERSHIP_ID_BYTES]) {
    for &byte in id {
        if byte == 0 {
            break;
        }
        text_push_char(b, byte);
    }
}

fn line_text(line: &OwnershipLine, b: &mut TextBuf) -> u8 {
    text_push_str(b, "FLIGHT ");
    match *line {
        OwnershipLine::NotInView { callsign } => {
            add_identifier(b, &callsign);
            text_push_str(b, " NOT IN VIEW");
            palette::ALERT
        }
        OwnershipLine::Flight {
            callsign,
            owner,
            handoff,
        } => {
            add_identifier(b, &callsign);
            text_push_str(b, " OWNER ");
            let mut colour = palette::TARGET;
            match owner {
                OwnerField::Stated(id) => add_identifier(b, &id),
                OwnerField::Doubtful(value) => {
                    if let Some(id) = value {
                        add_identifier(b, &id);
                    }
                    text_push_char(b, b'?');
                    colour = palette::ALERT;
                }
                OwnerField::Unstated => {
                    text_push_str(b, "NONE");
                    return palette::ALERT;
                }
            }
            match handoff {
                HandoffField::Doubtful => {
                    text_push_str(b, " | HANDOFF ?");
                    palette::ALERT
                }
                HandoffField::Phase(phase) => {
                    let phase_colour = phase_text(phase, b);
                    if colour == palette::ALERT {
                        colour
                    } else {
                        phase_colour
                    }
                }
            }
        }
    }
}

fn phase_text(phase: OwnershipPhase, b: &mut TextBuf) -> u8 {
    match phase {
        OwnershipPhase::Current => {
            text_push_str(b, " | CURRENT");
            palette::TARGET
        }
        OwnershipPhase::Offered { to } => {
            text_push_str(b, " | OFFERED TO ");
            add_identifier(b, &to);
            palette::HANDOFF_OFFERED
        }
        OwnershipPhase::Accepted { by } => {
            text_push_str(b, " | ACCEPTED BY ");
            add_identifier(b, &by);
            palette::HANDOFF_ACCEPTED
        }
        OwnershipPhase::StaleOffer { to } => {
            text_push_str(b, " | STALE OFFER TO ");
            add_identifier(b, &to);
            palette::ALERT
        }
    }
}

/// Appends the ownership state as one right-aligned status line above traffic notices.
/// A malformed identifier, a frame too short for the reserved row, or a line too wide is refused
/// before this function changes the list. The caller supplies capacities from [`ownership_caps`].
pub fn build_ownership_status(
    l: &mut DisplayList,
    proj: &Projection,
    status: &OwnershipStatus,
) -> Result<(), DisplayError> {
    build_ownership_line(l, proj, &OwnershipLine::from(*status))
}

/// [`build_ownership_status`] with the line drawn at `sizes.ownership`.
pub fn build_ownership_status_with(
    l: &mut DisplayList,
    proj: &Projection,
    status: &OwnershipStatus,
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    build_ownership_line_with(l, proj, &OwnershipLine::from(*status), sizes)
}

/// [`build_ownership_status`] for any line.
pub fn build_ownership_line(
    l: &mut DisplayList,
    proj: &Projection,
    line: &OwnershipLine,
) -> Result<(), DisplayError> {
    build_ownership_line_with(l, proj, line, &TEXT_SIZES_TODAY)
}

/// [`build_ownership_line`] with the line drawn at `sizes.ownership`.
pub fn build_ownership_line_with(
    l: &mut DisplayList,
    proj: &Projection,
    line: &OwnershipLine,
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    check_identifiers(line)?;
    if i64::from(proj.height) - i64::from(from_bottom_px(sizes.ownership)?)
        < i64::from(proj.top_inset) + 8
    {
        return Err(DisplayError::BadView(
            "frame leaves no room for ownership status row",
        ));
    }
    let mut text = text_new();
    let colour = line_text(line, &mut text);
    let content = text_str(&text);
    if text_clipped(&text) || content.len() > OWNERSHIP_TEXT_BYTES {
        return Err(DisplayError::BadView(
            "ownership status exceeds its text budget",
        ));
    }
    let left16 = left16(proj, content.len(), sizes.ownership);
    if left16 < 0 {
        return Err(DisplayError::BadView(
            "frame is too narrow for ownership status line",
        ));
    }
    let right16 = i32::try_from(proj.width)
        .unwrap_or(i32::MAX)
        .saturating_mul(16)
        .saturating_sub(RIGHT_PAD_PX * 16);
    let text_y = i32::try_from(proj.height)
        .unwrap_or(i32::MAX)
        .saturating_sub(from_bottom_px(sizes.ownership)?)
        .saturating_mul(16);
    push_text(
        l,
        (right16, text_y),
        sizes.ownership,
        ALIGN_RIGHT,
        colour,
        LAYER_OWNERSHIP,
        content,
    )
}

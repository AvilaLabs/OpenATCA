//! A filed NAS route string (`agreed/route@nasRouteText` of an SFDPS flight message) as the
//! route the session judges tracks against. Shell (B1/B3/C6).
//!
//! The string is split into the elements of an ICAO Item 15 route and resolved by
//! [`resolve_item15_with`], which expands airways, SIDs and STARs from the snapshot into the
//! identity-qualified steps [`convert_route`](crate::core::route::convert_route) takes. This
//! module owns only what the NAS string adds: its separators, the departure and destination
//! airports at its two ends, and the trailing time.
//!
//! All or nothing: a route with any element that does not resolve is refused whole, with the
//! first failing element named, and never kept in part.

use crate::shell::route_parse::{
    resolve_item15_with, AmbiguityPolicy, Item15Reject, MagneticVariationSource, ResolvedItem15,
};

/// The longest NAS route text taken, bytes. The longest route text of the SFDPS hour of 10 December
/// 2026 (ZJX, 15:00 to 16:00 UTC) was 305 bytes; this is about three times that. Ours: the FAA
/// states no limit on the text, and the limit keeps the work bounded.
pub const MAX_NAS_ROUTE_TEXT_BYTES: usize = 1024;

/// Why a NAS route was refused. The element is the first one that fails on its own with the
/// same reason, when one can be named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NasRouteRefusal {
    pub reason: NasRouteReason,
    pub element: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NasRouteReason {
    /// Empty, over [`MAX_NAS_ROUTE_TEXT_BYTES`], or not printable ASCII.
    Text,
    /// No departure and destination at the two ends.
    NoAirports,
    /// Nothing between the departure and the destination.
    NoPoints,
    /// An element the resolver refused.
    Element(Item15Reject),
}

impl NasRouteReason {
    /// A stable name for counting by reason.
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::NoAirports => "no departure or destination",
            Self::NoPoints => "no points between the airports",
            Self::Element(reject) => match reject {
                Item15Reject::MalformedGroup => "malformed element",
                Item15Reject::UnknownPoint => "unknown point",
                Item15Reject::AmbiguousPoint => "ambiguous point",
                Item15Reject::UnknownAirway => "unknown airway",
                Item15Reject::AirwayDoesNotContainPoint => "airway does not contain point",
                Item15Reject::Discontinuity => "discontinuity",
                Item15Reject::UnsupportedProcedure => "unsupported procedure",
                Item15Reject::MissingVariation => "radial-distance fix: no magnetic variation",
                Item15Reject::InvalidVariation => "invalid magnetic variation",
                Item15Reject::MissingRouteLevel => "no route level",
                Item15Reject::AltitudeBelowMea => "altitude below minimum enroute altitude",
                Item15Reject::Capacity => "capacity",
                Item15Reject::Model => "model",
            },
        }
    }
}

/// A NAS route text taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NasRoute {
    pub departure: String,
    pub destination: String,
    /// The route elements between the two airports, in order.
    pub elements: Vec<String>,
    /// The trailing `/hhmm`, kept as evidence; it is a time and no part of the path.
    pub time_hhmm: Option<u16>,
}

/// A resolved NAS route with what was taken from the text.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedNasRoute {
    pub resolved: ResolvedItem15,
    pub route: NasRoute,
}

fn refusal(reason: NasRouteReason) -> NasRouteRefusal {
    NasRouteRefusal {
        reason,
        element: None,
    }
}

/// Splits the text. The separators are the FAA route-string ones: `.` joins an element to the
/// next and `..` is a direct, neither of which the resolver needs; a lone `/` (as in `./.`) marks
/// the departure and is dropped; a `*` after an airport is dropped; a final `/` and four digits
/// is the time.
pub fn split_nas_route(text: &str) -> Result<NasRoute, NasRouteRefusal> {
    if text.is_empty()
        || text.len() > MAX_NAS_ROUTE_TEXT_BYTES
        || !text.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(refusal(NasRouteReason::Text));
    }
    let (path, time_hhmm) = match text.rsplit_once('/') {
        Some((path, time)) if time.len() == 4 && time.bytes().all(|b| b.is_ascii_digit()) => {
            (path, time.parse::<u16>().ok())
        }
        _ => (text, None),
    };
    let mut tokens: Vec<String> = path
        .split('.')
        .map(|part| part.trim_end_matches('*'))
        .filter(|part| !part.is_empty() && *part != "/")
        .map(join_coordinate)
        .collect();
    if tokens.len() < 2 {
        return Err(refusal(NasRouteReason::NoAirports));
    }
    let destination = tokens.pop().unwrap_or_default();
    let departure = tokens.remove(0);
    Ok(NasRoute {
        departure,
        destination,
        elements: tokens,
        time_hhmm,
    })
}

/// A latitude and longitude written `DDMMN/DDDMMW` is the Item 15 form without the slash.
fn join_coordinate(token: &str) -> String {
    let b = token.as_bytes();
    let shaped = b.len() == 12
        && b.get(4).is_some_and(|c| matches!(c, b'N' | b'S'))
        && b.get(5) == Some(&b'/')
        && b.get(11).is_some_and(|c| matches!(c, b'E' | b'W'));
    if shaped {
        token.replacen('/', "", 1)
    } else {
        token.to_owned()
    }
}

/// Resolves a NAS route text against the snapshot at the level the flight is filed or assigned
/// (`None` refuses any route with an airway, the resolver needing a level to check the minimum
/// enroute altitude). A name with several candidates takes the one nearest the previous point.
pub fn resolve_nas_route(
    m: &crate::core::model::Model,
    text: &str,
    level_ft: Option<i32>,
    variations: &[MagneticVariationSource],
) -> Result<ResolvedNasRoute, NasRouteRefusal> {
    let route = split_nas_route(text)?;
    if route.elements.is_empty() {
        return Err(refusal(NasRouteReason::NoPoints));
    }
    let resolve = |elements: &[String]| {
        resolve_item15_with(
            m,
            elements,
            level_ft,
            &route.departure,
            &route.destination,
            variations,
            AmbiguityPolicy::NearestPrevious,
        )
    };
    match resolve(&route.elements) {
        Ok(resolved) => Ok(ResolvedNasRoute { resolved, route }),
        Err(reject) => {
            // The first prefix that fails the same way names the element.
            let element = (1..=route.elements.len()).find_map(|end| {
                let prefix = route.elements.get(..end)?;
                match resolve(prefix) {
                    Err(found) if found == reject => route.elements.get(end - 1).cloned(),
                    _ => None,
                }
            });
            Err(NasRouteRefusal {
                reason: NasRouteReason::Element(reject),
                element,
            })
        }
    }
}

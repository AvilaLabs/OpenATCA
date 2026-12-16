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
                Item15Reject::UnsupportedAirwayConstraint => "airway against its direction",
                Item15Reject::Discontinuity => "discontinuity (gap or dogleg)",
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

/// Whether a name may be a SID or STAR: it ends in a digit and is not a radial and distance
/// (`REFER090010`, which ends in six digits and is a point of its own, never one to drop).
fn procedure_like(name: &str) -> bool {
    let b = name.as_bytes();
    b.last().is_some_and(u8::is_ascii_digit)
        && !b
            .len()
            .checked_sub(6)
            .and_then(|from| b.get(from..))
            .is_some_and(|tail| tail.iter().all(u8::is_ascii_digit))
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
    /// SID or STAR names dropped from either end because the snapshot has no such procedure
    /// (the route is then the part of the filed route between them).
    pub dropped_procedures: Vec<String>,
    /// What each SID or STAR of the route was expanded to, and what was left out of it and why
    /// (OA-RTE-014): one line for each procedure.
    pub procedure_notes: Vec<String>,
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
        dropped_procedures: Vec::new(),
        procedure_notes: Vec::new(),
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
    let _memo = crate::shell::route_parse::MemoScope::enter();
    let route = split_nas_route(text)?;
    if route.elements.is_empty() {
        return Err(refusal(NasRouteReason::NoPoints));
    }
    let (departure, destination) = (route.departure.clone(), route.destination.clone());
    let resolve = |elements: &[String]| {
        resolve_item15_with(
            m,
            elements,
            level_ft,
            &departure,
            &destination,
            variations,
            AmbiguityPolicy::NearestPrevious,
        )
    };
    // A procedure of an airport the snapshot has no procedures for cannot be expanded; a name
    // at either end that ends in a digit and is no point or airway of the snapshot is dropped, and
    // the route is then the part before the last or after the first point, which is a prefix or
    // suffix of the filed route (a track outside it is not judged). Ours: the name rule.
    let mut elements = route.elements.clone();
    let mut dropped = Vec::new();
    let result = loop {
        match resolve(&elements) {
            Err(Item15Reject::UnknownPoint) if elements.len() > 1 => {
                let last = elements.last().cloned().unwrap_or_default();
                let first = elements.first().cloned().unwrap_or_default();
                let named = procedure_like;
                let probe = |keep: &[String]| resolve(keep).is_ok();
                if named(&last) && probe(elements.get(..elements.len() - 1).unwrap_or(&[])) {
                    dropped.push(last);
                    elements.pop();
                } else if named(&first) && probe(elements.get(1..).unwrap_or(&[])) {
                    dropped.push(first);
                    elements.remove(0);
                } else if elements.len() > 2
                    && named(&first)
                    && named(&last)
                    && probe(elements.get(1..elements.len() - 1).unwrap_or(&[]))
                {
                    // Both ends are procedures the snapshot lacks: neither drop resolves alone.
                    dropped.push(first);
                    dropped.push(last);
                    elements.pop();
                    elements.remove(0);
                } else {
                    break resolve(&elements);
                }
            }
            other => break other,
        }
    };
    let mut route = NasRoute {
        elements: elements.clone(),
        dropped_procedures: dropped,
        ..route
    };
    match result {
        Ok(resolved) => {
            route.procedure_notes = procedure_notes(&resolved.route);
            Ok(ResolvedNasRoute { resolved, route })
        }
        Err(reject) => {
            // The first prefix that fails the same way names the element. A first or last name
            // ending in a digit is a procedure the snapshot may lack: it fails alone as a prefix
            // (and as the whole route's last) and would be named whatever the real cause, so the
            // prefixes are taken over the elements between those two names first.
            let named = |name: &String| procedure_like(name);
            let all = &route.elements;
            let start = usize::from(all.len() > 2 && all.first().is_some_and(named));
            let stop = all.len() - usize::from(all.len() > 2 && all.last().is_some_and(named));
            let find = |from: usize, to: usize| {
                (from + 1..=to).find_map(|end| {
                    let prefix = all.get(from..end)?;
                    match resolve(prefix) {
                        Err(found) if found == reject => all.get(end - 1).cloned(),
                        _ => None,
                    }
                })
            };
            let element = find(start, stop).or_else(|| find(0, all.len()));
            Err(NasRouteRefusal {
                reason: NasRouteReason::Element(reject),
                element,
            })
        }
    }
}

/// A SID or STAR a converted route flew and the routes of it that were flown, as (route type, transition).
struct FlownProcedure {
    kind: u8,
    airport: String,
    ident: String,
    routes: Vec<(u8, String)>,
}

/// One line for each SID or STAR the converted route flew: which of its routes were flown, and,
/// when no runway transition was among them, that the runway was not known (OA-RTE-014).
fn procedure_notes(route: &crate::core::route::ConvertedRoute) -> Vec<String> {
    use crate::core::model::proc_kind;
    use crate::shell::route_parse::{route_role, RouteRole};
    let text = |bytes: &[u8], len: u8| {
        String::from_utf8_lossy(bytes.get(..usize::from(len)).unwrap_or(&[])).into_owned()
    };
    // For each procedure in order of first use: its routes in order of use.
    let mut found: Vec<FlownProcedure> = Vec::new();
    for i in 0..usize::from(route.len) {
        let (
            Some(source),
            Some(kind),
            Some(airport),
            Some(ident),
            Some(transition),
            Some(route_type),
        ) = (
            route.source.get(i),
            route.procedure_kind.get(i),
            route.procedure_airport_ident.get(i),
            route.procedure_ident.get(i),
            route.procedure_transition.get(i),
            route.procedure_route_type.get(i),
        )
        else {
            continue;
        };
        if *source != crate::core::route::RouteSource::Procedure as u8 {
            continue;
        }
        let airport = text(&airport.bytes, airport.len);
        let ident = text(&ident.bytes, ident.len);
        let used = (*route_type, text(&transition.bytes, transition.len));
        match found
            .iter_mut()
            .find(|f| f.kind == *kind && f.airport == airport && f.ident == ident)
        {
            Some(f) => {
                if !f.routes.contains(&used) {
                    f.routes.push(used);
                }
            }
            None => found.push(FlownProcedure {
                kind: *kind,
                airport,
                ident,
                routes: vec![used],
            }),
        }
    }
    found
        .into_iter()
        .map(
            |FlownProcedure {
                 kind,
                 airport,
                 ident,
                 routes,
             }| {
                let mut parts = Vec::new();
                let mut runway = false;
                for (route_type, transition) in &routes {
                    match route_role(kind, *route_type) {
                        Some(RouteRole::Common) => parts.push("common route".to_owned()),
                        Some(RouteRole::Enroute) => {
                            parts.push(format!("enroute transition {transition}"));
                        }
                        Some(RouteRole::Runway) => {
                            runway = true;
                            parts.push(format!("runway transition {transition}"));
                        }
                        None => {}
                    }
                }
                let name = if kind == proc_kind::SID {
                    "SID"
                } else {
                    "STAR"
                };
                let left_out = if runway {
                    ""
                } else {
                    "; runway transition left out, the runway is not known"
                };
                format!(
                    "{name} {ident} at {airport}: {}{left_out}",
                    parts.join(", ")
                )
            },
        )
        .collect()
}

/// The magnetic variation of each navaid of the model, from the navaid's own NASR `NAV_BASE`
/// record (`MAG_VARN` degrees, `MAG_VARN_HEMIS` `E` or `W`, `MAG_VARN_YEAR` as the epoch).
/// A navaid row is matched to a NASR record by identifier, a navaid kind and a position within
/// 1 NM; one with no variation on its record gets none (a radial from it is then refused).
/// East is positive. No model of the variation is used.
pub fn nasr_variations(
    m: &crate::core::model::Model,
    navaids: &[oa_nasr::nav::Navaid],
) -> Vec<MagneticVariationSource> {
    use crate::core::model::{self, str_at};
    let mut by_ident: std::collections::HashMap<&str, Vec<usize>> =
        std::collections::HashMap::new();
    for row in 0..m.points.kind.len() {
        let kind = m.points.kind.get(row).copied().unwrap_or(0);
        if !(model::point_kind::VOR..=model::point_kind::NDB).contains(&kind) {
            continue;
        }
        if let Some(ident) = m
            .points
            .ident
            .get(row)
            .and_then(|ix| str_at(&m.strings, *ix))
        {
            by_ident.entry(ident).or_default().push(row);
        }
    }
    let ellipsoid = oa_geo::wgs84();
    let mut out = Vec::new();
    for nav in navaids {
        let (Some(degrees), Some(hemisphere)) = (nav.mag_varn, nav.mag_varn_hemis.as_deref())
        else {
            continue;
        };
        let sign = match hemisphere {
            "E" => 1.0,
            "W" => -1.0,
            _ => continue,
        };
        let Ok(at) = oa_geo::LatLon::new(nav.position.lat, nav.position.lon) else {
            continue;
        };
        let cdeg = (sign * degrees * 100.0).round();
        if !(-18_000.0..=18_000.0).contains(&cdeg) {
            continue;
        }
        for row in by_ident.get(nav.nav_id.as_str()).into_iter().flatten() {
            let (Some(lat), Some(lon)) = (m.points.lat.get(*row), m.points.lon.get(*row)) else {
                continue;
            };
            let Ok(there) = oa_geo::LatLon::new(f64::from(*lat) / 1e7, f64::from(*lon) / 1e7)
            else {
                continue;
            };
            let near = ellipsoid
                .inverse(at, there)
                .is_ok_and(|inverse| inverse.distance_m <= 1_852.0);
            let Ok(reference) = crate::shell::route_parse::point_identity(m, *row) else {
                continue;
            };
            if near
                && !out
                    .iter()
                    .any(|v: &MagneticVariationSource| v.reference == reference)
            {
                out.push(MagneticVariationSource {
                    reference,
                    variation_cdeg: cdeg as i16,
                    epoch: nav.mag_varn_year.map(|year| year.to_string()),
                    document: "NASR NAV_BASE MAG_VARN, MAG_VARN_HEMIS".to_owned(),
                    locator: format!("{} {} line {}", nav.nav_id, nav.nav_type, nav.line),
                });
            }
        }
    }
    out
}

/// The first line of a variations file; the second names the snapshot it was made for.
const VARIATIONS_MAGIC: &str = "openatca-nasr-navaid-variations-v1";

/// A variations file: the header, the SHA-256 of the snapshot the references name, then one line
/// per navaid with tab-separated identifier, region, scope, point class, variation in hundredths
/// of a degree (east positive), epoch year (empty when none), source document and locator. A
/// file beside the snapshot, so the snapshot format does not change; ours, with its reason.
pub fn variations_to_text(
    snapshot_sha256: &[u8; 32],
    variations: &[MagneticVariationSource],
) -> String {
    let mut out = format!("{VARIATIONS_MAGIC}\n");
    for byte in snapshot_sha256 {
        out.push_str(&format!("{byte:02x}"));
    }
    out.push('\n');
    let text = |bytes: &[u8], len: u8| {
        String::from_utf8_lossy(bytes.get(..usize::from(len)).unwrap_or(&[])).into_owned()
    };
    for v in variations {
        let r = &v.reference;
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            text(&r.ident.bytes, r.ident.len),
            text(&r.region.bytes, r.region.len),
            text(&r.scope.bytes, r.scope.len),
            r.class,
            v.variation_cdeg,
            v.epoch.as_deref().unwrap_or(""),
            v.document,
            v.locator,
        ));
    }
    out
}

/// Reads a variations file for the snapshot with the given digest; a file made for another
/// snapshot, or a line that does not read, is an error naming it.
pub fn variations_from_text(
    snapshot_sha256: &[u8; 32],
    text: &str,
) -> Result<Vec<MagneticVariationSource>, String> {
    let mut lines = text.lines();
    if lines.next() != Some(VARIATIONS_MAGIC) {
        return Err("variations file: unknown header".to_owned());
    }
    let mut want = String::new();
    for byte in snapshot_sha256 {
        want.push_str(&format!("{byte:02x}"));
    }
    if lines.next() != Some(want.as_str()) {
        return Err("variations file: made for another snapshot".to_owned());
    }
    let mut out = Vec::new();
    for (index, line) in lines.enumerate() {
        let bad = || format!("variations file: line {} does not read", index + 3);
        let parts: Vec<&str> = line.split('\t').collect();
        let [ident, region, scope, class, cdeg, epoch, document, locator] = parts.as_slice() else {
            return Err(bad());
        };
        let (Some(ident), Some(region), Some(scope)) = (
            to_label(ident, false),
            to_label(region, true),
            to_label(scope, true),
        ) else {
            return Err(bad());
        };
        out.push(MagneticVariationSource {
            reference: crate::core::route::FixIdentity {
                ident,
                region,
                scope,
                class: class.parse().map_err(|_| bad())?,
            },
            variation_cdeg: cdeg.parse().map_err(|_| bad())?,
            epoch: Some((*epoch).to_owned()).filter(|e| !e.is_empty()),
            document: (*document).to_owned(),
            locator: (*locator).to_owned(),
        });
    }
    Ok(out)
}

fn to_label<const N: usize>(s: &str, empty_ok: bool) -> Option<crate::core::route::Label<N>> {
    if (!empty_ok && s.is_empty()) || s.len() > N || !s.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let mut bytes = [0; N];
    bytes.get_mut(..s.len())?.copy_from_slice(s.as_bytes());
    Some(crate::core::route::Label {
        bytes,
        len: u8::try_from(s.len()).ok()?,
    })
}

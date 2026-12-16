//! Bounded normalized route-instruction parser, independent of command/file policy.
use crate::core::route::{FixIdentity, Label, RoutePlan, RouteStep, MAX_ROUTE_STEPS};

/// C6/C7: 32 instructions of up to 128 bytes normally fit; longer input is refused before scan.
pub const MAX_ROUTE_TEXT_BYTES: usize = 4096;
const MAX_TOKEN_BYTES: usize = 256;
const MAX_TOKEN_FIELDS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseReason {
    Empty,
    TextLimit,
    StepLimit,
    TokenLimit,
    UnknownToken,
    FieldCount,
    InvalidLabel,
    InvalidNumber,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteParseError {
    pub reason: ParseReason,
    /// Unknown when the byte cap prevented token scanning.
    pub offered: Option<usize>,
    pub admitted: usize,
    pub refused: usize,
    pub unexamined: usize,
}
// A7.2: cold one-shot parser result; all work is bounded by MAX_ROUTE_TEXT_BYTES.

fn label<const N: usize>(text: &str, empty: bool) -> Result<Label<N>, ParseReason> {
    let text = if empty && text == "-" { "" } else { text };
    if (!empty && text.is_empty())
        || text.len() > N
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ParseReason::InvalidLabel);
    }
    let mut bytes = [0; N];
    for (dst, src) in bytes.iter_mut().zip(text.bytes()) {
        *dst = src;
    }
    Ok(Label {
        bytes,
        len: u8::try_from(text.len()).map_err(|_| ParseReason::InvalidLabel)?,
    })
}
fn field<'a>(fields: &[&'a str], i: usize) -> Result<&'a str, ParseReason> {
    fields.get(i).copied().ok_or(ParseReason::FieldCount)
}
fn number<T: std::str::FromStr>(text: &str) -> Result<T, ParseReason> {
    text.parse().map_err(|_| ParseReason::InvalidNumber)
}
fn one(text: &str) -> Result<u8, ParseReason> {
    if text.len() != 1 {
        return Err(ParseReason::InvalidLabel);
    };
    text.as_bytes()
        .first()
        .copied()
        .ok_or(ParseReason::InvalidLabel)
}
fn fix(fields: &[&str], start: usize) -> Result<FixIdentity, ParseReason> {
    Ok(FixIdentity {
        ident: label(field(fields, start)?, false)?,
        region: label(field(fields, start + 1)?, true)?,
        class: number(field(fields, start + 2)?)?,
        scope: label(field(fields, start + 3)?, true)?,
    })
}
fn token(text: &str) -> Result<RouteStep, ParseReason> {
    if text.len() > MAX_TOKEN_BYTES {
        return Err(ParseReason::TokenLimit);
    }
    let fields: Vec<_> = text.split(':').take(MAX_TOKEN_FIELDS + 1).collect();
    match (field(&fields, 0)?, fields.len()) {
        ("FIX", 5) => Ok(RouteStep::Fix(fix(&fields, 1)?)),
        ("DCT", 5) => Ok(RouteStep::Direct(fix(&fields, 1)?)),
        ("AWY", 12) => Ok(RouteStep::Airway {
            designator: label(field(&fields, 1)?, false)?,
            location: one(field(&fields, 2)?)?,
            entry: fix(&fields, 3)?,
            exit: fix(&fields, 7)?,
            planned_altitude_ft: number(field(&fields, 11)?)?,
        }),
        ("PROC", 7) => Ok(RouteStep::Procedure {
            airport_ident: label(field(&fields, 1)?, false)?,
            airport_region: label(field(&fields, 2)?, false)?,
            kind: number(field(&fields, 3)?)?,
            ident: label(field(&fields, 4)?, false)?,
            route_type: one(field(&fields, 5)?)?,
            transition: label(field(&fields, 6)?, true)?,
            cut: label("", true)?,
        }),
        ("FIX" | "DCT" | "AWY" | "PROC", _) => Err(ParseReason::FieldCount),
        _ => Err(ParseReason::UnknownToken),
    }
}

/// Parse bounded, identity-qualified instructions. No ambiguity is resolved from proximity or
/// implicit region/class preference. On a malformed token its unexamined suffix is counted.
pub fn parse_route_steps(text: &str) -> Result<RoutePlan, RouteParseError> {
    if text.len() > MAX_ROUTE_TEXT_BYTES {
        return Err(RouteParseError {
            reason: ParseReason::TextLimit,
            offered: None,
            admitted: 0,
            refused: 0,
            unexamined: 0,
        });
    }
    let offered = text.split_ascii_whitespace().count(); // at most 4096 byte-delimited tokens
    if offered == 0 {
        return Err(RouteParseError {
            reason: ParseReason::Empty,
            offered: Some(offered),
            admitted: 0,
            refused: 0,
            unexamined: 0,
        });
    }
    if offered > MAX_ROUTE_STEPS {
        return Err(RouteParseError {
            reason: ParseReason::StepLimit,
            offered: Some(offered),
            admitted: 0,
            refused: 0,
            unexamined: offered,
        });
    }
    let empty = FixIdentity {
        ident: Label {
            bytes: [0; 12],
            len: 0,
        },
        region: Label {
            bytes: [0; 4],
            len: 0,
        },
        scope: Label {
            bytes: [0; 12],
            len: 0,
        },
        class: 0,
    };
    let mut plan = RoutePlan {
        steps: [RouteStep::Fix(empty); MAX_ROUTE_STEPS],
        len: 0,
    };
    for (index, text) in text.split_ascii_whitespace().enumerate() {
        let step = token(text).map_err(|reason| RouteParseError {
            reason,
            offered: Some(offered),
            admitted: index,
            refused: 1,
            unexamined: offered - index - 1,
        })?;
        let destination = plan.steps.get_mut(index).ok_or(RouteParseError {
            reason: ParseReason::StepLimit,
            offered: Some(offered),
            admitted: index,
            refused: 1,
            unexamined: offered - index - 1,
        })?;
        *destination = step;
        plan.len = plan.len.checked_add(1).ok_or(RouteParseError {
            reason: ParseReason::StepLimit,
            offered: Some(offered),
            admitted: index,
            refused: 1,
            unexamined: offered - index - 1,
        })?;
    }
    Ok(plan)
}

// A6: shell adapter for already parsed ICAO Item 15 values. This module deliberately accepts
// parsed atoms rather than depending on oa-nam, allowing the NAM-to-session dependency proposal
// to remain separate. All identities are resolved from the caller's immutable current model.
use crate::core::{model, route};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item15Reject {
    MalformedGroup,
    UnknownPoint,
    AmbiguousPoint,
    UnknownAirway,
    AirwayDoesNotContainPoint,
    /// The airway is flown against its coded direction, or over a leg whose constraints the
    /// model cannot qualify in that direction (no opposite GPS MEA; the conversion refuses it).
    UnsupportedAirwayConstraint,
    Discontinuity,
    UnsupportedProcedure,
    MissingVariation,
    InvalidVariation,
    MissingRouteLevel,
    AltitudeBelowMea,
    Capacity,
    Model,
}

#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; source variation evidence is read during shell route
// resolution and is not retained in a hot core cache.
pub struct MagneticVariationSource {
    pub reference: route::FixIdentity,
    /// East-positive hundredths of a degree, supplied by a parsed NASR/CIFP source row.
    pub variation_cdeg: i16,
    pub epoch: Option<String>,
    pub document: String,
    pub locator: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; bearing-distance evidence is returned from one route
// resolution call and is not retained in a hot core cache.
pub struct BearingDistanceEvidence {
    pub reference: route::FixIdentity,
    pub bearing_magnetic_deg: u16,
    pub distance_nm: u16,
    pub variation_cdeg: i16,
    pub epoch: Option<String>,
    pub document: String,
    pub locator: String,
    pub target: route::FixIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; this bounded-vector parse result is handed to the caller
// and is not retained in a hot core cache.
pub struct ResolvedItem15 {
    pub route: route::ConvertedRoute,
    pub report: route::RouteReport,
    pub initial_level_ft: Option<i32>,
    /// Parsed level changes keyed by original element index and spelling, preserved alongside
    /// the expanded geometry for a caller that maintains the filed profile.
    pub level_changes: Vec<FiledLevelChange>,
    pub bearing_distance: Vec<BearingDistanceEvidence>,
    /// Each name with more than one candidate that the nearest-previous policy settled (empty
    /// under the refusing policy), in route order.
    pub distance_choices: Vec<DistanceChoice>,
}

/// What to do with a point name that has more than one candidate and no route context to settle it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbiguityPolicy {
    /// Refuse the route (an ICAO Item 15: no identity is guessed).
    Refuse,
    /// Take the candidate nearest the previous resolved point (the departure airport for the
    /// first); two candidates whose distances differ by under [`TIE_DISTANCE_M`] refuse the route.
    NearestPrevious,
}

/// One nearest-previous choice, kept as evidence that the identity was chosen by distance.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; returned once per route resolution.
pub struct DistanceChoice {
    pub token: String,
    pub chosen: route::FixIdentity,
    pub candidates: u8,
    /// The chosen candidate's distance from the point it was measured from, whole metres.
    pub distance_m: u32,
}

/// Two ambiguous candidates this close in distance (1 NM) are not told apart.
pub const TIE_DISTANCE_M: f64 = 1_852.0;

#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; this Field 15 detail is transient shell parse output, not
// retained in a hot core cache.
pub struct FiledLevelChange {
    pub element_index: u8,
    pub point_token: String,
    pub altitude_ft: i32,
}

fn route_string(m: &model::Model, ix: model::StrIx) -> Result<&str, Item15Reject> {
    if ix == model::StrIx::NONE {
        return Ok("");
    }
    model::str_at(&m.strings, ix).ok_or(Item15Reject::Model)
}

fn route_label<const N: usize>(s: &str, empty_ok: bool) -> Result<route::Label<N>, Item15Reject> {
    if (!empty_ok && s.is_empty()) || s.len() > N || !s.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Item15Reject::Model);
    }
    let mut bytes = [0; N];
    bytes
        .get_mut(..s.len())
        .ok_or(Item15Reject::Model)?
        .copy_from_slice(s.as_bytes());
    Ok(route::Label {
        bytes,
        len: u8::try_from(s.len()).map_err(|_| Item15Reject::Model)?,
    })
}

pub(crate) fn point_identity(
    m: &model::Model,
    row: usize,
) -> Result<route::FixIdentity, Item15Reject> {
    let kind = *m.points.kind.get(row).ok_or(Item15Reject::Model)?;
    if kind == 0 || kind > model::point_kind::MAX {
        return Err(Item15Reject::Model);
    }
    Ok(route::FixIdentity {
        ident: route_label(
            route_string(m, *m.points.ident.get(row).ok_or(Item15Reject::Model)?)?,
            false,
        )?,
        region: route_label(
            route_string(m, *m.points.region.get(row).ok_or(Item15Reject::Model)?)?,
            true,
        )?,
        scope: route_label(
            route_string(m, *m.points.scope.get(row).ok_or(Item15Reject::Model)?)?,
            true,
        )?,
        class: model::point_kind::class(kind),
    })
}

/// The identity of the last point of a converted route.
fn last_point(converted: &route::ConvertedRoute) -> Result<FixIdentity, Item15Reject> {
    let last = usize::from(converted.len)
        .checked_sub(1)
        .ok_or(Item15Reject::Model)?;
    Ok(FixIdentity {
        ident: *converted.ident.get(last).ok_or(Item15Reject::Model)?,
        region: *converted.region.get(last).ok_or(Item15Reject::Model)?,
        scope: *converted.scope.get(last).ok_or(Item15Reject::Model)?,
        class: *converted.class.get(last).ok_or(Item15Reject::Model)?,
    })
}

fn identity_eq(a: route::FixIdentity, b: route::FixIdentity) -> bool {
    a.ident == b.ident && a.region == b.region && a.scope == b.scope && a.class == b.class
}

fn push_identity(
    out: &mut Vec<route::FixIdentity>,
    value: route::FixIdentity,
) -> Result<(), Item15Reject> {
    if out.iter().any(|item| identity_eq(*item, value)) {
        return Ok(());
    }
    if out.len() >= route::MAX_ROUTE_POINTS {
        return Err(Item15Reject::Capacity);
    }
    out.push(value);
    Ok(())
}

fn coordinate_e7(text: &str) -> Result<Option<(i32, i32)>, Item15Reject> {
    let b = text.as_bytes();
    let number = |part: &[u8]| -> Result<u16, Item15Reject> {
        if part.is_empty() || !part.iter().all(u8::is_ascii_digit) {
            return Err(Item15Reject::UnknownPoint);
        }
        part.iter()
            .try_fold(0u16, |n, c| {
                n.checked_mul(10)?.checked_add(u16::from(*c - b'0'))
            })
            .ok_or(Item15Reject::UnknownPoint)
    };
    let signed = |deg: u16, min: u16, hemi: u8, max: u16| -> Result<i32, Item15Reject> {
        if deg > max || min >= 60 || (deg == max && min != 0) {
            return Err(Item15Reject::UnknownPoint);
        }
        let frac = (u32::from(min) * 10_000_000 + 30) / 60;
        let v = i32::from(deg) * 10_000_000
            + i32::try_from(frac).map_err(|_| Item15Reject::UnknownPoint)?;
        match hemi {
            b'N' | b'E' => Ok(v),
            b'S' | b'W' => Ok(-v),
            _ => Err(Item15Reject::UnknownPoint),
        }
    };
    // Only the shape of a latitude and longitude is one: a name of the same length (a five-letter
    // fix and a radial and distance, `REFER090010`, is eleven bytes) is no coordinate.
    let digits = |part: Option<&[u8]>| part.is_some_and(|p| p.iter().all(u8::is_ascii_digit));
    let at = |i: usize, letters: &[u8]| b.get(i).is_some_and(|c| letters.contains(c));
    let shaped = match b.len() {
        7 => digits(b.get(0..2)) && at(2, b"NS") && digits(b.get(3..6)) && at(6, b"EW"),
        11 => digits(b.get(0..4)) && at(4, b"NS") && digits(b.get(5..10)) && at(10, b"EW"),
        _ => false,
    };
    if !shaped {
        return Ok(None);
    }
    match b.len() {
        7 => Ok(Some((
            signed(
                number(b.get(0..2).ok_or(Item15Reject::UnknownPoint)?)?,
                0,
                *b.get(2).ok_or(Item15Reject::UnknownPoint)?,
                90,
            )?,
            signed(
                number(b.get(3..6).ok_or(Item15Reject::UnknownPoint)?)?,
                0,
                *b.get(6).ok_or(Item15Reject::UnknownPoint)?,
                180,
            )?,
        ))),
        11 => Ok(Some((
            signed(
                number(b.get(0..2).ok_or(Item15Reject::UnknownPoint)?)?,
                number(b.get(2..4).ok_or(Item15Reject::UnknownPoint)?)?,
                *b.get(4).ok_or(Item15Reject::UnknownPoint)?,
                90,
            )?,
            signed(
                number(b.get(5..8).ok_or(Item15Reject::UnknownPoint)?)?,
                number(b.get(8..10).ok_or(Item15Reject::UnknownPoint)?)?,
                *b.get(10).ok_or(Item15Reject::UnknownPoint)?,
                180,
            )?,
        ))),
        _ => Ok(None),
    }
}

/// What a resolution has already looked up in the model, so a text read again (the prefix and
/// drop retries of `resolve_nas_route` read the same elements 30 times) does not scan the table
/// again. The model is borrowed immutably for the whole scope and every lookup is a function of
/// it and its arguments alone, so a remembered answer is the answer a scan would give. The memo
/// lives only inside a [`MemoScope`], on the calling thread, and is emptied when the outermost one
/// ends. Ours: the memo, from the cost of 30 table scans per fix element.
#[derive(Default)]
struct Memo {
    depth: usize,
    named: std::collections::HashMap<String, Result<Vec<route::FixIdentity>, Item15Reject>>,
    position: std::collections::HashMap<Vec<u8>, Result<(i32, i32), Item15Reject>>,
    once: std::collections::HashMap<String, Result<route::ConvertedRoute, route::RouteFailure>>,
}

thread_local! {
    static MEMO: std::cell::RefCell<Memo> = std::cell::RefCell::new(Memo::default());
}

/// Holds the memo open for the resolutions made while it lives; dropping the outermost one empties it.
pub(crate) struct MemoScope;

impl MemoScope {
    pub(crate) fn enter() -> Self {
        MEMO.with(|memo| memo.borrow_mut().depth += 1);
        Self
    }
}

impl Drop for MemoScope {
    fn drop(&mut self) {
        MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            memo.depth = memo.depth.saturating_sub(1);
            if memo.depth == 0 {
                *memo = Memo::default();
            }
        });
    }
}

fn memoized<K: Clone + std::hash::Hash + Eq, V: Clone>(
    key: K,
    table: impl Fn(&mut Memo) -> &mut std::collections::HashMap<K, V>,
    compute: impl FnOnce() -> V,
) -> V {
    let held = MEMO.with(|memo| {
        let mut memo = memo.borrow_mut();
        if memo.depth == 0 {
            return None;
        }
        Some(table(&mut memo).get(&key).cloned())
    });
    match held {
        Some(Some(value)) => value,
        Some(None) => {
            let value = compute();
            MEMO.with(|memo| {
                table(&mut memo.borrow_mut()).insert(key, value.clone());
            });
            value
        }
        None => compute(),
    }
}

fn identity_key(key: route::FixIdentity) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[key.ident.len, key.region.len, key.scope.len, key.class]);
    out.extend_from_slice(&key.ident.bytes);
    out.extend_from_slice(&key.region.bytes);
    out.extend_from_slice(&key.scope.bytes);
    out
}

fn named_candidates(m: &model::Model, name: &str) -> Result<Vec<route::FixIdentity>, Item15Reject> {
    memoized(
        name.to_string(),
        |memo| &mut memo.named,
        || scan_named(m, name),
    )
}

fn scan_named(m: &model::Model, name: &str) -> Result<Vec<route::FixIdentity>, Item15Reject> {
    let n = m.points.kind.len();
    if [
        m.points.ident.len(),
        m.points.alt_ident.len(),
        m.points.region.len(),
        m.points.scope.len(),
        m.points.lat.len(),
        m.points.lon.len(),
    ]
    .iter()
    .any(|len| *len != n)
    {
        return Err(Item15Reject::Model);
    }
    let mut out = Vec::new();
    for row in 0..n {
        let ident = route_string(m, *m.points.ident.get(row).ok_or(Item15Reject::Model)?)?;
        let alt = route_string(m, *m.points.alt_ident.get(row).ok_or(Item15Reject::Model)?)?;
        if (ident == name || (!alt.is_empty() && alt == name))
            && *m.points.lat.get(row).ok_or(Item15Reject::Model)? != model::POS_NONE
            && *m.points.lon.get(row).ok_or(Item15Reject::Model)? != model::POS_NONE
        {
            push_identity(&mut out, point_identity(m, row)?)?;
        }
    }
    if out.is_empty() {
        Err(Item15Reject::UnknownPoint)
    } else {
        Ok(out)
    }
}

fn exact_coordinate_candidates(
    m: &model::Model,
    lat: i32,
    lon: i32,
) -> Result<Vec<route::FixIdentity>, Item15Reject> {
    let mut out = Vec::new();
    for row in 0..m.points.kind.len() {
        if m.points.lat.get(row) == Some(&lat) && m.points.lon.get(row) == Some(&lon) {
            push_identity(&mut out, point_identity(m, row)?)?;
        }
    }
    if out.is_empty() {
        Err(Item15Reject::UnknownPoint)
    } else {
        Ok(out)
    }
}

fn bearing_distance_parts(token: &str) -> Result<Option<(&str, u16, u16)>, Item15Reject> {
    let bytes = token.as_bytes();
    if !(8..=11).contains(&bytes.len()) || !bytes.iter().rev().take(6).all(u8::is_ascii_digit) {
        return Ok(None);
    }
    let split = bytes
        .len()
        .checked_sub(6)
        .ok_or(Item15Reject::MalformedGroup)?;
    let reference = token.get(..split).ok_or(Item15Reject::MalformedGroup)?;
    let rest = token.get(split..).ok_or(Item15Reject::MalformedGroup)?;
    if !(2..=5).contains(&reference.len()) || !reference.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(Item15Reject::MalformedGroup);
    }
    let bearing = rest
        .get(..3)
        .ok_or(Item15Reject::MalformedGroup)?
        .parse::<u16>()
        .map_err(|_| Item15Reject::MalformedGroup)?;
    let distance = rest
        .get(3..6)
        .ok_or(Item15Reject::MalformedGroup)?
        .parse::<u16>()
        .map_err(|_| Item15Reject::MalformedGroup)?;
    if bearing > 360 || !(1..=999).contains(&distance) {
        return Err(Item15Reject::MalformedGroup);
    }
    Ok(Some((reference, bearing, distance)))
}

fn exact_position(m: &model::Model, key: route::FixIdentity) -> Result<(i32, i32), Item15Reject> {
    memoized(
        identity_key(key),
        |memo| &mut memo.position,
        || scan_position(m, key),
    )
}

fn scan_position(m: &model::Model, key: route::FixIdentity) -> Result<(i32, i32), Item15Reject> {
    let mut result = None;
    let wanted = key
        .ident
        .bytes
        .get(..usize::from(key.ident.len))
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .ok_or(Item15Reject::Model)?;
    for row in 0..m.points.kind.len() {
        // Only a row of the wanted identifier is made an identity: a row elsewhere whose scope
        // text does not fit a label (a NASR navaid of the same name in another city, `KS/GREAT
        // BEND`) is no reason to refuse this one.
        let ident = route_string(m, *m.points.ident.get(row).ok_or(Item15Reject::Model)?)?;
        if ident != wanted {
            continue;
        }
        if identity_eq(point_identity(m, row)?, key) {
            if result.is_some() {
                return Err(Item15Reject::AmbiguousPoint);
            }
            let lat = *m.points.lat.get(row).ok_or(Item15Reject::Model)?;
            let lon = *m.points.lon.get(row).ok_or(Item15Reject::Model)?;
            if lat == model::POS_NONE || lon == model::POS_NONE {
                return Err(Item15Reject::UnknownPoint);
            }
            result = Some((lat, lon));
        }
    }
    result.ok_or(Item15Reject::UnknownPoint)
}

/// What a filed point name resolved to: points of the model, or a point of no row (a filed
/// latitude and longitude, or a fix-radial-distance, at a position no model point holds).
struct Resolved {
    ids: Vec<route::FixIdentity>,
    coordinate: Option<CoordinatePoint>,
}

#[derive(Clone, Copy)]
struct CoordinatePoint {
    ident: route::Label<{ route::IDENT_BYTES }>,
    lat_e7: i32,
    lon_e7: i32,
}

impl Resolved {
    fn points(ids: Vec<route::FixIdentity>) -> Self {
        Self {
            ids,
            coordinate: None,
        }
    }
    /// The model points only: a coordinate point is no airway end and no procedure edge.
    fn model_points(self) -> Result<Vec<route::FixIdentity>, Item15Reject> {
        if self.ids.is_empty() {
            Err(Item15Reject::UnknownPoint)
        } else {
            Ok(self.ids)
        }
    }
}

fn coordinate_point(
    token: &str,
    lat_e7: i32,
    lon_e7: i32,
) -> Result<CoordinatePoint, Item15Reject> {
    Ok(CoordinatePoint {
        ident: route_label(token, false)?,
        lat_e7,
        lon_e7,
    })
}

fn coordinate_identity(point: CoordinatePoint) -> route::FixIdentity {
    route::FixIdentity {
        ident: point.ident,
        region: route::Label {
            bytes: [0; 4],
            len: 0,
        },
        scope: route::Label {
            bytes: [0; 12],
            len: 0,
        },
        class: route::COORDINATE_POINT_CLASS,
    }
}

fn resolve_point(
    m: &model::Model,
    token: &str,
    variations: &[MagneticVariationSource],
    evidence: &mut Vec<BearingDistanceEvidence>,
) -> Result<Resolved, Item15Reject> {
    if let Some((lat, lon)) = coordinate_e7(token)? {
        return match exact_coordinate_candidates(m, lat, lon) {
            Ok(ids) => Ok(Resolved::points(ids)),
            Err(Item15Reject::UnknownPoint) => Ok(Resolved {
                ids: Vec::new(),
                coordinate: Some(coordinate_point(token, lat, lon)?),
            }),
            Err(other) => Err(other),
        };
    }
    if let Some((ref_name, bearing, distance)) = bearing_distance_parts(token)? {
        let references = named_candidates(m, ref_name)?;
        let mut source_qualified = references
            .iter()
            .copied()
            .filter(|key| variations.iter().any(|v| identity_eq(v.reference, *key)))
            .collect::<Vec<_>>();
        if source_qualified.len() == 1 {
            // The variation row carries a full source identity and can disambiguate identical
            // filed spellings without preference rules.
        } else if references.len() == 1 {
            source_qualified = references;
        } else if source_qualified.is_empty() {
            // Several references and a variation for none: the missing variation is the
            // first thing that stops the point, whichever reference was meant.
            return Err(Item15Reject::MissingVariation);
        } else {
            return Err(Item15Reject::AmbiguousPoint);
        }
        let reference = *source_qualified.first().ok_or(Item15Reject::UnknownPoint)?;
        let mut matches = variations
            .iter()
            .filter(|v| identity_eq(v.reference, reference));
        let variation = matches.next().ok_or(Item15Reject::MissingVariation)?;
        if matches.next().is_some()
            || !(-18_000..=18_000).contains(&variation.variation_cdeg)
            || variation.document.is_empty()
            || variation.locator.is_empty()
        {
            return Err(Item15Reject::InvalidVariation);
        }
        let (lat, lon) = exact_position(m, reference)?;
        let destination =
            item15_bearing_distance_e7(lat, lon, bearing, distance, variation.variation_cdeg)
                .map_err(|_| Item15Reject::InvalidVariation)?;
        let (ids, coordinate) = match exact_coordinate_candidates(m, destination.0, destination.1) {
            Ok(ids) => (ids, None),
            Err(Item15Reject::UnknownPoint) => (
                Vec::new(),
                Some(coordinate_point(token, destination.0, destination.1)?),
            ),
            Err(other) => return Err(other),
        };
        let targets = if let Some(point) = coordinate {
            vec![coordinate_identity(point)]
        } else {
            ids.clone()
        };
        for target in targets {
            evidence.push(BearingDistanceEvidence {
                reference,
                bearing_magnetic_deg: bearing,
                distance_nm: distance,
                variation_cdeg: variation.variation_cdeg,
                epoch: variation.epoch.clone(),
                document: variation.document.clone(),
                locator: variation.locator.clone(),
                target,
            });
        }
        return Ok(Resolved { ids, coordinate });
    }
    Ok(Resolved::points(named_candidates(m, token)?))
}

fn route_empty_plan() -> RoutePlan {
    let none = FixIdentity {
        ident: Label {
            bytes: [0; 12],
            len: 0,
        },
        region: Label {
            bytes: [0; 4],
            len: 0,
        },
        scope: Label {
            bytes: [0; 12],
            len: 0,
        },
        class: 0,
    };
    RoutePlan {
        steps: [RouteStep::Fix(none); MAX_ROUTE_STEPS],
        len: 0,
    }
}

fn route_once(
    m: &model::Model,
    step: RouteStep,
) -> Result<crate::core::route::ConvertedRoute, crate::core::route::RouteFailure> {
    memoized(
        format!("{step:?}"),
        |memo| &mut memo.once,
        || convert_once(m, step),
    )
}

fn convert_once(
    m: &model::Model,
    step: RouteStep,
) -> Result<crate::core::route::ConvertedRoute, crate::core::route::RouteFailure> {
    let mut plan = route_empty_plan();
    plan.steps[0] = step;
    plan.len = 1;
    let mut out = crate::core::route::empty_converted_route();
    let report = crate::core::route::convert_route(m, &plan, &mut out);
    if report.failure == crate::core::route::RouteFailure::None {
        Ok(out)
    } else {
        Err(report.failure)
    }
}

fn unique_step(out: &mut Vec<RouteStep>, value: RouteStep) -> Result<(), Item15Reject> {
    if out.contains(&value) {
        return Ok(());
    }
    if out.len() >= MAX_ROUTE_STEPS {
        return Err(Item15Reject::Capacity);
    }
    out.push(value);
    Ok(())
}

/// The most candidate-scan work one resolution may do, in table rows visited: 8 times the
/// conversion's own work limit, so a national route-reference model (about 70,000 points) takes
/// a route of the 32 elements the plan holds. Ours: set from that size.
pub const MAX_RESOLVE_WORK: usize = 8 * route::MAX_ROUTE_WORK as usize;

/// Adds one candidate's scan work to the total and refuses the resolution when the total passes
/// `limit` (a total of exactly `limit` is allowed).
fn charge_work(work: &mut usize, cost: usize, limit: usize) -> Result<(), Item15Reject> {
    *work = work.checked_add(cost).ok_or(Item15Reject::Capacity)?;
    if *work > limit {
        return Err(Item15Reject::Capacity);
    }
    Ok(())
}

fn bounded_candidate_work(parts: &[usize]) -> Result<usize, Item15Reject> {
    parts
        .iter()
        .try_fold(0usize, |sum, part| sum.checked_add(*part))
        .filter(|sum| *sum <= MAX_RESOLVE_WORK)
        .ok_or(Item15Reject::Capacity)
}

fn named_airway(m: &model::Model, ident: &str) -> Result<bool, Item15Reject> {
    for ix in &m.airways.designator {
        if route_string(m, *ix)? == ident {
            return Ok(true);
        }
    }
    Ok(false)
}

fn looks_like_ats_designator(text: &str) -> bool {
    let bytes = text.as_bytes();
    let letters = bytes.iter().take_while(|b| b.is_ascii_uppercase()).count();
    let digits = bytes.len().saturating_sub(letters);
    (1..=2).contains(&letters)
        && (1..=3).contains(&digits)
        && bytes
            .get(letters..)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
}

fn airway_candidate(
    m: &model::Model,
    ident: &str,
    entries: &[FixIdentity],
    exits: &[FixIdentity],
    altitude_ft: i32,
) -> Result<(RouteStep, FixIdentity), Item15Reject> {
    let mut accepted = Vec::new();
    // The last point of each accepted step, as it was converted when the step was tried.
    let mut lasts = Vec::new();
    let mut found = false;
    let mut gap = false;
    let mut low = false;
    let mut unsupported = false;
    let mut ambiguous = false;
    let scan_cost = bounded_candidate_work(&[
        m.points
            .kind
            .len()
            .checked_mul(2)
            .ok_or(Item15Reject::Capacity)?,
        m.airways.designator.len(),
        m.airway_legs.from.len(),
        route::MAX_ROUTE_POINTS,
    ])?;
    let mut work = 0usize;
    if m.airways.location.len() != m.airways.designator.len() {
        return Err(Item15Reject::Model);
    }
    for row in 0..m.airways.designator.len() {
        if route_string(
            m,
            *m.airways.designator.get(row).ok_or(Item15Reject::Model)?,
        )? != ident
        {
            continue;
        }
        found = true;
        let designator = route_label(ident, false)?;
        let location = *m.airways.location.get(row).ok_or(Item15Reject::Model)?;
        for entry in entries {
            for exit in exits {
                charge_work(&mut work, scan_cost, MAX_RESOLVE_WORK)?;
                let step = RouteStep::Airway {
                    designator,
                    location,
                    entry: *entry,
                    exit: *exit,
                    planned_altitude_ft: altitude_ft,
                };
                match route_once(m, step) {
                    Ok(converted) => {
                        let before = accepted.len();
                        unique_step(&mut accepted, step)?;
                        if accepted.len() > before {
                            lasts.push(last_point(&converted)?);
                        }
                    }
                    Err(route::RouteFailure::Ambiguous) => ambiguous = true,
                    Err(route::RouteFailure::AirwayGap | route::RouteFailure::BorderCrossing) => {
                        gap = true
                    }
                    Err(route::RouteFailure::MeaNotSatisfied) => low = true,
                    Err(route::RouteFailure::UnsupportedConstraint) => unsupported = true,
                    Err(route::RouteFailure::MalformedModel) => return Err(Item15Reject::Model),
                    Err(route::RouteFailure::WorkLimit | route::RouteFailure::PointLimit) => {
                        return Err(Item15Reject::Capacity);
                    }
                    Err(_) => {}
                }
            }
        }
    }
    match accepted.as_slice() {
        [step] => Ok((*step, *lasts.first().ok_or(Item15Reject::Model)?)),
        [] if ambiguous => Err(Item15Reject::AmbiguousPoint),
        [] if gap => Err(Item15Reject::Discontinuity),
        [] if low => Err(Item15Reject::AltitudeBelowMea),
        [] if unsupported => Err(Item15Reject::UnsupportedAirwayConstraint),
        [] if found => Err(Item15Reject::AirwayDoesNotContainPoint),
        [] => Err(Item15Reject::UnknownAirway),
        _ => Err(Item15Reject::AmbiguousPoint),
    }
}

fn airport_candidates(
    m: &model::Model,
    ident: &str,
) -> Result<Vec<(model::PointIx, Label<12>, Label<4>)>, Item15Reject> {
    let mut out = Vec::new();
    for row in 0..m.points.kind.len() {
        if *m.points.kind.get(row).ok_or(Item15Reject::Model)? != model::point_kind::AIRPORT
            || route_string(m, *m.points.ident.get(row).ok_or(Item15Reject::Model)?)? != ident
        {
            continue;
        }
        let ix = model::PointIx::new(u32::try_from(row).map_err(|_| Item15Reject::Model)?);
        let name = route_label(
            route_string(m, *m.points.ident.get(row).ok_or(Item15Reject::Model)?)?,
            false,
        )?;
        // An airport outside the area NASR covers has no ICAO region code; it has no procedure
        // of the snapshot either, so its region is never used to name one.
        let region = route_label(
            route_string(m, *m.points.region.get(row).ok_or(Item15Reject::Model)?)?,
            true,
        )?;
        if !out.iter().any(|(old, _, _)| *old == ix) {
            out.push((ix, name, region));
        }
    }
    if out.is_empty() {
        Err(Item15Reject::UnknownPoint)
    } else {
        Ok(out)
    }
}

/// The part a CIFP route plays in a SID or STAR, from its route type (ARINC 424 section 5.7;
/// the same table for the conventional, RNAV and FMS forms, OA-RTE-014). A route type that is
/// none of these (an engine-out SID, `0`) is no part of an expansion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RouteRole {
    /// Leaves or joins at a runway: used only when the runway is known.
    Runway,
    /// The part every flight of the procedure flies.
    Common,
    /// Joins the common route to the airway system, named by its first or last fix.
    Enroute,
}

pub(crate) fn route_role(kind: u8, route_type: u8) -> Option<RouteRole> {
    use RouteRole::{Common, Enroute, Runway};
    match (kind, route_type) {
        (model::proc_kind::SID, b'1' | b'4' | b'F' | b'T') => Some(Runway),
        (model::proc_kind::SID, b'2' | b'5' | b'M') => Some(Common),
        (model::proc_kind::SID, b'3' | b'6' | b'S' | b'V') => Some(Enroute),
        (model::proc_kind::STAR, b'1' | b'4' | b'7' | b'F') => Some(Enroute),
        (model::proc_kind::STAR, b'2' | b'5' | b'8' | b'M') => Some(Common),
        (model::proc_kind::STAR, b'3' | b'6' | b'9' | b'S') => Some(Runway),
        _ => None,
    }
}

/// A SID or STAR as the routes of the CIFP give it, in the order flown.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ProcedureExpansion {
    steps: Vec<RouteStep>,
    /// The filed element beside the name is a fix of the procedure's routes that the expansion
    /// ends or starts at, so it is part of the expansion and not a point of its own.
    names_fix: bool,
}

/// One route of a procedure, read from the model.
struct RouteView<'a> {
    route_type: u8,
    name: &'a str,
    role: Option<RouteRole>,
    /// The idents of the legs that end at a point, in order.
    fixes: Vec<&'a str>,
}

impl RouteView<'_> {
    fn position(&self, fix: &str) -> Option<usize> {
        self.fixes.iter().position(|ident| *ident == fix)
    }
}

/// The routes of the procedure at a row of the model, each with its role and the idents of its
/// legs that end at a point, in the order the model holds them.
fn procedure_views<'a>(
    m: &'a model::Model,
    kind: u8,
    row: usize,
    work: &mut usize,
) -> Result<Vec<RouteView<'a>>, Item15Reject> {
    let span = *m.procs.routes.get(row).ok_or(Item15Reject::Model)?;
    let start = usize::try_from(span.start.get()).map_err(|_| Item15Reject::Model)?;
    let end = start
        .checked_add(usize::try_from(span.len).map_err(|_| Item15Reject::Model)?)
        .ok_or(Item15Reject::Model)?;
    if end > m.routes.route_type.len()
        || end > m.routes.transition.len()
        || end > m.routes.legs.len()
    {
        return Err(Item15Reject::Model);
    }
    let mut views = Vec::new();
    for route_row in start..end {
        let route_type = *m
            .routes
            .route_type
            .get(route_row)
            .ok_or(Item15Reject::Model)?;
        let name = route_string(
            m,
            *m.routes
                .transition
                .get(route_row)
                .ok_or(Item15Reject::Model)?,
        )?;
        let legs = *m.routes.legs.get(route_row).ok_or(Item15Reject::Model)?;
        let first = usize::try_from(legs.start.get()).map_err(|_| Item15Reject::Model)?;
        let count = usize::try_from(legs.len).map_err(|_| Item15Reject::Model)?;
        charge_work(work, count.saturating_add(1), MAX_RESOLVE_WORK)?;
        let mut fixes = Vec::new();
        for leg in first..first.checked_add(count).ok_or(Item15Reject::Model)? {
            let term = *m.legs.path_term.get(leg).ok_or(Item15Reject::Model)?;
            let fix = *m.legs.fix.get(leg).ok_or(Item15Reject::Model)?;
            if route::leg_has_point(term) && fix != model::PointIx::NONE {
                let ident_ix = *m.points.ident.get(fix.row()).ok_or(Item15Reject::Model)?;
                fixes.push(route_string(m, ident_ix)?);
            }
        }
        views.push(RouteView {
            route_type,
            name,
            role: route_role(kind, route_type),
            fixes,
        });
    }
    Ok(views)
}

/// The routes of the named SID or STAR of an airport that a filed route flies, in the order
/// flown (OA-RTE-014; ours, with the CIFP's own routes and route types):
///
/// - a SID: its runway transition when the runway is known, its common route, then the
///   enroute transition the next filed element names (by its identifier, else as a fix the
///   transition passes, the transition then flown to that fix);
/// - a STAR: the enroute transition the previous filed element names (by its identifier, else
///   as a fix the transition passes, the transition then flown from that fix), its common
///   route, then its runway transition when the runway is known.
///
/// An element beside the name that is a fix of no route of the procedure is no part of it. A
/// fix that several transitions pass is taken only when each gives the same fixes from it (or
/// to it, for a SID); otherwise the procedure is refused as not uniquely resolved.
fn procedure_expansion(
    m: &model::Model,
    airport: &str,
    kind: u8,
    ident: &str,
    neighbour: Option<&str>,
    runway: Option<&str>,
) -> Result<ProcedureExpansion, Item15Reject> {
    let airports = airport_candidates(m, airport)?;
    if m.procs.airport.len() != m.procs.kind.len()
        || m.procs.ident.len() != m.procs.kind.len()
        || m.procs.routes.len() != m.procs.kind.len()
    {
        return Err(Item15Reject::Model);
    }
    let mut work = bounded_candidate_work(&[airports
        .len()
        .checked_mul(m.procs.kind.len())
        .ok_or(Item15Reject::Capacity)?])?;
    let mut found = None;
    for (airport_ix, airport_ident, airport_region) in airports {
        for row in 0..m.procs.kind.len() {
            if *m.procs.kind.get(row).ok_or(Item15Reject::Model)? != kind
                || *m.procs.airport.get(row).ok_or(Item15Reject::Model)? != airport_ix
                || route_string(m, *m.procs.ident.get(row).ok_or(Item15Reject::Model)?)? != ident
                || !model::bit_get(&m.procs.coded, row)
            {
                continue;
            }
            if found.is_some() {
                return Err(Item15Reject::AmbiguousPoint);
            }
            found = Some((row, airport_ident, airport_region));
        }
    }
    let (row, airport_ident, airport_region) = found.ok_or(Item15Reject::UnsupportedProcedure)?;
    let views = procedure_views(m, kind, row, &mut work)?;
    let step_of = |view: &RouteView<'_>, cut: &str| -> Result<RouteStep, Item15Reject> {
        Ok(RouteStep::Procedure {
            airport_ident,
            airport_region,
            kind,
            ident: route_label(ident, false)?,
            route_type: view.route_type,
            transition: route_label(view.name, true)?,
            cut: route_label(cut, true)?,
        })
    };
    let with_role = |role: RouteRole| views.iter().filter(move |v| v.role == Some(role));
    let mut commons = with_role(RouteRole::Common);
    let common = commons.next();
    if commons.next().is_some() {
        return Err(Item15Reject::UnsupportedProcedure);
    }
    let sid = kind == model::proc_kind::SID;
    // The routes that join the common route to the airway system, with the fix to cut at.
    let mut joining: Option<(&RouteView<'_>, &str)> = None;
    let mut common_cut: Option<&str> = None;
    let mut names_fix = false;
    if let Some(fix) = neighbour {
        let named = with_role(RouteRole::Enroute)
            .filter(|v| v.name == fix)
            .collect::<Vec<_>>();
        let ends_common = common.is_some_and(|c| {
            if sid {
                c.fixes.last() == Some(&fix)
            } else {
                c.fixes.first() == Some(&fix)
            }
        });
        if named.len() > 1 {
            return Err(Item15Reject::UnsupportedProcedure);
        } else if let Some(view) = named.first() {
            joining = Some((view, ""));
            names_fix = true;
        } else if ends_common {
            names_fix = true;
        } else {
            // Transitions that pass the fix, taken only when they agree on the route from it.
            let passing = with_role(RouteRole::Enroute)
                .filter(|v| v.position(fix).is_some())
                .collect::<Vec<_>>();
            let side = |v: &RouteView<'_>| -> Vec<String> {
                let at = v.position(fix).unwrap_or(0);
                let part = if sid {
                    v.fixes.get(..=at)
                } else {
                    v.fixes.get(at..)
                };
                part.unwrap_or(&[])
                    .iter()
                    .map(|f| (*f).to_owned())
                    .collect()
            };
            if let Some(first) = passing.first() {
                if passing.iter().any(|v| side(v) != side(first)) {
                    return Err(Item15Reject::UnsupportedProcedure);
                }
                joining = Some((first, fix));
                names_fix = true;
            } else if common.is_some_and(|c| c.position(fix).is_some()) {
                common_cut = Some(fix);
                names_fix = true;
            }
        }
    }
    let mut steps = Vec::new();
    let runway_route = runway.map(|r| {
        with_role(RouteRole::Runway)
            .filter(|v| runway_matches(r, v.name))
            .collect::<Vec<_>>()
    });
    let runway_step = match runway_route.as_deref() {
        Some([view]) => Some(step_of(view, "")?),
        Some([]) | None => None,
        Some(_) => return Err(Item15Reject::UnsupportedProcedure),
    };
    let common_step = common
        .map(|c| step_of(c, common_cut.unwrap_or("")))
        .transpose()?;
    let joining_step = joining.map(|(v, cut)| step_of(v, cut)).transpose()?;
    if sid {
        steps.extend(runway_step);
        steps.extend(common_step);
        steps.extend(joining_step);
    } else {
        steps.extend(joining_step);
        steps.extend(common_step);
        steps.extend(runway_step);
    }
    Ok(ProcedureExpansion { steps, names_fix })
}

/// Whether a CIFP runway transition identifier (`RW07B`, `RW25`) is for the runway `RW25L`,
/// `25L` or `25`. A trailing `B` of the transition names both runways of a parallel pair.
fn runway_matches(runway: &str, transition: &str) -> bool {
    let runway = runway.strip_prefix("RW").unwrap_or(runway);
    let Some(name) = transition.strip_prefix("RW") else {
        return false;
    };
    let pair = name.strip_suffix('B').filter(|number| {
        runway.len() == name.len()
            && runway.get(..number.len()) == Some(*number)
            && runway.ends_with(['L', 'R', 'C'])
    });
    name == runway || pair.is_some()
}

/// Whether the airport has a SID or STAR of this kind that is the same procedure under another
/// revision: the name without its revision digits is the same and the digits are not. Such a
/// name is refused and never mapped to the revision the cycle does hold (OA-RTE-014).
fn procedure_other_revision_exists(
    m: &model::Model,
    airport: &str,
    kind: u8,
    ident: &str,
) -> Result<bool, Item15Reject> {
    let base = |name: &str| {
        name.trim_end_matches(|c: char| c.is_ascii_digit())
            .to_owned()
    };
    let wanted = base(ident);
    // A revision is one or two digits after the name; a name ending in more is a radial and
    // distance (`REFER090010`) and no procedure.
    let digits = ident.len() - wanted.len();
    if wanted.len() < 2 || !(1..=2).contains(&digits) {
        return Ok(false);
    }
    let airports = match airport_candidates(m, airport) {
        Ok(values) => values,
        Err(Item15Reject::UnknownPoint) => return Ok(false),
        Err(other) => return Err(other),
    };
    bounded_candidate_work(&[airports
        .len()
        .checked_mul(m.procs.kind.len())
        .ok_or(Item15Reject::Capacity)?])?;
    for (airport_ix, _, _) in airports {
        for row in 0..m.procs.kind.len() {
            if *m.procs.kind.get(row).ok_or(Item15Reject::Model)? == kind
                && *m.procs.airport.get(row).ok_or(Item15Reject::Model)? == airport_ix
            {
                let other = route_string(m, *m.procs.ident.get(row).ok_or(Item15Reject::Model)?)?;
                if other != ident && base(other) == wanted {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn procedure_name_exists(
    m: &model::Model,
    airport: &str,
    kind: u8,
    ident: &str,
) -> Result<bool, Item15Reject> {
    let airports = match airport_candidates(m, airport) {
        Ok(values) => values,
        Err(Item15Reject::UnknownPoint) => return Ok(false),
        Err(other) => return Err(other),
    };
    bounded_candidate_work(&[airports
        .len()
        .checked_mul(m.procs.kind.len())
        .ok_or(Item15Reject::Capacity)?])?;
    for (airport_ix, _, _) in airports {
        for row in 0..m.procs.kind.len() {
            if *m.procs.kind.get(row).ok_or(Item15Reject::Model)? == kind
                && *m.procs.airport.get(row).ok_or(Item15Reject::Model)? == airport_ix
                && route_string(m, *m.procs.ident.get(row).ok_or(Item15Reject::Model)?)? == ident
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Use the filed first/last point as route context for a SID/STAR without inventing a
/// procedure identifier. At departure the filed first point must be the final coded SID point;
/// at destination the filed last point must be the first coded STAR point.
fn procedure_for_edge_point(
    m: &model::Model,
    airport: &str,
    kind: u8,
    filed_candidates: &[FixIdentity],
    match_terminal: bool,
) -> Result<Option<RouteStep>, Item15Reject> {
    let airports = airport_candidates(m, airport)?;
    let mut accepted = Vec::new();
    let mut work = bounded_candidate_work(&[airports
        .len()
        .checked_mul(m.procs.kind.len())
        .ok_or(Item15Reject::Capacity)?])?;
    if m.procs.airport.len() != m.procs.kind.len()
        || m.procs.ident.len() != m.procs.kind.len()
        || m.procs.routes.len() != m.procs.kind.len()
    {
        return Err(Item15Reject::Model);
    }
    for (airport_ix, airport_ident, airport_region) in airports {
        for proc_row in 0..m.procs.kind.len() {
            if *m.procs.kind.get(proc_row).ok_or(Item15Reject::Model)? != kind
                || *m.procs.airport.get(proc_row).ok_or(Item15Reject::Model)? != airport_ix
                || !model::bit_get(&m.procs.coded, proc_row)
            {
                continue;
            }
            let ident = route_string(m, *m.procs.ident.get(proc_row).ok_or(Item15Reject::Model)?)?;
            let span = *m.procs.routes.get(proc_row).ok_or(Item15Reject::Model)?;
            let start = usize::try_from(span.start.get()).map_err(|_| Item15Reject::Model)?;
            let end = start
                .checked_add(usize::try_from(span.len).map_err(|_| Item15Reject::Model)?)
                .ok_or(Item15Reject::Model)?;
            if end > m.routes.route_type.len()
                || end > m.routes.transition.len()
                || end > m.routes.legs.len()
            {
                return Err(Item15Reject::Model);
            }
            for route_row in start..end {
                let route_type = *m
                    .routes
                    .route_type
                    .get(route_row)
                    .ok_or(Item15Reject::Model)?;
                let transition = route_string(
                    m,
                    *m.routes
                        .transition
                        .get(route_row)
                        .ok_or(Item15Reject::Model)?,
                )?;
                if route_type == 0 {
                    continue;
                }
                // The route's edge is its last (SID) or first (STAR) leg that ends at a point; the
                // legs are read here and only a route that names the filed point is converted.
                let leg_span = *m.routes.legs.get(route_row).ok_or(Item15Reject::Model)?;
                let first =
                    usize::try_from(leg_span.start.get()).map_err(|_| Item15Reject::Model)?;
                let count = usize::try_from(leg_span.len).map_err(|_| Item15Reject::Model)?;
                charge_work(&mut work, count.saturating_add(1), MAX_RESOLVE_WORK)?;
                let legs = first..first.checked_add(count).ok_or(Item15Reject::Model)?;
                let ends_at_point = |leg: &usize| {
                    m.legs
                        .path_term
                        .get(*leg)
                        .is_some_and(|term| route::leg_has_point(*term))
                };
                let edge_leg = if match_terminal {
                    legs.rev().find(ends_at_point)
                } else {
                    legs.clone().find(ends_at_point)
                };
                let Some(edge_leg) = edge_leg else {
                    continue;
                };
                let fix = *m.legs.fix.get(edge_leg).ok_or(Item15Reject::Model)?;
                if fix == model::PointIx::NONE {
                    continue;
                }
                let edge = point_identity(m, fix.row())?;
                if !filed_candidates
                    .iter()
                    .any(|filed| identity_eq(*filed, edge))
                {
                    continue;
                }
                let step = RouteStep::Procedure {
                    airport_ident,
                    airport_region,
                    kind,
                    ident: route_label(ident, false)?,
                    route_type,
                    transition: route_label(transition, true)?,
                    cut: route_label("", true)?,
                };
                charge_work(&mut work, m.procs.kind.len(), MAX_RESOLVE_WORK)?;
                match route_once(m, step) {
                    Ok(_) => unique_step(&mut accepted, step)?,
                    Err(route::RouteFailure::MalformedModel) => return Err(Item15Reject::Model),
                    Err(route::RouteFailure::WorkLimit | route::RouteFailure::PointLimit) => {
                        return Err(Item15Reject::Capacity);
                    }
                    Err(_) => {}
                }
            }
        }
    }
    match accepted.as_slice() {
        [step] => Ok(Some(*step)),
        // None, or several procedures end at the filed point: it is the point it names, and no
        // procedure is chosen among them.
        _ => Ok(None),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FiledAtom<'a> {
    Point {
        name: &'a str,
        level_ft: Option<i32>,
    },
    Dct,
    Rules,
    Truncate,
}

fn filed_level_change(group: &str) -> Result<Option<i32>, Item15Reject> {
    let bytes = group.as_bytes();
    let mut at = 0usize;
    let metric_m = bytes.first() == Some(&b'M') && bytes.get(4).is_some_and(u8::is_ascii_digit);
    if matches!(bytes.first(), Some(b'N' | b'K' | b'M')) && !metric_m {
        let width = if bytes.first() == Some(&b'M') { 4 } else { 5 };
        let speed = group.get(..width).ok_or(Item15Reject::MalformedGroup)?;
        if !(speed.starts_with('N') && speed.len() == 5
            || speed.starts_with('K') && speed.len() == 5
            || speed.starts_with('M') && speed.len() == 4)
            || !speed
                .get(1..)
                .is_some_and(|v| v.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(Item15Reject::MalformedGroup);
        }
        at = width;
    }
    let mut min = None;
    while at < bytes.len() {
        if group.get(at..) == Some("PLUS") {
            break;
        }
        let prefix = *bytes.get(at).ok_or(Item15Reject::MalformedGroup)?;
        let width = if matches!(prefix, b'S' | b'M') { 5 } else { 4 };
        let part = group
            .get(at..at.checked_add(width).ok_or(Item15Reject::MalformedGroup)?)
            .ok_or(Item15Reject::MalformedGroup)?;
        if !part
            .get(1..)
            .is_some_and(|v| v.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(Item15Reject::MalformedGroup);
        }
        let number = part
            .get(1..)
            .ok_or(Item15Reject::MalformedGroup)?
            .parse::<i32>()
            .map_err(|_| Item15Reject::MalformedGroup)?;
        let feet = match prefix {
            b'A' if width == 4 && number < 180 => number
                .checked_mul(100)
                .ok_or(Item15Reject::MalformedGroup)?,
            b'F' if width == 4 && number >= 180 => number
                .checked_mul(100)
                .ok_or(Item15Reject::MalformedGroup)?,
            b'S' | b'M' if width == 5 => {
                number
                    .checked_mul(3281)
                    .ok_or(Item15Reject::MalformedGroup)?
                    / 100
            }
            _ => return Err(Item15Reject::MalformedGroup),
        };
        min = Some(min.map_or(feet, |old: i32| old.min(feet)));
        at = at.checked_add(width).ok_or(Item15Reject::MalformedGroup)?;
    }
    if at == bytes.len() || group.get(at..) == Some("PLUS") {
        return Ok(min);
    }
    Err(Item15Reject::MalformedGroup)
}

fn filed_atom(token: &str) -> Result<FiledAtom<'_>, Item15Reject> {
    if token == "DCT" {
        return Ok(FiledAtom::Dct);
    }
    if matches!(token, "IFR" | "VFR") {
        return Ok(FiledAtom::Rules);
    }
    if token == "T" {
        return Ok(FiledAtom::Truncate);
    }
    if let Some(tail) = token.strip_prefix("C/") {
        let (name, group) = tail.split_once('/').ok_or(Item15Reject::MalformedGroup)?;
        if name.is_empty() {
            return Err(Item15Reject::MalformedGroup);
        }
        return Ok(FiledAtom::Point {
            name,
            level_ft: filed_level_change(group)?,
        });
    }
    if let Some((name, group)) = token.split_once('/') {
        if name.is_empty() || group.is_empty() {
            return Err(Item15Reject::MalformedGroup);
        }
        return Ok(FiledAtom::Point {
            name,
            level_ft: filed_level_change(group)?,
        });
    }
    if token.is_empty() || token.len() > 32 {
        return Err(Item15Reject::MalformedGroup);
    }
    Ok(FiledAtom::Point {
        name: token,
        level_ft: None,
    })
}

/// Resolve already parsed Item 15 route elements against the current NASR/CIFP model. No text is
/// repaired, no point identity is guessed, and candidates are retained until route topology or
/// airport/procedure context resolves them uniquely. Magnetic variations are explicit inputs.
pub fn resolve_icao_item15(
    m: &model::Model,
    elements: &[String],
    level_ft: Option<i32>,
    departure: &str,
    destination: &str,
    variations: &[MagneticVariationSource],
) -> Result<ResolvedItem15, Item15Reject> {
    resolve_item15_with(
        m,
        elements,
        level_ft,
        departure,
        destination,
        variations,
        AmbiguityPolicy::Refuse,
    )
}

/// [`resolve_icao_item15`] with a stated policy for a name that stays ambiguous.
pub fn resolve_item15_with(
    m: &model::Model,
    elements: &[String],
    level_ft: Option<i32>,
    departure: &str,
    destination: &str,
    variations: &[MagneticVariationSource],
    policy: AmbiguityPolicy,
) -> Result<ResolvedItem15, Item15Reject> {
    resolve_item15_with_runways(
        m,
        elements,
        level_ft,
        departure,
        destination,
        variations,
        Choices {
            policy,
            runways: Runways::default(),
        },
    )
}

/// The runways a flight is known to use, by CIFP designator (`RW07`, `07`, `25L`). A SID's
/// runway transition is flown only when the departure runway is known, a STAR's only when the
/// arrival runway is (OA-RTE-014).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Runways<'a> {
    pub departure: Option<&'a str>,
    pub arrival: Option<&'a str>,
}

/// What a caller chooses for a resolution: how a name that stays ambiguous is settled and the
/// runways the flight uses, where they are known.
#[derive(Clone, Copy, Debug)]
pub struct Choices<'a> {
    pub policy: AmbiguityPolicy,
    pub runways: Runways<'a>,
}

/// [`resolve_item15_with`] with the runways the flight uses, where they are known.
pub fn resolve_item15_with_runways(
    m: &model::Model,
    elements: &[String],
    level_ft: Option<i32>,
    departure: &str,
    destination: &str,
    variations: &[MagneticVariationSource],
    choices: Choices<'_>,
) -> Result<ResolvedItem15, Item15Reject> {
    let Choices { policy, runways } = choices;
    let _memo = MemoScope::enter();
    if elements.is_empty() || elements.len() > MAX_ROUTE_STEPS {
        return Err(Item15Reject::Capacity);
    }
    let total_text_bytes = elements
        .iter()
        .try_fold(0usize, |total, element| total.checked_add(element.len()))
        .ok_or(Item15Reject::Capacity)?;
    if total_text_bytes > MAX_ROUTE_TEXT_BYTES
        || elements
            .iter()
            .any(|element| element.len() > MAX_TOKEN_BYTES)
    {
        return Err(Item15Reject::Capacity);
    }
    bounded_candidate_work(&[
        m.points
            .kind
            .len()
            .checked_mul(elements.len())
            .ok_or(Item15Reject::Capacity)?,
        m.airways.designator.len(),
        m.airway_legs.from.len(),
        m.procs.kind.len(),
        m.routes.route_type.len(),
        m.legs.fix.len(),
    ])?;
    let atoms = elements
        .iter()
        .map(|token| filed_atom(token))
        .collect::<Result<Vec<_>, _>>()?;
    let mut steps = Vec::new();
    let mut evidence = Vec::new();
    let mut level_changes = Vec::new();
    let mut distance_choices = Vec::new();
    let mut previous = None;
    // Where the last point was when it is a coordinate point, which has no identity to keep.
    let mut coordinate_pos: Option<(i32, i32)> = None;
    let mut current_altitude = level_ft;
    let mut i = 0usize;
    // Whether the element just taken was an airway, whose last point an airway next to it starts from.
    let mut after_airway = false;
    // Whether a SID or STAR was taken from the text, though it gave no point.
    let mut procedure_seen = false;
    while i < atoms.len() {
        let chained = std::mem::take(&mut after_airway);
        match *atoms.get(i).ok_or(Item15Reject::MalformedGroup)? {
            FiledAtom::Rules | FiledAtom::Dct => i += 1,
            FiledAtom::Truncate => break,
            FiledAtom::Point {
                name,
                level_ft: changed,
            } => {
                if let Some(value) = changed {
                    current_altitude = Some(value);
                    level_changes.push(FiledLevelChange {
                        element_index: u8::try_from(i).map_err(|_| Item15Reject::Capacity)?,
                        point_token: name.to_owned(),
                        altitude_ft: value,
                    });
                }
                let significant_start = atoms.iter().position(|a| !matches!(a, FiledAtom::Rules));
                let significant_end = atoms
                    .iter()
                    .rposition(|a| !matches!(a, FiledAtom::Rules | FiledAtom::Truncate));
                if significant_start == Some(i) || significant_end == Some(i) {
                    let at_departure = significant_start == Some(i);
                    let (apt, kind) = if at_departure {
                        (departure, model::proc_kind::SID)
                    } else {
                        (destination, model::proc_kind::STAR)
                    };
                    let mut edge_evidence = Vec::new();
                    if let Ok(candidates) = resolve_point(m, name, variations, &mut edge_evidence)
                        .and_then(Resolved::model_points)
                    {
                        match procedure_for_edge_point(m, apt, kind, &candidates, at_departure) {
                            Ok(Some(step)) => {
                                steps.push(step);
                                evidence.extend(edge_evidence);
                                let converted =
                                    route_once(m, step).map_err(|_| Item15Reject::Model)?;
                                let last = usize::from(converted.len)
                                    .checked_sub(1)
                                    .ok_or(Item15Reject::Model)?;
                                previous = Some(FixIdentity {
                                    ident: *converted.ident.get(last).ok_or(Item15Reject::Model)?,
                                    region: *converted
                                        .region
                                        .get(last)
                                        .ok_or(Item15Reject::Model)?,
                                    scope: *converted.scope.get(last).ok_or(Item15Reject::Model)?,
                                    class: *converted.class.get(last).ok_or(Item15Reject::Model)?,
                                });
                                // An airway named next starts where the procedure ended.
                                after_airway = true;
                                i += 1;
                                continue;
                            }
                            Ok(None) | Err(Item15Reject::UnknownPoint) => {}
                            Err(other) => return Err(other),
                        }
                    }
                    // The element beside the name that may be one of the procedure's transitions:
                    // after a SID, before a STAR.
                    let neighbour = if at_departure {
                        atoms.get(i + 1)
                    } else {
                        i.checked_sub(1).and_then(|before| atoms.get(before))
                    };
                    let hint = neighbour.and_then(|a| match a {
                        FiledAtom::Point { name, .. } => Some(*name),
                        _ => None,
                    });
                    let runway = if at_departure {
                        runways.departure
                    } else {
                        runways.arrival
                    };
                    match procedure_expansion(m, apt, kind, name, hint, runway) {
                        Ok(expansion) => {
                            let mut end_point = None;
                            for step in &expansion.steps {
                                steps.push(*step);
                                let converted =
                                    route_once(m, *step).map_err(|failure| match failure {
                                        route::RouteFailure::MalformedModel => Item15Reject::Model,
                                        route::RouteFailure::WorkLimit
                                        | route::RouteFailure::PointLimit => Item15Reject::Capacity,
                                        _ => Item15Reject::UnsupportedProcedure,
                                    })?;
                                if converted.len > 0 {
                                    end_point = Some(last_point(&converted)?);
                                }
                            }
                            if steps.len() > MAX_ROUTE_STEPS {
                                return Err(Item15Reject::Capacity);
                            }
                            procedure_seen = true;
                            if end_point.is_some() {
                                previous = end_point;
                            }
                            // A SID's last fix named after it is the procedure's own, and is not
                            // taken again as a point.
                            i += if at_departure && expansion.names_fix {
                                2
                            } else {
                                1
                            };
                            after_airway = end_point.is_some();
                            continue;
                        }
                        Err(Item15Reject::UnsupportedProcedure)
                            if procedure_name_exists(m, apt, kind, name)?
                                || procedure_other_revision_exists(m, apt, kind, name)? =>
                        {
                            return Err(Item15Reject::UnsupportedProcedure);
                        }
                        Err(
                            other @ (Item15Reject::AmbiguousPoint
                            | Item15Reject::Model
                            | Item15Reject::Capacity),
                        ) => return Err(other),
                        Err(_) => {}
                    }
                }
                // An airway named straight after an airway starts where that one ended: `A.J12.C.J13.E`
                // is J12 from A to C and J13 from C to E (the fix between them is named once).
                let chain = match (chained, previous, atoms.get(i + 1)) {
                    (
                        true,
                        Some(last),
                        Some(FiledAtom::Point {
                            name: exit_name,
                            level_ft: exit_level,
                        }),
                    ) if named_airway(m, name)? => Some((&name, exit_name, exit_level, vec![last])),
                    _ => None,
                };
                let named_form = match (atoms.get(i + 1), atoms.get(i + 2)) {
                    (
                        Some(FiledAtom::Point {
                            name: airway_name, ..
                        }),
                        Some(FiledAtom::Point {
                            name: exit_name,
                            level_ft: exit_level,
                        }),
                    ) if chain.is_none() && named_airway(m, airway_name)? => {
                        let entries =
                            resolve_point(m, name, variations, &mut evidence)?.model_points()?;
                        Some((airway_name, exit_name, exit_level, entries))
                    }
                    _ => None,
                };
                let consumed = if chain.is_some() { 2 } else { 3 };
                if let Some((airway_name, exit_name, exit_level, entries)) = chain.or(named_form) {
                    {
                        let exits = resolve_point(m, exit_name, variations, &mut evidence)?
                            .model_points()?;
                        let mut contextual_entries = entries;
                        if let Some(last) = previous {
                            if contextual_entries.iter().any(|key| identity_eq(*key, last)) {
                                contextual_entries.retain(|key| identity_eq(*key, last));
                            }
                        }
                        let altitude = current_altitude.ok_or(Item15Reject::MissingRouteLevel)?;
                        let (airway, last) = airway_candidate(
                            m,
                            airway_name,
                            &contextual_entries,
                            &exits,
                            altitude,
                        )?;
                        let entry = match airway {
                            RouteStep::Airway { entry, .. } => entry,
                            _ => return Err(Item15Reject::Model),
                        };
                        if previous.is_some_and(|old| !identity_eq(old, entry)) {
                            steps.push(RouteStep::Direct(entry));
                        }
                        steps.push(airway);
                        previous = Some(last);
                        if let Some(value) = exit_level {
                            current_altitude = Some(*value);
                        }
                        i += consumed;
                        after_airway = true;
                        continue;
                    }
                }
                if let (
                    Some(FiledAtom::Point {
                        name: airway_name, ..
                    }),
                    Some(FiledAtom::Point { .. }),
                ) = (atoms.get(i + 1), atoms.get(i + 2))
                {
                    if looks_like_ats_designator(airway_name) {
                        match named_candidates(m, airway_name) {
                            Err(Item15Reject::UnknownPoint) => {
                                return Err(Item15Reject::UnknownAirway);
                            }
                            Err(other) => return Err(other),
                            Ok(_) => {}
                        }
                    }
                }
                let resolved = match resolve_point(m, name, variations, &mut evidence) {
                    Ok(values) => values,
                    Err(Item15Reject::UnknownPoint) if named_airway(m, name)? => {
                        return Err(Item15Reject::UnknownAirway);
                    }
                    Err(error) => return Err(error),
                };
                if let Some(point) = resolved.coordinate {
                    steps.push(RouteStep::Coordinate {
                        ident: point.ident,
                        lat_e7: point.lat_e7,
                        lon_e7: point.lon_e7,
                    });
                    previous = None;
                    coordinate_pos = Some((point.lat_e7, point.lon_e7));
                    i += 1;
                    continue;
                }
                let candidates = resolved.ids;
                let key = if let Some(last) =
                    previous.filter(|last| candidates.iter().any(|key| identity_eq(*key, *last)))
                {
                    last
                } else if candidates.len() == 1 {
                    *candidates.first().ok_or(Item15Reject::UnknownPoint)?
                } else if policy == AmbiguityPolicy::NearestPrevious {
                    let choice = nearest_previous(
                        m,
                        name,
                        &candidates,
                        previous,
                        coordinate_pos,
                        departure,
                    )?;
                    let key = choice.chosen;
                    distance_choices.push(choice);
                    key
                } else {
                    return Err(Item15Reject::AmbiguousPoint);
                };
                steps.push(if steps.is_empty() {
                    RouteStep::Fix(key)
                } else {
                    RouteStep::Direct(key)
                });
                previous = Some(key);
                i += 1;
            }
        }
    }
    if steps.is_empty() && procedure_seen {
        // The procedure gave no point (only runway routes, the runway not known) and the text
        // names none: there is no route to resolve.
        return Err(Item15Reject::UnsupportedProcedure);
    }
    if steps.is_empty() || steps.len() > MAX_ROUTE_STEPS {
        return Err(Item15Reject::Capacity);
    }
    let mut plan = route_empty_plan();
    for (index, step) in steps.iter().enumerate() {
        *plan.steps.get_mut(index).ok_or(Item15Reject::Capacity)? = *step;
    }
    plan.len = u8::try_from(steps.len()).map_err(|_| Item15Reject::Capacity)?;
    let mut converted = route::empty_converted_route();
    let report = route::convert_route(m, &plan, &mut converted);
    match report.failure {
        route::RouteFailure::None => Ok(ResolvedItem15 {
            route: converted,
            report,
            initial_level_ft: level_ft,
            level_changes,
            bearing_distance: evidence,
            distance_choices,
        }),
        route::RouteFailure::Ambiguous | route::RouteFailure::ProcedureConflict => {
            Err(Item15Reject::AmbiguousPoint)
        }
        route::RouteFailure::NotFound => Err(Item15Reject::UnknownPoint),
        route::RouteFailure::AirwayGap | route::RouteFailure::BorderCrossing => {
            Err(Item15Reject::Discontinuity)
        }
        route::RouteFailure::MalformedModel => Err(Item15Reject::Model),
        route::RouteFailure::WorkLimit | route::RouteFailure::PointLimit => {
            Err(Item15Reject::Capacity)
        }
        route::RouteFailure::MeaNotSatisfied => Err(Item15Reject::AltitudeBelowMea),
        _ => Err(Item15Reject::Discontinuity),
    }
}

/// The candidate nearest the previous resolved point, or the departure airport when there is
/// none. Candidates with no position, or two whose distances differ by under [`TIE_DISTANCE_M`],
/// are refused as ambiguous.
fn nearest_previous(
    m: &model::Model,
    token: &str,
    candidates: &[route::FixIdentity],
    previous: Option<route::FixIdentity>,
    coordinate_pos: Option<(i32, i32)>,
    departure: &str,
) -> Result<DistanceChoice, Item15Reject> {
    let at = |lat: i32, lon: i32| {
        oa_geo::LatLon::new(f64::from(lat) / 1e7, f64::from(lon) / 1e7)
            .map_err(|_| Item15Reject::Model)
    };
    let origin = match (previous, coordinate_pos) {
        (Some(key), _) => {
            let (lat, lon) = exact_position(m, key)?;
            at(lat, lon)?
        }
        (None, Some((lat, lon))) => at(lat, lon)?,
        (None, None) => {
            let airports = airport_candidates(m, departure)?;
            let [(ix, _, _)] = airports.as_slice() else {
                return Err(Item15Reject::AmbiguousPoint);
            };
            let row = ix.get() as usize;
            at(
                *m.points.lat.get(row).ok_or(Item15Reject::Model)?,
                *m.points.lon.get(row).ok_or(Item15Reject::Model)?,
            )?
        }
    };
    let ellipsoid = oa_geo::wgs84();
    let mut measured = Vec::with_capacity(candidates.len());
    for key in candidates {
        let (lat, lon) = exact_position(m, *key)?;
        let distance = ellipsoid
            .inverse(origin, at(lat, lon)?)
            .map_err(|_| Item15Reject::Model)?
            .distance_m;
        measured.push((distance, *key));
    }
    measured.sort_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0));
    let [(best, key), (next, other), ..] = measured.as_slice() else {
        return Err(Item15Reject::UnknownPoint);
    };
    if next - best < TIE_DISTANCE_M {
        // Equally near, but candidates within 1 NM of each other are one place (a VOR and the
        // NDB or DME at its site) and either gives the same route; two places are refused.
        let (lat_a, lon_a) = exact_position(m, *key)?;
        let (lat_b, lon_b) = exact_position(m, *other)?;
        let apart = ellipsoid
            .inverse(at(lat_a, lon_a)?, at(lat_b, lon_b)?)
            .map_err(|_| Item15Reject::Model)?
            .distance_m;
        if apart >= TIE_DISTANCE_M {
            return Err(Item15Reject::AmbiguousPoint);
        }
    }
    Ok(DistanceChoice {
        token: token.to_owned(),
        chosen: *key,
        candidates: u8::try_from(measured.len()).unwrap_or(u8::MAX),
        distance_m: u32::try_from(oa_ieee::round(*best) as i64).unwrap_or(u32::MAX),
    })
}

/// Convert a filed magnetic bearing and distance using a caller-supplied source variation.
/// East-positive variation is added to magnetic bearing to obtain true azimuth. This routine
/// never substitutes a default variation and rounds only the final coordinate to E7.
fn item15_bearing_distance_e7(
    lat_e7: i32,
    lon_e7: i32,
    bearing_magnetic_deg: u16,
    distance_nm: u16,
    variation_cdeg_east: i16,
) -> Result<(i32, i32), ()> {
    if !(-90 * 10_000_000..=90 * 10_000_000).contains(&lat_e7)
        || !(-180 * 10_000_000..=180 * 10_000_000).contains(&lon_e7)
        || bearing_magnetic_deg > 360
        || !(1..=999).contains(&distance_nm)
        || !(-18_000..=18_000).contains(&variation_cdeg_east)
    {
        return Err(());
    }
    let lat = f64::from(lat_e7) / 10_000_000.0;
    let lon = f64::from(lon_e7) / 10_000_000.0;
    let origin = oa_geo::LatLon::new(lat, lon).map_err(|_| ())?;
    let azimuth = f64::from(bearing_magnetic_deg) + f64::from(variation_cdeg_east) / 100.0;
    let distance_m = f64::from(distance_nm) * 1852.0;
    let result = oa_geo::wgs84()
        .direct(origin, azimuth, distance_m)
        .map_err(|_| ())?;
    let lat = crate::core::geom::deg_to_e7(result.position.lat()).ok_or(())?;
    let lon = crate::core::geom::deg_to_e7(result.position.lon()).ok_or(())?;
    Ok((lat, lon))
}

#[cfg(test)]
mod work_tests {
    use super::*;

    // Derivation: the work of a resolution is the sum of what each candidate scans, and the limit
    // is inclusive: 8 times the conversion's own limit of 1,048,576 rows.
    #[test]
    fn the_work_limit_is_8_times_the_conversion_limit() {
        assert_eq!(MAX_RESOLVE_WORK, 8_388_608);
    }

    #[test]
    fn a_candidate_total_is_the_sum_of_its_parts_and_at_most_the_limit() {
        assert_eq!(bounded_candidate_work(&[]), Ok(0));
        assert_eq!(bounded_candidate_work(&[2, 3, 5]), Ok(10));
        assert_eq!(
            bounded_candidate_work(&[MAX_RESOLVE_WORK]),
            Ok(MAX_RESOLVE_WORK)
        );
        assert_eq!(
            bounded_candidate_work(&[MAX_RESOLVE_WORK, 1]),
            Err(Item15Reject::Capacity)
        );
        assert_eq!(
            bounded_candidate_work(&[usize::MAX, 1]),
            Err(Item15Reject::Capacity)
        );
    }

    #[test]
    fn charged_work_may_reach_the_limit_and_not_pass_it() {
        let mut work = 0;
        assert_eq!(charge_work(&mut work, 4, 10), Ok(()));
        assert_eq!(charge_work(&mut work, 6, 10), Ok(()));
        assert_eq!(work, 10);
        assert_eq!(charge_work(&mut work, 1, 10), Err(Item15Reject::Capacity));
        let mut work = usize::MAX;
        assert_eq!(
            charge_work(&mut work, 1, usize::MAX),
            Err(Item15Reject::Capacity)
        );
        let mut work = 0;
        assert_eq!(charge_work(&mut work, 0, 0), Ok(()));
        assert_eq!(charge_work(&mut work, 1, 0), Err(Item15Reject::Capacity));
    }
}

#[cfg(test)]
mod memo_tests {
    use super::*;
    use crate::core::model::{AirwayLegIx, Meta, PointIx, Span, StrIx};

    fn intern(m: &mut model::Model, value: &str) -> StrIx {
        let raw = u32::try_from(m.strings.offsets.len() - 1).unwrap_or(u32::MAX);
        m.strings.text.push_str(value);
        let end = u32::try_from(m.strings.text.len()).unwrap_or(u32::MAX);
        m.strings.offsets.push(end);
        StrIx::new(raw)
    }

    fn point(m: &mut model::Model, ident: &str, region: &str, lat: i32) -> PointIx {
        let ix = u32::try_from(m.points.kind.len()).unwrap_or(u32::MAX);
        let ident = intern(m, ident);
        let region = intern(m, region);
        m.points.kind.push(model::point_kind::FIX);
        m.points.lat.push(lat);
        m.points.lon.push(0);
        m.points.elev_ft.push(model::ELEV_NONE);
        m.points.ident.push(ident);
        m.points.alt_ident.push(StrIx::NONE);
        m.points.region.push(region);
        m.points.scope.push(StrIx::NONE);
        m.points.name.push(StrIx::NONE);
        PointIx::new(ix)
    }

    /// J12 from A to B with a MEA of 6,000 ft, and two points named DUP.
    fn world() -> model::Model {
        let mut m = model::Model {
            meta: Meta {
                nasr_effective: 20261101,
                cifp_cycle: 2611,
                artcc: "TEST".into(),
                buffer_m: 0,
                nasr_sha256: [0; 32],
                cifp_sha256: [0; 32],
            },
            strings: model::StrTable::default(),
            points: model::Points::default(),
            vertices: Vec::new(),
            boundaries: model::Boundaries::default(),
            segments: model::Segments::default(),
            airways: model::Airways::default(),
            airway_legs: model::AirwayLegs::default(),
            procs: model::Procs::default(),
            routes: model::Routes::default(),
            legs: model::Legs::default(),
            preferred_route_state: model::preferred_route_state::UNAVAILABLE,
            preferred_routes: model::PreferredRoutes::default(),
            preferred_route_segments: model::PreferredRouteSegments::default(),
            mora: model::Mora::default(),
            unresolved: model::Unresolved::default(),
            disagreements: model::Disagreements::default(),
            cycle_override: None,
        };
        let a = point(&mut m, "A", "K1", 100);
        let b = point(&mut m, "B", "K1", 200);
        point(&mut m, "DUP", "K1", 300);
        point(&mut m, "DUP", "K2", 400);
        let designator = intern(&mut m, "J12");
        m.airways.designator.push(designator);
        m.airways.location.push(b'H');
        m.airways.legs.push(Span {
            start: AirwayLegIx::new(0),
            len: 1,
        });
        m.airway_legs.from.push(a);
        m.airway_legs.to.push(b);
        m.airway_legs.mea_ft.push(6000);
        m.airway_legs.mea_opp_ft.push(model::ALT_NONE);
        m.airway_legs.gps_mea_ft.push(model::ALT_NONE);
        m.airway_legs.mea_dir.push(model::compass::NONE);
        m.airway_legs.gps_mea_dir.push(model::compass::NONE);
        model::bit_push(&mut m.airway_legs.gap, false);
        model::bit_push(&mut m.airway_legs.signal_gap, false);
        model::bit_push(&mut m.airway_legs.dogleg, false);
        m
    }

    fn step(m: &model::Model, altitude_ft: i32) -> Option<RouteStep> {
        Some(RouteStep::Airway {
            designator: route_label("J12", false).ok()?,
            location: b'H',
            entry: point_identity(m, 0).ok()?,
            exit: point_identity(m, 1).ok()?,
            planned_altitude_ft: altitude_ft,
        })
    }

    // REQ: OA-FLT-073
    #[test]
    fn a_remembered_lookup_answers_as_the_scan_does() {
        // Derivation: one name with one point, one with two, one with none and one too long for a
        // route label; the positions of a point and of a name no row has; the airway above and
        // below its MEA. Each is asked twice inside a scope and must be what the scan says, both
        // times.
        let m = world();
        let _scope = MemoScope::enter();
        for name in ["A", "DUP", "NOPE", "ABCDEFGHIJKLM"] {
            let scan = scan_named(&m, name);
            assert_eq!(named_candidates(&m, name), scan, "{name}");
            assert_eq!(named_candidates(&m, name), scan, "{name} again");
        }
        assert_eq!(scan_named(&m, "DUP").map(|ids| ids.len()), Ok(2));
        assert_eq!(scan_named(&m, "NOPE"), Err(Item15Reject::UnknownPoint));
        let mut keys = Vec::new();
        for row in 0..m.points.kind.len() {
            keys.extend(point_identity(&m, row).ok());
        }
        assert_eq!(keys.len(), 4);
        keys.extend(keys.first().map(|key| FixIdentity {
            class: key.class.wrapping_add(1),
            ..*key
        }));
        for key in keys {
            let scan = scan_position(&m, key);
            assert_eq!(exact_position(&m, key), scan);
            assert_eq!(exact_position(&m, key), scan);
        }
        for altitude_ft in [9000, 5000] {
            let step = step(&m, altitude_ft);
            assert!(step.is_some(), "the fixture has both ends");
            let Some(step) = step else { continue };
            let converted = convert_once(&m, step);
            assert_eq!(converted.is_ok(), altitude_ft == 9000);
            for _ in 0..2 {
                assert_eq!(route_once(&m, step), converted);
            }
        }
    }

    // REQ: OA-FLT-073
    #[test]
    fn a_lookup_is_remembered_until_the_outermost_scope_ends_and_not_outside_one() {
        // Derivation: the model is changed between two lookups by adding a second point named A, so
        // a fresh scan finds two and a remembered answer still says one.
        let count = |m: &model::Model| named_candidates(m, "A").map(|ids| ids.len());
        let mut m = world();
        assert_eq!(count(&m), Ok(1));
        point(&mut m, "A", "K2", 500);
        assert_eq!(count(&m), Ok(2), "nothing is remembered outside a scope");

        let mut m = world();
        let outer = MemoScope::enter();
        let inner = MemoScope::enter();
        assert_eq!(count(&m), Ok(1));
        drop(inner);
        point(&mut m, "A", "K2", 500);
        assert_eq!(count(&m), Ok(1), "the outer scope still holds it");
        drop(outer);
        let _scope = MemoScope::enter();
        assert_eq!(count(&m), Ok(2), "the next scope starts empty");
    }
}

//! The aerodrome of a report: its designator, which [`super::decode_report`] gives, and its
//! `aixm:ARP` position and elevation, which that projection leaves out.

use oa_xml::{Limits, Parser};

use super::*;

pub(super) fn aerodrome(
    doc: &oa_xml::Doc<'_>,
    wrapper: usize,
    input: &[u8],
    stats: &mut DecodeStats,
) -> Result<String, DecodeError> {
    check_attributes(doc, wrapper, input, &[], stats)?;
    let aerodrome = only_child(doc, wrapper, AIXM, b"AirportHeliport", input, stats)?;
    require_gml_id(doc, aerodrome, input, stats)?;
    check_attributes(doc, aerodrome, input, &[], stats)?;
    // AirportHeliport has required sibling metadata such as gml:identifier; extract exactly one
    // inline timeSlice while leaving the other AIXM feature properties outside this projection.
    let time_slice = unique_child(doc, aerodrome, AIXM, b"timeSlice", input, stats)?;
    check_attributes(doc, time_slice, input, &[], stats)?;
    let slice = only_child(
        doc,
        time_slice,
        AIXM,
        b"AirportHeliportTimeSlice",
        input,
        stats,
    )?;
    require_gml_id(doc, slice, input, stats)?;
    check_attributes(doc, slice, input, &[], stats)?;
    let interpretation = unique_child(doc, slice, AIXM, b"interpretation", input, stats)?;
    check_attributes(doc, interpretation, input, &[], stats)?;
    match scalar_text(doc, interpretation, input, stats)?.as_slice() {
        b"BASELINE" => validate_aixm_slice_time(doc, slice, input, stats)?,
        b"SNAPSHOT" => validate_aixm_snapshot_time(doc, slice, input, stats)?,
        _ => {
            refuse(stats);
            return Err(DecodeError {
                failure: DecodeFailure::UnsupportedConstruct,
                stats: *stats,
                context: "aixm-interpretation",
            });
        }
    }
    let designator = unique_child(doc, slice, AIXM, b"designator", input, stats)?;
    check_attributes(doc, designator, input, &[], stats)?;
    let raw = scalar_text(doc, designator, input, stats)?;
    if raw.len() < 3 || raw.len() > 8 || !raw.iter().all(u8::is_ascii_alphanumeric) {
        return Err(err(DecodeFailure::InvalidValue, *stats));
    }
    String::from_utf8(raw).map_err(|_| err(DecodeFailure::InvalidValue, *stats))
}

fn validate_aixm_snapshot_time(
    doc: &oa_xml::Doc<'_>,
    slice: usize,
    input: &[u8],
    stats: &mut DecodeStats,
) -> Result<(), DecodeError> {
    let valid = unique_child(doc, slice, GML, b"validTime", input, stats)?;
    check_attributes(doc, valid, input, &[], stats)?;
    if first_child(doc, valid).is_some() {
        refuse(stats);
        return Err(DecodeError {
            failure: DecodeFailure::UnsupportedConstruct,
            stats: *stats,
            context: "snapshot-validTime",
        });
    }
    no_significant_text(doc, valid, input, stats)
}

fn validate_aixm_slice_time(
    doc: &oa_xml::Doc<'_>,
    slice: usize,
    input: &[u8],
    stats: &mut DecodeStats,
) -> Result<(), DecodeError> {
    // AirportHeliportTimeSlice contains other required siblings such as interpretation and
    // designator; select its one GML validTime property without rejecting those AIXM fields.
    let valid_time = unique_child(doc, slice, GML, b"validTime", input, stats)?;
    check_attributes(doc, valid_time, input, &[], stats)?;
    let period = only_child(doc, valid_time, GML, b"TimePeriod", input, stats)?;
    require_gml_id(doc, period, input, stats)?;
    let (begin, end) = exact_children2(
        doc,
        period,
        GML,
        b"beginPosition",
        b"endPosition",
        input,
        stats,
    )?;
    check_attributes(doc, begin, input, &[], stats)?;
    let begin_ms = parse_time(&scalar_text(doc, begin, input, stats)?)
        .ok_or_else(|| err(DecodeFailure::InvalidValue, *stats))?;
    check_attributes(doc, end, input, &[b"indeterminatePosition"], stats)?;
    match attr_value(doc, end, input, b"indeterminatePosition", stats)? {
        Some(b"unknown") => {
            if first_child(doc, end).is_some() {
                return Err(err(DecodeFailure::InvalidValue, *stats));
            }
            no_significant_text(doc, end, input, stats)?;
            Ok(())
        }
        Some(_) => Err(err(DecodeFailure::UnsupportedConstruct, *stats)),
        None => {
            let end_ms = parse_time(&scalar_text(doc, end, input, stats)?)
                .ok_or_else(|| err(DecodeFailure::InvalidValue, *stats))?;
            if end_ms < begin_ms {
                return Err(err(DecodeFailure::InvalidValue, *stats));
            }
            Ok(())
        }
    }
}

/// An aerodrome reference point as a report gives it, on WGS-84.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AerodromePosition {
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// `None` when the report gives no elevation in metres or feet.
    pub elevation_m: Option<f64>,
}

/// The reference point of the report's aerodrome. `None` when the report does not parse, names no
/// point, or names one in another reference system than EPSG 4326 (latitude first).
pub fn aerodrome_position(input: &[u8]) -> Option<AerodromePosition> {
    if input.len() > MAX_DOCUMENT_BYTES {
        return None;
    }
    let mut parser = Parser::new(Limits {
        max_input_bytes: MAX_DOCUMENT_BYTES,
        max_depth: 64,
        max_elements: MAX_ELEMENTS,
        max_attributes: MAX_ATTRIBUTES,
        max_attrs_per_elem: 64,
        max_name_len: 256,
        max_text_nodes: MAX_TEXT_NODES,
        max_ns_bindings: MAX_NAMESPACE_BINDINGS,
    })
    .ok()?;
    let doc = parser.parse(input).ok()?;
    let arp = (0..doc.elem_name.len()).find(|&ix| {
        name(&doc, ix, input).is_ok_and(|n| n == b"ARP")
            && elem_is(&doc, ix, input, AIXM).unwrap_or(false)
    })?;
    let point = first_child(&doc, arp)?;
    let mut stats = DecodeStats::default();
    let srs = attr_value(&doc, point, input, b"srsName", &mut stats).ok()??;
    if !srs.ends_with(b"4326") {
        return None;
    }
    let (mut at, mut elevation_m) = (None, None);
    let mut child = first_child(&doc, point);
    while let Some(ix) = child {
        let local = name(&doc, ix, input).ok()?;
        if local == b"pos" && elem_is(&doc, ix, input, GML).ok()? {
            let text = scalar_text(&doc, ix, input, &mut stats).ok()?;
            let mut values = std::str::from_utf8(&text).ok()?.split_ascii_whitespace();
            let lat = degrees_or_height(values.next()?)?;
            let lon = degrees_or_height(values.next()?)?;
            at = (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some((lat, lon));
        } else if local == b"elevation" && elem_is(&doc, ix, input, AIXM).ok()? {
            let metres_per_unit = match attr_value(&doc, ix, input, b"uom", &mut stats).ok()? {
                Some(b"M") => Some(1.0),
                Some(b"FT") => Some(0.3048),
                _ => None,
            };
            let value = scalar_text(&doc, ix, input, &mut stats).ok();
            elevation_m = metres_per_unit.zip(value).and_then(|(scale, text)| {
                let value = degrees_or_height(std::str::from_utf8(&text).ok()?)?;
                (value.abs() < 30_000.0).then_some(value * scale)
            });
        }
        child = next_sibling(&doc, ix);
    }
    let (lat_deg, lon_deg) = at?;
    Some(AerodromePosition {
        lat_deg,
        lon_deg,
        elevation_m,
    })
}

/// A plain decimal as a finite number, its places past the sixth (a tenth of a metre of latitude)
/// left off.
fn degrees_or_height(text: &str) -> Option<f64> {
    let cut = text
        .find('.')
        .map_or(text.len(), |dot| text.len().min(dot + 7));
    let (kept, rest) = (text.get(..cut)?, text.get(cut..)?);
    if !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (mantissa, scale) = parse_decimal(kept)?;
    let divisor = (0..scale).fold(1.0, |power, _| power * 10.0);
    Some(mantissa as f64 / divisor)
}

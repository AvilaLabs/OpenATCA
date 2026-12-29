//! The build of a terminal facility's adaptation (OA-ASP-084): the area of its parent centers,
//! and the section with the airports `ATC_BASE` gives it. **Shell**, offline (C6).

use crate::build::{
    build_model_scoped, geo, nasr_pos, store_pos, BuildError, BuildInfo, BuildOutput, BuildParams,
    Rounding, Scope,
};
use crate::geom::{build_area, latlon_e7};
use crate::model::{bit_get, point_kind, str_or_empty, Model, PointIx, StrIx};
use crate::sources::Sources;
use crate::terminal::{check, Terminal, Unit};
use oa_geo::{Ellipsoid, LatLon};
use oa_nasr as nasr;

/// The terminal facility to build for. What no source holds is given: the codes of its units. Its
/// parent centers are those of the [`BuildParams`].
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct TerminalSpec {
    pub facility: String,
    pub units: Vec<Unit>,
}

/// Builds the model of a terminal facility. Refused when a parent is no center, when a unit is of
/// no parent, when no airport names the facility as its approach control, and when one that does
/// is not an airport of the parents' area.
pub fn build_terminal(
    src: &Sources,
    params: &BuildParams,
    scope: Scope,
    spec: &TerminalSpec,
) -> Result<BuildOutput, BuildError> {
    let mut parents = vec![params.artcc.clone()];
    parents.extend(params.more_artccs.iter().cloned());
    let mut built = build_model_scoped(src, params, scope)?;
    let airports = served(src, &built.model, &spec.facility)?;
    let terminal = Terminal {
        facility: spec.facility.clone(),
        parents,
        units: spec.units.clone(),
        airports,
    };
    check(&terminal, &built.model.meta.artcc, &built.model.points).map_err(BuildError::Terminal)?;
    built.model.terminal = Some(terminal);
    Ok(built)
}

/// The airport points of the airports that name `facility` as their approach control, first or
/// second, in order.
fn served(src: &Sources, model: &Model, facility: &str) -> Result<Vec<PointIx>, BuildError> {
    let of_it = |provider: &Option<String>| provider.as_deref() == Some(facility);
    let named: Vec<&str> = src
        .nasr
        .atc
        .iter()
        .filter(|site| {
            site.site_no.is_some()
                && (of_it(&site.approach_primary) || of_it(&site.approach_secondary))
        })
        .map(|site| site.facility_id.as_str())
        .collect();
    if named.is_empty() {
        return Err(BuildError::Terminal(format!(
            "no airport of NASR ATC_BASE names {facility:?} as its approach control"
        )));
    }
    let points = &model.points;
    // An airport point is named by its ICAO identifier, the FAA's then beside it.
    let faa = |row: usize| {
        let other = points.alt_ident.get(row).filter(|ix| **ix != StrIx::NONE);
        let ix = other.or_else(|| points.ident.get(row));
        ix.map_or("", |ix| str_or_empty(&model.strings, *ix))
    };
    let mut found: Vec<(&str, u32)> = (0u32..)
        .zip(&points.kind)
        .filter(|(row, kind)| {
            **kind == point_kind::AIRPORT && bit_get(&points.src_nasr, *row as usize)
        })
        .map(|(row, _)| (faa(row as usize), row))
        .collect();
    found.sort_unstable();
    let mut airports = Vec::with_capacity(named.len());
    let mut unknown = Vec::new();
    for id in named {
        match found.binary_search_by_key(&id, |(ident, _)| *ident) {
            Ok(at) => airports.extend(found.get(at).map(|(_, row)| PointIx::new(*row))),
            Err(_) => unknown.push(id),
        }
    }
    if !unknown.is_empty() {
        return Err(BuildError::Terminal(format!(
            "{facility:?} serves airports that are not in the parent centers' area: {}",
            unknown.join(" ")
        )));
    }
    airports.sort_unstable();
    airports.dedup();
    Ok(airports)
}

/// Appends the HIGH and LOW rings of `center` to `rings`, each checked on its own.
pub(crate) fn area_rings(
    src: &Sources,
    center: &str,
    ell: &Ellipsoid,
    info: &mut BuildInfo,
    rings: &mut Vec<Vec<LatLon>>,
) -> Result<(), BuildError> {
    let own: Vec<&nasr::arb::Boundary> = src
        .nasr
        .boundaries
        .iter()
        .filter(|b| {
            b.location_id == *center
                && b.boundary_type == "ARTCC"
                && (b.altitude == "HIGH" || b.altitude == "LOW")
        })
        .collect();
    if own.is_empty() || !src.nasr.arb_base.iter().any(|a| a.location_id == *center) {
        return Err(BuildError::UnknownArtcc(center.to_string()));
    }
    // The report names the first center.
    if rings.is_empty() {
        info.artcc_name = src
            .nasr
            .arb_base
            .iter()
            .find(|a| a.location_id == *center)
            .and_then(|a| a.location_name.clone())
            .unwrap_or_default();
    }
    for b in &own {
        let mut ring = Vec::with_capacity(b.points.len());
        for p in &b.points {
            let (la, lo) = store_pos(
                ell,
                &mut Rounding::default(),
                "boundary",
                nasr_pos(&p.position),
            )?;
            ring.push(latlon_e7(la, lo).map_err(geo("reading a boundary vertex"))?);
        }
        let label: &'static str = if b.altitude == "HIGH" { "HIGH" } else { "LOW" };
        info.area_rings.push(format!(
            "{} {} ({} vertices, source NASR ARB_SEG)",
            center,
            label,
            ring.len()
        ));
        // Validate each ring on its own so the error names it.
        build_area(vec![ring.clone()], 0.0).map_err(|error| BuildError::BadBoundary {
            stratum: label,
            error,
        })?;
        rings.push(ring);
    }
    Ok(())
}

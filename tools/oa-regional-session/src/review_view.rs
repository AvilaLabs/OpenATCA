//! The named scopes of a recorded review run (`--review-view`): which layers are drawn, and for an
//! airport's view where it is centred, from the adaptation's own point for that airport.

use crate::surveillance::SurveillanceConfig;
use oa_airspace::core::model::{self, Model};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionalReviewView {
    Overview,
    Detailed,
    /// Centred on the airport of this code in the adaptation, zeros after a short code.
    Airport([u8; 4]),
}

impl RegionalReviewView {
    /// `overview`, `detailed` or `airport=CODE`, a code of three or four capital letters and digits.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "overview" => return Some(Self::Overview),
            "detailed" => return Some(Self::Detailed),
            _ => {}
        }
        let code = value.strip_prefix("airport=")?.as_bytes();
        let plain = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit();
        if !(3..=4).contains(&code.len()) || !code.iter().all(plain) {
            return None;
        }
        let mut held = [0; 4];
        held.get_mut(..code.len())?.copy_from_slice(code);
        Some(Self::Airport(held))
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Overview => "OVERVIEW_180NM",
            Self::Detailed => "DETAILED_180NM",
            Self::Airport(_) => "AIRPORT_60NM",
        }
    }

    pub const fn map_detail(self) -> &'static str {
        match self {
            Self::Overview => "BOUNDARIES_IFR_AIRPORTS",
            Self::Detailed | Self::Airport(_) => "ALL_EXISTING_LAYERS",
        }
    }

    pub fn map_layers(self) -> oa_display::core::scene::Layers {
        let mut layers = oa_display::core::scene::layers_all();
        if self == Self::Overview {
            layers.high_airways = false;
            layers.low_airways = false;
            layers.vors = false;
            layers.fixes = false;
            layers.rings = false;
        }
        layers
    }

    pub const fn ifr_airports_only(self) -> bool {
        matches!(self, Self::Overview)
    }

    pub const fn fixes_to_view_range(self) -> bool {
        matches!(self, Self::Detailed)
    }
}

/// The scope of `view` over `model`: the session's own `cfg`, or one centred on the view's airport.
pub fn resolve_regional_review_view(
    model: &Model,
    view: RegionalReviewView,
    cfg: SurveillanceConfig,
) -> Result<SurveillanceConfig, String> {
    match view {
        RegionalReviewView::Overview | RegionalReviewView::Detailed => Ok(cfg),
        RegionalReviewView::Airport(code) => review_airport_config(model, code),
    }
}

fn review_airport_config(model: &Model, code: [u8; 4]) -> Result<SurveillanceConfig, String> {
    let code = core::str::from_utf8(&code)
        .map_err(|_| "review airport code is malformed")?
        .trim_end_matches('\0');
    // A contiguous-states airport is listed with or without its K.
    let short = code.strip_prefix('K').filter(|short| short.len() == 3);
    let named = |ident: &str| ident == code || Some(ident) == short;
    let count = model.points.kind.len();
    if model.points.lat.len() != count
        || model.points.lon.len() != count
        || model.points.ident.len() != count
        || model.points.alt_ident.len() != count
    {
        return Err("review model airport geometry columns are inconsistent".into());
    }
    let mut selected = None;
    for row in 0..count {
        if model.points.kind.get(row) != Some(&model::point_kind::AIRPORT) {
            continue;
        }
        let ident_ix = *model
            .points
            .ident
            .get(row)
            .ok_or("review airport identifier column is inconsistent")?;
        let ident = model::str_at(&model.strings, ident_ix)
            .ok_or("review airport identifier is malformed")?;
        let alt_ix = *model
            .points
            .alt_ident
            .get(row)
            .ok_or("review airport alternate identifier column is inconsistent")?;
        let alternate = if alt_ix == model::StrIx::NONE {
            None
        } else {
            Some(model::str_at(&model.strings, alt_ix).ok_or("review airport alias is malformed")?)
        };
        if !named(ident) && !alternate.is_some_and(named) {
            continue;
        }
        if selected.is_some() {
            return Err("review model has more than one point of the airport".into());
        }
        let latitude = *model
            .points
            .lat
            .get(row)
            .ok_or("review airport latitude column is inconsistent")?;
        let longitude = *model
            .points
            .lon
            .get(row)
            .ok_or("review airport longitude column is inconsistent")?;
        if !(-900_000_000..=900_000_000).contains(&latitude)
            || !(-1_800_000_000..=1_800_000_000).contains(&longitude)
            || latitude.abs() == 900_000_000
        {
            return Err("review model airport coordinates are invalid".into());
        }
        selected = Some((latitude, longitude));
    }
    let (centre_lat_e7, centre_lon_e7) =
        selected.ok_or("review model has no point of the airport")?;
    Ok(SurveillanceConfig {
        centre_lat_e7,
        centre_lon_e7,
        range_nm: 60.0,
    })
}

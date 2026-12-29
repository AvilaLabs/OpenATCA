//! The vertical minimum the conflict probe judges a pair by (OA-REG-073).
//!
//! It is conflict alert's (OA-CA-008): the volumes of the same configuration, the first that holds
//! a place, and of a pair the largest at each aircraft's own place and at the midpoint. Conflict
//! alert asks it of the places now; the probe asks it of every segment of its prediction, so a
//! place is there a [`Stretch`], the box and altitude range an aircraft is in during the segment,
//! and the answer is the largest minimum of any place in it. It is never below
//! [`PROBE_VERTICAL_FT`], whatever smaller minimum a volume has.
//! The prefilters rest on a stretch that lies in another having a minimum no larger than the other's.

use crate::probe::{ProbeTrajectory, PROBE_VERTICAL_FT};
pub use crate::stretch::Stretch;
use crate::stretch::{between, largest_minima, stretch_of, Knot};
use crate::types::{CaConfig, COAST_V_ALLOWANCE_FT};
use crate::volume::rvsm_vertical;
use crate::volume::{widest_minima, ALL_VOLUMES};

/// A stretch is widened by this before it is laid on a volume's area, 1e-7 degree (222 m of
/// latitude, 38 m of longitude at 80 degrees): a geodesic between two knots leaves the box of the knots.
const EDGE_E7: i64 = 20_000;

/// The vertical minima of a conflict-alert configuration, as the probe reads them.
#[derive(Clone, Copy, Debug)]
pub struct ProbeMinima<'a> {
    /// `None` when no volume has more than [`PROBE_VERTICAL_FT`], so there is nothing to look up.
    config: Option<&'a CaConfig>,
    widest_ft: f64,
}

impl<'a> ProbeMinima<'a> {
    /// [`PROBE_VERTICAL_FT`] at every place.
    pub const UNIFORM: ProbeMinima<'static> = ProbeMinima {
        config: None,
        widest_ft: PROBE_VERTICAL_FT,
    };

    pub fn of(config: &'a CaConfig) -> Self {
        let (_, widest_ft) = widest_minima(config, false);
        if widest_ft > PROBE_VERTICAL_FT {
            Self {
                config: Some(config),
                widest_ft,
            }
        } else {
            Self::UNIFORM
        }
    }

    /// The largest minimum any pair can be given, feet.
    pub fn widest_ft(&self) -> f64 {
        self.widest_ft
    }

    /// The largest minimum at any place of `stretch`, feet. Work: one pass over the volumes.
    pub fn over(&self, stretch: &Stretch) -> f64 {
        let Some(config) = self.config else {
            return PROBE_VERTICAL_FT;
        };
        let ((_, vertical_ft), _) = largest_minima(config, ALL_VOLUMES, stretch, EDGE_E7);
        oa_math::max_f64(PROBE_VERTICAL_FT, vertical_ft)
    }

    /// The vertical minimum of segment `index` of a pair, feet: the largest over the stretch of
    /// each aircraft and of their midpoint. A place further below either aircraft's lowest altitude
    /// than the widest minimum is not one the pair can be in loss at, and is left out: no volume
    /// that far under the higher aircraft has a part in it.
    pub(crate) fn of_segment(&self, a: &ProbeTrajectory, b: &ProbeTrajectory, index: usize) -> f64 {
        let volumes_ft = self.of_volumes(a, b, index);
        let highest = [a, b].map(|t| {
            let at = |i| knot(t, i).map(|k| k[2] as f64);
            match (at(index), at(index + 1)) {
                (Some(from), Some(to)) => oa_math::max_f64(from, to),
                _ => f64::NAN,
            }
        });
        let coasting = f64::from(u8::from(a.coasting != 0) + u8::from(b.coasting != 0));
        rvsm_vertical(volumes_ft, a.no_rvsm != 0 || b.no_rvsm != 0, highest)
            + COAST_V_ALLOWANCE_FT * coasting
    }

    fn of_volumes(&self, a: &ProbeTrajectory, b: &ProbeTrajectory, index: usize) -> f64 {
        if self.config.is_none() {
            return PROBE_VERTICAL_FT;
        }
        let (Some(a0), Some(a1), Some(b0), Some(b1)) = (
            knot(a, index),
            knot(a, index + 1),
            knot(b, index),
            knot(b, index + 1),
        ) else {
            return self.widest_ft;
        };
        let (m0, m1) = (between(a0, b0), between(a1, b1));
        let lowest_ft =
            a0[2].min(a1[2]).max(b0[2].min(b1[2])) - oa_ieee::ceil(self.widest_ft) as i64;
        [
            stretch_of(&[a0, a1]),
            stretch_of(&[b0, b1]),
            stretch_of(&[m0.0, m0.1, m1.0, m1.1]),
        ]
        .iter()
        .filter(|stretch| stretch.alt_ft.1 >= lowest_ft)
        .map(|stretch| {
            self.over(&Stretch {
                alt_ft: (stretch.alt_ft.0.max(lowest_ft), stretch.alt_ft.1),
                ..*stretch
            })
        })
        .fold(PROBE_VERTICAL_FT, oa_math::max_f64)
    }
}

fn knot(t: &ProbeTrajectory, index: usize) -> Option<Knot> {
    Some([
        i64::from(*t.lat_e7.get(index)?),
        i64::from(*t.lon_e7.get(index)?),
        i64::from(*t.altitude_ft.get(index)?),
    ])
}

//! What the conflict probe takes from conflict alert (OA-REG-073): which tracks it has coasting,
//! and the pairs its alert list shows. The probe says nothing of a pair it finds clear, so a shown
//! one it does not report in loss is listed as open, by name.

use crate::probe_cycle::{AlertStatus, CycleFlight, ProbeAircraft, ProbeAlert, ProbeTarget};
use crate::route::{self, PreparedRouteIssue};
use oa_flight::trajectory::FlightKey;

/// The cycle's flights from what was prepared of each: its issue, its radius and approval, and
/// whether `coasting` (ascending) holds its track's address.
pub(crate) fn cycle_flights<'a>(
    prepared: &'a [(FlightKey, Option<PreparedRouteIssue>)],
    (radius_and_no_rvsm, addresses): (&[(u32, bool)], &[u32]),
    coasting: &[u32],
) -> Vec<CycleFlight<'a>> {
    prepared
        .iter()
        .zip(radius_and_no_rvsm)
        .zip(addresses)
        .map(
            |(((key, issue), &(r95_mm, no_rvsm)), address)| CycleFlight {
                key: *key,
                input: issue.as_ref().map(route::prepared_input),
                r95_mm,
                no_rvsm,
                coasting: coasting.binary_search(address).is_ok(),
            },
        )
        .collect()
}

/// List each pair of `open` that both `rows` hold and no predicted loss names, first on both
/// flights. `addresses` is each row's track address, in row order.
pub(crate) fn list_open(rows: &mut [ProbeAircraft], addresses: &[u32], open: &[oa_ca::Alert]) {
    if open.is_empty() {
        return;
    }
    let mut at: Vec<(u32, usize)> = addresses.iter().copied().zip(0..).collect();
    at.sort_unstable();
    let row_of = |address: u32| {
        let found = at.binary_search_by_key(&address, |&(address, _)| address);
        found.ok().and_then(|i| at.get(i)).map(|&(_, row)| row)
    };
    for alert in open {
        let (Some(a), Some(b)) = (row_of(alert.addr_a), row_of(alert.addr_b)) else {
            continue;
        };
        let (Some(key_a), Some(key_b)) = (rows.get(a).map(|r| r.key), rows.get(b).map(|r| r.key))
        else {
            continue;
        };
        for (row, other) in [(a, key_b), (b, key_a)] {
            let Some(row) = rows.get_mut(row) else {
                continue;
            };
            let target = ProbeTarget::Aircraft(other);
            if row.alerts.iter().any(|listed| listed.target == target) {
                continue;
            }
            let listed = ProbeAlert {
                target,
                status: AlertStatus::AlertOpen,
                time_to_loss_ms: None,
                min_horizontal_m: None,
                min_vertical_ft: None,
            };
            row.alerts.insert(0, listed);
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn shown(addr_a: u32, addr_b: u32) -> oa_ca::Alert {
        oa_ca::Alert {
            addr_a,
            addr_b,
            start_ns: 0,
            end_ns: 0,
            peak_ns: 0,
            ttl_first_s: 0.0,
            ttl_peak_s: 0.0,
            h_now_peak_m: 0.0,
            h_miss_peak_m: 0.0,
            min_h_miss_m: 0.0,
            min_v_miss_ft: 0.0,
            h_eff_m: 0.0,
            v_eff_ft: 0.0,
            alt_ft: 0.0,
            lat_e7: 0,
            lon_e7: 0,
            ticks_conflict: 0,
            ticks_current: 0,
            ticks_unevaluated: 0,
            flags: 0,
            ground_either: 0,
            later_ds: 0,
            area_shown: 0,
        }
    }

    // REQ: OA-REG-073
    #[test]
    fn a_shown_alert_the_probe_does_not_report_is_listed_on_both_flights_as_open() {
        let mut rows: Vec<ProbeAircraft> = [1_u8, 2]
            .map(|key| ProbeAircraft {
                key: FlightKey {
                    gufi: [key; 16],
                    aircraft_address: u32::from(key),
                    centre: *b"KZNY",
                    plan_id: [0; 12],
                },
                not_probed: None,
                alerts: Vec::new(),
            })
            .into();
        list_open(&mut rows, &[11, 12], &[shown(11, 12), shown(11, 99)]);
        for (row, other) in [(0, 1), (1, 0)] {
            assert_eq!(rows[row].alerts.len(), 1, "{rows:?}");
            assert_eq!(rows[row].alerts[0].status, AlertStatus::AlertOpen);
            let target = ProbeTarget::Aircraft(rows[other].key);
            assert_eq!(rows[row].alerts[0].target, target);
        }
    }
}

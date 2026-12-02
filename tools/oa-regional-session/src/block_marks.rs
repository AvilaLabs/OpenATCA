//! The tags and altitude forms of the live scope's data blocks (OA-DSP-101, OA-DSP-103): the open
//! alerts of the frame and the flight view's altitudes, folded into the marks the scope build
//! takes. Display only: nothing here reaches an alert decision. Class: shell.

use oa_display::core::traffic::{
    AlertState, AssignedAltitude, BlockAlertMark, TrafficBlockPolicy, FLASH_HALF_PERIOD_NS,
};
use std::collections::BTreeMap;

/// What the frame hands the scope build beyond its targets, each slice strictly increasing by
/// address.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SceneMarks {
    pub alerts: Vec<BlockAlertMark>,
    pub assigned: Vec<AssignedAltitude>,
}

/// The time the flash phase is taken at for a frame at `time_ns`. A session frame is dated on a
/// whole second, which the display's 1 Hz cycle (on for half a second, off for half) always finds
/// in its on half, so a tag would never flash. A frame on an odd second is taken half a cycle later
/// than its time: the tags are on for one frame and off for the next, the nearest to 1 Hz that
/// frames a second apart can show.
pub(crate) fn flash_clock_ns(time_ns: i64) -> i64 {
    if i64::div_euclid(time_ns, 2 * FLASH_HALF_PERIOD_NS) % 2 == 0 {
        time_ns
    } else {
        time_ns.saturating_add(FLASH_HALF_PERIOD_NS)
    }
}

/// The entry of `address`, a new one with no tag if it has none.
fn mark(by_address: &mut BTreeMap<u32, BlockAlertMark>, address: u32) -> &mut BlockAlertMark {
    by_address.entry(address).or_insert(BlockAlertMark {
        address,
        conflict: AlertState::None,
        terrain: AlertState::None,
        altitude: AlertState::None,
    })
}

/// The tags and assigned altitudes of one frame.
///
/// - `conflicts` are the open conflict alerts the frame draws: both aircraft of each take `CA`.
/// - `terrain` are the addresses of the open terrain warnings the frame lists: each takes `LA`.
/// - `altitude` are the altitude-deviation tags already decided (`ALT`).
/// - `policies` carry the assigned and interim altitudes of the corroborated flight views; a
///   policy with no assigned altitude gives no altitude form.
///
/// The session has no acknowledge input for either alert, so a `CA` or `LA` tag is unacknowledged
/// for as long as its alert is open: it flashes with the frame time and goes when the alert closes.
pub(crate) fn scene_marks(
    conflicts: &[oa_ca::Alert],
    terrain: impl Iterator<Item = u32>,
    altitude: &[BlockAlertMark],
    policies: &[TrafficBlockPolicy],
) -> SceneMarks {
    let mut by_address: BTreeMap<u32, BlockAlertMark> = BTreeMap::new();
    for alert in conflicts {
        mark(&mut by_address, alert.addr_a).conflict = AlertState::Unacknowledged;
        mark(&mut by_address, alert.addr_b).conflict = AlertState::Unacknowledged;
    }
    for address in terrain {
        mark(&mut by_address, address).terrain = AlertState::Unacknowledged;
    }
    for deviation in altitude {
        mark(&mut by_address, deviation.address).altitude = deviation.altitude;
    }
    let mut assigned: Vec<AssignedAltitude> = policies
        .iter()
        .filter_map(|policy| {
            Some(AssignedAltitude {
                address: policy.address,
                assigned_ft: policy.assigned_ft?,
                interim_ft: policy.interim_ft,
            })
        })
        .collect();
    assigned.sort_unstable_by_key(|entry| entry.address);
    assigned.dedup_by_key(|entry| entry.address);
    SceneMarks {
        alerts: by_address.into_values().collect(),
        assigned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oa_display::core::traffic::{TrafficBlockDetail, TrafficGround};

    fn policy(address: u32, assigned: Option<i32>, interim: Option<i32>) -> TrafficBlockPolicy {
        TrafficBlockPolicy {
            address,
            detail: TrafficBlockDetail::Full,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            assigned_ft: assigned,
            interim_ft: interim,
        }
    }

    #[test]
    fn whole_second_frames_alternate_between_the_on_and_off_halves() {
        use oa_display::core::traffic::{flash_at, Flash};
        let phases: Vec<Flash> = (1..=4)
            .map(|k| flash_at(flash_clock_ns(k * 1_000_000_000)))
            .collect();
        assert_eq!(phases, [Flash::Off, Flash::On, Flash::Off, Flash::On]);
    }

    #[test]
    fn nothing_open_and_no_views_give_no_marks() {
        let marks = scene_marks(&[], std::iter::empty(), &[], &[policy(1, None, None)]);
        assert_eq!(marks, SceneMarks::default());
    }

    #[test]
    fn terrain_and_altitude_marks_share_one_entry_per_address() {
        let alt = BlockAlertMark {
            address: 7,
            conflict: AlertState::None,
            terrain: AlertState::None,
            altitude: AlertState::Acknowledged,
        };
        let marks = scene_marks(&[], [9, 7].into_iter(), &[alt], &[]);
        let tags: Vec<_> = marks
            .alerts
            .iter()
            .map(|m| (m.address, m.terrain, m.altitude))
            .collect();
        assert_eq!(
            tags,
            [
                (7, AlertState::Unacknowledged, AlertState::Acknowledged),
                (9, AlertState::Unacknowledged, AlertState::None),
            ]
        );
    }

    #[test]
    fn assigned_and_interim_come_from_the_policies_in_address_order() {
        let policies = [
            policy(3, Some(35_000), None),
            policy(2, None, Some(20_000)),
            policy(1, Some(24_000), Some(20_000)),
        ];
        let marks = scene_marks(&[], std::iter::empty(), &[], &policies);
        let got: Vec<_> = marks
            .assigned
            .iter()
            .map(|a| (a.address, a.assigned_ft, a.interim_ft))
            .collect();
        assert_eq!(got, [(1, 24_000, Some(20_000)), (3, 35_000, None)]);
    }
}

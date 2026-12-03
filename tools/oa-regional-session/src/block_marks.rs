//! The tags and altitude forms of the live scope's data blocks (OA-DSP-101, OA-DSP-103): the open
//! alerts of the frame and the flight view's altitudes, folded into the marks the scope build
//! takes. Display only: nothing here reaches an alert decision. Class: shell.

use oa_display::core::traffic::{
    AlertState, AssignedAltitude, BlockAlertMark, BlockOwnership, Ownership, TrafficBlockPolicy,
    FLASH_HALF_PERIOD_NS,
};
use std::collections::BTreeMap;

/// What the frame hands the scope build beyond its targets, each slice strictly increasing by
/// address.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SceneMarks {
    pub alerts: Vec<BlockAlertMark>,
    pub assigned: Vec<AssignedAltitude>,
    pub ownership: Vec<BlockOwnership>,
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
        route: AlertState::None,
    })
}

/// Who owns each target with a corroborated flight view that names an owner (OA-DSP-104): owned
/// when the owner is `scope_unit`, else not owned. With no scope unit, nobody is marked.
fn ownership_marks(
    scope_unit: Option<[u8; 8]>,
    policies: &[TrafficBlockPolicy],
) -> Vec<BlockOwnership> {
    let Some(unit) = scope_unit else {
        return Vec::new();
    };
    let mut marks: Vec<BlockOwnership> = policies
        .iter()
        .filter_map(|policy| {
            let owner = policy.owner_unit?;
            Some(BlockOwnership {
                address: policy.address,
                owner: if owner == unit {
                    Ownership::Owned
                } else {
                    Ownership::NotOwned
                },
            })
        })
        .collect();
    marks.sort_unstable_by_key(|entry| entry.address);
    marks.dedup_by_key(|entry| entry.address);
    marks
}

/// As [`ownership_marks`], for a scope that is a position holding sectors (OA-FLT-063): a flight
/// is owned when its owner is one of the `held` sectors, not owned when it has another owner.
pub(crate) fn held_ownership_marks(
    held: &[[u8; 8]],
    policies: &[TrafficBlockPolicy],
) -> Vec<BlockOwnership> {
    let mut marks: Vec<BlockOwnership> = policies
        .iter()
        .filter_map(|policy| {
            let owner = policy.owner_unit?;
            Some(BlockOwnership {
                address: policy.address,
                owner: if held.contains(&owner) {
                    Ownership::Owned
                } else {
                    Ownership::NotOwned
                },
            })
        })
        .collect();
    marks.sort_unstable_by_key(|entry| entry.address);
    marks.dedup_by_key(|entry| entry.address);
    marks
}

/// The tags and assigned altitudes of one frame.
///
/// - `conflicts` are the open conflict alerts the frame draws: both aircraft of each take `CA`.
/// - `terrain` are the addresses of the open terrain warnings the frame lists: each takes `LA`.
/// - `altitude` are the altitude-deviation (`ALT`) and route-deviation (`RTE`) tags already decided.
/// - `policies` carry the assigned and interim altitudes of the corroborated flight views; a
///   policy with no assigned altitude gives no altitude form.
/// - `scope_unit` is the position this scope is; the policies' owners are marked against it.
///
/// The session has no acknowledge input for either alert, so a `CA` or `LA` tag is unacknowledged
/// for as long as its alert is open: it flashes with the frame time and goes when the alert closes.
pub(crate) fn scene_marks(
    conflicts: &[oa_ca::Alert],
    terrain: impl Iterator<Item = u32>,
    altitude: &[BlockAlertMark],
    policies: &[TrafficBlockPolicy],
    scope_unit: Option<[u8; 8]>,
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
        let entry = mark(&mut by_address, deviation.address);
        // An entry names the tags it sets: a tag it leaves `None` keeps what is already there.
        if deviation.altitude != AlertState::None {
            entry.altitude = deviation.altitude;
        }
        if deviation.route != AlertState::None {
            entry.route = deviation.route;
        }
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
        ownership: ownership_marks(scope_unit, policies),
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
            owner_unit: None,
        }
    }

    // REQ: OA-DSP-101
    #[test]
    fn whole_second_frames_alternate_between_the_on_and_off_halves() {
        use oa_display::core::traffic::{flash_at, Flash};
        let phases: Vec<Flash> = (1..=4)
            .map(|k| flash_at(flash_clock_ns(k * 1_000_000_000)))
            .collect();
        assert_eq!(phases, [Flash::Off, Flash::On, Flash::Off, Flash::On]);
    }

    // REQ: OA-DSP-101, OA-DSP-103
    #[test]
    fn nothing_open_and_no_views_give_no_marks() {
        let marks = scene_marks(&[], std::iter::empty(), &[], &[policy(1, None, None)], None);
        assert_eq!(marks, SceneMarks::default());
    }

    // REQ: OA-DSP-101, OA-DSP-118
    #[test]
    fn terrain_and_altitude_marks_share_one_entry_per_address() {
        let alt = BlockAlertMark {
            address: 7,
            conflict: AlertState::None,
            terrain: AlertState::None,
            altitude: AlertState::Acknowledged,
            route: AlertState::None,
        };
        let marks = scene_marks(&[], [9, 7].into_iter(), &[alt], &[], None);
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

    // REQ: OA-DSP-103
    #[test]
    fn assigned_and_interim_come_from_the_policies_in_address_order() {
        let policies = [
            policy(3, Some(35_000), None),
            policy(2, None, Some(20_000)),
            policy(1, Some(24_000), Some(20_000)),
        ];
        let marks = scene_marks(&[], std::iter::empty(), &[], &policies, None);
        let got: Vec<_> = marks
            .assigned
            .iter()
            .map(|a| (a.address, a.assigned_ft, a.interim_ft))
            .collect();
        assert_eq!(got, [(1, 24_000, Some(20_000)), (3, 35_000, None)]);
    }

    fn owned_by(address: u32, owner: Option<[u8; 8]>) -> TrafficBlockPolicy {
        TrafficBlockPolicy {
            owner_unit: owner,
            ..policy(address, None, None)
        }
    }

    // REQ: OA-DSP-104
    #[test]
    fn ownership_is_marked_only_with_a_scope_unit_and_only_for_flights_with_an_owner() {
        let (mine, other) = (*b"SECTOR1\0", *b"SECTOR2\0");
        let policies = [
            owned_by(1, Some(other)),
            owned_by(2, None),
            owned_by(3, Some(mine)),
        ];
        let unset = scene_marks(&[], std::iter::empty(), &[], &policies, None);
        assert!(unset.ownership.is_empty());
        let set = scene_marks(&[], std::iter::empty(), &[], &policies, Some(mine));
        let got: Vec<_> = set.ownership.iter().map(|m| (m.address, m.owner)).collect();
        assert_eq!(got, [(1, Ownership::NotOwned), (3, Ownership::Owned)]);
    }

    // REQ: OA-DSP-104
    #[test]
    fn a_handoff_that_changes_the_owner_changes_the_mark_on_the_next_frame() {
        let (mine, other) = (*b"SECTOR1\0", *b"SECTOR2\0");
        let mark = |owner| {
            scene_marks(
                &[],
                std::iter::empty(),
                &[],
                &[owned_by(5, Some(owner))],
                Some(mine),
            )
            .ownership
        };
        assert_eq!(mark(mine).first().map(|m| m.owner), Some(Ownership::Owned));
        assert_eq!(
            mark(other).first().map(|m| m.owner),
            Some(Ownership::NotOwned)
        );
    }

    // Derivation: the position holds ZAU25 and ZAU26. Address 1 is owned by ZAU25 and 4 by ZAU26
    // (owned), 2 by ZAU27 and 5 by a unit outside (not owned), 3 has no owner (no mark). Addresses
    // come out strictly increasing. A position that holds nothing marks every flight with an
    // owner as not owned.
    // REQ: OA-DSP-128
    #[test]
    fn the_marks_of_a_position_follow_the_sectors_it_holds() {
        let name = |text: &[u8]| {
            let mut n = [0u8; 8];
            for (slot, byte) in n.iter_mut().zip(text) {
                *slot = *byte;
            }
            n
        };
        let policies = [
            owned_by(5, Some(name(b"FAR1"))),
            owned_by(4, Some(name(b"ZAU26"))),
            owned_by(3, None),
            owned_by(2, Some(name(b"ZAU27"))),
            owned_by(1, Some(name(b"ZAU25"))),
        ];
        let held = [name(b"ZAU25"), name(b"ZAU26")];
        let got: Vec<_> = held_ownership_marks(&held, &policies)
            .iter()
            .map(|m| (m.address, m.owner))
            .collect();
        assert_eq!(
            got,
            [
                (1, Ownership::Owned),
                (2, Ownership::NotOwned),
                (4, Ownership::Owned),
                (5, Ownership::NotOwned),
            ]
        );
        let none: Vec<_> = held_ownership_marks(&[], &policies)
            .iter()
            .map(|m| m.owner)
            .collect();
        assert_eq!(none, [Ownership::NotOwned; 4]);
        assert!(held_ownership_marks(&held, &[]).is_empty());
    }
}

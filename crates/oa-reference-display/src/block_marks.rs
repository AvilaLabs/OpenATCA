//! The tags and altitude forms of the live scope's data blocks (OA-DSP-101, OA-DSP-103): the open
//! alerts of the frame and the flight view's altitudes, folded into the marks the scope build
//! takes. Display only: nothing here reaches an alert decision. Class: shell.

use oa_display::core::traffic::{
    AlertState, AssignedAltitude, BlockAlertMark, BlockEmergency, BlockOwnership, BlockPointOut,
    Ownership, TrafficBlockPolicy, FLASH_HALF_PERIOD_NS,
};

/// What the frame hands the scope build beyond its targets, each slice strictly increasing by
/// address.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SceneMarks {
    pub alerts: Vec<BlockAlertMark>,
    pub assigned: Vec<AssignedAltitude>,
    pub ownership: Vec<BlockOwnership>,
    pub pointouts: Vec<BlockPointOut>,
    /// The emergency an ADS-B status states for an aircraft (OA-DSP-180).
    pub emergencies: Vec<BlockEmergency>,
}

/// The time the flash phase is taken at for a frame at `time_ns`. A session frame is dated on a
/// whole second, which the display's 1 Hz cycle (on for half a second, off for half) always finds
/// in its on half, so a tag would never flash. A frame on an odd second is taken half a cycle later
/// than its time: the tags are on for one frame and off for the next, the nearest to 1 Hz that
/// frames a second apart can show.
pub fn flash_clock_ns(time_ns: i64) -> i64 {
    if i64::div_euclid(time_ns, 2 * FLASH_HALF_PERIOD_NS) % 2 == 0 {
        time_ns
    } else {
        time_ns.saturating_add(FLASH_HALF_PERIOD_NS)
    }
}

/// Sets what `set` sets of the entry of `address` in `rows` (ascending by address), a new entry
/// with no tag first if it has none.
fn mark(rows: &mut Vec<BlockAlertMark>, address: u32, set: impl FnOnce(&mut BlockAlertMark)) {
    let at = match rows.binary_search_by_key(&address, |entry| entry.address) {
        Ok(at) => at,
        Err(at) => {
            rows.insert(
                at,
                BlockAlertMark {
                    address,
                    conflict: AlertState::None,
                    terrain: AlertState::None,
                    altitude: AlertState::None,
                    route: AlertState::None,
                    sua: AlertState::None,
                    conflict_grade: 0,
                },
            );
            at
        }
    };
    if let Some(entry) = rows.get_mut(at) {
        set(entry);
    }
}

/// Who owns each target with a corroborated flight view that names an owner, into `marks` (emptied
/// first), ascending by address with one row each: `owned` says whether an owner is the scope's.
fn ownership_into(
    marks: &mut Vec<BlockOwnership>,
    policies: &[TrafficBlockPolicy],
    owned: impl Fn([u8; 8]) -> bool,
) {
    marks.clear();
    marks.extend(policies.iter().filter_map(|policy| {
        let owner = policy.owner_unit?;
        Some(BlockOwnership {
            address: policy.address,
            owner: if owned(owner) {
                Ownership::Owned
            } else {
                Ownership::NotOwned
            },
        })
    }));
    marks.sort_unstable_by_key(|entry| entry.address);
    marks.dedup_by_key(|entry| entry.address);
}

/// Who owns each target with a corroborated flight view that names an owner (OA-DSP-104): owned
/// when the owner is `scope_unit`, else not owned. With no scope unit, nobody is marked.
fn ownership_marks_into(
    marks: &mut Vec<BlockOwnership>,
    scope_unit: Option<[u8; 8]>,
    policies: &[TrafficBlockPolicy],
) {
    let Some(unit) = scope_unit else {
        marks.clear();
        return;
    };
    ownership_into(marks, policies, |owner| owner == unit);
}

/// As [`ownership_marks_into`], for a scope that is a position holding sectors (OA-FLT-063): a
/// flight is owned when its owner is one of the `held` sectors, not owned when it has another owner.
pub fn held_ownership_marks_into(
    marks: &mut Vec<BlockOwnership>,
    held: &[[u8; 8]],
    policies: &[TrafficBlockPolicy],
) {
    ownership_into(marks, policies, |owner| held.contains(&owner));
}

/// The aircraft with a point-out open between this scope's position and another (OA-DSP-141), into
/// `marks` (emptied first), ascending by address with one row each. The position is the sectors
/// the console holds when it holds any, else the profile's scope unit; with neither, nobody is
/// marked. The sending and the receiving position both see the tag, no other does.
pub fn pointout_marks_into(
    marks: &mut Vec<BlockPointOut>,
    pending: &[PendingPointOut],
    held: Option<&[[u8; 8]]>,
    scope_unit: Option<[u8; 8]>,
) {
    let ours = |unit: [u8; 8]| match held {
        Some(held) => held.contains(&unit),
        None => scope_unit == Some(unit),
    };
    marks.clear();
    marks.extend(
        pending
            .iter()
            .filter(|open| ours(open.from) || ours(open.to))
            .map(|open| BlockPointOut {
                address: open.address,
            }),
    );
    marks.sort_unstable_by_key(|entry| entry.address);
    marks.dedup_by_key(|entry| entry.address);
}

/// The tags and assigned altitudes of one frame, into `out` (each column emptied first, so a frame
/// refills the room the last one kept).
///
/// - `conflicts` are the aircraft of the open conflict alerts the frame draws, each with its alert's
///   grade: each takes `CA`, with a mark for each grade above the least (`CA!`, `CA!!`).
/// - `terrain` are the addresses of the open terrain warnings the frame lists: each takes `LA`.
/// - `altitude` are the altitude-deviation (`ALT`) and route-deviation (`RTE`) tags already decided.
/// - `policies` carry the assigned and interim altitudes of the corroborated flight views; a
///   policy with no assigned altitude gives no altitude form.
/// - `scope_unit` is the position this scope is; the policies' owners are marked against it.
///
/// The session has no acknowledge input for either alert, so a `CA` or `LA` tag is unacknowledged
/// for as long as its alert is open: it flashes with the frame time and goes when the alert closes.
pub fn scene_marks_into(
    out: &mut SceneMarks,
    conflicts: &[(u32, u8)],
    terrain: impl Iterator<Item = u32>,
    altitude: &[BlockAlertMark],
    policies: &[TrafficBlockPolicy],
    scope_unit: Option<[u8; 8]>,
) {
    scene_marks_from(
        out,
        conflicts.iter().copied(),
        terrain,
        altitude.iter().copied(),
        policies,
        scope_unit,
    );
}

/// [`scene_marks_into`] from the aircraft of each conflict alert with the alert's grade (one entry
/// for each of its two aircraft), and the deviation tags one by one. A display that is given the
/// alerts as data (the presentation frame) makes its marks with this.
pub fn scene_marks_from(
    out: &mut SceneMarks,
    conflicts: impl Iterator<Item = (u32, u8)>,
    terrain: impl Iterator<Item = u32>,
    altitude: impl Iterator<Item = BlockAlertMark>,
    policies: &[TrafficBlockPolicy],
    scope_unit: Option<[u8; 8]>,
) {
    out.alerts.clear();
    for (address, grade) in conflicts {
        // An aircraft in two alerts shows the higher grade (OA-DSP-174).
        mark(&mut out.alerts, address, |entry| {
            entry.conflict = AlertState::Unacknowledged;
            entry.conflict_grade = entry.conflict_grade.max(grade);
        });
    }
    for address in terrain {
        mark(&mut out.alerts, address, |entry| {
            entry.terrain = AlertState::Unacknowledged;
        });
    }
    for deviation in altitude {
        mark(&mut out.alerts, deviation.address, |entry| {
            // An entry names the tags it sets: a tag it leaves `None` keeps what is already there.
            if deviation.altitude != AlertState::None {
                entry.altitude = deviation.altitude;
            }
            if deviation.route != AlertState::None {
                entry.route = deviation.route;
            }
            if deviation.sua != AlertState::None {
                entry.sua = deviation.sua;
            }
        });
    }
    out.assigned.clear();
    out.assigned.extend(policies.iter().filter_map(|policy| {
        Some(AssignedAltitude {
            address: policy.address,
            assigned_ft: policy.assigned_ft?,
            interim_ft: policy.interim_ft,
        })
    }));
    out.assigned.sort_unstable_by_key(|entry| entry.address);
    out.assigned.dedup_by_key(|entry| entry.address);
    ownership_marks_into(&mut out.ownership, scope_unit, policies);
}

/// [`scene_marks_into`] into a new set of marks.
#[cfg(any(test, feature = "test-support"))]
pub fn scene_marks(
    conflicts: &[(u32, u8)],
    terrain: impl Iterator<Item = u32>,
    altitude: &[BlockAlertMark],
    policies: &[TrafficBlockPolicy],
    scope_unit: Option<[u8; 8]>,
) -> SceneMarks {
    let mut out = SceneMarks::default();
    scene_marks_into(&mut out, conflicts, terrain, altitude, policies, scope_unit);
    out
}

/// [`held_ownership_marks_into`] into a new vector.
#[cfg(any(test, feature = "test-support"))]
pub fn held_ownership_marks(
    held: &[[u8; 8]],
    policies: &[TrafficBlockPolicy],
) -> Vec<BlockOwnership> {
    let mut marks = Vec::new();
    held_ownership_marks_into(&mut marks, held, policies);
    marks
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
            identity_claims: 0,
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

    // The tags equal what a map keyed by address gave, for any order of conflicts, terrain
    // addresses and altitude entries, and a second fill of the same set keeps the room and
    // leaves nothing of the first. Mutation killed: the search key, the insert place, no clear.
    // REQ: OA-REG-081
    #[test]
    fn the_tags_equal_the_map_they_replaced_and_a_refill_keeps_its_room() {
        use std::collections::BTreeMap;
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut reused = SceneMarks::default();
        for round in 0..300u32 {
            let terrain: Vec<u32> = (0..round % 7).map(|_| (next() % 24) as u32).collect();
            let altitude: Vec<BlockAlertMark> = (0..round % 5)
                .map(|_| BlockAlertMark {
                    address: (next() % 24) as u32,
                    conflict: AlertState::None,
                    terrain: AlertState::None,
                    altitude: if next() % 2 == 0 {
                        AlertState::Acknowledged
                    } else {
                        AlertState::None
                    },
                    route: if next() % 2 == 0 {
                        AlertState::Unacknowledged
                    } else {
                        AlertState::None
                    },
                    sua: AlertState::None,
                    conflict_grade: 0,
                })
                .collect();
            let mut map: BTreeMap<u32, BlockAlertMark> = BTreeMap::new();
            let fresh = |address: u32| BlockAlertMark {
                address,
                conflict: AlertState::None,
                terrain: AlertState::None,
                altitude: AlertState::None,
                route: AlertState::None,
                sua: AlertState::None,
                conflict_grade: 0,
            };
            for &address in &terrain {
                map.entry(address).or_insert(fresh(address)).terrain = AlertState::Unacknowledged;
            }
            for deviation in &altitude {
                let e = map
                    .entry(deviation.address)
                    .or_insert(fresh(deviation.address));
                if deviation.altitude != AlertState::None {
                    e.altitude = deviation.altitude;
                }
                if deviation.route != AlertState::None {
                    e.route = deviation.route;
                }
            }
            scene_marks_into(
                &mut reused,
                &[],
                terrain.iter().copied(),
                &altitude,
                &[],
                None,
            );
            let want: Vec<BlockAlertMark> = map.into_values().collect();
            assert_eq!(reused.alerts, want, "round {round}");
        }
        let at = reused.alerts.as_ptr();
        let room = reused.alerts.capacity();
        scene_marks_into(&mut reused, &[], std::iter::empty(), &[], &[], None);
        assert_eq!(reused, SceneMarks::default());
        assert_eq!(
            (reused.alerts.as_ptr(), reused.alerts.capacity()),
            (at, room)
        );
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
            sua: AlertState::None,
            conflict_grade: 0,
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

/// A point-out that is open, as the scope draws it: the aircraft and the two positions.
// A7.2: cold shell value, one per open point-out per frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingPointOut {
    pub address: u32,
    pub from: [u8; 8],
    pub to: [u8; 8],
}

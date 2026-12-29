//! Which open alerts are the business of the position this scope is (OA-DSP-203): the frame marks them
//! with [`dif::FLAG_POSITION`] and has them first within each grade of the lists. It decides nothing
//! of when an alert is raised, whether it is drawn or whether it sounds.
//! Class: shell.

use crate::commands::PendingPointOut;
use crate::positions::written;
use crate::surveillance as surv;
use oa_display_interface as dif;

/// What the flight data says of one aircraft, for the position whose sectors are asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holding {
    /// The position owns it, is handed it or is in a point-out of it.
    Ours,
    /// Another unit is stated to own it.
    Others,
    /// No flight, or a flight whose owner was never stated.
    Unowned,
    /// It may be the position's: the owner or the hand-off is in doubt, several flights claim the
    /// aircraft, or the flight's match with it is not confirmed.
    Unsure,
}

fn holding(flight: &dif::FlightRecord, held: &[[u8; 8]]) -> Holding {
    let offered = flight.handoff_state != oa_flight::HO_NONE;
    if flight.doubt & oa_flight::DOUBT_OWNER != 0 || flight.join == dif::JOIN_CODE_UNCONFIRMED {
        Holding::Unsure
    } else if held.contains(&written(flight.owner))
        || (offered && held.contains(&written(flight.handoff_to)))
    {
        Holding::Ours
    } else if flight.doubt & oa_flight::DOUBT_HANDOFF != 0 {
        Holding::Unsure
    } else if flight.owner == [0; 8] {
        Holding::Unowned
    } else {
        Holding::Others
    }
}

/// The aircraft of the frame's flights and what is known of each, by address.
#[derive(Default)]
pub(crate) struct AlertPositions {
    aircraft: Vec<(u32, Holding)>,
    /// The tracks of the frame whose unconfirmed code join is not offered (OA-FLT-097).
    withheld: Vec<u32>,
}

impl AlertPositions {
    /// Nothing until a frame of a known position has an alert, then a flight table's worth.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        rows.vec(
            crate::scale_memory::RUNTIME,
            "presentation: alert owners",
            &self.aircraft,
        );
        rows.vec(
            crate::scale_memory::RUNTIME,
            "presentation: withheld joins",
            &self.withheld,
        );
    }

    /// The join a flight of the frame is given with. Of one not offered (OA-FLT-097) the track is
    /// noted until the frame's alerts are marked: its aircraft may still be the position's, as
    /// with the join offered.
    pub(crate) fn offered(&mut self, offer: Result<(u8, u32), u32>) -> (u8, u32) {
        offer.unwrap_or_else(|address| {
            self.withheld.push(address);
            (dif::JOIN_NONE, 0)
        })
    }

    /// Marks the alerts of `frame` for the position of the scope `s`, and orders them for it.
    pub(crate) fn mark(&mut self, frame: &mut dif::PresentationFrame, s: &surv::Surveillance) {
        let held = surv::surveillance_scope_sectors(s);
        self.mark_for(frame, held, surv::surveillance_pointouts(s));
        self.withheld.clear();
    }

    /// Marks the alerts of `frame` for the position that holds the sectors `held`; none is marked
    /// when no position is known.
    fn mark_for(
        &mut self,
        frame: &mut dif::PresentationFrame,
        held: Option<&[[u8; 8]]>,
        pointouts: &[PendingPointOut],
    ) {
        let Some(held) = held.filter(|_| !frame.alerts.is_empty()) else {
            return;
        };
        self.aircraft.clear();
        // A plan that only states an aircraft's address says nothing beside one that is its own.
        let withheld = &self.withheld;
        let aside = |flight: &dif::FlightRecord| {
            flight.join == dif::JOIN_ADDRESS_UNCONFIRMED
                && (withheld.contains(&flight.key)
                    || frame.flights.iter().any(|other| {
                        other.key == flight.key && other.join != dif::JOIN_ADDRESS_UNCONFIRMED
                    }))
        };
        let joined = frame
            .flights
            .iter()
            .filter(|flight| flight.key != 0 && !aside(flight));
        self.aircraft
            .extend(joined.map(|flight| (flight.key, holding(flight, held))));
        let unsure = |&address| (address, Holding::Unsure);
        self.aircraft.extend(self.withheld.iter().map(unsure));
        self.aircraft.sort_unstable_by_key(|(address, _)| *address);
        self.aircraft.dedup_by(|later, first| {
            let same = later.0 == first.0;
            if same {
                first.1 = Holding::Unsure;
            }
            same
        });
        for open in pointouts {
            let party = held.contains(&written(open.from)) || held.contains(&written(open.to));
            let at = self.aircraft.binary_search_by_key(&open.address, |a| a.0);
            if let Some(entry) = at.ok().and_then(|at| self.aircraft.get_mut(at)) {
                if party {
                    entry.1 = Holding::Ours;
                }
            }
        }
        for alert in &mut frame.alerts {
            if self.concerns(alert) {
                alert.flags |= dif::FLAG_POSITION;
            }
        }
        own_first(&mut frame.alerts);
    }

    fn of(&self, address: u32) -> Holding {
        let at = self.aircraft.binary_search_by_key(&address, |a| a.0);
        let entry = at.ok().and_then(|at| self.aircraft.get(at));
        entry.map_or(Holding::Unowned, |entry| entry.1)
    }

    /// Whether the alert is the position's: one of its aircraft is or may be, or no unit is stated to
    /// own any of them, so that no other position would take it for its own.
    fn concerns(&self, alert: &dif::AlertRecord) -> bool {
        let second = matches!(
            alert.net,
            dif::NET_CONFLICT_ALERT
                | dif::NET_MODE_C_INTRUDER
                | dif::NET_WAKE_CUE
                | dif::NET_CONFLICT_PROBE
        );
        let first = self.of(alert.key_a);
        let second = if second {
            self.of(alert.key_b)
        } else {
            Holding::Unowned
        };
        let may_be = |of| matches!(of, Holding::Ours | Holding::Unsure);
        may_be(first) || may_be(second) || ![first, second].contains(&Holding::Others)
    }
}

/// The severity of an alert of a net a display lists, 0 first, as its list has it: the grade of a
/// conflict alert, a terrain caution after the rest; `None` for a net with no list.
const fn severity(alert: &dif::AlertRecord) -> Option<u8> {
    match alert.net {
        dif::NET_CONFLICT_ALERT => Some(u8::MAX - alert.grade),
        dif::NET_TERRAIN => Some((alert.state == dif::MARK_CAUTION) as u8),
        dif::NET_MODE_C_INTRUDER => Some(0),
        _ => None,
    }
}

/// Puts the marked alerts of each listed net first within their severity, and the order is otherwise
/// as it was. An alert ties with the one before it when it did and both are marked or both are not.
/// The ranks are used on the way and are the caller's to give.
fn own_first(alerts: &mut [dif::AlertRecord]) {
    for net in alerts.chunk_by_mut(|a, b| a.net == b.net) {
        if net.first().and_then(severity).is_none() {
            continue;
        }
        let marked = |a: &dif::AlertRecord| a.flags & dif::FLAG_POSITION != 0;
        let mut run = 0u16;
        for alert in net.iter_mut() {
            run = run.wrapping_add(u16::from(alert.tie == 0));
            alert.rank = run;
        }
        net.sort_by_key(|a| (severity(a), !marked(a)));
        let mut before = None;
        for alert in net {
            let this = Some((alert.rank, marked(alert)));
            alert.tie = u8::from(before == this);
            before = this;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const MINE: [u8; 8] = *b"SECTOR1\0";
    const ALSO_MINE: [u8; 8] = *b"SECTOR3\0";
    const OTHER: [u8; 8] = *b"SECTOR2\0";

    fn flight(key: u32, owner: [u8; 8]) -> dif::FlightRecord {
        dif::FlightRecord {
            key,
            owner,
            join: dif::JOIN_ADDRESS,
            ..dif::FlightRecord::default()
        }
    }

    fn alert(net: u8, key_a: u32, key_b: u32) -> dif::AlertRecord {
        dif::AlertRecord {
            net,
            key_a,
            key_b,
            flags: dif::FLAG_REQUIRED,
            ..dif::AlertRecord::default()
        }
    }

    /// Whether each alert is marked for the position that holds `held`.
    fn marked(
        flights: &[dif::FlightRecord],
        alerts: &[dif::AlertRecord],
        held: Option<&[[u8; 8]]>,
        pointouts: &[PendingPointOut],
    ) -> Vec<bool> {
        let mut frame = dif::PresentationFrame::default();
        frame.flights.extend_from_slice(flights);
        frame.alerts.extend_from_slice(alerts);
        AlertPositions::default().mark_for(&mut frame, held, pointouts);
        assert_eq!(frame.alerts.len(), alerts.len());
        let of = |alert: &dif::AlertRecord| {
            let same = |a: &&dif::AlertRecord| {
                (a.net, a.key_a, a.key_b) == (alert.net, alert.key_a, alert.key_b)
            };
            let after = frame.alerts.iter().find(same).unwrap();
            assert_eq!(after.flags & !dif::FLAG_POSITION, alert.flags);
            after.flags & dif::FLAG_POSITION != 0
        };
        alerts.iter().map(of).collect()
    }

    // Derivation: 1 and 2 are owned by sectors of the position, 3 and 4 by another, 5 has a flight with
    // no owner and 6 no flight. A pair is the position's when either aircraft is, or when no unit is
    // stated to own either; the second key of a net that has no second aircraft is not one.
    // REQ: OA-DSP-203
    #[test]
    fn an_alert_is_the_positions_when_it_owns_an_aircraft_of_it_or_nobody_does() {
        let flights = [
            flight(1, MINE),
            flight(2, ALSO_MINE),
            flight(3, OTHER),
            flight(4, OTHER),
            flight(5, [0; 8]),
        ];
        let pair = |a, b| alert(dif::NET_CONFLICT_ALERT, a, b);
        let cases = [
            (pair(1, 3), true),
            (pair(3, 2), true),
            (pair(3, 4), false),
            (pair(3, 6), false),
            (pair(5, 4), false),
            (pair(5, 6), true),
            (alert(dif::NET_MODE_C_INTRUDER, 3, 6), false),
            (alert(dif::NET_WAKE_CUE, 3, 1), true),
            (alert(dif::NET_TERRAIN, 2, 0), true),
            (alert(dif::NET_TERRAIN, 3, 0), false),
            (alert(dif::NET_TERRAIN, 6, 0), true),
            (alert(dif::NET_SPECIAL_USE_AIRSPACE, 3, 1), false),
        ];
        let alerts: Vec<_> = cases.iter().map(|(alert, _)| *alert).collect();
        let expected: Vec<_> = cases.iter().map(|(_, ours)| *ours).collect();
        let held: &[[u8; 8]] = &[MINE, ALSO_MINE];
        assert_eq!(marked(&flights, &alerts, Some(held), &[]), expected);
        // No position is known: nothing is marked. A position that holds no sector owns nothing.
        assert_eq!(marked(&flights, &alerts, None, &[]), vec![false; 12]);
        let none = marked(&flights, &alerts, Some(&[]), &[]);
        let nobodys = [5, 10];
        assert!(none
            .iter()
            .enumerate()
            .all(|(at, m)| *m == nobodys.contains(&at)));
    }

    // Derivation: the written order is by grade, and the position's go first inside a grade: its caution
    // stays under the other unit's warnings. 11 to 13 tie; the marked one leaves the run, and the two left
    // still tie. A terrain caution stays under a warning, and level busts, which have no list, stay put.
    // REQ: OA-DSP-203
    #[test]
    fn the_positions_alerts_go_first_within_a_grade_and_never_above_a_higher_one() {
        let row = |net, key_a, grade, state, tie, ours: bool| dif::AlertRecord {
            grade,
            state,
            tie,
            flags: dif::FLAG_REQUIRED | if ours { dif::FLAG_POSITION } else { 0 },
            ..alert(net, key_a, 0)
        };
        let conflict =
            |key, grade, tie, ours| row(dif::NET_CONFLICT_ALERT, key, grade, 0, tie, ours);
        let terrain = |key, state, ours| row(dif::NET_TERRAIN, key, 2, state, 0, ours);
        let level = |key, ours| row(dif::NET_LEVEL_BUST, key, 0, 0, 0, ours);
        let intruder = |key, ours| row(dif::NET_MODE_C_INTRUDER, key, 0, 0, 0, ours);
        let mut alerts = vec![
            conflict(10, 3, 0, false),
            conflict(11, 3, 0, false),
            conflict(12, 3, 1, true),
            conflict(13, 3, 1, false),
            conflict(14, 2, 0, false),
            conflict(15, 2, 0, true),
            conflict(16, 2, 1, true),
            terrain(20, dif::MARK_PROTECTION_LOST, false),
            terrain(21, dif::MARK_WARNING, true),
            terrain(22, dif::MARK_CAUTION, true),
            intruder(30, false),
            intruder(31, true),
            level(40, false),
            level(41, true),
        ];
        own_first(&mut alerts);
        let order: Vec<(u32, u8)> = alerts.iter().map(|a| (a.key_a, a.tie)).collect();
        assert_eq!(
            order,
            [
                (12, 0),
                (10, 0),
                (11, 0),
                (13, 1),
                (15, 0),
                (16, 1),
                (14, 0),
                (21, 0),
                (20, 0),
                (22, 0),
                (31, 0),
                (30, 0),
                (40, 0),
                (41, 0),
            ]
        );
    }

    // Derivation: another unit owns the aircraft in every case. A hand-off to the position and a
    // point-out it is in make the alert its own; a doubted owner or hand-off, a second flight at the
    // address and a match by code that is not confirmed may, so they do too.
    // REQ: OA-DSP-203
    #[test]
    fn a_hand_off_a_point_out_and_every_doubt_make_an_alert_the_positions() {
        let others = flight(3, OTHER);
        let terrain = [alert(dif::NET_TERRAIN, 3, 0)];
        let held: &[[u8; 8]] = &[MINE];
        let ours = |flights: &[dif::FlightRecord], open: &[PendingPointOut]| {
            marked(flights, &terrain, Some(held), open) == [true]
        };
        assert!(!ours(&[others], &[]));
        let to = |handoff_state, handoff_to| dif::FlightRecord {
            handoff_state,
            handoff_to,
            ..others
        };
        for (flight, expected) in [
            (to(oa_flight::HO_OFFERED, MINE), true),
            (to(oa_flight::HO_ACCEPTED, MINE), true),
            (to(oa_flight::HO_OFFERED, ALSO_MINE), false),
            (to(oa_flight::HO_NONE, MINE), false),
        ] {
            assert_eq!(ours(&[flight], &[]), expected, "{flight:?}");
        }
        for doubt in [oa_flight::DOUBT_OWNER, oa_flight::DOUBT_HANDOFF] {
            assert!(ours(&[dif::FlightRecord { doubt, ..others }], &[]));
        }
        let assigned = oa_flight::DOUBT_ASSIGNED;
        assert!(!ours(
            &[dif::FlightRecord {
                doubt: assigned,
                ..others
            }],
            &[]
        ));
        assert!(ours(&[others, others], &[]));
        let join = dif::JOIN_CODE_UNCONFIRMED;
        assert!(ours(&[dif::FlightRecord { join, ..others }], &[]));
        let open = |address, to| PendingPointOut {
            address,
            from: OTHER,
            to,
        };
        assert!(ours(&[others], &[open(3, MINE)]));
        assert!(!ours(&[others], &[open(3, ALSO_MINE)]));
        assert!(!ours(&[others], &[open(4, MINE)]));
    }

    // Derivation: P3, the third position, holds ZAU25 and P1 holds ZAU26. The feed states units
    // apart from their sectors, so the flight of ZAU25 is P3's by the joined name, and a point-out
    // to it is P3's too.
    // REQ: OA-DSP-203, OA-FLT-094
    #[test]
    fn a_third_positions_lists_take_a_feed_unit_of_its_sector() {
        let text = b"sector ZAU25\nsector ZAU26\nposition P1\nposition P2\nposition P3\n\
            assign ZAU25 P3\nassign ZAU26 P1\n";
        let config = crate::sectors::parse_config(text).unwrap();
        let sectors = crate::sectors::SectorSession::new(&config).unwrap();
        let held = sectors.held_by(b"P3\0\0\0\0\0\0");
        let (mine, other) = (*b"ZAU\x0025\0\0", *b"ZAU\x0026\0\0");
        let flights = [flight(1, mine), flight(2, other)];
        let pair = |a, b| alert(dif::NET_CONFLICT_ALERT, a, b);
        let alerts = [pair(1, 2), pair(2, 2)];
        assert_eq!(marked(&flights, &alerts, Some(&held), &[]), [true, false]);
        let open = PendingPointOut {
            address: 2,
            from: other,
            to: mine,
        };
        assert_eq!(
            marked(&flights, &alerts, Some(&held), &[open]),
            [true, true]
        );
    }

    // Derivation: aircraft 1 may be the position's by an unconfirmed code join and 2 is another
    // unit's, so their pair is marked. With the join not offered the pair is marked the same; with
    // neither the offer nor the note of it, it is not.
    // REQ: OA-FLT-097
    #[test]
    fn a_withheld_join_marks_an_alert_as_the_offered_one_did() {
        let offered = dif::FlightRecord {
            join: dif::JOIN_CODE_UNCONFIRMED,
            ..flight(1, OTHER)
        };
        let not = dif::FlightRecord {
            key: 0,
            join: dif::JOIN_NONE,
            ..flight(1, OTHER)
        };
        let alerts = [alert(dif::NET_CONFLICT_ALERT, 1, 2)];
        let held: &[[u8; 8]] = &[MINE];
        let second = flight(2, OTHER);
        assert_eq!(marked(&[offered, second], &alerts, Some(held), &[]), [true]);
        assert_eq!(marked(&[not, second], &alerts, Some(held), &[]), [false]);
        let mut frame = dif::PresentationFrame::default();
        frame.flights.extend([not, second]);
        frame.alerts.extend(alerts);
        let mut positions = AlertPositions::default();
        assert_eq!(positions.offered(Err(1)), (dif::JOIN_NONE, 0));
        positions.mark_for(&mut frame, Some(held), &[]);
        let flags = frame.alerts.first().unwrap().flags;
        assert!(flags & dif::FLAG_POSITION != 0);
    }

    // A plan that only states an aircraft's address is no doubt about the one that is its own, and
    // alone it says who holds the aircraft, as before the interface told the two apart.
    // REQ: OA-FLT-090
    #[test]
    fn a_plan_only_stating_an_address_says_nothing_beside_the_aircrafts_own() {
        let own = flight(1, OTHER);
        let stating = |owner| dif::FlightRecord {
            join: dif::JOIN_ADDRESS_UNCONFIRMED,
            ..flight(1, owner)
        };
        let alerts = [alert(dif::NET_CONFLICT_ALERT, 1, 0)];
        let held: &[[u8; 8]] = &[MINE];
        let both = [own, stating(MINE)];
        assert_eq!(marked(&both, &alerts, Some(held), &[]), [false]);
        assert_eq!(marked(&[stating(OTHER)], &alerts, Some(held), &[]), [false]);
    }
}

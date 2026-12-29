//! Another engine takes over the bridge that a log rebuilt, and which links are shown as lost.

use super::Interfacility;
use crate::flight::FlightDriver;
use oa_ifc::{Link, LinkConfig, LinkState, Unit};

/// A neighbour's link as the banner shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerLink {
    pub name: Unit,
    pub lost: bool,
}

impl Interfacility {
    /// What each link has counted that is watched in service (OA-IFC-038), one row a neighbour.
    pub(crate) fn link_count_rows(&self) -> impl Iterator<Item = String> + '_ {
        self.neighbours.iter().map(|n| {
            let c = &n.link.counters;
            format!(
                "NEIGHBOUR_COUNTS\t{}\tcoordination_peer_state_differs={}\texchanges_rejected={}\t\
                 exchanges_failed_no_answer={}\texchanges_failed_link_lost={}\tlost={}",
                String::from_utf8_lossy(&n.name),
                c.coordination_peer_state_differs,
                c.exchanges_rejected,
                c.exchanges_failed_no_answer,
                c.exchanges_failed_link_lost,
                c.lost,
            )
        })
    }

    /// Every neighbour's link, as the banner shows it: lost or not. A link that has not come up
    /// yet and is still asking is not lost; one that is no longer answering is, and so is one that
    /// went with the engine before this one, till it is up again.
    pub fn peer_links(&self) -> Vec<PeerLink> {
        self.neighbours
            .iter()
            .map(|n| PeerLink {
                name: n.name,
                lost: match n.link.state() {
                    LinkState::Lost => true,
                    LinkState::Up => false,
                    _ => n.dropped,
                },
            })
            .collect()
    }

    /// From here on this is the start numbered `session`, a number no earlier start has had. The
    /// links of the start before are gone with its engine: what was open on each is ended, told and
    /// in doubt as for a lost link, and each link is new, not yet asked to open and shown as lost till it is up. The
    /// checks, the marks and each link's counts stay.
    pub fn begin_own_run(&mut self, session: u32, now_ns: i64, flights: &mut FlightDriver) {
        self.clock(now_ns);
        for neighbour in 0..self.neighbours.len() {
            self.link_lost(neighbour, flights);
        }
        self.session = session.max(1);
        self.offered = 0;
        for n in &mut self.neighbours {
            let counted = n.link.counters;
            n.link = Link::new(LinkConfig::standard(self.local, n.name).with_session(self.session));
            n.link.counters = counted;
            n.stated = 0;
            n.dropped = true;
        }
        // What the engine before had still to send is of its own links.
        self.outbound.clear();
        self.hold_doubts(flights);
    }
}

//! What a node is told of the session's shed (shell, row w5-13 part 2, OA-REG-132): the session
//! sheds its non-safety work in ranks and, with a node configured, the node's own rank, `NODE`,
//! goes first (`oa_regional_session::frame_work`). A host that runs the session and the node
//! calls [`ShedFeed::events`] after each frame and gives the machine what it returns. A node it
//! starts is given the session's power in `Event::Start` itself, and its feed begins from that power
//! ([`ShedFeed::started_with`]) and tells what changes from it.
//!
//! - The host's power, as the session's `Power` record says it: an [`Event::Power`] when mains is
//!   lost or returns, or the runtime left changes. The node runs standalone while the session says
//!   it is on battery.
//! - A late frame on mains: an [`Event::LateFrame`] for each frame in which the session sheds the
//!   node's rank, so the node takes no comparison step before the session sheds any piece of the
//!   frame.

use crate::machine::Event;
use oa_regional_session::frame_work::FrameWorkState;

/// The power the node was last told of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per node
pub struct ShedFeed {
    told: (bool, u32),
}

impl ShedFeed {
    /// The feed of a node that was given this power in `Event::Start`: what the session says next is
    /// told if it differs from that, mains among it.
    #[must_use]
    pub fn started_with(on_mains: bool, runtime_left_s: u32) -> Self {
        Self {
            told: (on_mains, runtime_left_s),
        }
    }

    /// The events for the node after a frame of a session whose shed state is `work`. None for a
    /// session with no node configured, and none for a frame that changes nothing the node was
    /// told.
    pub fn events<I, T>(&mut self, work: &FrameWorkState) -> Vec<Event<I, T>> {
        let mut events = Vec::new();
        if !work.node() {
            return events;
        }
        let power = work.power();
        let now = (power.on_mains, power.runtime_left_s);
        if self.told != now {
            self.told = now;
            events.push(Event::Power {
                on_mains: power.on_mains,
                runtime_left_s: power.runtime_left_s,
            });
        }
        if power.on_mains && work.node_shed() {
            events.push(Event::LateFrame);
        }
        events
    }
}

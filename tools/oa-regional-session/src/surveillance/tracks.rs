//! What holds the tracks of a session: its own tracker or, with radar, the fusion (OA-REG-098).

use crate::radar_fusion::SessionRadar;
use oa_track::Tracker;

/// One of the two, never both: a session with radar has no tracker of its own that a caller could
/// ask by mistake and be told of no track.
// One for each session, so the room of the larger is not spent twice; a session without radar reads its
// tracker in place.
#[allow(clippy::large_enum_variant)]
pub(super) enum Tracks {
    Own(Tracker),
    Fused(Box<SessionRadar>),
}

impl Tracks {
    /// The tracker the session's tracks live in, whichever holds them.
    pub(super) fn tracker(&self) -> &Tracker {
        match self {
            Tracks::Own(own) => own,
            Tracks::Fused(radar) => radar.tracker(),
        }
    }

    /// The session's own tracker; none with radar.
    pub(super) fn own(&self) -> Option<&Tracker> {
        match self {
            Tracks::Own(own) => Some(own),
            Tracks::Fused(_) => None,
        }
    }

    pub(super) fn own_mut(&mut self) -> Option<&mut Tracker> {
        match self {
            Tracks::Own(own) => Some(own),
            Tracks::Fused(_) => None,
        }
    }

    /// The radar fusion; none without radar.
    pub(super) fn radar(&self) -> Option<&SessionRadar> {
        match self {
            Tracks::Own(_) => None,
            Tracks::Fused(radar) => Some(radar),
        }
    }

    pub(super) fn radar_mut(&mut self) -> Option<&mut SessionRadar> {
        match self {
            Tracks::Own(_) => None,
            Tracks::Fused(radar) => Some(radar),
        }
    }
}

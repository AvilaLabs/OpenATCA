//! What holds the tracks of a session: its own tracker or, with radar, the fusion (OA-REG-098).

use super::Surveillance;
use crate::radar_fusion::SessionRadar;
use oa_field_codec::{CodecError, Dec, Enc};
use oa_track::Tracker;
use oa_track_core::{tracker_config, tracker_decode, tracker_encode};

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

/// Appends the session's own tracker (OA-REG-150). With radar there is none: the fusion's is
/// written with the rest of the radars' state.
pub(crate) fn tracker_part_encode(s: &Surveillance, enc: &mut Enc) -> Result<(), &'static str> {
    if let Some(own) = s.tracks.own() {
        tracker_encode(own, enc);
    }
    Ok(())
}

/// Reads what [`tracker_part_encode`] wrote, as a tracker of the same configuration.
pub(crate) fn tracker_part_decode(
    s: &mut Surveillance,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    if let Some(own) = s.tracks.own_mut() {
        let read = tracker_decode(tracker_config(own), dec)?;
        *own = read;
    }
    Ok(())
}

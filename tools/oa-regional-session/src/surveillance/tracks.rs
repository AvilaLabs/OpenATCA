//! What holds the tracks of a session: its own tracker or, with radar, the fusion (OA-REG-098).

use super::{fixed_i32, ObservedTrack, Surveillance};
use crate::aural_events::AuralBook;
use crate::radar_fusion::SessionRadar;
use crate::runtime::RegionalRuntime;
use oa_display_interface::{PresentationFrame, NOT_PROVIDED_I32};
use oa_field_codec::{CodecError, Dec, Enc};
use oa_track::Tracker;
use oa_track_core::{tracker_config, tracker_decode, tracker_encode, tracker_shown_velocity};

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

/// The velocity shown of a coasting track is not the one the alerts read (OA-TRK-493).
impl Surveillance {
    /// The velocity to show (east and north, mm/s) of the track of `address` at `time_ns` where it
    /// is not its row's.
    fn shown_velocity(&self, time_ns: i64, address: u32) -> Option<(i32, i32)> {
        let (east, north) = tracker_shown_velocity(self.tracks.tracker(), address, time_ns)?;
        let mm = |mps: f32| fixed_i32(f64::from(mps) * 1000.0).ok();
        Some((mm(east)?, mm(north)?))
    }

    /// Makes the aural events of `frame` on the rows' own velocities, which the alerts read, then
    /// states in it the velocity to show of each coasting track.
    pub(crate) fn sound_then_show(
        &mut self,
        aural: &mut AuralBook,
        now: (i64, u64),
        frame: &mut PresentationFrame,
    ) {
        aural.update(now, &frame.alerts, &frame.tracks, &mut frame.aural);
        let (time_ns, _) = now;
        for track in &mut frame.tracks {
            if track.east_mmps == NOT_PROVIDED_I32 {
                continue;
            }
            if let Some((east, north)) = self.shown_velocity(time_ns, track.key) {
                let held = (east, north) != (track.east_mmps, track.north_mmps);
                self.separation.rules.coast_held |= held;
                (track.east_mmps, track.north_mmps) = (east, north);
            }
        }
    }
}

impl RegionalRuntime {
    /// The velocity (east and north, mm/s) to publish of `track`, a row of the newest frame, which
    /// is of `time_ns` (OA-TRK-493); its speed is known or not by its flags, as the row's is.
    pub fn shown_velocity_mmps(&self, time_ns: i64, track: &ObservedTrack) -> (i32, i32) {
        self.surveillance
            .shown_velocity(time_ns, track.address)
            .unwrap_or((track.east_mmps, track.north_mmps))
    }
}

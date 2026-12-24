//! The aural alert events of a presentation frame (shell, row w2-69, OA-CA-083, OA-CA-084,
//! `docs/design/AURAL_ALERTS.md`, `docs/interface/PRESENTATION_FRAME.md` section 3.13).
//!
//! The engine decides when an alert sounds, goes on sounding and stops; a display only plays what
//! the frame says. [`AuralBook::update`] reads the frame's alert records and tracks, which are all
//! the state it needs, and writes the events of the frame:
//!
//! * An alert of a net the list names (conflict alert, terrain warning, Mode C intruder, emergency
//!   code) sounds
//!   while it is open, the controller has not acted on it (`ack` is not 0) and, for a pair, the two
//!   aircraft are not diverging (`oa_ca::grade::pair_diverging` on the tracks of the same frame).
//! * The first frame it sounds in is its start, a later one continues, one in which the grade is
//!   higher than the sounding one was is a rise.
//! * A sound that does not sound in a frame in which it did in the one before stops once, for the
//!   reason of the alert: acknowledged when the controller acted, diverging when the pair is
//!   moving apart, else the alert closed.
//!
//! Nothing is read but the frame being made and the book of what sounded in the one before, so a
//! replay of the same frames writes the same events, and the book is two rooms reserved at start.

use oa_display_interface as dif;
use oa_field_codec::{CodecError, Dec, Enc};

/// Most sounds the book holds without growing: the open alerts a frame is given room for.
pub const AURAL_ROOM: usize = 512;

/// One sound that was due in the last frame.
#[derive(Clone, Copy, Debug)]
struct Sounding {
    net: u8,
    key_a: u32,
    key_b: u32,
    key_c: u32,
    alert_start_ns: i64,
    kind: u8,
    grade: u8,
    start_ns: i64,
    /// Why the alert did not sound in this frame, while it is still in the frame; 0 when it is
    /// gone. Written while a frame is being made and read at its end.
    silent: u8,
}

impl Sounding {
    fn id(&self) -> (u8, u32, u32, u32, i64) {
        (
            self.net,
            self.key_a,
            self.key_b,
            self.key_c,
            self.alert_start_ns,
        )
    }

    fn event(&self, phase: u8, stop_reason: u8) -> dif::AuralEvent {
        dif::AuralEvent {
            kind: self.kind,
            net: self.net,
            key_a: self.key_a,
            key_b: self.key_b,
            key_c: self.key_c,
            alert_start_ns: self.alert_start_ns,
            grade: self.grade,
            phase,
            stop_reason,
            start_ns: self.start_ns,
        }
    }
}

/// The sound of an alert of `net`, or `None` for a net no sound is due for.
pub fn kind_of_net(net: u8) -> Option<u8> {
    match net {
        dif::NET_CONFLICT_ALERT => Some(dif::AURAL_CONFLICT_ALERT),
        dif::NET_TERRAIN => Some(dif::AURAL_TERRAIN),
        dif::NET_MODE_C_INTRUDER => Some(dif::AURAL_MODE_C_INTRUDER),
        dif::NET_EMERGENCY_CODE => Some(dif::AURAL_EMERGENCY_CODE),
        _ => None,
    }
}

/// Whether the alert of `net` is of a pair of aircraft, which can be diverging: a terrain alert and an
/// emergency code are one aircraft's.
fn is_pair_net(net: u8) -> bool {
    matches!(net, dif::NET_CONFLICT_ALERT | dif::NET_MODE_C_INTRUDER)
}

/// Whether the two published tracks are diverging (OA-CA-083): `oa_ca::grade::pair_diverging` on
/// what the frame states of them. A velocity the frame does not state is not diverging, since
/// nothing says the pair is opening; so is an altitude the frame states for one only, since the
/// vertical is then left out as the conflict alert leaves it out; a vertical rate not stated
/// with the altitudes does not rule out a closing (the check keeps the aircraft's alert sounding).
pub fn tracks_diverging(a: &dif::TrackRecord, b: &dif::TrackRecord) -> bool {
    let row = |t: &dif::TrackRecord| -> Option<oa_ca::CaTrack> {
        if t.east_mmps == dif::NOT_PROVIDED_I32 || t.north_mmps == dif::NOT_PROVIDED_I32 {
            return None;
        }
        let reported = t.altitude_kind == dif::ALT_REPORTED;
        Some(oa_ca::CaTrack {
            lat_deg: f64::from(t.lat_e7) / 1.0e7,
            lon_deg: f64::from(t.lon_e7) / 1.0e7,
            addr: t.key,
            vel_east_mps: t.east_mmps as f32 / 1000.0,
            vel_north_mps: t.north_mmps as f32 / 1000.0,
            r95_m: 0.0,
            alt_ft: if reported {
                t.altitude_ft as f32
            } else {
                f32::NAN
            },
            vrate_fpm: if reported && t.vertical_rate_fpm != dif::NOT_PROVIDED_I32 {
                t.vertical_rate_fpm as f32
            } else {
                f32::NAN
            },
            flags: 0,
            ground: oa_ca::AIRBORNE,
            ..oa_ca::CaTrack::BARE
        })
    };
    match (row(a), row(b)) {
        (Some(a), Some(b)) => oa_ca::grade::pair_diverging(&a, &b),
        _ => false,
    }
}

/// What sounded in the last frame, and the room to make this frame's.
// A7.2: cold, one per runtime, reserved at start.
pub struct AuralBook {
    old: Vec<Sounding>,
    new: Vec<Sounding>,
    stops: Vec<dif::AuralEvent>,
}

impl Default for AuralBook {
    fn default() -> Self {
        Self::new()
    }
}

impl AuralBook {
    pub fn new() -> Self {
        Self {
            old: Vec::with_capacity(AURAL_ROOM),
            new: Vec::with_capacity(AURAL_ROOM),
            stops: Vec::with_capacity(AURAL_ROOM),
        }
    }

    /// The sounds standing after the last update.
    pub fn sounding(&self) -> usize {
        self.old.len()
    }

    /// Appends what sounded in the last frame (OA-REG-154). `new` and `stops` are emptied by the
    /// next [`Self::update`].
    pub(crate) fn state_encode(&self, enc: &mut Enc) {
        let Self {
            old,
            new: _,
            stops: _,
        } = self;
        enc.usize(old.len());
        for s in old {
            let Sounding {
                net,
                key_a,
                key_b,
                key_c,
                alert_start_ns,
                kind,
                grade,
                start_ns,
                silent,
            } = *s;
            enc.u8(net);
            enc.u32(key_a);
            enc.u32(key_b);
            enc.u32(key_c);
            enc.i64(alert_start_ns);
            enc.u8(kind);
            enc.u8(grade);
            enc.i64(start_ns);
            enc.u8(silent);
        }
    }

    /// Reads what [`Self::state_encode`] wrote, at most `most` sounds.
    pub(crate) fn state_decode(
        &mut self,
        most: usize,
        dec: &mut Dec<'_>,
    ) -> Result<(), CodecError> {
        let len = dec.usize()?;
        if len > most {
            return Err(CodecError::BadValue("aural.len"));
        }
        self.old.clear();
        self.old.reserve(len);
        for _ in 0..len {
            let sounding = Sounding {
                net: dec.u8()?,
                key_a: dec.u32()?,
                key_b: dec.u32()?,
                key_c: dec.u32()?,
                alert_start_ns: dec.i64()?,
                kind: dec.u8()?,
                grade: dec.u8()?,
                start_ns: dec.i64()?,
                silent: dec.u8()?,
            };
            // `update` searches it.
            if self
                .old
                .last()
                .is_some_and(|last| last.id() > sounding.id())
            {
                return Err(CodecError::BadValue("aural.order"));
            }
            self.old.push(sounding);
        }
        Ok(())
    }

    /// The buffers, for the memory report.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        use crate::scale_memory::RUNTIME;
        rows.vec(RUNTIME, "presentation: aural book", &self.old);
        rows.vec(RUNTIME, "presentation: aural book next", &self.new);
        rows.vec(RUNTIME, "presentation: aural stops", &self.stops);
    }

    /// Writes the events of the frame whose alerts and tracks are given into `out` (emptied
    /// first): the sounds due, in the order of the alerts, then the sounds that stop, in the order
    /// of their identities. `now_ns` is the engine time of the frame.
    pub fn update(
        &mut self,
        now_ns: i64,
        alerts: &[dif::AlertRecord],
        tracks: &[dif::TrackRecord],
        out: &mut Vec<dif::AuralEvent>,
    ) {
        out.clear();
        self.new.clear();
        self.stops.clear();
        for s in &mut self.old {
            s.silent = 0;
        }
        // The confirmed tracks come first, in address order; the first reports of aircraft the
        // tracker has not confirmed follow them, with no velocity, so an aircraft only they hold
        // is not diverging and is not looked for. The search is over the confirmed ones.
        let confirmed = if alerts.iter().any(|a| is_pair_net(a.net)) {
            tracks
                .windows(2)
                .position(|w| matches!(w, [x, y] if x.key > y.key))
                .map_or(tracks.len(), |at| at + 1)
        } else {
            0
        };
        let track = |key: u32| -> Option<&dif::TrackRecord> {
            let sorted = tracks.get(..confirmed)?;
            sorted
                .binary_search_by_key(&key, |t| t.key)
                .ok()
                .and_then(|at| sorted.get(at))
        };
        for a in alerts {
            let Some(kind) = kind_of_net(a.net) else {
                continue;
            };
            let me = (a.net, a.key_a, a.key_b, a.key_c, a.start_ns);
            let before = self.old.binary_search_by_key(&me, Sounding::id).ok();
            let pair = is_pair_net(a.net);
            let silent = if a.ack != dif::ACK_UNACKNOWLEDGED {
                dif::AURAL_STOP_ACKNOWLEDGED
            } else if pair
                && matches!((track(a.key_a), track(a.key_b)), (Some(x), Some(y)) if tracks_diverging(x, y))
            {
                dif::AURAL_STOP_DIVERGING
            } else {
                dif::AURAL_NO_STOP
            };
            if silent != dif::AURAL_NO_STOP {
                if let Some(s) = before.and_then(|at| self.old.get_mut(at)) {
                    s.silent = silent;
                }
                continue;
            }
            let sounding = match before.and_then(|at| self.old.get(at)) {
                Some(was) => {
                    let phase = if a.grade > was.grade {
                        dif::AURAL_RAISED
                    } else {
                        dif::AURAL_CONTINUING
                    };
                    let now = Sounding {
                        grade: a.grade,
                        silent: 0,
                        ..*was
                    };
                    out.push(now.event(phase, dif::AURAL_NO_STOP));
                    now
                }
                None => {
                    let now = Sounding {
                        net: a.net,
                        key_a: a.key_a,
                        key_b: a.key_b,
                        key_c: a.key_c,
                        alert_start_ns: a.start_ns,
                        kind,
                        grade: a.grade,
                        start_ns: now_ns,
                        silent: 0,
                    };
                    out.push(now.event(dif::AURAL_START, dif::AURAL_NO_STOP));
                    now
                }
            };
            self.new.push(sounding);
        }
        self.new.sort_unstable_by_key(Sounding::id);
        for s in &self.old {
            if self
                .new
                .binary_search_by_key(&s.id(), Sounding::id)
                .is_err()
            {
                let reason = if s.silent == dif::AURAL_NO_STOP {
                    dif::AURAL_STOP_ALERT_CLOSED
                } else {
                    s.silent
                };
                self.stops.push(s.event(dif::AURAL_STOP, reason));
            }
        }
        out.extend_from_slice(&self.stops);
        std::mem::swap(&mut self.old, &mut self.new);
    }
}

#[cfg(test)]
#[path = "aural_events_tests.rs"]
mod tests;

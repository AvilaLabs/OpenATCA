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
//! * After a take-over or a restart, a sound that came due in a cutoff the displays may not have had
//!   is said again, diverging or not, while its alert stands unacknowledged (OA-REG-139).
//!
//! Nothing is read but the frame being made, the frame numbers' step, which the input log holds, and
//! the book of what sounded before, so a replay of the same frames writes the same events, and the
//! book is rooms reserved at start.

use oa_display_interface as dif;
use oa_field_codec::{CodecError, Dec, Enc};

/// Most sounds the book holds without growing: the open alerts a frame is given room for.
pub const AURAL_ROOM: usize = 512;

/// How far before the last cutoff logged by an engine that is gone a sound can have come due in a
/// frame no display had (OA-REG-139). An engine offers a frame before it logs the next cutoff, so
/// only the last one's is in doubt; 1.5 s is the longest a frame is held for the other machine's
/// copy, which puts the one before in doubt too.
const UNSHOWN_NS: i64 = 1_500_000_000;

/// How long after the first cutoff of the engine that goes on such a sound is still said: time for a
/// display to connect to it.
const SAY_AGAIN_NS: i64 = 2_000_000_000;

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
    /// The engine time of the newest frame in which the sound started or rose.
    due_ns: i64,
    /// Why the alert did not sound in this frame, while it is still in the frame; 0 when it is
    /// gone. Written while a frame is being made and read at its end.
    silent: u8,
}

impl Sounding {
    fn state_encode(&self, enc: &mut Enc) {
        let Self {
            net,
            key_a,
            key_b,
            key_c,
            alert_start_ns,
            kind,
            grade,
            start_ns,
            due_ns,
            silent,
        } = *self;
        enc.u8(net);
        enc.u32(key_a);
        enc.u32(key_b);
        enc.u32(key_c);
        enc.i64(alert_start_ns);
        enc.u8(kind);
        enc.u8(grade);
        enc.i64(start_ns);
        enc.i64(due_ns);
        enc.u8(silent);
    }

    fn state_decode(dec: &mut Dec<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            net: dec.u8()?,
            key_a: dec.u32()?,
            key_b: dec.u32()?,
            key_c: dec.u32()?,
            alert_start_ns: dec.i64()?,
            kind: dec.u8()?,
            grade: dec.u8()?,
            start_ns: dec.i64()?,
            due_ns: dec.i64()?,
            silent: dec.u8()?,
        })
    }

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

/// Whether the two tracks are diverging (OA-CA-083): `oa_ca::grade::pair_diverging` on what the
/// frame holds of them when the sounds are decided, its velocities still the rows' own, which the
/// alerts read; the published velocity of a coasting track is put in afterwards (OA-TRK-493). A velocity the frame does not state is not diverging, since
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
    /// The sounds stopped for a diverging pair that came due late enough to be said again.
    parted: Vec<Sounding>,
    /// The engine time of the last frame, and the frame numbers' step it had.
    last_ns: Option<i64>,
    number_past: u64,
    /// While sounds are said again: from which time one must have come due, and to which frame.
    again: Option<(i64, i64)>,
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
            parted: Vec::with_capacity(AURAL_ROOM),
            last_ns: None,
            number_past: 0,
            again: None,
        }
    }

    /// The sounds standing after the last update.
    pub fn sounding(&self) -> usize {
        self.old.len()
    }

    /// Appends what sounded in the last frame and what may be said again (OA-REG-154). `new` and
    /// `stops` are emptied by the next [`Self::update`].
    pub(crate) fn state_encode(&self, enc: &mut Enc) {
        let Self {
            old,
            new: _,
            stops: _,
            parted,
            last_ns,
            number_past,
            again,
        } = self;
        for sounds in [old, parted] {
            enc.usize(sounds.len());
            sounds.iter().for_each(|s| s.state_encode(enc));
        }
        enc.bool(last_ns.is_some());
        enc.i64(last_ns.unwrap_or(0));
        enc.u64(*number_past);
        enc.bool(again.is_some());
        let (since, until) = again.unwrap_or((0, 0));
        enc.i64(since);
        enc.i64(until);
    }

    /// Reads what [`Self::state_encode`] wrote, at most `most` sounds in each list.
    pub(crate) fn state_decode(
        &mut self,
        most: usize,
        dec: &mut Dec<'_>,
    ) -> Result<(), CodecError> {
        for sounds in [&mut self.old, &mut self.parted] {
            let len = dec.usize()?;
            if len > most {
                return Err(CodecError::BadValue("aural.len"));
            }
            sounds.clear();
            sounds.reserve(len);
            for _ in 0..len {
                sounds.push(Sounding::state_decode(dec)?);
            }
        }
        // `update` searches the sounds of the last frame.
        if !self.old.is_sorted_by_key(Sounding::id) {
            return Err(CodecError::BadValue("aural.order"));
        }
        let (had, last) = (dec.bool()?, dec.i64()?);
        self.last_ns = had.then_some(last);
        self.number_past = dec.u64()?;
        let (had, since, until) = (dec.bool()?, dec.i64()?, dec.i64()?);
        self.again = had.then_some((since, until));
        Ok(())
    }

    /// The buffers, for the memory report.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        use crate::scale_memory::RUNTIME;
        rows.vec(RUNTIME, "presentation: aural book", &self.old);
        rows.vec(RUNTIME, "presentation: aural book next", &self.new);
        rows.vec(RUNTIME, "presentation: aural stops", &self.stops);
        rows.vec(RUNTIME, "presentation: aural parted", &self.parted);
    }

    /// Takes the step of the frame numbers, drops the parted sounds too old to be said again, and
    /// returns from which time a sound must have come due to be said in this frame although its
    /// pair is diverging; `None` when none is.
    fn say_again(&mut self, now_ns: i64, number_past: u64) -> Option<i64> {
        if number_past != self.number_past {
            // The cutoffs the displays may lack end with the last one before the step.
            let last = self.last_ns.unwrap_or(now_ns);
            let step = number_past.wrapping_sub(self.number_past);
            let until = last
                .saturating_add(crate::host_faults::absent_ns(step))
                .saturating_add(SAY_AGAIN_NS);
            self.again = Some((last.saturating_sub(UNSHOWN_NS), until));
            self.number_past = number_past;
        }
        self.last_ns = Some(now_ns);
        self.again = self.again.filter(|&(_, until)| now_ns <= until);
        let since = self.again.map(|(since, _)| since);
        let oldest = since.unwrap_or_else(|| now_ns.saturating_sub(UNSHOWN_NS));
        self.parted.retain(|s| s.due_ns >= oldest);
        since
    }

    /// Writes the events of the frame whose alerts and tracks are given into `out` (emptied
    /// first): the sounds due, in the order of the alerts, then the sounds that stop, in the order
    /// of their identities. `now_ns` is the engine time of the frame and `number_past` how far
    /// its number is past the count of the run's frames, which steps at a take-over and a restart.
    pub fn update(
        &mut self,
        (now_ns, number_past): (i64, u64),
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
        let since = self.say_again(now_ns, number_past);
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
            let mut silent = if a.ack != dif::ACK_UNACKNOWLEDGED {
                dif::AURAL_STOP_ACKNOWLEDGED
            } else if pair
                && matches!((track(a.key_a), track(a.key_b)), (Some(x), Some(y)) if tracks_diverging(x, y))
            {
                dif::AURAL_STOP_DIVERGING
            } else {
                dif::AURAL_NO_STOP
            };
            let mut was = before.and_then(|at| self.old.get(at)).copied();
            let parted = self.parted.iter().position(|s| s.id() == me);
            let parted = parted.map(|at| self.parted.swap_remove(at));
            if silent == dif::AURAL_STOP_DIVERGING {
                // A display may not have had it: it is said, and counts as due in this frame.
                let owed = was
                    .or(parted)
                    .filter(|s| since.is_some_and(|t| s.due_ns >= t));
                match owed {
                    Some(s) => {
                        was = Some(Sounding {
                            due_ns: now_ns,
                            ..s
                        });
                        silent = dif::AURAL_NO_STOP;
                    }
                    None => self.parted.extend(parted),
                }
            }
            if silent != dif::AURAL_NO_STOP {
                if let Some(s) = before.and_then(|at| self.old.get_mut(at)) {
                    s.silent = silent;
                }
                continue;
            }
            let (sounding, phase) = match was {
                Some(was) if a.grade > was.grade => {
                    let now = Sounding {
                        grade: a.grade,
                        due_ns: now_ns,
                        silent: 0,
                        ..was
                    };
                    (now, dif::AURAL_RAISED)
                }
                Some(was) => {
                    let now = Sounding {
                        grade: a.grade,
                        silent: 0,
                        ..was
                    };
                    (now, dif::AURAL_CONTINUING)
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
                        due_ns: now_ns,
                        silent: 0,
                    };
                    (now, dif::AURAL_START)
                }
            };
            out.push(sounding.event(phase, dif::AURAL_NO_STOP));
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
                if reason == dif::AURAL_STOP_DIVERGING && self.parted.len() < AURAL_ROOM {
                    self.parted.push(*s);
                }
            }
        }
        out.extend_from_slice(&self.stops);
        std::mem::swap(&mut self.old, &mut self.new);
    }
}

#[cfg(test)]
#[path = "aural_events_tests.rs"]
mod tests;

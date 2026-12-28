//! The aural events of a run of frames, checked against the written list
//! (`docs/design/AURAL_ALERTS.md`, OA-DIF-034): an event is stated for every alert the list says
//! sounds, a sound stops once the controller has acted, and none sounds for a pair that is
//! diverging. The rules are read on the frames' own data; the kit does not link the engine, so the
//! test of a pair moving apart is written here again from the same public rule
//! (`docs/requirements/safety-nets.md`, OA-CA-083) with a dead band, and a pair too close to the
//! rule's line to call is left out of every check rather than judged. So is a pair with a track
//! older than [`JUDGED_AGE_MS`]: the engine reads its own forecast of the frame's time, and the
//! velocity the frame states of a coasting track can be another (OA-TRK-493).

use oa_display_interface as dif;

/// The speed (metres per second) under which the horizontal motion of a pair is too small to call:
/// the velocities are whole millimetres per second, rounded from the engine's.
const DEAD_BAND_MPS: f64 = 0.01;

/// The oldest newest report (`meas_age_ms`) of a track whose stated velocity is surely the one the
/// engine judged the pair on (milliseconds).
const JUDGED_AGE_MS: u32 = 1_500;

/// Metres to one degree of latitude, the engine's figure.
const M_PER_DEG: f64 = 111_194.9;

/// What the written rule says of a pair of tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Divergence {
    /// Moving apart now with no closing in height: no sound.
    Diverging,
    /// Not moving apart, or moving apart and closing in height, or too little known to rule the
    /// closing out: the sound stands.
    NotDiverging,
    /// Not to be called from the frame: too near the line of the rule for the rounded values, or a
    /// track too old for its stated velocity to be the one the engine read.
    Unclear,
}

/// Whether the alert is one the list says sounds: a conflict alert, a terrain alert, a Mode C
/// intruder alert or an emergency code.
pub const fn sounds(net: u8) -> bool {
    matches!(
        net,
        dif::NET_CONFLICT_ALERT
            | dif::NET_TERRAIN
            | dif::NET_MODE_C_INTRUDER
            | dif::NET_EMERGENCY_CODE
    )
}

/// The kind of event the list gives an alert of `net`.
pub const fn kind_of(net: u8) -> Option<u8> {
    match net {
        dif::NET_CONFLICT_ALERT => Some(dif::AURAL_CONFLICT_ALERT),
        dif::NET_TERRAIN => Some(dif::AURAL_TERRAIN),
        dif::NET_MODE_C_INTRUDER => Some(dif::AURAL_MODE_C_INTRUDER),
        dif::NET_EMERGENCY_CODE => Some(dif::AURAL_EMERGENCY_CODE),
        _ => None,
    }
}

/// Whether the alert is of a pair of aircraft, which can be diverging.
const fn pair_net(net: u8) -> bool {
    matches!(net, dif::NET_CONFLICT_ALERT | dif::NET_MODE_C_INTRUDER)
}

type Identity = (u8, u32, u32, u32, i64);

fn identity_of_alert(a: &dif::AlertRecord) -> Identity {
    (a.net, a.key_a, a.key_b, a.key_c, a.start_ns)
}

fn identity_of_event(e: &dif::AuralEvent) -> Identity {
    (e.net, e.key_a, e.key_b, e.key_c, e.alert_start_ns)
}

/// What the rule says of the pair `a` and `b`: each must state its velocity, or the pair is not
/// diverging; with both altitudes the heights must not be closing, and a vertical rate not stated
/// cannot rule a closing out.
pub fn divergence(a: &dif::TrackRecord, b: &dif::TrackRecord) -> Divergence {
    if a.east_mmps == dif::NOT_PROVIDED_I32
        || a.north_mmps == dif::NOT_PROVIDED_I32
        || b.east_mmps == dif::NOT_PROVIDED_I32
        || b.north_mmps == dif::NOT_PROVIDED_I32
    {
        return Divergence::NotDiverging;
    }
    if a.meas_age_ms > JUDGED_AGE_MS || b.meas_age_ms > JUDGED_AGE_MS {
        return Divergence::Unclear;
    }
    let mean_lat = (f64::from(a.lat_e7) + f64::from(b.lat_e7)) / 2.0e7;
    let cos = (mean_lat * (std::f64::consts::PI / 180.0)).cos();
    let mut d_lon = (f64::from(b.lon_e7) - f64::from(a.lon_e7)) / 1.0e7;
    if d_lon > 180.0 {
        d_lon -= 360.0;
    } else if d_lon < -180.0 {
        d_lon += 360.0;
    }
    let rx = d_lon * cos * M_PER_DEG;
    let ry = (f64::from(b.lat_e7) - f64::from(a.lat_e7)) / 1.0e7 * M_PER_DEG;
    let vx = f64::from(b.east_mmps - a.east_mmps) / 1000.0;
    let vy = f64::from(b.north_mmps - a.north_mmps) / 1000.0;
    let range = rx.hypot(ry);
    if range <= 0.0 {
        return Divergence::Unclear;
    }
    let rate = (rx * vx + ry * vy) / range;
    if rate < -DEAD_BAND_MPS {
        return Divergence::NotDiverging;
    }
    if rate <= DEAD_BAND_MPS {
        return Divergence::Unclear;
    }
    // Opening: the vertical decides.
    let known = |t: &dif::TrackRecord| t.altitude_kind == dif::ALT_REPORTED;
    if !known(a) || !known(b) {
        return Divergence::Diverging;
    }
    if a.vertical_rate_fpm == dif::NOT_PROVIDED_I32 || b.vertical_rate_fpm == dif::NOT_PROVIDED_I32
    {
        return Divergence::NotDiverging;
    }
    let dz = i64::from(b.altitude_ft) - i64::from(a.altitude_ft);
    let dv = i64::from(b.vertical_rate_fpm) - i64::from(a.vertical_rate_fpm);
    if (dz > 0 && dv < 0) || (dz < 0 && dv > 0) {
        Divergence::NotDiverging
    } else {
        Divergence::Diverging
    }
}

/// The divergence of the alert `a` in `frame`: a pair alert whose two tracks the frame holds is
/// judged, and any other is not diverging (a terrain alert has no pair; a track the frame does not
/// hold says nothing of the motion).
pub fn alert_divergence(frame: &dif::PresentationFrame, a: &dif::AlertRecord) -> Divergence {
    if !pair_net(a.net) {
        return Divergence::NotDiverging;
    }
    let find = |key: u32| frame.tracks.iter().find(|t| t.key == key);
    match (find(a.key_a), find(a.key_b)) {
        (Some(x), Some(y)) => divergence(x, y),
        _ => Divergence::NotDiverging,
    }
}

/// A finding: the place of the frame in the run (0 first) and what is wrong.
pub type Finding = (usize, String);

fn sounding<'a>(
    frame: &'a dif::PresentationFrame,
) -> impl Iterator<Item = &'a dif::AuralEvent> + 'a {
    frame.aural.iter().filter(|e| e.phase != dif::AURAL_STOP)
}

/// An event is stated for every alert the list says sounds: unacknowledged and not diverging
/// (an alert too near the line of the rule to call is not required to have one). The event names
/// the alert as the alert list does, with the kind of its net and its grade, and it is a start in
/// the first frame its sound is stated in and not after.
pub fn stated(frames: &[&dif::PresentationFrame]) -> Vec<Finding> {
    let mut out = Vec::new();
    for (at, frame) in frames.iter().enumerate() {
        let previous: Vec<Identity> = at
            .checked_sub(1)
            .and_then(|p| frames.get(p))
            .map(|f| sounding(f).map(identity_of_event).collect())
            .unwrap_or_default();
        for a in frame.alerts.iter().filter(|a| sounds(a.net)) {
            let id = identity_of_alert(a);
            let event = sounding(frame).find(|e| identity_of_event(e) == id);
            let required = a.ack == dif::ACK_UNACKNOWLEDGED
                && alert_divergence(frame, a) == Divergence::NotDiverging;
            match event {
                None if required => out.push((
                    at,
                    format!(
                        "alert of net {} ({:#x}, {:#x}) sounds and no event is stated for it",
                        a.net, a.key_a, a.key_b
                    ),
                )),
                Some(e) => {
                    if Some(e.kind) != kind_of(a.net) || e.grade != a.grade {
                        out.push((
                            at,
                            format!(
                                "event of the alert of net {} ({:#x}, {:#x}) says kind {} grade {}, the alert is kind {:?} grade {}",
                                a.net, a.key_a, a.key_b, e.kind, e.grade, kind_of(a.net), a.grade
                            ),
                        ));
                    }
                    let was = previous.contains(&id);
                    if (e.phase == dif::AURAL_START) == was {
                        out.push((
                            at,
                            format!(
                                "event of the alert of net {} ({:#x}, {:#x}) is phase {} and its sound {} stated in the frame before",
                                a.net, a.key_a, a.key_b, e.phase, if was { "was" } else { "was not" }
                            ),
                        ));
                    }
                }
                None => {}
            }
        }
        for e in sounding(frame) {
            let id = identity_of_event(e);
            if !frame.alerts.iter().any(|a| identity_of_alert(a) == id) {
                out.push((
                    at,
                    format!(
                        "event of net {} ({:#x}, {:#x}) names an alert the frame does not hold",
                        e.net, e.key_a, e.key_b
                    ),
                ));
            }
        }
    }
    out
}

/// A sound stops once, in the first frame it is no longer due: with the reason acknowledged when
/// the alert is listed as acknowledged, alert closed when it is gone, diverging when it is
/// unacknowledged and diverging. No event sounds for an alert that is acknowledged, and none
/// stops that was not sounding in the frame before.
pub fn stop_follows_acknowledgement(frames: &[&dif::PresentationFrame]) -> Vec<Finding> {
    let mut out = Vec::new();
    for (at, frame) in frames.iter().enumerate() {
        let before: Vec<&dif::AuralEvent> = at
            .checked_sub(1)
            .and_then(|p| frames.get(p))
            .map(|f| sounding(f).collect())
            .unwrap_or_default();
        for e in sounding(frame) {
            let id = identity_of_event(e);
            if let Some(a) = frame.alerts.iter().find(|a| identity_of_alert(a) == id) {
                if a.ack != dif::ACK_UNACKNOWLEDGED {
                    out.push((
                        at,
                        format!(
                            "alert of net {} ({:#x}, {:#x}) is acknowledged and still sounds",
                            a.net, a.key_a, a.key_b
                        ),
                    ));
                }
            }
        }
        for was in &before {
            let id = identity_of_event(was);
            let stops: Vec<&dif::AuralEvent> = frame
                .aural
                .iter()
                .filter(|e| e.phase == dif::AURAL_STOP && identity_of_event(e) == id)
                .collect();
            let alert = frame.alerts.iter().find(|a| identity_of_alert(a) == id);
            let due = match alert {
                None => Some(dif::AURAL_STOP_ALERT_CLOSED),
                Some(a) if a.ack != dif::ACK_UNACKNOWLEDGED => Some(dif::AURAL_STOP_ACKNOWLEDGED),
                Some(a) => match alert_divergence(frame, a) {
                    Divergence::Diverging => Some(dif::AURAL_STOP_DIVERGING),
                    // Not judged: whether it stops for diverging is the engine's to say.
                    Divergence::Unclear => stops.first().map(|_| dif::AURAL_STOP_DIVERGING),
                    Divergence::NotDiverging => None,
                },
            };
            let who = format!(
                "sound of net {} ({:#x}, {:#x})",
                was.net, was.key_a, was.key_b
            );
            match (due, stops.as_slice()) {
                (Some(reason), []) => out.push((
                    at,
                    format!("{who} is due to stop (reason {reason}) and no stop is stated"),
                )),
                (Some(reason), [stop]) if stop.stop_reason != reason => out.push((
                    at,
                    format!(
                        "{who} stops for reason {}, the rule says {reason}",
                        stop.stop_reason
                    ),
                )),
                (Some(_), [_]) | (None, []) => {}
                (Some(_), _) => out.push((at, format!("{who} is stopped more than once"))),
                (None, _) => out.push((at, format!("{who} is stopped and nothing has ended it"))),
            }
        }
        for stop in frame.aural.iter().filter(|e| e.phase == dif::AURAL_STOP) {
            let id = identity_of_event(stop);
            if !before.iter().any(|w| identity_of_event(w) == id) {
                out.push((
                    at,
                    format!(
                        "a stop is stated for net {} ({:#x}, {:#x}) and the frame before had no sound for it",
                        stop.net, stop.key_a, stop.key_b
                    ),
                ));
            }
        }
    }
    out
}

/// No event sounds for a pair that is diverging.
pub fn none_for_diverging(frames: &[&dif::PresentationFrame]) -> Vec<Finding> {
    let mut out = Vec::new();
    for (at, frame) in frames.iter().enumerate() {
        for e in sounding(frame) {
            let id = identity_of_event(e);
            let Some(a) = frame.alerts.iter().find(|a| identity_of_alert(a) == id) else {
                continue;
            };
            if alert_divergence(frame, a) == Divergence::Diverging {
                out.push((
                    at,
                    format!(
                        "a sound is stated for the pair ({:#x}, {:#x}) of net {} and the pair is diverging",
                        a.key_a, a.key_b, a.net
                    ),
                ));
            }
        }
    }
    out
}

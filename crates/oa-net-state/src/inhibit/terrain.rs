//! The inhibitions of a net that name no free-form area (row w4-27): an adapted volume, chosen by
//! its id, and the whole function of one net. Both are open-ended (the net's configured maximum is
//! [`NO_DURATION_LIMIT`], no source sets a clock limit) and end only by removal. A child of
//! [`super`], so it uses the table's private fields.
//!
//! * The volumes are the facility's own, adapted before the run (EUROCONTROL MSAW-14; JO 7210.3EE
//!   12-6-7d2): the table takes them once and no console command makes another. An inhibition
//!   covers one volume as adapted, its polygon and band.
//! * A whole-function inhibition (JO 7210.3EE 12-6-7a) hides every alert of the net, whatever its
//!   altitude. Who may make it is the shell's check; the table holds one per net.

use super::{
    free_id, inhibits_slice, log_event, text_put, Event, EventKind, InhibitConfig, InhibitError,
    InhibitTable, Inhibition, RemoveError, Subject, TimeNs, AUTHOR_BYTES, EVENT_CAP, INHIBIT_CAP,
    NO_DURATION_LIMIT, OPEN_END, REASON_BYTES,
};
use crate::geom::{polygon_new, Polygon, Vertex, POLYGON_EMPTY};
use crate::net::{net_index, NetId};

/// Adapted volumes a facility names. C2: a facility adapts a handful of volumes (a range, a
/// low-level route, a noisy approach); 32 is well over that, and a longer list is refused.
pub const MAX_ADAPTED_VOLUMES: usize = 16;

/// One pre-adapted volume: an id the facility names it by, an altitude band and a polygon.
// A7.2: cold struct, size guard waived (one per adapted volume, at start).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdaptedVolume {
    pub id: u32,
    pub alt_low_ft: i32,
    pub alt_high_ft: i32,
    pub area: Polygon,
}

pub(super) const VOLUME_EMPTY: AdaptedVolume = AdaptedVolume {
    id: 0,
    alt_low_ft: 0,
    alt_high_ft: 0,
    area: POLYGON_EMPTY,
};

impl AdaptedVolume {
    /// A volume from its parts; refused for an id of zero, an inverted band or a bad polygon.
    pub fn new(
        id: u32,
        alt_low_ft: i32,
        alt_high_ft: i32,
        vertices: &[Vertex],
    ) -> Result<Self, VolumeError> {
        if id == 0 {
            return Err(VolumeError::ZeroId);
        }
        if alt_low_ft > alt_high_ft {
            return Err(VolumeError::BadBand);
        }
        let area = polygon_new(vertices).map_err(VolumeError::BadPolygon)?;
        Ok(Self {
            id,
            alt_low_ft,
            alt_high_ft,
            area,
        })
    }
}

/// Why a set of volumes was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VolumeError {
    ZeroId,
    BadBand,
    BadPolygon(&'static str),
    /// Two volumes carry one id.
    RepeatedId(u32),
    /// More than [`MAX_ADAPTED_VOLUMES`].
    TooMany,
    /// The table already holds its volumes.
    AlreadySet,
}

/// Gives the table the facility's adapted volumes, once. The list is checked whole: nothing is
/// taken from a list with a repeated id or too many entries.
pub fn inhibits_set_volumes(
    t: &mut InhibitTable,
    volumes: &[AdaptedVolume],
) -> Result<(), VolumeError> {
    if t.volumes_len > 0 {
        return Err(VolumeError::AlreadySet);
    }
    if volumes.len() > MAX_ADAPTED_VOLUMES {
        return Err(VolumeError::TooMany);
    }
    for (i, v) in volumes.iter().enumerate() {
        if v.id == 0 {
            return Err(VolumeError::ZeroId);
        }
        if volumes.iter().take(i).any(|w| w.id == v.id) {
            return Err(VolumeError::RepeatedId(v.id));
        }
    }
    for (slot, v) in t.volumes.iter_mut().zip(volumes) {
        *slot = *v;
    }
    t.volumes_len = volumes.len();
    Ok(())
}

/// The adapted volumes the table holds, in the order given.
pub fn volumes_slice(t: &InhibitTable) -> &[AdaptedVolume] {
    t.volumes.get(..t.volumes_len).unwrap_or(&[])
}

/// An open-ended inhibition of the adapted volume `volume` on `net`, from `now_ns`. The net's
/// configured maximum must be [`NO_DURATION_LIMIT`] ([`InhibitError::NotOpenEnded`] otherwise, no
/// maximum at all [`InhibitError::NoMaxConfigured`]). A volume the table does not hold is
/// [`InhibitError::UnknownVolume`]; one already inhibited on the net is
/// [`InhibitError::VolumeAlreadyInhibited`]. A refusal is counted and changes nothing else. The
/// inhibition ends only by [`super::inhibit_remove`].
pub fn volume_inhibit_create(
    t: &mut InhibitTable,
    cfg: &InhibitConfig,
    net: NetId,
    volume: u32,
    text: (&str, &str),
    now_ns: TimeNs,
) -> Result<u32, InhibitError> {
    let checked = open_ended_texts(cfg, net, text).and_then(|texts| {
        let v = volumes_slice(t)
            .iter()
            .find(|v| v.id == volume)
            .copied()
            .ok_or(InhibitError::UnknownVolume)?;
        let held = inhibits_slice(t)
            .iter()
            .any(|i| i.net == net && i.volume == volume);
        if held {
            return Err(InhibitError::VolumeAlreadyInhibited);
        }
        Ok((v, texts))
    });
    let (v, (reason, author)) = match checked {
        Ok(v) => v,
        Err(e) => {
            t.refused_invalid = t.refused_invalid.saturating_add(1);
            return Err(e);
        }
    };
    if t.len >= INHIBIT_CAP {
        t.refused_full = t.refused_full.saturating_add(1);
        return Err(InhibitError::TableFull);
    }
    if t.events_len >= EVENT_CAP {
        t.refused_event_full = t.refused_event_full.saturating_add(1);
        return Err(InhibitError::EventLogFull);
    }
    let Some(id) = free_id(t) else {
        t.refused_invalid = t.refused_invalid.saturating_add(1);
        return Err(InhibitError::IdsExhausted);
    };
    let Some(slot) = t.items.get_mut(t.len) else {
        t.refused_full = t.refused_full.saturating_add(1);
        return Err(InhibitError::TableFull);
    };
    *slot = Inhibition {
        start_ns: now_ns,
        end_ns: OPEN_END,
        id,
        alt_low_ft: v.alt_low_ft,
        alt_high_ft: v.alt_high_ft,
        area: v.area,
        reason,
        author,
        net,
        volume,
    };
    t.len += 1;
    t.next_id = id + 1;
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Created,
            subject: Subject::Net(net),
            by: author,
        },
    );
    Ok(id)
}

/// The maximum of `net` must be [`NO_DURATION_LIMIT`]; the (reason, author) texts are put in their
/// fields.
fn open_ended_texts(
    cfg: &InhibitConfig,
    net: NetId,
    (reason, author): (&str, &str),
) -> Result<([u8; REASON_BYTES], [u8; AUTHOR_BYTES]), InhibitError> {
    match cfg.max_duration_ns.get(net_index(net)).copied().flatten() {
        None => return Err(InhibitError::NoMaxConfigured),
        Some(m) if m != NO_DURATION_LIMIT => return Err(InhibitError::NotOpenEnded),
        Some(_) => {}
    }
    let reason = text_put::<REASON_BYTES>(reason, InhibitError::EmptyReason)?;
    let author = text_put::<AUTHOR_BYTES>(author, InhibitError::EmptyAuthor)?;
    Ok((reason, author))
}

/// The inhibition of a whole net: no area, no band, no end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct FunctionInhibit {
    pub start_ns: TimeNs,
    /// 0 when the net holds none.
    pub id: u32,
    pub reason: [u8; REASON_BYTES],
    pub author: [u8; AUTHOR_BYTES],
    pub net: NetId,
}
// Budget: one per net, read once per violating track per cycle; time and id (12), two texts (56)
// and the net, padded to the 8-byte alignment.
const _: () = assert!(core::mem::size_of::<FunctionInhibit>() == 72);

pub(super) const FUNCTION_EMPTY: FunctionInhibit = FunctionInhibit {
    start_ns: 0,
    id: 0,
    reason: [0; REASON_BYTES],
    author: [0; AUTHOR_BYTES],
    net: NetId::ConflictAlert,
};

/// The whole-function inhibitions held, at most one per net.
pub fn function_inhibits_slice(t: &InhibitTable) -> impl Iterator<Item = &FunctionInhibit> {
    t.functions.iter().filter(|f| f.id != 0)
}

/// An open-ended inhibition of every alert of `net`, from `now_ns`. The table checks no role: the
/// shell allows it to the facility manager only (JO 7210.3EE 12-6-7a). The net's maximum must be
/// [`NO_DURATION_LIMIT`]; a net holds one ([`InhibitError::FunctionAlreadyInhibited`]).
pub fn function_inhibit_create(
    t: &mut InhibitTable,
    cfg: &InhibitConfig,
    net: NetId,
    text: (&str, &str),
    now_ns: TimeNs,
) -> Result<u32, InhibitError> {
    let checked =
        open_ended_texts(cfg, net, text).and_then(|texts| match t.functions.get(net_index(net)) {
            Some(f) if f.id == 0 => Ok(texts),
            _ => Err(InhibitError::FunctionAlreadyInhibited),
        });
    let (reason, author) = match checked {
        Ok(v) => v,
        Err(e) => {
            t.refused_invalid = t.refused_invalid.saturating_add(1);
            return Err(e);
        }
    };
    if t.events_len >= EVENT_CAP {
        t.refused_event_full = t.refused_event_full.saturating_add(1);
        return Err(InhibitError::EventLogFull);
    }
    let Some(id) = free_id(t) else {
        t.refused_invalid = t.refused_invalid.saturating_add(1);
        return Err(InhibitError::IdsExhausted);
    };
    let Some(slot) = t.functions.get_mut(net_index(net)) else {
        t.refused_invalid = t.refused_invalid.saturating_add(1);
        return Err(InhibitError::FunctionAlreadyInhibited);
    };
    *slot = FunctionInhibit {
        start_ns: now_ns,
        id,
        reason,
        author,
        net,
    };
    t.next_id = id + 1;
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Created,
            subject: Subject::Net(net),
            by: author,
        },
    );
    Ok(id)
}

pub(super) fn function_inhibit_remove(
    t: &mut InhibitTable,
    id: u32,
    by: [u8; AUTHOR_BYTES],
    now_ns: TimeNs,
) -> Result<(), RemoveError> {
    let Some(at) = t.functions.iter().position(|f| f.id == id && id != 0) else {
        return Err(RemoveError::NotFound);
    };
    if t.events_len >= EVENT_CAP {
        return Err(RemoveError::EventLogFull);
    }
    let net = t.functions.get(at).map_or(NetId::ConflictAlert, |f| f.net);
    if let Some(slot) = t.functions.get_mut(at) {
        *slot = FUNCTION_EMPTY;
    }
    log_event(
        t,
        Event {
            time_ns: now_ns,
            id,
            kind: EventKind::Removed,
            subject: Subject::Net(net),
            by,
        },
    );
    Ok(())
}

/// True when an area inhibition never ends by the clock ([`OPEN_END`]).
pub fn is_open_ended(i: &Inhibition) -> bool {
    i.end_ns == OPEN_END
}

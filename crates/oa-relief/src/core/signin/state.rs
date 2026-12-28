//! Who holds each position, as bytes (OA-REG-152). The reader is given the session the run's
//! registry made: the registry's names are not written, and a name read must be one of them.
//! Every type is taken apart with no `..`. Core (pure).

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::{ControllerName, PendingRelief, Preferences, SignInSession, ViewNow};

fn option_encode<T>(enc: &mut Enc, value: Option<T>, one: impl FnOnce(&mut Enc, T)) {
    enc.bool(value.is_some());
    if let Some(value) = value {
        one(enc, value);
    }
}

fn option_decode<'a, T>(
    dec: &mut Dec<'a>,
    one: impl FnOnce(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<Option<T>, CodecError> {
    if dec.bool()? {
        one(dec).map(Some)
    } else {
        Ok(None)
    }
}

/// Appends a controller's scope settings.
pub fn preferences_encode(prefs: Preferences, enc: &mut Enc) {
    let Preferences {
        brightness_pct,
        profile,
        range_nm,
        centre,
    } = prefs;
    option_encode(enc, brightness_pct, Enc::u8);
    option_encode(enc, profile, |e, (pitch, distance)| {
        e.u16(pitch);
        e.u16(distance);
    });
    option_encode(enc, range_nm, Enc::u16);
    option_encode(enc, centre, |e, (lat, lon)| {
        e.i32(lat);
        e.i32(lon);
    });
}

/// The settings [`preferences_encode`] wrote.
pub fn preferences_decode(dec: &mut Dec<'_>) -> Result<Preferences, CodecError> {
    Ok(Preferences {
        brightness_pct: option_decode(dec, Dec::u8)?,
        profile: option_decode(dec, |d| Ok((d.u16()?, d.u16()?)))?,
        range_nm: option_decode(dec, Dec::u16)?,
        centre: option_decode(dec, |d| Ok((d.i32()?, d.i32()?)))?,
    })
}

fn view_encode(enc: &mut Enc, view: ViewNow) {
    let ViewNow {
        lat_e7,
        lon_e7,
        range_nm,
    } = view;
    enc.i32(lat_e7);
    enc.i32(lon_e7);
    enc.f64(range_nm);
}

fn view_decode(dec: &mut Dec<'_>) -> Result<ViewNow, CodecError> {
    Ok(ViewNow {
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        range_nm: dec.f64()?,
    })
}

fn relief_encode(enc: &mut Enc, relief: PendingRelief) {
    let PendingRelief {
        incoming,
        offered_ns,
        brief_sha256,
    } = relief;
    enc.raw(&incoming);
    enc.i64(offered_ns);
    enc.raw(&brief_sha256);
}

fn relief_decode(dec: &mut Dec<'_>) -> Result<PendingRelief, CodecError> {
    Ok(PendingRelief {
        incoming: dec.arr()?,
        offered_ns: dec.i64()?,
        brief_sha256: dec.arr()?,
    })
}

/// Appends the holders, the open reliefs and the position's own settings.
pub fn signin_encode(session: &SignInSession, enc: &mut Enc) {
    let SignInSession {
        sha256,
        names: _,
        positions,
        held,
        pending,
        own,
        own_view,
    } = session;
    enc.raw(sha256);
    enc.usize(*positions);
    for holder in held {
        option_encode(enc, *holder, |e, name: ControllerName| e.raw(&name));
    }
    for relief in pending {
        option_encode(enc, *relief, relief_encode);
    }
    option_encode(enc, *own, |e, prefs| preferences_encode(prefs, e));
    option_encode(enc, *own_view, view_encode);
}

/// Reads into `session`, made from the run's registry, what [`signin_encode`] wrote. After a
/// refusal the session is not to be used.
pub fn signin_decode(session: &mut SignInSession, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    refuse_unless(dec.arr()? == session.sha256, "signin.config")?;
    refuse_unless(dec.usize()? == session.positions, "signin.positions")?;
    let names = &session.names;
    let mut held = session.held.clone();
    for (at, holder) in held.iter_mut().enumerate() {
        *holder = option_decode(dec, |d| d.arr::<8>())?;
        let known = holder.is_none_or(|name| at < session.positions && names.contains(&name));
        refuse_unless(known, "signin.held")?;
    }
    for (at, holder) in held.iter().enumerate() {
        let twice = held.iter().skip(at.saturating_add(1)).any(|b| b == holder);
        refuse_unless(holder.is_none() || !twice, "signin.held")?;
    }
    let mut pending = session.pending.clone();
    for (at, relief) in pending.iter_mut().enumerate() {
        *relief = option_decode(dec, relief_decode)?;
        let known = relief.is_none_or(|r| at < session.positions && names.contains(&r.incoming));
        refuse_unless(known, "signin.pending")?;
    }
    session.held = held;
    session.pending = pending;
    session.own = option_decode(dec, preferences_decode)?;
    session.own_view = option_decode(dec, view_decode)?;
    Ok(())
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;

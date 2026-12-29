//! The session's sectors as bytes (OA-REG-152): the plan, the handoffs remembered and the position
//! this console is. The reader is given the session the run's config made. Every type is taken
//! apart with no `..`.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{flight_key_decode, flight_key_encode};
use oa_sector_plan::{sector_plan_decode, sector_plan_encode, MAX_FLIGHTS, MAX_SECTORS};

use super::legacy::{held_decode, held_encode};
use super::{SectorSession, SectorState, Watch};
use crate::state_column::{column_decode, option_decode, option_encode};

fn watch_decode(dec: &mut Dec<'_>) -> Result<Watch, CodecError> {
    Ok(Watch {
        key: flight_key_decode(dec)?,
        ident: dec.arr()?,
        to: dec.arr()?,
    })
}

/// Appends the sectors.
pub(crate) fn sector_session_encode(session: &SectorSession, enc: &mut Enc) {
    let SectorSession {
        state,
        positions,
        declared: _,
        scope,
        sha256,
        supervisor: _,
        legacy,
    } = session;
    let SectorState {
        plan,
        watch,
        openatca,
    } = state;
    enc.raw(sha256);
    enc.usize(positions.len());
    sector_plan_encode(plan, enc);
    enc.usize(watch.len());
    for Watch { key, ident, to } in watch {
        flight_key_encode(key, enc);
        enc.raw(ident);
        enc.raw(to);
    }
    option_encode(enc, *scope, |e, position| e.raw(&position));
    option_encode(enc, openatca.as_ref(), |e, openatca| {
        e.usize(openatca.len());
        openatca.iter().for_each(|sector| e.raw(sector));
    });
    held_encode(legacy, enc);
}

/// Reads into `session`, made from the run's config, what [`sector_session_encode`] wrote. After a
/// refusal the session is not to be used.
pub(crate) fn sector_session_decode(
    session: &mut SectorSession,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    refuse_unless(dec.arr()? == session.sha256, "sectors.config")?;
    refuse_unless(dec.usize()? == session.positions.len(), "sectors.config")?;
    sector_plan_decode(&mut session.state.plan, dec)?;
    column_decode(
        dec,
        &mut session.state.watch,
        0..=MAX_FLIGHTS,
        "sectors.watch",
        watch_decode,
    )?;
    let scope = option_decode(dec, |d| d.arr::<8>())?;
    let registered = scope.is_none_or(|position| session.positions.contains(&position));
    refuse_unless(registered, "sectors.scope")?;
    session.scope = scope;
    let openatca = option_decode(dec, |d| {
        let mut sectors = Vec::new();
        column_decode(d, &mut sectors, 0..=MAX_SECTORS, "sectors.source", |d| {
            d.arr::<8>()
        })?;
        Ok(sectors)
    })?;
    let ordered = openatca.iter().flatten().is_sorted_by(|a, b| a < b);
    let known = openatca
        .iter()
        .flatten()
        .all(|sector| session.declared.contains(sector));
    refuse_unless(ordered && known, "sectors.source")?;
    session.state.openatca = openatca;
    session.legacy = held_decode(dec)?;
    Ok(())
}

//! What an entry reads of the last frame made: which plan each track is joined to, and the flight a
//! marked emergency ties to it. A session state (OA-REG-156) holds it, so that an entry made before the
//! first cutoff of the session that reads it is answered as by one that never stopped. Shell (B1, B3).

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::{surveillance, RegionalRuntime, RuntimeFrameBuffers};
use crate::emergency_marks::Link;
use crate::flight;
use crate::plan_join::TrackJoin;

pub(crate) mod published;

/// The flight tied to each track of the last frame: its corroborated views, or what a state said of
/// them until the session's own first frame.
fn frame_links(buffers: &RuntimeFrameBuffers) -> impl Iterator<Item = Link> + '_ {
    let made = buffers.current.iter().filter_map(|row| {
        let view = buffers.corroborated.get(usize::try_from(row.view?).ok()?)?;
        Some(Link {
            key: row.address,
            gufi: view.gufi,
            callsign: view.callsign,
        })
    });
    made.chain(buffers.read_links.iter().copied())
}

/// The flight tied to each track a mark or the command can be about, into the room the session
/// keeps for them: the corroborated views the nets read, and where the frame shows no
/// surveillance, what the flight table and the tracker say.
pub(super) fn mark_links(runtime: &mut RegionalRuntime, also: Option<u32>) -> Vec<Link> {
    let mut links = surveillance::surveillance_take_mark_links(&mut runtime.surveillance);
    links.clear();
    let marks = surveillance::surveillance_emergency_marks(&runtime.surveillance);
    if surveillance::surveillance_unshown(&runtime.surveillance) {
        flight::flight_mark_links(
            &runtime.flights,
            runtime.centre,
            &surveillance::surveillance_tags(&runtime.surveillance),
            &|key, gufi| {
                (marks.wants(key, also) || marks.of_flight(gufi))
                    .then(|| surveillance::surveillance_held_callsign(&runtime.surveillance, key))
                    .flatten()
            },
            &mut links,
        );
    } else if let Some(buffers) = runtime.frame_buffers.as_ref() {
        links.extend(
            frame_links(buffers)
                .filter(|link| marks.wants(link.key, also) || marks.of_flight(link.gufi)),
        );
    }
    links
}

/// Appends the joins and the flights of the last frame; `false` alone before the first.
pub(crate) fn read_frame_encode(
    runtime: &RegionalRuntime,
    enc: &mut Enc,
) -> Result<(), &'static str> {
    let Some(buffers) = runtime.frame_buffers.as_ref() else {
        enc.bool(false);
        return Ok(());
    };
    enc.bool(true);
    let rows = buffers.join.rows();
    enc.u32(u32::try_from(rows.len()).map_err(|_| "join rows")?);
    for row in rows {
        enc.u32(row.key);
        enc.u32(row.by_address);
        enc.u32(row.by_code);
        enc.u8(row.address_claims);
    }
    let count = frame_links(buffers).count();
    enc.u32(u32::try_from(count).map_err(|_| "frame flights")?);
    for link in frame_links(buffers) {
        enc.u32(link.key);
        enc.raw(&link.gufi.to_le_bytes());
        enc.raw(&link.callsign);
    }
    Ok(())
}

/// A count of at most one for each track the session has room for.
fn tracks(dec: &mut Dec<'_>, most: usize) -> Result<usize, CodecError> {
    let count = usize::try_from(dec.u32()?).unwrap_or(usize::MAX);
    refuse_unless(count <= most, "more rows than tracks")?;
    Ok(count)
}

/// Reads what [`read_frame_encode`] wrote into a runtime that has made no frame.
pub(crate) fn read_frame_decode(
    runtime: &mut RegionalRuntime,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    if !dec.bool()? {
        return Ok(());
    }
    let most = runtime.profile.surveillance.max_tracks;
    let mut buffers = Box::new(RuntimeFrameBuffers::new(&runtime.profile, &runtime.model));
    let rows = buffers.join.rows_mut();
    for _ in 0..tracks(dec, most)? {
        let row = TrackJoin {
            key: dec.u32()?,
            by_address: dec.u32()?,
            by_code: dec.u32()?,
            address_claims: dec.u8()?,
        };
        // They are searched by key.
        let ordered = rows.last().is_none_or(|last| last.key < row.key);
        refuse_unless(ordered, "join rows out of order")?;
        rows.push(row);
    }
    for _ in 0..tracks(dec, most)? {
        let key = dec.u32()?;
        let gufi = dec.rest(16)?.try_into().map(u128::from_le_bytes);
        let callsign = dec.rest(8)?.try_into();
        let (Ok(gufi), Ok(callsign)) = (gufi, callsign) else {
            return refuse_unless(false, "a flight's names");
        };
        buffers.read_links.push(Link {
            key,
            gufi,
            callsign,
        });
    }
    runtime.frame_buffers = Some(buffers);
    Ok(())
}

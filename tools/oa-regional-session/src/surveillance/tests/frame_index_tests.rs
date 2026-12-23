//! The frame's address index: the sorted, reused vectors that replaced the maps and sets the
//! frame built each time (OA-REG-081). Every refusal and every order is the maps' own.
use super::*;

fn output_of(rows: &[(i64, u32)]) -> TrackOutput {
    let mut out = output_new(rows.len());
    for &(time, address) in rows {
        out.t_ns.push(time);
        out.addr.push(address);
        out.flags.push(O_TICK);
    }
    out
}

fn index(
    rows: &[(i64, u32)],
    max_tracks: usize,
    hidden: &[u32],
) -> Result<(Vec<(u32, usize)>, u32), String> {
    let mut latest = Vec::with_capacity(max_tracks);
    let left_out = index_current_rows(&mut latest, &output_of(rows), 5, max_tracks, |address| {
        hidden.contains(&address)
    })?;
    assert_eq!(left_out.ended, 0);
    Ok((latest, left_out.replaced))
}

// Derivation: the rows at time 5 are address 30 at index 0, 10 at 2, 20 at 3, 30 at 4 and 10 at 5;
// index 1 is another tick. Address 30 is seen twice (indices 0 and 4) and 10 twice (2 and 5), the
// later row of each survives, and two rows were replaced.
const ROWS: [(i64, u32); 6] = [(5, 30), (4, 10), (5, 10), (5, 20), (5, 30), (5, 10)];

// REQ: OA-REG-081
#[test]
fn the_newest_row_of_each_address_is_kept_in_ascending_address_order() {
    assert_eq!(
        index(&ROWS, 12, &[]).expect("rows"),
        (vec![(10, 5), (20, 3), (30, 4)], 2)
    );
    assert_eq!(index(&[], 12, &[]).expect("none"), (vec![], 0));
    assert_eq!(index(&[(4, 1)], 12, &[]).expect("other tick"), (vec![], 0));
}

// REQ: OA-REG-081
#[test]
fn a_hidden_address_has_no_row() {
    assert_eq!(
        index(&ROWS, 12, &[20]).expect("rows"),
        (vec![(10, 5), (30, 4)], 2)
    );
}

// REQ: OA-REG-081
#[test]
fn the_capacity_is_the_number_of_addresses_not_of_rows() {
    // Five rows of three addresses at a capacity of three: more rows than the capacity, so the
    // map walk decides, and it gives the same rows and the same count.
    assert_eq!(
        index(&ROWS, 3, &[]).expect("three addresses fit"),
        (vec![(10, 5), (20, 3), (30, 4)], 2)
    );
    // Three addresses over a capacity of two.
    assert_eq!(
        index(&ROWS, 2, &[]).expect_err("one address too many"),
        "current track capacity exhausted"
    );
    // Exactly three rows of three addresses, with and without room to spare.
    let three = [(5, 9), (5, 7), (5, 8)];
    assert_eq!(
        index(&three, 3, &[]).expect("fits"),
        (vec![(7, 1), (8, 2), (9, 0)], 0)
    );
    assert_eq!(
        index(&three, 2, &[]).expect_err("over"),
        "current track capacity exhausted"
    );
    assert_eq!(
        index(&three, 0, &[]).expect_err("no room"),
        "current track capacity exhausted"
    );
}

// Derivation: at time 5 the updates of addresses 10 (twice), 20 and 30 are rows 0 to 3 and the tick
// has 10, 30 and 40 at rows 4 to 6. The frame has the tick's rows alone; three updates were
// replaced and that of 20, whose track is no longer there, is counted apart. It takes no place in
// a table with room for the tick's three tracks, on the map walk as in the vector.
// REQ: OA-REG-135
#[test]
fn only_the_rows_of_the_tick_are_the_frame_and_an_update_without_one_is_counted_apart() {
    let mut out = output_of(&[
        (5, 10),
        (5, 20),
        (5, 10),
        (5, 30),
        (5, 10),
        (5, 30),
        (5, 40),
    ]);
    out.flags[..4].fill(O_HAS_ALT);
    for max_tracks in [3, 4, 7, 12] {
        let mut latest = Vec::with_capacity(max_tracks);
        let left_out = index_current_rows(&mut latest, &out, 5, max_tracks, |_| false);
        assert_eq!(latest, [(10, 4), (30, 5), (40, 6)], "room {max_tracks}");
        assert_eq!(
            left_out,
            Ok(RowsLeftOut {
                replaced: 3,
                ended: 1
            }),
            "room {max_tracks}"
        );
    }
    // Two updates of one ended track are one replaced and one ended, either way.
    let mut out = output_of(&[(5, 20), (5, 20), (5, 10)]);
    out.flags[..2].fill(0);
    for max_tracks in [1, 3] {
        let mut latest = Vec::new();
        let left_out = index_current_rows(&mut latest, &out, 5, max_tracks, |_| false);
        assert_eq!(latest, [(10, 2)]);
        assert_eq!(
            left_out,
            Ok(RowsLeftOut {
                replaced: 1,
                ended: 1
            })
        );
    }
}

// REQ: OA-REG-081
#[test]
fn a_short_address_column_is_refused_as_it_was() {
    let mut out = output_of(&[(5, 1), (5, 2)]);
    out.t_ns.push(5);
    for max_tracks in [1, 2, 3, 12] {
        let mut latest = Vec::new();
        let refused = index_current_rows(&mut latest, &out, 5, max_tracks, |_| false);
        // With room for fewer addresses than the rows before the short one, the capacity is
        // what ends the scan first.
        let text = if max_tracks < 2 {
            "current track capacity exhausted"
        } else {
            "inconsistent tracker output columns"
        };
        assert_eq!(refused.expect_err("refused"), text);
    }
}

// REQ: OA-REG-081
#[test]
fn live_tracks_are_ascending_and_a_repeated_address_keeps_its_later_entry() {
    let mut live = Vec::new();
    index_live_tracks(
        &mut live,
        [(9, 90), (3, 30), (9, 91), (5, 50)].into_iter(),
        3,
    )
    .expect("three addresses fit");
    let seen: Vec<(u32, i64)> = live.iter().map(|r| (r.address, r.newest_ns)).collect();
    assert_eq!(seen, vec![(3, 30), (5, 50), (9, 91)]);
    live.clear();
    assert_eq!(
        index_live_tracks(&mut live, [(9, 90), (3, 30), (5, 50)].into_iter(), 2)
            .expect_err("three over two"),
        "tracker live identity budget exceeded"
    );
}

// REQ: OA-REG-081
#[test]
fn only_one_track_past_the_capacity_is_read() {
    let read = std::cell::Cell::new(0u32);
    let mut live = Vec::new();
    let source = (0..100u32).map(|address| {
        read.set(read.get() + 1);
        (address, 0_i64)
    });
    assert!(index_live_tracks(&mut live, source, 3).is_err());
    assert_eq!(read.get(), 4);
}

// REQ: OA-REG-081
#[test]
fn the_index_and_the_address_lists_keep_their_room_from_frame_to_frame() {
    let mut s = new_surveillance();
    let mut places = Vec::new();
    for frame in 1..=3_i64 {
        let time = frame * SECOND_NS;
        surveillance_begin(&mut s, time).expect("begin");
        for (n, address) in [0x30_u32, 0x10, 0x20].into_iter().enumerate() {
            surveillance_event(
                &mut s,
                &position(time, time, address, frame as u64 * 10 + n as u64),
            )
            .expect("event");
        }
        let frame = surveillance_finish(&mut s, None).expect("frame");
        // The rows the caller is handed are sized to the frame, not to the profile.
        assert_eq!(frame.tracks.capacity(), frame.tracks.len());
        assert_eq!(frame.flags.capacity(), frame.flags.len());
        let index = s.frame_index.as_ref().expect("index kept");
        let scratch = s.frame_scratch.as_ref().expect("scratch kept");
        assert!(index.latest.capacity() >= s.profile.max_tracks);
        assert!(index.live.capacity() > s.profile.max_tracks);
        assert!(scratch.live_now.capacity() >= s.profile.max_tracks);
        assert!(scratch.live_without_row.capacity() >= s.profile.max_tracks);
        places.push((
            index.latest.as_ptr(),
            index.live.as_ptr(),
            scratch.live_now.as_ptr(),
            scratch.live_without_row.as_ptr(),
        ));
    }
    assert_eq!(places[0], places[1]);
    assert_eq!(places[1], places[2]);
}

// REQ: OA-REG-081
#[test]
fn of_many_repeated_addresses_the_later_entry_of_each_is_kept() {
    // Derivation: 40 addresses, each given twice, the second time with the time 1,000 more; the
    // order is scrambled by a fixed step (a multiple of 7 modulo 80 covers every slot once).
    let entries: Vec<(u32, i64)> = (0..80_u32)
        .map(|n| {
            let slot = (n * 7) % 80;
            (slot % 40, i64::from(slot / 40) * 1_000)
        })
        .collect();
    let mut live = Vec::new();
    index_live_tracks(&mut live, entries.iter().copied(), 80).expect("forty addresses fit");
    assert_eq!(live.len(), 40);
    for (n, row) in live.iter().enumerate() {
        assert_eq!(row.address, n as u32);
        // The entry that came last in `entries` for this address.
        let last = entries
            .iter()
            .rev()
            .find(|(address, _)| *address == row.address)
            .expect("address given");
        assert_eq!(row.newest_ns, last.1);
    }
}

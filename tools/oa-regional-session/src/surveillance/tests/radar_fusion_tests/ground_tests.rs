//! Ground reports with radar (OA-REG-098, OA-TRK-454).
use super::*;

/// A ground report of [`ADDRESS`] in `second`.
fn ground(second: i64) -> NormalizedEvent {
    let mut event = adsb_event(second, ADDRESS, at(second as f64, 0.0, 0.0), 0);
    event.kind = EventKind::Ground;
    event.identity.flight_gufi = 0;
    event
}

/// Seconds 1 to `seconds` of an aircraft that flies to second 8 and from 9 on says every 5 s that it is
/// on the ground, with the radar rows of `rows`; the longitude and speed of its row in each frame.
fn landed(seconds: i64, rows: &[RadarRow]) -> Vec<(f64, f64)> {
    let mut s = radar_session(false);
    let mut next = 0;
    let mut seen = Vec::new();
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).unwrap();
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[next..end]);
        next = end;
        if second <= 8 {
            let place = at(second as f64, 0.0, 0.0);
            let event = adsb_event(second, ADDRESS, place, (SPEED_MPS * 1000.0) as i32);
            surveillance_event(&mut s, &event).unwrap();
        } else if second % 5 == 4 {
            surveillance_event(&mut s, &ground(second)).unwrap();
        }
        let frame = surveillance_finish(&mut s, None).unwrap();
        if let Some(track) = frame.tracks.iter().find(|t| t.address == ADDRESS) {
            let speed = f64::from(track.east_mmps).hypot(f64::from(track.north_mmps)) / 1000.0;
            seen.push((f64::from(track.lon_e7) / 1e7, speed));
        }
    }
    seen
}

// REQ: OA-TRK-454, OA-REG-098
#[test]
fn with_radar_a_track_whose_address_reports_on_the_ground_is_held_where_it_is() {
    let seen = landed(20, &[]);
    let held = seen[seen.len() - 12..].to_vec();
    let stop = at(9.0, 0.0, 0.0).1;
    for (lon, speed) in &held {
        // 100 m, half of what it flies in a second.
        assert!((lon - stop).abs() < DEG_LON_PER_S / 2.0, "{lon} {stop}");
        assert!(*speed < 1.0, "{speed}");
    }
    assert!(seen[seen.len() - 13].1 > 100.0, "{seen:?}");
}

/// A plot that has a held track filtered again or moves it does not set it going: the radar goes on
/// seeing the aircraft where it stopped, and one plot of its last second in the air is late.
// REQ: OA-TRK-454, OA-REG-098
#[test]
fn with_radar_a_plot_does_not_set_a_held_track_going() {
    let sites = sites();
    let stop = at(9.0, 0.0, 0.0);
    let mut rows = Vec::new();
    for second in [2, 5, 12, 17] {
        let place = at(f64::from(second).min(9.0), 0.0, 0.0);
        rows.push(plot_row_at(
            &sites,
            0,
            i64::from(second) * SECOND_NS,
            place,
            None,
            400,
        ));
    }
    let mut late = plot_row_at(&sites, 1, 7 * SECOND_NS, at(7.0, 0.0, 0.0), None, 400);
    late.receipt_ns = 13 * SECOND_NS;
    rows.push(late);
    rows.sort_by_key(|row| row.receipt_ns);
    let seen = landed(20, &rows);
    for (lon, speed) in &seen[seen.len() - 12..] {
        assert!((lon - stop.1).abs() < DEG_LON_PER_S / 2.0, "{lon}");
        assert!(*speed < 1.0, "{speed}");
    }
}

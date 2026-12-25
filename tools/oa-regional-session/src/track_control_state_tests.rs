//! The bounds and the order of the track entries' bytes (OA-REG-155).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

type Spoil = fn(&mut TrackControl);

fn mark(address: u32) -> Mark {
    Mark {
        address,
        bits: SUSPENDED,
        gufi: 1,
        plan_address: 0,
        plan_code: 0,
    }
}

fn start() -> StartPoint {
    StartPoint {
        lat_e7: 0,
        lon_e7: 0,
        until_ns: 1,
    }
}

fn tag(key: u32) -> ManualTag {
    ManualTag { key, gufi: 1 }
}

fn tag_point() -> TagPoint {
    TagPoint {
        gufi: 1,
        lat_e7: 0,
        lon_e7: 0,
        until_ns: 1,
    }
}

fn release(gufi: u128) -> Release {
    Release {
        gufi,
        address: 1,
        unit: 1,
        time_ns: 1,
        state: ReleaseState::HoldForRelease,
        delay_min: 5,
        release_at_ns: 0,
        void_at_ns: 0,
    }
}

fn coast(gufi: u128) -> CoastTrack {
    CoastTrack {
        gufi,
        address: 1,
        callsign: *b"UAL1\0\0\0\0",
        lat_e7: 0,
        lon_e7: 0,
        report_ns: 1,
        speed_kt: 400,
        unit: 1,
    }
}

fn coast_point() -> CoastPoint {
    CoastPoint {
        callsign: *b"UAL1\0\0\0\0",
        lat_e7: 0,
        lon_e7: 0,
        age_s: 1,
        speed_kt: 400,
        at_route_end: true,
    }
}

fn read(control: &TrackControl) -> Result<TrackControl, CodecError> {
    let mut enc = Enc::new();
    track_control_encode(control, &mut enc);
    let mut into = TrackControl::default();
    let mut dec = Dec::new(&enc.bytes);
    track_control_decode(&mut into, &mut dec)?;
    dec.finish()?;
    Ok(into)
}

// Every table at its bound is written and read back; one row more is named by the writer's check,
// and by the reader that is given it.
// REQ: OA-REG-155
#[test]
fn each_table_over_its_bound_is_refused_by_name() {
    let full = TrackControl {
        marks: (0..128).map(mark).collect(),
        points: vec![start(); MAX_START_POINTS],
        tags: (0..128).map(tag).collect(),
        tag_points: vec![tag_point(); MAX_TAG_POINTS],
        releases: (0..64).map(release).collect(),
        coasts: (0..16).map(coast).collect(),
        coast_points: vec![coast_point(); MAX_COASTS],
        ..TrackControl::default()
    };
    assert_eq!(track_control_over(&full), None);
    let back = read(&full).unwrap();
    assert_eq!(format!("{back:?}"), format!("{full:?}"));
    let cases: [(&str, Spoil); 7] = [
        ("control.marks", |c| c.marks.push(mark(128))),
        ("control.start_points", |c| c.points.push(start())),
        ("control.tags", |c| c.tags.push(tag(128))),
        ("control.tag_points", |c| c.tag_points.push(tag_point())),
        ("control.releases", |c| c.releases.push(release(64))),
        ("control.coasts", |c| c.coasts.push(coast(16))),
        ("control.coast_points", |c| {
            c.coast_points.push(coast_point())
        }),
    ];
    for (name, spoil) in cases {
        let mut over = full.clone();
        spoil(&mut over);
        assert_eq!(track_control_over(&over), Some(name), "{name}");
        assert_eq!(
            read(&over).err(),
            Some(CodecError::BadValue(name)),
            "{name}"
        );
    }
    let acquired = TrackControl {
        acquired: std::sync::Arc::new(vec![1]),
        ..TrackControl::default()
    };
    assert_eq!(track_control_over(&acquired), Some("control.acquired"));
    assert_eq!(
        read(&acquired).err(),
        Some(CodecError::BadValue("control.acquired"))
    );
}

// A table out of the order its search needs, a mark of nothing and a flight held twice are refused.
// REQ: OA-REG-155
#[test]
fn a_table_out_of_order_is_refused_by_name() {
    let cases: [(&str, Spoil); 6] = [
        ("control.marks", |c| c.marks = vec![mark(2), mark(1)]),
        ("control.marks", |c| {
            c.marks = vec![Mark { bits: 0, ..mark(1) }];
        }),
        ("control.marks", |c| {
            c.marks = vec![Mark { bits: 8, ..mark(1) }];
        }),
        ("control.tags", |c| c.tags = vec![tag(1), tag(1)]),
        ("control.releases", |c| {
            c.releases = vec![release(1), release(1)];
        }),
        ("control.coasts", |c| c.coasts = vec![coast(1), coast(1)]),
    ];
    for (name, spoil) in cases {
        let mut control = TrackControl::default();
        spoil(&mut control);
        assert_eq!(
            read(&control).err(),
            Some(CodecError::BadValue(name)),
            "{name}"
        );
    }
}

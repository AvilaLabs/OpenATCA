//! The scenarios of the kit, recorded from the session (`docs/interface/vectors/kit/`).
//!
//! Each scenario starts from the frames of the session's synthetic dense scene (14 aircraft near
//! the terminal cluster, the scale test's own load and adaptation: no FAA data) and sets the
//! alerts, statuses and entry results it exercises, the way the engine would publish them. The
//! header's build id and adaptation are fixed, so the bytes depend on the session's output and not
//! on the commit that built it. [`record`] returns every file; the `oa-display-kit-record` program
//! writes them or checks that the committed ones are the same.

use oa_display::core::interaction::TargetView;
use oa_display_interface as dif;
use oa_display_interface::{AlertRecord, EntryResult, PresentationFrame, StatusRecord};
use oa_regional_session::alert_control::{
    AlertControlAudit, AlertControlCommand, AlertControlRequest,
};
use oa_regional_session::aural_events::AuralBook;
use oa_regional_session::emergency_marks::{Detail, DetailText, TypeName};
use oa_regional_session::input::{EventKind, NormalizedEvent};
use oa_regional_session::parse_event_line;
use oa_regional_session::radar_input::{parse_sites, RadarSites, SensorFeed, SITES_HEADER};
use oa_regional_session::runtime::{
    message_numbers, regional_alert_control, regional_clock_tick, regional_inject_tracker_failure,
    regional_select, regional_set_radar, regional_step, RegionalRuntime,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use std::sync::atomic::{AtomicU32, Ordering};

mod crowded;
mod sector_list;

/// The seed and size of the synthetic scene.
const SEED: u64 = 20_261_216;
const AIRCRAFT: usize = 14;
/// The seconds of the scene the frames are taken from.
const FIRST_SECOND: u32 = 6;
const SECONDS: u32 = 6;

/// The files of the directory: name and text.
pub type Files = Vec<(String, String)>;

/// The frames of the scene, one for each second from [`FIRST_SECOND`].
fn scene() -> Result<Vec<PresentationFrame>, String> {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: AIRCRAFT,
        variant: LoadVariant::Dense,
    });
    let mut runtime = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)?;
    let mut frames = Vec::new();
    for second in 1..FIRST_SECOND + SECONDS {
        regional_step(&mut runtime, &load.batch(second)?)?;
        if second >= FIRST_SECOND {
            frames.push(
                runtime
                    .presentation_frame()
                    .ok_or("the session published no frame")?
                    .clone(),
            );
        }
    }
    Ok(frames)
}

fn msg(text: &str) -> u16 {
    message_numbers(&[text]).first().copied().unwrap_or(0)
}

fn text(s: &str) -> dif::Text {
    dif::Text::from_str_clipped(s).0
}

/// Builds the frames of one scenario from the scene's.
struct Builder {
    scene: Vec<PresentationFrame>,
    /// The number of the next frame, over all the scenarios.
    sequence: u64,
    /// The aircraft of the scene, by address.
    keys: Vec<u32>,
}

impl Builder {
    /// The scene's frame of `second` with no alert, no status and no entry result, and the picture
    /// facts the display needs to draw the nets.
    fn base(&mut self, second: usize) -> Result<PresentationFrame, String> {
        let mut frame = self
            .scene
            .get(second)
            .ok_or("the scene has no such second")?
            .clone();
        frame.alerts.clear();
        frame.aural.clear();
        frame.statuses.clear();
        frame.entries.clear();
        frame.header.build_id = oa_sha256::sha256(b"openatca display kit scenarios 1");
        frame.header.adaptation = oa_sha256::sha256(b"synthetic scale adaptation");
        self.sequence += 1;
        frame.header.sequence = self.sequence;
        let facts = frame.facts.get_or_insert_with(Default::default);
        facts.flags |= dif::FACT_TERRAIN;
        Ok(frame)
    }

    /// A frame the session published as it stands, with the header and the picture facts the
    /// scenarios share: the statuses and alerts are the session's own.
    fn adopt(&mut self, mut frame: PresentationFrame) -> PresentationFrame {
        frame.header.build_id = oa_sha256::sha256(b"openatca display kit scenarios 1");
        frame.header.adaptation = oa_sha256::sha256(b"synthetic scale adaptation");
        self.sequence += 1;
        frame.header.sequence = self.sequence;
        let facts = frame.facts.get_or_insert_with(Default::default);
        facts.flags |= dif::FACT_TERRAIN;
        frame
    }

    fn key(&self, at: usize) -> Result<u32, String> {
        self.keys
            .get(at)
            .copied()
            .ok_or_else(|| "the scene has too few aircraft".to_owned())
    }
}

fn alert(net: u8, key_a: u32, key_b: u32, grade: u8, rank: u16, margin: i32) -> AlertRecord {
    AlertRecord {
        net,
        key_a,
        key_b,
        start_ns: 0,
        grade,
        flags: dif::FLAG_REQUIRED,
        rank,
        mark_a: key_a,
        mark_b: key_b,
        margin,
        ..AlertRecord::default()
    }
}

/// A conflict pair as the engine writes it: the grade word and the two identities.
fn conflict_pair(a: u32, b: u32, grade: u8, rank: u16, tenths: i32) -> AlertRecord {
    let word = match grade {
        dif::GRADE_WARNING => "WARN",
        2 => "CAUT",
        _ => "ADV",
    };
    let row = format!("{word} {a:06X}/{b:06X}");
    AlertRecord {
        msg: msg(&row),
        text: text(&row),
        ..alert(dif::NET_CONFLICT_ALERT, a, b, grade, rank, tenths)
    }
}

fn terrain_alert(aircraft: u32, state: u8, rank: u16, feet: i32) -> AlertRecord {
    let word = if state == dif::MARK_CAUTION {
        "CAUTION"
    } else {
        "WARNING"
    };
    let row = format!("{aircraft:06X} {word}");
    AlertRecord {
        state,
        msg: msg(&row),
        text: text(&row),
        ..alert(dif::NET_TERRAIN, aircraft, 0, 0, rank, feet)
    }
}

fn status(frame: &mut PresentationFrame, kind: u8, subject: u8, words: &str) {
    let rank = u16::try_from(frame.statuses.len()).unwrap_or(u16::MAX);
    frame.statuses.push(StatusRecord {
        rank,
        kind,
        subject,
        // The count of tracks not eligible for reduced separation states a number and no failure.
        flags: if kind == dif::STATUS_ISR {
            0
        } else {
            dif::FLAG_REQUIRED
        },
        next_step: u8::from(words.contains("REPORT TO TECHNICIAN")),
        msg: msg(words),
        text: text(words),
    });
}

fn entry(frame: &mut PresentationFrame, state: u8, words: &str) {
    frame.entries.push(EntryResult {
        entry_seq: 0,
        channel: dif::ENTRY_CHANNEL_CONSOLE,
        state,
        next_step: 0,
        msg: msg(words),
        text: text(words),
    });
}

fn encode(frame: &PresentationFrame) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    dif::encode(frame, &mut bytes).map_err(|e| format!("{e:?}"))?;
    Ok(bytes)
}

/// `bytes` of a frame with one more section of the unknown tag `tag`, required or not, written as
/// a later version would (an empty body), with the length, the count and the digest set again.
fn with_unknown_section(bytes: &[u8], tag: u16, required: bool) -> Result<Vec<u8>, String> {
    let mut out = bytes.to_vec();
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&u16::from(required).to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let len = u32::try_from(out.len()).map_err(|_| "frame too long")?;
    let sections = out
        .get(12..16)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_le_bytes)
        .ok_or("not a frame")?;
    let patch = |out: &mut Vec<u8>, at: usize, with: &[u8]| -> Result<(), String> {
        out.get_mut(at..at + with.len())
            .ok_or("not a frame")?
            .copy_from_slice(with);
        Ok(())
    };
    patch(&mut out, 8, &len.to_le_bytes())?;
    patch(&mut out, 12, &(sections + 1).to_le_bytes())?;
    patch(&mut out, 96, &[0; 32])?;
    let digest = dif::frame_digest(&out).ok_or("not a frame")?;
    patch(&mut out, 96, &digest)?;
    Ok(out)
}

/// 32 bytes to a line, as the other vectors are written.
fn hex(bytes: &[u8]) -> String {
    bytes
        .chunks(32)
        .map(|line| line.iter().map(|b| format!("{b:02x}")).collect::<String>() + "\n")
        .collect()
}

/// One scenario being written: its manifest and its frame files.
struct Writer {
    name: &'static str,
    manifest: String,
    files: Files,
    frames: usize,
    /// The sounds of the scenario so far: the events of each frame are the session's own decision
    /// from its alerts and tracks, as the engine publishes them.
    sounds: AuralBook,
}

impl Writer {
    fn new(name: &'static str, exercises: &str) -> Self {
        Self {
            name,
            manifest: format!(
                "# Recorded by `cargo run -p oa-display-kit-reference --bin oa-display-kit-record`; do not edit.\nname: {name}\nexercises: {exercises}\n"
            ),
            files: Vec::new(),
            frames: 0,
            sounds: AuralBook::new(),
        }
    }

    /// The bytes of `frame` with the aural events the session would publish for its alerts and
    /// tracks, after the frames of the scenario before it.
    fn publish(&mut self, frame: &PresentationFrame) -> Result<Vec<u8>, String> {
        let mut frame = frame.clone();
        let (alerts, tracks) = (&frame.alerts, &frame.tracks);
        let mut events = Vec::new();
        self.sounds.update(
            (frame.header.engine_time_ns, 0),
            alerts,
            tracks,
            &mut events,
        );
        frame.aural = events;
        encode(&frame)
    }

    /// Adds a frame step; `flags` are the manifest's words after the file name.
    fn frame(&mut self, bytes: &[u8], flags: &str) {
        self.frames += 1;
        let file = format!("{}_{}.hex", self.name, self.frames);
        self.manifest.push_str(&format!(
            "frame: {file}{}{flags}\n",
            if flags.is_empty() { "" } else { " " }
        ));
        self.files.push((file, hex(bytes)));
    }

    fn line(&mut self, line: &str) {
        self.manifest.push_str(line);
        self.manifest.push('\n');
    }

    fn finish(self) -> Files {
        let mut files = self.files;
        files.push((format!("{}.scenario", self.name), self.manifest));
        files
    }
}

/// The failure statuses of the interface, in the groups a display can draw at once: a banner has
/// room for its lines, the track-loss row for its words.
const STATUS_GROUPS: &[&[(u8, u8, &str)]] = &[
    &[
        (
            dif::STATUS_FROZEN,
            0,
            "PICTURE FROZEN, NO TRACK UPDATE - REPORT TO TECHNICIAN",
        ),
        (
            dif::STATUS_TIME_INCONSISTENT,
            0,
            "PICTURE TIME INCONSISTENT - REPORT TO TECHNICIAN",
        ),
        (
            dif::STATUS_RECORD_INCOMPLETE,
            0,
            "SAFETY RECORD INCOMPLETE - REPORT TO TECHNICIAN: 2 ALERT ENDS",
        ),
        (dif::STATUS_NET, 0, "CA UNAVAILABLE: INPUT DEGRADED"),
        (
            dif::STATUS_NET_ALSO,
            0,
            "MSAW UNAVAILABLE: TERRAIN NOT LOADED",
        ),
        (
            dif::STATUS_PROBE_DEGRADED,
            0,
            "PROBE DEGRADED - REPORT TO TECHNICIAN: 3 PAIRS NOT EVALUATED",
        ),
        (dif::STATUS_PROBE_SUA, 0, "PROBE: SUA"),
    ],
    &[
        (
            dif::STATUS_FEED,
            1,
            "FEED RADAR1 HEALTH INCONSISTENT - REPORT TO TECHNICIAN",
        ),
        (
            dif::STATUS_FLIGHT_DATA_LOST,
            1,
            "FEED FLIGHT LOST - REPORT TO TECHNICIAN, AGE 5.0",
        ),
        (dif::STATUS_SURVEILLANCE_LOST, 0, "SURVEILLANCE LOST"),
        (
            dif::STATUS_NOT_PROVIDED,
            2,
            "NOT PROVIDED - REPORT TO TECHNICIAN: MSAW",
        ),
        (dif::STATUS_ISR, 0, "ISR 3"),
    ],
    &[(dif::STATUS_MODE, 0, "MODE FLIGHT DATA ONLY | FUSION OFF")],
    &[
        (dif::STATUS_LOG_STOPPED, 0, "INPUT LOG STOPPED 4"),
        (dif::STATUS_LOG_BEHIND, 0, "INPUT LOG BEHIND 12 S"),
        (
            dif::STATUS_ALERT_END_NOT_AUDITED,
            0,
            "ALERT END NOT AUDITED 2",
        ),
        (
            dif::STATUS_POINTOUT_NOT_RECORDED,
            0,
            "PO END NOT RECORDED 1",
        ),
        (dif::STATUS_CAPACITY, 2, "12 TRACKS NOT SHOWN"),
    ],
    &[
        (
            dif::STATUS_DISPLAY_NOT_PRESENTING,
            0,
            "DISPLAY NOT PRESENTING - REPORT TO TECHNICIAN",
        ),
        (
            dif::STATUS_REQUIRED_NOT_PRESENTED,
            0,
            "REQUIRED NOT PRESENTED 3 (NOT DRAWN 3) - REPORT TO TECHNICIAN",
        ),
    ],
];

fn quiet(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "quiet",
        "frames with traffic and no alert, no status and no entry result: no required item, so the report names none",
    );
    for second in 0..2 {
        let frame = b.base(second)?;
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn conflict_mixed(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "conflict_mixed",
        "twelve conflict alerts at mixed grades, four past the eight rows of the list: the pairs the list has no row for are below the warning grade, so the display may report them list full",
    );
    let (a, c, d, e) = (b.key(0)?, b.key(1)?, b.key(2)?, b.key(3)?);
    for second in 0..2usize {
        let mut frame = b.base(second)?;
        // Grade first, then the sooner time to loss: two warnings, four cautions, six advisories.
        // The pairs of the aircraft in the scene have a connector; the others name aircraft that
        // are not in the frame and so have a place in the list only.
        let grades = [3u8, 3, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1];
        for (rank, grade) in grades.into_iter().enumerate() {
            let at = u32::try_from(rank).map_err(|_| "rank")?;
            let tenths = i32::try_from(rank).map_err(|_| "rank")? * 40
                + 300
                + i32::try_from(second).map_err(|_| "second")? * 10;
            let (x, y) = match rank {
                // A warning, and the advisory past the rows, on aircraft the picture has.
                1 => (a, c),
                10 => (d, e),
                _ => (0xA1_0000 + at, 0xA2_0000 + at),
            };
            frame.alerts.push(conflict_pair(
                x,
                y,
                grade,
                u16::try_from(rank).map_err(|_| "rank")?,
                tenths,
            ));
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn mode_c_intruder(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "mode_c_intruder",
        "mode C intruder pairs after a conflict pair: each has a connector tagged MCI and a row in the conflict list after the pairs",
    );
    for second in 0..2usize {
        let mut frame = b.base(second)?;
        frame.alerts.push(conflict_pair(
            b.key(0)?,
            b.key(1)?,
            2,
            0,
            420 - 10 * second as i32,
        ));
        for (rank, pair) in [(2usize, 3usize), (4, 5), (3, 5)].into_iter().enumerate() {
            let mut a = alert(
                dif::NET_MODE_C_INTRUDER,
                b.key(pair.0)?,
                b.key(pair.1)?,
                0,
                u16::try_from(rank).map_err(|_| "rank")?,
                1_500 + 100 * i32::try_from(rank).map_err(|_| "rank")?,
            );
            a.start_ns = frame.header.engine_time_ns;
            frame.alerts.push(a);
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn terrain(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "terrain",
        "terrain alerts of two warnings and a caution on aircraft the picture has: each is a row of the terrain list or a marker on the map, the warnings first",
    );
    for second in 0..2usize {
        let mut frame = b.base(second)?;
        for (rank, (key, state)) in [
            (b.key(2)?, dif::MARK_WARNING),
            (b.key(0)?, dif::MARK_WARNING),
            (b.key(1)?, dif::MARK_CAUTION),
        ]
        .into_iter()
        .enumerate()
        {
            let feet = -200 + 150 * i32::try_from(rank).map_err(|_| "rank")?;
            frame.alerts.push(terrain_alert(
                key,
                state,
                u16::try_from(rank).map_err(|_| "rank")?,
                feet,
            ));
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

/// Puts the aircraft `a` and `b` of `frame` 0.1 degree of latitude (11 km) apart, level at 20,000 ft,
/// flying north at `a_north` and `b_north` metres per second: the pair closes when `a` flies north
/// and `b` south, and opens the other way about.
fn set_pair(
    frame: &mut PresentationFrame,
    a: u32,
    b: u32,
    a_north: i32,
    b_north: i32,
) -> Result<(), String> {
    let at = frame
        .tracks
        .iter()
        .find(|t| t.key == a)
        .map(|t| (t.lat_e7, t.lon_e7))
        .ok_or("the scene lacks the first aircraft")?;
    for (key, lat, north) in [(a, at.0, a_north), (b, at.0 + 1_000_000, b_north)] {
        let t = frame
            .tracks
            .iter_mut()
            .find(|t| t.key == key)
            .ok_or("the scene lacks an aircraft")?;
        t.lat_e7 = lat;
        t.lon_e7 = at.1;
        t.altitude_ft = 20_000;
        t.altitude_kind = dif::ALT_REPORTED;
        t.east_mmps = 0;
        t.north_mmps = north * 1000;
        t.vertical_rate_fpm = 0;
    }
    Ok(())
}

/// The seconds of the scene the aural scenarios use for the same moment each time, and the start
/// of their alerts.
fn alert_start(b: &Builder) -> i64 {
    b.scene.first().map_or(0, |f| f.header.engine_time_ns)
}

fn aural_conflict(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "aural_conflict",
        "a conflict alert of a closing pair sounds from its first frame, is raised when its grade rises, stops once when the controller suppresses the pair (the alert stays listed as suppressed) and says nothing after",
    );
    let (a, c) = (b.key(0)?, b.key(1)?);
    let start = alert_start(b);
    // Grade 2, grade 3, grade 3 suppressed, the same, then the alert closed.
    for (second, grade, ack) in [
        (0usize, 2u8, dif::ACK_UNACKNOWLEDGED),
        (1, 3, dif::ACK_UNACKNOWLEDGED),
        (2, 3, dif::ACK_SUPPRESSED),
        (3, 3, dif::ACK_SUPPRESSED),
        (4, 0, dif::ACK_UNACKNOWLEDGED),
    ] {
        let mut frame = b.base(second)?;
        set_pair(&mut frame, a, c, 100, -100)?;
        if grade > 0 {
            let mut pair = conflict_pair(a, c, grade, 0, 300);
            pair.start_ns = start;
            pair.ack = ack;
            frame.alerts.push(pair);
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn aural_diverging(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "aural_diverging",
        "a conflict alert of a pair that is moving apart never sounds; when the pair closes it sounds, and when it moves apart again the sound stops, diverging, once",
    );
    let (a, c) = (b.key(2)?, b.key(3)?);
    let start = alert_start(b);
    // Opening, opening, closing, opening, opening: a flies north at 100 m/s and c south (closing)
    // or the other way about.
    for (second, closing) in [
        (0usize, false),
        (1, false),
        (2, true),
        (3, false),
        (4, false),
    ] {
        let mut frame = b.base(second)?;
        let (north_a, north_c) = if closing { (100, -100) } else { (-100, 100) };
        set_pair(&mut frame, a, c, north_a, north_c)?;
        let mut pair = conflict_pair(a, c, 2, 0, 300);
        pair.start_ns = start;
        frame.alerts.push(pair);
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn aural_terrain_and_intruder(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "aural_terrain_and_intruder",
        "a terrain warning and a mode C intruder pair sound from their first frame; the controller's inhibit of the aircraft acknowledges the terrain warning and its sound stops once, and the intruder alert closing stops its sound with the reason alert closed",
    );
    let (t, a, c) = (b.key(4)?, b.key(5)?, b.key(6)?);
    let start = alert_start(b);
    for (second, acknowledged, intruder) in [
        (0usize, false, true),
        (1, false, true),
        (2, true, true),
        (3, true, false),
    ] {
        let mut frame = b.base(second)?;
        set_pair(&mut frame, a, c, 100, -100)?;
        let mut terrain = terrain_alert(t, dif::MARK_WARNING, 0, -200);
        terrain.start_ns = start;
        if acknowledged {
            terrain.ack = dif::ACK_ACKNOWLEDGED;
        }
        frame.alerts.push(terrain);
        if intruder {
            let mut mci = alert(dif::NET_MODE_C_INTRUDER, a, c, 0, 0, 1_500);
            mci.start_ns = start;
            frame.alerts.push(mci);
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn aural_intruder_suppressed(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "aural_intruder_suppressed",
        "a mode C intruder pair sounds from its first frame; the controller's suppression of the pair acknowledges it (JO 7110.65BB 5-14-6c.3) and its sound stops once, with the reason acknowledged; when the suppression ends the same alert sounds again",
    );
    let (a, c) = (b.key(7)?, b.key(8)?);
    let start = alert_start(b);
    // Unacknowledged, unacknowledged, suppressed, suppressed, unacknowledged again.
    for (second, ack) in [
        (0usize, dif::ACK_UNACKNOWLEDGED),
        (1, dif::ACK_UNACKNOWLEDGED),
        (2, dif::ACK_SUPPRESSED),
        (3, dif::ACK_SUPPRESSED),
        (4, dif::ACK_UNACKNOWLEDGED),
    ] {
        let mut frame = b.base(second)?;
        set_pair(&mut frame, a, c, 100, -100)?;
        let mut mci = alert(dif::NET_MODE_C_INTRUDER, a, c, 0, 0, 1_500);
        mci.start_ns = start;
        mci.ack = ack;
        frame.alerts.push(mci);
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

/// `ScopeTarget::ident_state` of a code the source observed (`oa_display::core::traffic::IDENT_OBSERVED`).
const IDENT_OBSERVED: u8 = 1;

/// The emergency alert of `aircraft` for the code `code`, as the session writes it: the aircraft
/// and the code are its identity, the sources `state`, and its text its own words.
fn emergency_alert(aircraft: u32, code: u16, start_ns: i64) -> AlertRecord {
    let words = oa_regional_session::emergency_alerts::code_alert_words(code);
    let row = format!("{aircraft:06X} {words}");
    AlertRecord {
        state: dif::EMERGENCY_SOURCE_CODE,
        msg: msg(&row),
        text: text(&row),
        start_ns,
        ..alert(
            dif::NET_EMERGENCY_CODE,
            aircraft,
            u32::from(code),
            0,
            0,
            dif::NO_MARGIN,
        )
    }
}

/// The track `key` of `frame` squawking `code` (observed), or its code taken away.
fn squawk(frame: &mut PresentationFrame, key: u32, code: u16) -> Result<(), String> {
    let t = frame
        .tracks
        .iter_mut()
        .find(|t| t.key == key)
        .ok_or("the scene lacks an aircraft")?;
    t.beacon_code = code;
    t.beacon_state = dif::BEACON_CURRENT;
    let scope = t.scope.as_mut().ok_or("the aircraft has no scope target")?;
    scope.ident = code;
    scope.ident_state = IDENT_OBSERVED;
    Ok(())
}

fn aural_emergency_codes(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "aural_emergency_codes",
        "emergency codes sound from the first frame they are squawked, one alert for each aircraft and code with no grade: 7700, 7600 and 7400 start together, the 7700 aircraft changes to 7500 in the third frame (the 7700 sound stops, alert closed, and the 7500 sound starts), the 7600 aircraft leaves its code in the fourth (its sound stops, alert closed) and the last frame has no code and stops the rest",
    );
    let (general, radio, link) = (b.key(9)?, b.key(10)?, b.key(11)?);
    let start = alert_start(b);
    let third = b.scene.get(2).map_or(0, |f| f.header.engine_time_ns);
    // Per frame: the code of each aircraft, 0 for an ordinary one.
    for (second, codes) in [
        (0usize, [0o7700u16, 0o7600, 0o7400]),
        (1, [0o7700, 0o7600, 0o7400]),
        (2, [0o7500, 0o7600, 0o7400]),
        (3, [0o7500, 0, 0o7400]),
        (4, [0, 0, 0]),
    ] {
        let mut frame = b.base(second)?;
        for (key, code) in [general, radio, link].into_iter().zip(codes) {
            if code != 0 {
                squawk(&mut frame, key, code)?;
                // The first frame of a code is its start; the 7500 begins in the third frame.
                let began = if code == 0o7500 { third } else { start };
                frame.alerts.push(emergency_alert(key, code, began));
            }
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

/// The alert of `aircraft` from the code its transponder squawks and the one its ADS-B status
/// states (both as codes, 0 for none), as the session writes it, or none when neither states one.
fn emergency_alert_of(aircraft: u32, code: u16, adsb: u16, start_ns: i64) -> Option<AlertRecord> {
    let (standing, sources, words) =
        oa_regional_session::emergency_alerts::alert_of_codes(code, adsb)?;
    let row = format!("{aircraft:06X} {words}");
    Some(AlertRecord {
        state: sources,
        msg: msg(&row),
        text: text(&row),
        start_ns,
        ..alert(
            dif::NET_EMERGENCY_CODE,
            aircraft,
            u32::from(standing),
            0,
            0,
            dif::NO_MARGIN,
        )
    })
}

/// The track `key` of `frame` squawking no code.
fn no_squawk(frame: &mut PresentationFrame, key: u32) -> Result<(), String> {
    let t = frame
        .tracks
        .iter_mut()
        .find(|t| t.key == key)
        .ok_or("the scene lacks an aircraft")?;
    t.beacon_code = 0;
    t.beacon_state = dif::BEACON_NONE;
    let scope = t.scope.as_mut().ok_or("the aircraft has no scope target")?;
    scope.ident = u16::MAX;
    scope.ident_state = 0;
    Ok(())
}

fn aural_emergency_adsb(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "aural_emergency_adsb",
        "emergencies the ADS-B status states, with the code of the same aircraft and without it: one aircraft states 7700 by its status alone, one states 7600 by both, one squawks 7600 and its status states 7500 (the higher stands, so the alert is the 7500's, sources both); then the first status ends (its alert closes), the third aircraft's status ends (its 7500 alert closes and a 7600 alert of the code alone starts, so it sounds again), the second aircraft stops squawking but its status goes on (the same alert goes on, its sources now the status alone) and last none states one",
    );
    let (alone, both, differ) = (b.key(9)?, b.key(10)?, b.key(11)?);
    let start = alert_start(b);
    let third = b.scene.get(2).map_or(0, |f| f.header.engine_time_ns);
    // Per frame, for each aircraft: the code it squawks and the code its status states, 0 for none.
    let rows: [(usize, [(u16, u16); 3]); 5] = [
        (0, [(0, 0o7700), (0o7600, 0o7600), (0o7600, 0o7500)]),
        (1, [(0, 0o7700), (0o7600, 0o7600), (0o7600, 0o7500)]),
        (2, [(0, 0), (0o7600, 0o7600), (0o7600, 0)]),
        (3, [(0, 0), (0, 0o7600), (0o7600, 0)]),
        (4, [(0, 0), (0, 0), (0, 0)]),
    ];
    for (second, aircraft) in rows {
        let mut frame = b.base(second)?;
        for (n, (key, (code, adsb))) in [alone, both, differ].into_iter().zip(aircraft).enumerate()
        {
            if code != 0 {
                squawk(&mut frame, key, code)?;
            } else {
                no_squawk(&mut frame, key)?;
            }
            // Each alert starts in the first frame its aircraft and standing code are listed: the
            // third aircraft's 7600 begins in the third frame.
            let began = if n == 2 && second >= 2 { third } else { start };
            if let Some(a) = emergency_alert_of(key, code, adsb, began) {
                frame.alerts.push(a);
            }
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn aural_emergency_acknowledged(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "aural_emergency_acknowledged",
        "the controller acknowledges one of two emergency alerts at the display, which sends the request (kind 56) and shows it accepted: the alert stays listed as acknowledged with its words, its sound stops once, reason acknowledged, and it says nothing after, while the other aircraft's alert goes on sounding; the acknowledged aircraft then squawks another emergency code, which is a new alert that sounds from its first frame, and the last frame has no code and stops both",
    );
    let (acknowledged, other) = (b.key(9)?, b.key(10)?);
    let start = alert_start(b);
    let fourth = b.scene.get(3).map_or(0, |f| f.header.engine_time_ns);
    // Per frame: the code of the first aircraft and whether it is acknowledged, and the second's.
    let rows: [(usize, (u16, bool), u16); 5] = [
        (0, (0o7700, false), 0o7600),
        (1, (0o7700, true), 0o7600),
        (2, (0o7700, true), 0o7600),
        (3, (0o7500, false), 0o7600),
        (4, (0, false), 0),
    ];
    for (second, (code, acked), second_code) in rows {
        let mut frame = b.base(second)?;
        if second == 1 {
            w.line(&format!(
                "enter: seq=9 kind={} position=1 principal=ALICE args=u64:51,u8:2,text:SEEN,u32:{acknowledged},u32:{}",
                dif::request_kind::EMERGENCY_ACK,
                0o7700
            ));
            entry(&mut frame, dif::ENTRY_ACCEPTED, "ACCEPTED");
        }
        for (key, code, acked, began) in [
            (
                acknowledged,
                code,
                acked,
                if second >= 3 { fourth } else { start },
            ),
            (other, second_code, false, start),
        ] {
            if code == 0 {
                continue;
            }
            squawk(&mut frame, key, code)?;
            let mut a = emergency_alert(key, code, began);
            if acked {
                a.ack = dif::ACK_ACKNOWLEDGED;
            }
            frame.alerts.push(a);
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, if second == 1 { "answers-entry" } else { "" });
    }
    Ok(w.finish())
}

/// The flight the marked aircraft of the scenarios below is given, and its plan.
const MARK_FLIGHT: u128 = 0x1234;
/// The principal of the registry that enters for SECTOR1.
const MARK_PRINCIPAL: u64 = 1;
/// Most seconds a session is run for a track it no longer hears to die.
const LOSE_SECONDS: u32 = 180;

/// A session of the synthetic scene in which a controller marks an aircraft: the frames of the
/// scenarios below are the ones it publishes, from its own entries (OA-CA-094 to OA-CA-099).
struct MarkSession {
    load: ScaleLoad,
    runtime: RegionalRuntime,
    audit: AlertControlAudit,
    dir: std::path::PathBuf,
    /// The next second.
    second: u32,
    /// The marked aircraft's address, its callsign, and its view of the last frame.
    key: u32,
    callsign: String,
    view: Option<TargetView>,
    /// The code it sends, whether it is heard, and whether its flight is in the session.
    squawk: Option<u16>,
    silent: bool,
    flight: bool,
}

impl Drop for MarkSession {
    fn drop(&mut self) {
        // The audit chain is scratch: a directory that stays behind harms nothing.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl MarkSession {
    fn new(b: &mut Builder) -> Result<Self, String> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "oa-kit-mark-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let key = b.key(9)?;
        let callsign = b
            .base(0)?
            .tracks
            .iter()
            .find(|t| t.key == key)
            .map(|t| t.callsign)
            .ok_or("the scene lacks an aircraft")?;
        let callsign = String::from_utf8_lossy(&callsign)
            .trim_end_matches([' ', '\0'])
            .to_owned();
        // The scene's frame was asked for only to read it.
        b.sequence -= 1;
        let mut session = Self {
            load: ScaleLoad::new(LoadSpec {
                seed: SEED,
                aircraft: AIRCRAFT,
                variant: LoadVariant::Dense,
            }),
            runtime: new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)?,
            audit: AlertControlAudit {
                audit_log: dir.join("alert-control.audit"),
                checkpoint: oa_audit_core::genesis(),
                registry: oa_audit_core::parse_principal_registry(
                    b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n",
                )
                .map_err(|e| format!("registry: {e:?}"))?,
            },
            dir,
            second: 1,
            key,
            callsign,
            view: None,
            squawk: None,
            silent: false,
            flight: false,
        };
        while session.second < FIRST_SECOND {
            session.step(&[])?;
        }
        Ok(session)
    }

    /// The flight row `body` of the coming second.
    fn row(&self, sequence: u64, body: &str) -> Result<NormalizedEvent, String> {
        let t = u64::from(self.second) * 1_000_000_000;
        let row = format!(
            "v1\t{t}\t{t}\t{sequence}\tFLIGHT\t{MARK_FLIGHT:032X}\t{:06X}\tZAU1\t{body}",
            self.key
        );
        parse_event_line(&row).map_err(|e| format!("{e:?}"))
    }

    /// One second of the load, with the flight rows `rows`: the frame the session publishes. The
    /// marked aircraft is selected, as the position that enters its details has it.
    fn step(&mut self, rows: &[&str]) -> Result<PresentationFrame, String> {
        if let Some(view) = self.view {
            let identity = (view.identity_present == 1).then_some(view.identity);
            regional_select(&mut self.runtime, self.key, view.generation, identity)?;
        }
        let mut batch = self.load.batch(self.second)?;
        let key = self.key;
        if self.silent {
            batch.events.retain(|e| e.identity.aircraft_address != key);
        }
        for event in &mut batch.events {
            if event.identity.aircraft_address != key {
                continue;
            }
            if let EventKind::Position { squawk, .. } = &mut event.kind {
                *squawk = self.squawk;
            }
        }
        let base = (u64::from(self.second) << 20) + (1 << 19);
        let mut sequence = base;
        for body in rows
            .iter()
            .copied()
            .chain(self.flight.then_some("FLIGHT\tLIVE"))
        {
            sequence += 1;
            batch.events.push(self.row(sequence, body)?);
        }
        let output = regional_step(&mut self.runtime, &batch)?;
        self.view = output
            .controller_views
            .iter()
            .find(|v| v.address == key)
            .copied();
        self.second += 1;
        self.runtime
            .presentation_frame()
            .cloned()
            .ok_or_else(|| "the session published no frame".to_owned())
    }

    /// The next frame, as the scenarios share it.
    fn frame(&mut self, b: &mut Builder, rows: &[&str]) -> Result<PresentationFrame, String> {
        let frame = self.step(rows)?;
        Ok(b.adopt(frame))
    }

    /// The flight's plan, identity and owner, to go with the next step.
    fn file(&mut self) -> Result<(), String> {
        let identity = format!("FLIGHT\tIDENTITY_PARTIAL\t{}\t-\t-", self.callsign);
        self.step(&[
            "FLIGHT\tPLAN\tPLAN00000001\t2",
            "FLIGHT\tADDRESS",
            &identity,
            "FLIGHT\tOWNER\tSECTOR1",
        ])?;
        self.flight = true;
        self.step(&[])?;
        Ok(())
    }

    /// A controller's entry at SECTOR1, audited before it takes effect.
    fn enter(&mut self, request: AlertControlRequest) -> Result<(), String> {
        let command = AlertControlCommand {
            principal: MARK_PRINCIPAL,
            time_ns: u64::from(self.second - 1) * 1_000_000_000,
            reason: "SYNTHETIC".to_owned(),
            role: None,
            request,
        };
        regional_alert_control(&mut self.runtime, &mut self.audit, &command)
            .map(|_| ())
            .map_err(|e| format!("entry refused: {}", e.reason))
    }

    fn mark(&mut self) -> Result<(), String> {
        self.enter(AlertControlRequest::EmergencyMark { key: self.key })
    }

    fn state_details(&mut self) -> Result<(), String> {
        let text = |t: &str| DetailText::new(t.as_bytes()).ok_or("detail text");
        for detail in [
            Detail::Nature(text("SMOKE IN COCKPIT")?),
            Detail::Wishes(text("LAND ORD")?),
            Detail::FuelMinutes(45),
            Detail::Persons(3),
            Detail::Type(TypeName::new(b"B738").ok_or("type")?),
        ] {
            self.enter(AlertControlRequest::EmergencyDetail { id: 1, detail })?;
        }
        Ok(())
    }
}

/// The scenario of `frames`, published in order.
fn scenario(
    name: &'static str,
    exercises: &str,
    frames: &[PresentationFrame],
) -> Result<Files, String> {
    let mut w = Writer::new(name, exercises);
    for frame in frames {
        let bytes = w.publish(frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn emergency_mark_no_code(b: &mut Builder) -> Result<Files, String> {
    let mut s = MarkSession::new(b)?;
    s.mark()?;
    let mut frames = vec![s.frame(b, &[])?, s.frame(b, &[])?];
    s.squawk = Some(0o7600);
    frames.push(s.frame(b, &[])?);
    scenario(
        "emergency_mark_no_code",
        "a controller marks an aircraft that squawks no emergency code: it is listed acknowledged with no sound, its word beside the symbol, and every detail not obtained (section 13); it then squawks 7600, which the mark does not quiet: the radio failure sounds, and the word says both",
        &frames,
    )
}

fn emergency_mark_then_7700(b: &mut Builder) -> Result<Files, String> {
    let mut s = MarkSession::new(b)?;
    s.mark()?;
    let mut frames = vec![s.frame(b, &[])?];
    s.squawk = Some(0o7700);
    frames.push(s.frame(b, &[])?);
    frames.push(s.frame(b, &[])?);
    scenario(
        "emergency_mark_then_7700",
        "a marked aircraft then squawks 7700: the same emergency, one alert whose sources grow, and no sound",
        &frames,
    )
}

fn emergency_7700_then_mark(b: &mut Builder) -> Result<Files, String> {
    let mut s = MarkSession::new(b)?;
    s.squawk = Some(0o7700);
    let mut frames = vec![s.frame(b, &[])?];
    s.mark()?;
    frames.push(s.frame(b, &[])?);
    frames.push(s.frame(b, &[])?);
    scenario(
        "emergency_7700_then_mark",
        "an aircraft squawking 7700 sounds and is then marked: its sound stops once, reason acknowledged, and the alert stays listed",
        &frames,
    )
}

fn emergency_mark_end_squawking(b: &mut Builder) -> Result<Files, String> {
    let mut s = MarkSession::new(b)?;
    s.squawk = Some(0o7700);
    s.mark()?;
    let mut frames = vec![s.frame(b, &[])?];
    s.enter(AlertControlRequest::EmergencyEnd {
        id: 1,
        selected: Some(s.key),
        named: None,
    })?;
    frames.push(s.frame(b, &[])?);
    frames.push(s.frame(b, &[])?);
    scenario(
        "emergency_mark_end_squawking",
        "a mark is ended while the aircraft still squawks 7700, never acknowledged: the section and its row go, the squawked emergency stands and sounds",
        &frames,
    )
}

fn emergency_details_handoff(b: &mut Builder) -> Result<Files, String> {
    let mut s = MarkSession::new(b)?;
    s.file()?;
    s.mark()?;
    let mut frames = vec![s.frame(b, &[])?];
    s.state_details()?;
    frames.push(s.frame(b, &[])?);
    frames.push(s.frame(b, &["FLIGHT\tHO_OFFER\tSECTOR2"])?);
    s.step(&["FLIGHT\tHO_ACCEPT\tSECTOR2"])?;
    frames.push(s.frame(b, &["FLIGHT\tHO_TAKE\tSECTOR2"])?);
    frames.push(s.frame(b, &["FLIGHT\tHO_OFFER\tZKC"])?);
    scenario(
        "emergency_details_handoff",
        "a marked flight's details are stated, then it is handed from one sector to another: the mark and details stay on it through the offer and the take; offered to another facility, a required status says the emergency is not sent there",
        &frames,
    )
}

fn emergency_mark_track_lost(b: &mut Builder) -> Result<Files, String> {
    let mut s = MarkSession::new(b)?;
    s.mark()?;
    s.state_details()?;
    let mut frames = vec![s.frame(b, &[])?];
    s.silent = true;
    let mut lost = None;
    for _ in 0..LOSE_SECONDS {
        let frame = s.step(&[])?;
        let off = |e: &dif::EmergencyRecord| e.flags & dif::EMERGENCY_ON_TRACK == 0;
        if frame.emergencies.iter().any(off) {
            lost = Some(b.adopt(frame));
            break;
        }
    }
    frames.push(lost.ok_or("the track did not die")?);
    frames.push(s.frame(b, &[])?);
    // Ended by a controller, who names the aircraft it can no longer select.
    let mut named = [0; 8];
    let address = format!("{:06X}", s.key);
    named
        .get_mut(..address.len())
        .ok_or("address")?
        .copy_from_slice(address.as_bytes());
    s.enter(AlertControlRequest::EmergencyEnd {
        id: 1,
        selected: None,
        named: Some(named),
    })?;
    frames.push(s.frame(b, &[])?);
    scenario(
        "emergency_mark_track_lost",
        "a marked aircraft's track is lost: the emergency stays listed under its own number with its last position, altitude and time and its details, until a controller ends it by the aircraft's name",
        &frames,
    )
}

fn statuses(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "statuses",
        "every failure status of the interface (kinds 1 to 18 and 20 to 22), in groups a display can draw at once, and the count of tracks not eligible for reduced separation, which is not required and is not reported",
    );
    for (n, group) in STATUS_GROUPS.iter().enumerate() {
        let mut frame = b.base(n % 2)?;
        for (kind, subject, words) in *group {
            status(&mut frame, *kind, *subject, words);
        }
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    // Kind 10 stands with the raw picture, and kind 13 with the area of its inhibition.
    let mut raw = b.base(0)?;
    raw.facts.get_or_insert_with(Default::default).flags |= dif::FACT_RAW_PICTURE;
    status(
        &mut raw,
        dif::STATUS_RAW_FALLBACK,
        0,
        "TRACKING FAILED - RAW POSITIONS ONLY",
    );
    status(
        &mut raw,
        dif::STATUS_RAW_FALLBACK,
        1,
        "NEWEST REPORT 4.2 S OLD",
    );
    let bytes = w.publish(&raw)?;
    w.frame(&bytes, "");
    let mut inhibit = b.base(1)?;
    let label = "CA INHIBITED BY ALICE: SYNTHETIC DRILL";
    let first_vertex = u32::try_from(inhibit.inhibit_points.len()).map_err(|_| "vertices")?;
    for (lat, lon) in [(0, 0), (0, 10_000_000), (10_000_000, 10_000_000)] {
        let centre = inhibit.tracks.first().ok_or("no track")?;
        inhibit.inhibit_points.push(dif::TrailPoint {
            lat_e7: centre.lat_e7.saturating_add(lat),
            lon_e7: centre.lon_e7.saturating_add(lon),
        });
    }
    inhibit.inhibits.push(dif::InhibitArea {
        net: 0,
        start_ns: 0,
        end_ns: i64::MAX,
        first_vertex,
        vertex_count: 3,
        label: text(label),
    });
    status(&mut inhibit, dif::STATUS_INHIBIT, 0, label);
    let bytes = w.publish(&inhibit)?;
    w.frame(&bytes, "");
    Ok(w.finish())
}

fn missing_entry_records(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "missing_entry_records",
        "entry records that are not on the audit chain (kind 30): one missing, then two, beside a notice of tracks not shown",
    );
    for (n, words) in [
        "ENTRY NOT AUDITED 1 - REPORT TO TECHNICIAN",
        "ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN",
    ]
    .into_iter()
    .enumerate()
    {
        let mut frame = b.base(n)?;
        status(&mut frame, dif::STATUS_ENTRY_NOT_AUDITED, 0, words);
        status(&mut frame, dif::STATUS_CAPACITY, 2, "12 TRACKS NOT SHOWN");
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

fn entry_round_trip(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "entry_round_trip",
        "the controller selects an aircraft; the display sends the request, and the frames that follow answer it, recording, then recording late, then accepted",
    );
    let target = b.key(0)?;
    let quiet = b.base(0)?;
    let bytes = w.publish(&quiet)?;
    w.frame(&bytes, "");
    w.line(&format!(
        "enter: seq=7 kind={} position=1 principal=ALICE args=u32:{target}",
        dif::request_kind::SELECT
    ));
    let states = [
        (dif::ENTRY_RECORDING, "RECORDING"),
        (
            dif::ENTRY_RECORDING_LATE,
            "COMMAND SELECT RECORDING LATE, OVER 10 S, NOT ACCEPTED",
        ),
        (dif::ENTRY_ACCEPTED, "ACCEPTED"),
    ];
    for (n, (state, words)) in states.into_iter().enumerate() {
        let mut frame = b.base(1 + n)?;
        entry(&mut frame, state, words);
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "answers-entry");
    }
    Ok(w.finish())
}

fn track_control_round_trip(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "track_control_round_trip",
        "the controller selects an aircraft and drops its track; the display sends the request, and the frames that follow answer it, recording, then refused because another position owns the aircraft",
    );
    let quiet = b.base(0)?;
    w.frame(&encode(&quiet)?, "");
    w.line(&format!(
        "enter: seq=8 kind={} position=1 principal=ALICE args=",
        dif::request_kind::TRACK_DROP
    ));
    let states = [
        (dif::ENTRY_RECORDING, "RECORDING"),
        (
            dif::ENTRY_REFUSED,
            "TRACK REFUSED: another position owns the aircraft",
        ),
    ];
    for (n, (state, words)) in states.into_iter().enumerate() {
        let mut frame = b.base(1 + n)?;
        entry(&mut frame, state, words);
        w.frame(&encode(&frame)?, "answers-entry");
    }
    Ok(w.finish())
}

fn unknown_required_section(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "unknown_required_section",
        "a frame with a section of an unknown tag that is not required is drawn as if it were not there; one with an unknown required section is refused with the version message and not drawn",
    );
    let base = encode(&b.base(0)?)?;
    w.frame(&with_unknown_section(&base, 12, false)?, "");
    let refused = encode(&b.base(1)?)?;
    w.frame(
        &with_unknown_section(&refused, 12, true)?,
        "refused-version",
    );
    Ok(w.finish())
}

/// The sources of the feeds, in the session's feed list: the track feed first.
const FEED_SOURCES: [&str; 5] = ["SURVEILLANCE", "FLIGHT", "ROUTE", "WEATHER", "ADAPTATION"];

/// One second of the faulted session: positions unless the track feed is `down`, and the state of
/// each feed (`down`, by [`FEED_SOURCES`]) as its source sends it every second. The frame the
/// session publishes.
fn faulted_second(
    runtime: &mut oa_regional_session::runtime::RegionalRuntime,
    load: &ScaleLoad,
    second: u32,
    down: [bool; 5],
    radar: Option<(&RadarSites, SensorFeed, i64)>,
) -> Result<PresentationFrame, String> {
    if let Some((sites, feed, marker_s)) = radar {
        regional_set_radar(
            runtime,
            sites,
            &[],
            &[feed],
            &[Some(marker_s * 1_000_000_000)],
            i64::from(second) * 1_000_000_000,
        );
    }
    let full = load.batch(second)?;
    let mut batch = if down[0] {
        regional_clock_tick(&full)
    } else {
        full
    };
    let at_ns = i64::from(second) * 1_000_000_000;
    let base = u64::from(second) << 20;
    for (place, source) in FEED_SOURCES.iter().enumerate() {
        let word = if down.get(place).copied().unwrap_or(false) {
            "DOWN"
        } else {
            "UP"
        };
        // The track feed's row closes the positions of the batch, so its sequence is above theirs.
        let sequence = base + if place == 0 { 1_000_000 } else { 1 };
        let row = format!(
            "v1\t{at_ns}\t{at_ns}\t{sequence}\t{source}\t{:032X}\t{:06X}\tZAU1\tFEED\t{word}\t1",
            0, 0
        );
        batch
            .events
            .push(parse_event_line(&row).map_err(|e| format!("{e:?}"))?);
    }
    regional_step(runtime, &batch)?;
    runtime
        .presentation_frame()
        .cloned()
        .ok_or_else(|| "the session published no frame".to_owned())
}

fn degraded(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "degraded",
        "the degraded states as the session publishes them: all feeds up; the flight feed lost (kind 22); the route, weather and adaptation feeds lost (kind 8, each named); all feeds up again; the track feed lost (kind 8 and the loss of surveillance); the track feed back; a radar's markers stop and it is a lost feed named by its site (kind 8), then they return; the tracker failed and the picture raw (kind 10)",
    );
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: AIRCRAFT,
        variant: LoadVariant::Dense,
    });
    let mut runtime = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)?;
    for second in 1..FIRST_SECOND {
        faulted_second(&mut runtime, &load, second, [false; 5], None)?;
    }
    // One radar, from a site table of its own, ORDRDR.
    let sites = parse_sites(
        format!("{SITES_HEADER}\n1\t0\tordrdr\t40.5\t-87.8\t30.0\t1\t200\t0.0\t0.0\n").as_bytes(),
    )
    .map_err(|e| format!("{e:?}"))?;
    let f = FIRST_SECOND;
    let marker_at = f + 6;
    // The second, the feeds down, whether the tracker is made to fail, the radar (its feed and the
    // second of its latest north marker), and whether the frame is one of the scenario's.
    type Step = (u32, [bool; 5], bool, Option<(SensorFeed, u32)>, bool);
    let none = [false; 5];
    let mut plan: Vec<Step> = vec![
        (f, none, false, None, true),
        (f + 1, [false, true, false, false, false], false, None, true),
        (f + 2, [false, false, true, true, true], false, None, true),
        (f + 3, none, false, None, true),
        (f + 4, [true, false, false, false, false], false, None, true),
        (f + 5, none, false, None, true),
        (f + 6, none, false, Some((SensorFeed::Up, marker_at)), true),
    ];
    // The radar's markers stop: the seconds between pass unrecorded, then it is lost for a frame.
    for second in f + 7..f + 11 {
        plan.push((
            second,
            none,
            false,
            Some((SensorFeed::Lost, marker_at)),
            false,
        ));
    }
    plan.push((
        f + 11,
        none,
        false,
        Some((SensorFeed::Lost, marker_at)),
        true,
    ));
    plan.push((f + 12, none, false, Some((SensorFeed::Up, f + 12)), true));
    // The tracker fails in a second in which the load sends enough reports for its refusals to
    // count (`FAIL_MIN_OFFERED`); the seconds before it pass unrecorded.
    let mut at = f + 13;
    while load.batch(at)?.events.len() < 8 {
        plan.push((at, none, false, Some((SensorFeed::Up, at)), false));
        at += 1;
    }
    plan.push((at, none, true, Some((SensorFeed::Up, at)), true));
    for (second, down, tracker_fails, radar, recorded) in plan {
        regional_inject_tracker_failure(&mut runtime, tracker_fails);
        let radar = radar.map(|(feed, marker_s)| (&sites, feed, i64::from(marker_s)));
        let frame = faulted_second(&mut runtime, &load, second, down, radar)?;
        if recorded {
            let frame = b.adopt(frame);
            w.frame(&encode(&frame)?, "");
        }
    }
    Ok(w.finish())
}

/// The scenario of the host faults (row w5-05, `docs/design/OS_FAULTS.md`): the notices the input
/// log gives the session, as it publishes them. Each stands 60 s of engine time from the first frame
/// that shows it, except the late notice, which stands until a record clears it.
fn os_faults(b: &mut Builder) -> Result<Files, String> {
    use oa_regional_session::host_faults::{
        HostNotice, CLASS_CLOCK_STEP, CLASS_LATE, CLASS_RESTARTED,
    };
    use oa_regional_session::runtime::regional_set_host_notice;
    let mut w = Writer::new(
        "os_faults",
        "the faults of the host the engine runs on, as the session publishes them (kind 24): all clear; the engine restarted and the picture was absent (subject 0); the host clock stepped forward (subject 1); the frames late (subject 2); the clock stepped back and the lateness cleared; every notice lapsed",
    );
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: AIRCRAFT,
        variant: LoadVariant::Dense,
    });
    let mut runtime = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)?;
    for second in 1..FIRST_SECOND {
        faulted_second(&mut runtime, &load, second, [false; 5], None)?;
    }
    let f = FIRST_SECOND;
    let notice = |class, value| HostNotice { class, value };
    // The notices given before each recorded second, and the seconds between that pass unrecorded.
    let plan: [(u32, Vec<HostNotice>); 6] = [
        (f, vec![]),
        (f + 1, vec![notice(CLASS_RESTARTED, 12_345)]),
        (f + 2, vec![notice(CLASS_CLOCK_STEP, 3_600_000)]),
        (f + 3, vec![notice(CLASS_LATE, 400)]),
        (
            f + 4,
            vec![notice(CLASS_CLOCK_STEP, -7_200_000), notice(CLASS_LATE, 0)],
        ),
        (f + 66, vec![]),
    ];
    let mut next = f;
    for (second, notices) in plan {
        while next < second {
            faulted_second(&mut runtime, &load, next, [false; 5], None)?;
            next += 1;
        }
        for n in notices {
            regional_set_host_notice(&mut runtime, n)?;
        }
        let frame = faulted_second(&mut runtime, &load, second, [false; 5], None)?;
        next = second + 1;
        let frame = b.adopt(frame);
        w.frame(&encode(&frame)?, "");
    }
    Ok(w.finish())
}

/// The scenario of the shed work (row w5-13, `docs/design/POWER_SHED.md`): the power the input log
/// gives the session and the late frames, as it publishes them as kind 25. The seconds are
/// consecutive, so the late frames shed a rank each frame as the engine does: the status is
/// written from the fourth, which sheds the probe, and the first three say nothing.
fn power_shed(b: &mut Builder) -> Result<Files, String> {
    use oa_regional_session::frame_work::{Power, MAINS};
    use oa_regional_session::host_faults::{HostNotice, CLASS_LATE};
    use oa_regional_session::runtime::{regional_set_host_notice, regional_set_power};
    let mut w = Writer::new(
        "power_shed",
        "the work the engine sheds, as the session publishes it (kind 25): all clear; on battery with 45 minutes left; with under a minute left; with no runtime known; on mains again with the late notice standing, which says nothing for its first three frames (the ranks it sheds are not seen) and names the probe from the fourth; the late notice cleared and the probe back",
    );
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: AIRCRAFT,
        variant: LoadVariant::Dense,
    });
    let mut runtime = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)?;
    for second in 1..FIRST_SECOND {
        faulted_second(&mut runtime, &load, second, [false; 5], None)?;
    }
    let battery = |runtime_left_s| Power {
        on_mains: false,
        runtime_left_s,
    };
    for (at, (power, late)) in [
        (MAINS, None),
        (battery(2_700), None),
        (battery(30), None),
        (battery(0), None),
        (MAINS, Some(400)),
        (MAINS, None),
        (MAINS, None),
        (MAINS, None),
        (MAINS, Some(0)),
    ]
    .into_iter()
    .enumerate()
    {
        regional_set_power(&mut runtime, power);
        if let Some(value) = late {
            regional_set_host_notice(
                &mut runtime,
                HostNotice {
                    class: CLASS_LATE,
                    value,
                },
            )?;
        }
        let second = FIRST_SECOND + u32::try_from(at).map_err(|e| e.to_string())?;
        let frame = faulted_second(&mut runtime, &load, second, [false; 5], None)?;
        let frame = b.adopt(frame);
        w.frame(&encode(&frame)?, "");
    }
    Ok(w.finish())
}

/// The limit the engine gives (`DEFAULT_FROZEN_LIMIT_NS`) in the frames of the scene, and the one
/// a frame of the silence scenarios gives in place of it.
const FRAME_LIMIT_MS: i64 = 2_000;

/// A limit the engine could give (a facility may set the frozen limit above 5 s for slow sensors)
/// that the silence rule holds to 5 s.
const FRAME_LIMIT_LONG_MS: i64 = 60_000;

/// A frame of the scene with its own silence limit, `limit_ms`.
fn with_limit(b: &mut Builder, second: usize, limit_ms: i64) -> Result<Vec<u8>, String> {
    let mut frame = b.base(second)?;
    let facts = frame.facts.get_or_insert_with(Default::default);
    facts.frozen_limit_ns = limit_ms * 1_000_000;
    encode(&frame)
}

/// The bytes of a frame that does not decode: its last byte changed, so the digest is wrong.
fn damaged(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    if let Some(last) = out.last_mut() {
        *last ^= 0xFF;
    }
    out
}

fn silence_stated(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "silence_stated",
        "the frames stop for longer than the engine's 5 s limit and then come again: the display is quiet at 4,999 ms, says the picture is not updating from 5 s with the age (asked 250 ms after the limit and again 2 s on), is not cleared by the same frame again or by a frame that does not decode, shows an entry made meanwhile as not confirmed, and is cleared by the next new frame",
    );
    let first = encode(&b.base(0)?)?;
    w.frame(&first, "");
    for ms in [4_999, 1, 250, 2_000] {
        w.line(&format!("wait: {ms}ms"));
    }
    // The same frame again, and a frame that is damaged: neither is a new frame.
    w.frame(&first, "");
    w.line("wait: 0ms");
    w.frame(&damaged(&encode(&b.base(1)?)?), "");
    w.line("wait: 0ms");
    w.line(&format!(
        "enter: seq=11 kind={} position=1 principal=ALICE args=",
        dif::request_kind::NEXT
    ));
    w.line("wait: 0ms");
    // The next new frame, with the quiet of the 250 ms after it and then of its whole limit.
    w.frame(&encode(&b.base(2)?)?, "");
    for ms in [250, 4_749] {
        w.line(&format!("wait: {ms}ms"));
    }
    Ok(w.finish())
}

fn silence_short_gap(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "silence_short_gap",
        "gaps shorter than the limit, 4,999 ms of the engine's 5 s and 1,999 ms of a frame's own 2 s, between frames: the display says nothing",
    );
    w.frame(&encode(&b.base(0)?)?, "");
    w.line("wait: 4999ms");
    w.frame(&encode(&b.base(1)?)?, "");
    w.line("wait: 4999ms");
    w.frame(&with_limit(b, 2, FRAME_LIMIT_MS)?, "");
    w.line("wait: 1999ms");
    w.frame(&encode(&b.base(3)?)?, "");
    w.line("wait: 4999ms");
    Ok(w.finish())
}

fn silence_after_first_frame(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "silence_after_first_frame",
        "the engine stops right after the first frame the display has had: quiet at 4,999 ms, then the notice with its age from 5 s, and the next frame clears it",
    );
    w.frame(&encode(&b.base(0)?)?, "");
    for ms in [4_999, 1, 250, 5_000] {
        w.line(&format!("wait: {ms}ms"));
    }
    w.frame(&encode(&b.base(1)?)?, "");
    w.line("wait: 250ms");
    Ok(w.finish())
}

fn switch_answers(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "switch_answers",
        "two entries are made and another engine goes on: its frames are numbered 2^20 further on, the first carries what the engine before made of the second entry alone, and ten seconds after it the first is shown as not made",
    );
    w.frame(&encode(&b.base(0)?)?, "");
    for seq in [21, 22] {
        w.line(&format!(
            "enter: seq={seq} kind={} position=1 principal=ALICE args=",
            dif::request_kind::NEXT
        ));
    }
    w.line("wait: 0ms");
    let mut first_ns = 0;
    // The first frame of the engine that goes on, one 9 s after it and one 10 s after it.
    for (second, after_s) in [(1, 0), (2, 9), (3, 10)] {
        let mut frame = b.base(second)?;
        frame.header.sequence += dif::SWITCH_STEP;
        if after_s == 0 {
            first_ns = frame.header.engine_time_ns;
            entry(&mut frame, dif::ENTRY_ACCEPTED, "ACCEPTED");
        }
        frame.header.engine_time_ns = first_ns + after_s * 1_000_000_000;
        let flags = if after_s == 0 { "answers-entry" } else { "" };
        w.frame(&encode(&frame)?, flags);
        w.line("wait: 0ms");
    }
    Ok(w.finish())
}

fn silence_frame_limit(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "silence_frame_limit",
        "the limit is the last frame's own, never over 5 s: a frame that gives 2 s is silent from 2 s (quiet at 1,999 ms), the next, which gives the engine's 5 s, is quiet at 4,999 ms, and one that gives 60 s is silent from 5 s all the same",
    );
    w.frame(&with_limit(b, 0, FRAME_LIMIT_MS)?, "");
    for ms in [1_999, 1, 250] {
        w.line(&format!("wait: {ms}ms"));
    }
    w.frame(&encode(&b.base(1)?)?, "");
    for ms in [4_999, 1, 250] {
        w.line(&format!("wait: {ms}ms"));
    }
    w.frame(&with_limit(b, 2, FRAME_LIMIT_LONG_MS)?, "");
    for ms in [4_999, 1, 250] {
        w.line(&format!("wait: {ms}ms"));
    }
    Ok(w.finish())
}

/// Every file of the scenarios directory, recorded from the session.
pub fn record() -> Result<Files, String> {
    let scene = scene()?;
    let keys: Vec<u32> = scene
        .first()
        .map(|f| f.tracks.iter().map(|t| t.key).collect())
        .unwrap_or_default();
    let mut builder = Builder {
        scene,
        sequence: 0,
        keys,
    };
    let mut files = Vec::new();
    for make in [
        quiet,
        conflict_mixed,
        mode_c_intruder,
        terrain,
        statuses,
        entry_round_trip,
        track_control_round_trip,
        unknown_required_section,
        degraded,
        // After the scenarios recorded before them, so those keep their frame numbers.
        aural_conflict,
        aural_diverging,
        aural_terrain_and_intruder,
        aural_intruder_suppressed,
        aural_emergency_codes,
        aural_emergency_adsb,
        aural_emergency_acknowledged,
        // After every scenario recorded before it, so those keep their frame numbers.
        os_faults,
        silence_stated,
        silence_short_gap,
        silence_after_first_frame,
        silence_frame_limit,
        // After every scenario recorded before it, so those keep their frame numbers.
        power_shed,
        // After every scenario recorded before them, so those keep their frame numbers.
        emergency_mark_no_code,
        emergency_mark_then_7700,
        emergency_7700_then_mark,
        emergency_mark_end_squawking,
        emergency_details_handoff,
        emergency_mark_track_lost,
        missing_entry_records,
        crowded::crowded,
        switch_answers,
        sector_list::sector_list,
        sector_list::switch_over,
    ] {
        files.extend(make(&mut builder)?);
    }
    files.sort();
    Ok(files)
}

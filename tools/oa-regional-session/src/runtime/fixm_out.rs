//! The flights of each frame as FIXM, for a subscriber on a local socket (OA-FIXM-029, OA-FIXM-030).
//!
//! One FIXM 3.0 and FAA NAS 3.0 document a frame of the flights that changed, as `oa-fixm` reads
//! it; a `flight` element states the whole flight. The session never waits for a subscriber.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

use oa_display_stream::{Config, Server};
use oa_fixm::{STATUS_ACTIVE, STATUS_CANCELLED, STATUS_COMPLETED, STATUS_DROPPED, STATUS_PROPOSED};
use oa_flight as of;

use super::{RegionalFrame, RegionalRuntime};
use crate::flight::aircraft::{published_extras, Extras};
use crate::flight::SharedFlightView;
use crate::surveillance::ObservedTrack;
use crate::training::{Link, LinkGuard, OutputTo, SessionMode};

pub const ENV: &str = "OPENATCA_FIXM_OUT";
/// The most flights in one document: a full state of more goes as several.
const PER_DOCUMENT: usize = 1_000;
const QUEUE: usize = 2;
/// Documents waiting for one subscriber: a full state of 32,000 flights and as much again.
const SUBSCRIBER_QUEUE: usize = 64;

/// The position and velocity of a flight's joined track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; one per published flight.
pub(crate) struct Position {
    pub time_ms: i64,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub altitude_ft: Option<i32>,
    /// East and north, and the speed over the ground, 0.1 knot.
    pub vx_dkt: i64,
    pub vy_dkt: i64,
    pub gs_dkt: u64,
}

/// What a document states of one flight. Codes are as the session holds them, zero padded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; one per published flight.
pub(crate) struct State {
    pub gufi: u128,
    pub centre: [u8; 4],
    pub callsign: [u8; 8],
    pub departure: [u8; 12],
    pub arrival: [u8; 12],
    pub plan_id: [u8; 12],
    /// `oa_fixm::STATUS_*`, 0 when not held.
    pub status: u8,
    /// `oa_flight::ALT_*` with its one or two values.
    pub assigned: (u8, i32, i32),
    pub fix: [u8; 12],
    pub interim: (u8, i32),
    pub aircraft_type: [u8; 4],
    /// The beacon code as the number its octal digits make.
    pub beacon: u16,
    pub address: u32,
    pub owner: [u8; 8],
    /// `oa_flight::HO_*` with the transferring, receiving and accepting units.
    pub handoff: (u8, [u8; 8], [u8; 8], [u8; 8]),
    pub position: Option<Position>,
}

/// A speed in mm/s as 0.1 knot, to the nearest: 1 mm/s is 9/463 of 0.1 knot.
fn dkt(mmps: i64) -> i64 {
    let half = if mmps < 0 { -231 } else { 231 };
    mmps.saturating_mul(9).saturating_add(half) / 463
}

fn position(track: &ObservedTrack) -> Position {
    let (east, north) = (i64::from(track.east_mmps), i64::from(track.north_mmps));
    let square = east.unsigned_abs().pow(2) + north.unsigned_abs().pow(2);
    Position {
        time_ms: track.state_ns.div_euclid(1_000_000),
        lat_e7: track.lat_e7,
        lon_e7: track.lon_e7,
        altitude_ft: (track.altitude_ft != i32::MIN).then_some(track.altitude_ft),
        vx_dkt: dkt(east),
        vy_dkt: dkt(north),
        gs_dkt: dkt(i64::try_from(square.isqrt()).unwrap_or(0)).unsigned_abs(),
    }
}

/// The state of one flight from its view; a field in doubt is left out.
fn state(view: &SharedFlightView, extras: Extras, track: Option<&ObservedTrack>) -> State {
    let held = |bit: u8| view.doubt & bit == 0;
    let status = match view.plan_state {
        of::ST_PROPOSED => STATUS_PROPOSED,
        of::ST_ACTIVE | of::ST_DEPARTED => STATUS_ACTIVE,
        of::ST_COMPLETED => STATUS_COMPLETED,
        of::ST_CANCELLED => STATUS_CANCELLED,
        of::ST_DROPPED => STATUS_DROPPED,
        _ => 0,
    };
    let mut state = State {
        gufi: view.gufi,
        centre: view.centre,
        callsign: view.callsign,
        departure: view.departure,
        arrival: view.arrival,
        plan_id: view.plan_id,
        status: if held(of::DOUBT_STATUS) { status } else { 0 },
        aircraft_type: extras.aircraft_type,
        beacon: extras.beacon,
        address: view.address,
        position: track.map(position),
        ..State::default()
    };
    if held(of::DOUBT_ASSIGNED) && view.assigned.form != of::ALT_NONE {
        let a = view.assigned;
        state.assigned = (a.form, a.a_ft, a.b_ft);
        state.fix = extras.fix;
    }
    let interim = view.interim;
    if held(of::DOUBT_INTERIM) && matches!(interim.form, of::ALT_SIMPLE | of::ALT_NIL) {
        state.interim = (interim.form, interim.a_ft);
    }
    if held(of::DOUBT_OWNER) {
        state.owner = view.owner_unit;
    }
    if held(of::DOUBT_HANDOFF) && view.handoff_state != of::HO_NONE {
        let accepted = view.handoff_accepted_by;
        let units = (view.handoff_from, view.handoff_to, accepted);
        state.handoff = (view.handoff_state, units.0, units.1, units.2);
    }
    state
}

/// Every flight of the frame, with the track the session joined to it.
pub(crate) fn states(runtime: &RegionalRuntime, frame: &RegionalFrame) -> Vec<State> {
    let joined: BTreeMap<u128, u32> = frame
        .flights
        .iter()
        .filter_map(|f| f.view.as_ref().map(|view| (view.gufi, f.address)))
        .collect();
    let tracks: BTreeMap<u32, &ObservedTrack> = frame
        .surveillance
        .tracks
        .iter()
        .map(|track| (track.address, track))
        .collect();
    let of_view = |view: &SharedFlightView| {
        let extras = published_extras(&runtime.flights, view.gufi);
        let track = joined.get(&view.gufi).and_then(|a| tracks.get(a));
        state(view, extras, track.copied())
    };
    frame.flight_data.iter().map(of_view).collect()
}

#[derive(Default)]
struct Sent(BTreeMap<u128, State>);

impl Sent {
    /// The flights to publish of `now`: those that changed, one that is gone as dropped; with
    /// `full`, every one.
    fn changed(&mut self, now: &[State], full: bool) -> Vec<State> {
        let present: BTreeSet<u128> = now.iter().map(|state| state.gufi).collect();
        let mut out: Vec<State> = Vec::new();
        self.0.retain(|gufi, last| {
            let stays = present.contains(gufi);
            if !stays {
                out.push(State {
                    status: STATUS_DROPPED,
                    position: None,
                    ..*last
                });
            }
            stays
        });
        for state in now {
            let before = self.0.insert(state.gufi, *state);
            if full || before != Some(*state) {
                out.push(*state);
            }
        }
        out
    }
}

/// `ms` since 1970 as `YYYY-MM-DDThh:mm:ss.sssZ`.
fn iso(ms: i64) -> String {
    let (days, in_day) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let z = days.saturating_add(719_468);
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (s, milli) = (in_day / 1_000, in_day % 1_000);
    let (h, min, s) = (s / 3_600, s / 60 % 60, s % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{min:02}:{s:02}.{milli:03}Z")
}

/// A code as XML text or an attribute's value.
fn text(code: &[u8]) -> String {
    let code = oa_fixm::code_str(code).trim_end();
    code.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

/// `value` divided by ten to the `places`, with that many decimals.
fn decimal(value: i64, places: u32) -> String {
    let (scale, sign) = (10_u64.pow(places), if value < 0 { "-" } else { "" });
    let v = value.unsigned_abs();
    let width = places as usize;
    format!("{sign}{}.{:0width$}", v / scale, v % scale)
}

/// An attribute, when the code is held.
fn attribute(name: &str, code: &[u8]) -> String {
    match text(code) {
        value if value.is_empty() => value,
        value => format!(r#" {name}="{value}""#),
    }
}

/// A unit and its sector as the element `name`, when the unit is held.
fn unit(xml: &mut String, name: &str, pair: [u8; 8]) {
    let (code, sector) = (oa_fixm::unit_code(&pair), oa_fixm::sector_code(&pair));
    if !code.is_empty() {
        let code = attribute("unitIdentifier", code.as_bytes());
        let sector = attribute("sectorIdentifier", sector.as_bytes());
        let _ = write!(xml, "<{name}{code}{sector}/>");
    }
}

fn feet(xml: &mut String, name: &str, ft: i32) {
    let _ = write!(xml, r#"<{name} uom="FEET">{ft}</{name}>"#);
}

fn altitudes(xml: &mut String, state: &State) {
    let (form, a, b) = state.assigned;
    if form != of::ALT_NONE && form != of::ALT_NIL {
        xml.push_str("<assignedAltitude>");
        match form {
            of::ALT_SIMPLE => feet(xml, "simple", a),
            of::ALT_VFR_ON_TOP_PLUS => feet(xml, "vfrPlus", a),
            of::ALT_VFR => xml.push_str("<vfr/>"),
            of::ALT_BLOCK => {
                xml.push_str("<block>");
                feet(xml, "above", a);
                feet(xml, "below", b);
                xml.push_str("</block>");
            }
            _ => {
                let fix = attribute("fix", &state.fix);
                let _ = write!(xml, "<altFixAlt><point{fix}/>");
                feet(xml, "pre", a);
                feet(xml, "post", b);
                xml.push_str("</altFixAlt>");
            }
        }
        xml.push_str("</assignedAltitude>");
    }
    match state.interim {
        (of::ALT_SIMPLE, ft) => feet(xml, "interimAltitude", ft),
        (of::ALT_NIL, _) => xml.push_str(r#"<interimAltitude xsi:nil="true"/>"#),
        _ => {}
    }
}

fn en_route(xml: &mut String, state: &State) {
    xml.push_str("<enRoute>");
    let (step, from, to, accepted) = state.handoff;
    if step != of::HO_NONE {
        let event = match step {
            of::HO_ACCEPTED => "ACCEPTANCE",
            _ => "INITIATION",
        };
        let _ = write!(xml, r#"<boundaryCrossings><handoff event="{event}">"#);
        unit(xml, "acceptingUnit", accepted);
        unit(xml, "receivingUnit", to);
        unit(xml, "transferringUnit", from);
        xml.push_str("</handoff></boundaryCrossings>");
    }
    if state.beacon != 0 {
        let code = state.beacon;
        let _ = write!(
            xml,
            "<beaconCodeAssignment><currentBeaconCode>{code:04o}</currentBeaconCode></beaconCodeAssignment>"
        );
    }
    if let Some(p) = state.position {
        let _ = write!(xml, r#"<position positionTime="{}">"#, iso(p.time_ms));
        let gs = decimal(i64::try_from(p.gs_dkt).unwrap_or(0), 1);
        let _ = write!(
            xml,
            r#"<actualSpeed><surveillance uom="KNOTS">{gs}</surveillance></actualSpeed>"#
        );
        if let Some(ft) = p.altitude_ft {
            feet(xml, "altitude", ft);
        }
        let lat = decimal(i64::from(p.lat_e7), 7);
        let lon = decimal(i64::from(p.lon_e7), 7);
        let _ = write!(
            xml,
            r#"<position><location srsName="urn:ogc:def:crs:EPSG::4326"><pos>{lat} {lon}</pos></location></position>"#
        );
        let (x, y) = (decimal(p.vx_dkt, 1), decimal(p.vy_dkt, 1));
        let _ = write!(
            xml,
            r#"<trackVelocity><x uom="KNOTS">{x}</x><y uom="KNOTS">{y}</y></trackVelocity></position>"#
        );
    }
    xml.push_str("</enRoute>");
}

fn message(xml: &mut String, state: &State, time: &str) {
    let centre = attribute("centre", &state.centre);
    let _ = write!(
        xml,
        r#"<message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType"{centre} system="OpenATCA" timestamp="{time}">"#
    );
    let g = format!("{:032x}", state.gufi);
    let part = |from: usize, to: usize| g.get(from..to).unwrap_or("");
    let _ = write!(
        xml,
        r#"<gufi codeSpace="urn:uuid">{}-{}-{}-{}-{}</gufi>"#,
        part(0, 8),
        part(8, 12),
        part(12, 16),
        part(16, 20),
        part(20, 32)
    );
    if state.arrival != [0; 12] {
        let point = attribute("arrivalPoint", &state.arrival);
        let _ = write!(xml, "<arrival{point}/>");
    }
    unit(xml, "controllingUnit", state.owner);
    if state.departure != [0; 12] {
        let point = attribute("departurePoint", &state.departure);
        let _ = write!(xml, "<departure{point}/>");
    }
    en_route(xml, state);
    if state.callsign != [0; 8] {
        let callsign = attribute("aircraftIdentification", &state.callsign);
        let _ = write!(xml, "<flightIdentification{callsign}/>");
    }
    let status = match state.status {
        STATUS_PROPOSED => "PROPOSED",
        STATUS_ACTIVE => "ACTIVE",
        STATUS_COMPLETED => "COMPLETED",
        STATUS_CANCELLED => "CANCELLED",
        STATUS_DROPPED => "DROPPED",
        _ => "",
    };
    if !status.is_empty() {
        let _ = write!(xml, r#"<flightStatus fdpsFlightStatus="{status}"/>"#);
    }
    if state.address != 0 || state.aircraft_type != [0; 4] {
        xml.push_str("<aircraftDescription");
        if state.address != 0 {
            let _ = write!(xml, r#" aircraftAddress="{:06X}""#, state.address);
        }
        xml.push('>');
        if state.aircraft_type != [0; 4] {
            let code = text(&state.aircraft_type);
            let _ = write!(
                xml,
                "<aircraftType><icaoModelIdentifier>{code}</icaoModelIdentifier></aircraftType>"
            );
        }
        xml.push_str("</aircraftDescription>");
    }
    altitudes(xml, state);
    if state.plan_id != [0; 12] {
        let plan = attribute("identifier", &state.plan_id);
        let _ = write!(xml, "<flightPlan{plan}/>");
    }
    xml.push_str("</flight></message>");
}

/// One frame for the writing thread, and what a document's header says of it.
// A7.2: cold struct, size guard waived; one per frame.
struct Job {
    time_ms: i64,
    flights: Vec<State>,
    /// Frames the session made and the writing thread did not take.
    not_sent: u64,
}

/// The documents of one frame: a header of `name: value` lines, an empty line, the collection.
fn documents(job: &Job, flights: &[State], full: bool) -> Vec<Vec<u8>> {
    let time = iso(job.time_ms);
    let one = |part: &[State]| {
        let mut xml = format!(
            "content-type: application/xml\nsource: OpenATCA\ntimestamp: {time}\nflights: {}\nfull-state: {}\nframes-not-sent: {}\n\n",
            part.len(),
            full,
            job.not_sent
        );
        xml.push_str(r#"<?xml version="1.0" encoding="UTF-8"?><ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#);
        for state in part {
            message(&mut xml, state, &time);
        }
        xml.push_str("</ns5:MessageCollection>");
        xml.into_bytes()
    };
    if flights.is_empty() {
        return vec![one(&[])];
    }
    flights.chunks(PER_DOCUMENT).map(one).collect()
}

/// The writing thread: a subscriber that has just come is given the full state.
fn serve(server: &Server, jobs: &Receiver<Job>) {
    let mut sent = Sent::default();
    let mut known = BTreeSet::new();
    // The first document of an engine holds every flight, and says so.
    let mut first = true;
    while let Ok(job) = jobs.recv() {
        let connected: BTreeSet<u64> = server.connected().into_iter().collect();
        let full = std::mem::take(&mut first) || !connected.is_subset(&known);
        known = connected;
        let changed = sent.changed(&job.flights, full);
        for document in documents(&job, &changed, full) {
            server.publish(&document);
        }
    }
}

pub(crate) struct FixmOut {
    jobs: SyncSender<Job>,
    not_sent: u64,
}

impl FixmOut {
    pub(crate) fn bind(path: &Path) -> io::Result<FixmOut> {
        let config = Config {
            queue_depth: SUBSCRIBER_QUEUE,
            ..Config::default()
        };
        let server = Server::bind(path, config)?;
        let (jobs, taken) = sync_channel(QUEUE);
        std::thread::Builder::new()
            .name("fixm-out".into())
            .spawn(move || serve(&server, &taken))?;
        Ok(FixmOut { jobs, not_sent: 0 })
    }

    /// Gives the writing thread one frame's flights without waiting; a frame it has no room for
    /// is counted, and its changes go with the next.
    pub(crate) fn offer(&mut self, time_ns: i64, flights: Vec<State>) {
        let job = Job {
            time_ms: time_ns.div_euclid(1_000_000),
            flights,
            not_sent: self.not_sent,
        };
        if self.jobs.try_send(job).is_err() {
            self.not_sent = self.not_sent.saturating_add(1);
        }
    }
}

/// The connection as the check on training and live traffic knows it.
pub(crate) const LINK: Link<'static> = Link::Output {
    to: OutputTo::Live,
    name: "FIXM OUTPUT (OPENATCA_FIXM_OUT)",
};

/// Whether `OPENATCA_FIXM_OUT` names a socket.
pub(crate) fn named() -> bool {
    std::env::var_os(ENV).is_some()
}

/// Where the session of this thread publishes, and the frame that waits to go.
#[derive(Default)]
struct Out {
    path: Option<PathBuf>,
    open: Option<FixmOut>,
    held: Option<(i64, Vec<State>)>,
    /// The socket did not open: said once, until it has opened.
    failed: bool,
    untold: Option<io::ErrorKind>,
}

thread_local! {
    static OUT: RefCell<Out> = RefCell::new(Out {
        path: std::env::var_os(ENV).map(PathBuf::from),
        ..Out::default()
    });
}

/// Keeps a frame's flights until [`send`]; a training session keeps none (OA-TRN-005).
pub(crate) fn hold(mode: SessionMode, runtime: &RegionalRuntime, frame: &RegionalFrame) {
    OUT.with_borrow_mut(|out| {
        out.held = (out.path.is_some() && LinkGuard::new(mode).admit(&LINK).is_ok())
            .then(|| (frame.surveillance.time_ns, states(runtime, frame)));
    });
}

/// Sends what [`hold`] kept. An engine of a served session calls it where the frame is given to
/// the displays, once it has asked again that it serves. A socket that does not open is tried
/// again with the next frame.
pub fn send() {
    OUT.with_borrow_mut(|out| {
        let (Some((time_ns, flights)), Some(path)) = (out.held.take(), out.path.as_ref()) else {
            return;
        };
        if out.open.is_none() {
            match FixmOut::bind(path) {
                Ok(open) => (out.open, out.failed) = (Some(open), false),
                Err(error) => {
                    out.untold = (!out.failed).then_some(error.kind());
                    out.failed = true;
                }
            }
        }
        if let Some(open) = out.open.as_mut() {
            open.offer(time_ns, flights);
        }
    });
}

/// Why the socket did not open, the first time it did not.
pub(crate) fn take_failure() -> Option<io::ErrorKind> {
    OUT.with_borrow_mut(|out| out.untold.take())
}

/// Has the session of this thread publish at `path`.
#[cfg(test)]
pub(crate) fn publish_at(path: &Path) {
    OUT.set(Out {
        path: Some(path.to_owned()),
        ..Out::default()
    });
}

#[cfg(test)]
#[path = "fixm_out_tests.rs"]
mod tests;

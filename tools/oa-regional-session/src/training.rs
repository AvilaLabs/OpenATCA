//! The session's training mode (row w6-09, OA-TRN-001 to OA-TRN-020, OA-REG-125 to OA-REG-130).
//! Shell (RULESET B1, B3, B7).
//!
//! A session is live or in training. The mode is chosen at the start and never changes while the
//! session runs: it is the first record of the input log ([`crate::input_log::LogInput::Training`])
//! and the runtime takes it before its first cutoff, once. A training session takes its traffic
//! from the simulator here, aircraft flown by [`oa_pilot_sim`], and answers the controller's
//! entries the way a pilot and a neighbouring position do, after a stated delay. Every frame of it
//! says TRAINING (status kind 26), and a check keeps it apart from live traffic: a session that
//! is in training refuses any live input source, any output to a live consumer and any live
//! node-network link, and a live session refuses simulated input, each with a reason and counted
//! ([`LinkGuard`]).
//!
//! The simulator is not `oa-sensorsim`: that crate is a measurement tool, and no product program
//! may link one. The traffic is position reports of a stated accuracy with no noise, flown by the
//! pilot model of the web demo (OA-DEMO-008), one cutoff a second.

use crate::operator::{
    make_command, parse_recording, selected_target, PendingCommand, RecordedBatch,
};
use oa_display::console::{PilotEntry, SPEED_MAX_KT, SPEED_MIN_KT};
use oa_display::interaction::{Intent, TargetView};
use oa_pilot_sim::{Clearance, Fix, Pilot, Sector};
use std::fmt::Write as _;

mod state;
pub(crate) use state::{session_state_decode, session_state_encode};

/// A session is live or in training; chosen at the start, never changed while it runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionMode {
    #[default]
    Live,
    Training,
}

impl SessionMode {
    pub const fn is_training(self) -> bool {
        matches!(self, Self::Training)
    }

    /// The word the session's settings and manifest give for the mode.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Live => "RECORDED_REPLAY",
            Self::Training => "TRAINING",
        }
    }
}

/// The runtime's record of its mode: chosen at most once, and not after the first cutoff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionState {
    mode: SessionMode,
    chosen: bool,
    running: bool,
}

impl SessionState {
    pub const fn mode(&self) -> SessionMode {
        self.mode
    }

    /// Chooses the mode. Refused, and nothing changes, once a mode was chosen or a cutoff was
    /// taken: a session does not change from live to training or back while it runs.
    pub fn choose(&mut self, mode: SessionMode) -> Result<(), String> {
        if self.chosen || self.running {
            return Err(
                "session mode cannot change while running; end the session and start another"
                    .into(),
            );
        }
        self.mode = mode;
        self.chosen = true;
        Ok(())
    }

    /// The first cutoff fixes the mode as it stands.
    pub fn start_running(&mut self) {
        self.running = true;
    }

    /// Whether a cutoff was taken.
    pub const fn running(&self) -> bool {
        self.running
    }
}

/// The scope's status text in every frame of a training session (kind 26).
pub const TRAINING_TEXT: &str = "TRAINING";
/// A refusal of an input that is not simulated, followed by its name.
pub const REFUSE_LIVE_INPUT: &str = "TRAINING REFUSES LIVE INPUT: ";
/// A refusal of an output to a consumer outside the session, followed by its name.
pub const REFUSE_LIVE_OUTPUT: &str = "TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: ";
/// A refusal of a link to the node network, followed by its name.
pub const REFUSE_LIVE_NODE: &str = "TRAINING REFUSES A LIVE NODE LINK: ";
/// A refusal of a simulated input by a live session, followed by its name.
pub const REFUSE_SIMULATED: &str = "A LIVE SESSION REFUSES SIMULATED INPUT: ";
/// A refusal of an entry that only training takes, followed by its word.
pub const REFUSE_TRAINING_ENTRY: &str = "TRAINING ENTRY IN A LIVE SESSION: ";

/// The longest name a refusal text carries; a longer one is cut.
const MAX_NAME_BYTES: usize = 60;

/// Where an input comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSource {
    /// The simulator's traffic, or a recording the simulator wrote.
    Simulated,
    /// A real feed or a recording of one.
    Live,
}

/// Where an output goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputTo {
    /// The session's own scope, files and log.
    Own,
    /// A consumer outside the session that takes it as live.
    Live,
}

/// One connection of the session, declared before it is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link<'a> {
    Input {
        source: InputSource,
        name: &'a str,
    },
    Output {
        to: OutputTo,
        name: &'a str,
    },
    /// A link to a node of the node network (the spare following the log is one).
    Node {
        name: &'a str,
    },
}

/// What a refusal was for; the index of [`LinkGuard::counts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalKind {
    LiveInput,
    LiveOutput,
    LiveNode,
    SimulatedInput,
    TrainingEntry,
}

/// How many kinds of refusal there are.
pub const REFUSAL_KINDS: usize = 5;

impl RefusalKind {
    const fn slot(self) -> usize {
        match self {
            Self::LiveInput => 0,
            Self::LiveOutput => 1,
            Self::LiveNode => 2,
            Self::SimulatedInput => 3,
            Self::TrainingEntry => 4,
        }
    }

    const fn prefix(self) -> &'static str {
        match self {
            Self::LiveInput => REFUSE_LIVE_INPUT,
            Self::LiveOutput => REFUSE_LIVE_OUTPUT,
            Self::LiveNode => REFUSE_LIVE_NODE,
            Self::SimulatedInput => REFUSE_SIMULATED,
            Self::TrainingEntry => REFUSE_TRAINING_ENTRY,
        }
    }
}

/// A connection or entry the mode refuses, with the reason as the text the technician reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub kind: RefusalKind,
    pub text: String,
}

fn refusal(kind: RefusalKind, name: &str) -> Refusal {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .take(MAX_NAME_BYTES)
        .collect();
    Refusal {
        kind,
        text: format!("{}{name}", kind.prefix()),
    }
}

/// The check that keeps training and live traffic apart (OA-TRN-005 to OA-TRN-009). One guard is
/// made for the mode of the session, or of the log a tool is shown; every connection is declared
/// to it before it is opened and every refusal is counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkGuard {
    mode: SessionMode,
    counts: [u64; REFUSAL_KINDS],
}

impl LinkGuard {
    pub const fn new(mode: SessionMode) -> Self {
        Self {
            mode,
            counts: [0; REFUSAL_KINDS],
        }
    }

    pub const fn mode(&self) -> SessionMode {
        self.mode
    }

    /// The refusals so far, by [`RefusalKind`] in the order of its variants.
    pub const fn counts(&self) -> [u64; REFUSAL_KINDS] {
        self.counts
    }

    /// The refusals so far, all kinds.
    pub fn total(&self) -> u64 {
        self.counts.iter().fold(0, |sum, n| sum.saturating_add(*n))
    }

    fn refuse(&mut self, kind: RefusalKind, name: &str) -> Refusal {
        if let Some(count) = self.counts.get_mut(kind.slot()) {
            *count = count.saturating_add(1);
        }
        refusal(kind, name)
    }

    /// Takes the connection, or refuses it with its reason and counts the refusal. Training
    /// admits a simulated input and the session's own outputs and nothing else; a live session
    /// admits everything but a simulated input.
    pub fn admit(&mut self, link: &Link<'_>) -> Result<(), Refusal> {
        let training = self.mode.is_training();
        match *link {
            Link::Input { source, name } => match (training, source) {
                (true, InputSource::Live) => Err(self.refuse(RefusalKind::LiveInput, name)),
                (false, InputSource::Simulated) => {
                    Err(self.refuse(RefusalKind::SimulatedInput, name))
                }
                _ => Ok(()),
            },
            Link::Output { to, name } => match (training, to) {
                (true, OutputTo::Live) => Err(self.refuse(RefusalKind::LiveOutput, name)),
                _ => Ok(()),
            },
            Link::Node { name } if training => Err(self.refuse(RefusalKind::LiveNode, name)),
            Link::Node { .. } => Ok(()),
        }
    }

    /// Every link declared, all of them checked and every refusal counted, so the technician is
    /// told all of them at once. `Err` holds the refusals in the order of the links.
    pub fn admit_all(&mut self, links: &[Link<'_>]) -> Result<(), Vec<Refusal>> {
        let refused: Vec<Refusal> = links
            .iter()
            .filter_map(|link| self.admit(link).err())
            .collect();
        if refused.is_empty() {
            Ok(())
        } else {
            Err(refused)
        }
    }

    /// An entry that only a training session takes (a word of the pilot), refused by a live one.
    pub fn admit_entry(&mut self, word: &str) -> Result<(), Refusal> {
        if self.mode.is_training() {
            Ok(())
        } else {
            Err(self.refuse(RefusalKind::TrainingEntry, word))
        }
    }
}

/// The refusals of [`LinkGuard::admit_all`] as one text for the technician's terminal.
pub fn refusals_text(refused: &[Refusal]) -> String {
    let texts: Vec<&str> = refused.iter().map(|r| r.text.as_str()).collect();
    format!(
        "{}; {} REFUSED; correct the options and start again",
        texts.join("; "),
        refused.len()
    )
}

/// The text of the refusal of `link` by a session in `mode`, for a caller that knows it is refused:
/// for a link the mode takes it is not empty, so it answers no question (`LinkGuard::admit` does).
pub(crate) fn refused_link(mode: SessionMode, link: &Link<'_>) -> String {
    let refused = LinkGuard::new(mode).admit(link).err();
    refusals_text(&refused.into_iter().collect::<Vec<_>>())
}

/// A line that begins with a pilot's word: the entry, or the word of a line that is not one.
pub type PilotWord = Result<PilotEntry, &'static str>;

/// The word of a pilot entry as typed.
pub fn pilot_word(word: PilotWord) -> &'static str {
    match word {
        Ok(PilotEntry::Heading(_)) => "HEADING",
        Ok(PilotEntry::Speed(_)) => "SPEED",
        Ok(PilotEntry::Resume) => "RESUME",
        Err(word) => word,
    }
}

/// Reads a line as [`parse_pilot`] does, keeping the word of one that is not a pilot entry.
pub fn read_pilot(fields: &[&str]) -> Option<PilotWord> {
    let parsed = parse_pilot(fields)?;
    let word = match fields.first() {
        Some(&"HEADING") => "HEADING",
        Some(&"SPEED") => "SPEED",
        _ => "RESUME",
    };
    Some(parsed.map_err(|_| word))
}

/// What a line that begins with `word` and is not a pilot entry is told: the grammar's own words.
pub fn pilot_reason(word: &str) -> String {
    // No word takes `?`, so the grammar always gives its reason.
    parse_pilot(&[word, "?"])
        .and_then(Result::err)
        .unwrap_or_default()
}

/// Reads a pilot entry (`HEADING n`, `SPEED n`, `RESUME`) with the demo's own grammar and bounds
/// (OA-DEMO-008): `None` for a line that is not one.
pub fn parse_pilot(fields: &[&str]) -> Option<Result<PilotEntry, String>> {
    use oa_display::console::{parse_demo, DemoAction};
    if !matches!(fields.first(), Some(&("HEADING" | "SPEED" | "RESUME"))) {
        return None;
    }
    Some(match parse_demo(&fields.join(" ")) {
        Ok(DemoAction::Pilot(entry)) => Ok(entry),
        Ok(_) => Err("not a pilot entry".into()),
        Err(reason) => Err(reason),
    })
}

pub use crate::input::recording_is_simulated;

/// The bytes of a recording a live session reads (OA-TRN-008): every reader of a recording gets its
/// rows from here, which refuses one with a `SIMULATED` line before any row, as the text the
/// technician reads.
pub fn live_recording_bytes<'a>(
    bytes: &'a [u8],
    name: &str,
) -> Result<std::borrow::Cow<'a, [u8]>, String> {
    crate::input::recording_bytes(bytes).map_err(|_| {
        refused_link(
            SessionMode::Live,
            &Link::Input {
                source: InputSource::Simulated,
                name,
            },
        )
    })
}

/// The kind byte of the training record of the input log, which is its first record.
pub const TRAINING_RECORD_KIND: u8 = 50;

/// The bytes of a log that [`log_head_is_training`] looks at.
pub const LOG_HEAD_BYTES: usize = 49;

/// Whether the head of an input log, its first 49 bytes, is the header and the head of a training
/// record, or the header of a later file of such a log: a log that began as a training session
/// (OA-TRN-010).
pub fn log_head_is_training(head: &[u8]) -> bool {
    const HEADER_BYTES: usize = 40;
    const KIND_AT: usize = HEADER_BYTES + 8;
    /// Where the header of a file after the first says it, behind the file's number.
    const NEXT_MODE_AT: usize = HEADER_BYTES + 4;
    if head.starts_with(crate::input_log_set::NEXT_MAGIC) {
        return head.get(NEXT_MODE_AT) == Some(&1);
    }
    head.get(..8) == Some(&b"OAINLOG2"[..]) && head.get(KIND_AT) == Some(&TRAINING_RECORD_KIND)
}

/// The most aircraft a scenario has, the most the session tracks at once.
pub const MAX_AIRCRAFT: usize = 32;
/// The most bytes of a scenario file.
pub const MAX_SCENARIO_BYTES: usize = 16 * 1024;
/// The time of the first cutoff, milliseconds.
pub const START_MS: i64 = 1_000;
/// The time a neighbouring position takes to accept a handoff offered to it, milliseconds. A
/// demo assumption: there is no real neighbour (as OA-DEMO-009).
pub const HANDOFF_ACCEPT_DELAY_MS: i64 = 10_000;
/// How long past its time an acceptance is tried again, when the flight is not in the view.
pub const HANDOFF_GIVE_UP_MS: i64 = 30_000;
/// The altitudes the pilot is given to fly: the sector of the training scenario.
pub const SECTOR: Sector = Sector {
    floor_ft: 0,
    ceiling_ft: 45_000,
};
/// The most bytes of generated traffic the session keeps as a recording.
const MAX_KEPT_BYTES: usize = 8 * 1024 * 1024;

/// One aircraft of a scenario.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AircraftSpec {
    pub callsign: String,
    pub address: u32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub altitude_ft: i32,
    pub speed_kt: u16,
    pub heading_deg: u16,
    /// The position (1 or 2) that holds the flight.
    pub owner_unit: u8,
}

/// The aircraft a training session starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scenario {
    pub aircraft: Vec<AircraftSpec>,
}

fn field_error(line: usize, what: &str) -> String {
    format!("scenario line {line}: {what}; correct the scenario and start again")
}

fn number<T: std::str::FromStr>(line: usize, name: &str, text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| field_error(line, &format!("{name} is not a whole number")))
}

fn spec_of(line: usize, fields: &[&str]) -> Result<AircraftSpec, String> {
    let [_, callsign, address, lat, lon, altitude, speed, heading, unit] = fields else {
        return Err(field_error(line, "an AIRCRAFT line has nine fields"));
    };
    if callsign.is_empty()
        || callsign.len() > 8
        || !callsign.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(field_error(line, "callsign is 1 to 8 letters or digits"));
    }
    let address = u32::from_str_radix(address, 16)
        .ok()
        .filter(|a| (1..=0x00ff_ffff).contains(a))
        .ok_or_else(|| field_error(line, "address is 1 to FFFFFF in hexadecimal"))?;
    let (lat_e7, lon_e7): (i32, i32) = (
        number(line, "latitude", lat)?,
        number(line, "longitude", lon)?,
    );
    if !(-900_000_000..=900_000_000).contains(&lat_e7)
        || !(-1_800_000_000..=1_800_000_000).contains(&lon_e7)
    {
        return Err(field_error(line, "position is outside the globe"));
    }
    let altitude_ft: i32 = number(line, "altitude", altitude)?;
    if !crate::input::altitude_in_bounds(altitude_ft)
        || !(SECTOR.floor_ft..=SECTOR.ceiling_ft).contains(&altitude_ft)
    {
        return Err(field_error(
            line,
            "altitude is outside the training sector (0 to 45000 ft)",
        ));
    }
    let speed_kt: u16 = number(line, "speed", speed)?;
    if !(SPEED_MIN_KT..=SPEED_MAX_KT).contains(&speed_kt) {
        return Err(field_error(line, "speed is 100 to 500 knots"));
    }
    let heading_deg: u16 = number(line, "heading", heading)?;
    if heading_deg > 359 {
        return Err(field_error(line, "heading is 0 to 359 degrees"));
    }
    let owner_unit: u8 = number(line, "position", unit)?;
    if !(1..=2).contains(&owner_unit) {
        return Err(field_error(line, "position is 1 or 2"));
    }
    Ok(AircraftSpec {
        callsign: (*callsign).to_owned(),
        address,
        lat_e7,
        lon_e7,
        altitude_ft,
        speed_kt,
        heading_deg,
        owner_unit,
    })
}

/// Reads a scenario: the line `OA-TRAINING<TAB>1`, then one `AIRCRAFT` line for each aircraft
/// (`AIRCRAFT callsign address lat_e7 lon_e7 altitude_ft speed_kt heading_deg position`, tab
/// separated). Blank lines and lines that start with `#` are skipped.
pub fn parse_scenario(bytes: &[u8]) -> Result<Scenario, String> {
    if bytes.len() > MAX_SCENARIO_BYTES {
        return Err("scenario exceeds 16 KiB; shorten the scenario and start again".into());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "scenario is not UTF-8; correct the scenario and start again".to_owned())?;
    let mut lines = text.lines();
    if lines.next() != Some("OA-TRAINING\t1") {
        return Err("expected OA-TRAINING header; check that the file is a scenario".into());
    }
    let mut aircraft: Vec<AircraftSpec> = Vec::new();
    for (index, line) in lines.enumerate() {
        let number = index.saturating_add(2);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.first() != Some(&"AIRCRAFT") {
            return Err(field_error(number, "only AIRCRAFT lines are known"));
        }
        if aircraft.len() >= MAX_AIRCRAFT {
            return Err(field_error(number, "a scenario has at most 32 aircraft"));
        }
        let spec = spec_of(number, &fields)?;
        if aircraft.iter().any(|a| a.address == spec.address) {
            return Err(field_error(number, "address is already in the scenario"));
        }
        aircraft.push(spec);
    }
    if aircraft.is_empty() {
        return Err("scenario has no aircraft; put at least one AIRCRAFT line in it".into());
    }
    Ok(Scenario { aircraft })
}

/// One simulated aircraft and its pilot.
#[derive(Clone, Debug)]
struct Sim {
    spec: AircraftSpec,
    gufi: u128,
    plan: String,
    pilot: Pilot,
    fix: Fix,
}

/// A handoff offered to a neighbouring position, which accepts it at `due_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Acceptance {
    due_ms: i64,
    address: u32,
    unit: u32,
}

/// The simulator of a training session: its aircraft, their pilots and the neighbouring
/// positions, one cutoff at a time. Every number it makes is a function of the scenario and the
/// entries given it, so a session replays from its input log.
#[derive(Clone, Debug)]
pub struct Trainer {
    sims: Vec<Sim>,
    /// The time of the newest cutoff built, milliseconds; 0 before the first.
    now_ms: i64,
    built: usize,
    acceptances: Vec<Acceptance>,
    said: Vec<String>,
    /// The traffic built so far as a recording that says it is simulated.
    kept: String,
    kept_full: bool,
    /// The last sequence number given to a position report and to a flight row: each source's
    /// numbers rise across the whole run, so the recording kept is one a session can read.
    surveillance_seq: u64,
    flight_seq: u64,
}

/// The east and north speed of a fix in millimetres a second.
fn velocity_mmps(fix: &Fix) -> (i32, i32) {
    let speed = f64::from(fix.ground_speed_dkt) * 0.1 * 1852.0 / 3600.0 * 1000.0;
    let track = f64::from(fix.track_ddeg) * 0.1 * (core::f64::consts::PI / 180.0);
    let (sin, cos) = oa_math::sin_cos(track);
    ((speed * sin).round() as i32, (speed * cos).round() as i32)
}

impl Trainer {
    pub fn new(scenario: &Scenario) -> Self {
        let sims = scenario
            .aircraft
            .iter()
            .enumerate()
            .map(|(at, spec)| {
                let start = Fix {
                    at_ms: START_MS,
                    lat_e7: spec.lat_e7,
                    lon_e7: spec.lon_e7,
                    altitude_ft: spec.altitude_ft,
                    ground_speed_dkt: spec.speed_kt.saturating_mul(10),
                    track_ddeg: spec.heading_deg.saturating_mul(10),
                    vertical_rate_fpm: 0,
                };
                Sim {
                    gufi: (1u128 << 100) | u128::from(spec.address),
                    plan: format!("PLAN{:08}", at.saturating_add(1)),
                    pilot: Pilot::new(start, SECTOR),
                    fix: start,
                    spec: spec.clone(),
                }
            })
            .collect();
        Self {
            sims,
            now_ms: 0,
            built: 0,
            acceptances: Vec::new(),
            said: Vec::new(),
            kept: String::from("OA-RS\t1\nSIMULATED\t1\n"),
            kept_full: false,
            surveillance_seq: 0,
            flight_seq: 0,
        }
    }

    /// The time of the newest cutoff built, milliseconds.
    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    /// The cutoffs built.
    pub fn built(&self) -> usize {
        self.built
    }

    /// The traffic built so far as a recording; its second line says it is simulated, so a live
    /// session refuses it (OA-TRN-008). Cut where it reached [`MAX_KEPT_BYTES`].
    pub fn recording_text(&self) -> &str {
        &self.kept
    }

    fn row(out: &mut String, receipt_ms: i64, seq: u64, sim: &Sim, source: &str, body: &str) {
        let ns = receipt_ms.saturating_mul(1_000_000);
        let _ = writeln!(
            out,
            "v1\t{ns}\t{ns}\t{seq}\t{source}\t{:032X}\t{:06X}\tZAU1\t{body}",
            sim.gufi, sim.spec.address
        );
    }

    /// The rows of the next cutoff, one second on: every pilot flies a second and every aircraft
    /// is reported (the first cutoff reports the start and gives the flights their plans,
    /// identity, altitude and owner).
    fn next_rows(&mut self) -> String {
        let first = self.built == 0;
        let at_ms = if first {
            START_MS
        } else {
            self.now_ms.saturating_add(oa_pilot_sim::STEP_MS)
        };
        if !first {
            for sim in &mut self.sims {
                let (fix, backs) = sim.pilot.step();
                sim.fix = fix;
                for back in backs.iter() {
                    self.said
                        .push(back.text(&sim.spec.callsign).as_str().to_owned());
                }
            }
        }
        let mut out = String::from("OA-RS\t1\n");
        for sim in &self.sims {
            self.surveillance_seq = self.surveillance_seq.saturating_add(1);
            let (east, north) = velocity_mmps(&sim.fix);
            let body = format!(
                "POS\t{}\t{}\t{}\t{east}\t{north}\t{}\tCALLSIGN\t{}\tACCURACY\t10000\t2000\t0\tOK",
                sim.fix.lat_e7,
                sim.fix.lon_e7,
                sim.fix.altitude_ft,
                sim.fix.vertical_rate_fpm,
                sim.spec.callsign
            );
            Self::row(
                &mut out,
                at_ms,
                self.surveillance_seq,
                sim,
                "SURVEILLANCE",
                &body,
            );
        }
        if first {
            for sim in &self.sims {
                let bodies = [
                    format!("FLIGHT\tPLAN\t{}\t2", sim.plan),
                    "FLIGHT\tADDRESS".to_owned(),
                    format!("FLIGHT\tASSIGNED\t{}", sim.spec.altitude_ft),
                    format!("FLIGHT\tOWNER\tSECTOR{}", sim.spec.owner_unit),
                    format!("FLIGHT\tIDENTITY\t{}\tKAAA\tKBBB", sim.spec.callsign),
                ];
                for body in &bodies {
                    self.flight_seq = self.flight_seq.saturating_add(1);
                    Self::row(&mut out, at_ms, self.flight_seq, sim, "FLIGHT", body);
                }
            }
        }
        self.now_ms = at_ms;
        out
    }

    /// The next cutoff of traffic as the session reads a recording's receipt group.
    pub fn next_batch(&mut self) -> Result<RecordedBatch, String> {
        let rows = self.next_rows();
        self.built = self.built.saturating_add(1);
        if !self.kept_full {
            let body = rows.strip_prefix("OA-RS\t1\n").unwrap_or(&rows);
            if self.kept.len().saturating_add(body.len()) > MAX_KEPT_BYTES {
                self.kept_full = true;
            } else {
                self.kept.push_str(body);
            }
        }
        let mut batches = parse_recording(rows.as_bytes())?;
        match (batches.pop(), batches.is_empty()) {
            (Some(batch), true) => Ok(batch),
            _ => Err("training traffic is not one receipt group; REPORT TO TECHNICIAN".into()),
        }
    }

    fn sim_at(&mut self, address: u32) -> Option<&mut Sim> {
        self.sims.iter_mut().find(|s| s.spec.address == address)
    }

    /// The pilot of the aircraft at `address` is given a clearance now; it acts on it after its
    /// delay and reads it back then. `Err` names why the pilot took none.
    fn clear(&mut self, address: u32, clearance: Clearance) -> Result<String, String> {
        let now = self.now_ms;
        let sim = self
            .sim_at(address)
            .ok_or("no training aircraft at that address")?;
        match sim.pilot.clear(clearance, now) {
            Ok(()) => Ok(sim.spec.callsign.clone()),
            Err(why) => Err(format!("{} UNABLE: {}", sim.spec.callsign, why.text())),
        }
    }

    /// A typed pilot entry for the aircraft at `address`: the line the console shows for it. The
    /// readback comes after the pilot's delay, as a line of [`Self::take_said`].
    pub fn pilot_entry(&mut self, address: u32, entry: PilotEntry) -> Result<String, String> {
        let clearance = match entry {
            PilotEntry::Heading(d) => Clearance::Heading(d),
            PilotEntry::Speed(kt) => Clearance::Speed(kt),
            PilotEntry::Resume => Clearance::Resume,
        };
        let callsign = self.clear(address, clearance)?;
        Ok(match entry {
            PilotEntry::Heading(d) => format!("{callsign} HEADING {d:03}"),
            PilotEntry::Speed(kt) => format!("{callsign} SPEED {kt}"),
            PilotEntry::Resume => format!("{callsign} RESUME"),
        })
    }

    /// An entry the session accepted for the aircraft at `address`, made by `actor`: an assigned
    /// or interim altitude is given to the pilot, and a handoff offered to a position is accepted
    /// by that position after [`HANDOFF_ACCEPT_DELAY_MS`]. Any other entry is not answered.
    pub fn note_entry(&mut self, address: u32, intent: Intent) {
        match intent {
            Intent::SetAssignedAltitude(ft) | Intent::SetInterimAltitude(ft) => {
                if let Err(unable) = self.clear(address, Clearance::Altitude(ft)) {
                    self.said.push(unable);
                }
            }
            Intent::OfferHandoff(unit) if (1..=2).contains(&unit) => {
                self.acceptances.retain(|a| a.address != address);
                self.acceptances.push(Acceptance {
                    due_ms: self.now_ms.saturating_add(HANDOFF_ACCEPT_DELAY_MS),
                    address,
                    unit,
                });
            }
            Intent::CancelHandoff(_) => self.acceptances.retain(|a| a.address != address),
            _ => {}
        }
    }

    /// The acceptances whose time is not after the next cutoff, as commands of the neighbouring
    /// position made from the newest view of the flight, at most `room` of them. One whose flight
    /// the view does not hold
    /// is tried again until [`HANDOFF_GIVE_UP_MS`] past its time, then said to be dropped.
    pub fn due_acceptances(
        &mut self,
        views: &[TargetView],
        view_sequence: u32,
        ordinal: u64,
        room: usize,
    ) -> Vec<PendingCommand> {
        let next_ms = if self.built == 0 {
            START_MS
        } else {
            self.now_ms.saturating_add(oa_pilot_sim::STEP_MS)
        };
        let mut commands = Vec::new();
        let mut kept = Vec::new();
        for acceptance in core::mem::take(&mut self.acceptances) {
            // One not yet due, or with no room left in the queue, waits for the next cutoff.
            if acceptance.due_ms > next_ms || commands.len() >= room {
                kept.push(acceptance);
                continue;
            }
            let made = selected_target(views, acceptance.address, view_sequence).and_then(|s| {
                make_command(
                    s,
                    acceptance.unit,
                    Intent::AcceptHandoff(acceptance.unit),
                    ordinal,
                )
            });
            match made {
                Ok(command) => commands.push(command),
                Err(_) if next_ms.saturating_sub(acceptance.due_ms) <= HANDOFF_GIVE_UP_MS => {
                    kept.push(acceptance);
                }
                Err(_) => {
                    let callsign = self
                        .sims
                        .iter()
                        .find(|s| s.spec.address == acceptance.address)
                        .map_or("?", |s| s.spec.callsign.as_str());
                    self.said.push(format!(
                        "{callsign} HANDOFF NOT ACCEPTED, FLIGHT NOT IN VIEW"
                    ));
                }
            }
        }
        self.acceptances = kept;
        commands
    }

    /// The lines the pilots said since the last call, oldest first.
    pub fn take_said(&mut self) -> Vec<String> {
        core::mem::take(&mut self.said)
    }
}

/// The entries of `queued` that the frame's dispatches accepted, paired as the console pairs
/// them (the dispatches are in the order of the queue). An entry that waits for its record has
/// no result yet and is not among them.
pub(crate) fn accepted_entries<'a>(
    queued: &'a [PendingCommand],
    dispatches: &[crate::commands::Dispatch],
) -> Vec<&'a PendingCommand> {
    let mut waiting = queued.iter().peekable();
    let mut accepted = Vec::new();
    for dispatch in dispatches {
        let Some(command) = waiting.next_if(|c| c.request == dispatch.request) else {
            continue;
        };
        if dispatch.refusal.is_empty()
            && dispatch.pending_ticket.is_none()
            && dispatch.result == oa_display::interaction::ENTRY_MESSAGES.accepted
        {
            accepted.push(command);
        }
    }
    accepted
}

#[cfg(test)]
#[path = "training_tests.rs"]
mod tests;

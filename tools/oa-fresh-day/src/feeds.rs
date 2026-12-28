//! The recorded feeds as the shadow comparison reads them (docs/design/SHADOW_COMPARISON.md,
//! "What each feed publishes"): the STDDS TAIS records with their flight plan fields, the SFDPS
//! flight rows, and the ADS-B reports of the clip, each cut to a window of receive time.
//!
//! A capture is a folder `rec/` of `.oaf.gz` recordings named by the time of their first frame
//! (`scds-sfdps-20261124T000105Z-0001.oaf.gz`); a recording that ends before the window, or the
//! next of which starts before it, is not opened. Every open goes through the sealed guard.

use crate::centre::Centre;
use crate::stdds_extract::{source_files, GzRead, Track};
use oa_feed::frame::Kind;
use oa_fixm::{Events, Field};
use oa_stdds::{new_stats, parse_message, Limits, Message, TaisRecord};
use oa_xml::Parser;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// A half-open window of receive time, Unix ns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub from_ns: i64,
    pub to_ns: i64,
}

impl Window {
    pub fn contains(&self, ns: i64) -> bool {
        self.from_ns <= ns && ns < self.to_ns
    }
}

/// Days from 1970-01-01 to a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The start time, Unix ns, a recording's name carries (`...-20261124T000105Z-0001.oaf.gz`).
pub fn name_start_ns(path: &Path) -> Option<i64> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let at = name.find('T').filter(|i| *i >= 8)?;
    let date = name.get(at - 8..at)?;
    let time = name.get(at + 1..at + 7)?;
    if !date.bytes().all(|b| b.is_ascii_digit()) || !time.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |s: &str| s.parse::<i64>().ok();
    let (y, mo, d) = (
        n(date.get(0..4)?)?,
        n(date.get(4..6)?)?,
        n(date.get(6..8)?)?,
    );
    let (h, mi, s) = (
        n(time.get(0..2)?)?,
        n(time.get(2..4)?)?,
        n(time.get(4..6)?)?,
    );
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s;
    secs.checked_mul(1_000_000_000)
}

/// The `.oaf.gz` files directly in `dir`, by name, through the guard's walk.
fn files_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let walk = oa_sealed::walk_unsealed(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut files: Vec<PathBuf> = walk
        .files
        .into_iter()
        .filter(|p| p.parent() == Some(dir))
        .filter(|p| p.to_string_lossy().ends_with(".oaf.gz"))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("{}: no .oaf.gz files", dir.display()));
    }
    Ok(files)
}

/// Those of `files`, a capture's recordings in name order, that can hold frames of `window`, by
/// the rule of [`recordings_for`]; no file is opened.
pub fn reaching(files: &[PathBuf], window: Window) -> Vec<PathBuf> {
    let starts: Vec<Option<i64>> = files.iter().map(|f| name_start_ns(f)).collect();
    let mut out = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let start = starts.get(i).copied().flatten();
        let next = starts.get(i + 1).copied().flatten();
        if start.is_some_and(|s| s >= window.to_ns) || next.is_some_and(|n| n <= window.from_ns) {
            continue;
        }
        out.push(f.clone());
    }
    out
}

/// The recordings of a capture folder (a day folder with `rec/`, or the folder of the files
/// itself) that can hold frames of `window`: each runs from its own
/// start to the next one's, so one whose successor starts at or before the window, or which
/// itself starts at or after its end, is left out. A name with no time is kept.
pub fn recordings_for(dir: &Path, window: Window) -> Result<Vec<PathBuf>, String> {
    let files = if dir.join("rec").is_dir() {
        source_files(dir)?
    } else {
        files_in(dir)?
    };
    let out = reaching(&files, window);
    if out.is_empty() {
        return Err(format!(
            "{}: no recording reaches the window",
            dir.display()
        ));
    }
    Ok(out)
}

/// What reading one feed saw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadCounts {
    pub frames_in_window: u64,
    pub damaged_frames: u64,
    pub unreadable: u64,
    /// Frame time of the first and last frame in the window.
    pub first_ns: Option<i64>,
    pub last_ns: Option<i64>,
}

impl ReadCounts {
    fn note(&mut self, ns: i64) {
        self.frames_in_window += 1;
        self.first_ns = Some(self.first_ns.map_or(ns, |f| f.min(ns)));
        self.last_ns = Some(self.last_ns.map_or(ns, |l| l.max(ns)));
    }
}

fn open_gz(path: &Path) -> Result<GzRead<std::fs::File>, String> {
    let file = oa_sealed::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(GzRead::new(file))
}

/// What `read_stdds` hands its caller for each record: the record, the producing TRACON, and the
/// text of the record.
pub type StddsFn<'a> = dyn FnMut(&TaisRecord, [u8; 8], &[u8], i64) + 'a;

/// Calls `f` with every TAIS record of the STDDS recordings whose frame time is in the window,
/// the producing TRACON, and the text of the record. Returns the parser's own statistics beside the counts.
pub fn read_stdds(
    files: &[PathBuf],
    window: Window,
    f: &mut StddsFn<'_>,
    other: &mut dyn FnMut(oa_stdds::Kind, &[u8]),
) -> Result<(ReadCounts, oa_stdds::Stats), String> {
    let mut counts = ReadCounts::default();
    let mut parser = Parser::new(oa_xml::Limits::default()).map_err(|e| format!("xml: {e:?}"))?;
    let mut stats = new_stats();
    let limits = Limits::new(oa_sealed::sealed_drop_window());
    for path in files {
        let mut gz = open_gz(path)?;
        let bad = oa_feed::stream::read_frames(&mut gz, &mut |frame| {
            if frame.kind != Kind::Message || !window.contains(frame.recv_unix_ns) {
                return;
            }
            counts.note(frame.recv_unix_ns);
            match parse_message(&mut parser, frame.payload, &limits, &mut stats) {
                Ok(Message::Tais(m)) => {
                    for r in &m.records {
                        f(
                            r,
                            m.src,
                            record_text(frame.payload, r.offset),
                            frame.recv_unix_ns,
                        );
                    }
                }
                Ok(Message::Other(kind)) => other(kind, frame.payload),
                Ok(_) => {}
                Err(_) => counts.unreadable += 1,
            }
        })
        .map_err(|e| format!("{}: {e}", path.display()))?;
        counts.damaged_frames += bad;
    }
    Ok((counts, stats))
}

/// The text of the `record` element whose name starts at `offset` of the message: up to its end
/// tag. Empty when the offset does not point into the message. Schema text and values: the
/// callers read named elements out of it and keep none of it.
pub fn record_text(payload: &[u8], offset: u32) -> &[u8] {
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let Some(rest) = payload.get(start..) else {
        return &[];
    };
    let end = find(rest, b"</record>").unwrap_or(rest.len());
    rest.get(..end).unwrap_or(&[])
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The text of the first element `<tag>..</tag>` in `xml`, no attributes. Empty element: `Some("")`.
pub fn tag_text<'a>(xml: &'a [u8], tag: &str) -> Option<&'a [u8]> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let at = find(xml, open.as_bytes())? + open.len();
    let rest = xml.get(at..)?;
    let end = find(rest, close.as_bytes())?;
    rest.get(..end)
}

/// A 64-bit FNV-1a hash of a text: the key by which a STARS GUFI and the SFDPS one are paired.
pub fn text_key(text: &[u8]) -> u64 {
    text.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The local names of the elements of an XML text, in order: schema text, never a message value.
pub fn element_names(xml: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(p) = xml
        .get(at..)
        .and_then(|r| r.iter().position(|b| *b == b'<'))
    {
        at += p + 1;
        let rest = xml.get(at..).unwrap_or(&[]);
        if rest.first().is_some_and(|b| b.is_ascii_alphabetic()) {
            let end = rest
                .iter()
                .position(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
                .unwrap_or(rest.len());
            let name = String::from_utf8_lossy(rest.get(..end).unwrap_or(&[])).into_owned();
            out.push(name.rsplit(':').next().unwrap_or("").to_string());
        }
    }
    out
}

/// The name of the first element of an XML text (its root), without any prefix: schema text,
/// never a message value. Empty when the text has none.
pub fn root_name(xml: &[u8]) -> String {
    let mut at = 0usize;
    while let Some(p) = xml
        .get(at..)
        .and_then(|r| r.iter().position(|b| *b == b'<'))
    {
        at += p + 1;
        let rest = xml.get(at..).unwrap_or(&[]);
        if rest.first().is_some_and(|b| b.is_ascii_alphabetic()) {
            let end = rest
                .iter()
                .position(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
                .unwrap_or(rest.len());
            let name = String::from_utf8_lossy(rest.get(..end).unwrap_or(&[])).into_owned();
            return name.rsplit(':').next().unwrap_or("").to_string();
        }
    }
    String::new()
}

/// Calls `f` with the decoded SFDPS rows of every frame in the window: the event table, the
/// frame time. The decoder's statistics come back beside the counts.
pub fn read_sfdps(
    files: &[PathBuf],
    window: Window,
    f: &mut dyn FnMut(&Events, i64),
) -> Result<(ReadCounts, oa_fixm::Stats), String> {
    let mut counts = ReadCounts::default();
    let mut parser = Parser::new(oa_replay::doc_xml_limits()).map_err(|e| format!("xml: {e:?}"))?;
    let mut decoder = oa_fixm::Decoder::new(oa_replay::doc_fixm_limits());
    let mut events = oa_replay::new_doc_events();
    for path in files {
        let mut gz = open_gz(path)?;
        let bad = oa_feed::stream::read_frames(&mut gz, &mut |frame| {
            if frame.kind != Kind::Message || !window.contains(frame.recv_unix_ns) {
                return;
            }
            counts.note(frame.recv_unix_ns);
            let Ok(doc) = parser.parse(frame.payload) else {
                counts.unreadable += 1;
                return;
            };
            oa_fixm::clear_events(&mut events);
            if decoder
                .decode_prefix(&doc, frame.payload, &mut events)
                .is_err()
            {
                counts.unreadable += 1;
                return;
            }
            f(&events, frame.recv_unix_ns);
        })
        .map_err(|e| format!("{}: {e}", path.display()))?;
        counts.damaged_frames += bad;
    }
    Ok((counts, decoder.stats().clone()))
}

/// One STDDS TAIS record in a centre's box with the flight plan it carries. A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stars {
    /// The receive time of the frame that carried the record.
    pub recv_ns: i64,
    pub track: Track,
    /// `flightPlan/acid`, zero padded; all zero when the record has none.
    pub acid: [u8; 8],
    /// `flightPlan/assignedAltitude`, feet.
    pub assigned_ft: Option<i32>,
    pub assigned_beacon: Option<u16>,
    /// `track/coast`.
    pub coast: Option<bool>,
    /// `track/status` is `coasting`: STARS extrapolated the position, it did not measure it.
    pub coasting: bool,
    /// `track/new` is set or `track/status` is `drop`: a record of a track starting or ending.
    pub placeholder: bool,
    /// `enhancedData/sfdpsGufi`, as [`text_key`]; none when the record has no such element.
    pub gufi_key: Option<u64>,
    /// `flightPlan/cps`, zero padded: the position symbol that holds the track, `C` for the centre.
    pub cps: [u8; 4],
    /// `flightPlan/ocr` code (`OCR_*`), 0 when absent.
    pub ocr: u8,
}

/// The `flightPlan/ocr` values met, in the order of their codes (1 to 8).
pub const OCR_NAMES: [&str; 8] = [
    "normal handoff",
    "intrafacility handoff",
    "pending",
    "no change",
    "manual",
    "directed handoff",
    "automatic",
    "consolidation",
];

/// The code of an `ocr` text: 1 to 8 for the names above, 0 for none, 9 for any other.
pub fn ocr_code(text: Option<&[u8]>) -> u8 {
    let Some(t) = text else { return 0 };
    OCR_NAMES
        .iter()
        .position(|n| n.as_bytes() == t)
        .map_or(9, |i| u8::try_from(i + 1).unwrap_or(9))
}

/// The STDDS TAIS records of the window that have a position inside the box of each of `centres`,
/// in the order of `centres`, from one reading of the files.
pub fn stars_records(
    files: &[PathBuf],
    window: Window,
    centres: &[Centre],
) -> Result<(Vec<Vec<Stars>>, ReadCounts, oa_stdds::Stats), String> {
    let mut out = vec![Vec::new(); centres.len()];
    let (counts, stats) = read_stdds(
        files,
        window,
        &mut |r, src, text, recv_ns| {
            let (Some(t), Some(lat), Some(lon)) = (r.mrt_time_ms, r.lat_e7, r.lon_e7) else {
                return;
            };
            if !centres.iter().any(|c| c.holds(lat, lon)) {
                return;
            }
            let mut s4 = [0u8; 4];
            for (o, s) in s4.iter_mut().zip(src.iter()) {
                *o = *s;
            }
            let record = Stars {
                recv_ns,
                track: Track {
                    time_ms: t,
                    lat_e7: lat,
                    lon_e7: lon,
                    alt_ft: r.reported_alt_ft,
                    vx_e2: r.vx_kt_e2,
                    vy_e2: r.vy_kt_e2,
                    vvert: r.vvert_ftmin,
                    addr: r.mode_s_addr,
                    track_num: r.track_num,
                    beacon: r.reported_beacon,
                    adsb: r.adsb,
                    src: s4,
                },
                acid: r.acid,
                assigned_ft: r.assigned_alt_ft,
                assigned_beacon: r.assigned_beacon,
                coast: r.coast,
                coasting: oa_fixm::code_str(&r.track_status) == "coasting",
                placeholder: r.is_new == Some(true) || oa_fixm::code_str(&r.track_status) == "drop",
                gufi_key: tag_text(text, "sfdpsGufi").map(text_key),
                cps: {
                    let mut c = [0u8; 4];
                    for (o, b) in c
                        .iter_mut()
                        .zip(tag_text(text, "cps").unwrap_or(&[]).iter())
                    {
                        *o = *b;
                    }
                    c
                },
                ocr: ocr_code(tag_text(text, "ocr")),
            };
            for (centre, of) in centres.iter().zip(out.iter_mut()) {
                if centre.holds(lat, lon) {
                    of.push(record);
                }
            }
        },
        &mut |_, _| {},
    )?;
    Ok((out, counts, stats))
}

/// The SFDPS flights' text GUFIs (`FDPS_GUFI`, the form STARS carries in `sfdpsGufi`) against
/// their UUID GUFI, from the raw messages of the window. A pair read twice with different UUIDs
/// is dropped from the map (and counted in the second value).
pub fn sfdps_text_gufis(
    files: &[PathBuf],
    window: Window,
) -> Result<(HashMap<u64, u128>, u64), String> {
    let mut map: HashMap<u64, u128> = HashMap::new();
    let mut clash = 0u64;
    flight_blocks(files, window, &mut |block| {
        let (Some(u), Some(t)) = (uuid_of(block), fdps_gufi_of(block)) else {
            return;
        };
        match map.insert(text_key(t), u) {
            Some(old) if old != u => clash += 1,
            _ => {}
        }
    })?;
    Ok((map, clash))
}

/// The `<flight ...>` blocks of the raw messages of the window.
fn flight_blocks(
    files: &[PathBuf],
    window: Window,
    f: &mut dyn FnMut(&[u8]),
) -> Result<(), String> {
    for path in files {
        let mut gz = open_gz(path)?;
        oa_feed::stream::read_frames(&mut gz, &mut |frame| {
            if frame.kind != Kind::Message || !window.contains(frame.recv_unix_ns) {
                return;
            }
            let mut at = 0usize;
            while let Some(p) = frame.payload.get(at..).and_then(|r| find(r, b"<flight ")) {
                let from = at + p + 8;
                let rest = frame.payload.get(from..).unwrap_or(&[]);
                let block = rest
                    .get(..find(rest, b"</flight>").unwrap_or(rest.len()))
                    .unwrap_or(&[]);
                at = from;
                f(block);
            }
        })
        .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// The address ERAM's own ADS-B target of a flight carried (`ADSB_02M_52B`, a mark and six hex
/// digits), by UUID GUFI. A flight it gave two addresses has none.
fn adsb_addresses(files: &[PathBuf], window: Window) -> Result<HashMap<u128, u32>, String> {
    let mut seen: HashMap<u128, Option<u32>> = HashMap::new();
    flight_blocks(files, window, &mut |block| {
        if let (Some(u), Some(a)) = (uuid_of(block), adsb_address_of(block)) {
            let held = seen.entry(u).or_insert(Some(a));
            *held = held.filter(|h| *h == a);
        }
    })?;
    Ok(seen
        .into_iter()
        .filter_map(|(u, a)| Some((u, a?)))
        .collect())
}

fn adsb_address_of(block: &[u8]) -> Option<u32> {
    let open = b"name=\"ADSB_02M_52B\" value=\"";
    let at = find(block, open)? + open.len();
    let rest = block.get(at..)?;
    let value = rest.get(..rest.iter().position(|b| *b == b'"')?)?;
    let hex = std::str::from_utf8(value.get(value.len().checked_sub(6)?..)?).ok()?;
    u32::from_str_radix(hex, 16).ok().filter(|a| *a != 0)
}

fn uuid_of(block: &[u8]) -> Option<u128> {
    let open = b"<gufi codeSpace=\"urn:uuid\">";
    let at = find(block, open)? + open.len();
    let rest = block.get(at..)?;
    let text = rest.get(..find(rest, b"</gufi>")?)?;
    let hex: String = text
        .iter()
        .filter(|b| **b != b'-')
        .map(|b| char::from(*b))
        .collect();
    u128::from_str_radix(&hex, 16).ok()
}

fn fdps_gufi_of(block: &[u8]) -> Option<&[u8]> {
    let open = b"name=\"FDPS_GUFI\" value=\"";
    let at = find(block, open)? + open.len();
    let rest = block.get(at..)?;
    rest.get(..rest.iter().position(|b| *b == b'"')?)
}

/// What one SFDPS message says about a flight. A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Eram {
    /// Frame (receive) time, ms.
    pub recv_ms: i64,
    /// The message's own time, ms.
    pub ts_ms: i64,
    pub gufi: u128,
    pub centre: [u8; 4],
    pub callsign: [u8; 8],
    pub address: Option<u32>,
    /// The address of ERAM's ADS-B target of the flight, in any message of the window.
    pub adsb_address: Option<u32>,
    /// `Events::status` code, 0 when absent.
    pub status: u8,
    /// `assignedAltitude` form (`ALT_FORM_*`, 0 absent) and its feet (simple, VFR plus) or the
    /// block's lower limit.
    pub assigned_form: u8,
    pub assigned_ft: i32,
    pub assigned_hi_ft: i32,
    /// `controllingUnit`, unit then sector.
    pub controlling: Option<[u8; 8]>,
    /// `HANDOFF_*` code, 0 when the message has none.
    pub handoff_event: u8,
    pub receiving: Option<[u8; 8]>,
    pub transferring: Option<[u8; 8]>,
    pub accepting: Option<[u8; 8]>,
    /// The en route position of the message: time ms, 1e-7 degree both, altitude feet.
    pub position: Option<(i64, i32, i32, Option<i32>)>,
    /// East and north velocity, 0.1 knot.
    pub velocity_dkt: Option<(i16, i16)>,
}

fn present(ev: &Events, row: usize, f: Field) -> bool {
    oa_fixm::has_field(ev, row, f)
}

/// The SFDPS messages of the window as [`Eram`] rows, in frame order.
pub fn eram_rows(
    files: &[PathBuf],
    window: Window,
) -> Result<(Vec<Eram>, ReadCounts, oa_fixm::Stats), String> {
    let mut out = Vec::new();
    let (counts, stats) = read_sfdps(files, window, &mut |ev, recv_ns| {
        for row in 0..ev.len {
            let get = |v: &Vec<[u8; 8]>| v.get(row).copied();
            let geti = |v: &Vec<i32>| v.get(row).copied().unwrap_or(0);
            let position = (present(ev, row, Field::Position)).then(|| {
                (
                    if present(ev, row, Field::PositionTime) {
                        ev.pos_time_ms.get(row).copied().unwrap_or(0)
                    } else {
                        ev.ts_ms.get(row).copied().unwrap_or(0)
                    },
                    geti(&ev.lat_e7),
                    geti(&ev.lon_e7),
                    present(ev, row, Field::ReportedAlt).then(|| geti(&ev.reported_ft)),
                )
            });
            out.push(Eram {
                recv_ms: recv_ns.div_euclid(1_000_000),
                ts_ms: ev.ts_ms.get(row).copied().unwrap_or(0),
                gufi: ev.gufi.get(row).copied().unwrap_or(0),
                centre: ev.centre.get(row).copied().unwrap_or([0; 4]),
                callsign: ev.callsign.get(row).copied().unwrap_or([0; 8]),
                address: present(ev, row, Field::AircraftAddress)
                    .then(|| ev.address.get(row).copied())
                    .flatten(),
                adsb_address: None,
                status: ev.status.get(row).copied().unwrap_or(0),
                assigned_form: if present(ev, row, Field::AssignedForm) {
                    ev.assigned_form.get(row).copied().unwrap_or(0)
                } else {
                    0
                },
                assigned_ft: if present(ev, row, Field::AssignedAlt) {
                    geti(&ev.assigned_ft)
                } else if ev.assigned_form.get(row) == Some(&oa_fixm::ALT_FORM_BLOCK) {
                    geti(&ev.block_above_ft)
                } else {
                    0
                },
                assigned_hi_ft: geti(&ev.block_below_ft),
                controlling: present(ev, row, Field::ControllingUnit)
                    .then(|| get(&ev.ctrl))
                    .flatten(),
                handoff_event: if present(ev, row, Field::HandoffEvent) {
                    ev.handoff_event.get(row).copied().unwrap_or(0)
                } else {
                    0
                },
                receiving: present(ev, row, Field::HandoffReceiving)
                    .then(|| get(&ev.recv))
                    .flatten(),
                transferring: present(ev, row, Field::HandoffTransferring)
                    .then(|| get(&ev.xfer))
                    .flatten(),
                accepting: present(ev, row, Field::HandoffAccepting)
                    .then(|| get(&ev.acpt))
                    .flatten(),
                position,
                velocity_dkt: present(ev, row, Field::Velocity).then(|| {
                    (
                        ev.vx_dkt.get(row).copied().unwrap_or(0),
                        ev.vy_dkt.get(row).copied().unwrap_or(0),
                    )
                }),
            });
        }
    })?;
    let addresses = adsb_addresses(files, window)?;
    for row in &mut out {
        row.adsb_address = addresses.get(&row.gufi).copied();
    }
    Ok((out, counts, stats))
}

/// A flight name over one stretch of reports: those of it no more than [`NAME_GAP_MS`] apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Named {
    pub name: [u8; 8],
    pub first_ms: i64,
    pub last_ms: i64,
}

/// Reports of one name further apart than this are two stretches of it.
const NAME_GAP_MS: i64 = 60_000;

/// Notes a report of `name` at `ms`; the reports of an address come in time order.
fn note_name(of: &mut Vec<Named>, name: [u8; 8], ms: i64) {
    match of.iter_mut().rev().find(|n| n.name == name) {
        Some(n) if ms - n.last_ms <= NAME_GAP_MS => n.last_ms = n.last_ms.max(ms),
        _ => of.push(Named {
            name,
            first_ms: ms,
            last_ms: ms,
        }),
    }
}

/// Every address the ADS-B clip reported inside the window, with the times of its reports
/// (ms, in file order, which is time order), the times at which the report said the aircraft
/// was on the ground, and those that carried code 1200.
#[derive(Clone, Debug, Default)]
pub struct AdsbTimes {
    pub all: std::collections::HashMap<u32, Vec<i64>>,
    pub ground: std::collections::HashMap<u32, Vec<i64>>,
    /// Times of reports that carried the Mode A code 1200 (the VFR code).
    pub vfr: std::collections::HashMap<u32, Vec<i64>>,
    /// The ground speed the aircraft itself reported (ADS-B airborne velocity), 0.1 kt, with the
    /// report time (ms): the arbiter of a speed difference between two trackers.
    pub gs: std::collections::HashMap<u32, Vec<(i64, u16)>>,
    /// The track angle the aircraft itself reported (ADS-B airborne velocity), 0.1 degree, with
    /// the report time (ms): the arbiter of a track-angle difference between two trackers.
    pub trk: std::collections::HashMap<u32, Vec<(i64, u16)>>,
    /// The Mode A code the aircraft reported, each with the time (ms) it was first reported or
    /// changed.
    pub squawk: std::collections::HashMap<u32, Vec<(i64, u16)>>,
    /// Where the aircraft said it was: time (ms), latitude and longitude (1e-7 degree).
    pub places: std::collections::HashMap<u32, Vec<(i64, i32, i32)>>,
    /// The flight names the aircraft broadcast, each with the times it did.
    pub names: std::collections::HashMap<u32, Vec<Named>>,
    /// The distinct seconds (Unix s) with a report of any aircraft, in time order: where the clip
    /// has a hole of its own.
    pub any_s: Vec<i64>,
}

/// Reads the clips `paths` (OAF files of ADS-B frames, in time order) for the window of report
/// time, into one [`AdsbTimes`] for each of `areas`: of the reports inside the box, or of all of
/// them when none.
pub fn adsb_times(
    paths: &[PathBuf],
    window: Window,
    areas: &[Option<[i32; 4]>],
) -> Result<Vec<AdsbTimes>, String> {
    let mut out = vec![AdsbTimes::default(); areas.len()];
    let mut reports = oa_adsb::Reports::default();
    each_payload(paths, window, areas, &mut |at, payload| {
        if let Some(of) = out.get_mut(at) {
            add_reports(of, payload, window, &mut reports);
        }
    })?;
    Ok(out)
}

/// The `any_s` that [`adsb_times`] would list for the window, the reports themselves not held.
pub fn adsb_seconds(
    paths: &[PathBuf],
    window: Window,
    area: Option<[i32; 4]>,
) -> Result<Vec<i64>, String> {
    let mut of = AdsbTimes::default();
    let mut reports = oa_adsb::Reports::default();
    each_payload(paths, window, &[area], &mut |_, payload| {
        add_reports(&mut of, payload, window, &mut reports);
        let any_s = std::mem::take(&mut of.any_s);
        of = AdsbTimes {
            any_s,
            ..AdsbTimes::default()
        };
    })?;
    Ok(of.any_s)
}

/// How far from its end a clip is searched for its last frame.
const CLIP_TAIL: u64 = 1 << 20;

/// The receive time of the last whole frame near the end of a clip; none when none is found there.
fn last_frame_ns(file: &mut File) -> std::io::Result<Option<i64>> {
    let end = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(end.saturating_sub(CLIP_TAIL)))?;
    let mut last = None;
    oa_feed::stream::read_frames(file, &mut |frame| last = Some(frame.recv_unix_ns))?;
    file.seek(SeekFrom::Start(0))?;
    Ok(last)
}

/// A clip read until `done` is set.
struct Until<'a> {
    file: File,
    done: &'a Cell<bool>,
}

impl Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done.get() {
            return Ok(0);
        }
        self.file.read(buf)
    }
}

/// Gives `f` each frame of the clips that can hold reports of the window, cut to each of `areas`
/// in turn, with the area's number. A clip's frames never go back in time (`oa-adsb-clip` sorts
/// the reports before it frames them, and a frame's time is its first report's), so one that ends
/// before the window is not read, and reading stops at the first frame past it.
fn each_payload(
    paths: &[PathBuf],
    window: Window,
    areas: &[Option<[i32; 4]>],
    f: &mut dyn FnMut(usize, &[u8]),
) -> Result<(), String> {
    let mut inside = Vec::new();
    for path in paths {
        // A frame holds reports of up to 2 s from its time.
        let before = |ns: i64| ns.saturating_add(2_000_000_000) < window.from_ns;
        let failed = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut file = oa_sealed::open(path).map_err(failed)?;
        if last_frame_ns(&mut file)
            .map_err(failed)?
            .is_some_and(before)
        {
            continue;
        }
        let past = Cell::new(false);
        let mut clip = Until { file, done: &past };
        oa_feed::stream::read_frames(&mut clip, &mut |frame| {
            past.set(past.get() || frame.recv_unix_ns >= window.to_ns);
            if past.get() || frame.kind != Kind::Message || before(frame.recv_unix_ns) {
                return;
            }
            for (at, area) in areas.iter().enumerate() {
                let payload = match area {
                    Some(area) => {
                        inside.clear();
                        inside.extend_from_slice(frame.payload);
                        oa_adsb::cut_payload(&mut inside, *area);
                        inside.as_slice()
                    }
                    None => frame.payload,
                };
                f(at, payload);
            }
        })
        .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// The reports of one frame's payload that fall inside the window, added to `out`.
fn add_reports(
    out: &mut AdsbTimes,
    payload: &[u8],
    window: Window,
    reports: &mut oa_adsb::Reports,
) {
    oa_adsb::reports_clear(reports);
    if oa_adsb::decode_payload(payload, reports).is_err() {
        return;
    }
    for (i, (&icao, &t)) in reports.icao.iter().zip(reports.time_ns.iter()).enumerate() {
        if !window.contains(t) {
            continue;
        }
        let ms = t.div_euclid(1_000_000);
        let sec = ms.div_euclid(1000);
        if out.any_s.last().is_none_or(|l| *l < sec) {
            out.any_s.push(sec);
        }
        out.all.entry(icao).or_default().push(ms);
        if let Some((&lat, &lon)) = reports.lat_e7.get(i).zip(reports.lon_e7.get(i)) {
            out.places.entry(icao).or_default().push((ms, lat, lon));
        }
        if let Some(name) = reports.callsign.get(i).filter(|n| n.first() != Some(&0)) {
            note_name(out.names.entry(icao).or_default(), *name, ms);
        }
        let ground = reports
            .flags
            .get(i)
            .is_some_and(|f| f & oa_adsb::F_GROUND != 0);
        if ground {
            out.ground.entry(icao).or_default().push(ms);
        }
        if let Some(g) = reports.gs_dkt.get(i).filter(|g| **g != oa_adsb::NONE_U16) {
            out.gs.entry(icao).or_default().push((ms, *g));
        }
        if let Some(t) = reports
            .track_ddeg
            .get(i)
            .filter(|t| **t != oa_adsb::NONE_U16 && **t < 3600)
        {
            out.trk.entry(icao).or_default().push((ms, *t));
        }
        if let Some(&code) = reports.squawk.get(i).filter(|c| **c != oa_adsb::NONE_U16) {
            let said = out.squawk.entry(icao).or_default();
            if said.last().is_none_or(|l| l.1 != code) {
                said.push((ms, code));
            }
        }
        if reports.squawk.get(i) == Some(&1200) {
            out.vfr.entry(icao).or_default().push(ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-MEAS-007
    #[test]
    fn the_address_of_erams_adsb_target_is_six_hex_digits_after_its_mark() {
        let of = |value: &str| {
            adsb_address_of(
                format!("<nameValue name=\"ADSB_02M_52B\" value=\"{value}\"/>").as_bytes(),
            )
        };
        assert_eq!(of("-ABC001"), Some(0xab_c001));
        assert_eq!(of("-000000"), None);
        assert_eq!(of("-ABC"), None);
        assert_eq!(
            adsb_address_of(b"<nameValue name=\"MSG_SEQ_NO\" value=\"1\"/>"),
            None
        );
    }

    // REQ: OA-MEAS-007
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_clip_that_ends_before_the_window_is_not_read_and_reading_stops_past_it() {
        let dir = std::env::temp_dir().join(format!("oa-clip-times-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Frames at these seconds, one payload byte naming each.
        let clip = |name: &str, seconds: &[i64]| {
            let mut out = Vec::new();
            for (seq, s) in seconds.iter().enumerate() {
                let mut frame = [0; 80];
                let (kind, ns) = (Kind::Message as u8, s * 1_000_000_000);
                let n = oa_feed::frame::encode_frame(
                    &mut frame,
                    kind,
                    0,
                    seq as u64,
                    ns,
                    0,
                    &[*s as u8],
                );
                out.extend_from_slice(frame.get(..n.unwrap()).unwrap());
            }
            let path = dir.join(name);
            std::fs::write(&path, out).unwrap();
            path
        };
        // The first ends before the window: what stands out of order inside it is not read. The
        // second goes past the window and back.
        let clips = [
            clip("a.oaf", &[105, 90]),
            clip("b.oaf", &[99, 101, 130, 102]),
        ];
        let mut seen: Vec<u8> = Vec::new();
        let window = Window {
            from_ns: 100_000_000_000,
            to_ns: 120_000_000_000,
        };
        each_payload(&clips, window, &[None], &mut |_, payload| {
            seen.extend(payload)
        })
        .unwrap();
        assert_eq!(seen, [99, 101]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // REQ: OA-MEAS-010
    #[test]
    fn a_recording_name_gives_its_start_time_and_a_name_with_none_gives_none() {
        let p = Path::new("scds-sfdps-20261124T000105Z-0001.oaf.gz");
        // 2026-11-24 00:01:05 UTC.
        assert_eq!(name_start_ns(p), Some(1_795_478_465_000_000_000));
        assert_eq!(name_start_ns(Path::new("notes.txt")), None);
        assert_eq!(name_start_ns(Path::new("scds-x-2026112T000105Z.gz")), None);
    }

    // REQ: OA-MEAS-010
    #[test]
    fn the_root_of_a_message_is_its_first_element_without_prefix() {
        assert_eq!(
            root_name(b"<?xml version=\"1.0\"?><ns2:TATrackAndFlightPlan xmlns:ns2=\"u\"><x/>"),
            "TATrackAndFlightPlan"
        );
        assert_eq!(root_name(b"<!-- c --><root/>"), "root");
        assert_eq!(root_name(b"no markup"), "");
    }

    // REQ: OA-MEAS-010
    #[test]
    fn a_record_text_ends_at_its_end_tag_and_a_named_element_is_read_out_of_it() {
        let msg = b"<tais><record><a>1</a><flightPlan><cps>C</cps><ocr>pending</ocr></flightPlan></record><record><cps>1S</cps></record></tais>";
        let first = record_text(msg, 7);
        assert!(first.starts_with(b"record>"));
        assert_eq!(tag_text(first, "cps"), Some(&b"C"[..]));
        assert_eq!(ocr_code(tag_text(first, "ocr")), 3);
        assert_eq!(ocr_code(tag_text(first, "none")), 0);
        assert_eq!(ocr_code(Some(&b"something else"[..])), 9);
        assert_eq!(tag_text(first, "cps").map(text_key), Some(text_key(b"C")));
        assert!(record_text(msg, 9_999).is_empty());
    }

    // REQ: OA-MEAS-010
    #[test]
    fn an_sfdps_flight_block_gives_its_uuid_and_its_text_gufi() {
        let block = b"<gufi codeSpace=\"urn:uuid\">8b564eeb-3396-416c-b7da-1f1af99ad9ab</gufi><nameValue name=\"FDPS_GUFI\" value=\"us.fdps.2026-11-24T00:02:00Z.000/06/2Td\"/>";
        assert_eq!(uuid_of(block), Some(0x8b564eeb_3396_416c_b7da_1f1af99ad9ab));
        assert_eq!(
            fdps_gufi_of(block),
            Some(&b"us.fdps.2026-11-24T00:02:00Z.000/06/2Td"[..])
        );
        assert_eq!(uuid_of(b"<flight/>"), None);
    }

    // REQ: OA-MEAS-010
    #[test]
    fn the_window_is_half_open() {
        let w = Window {
            from_ns: 10,
            to_ns: 20,
        };
        assert!(w.contains(10) && w.contains(19));
        assert!(!w.contains(9) && !w.contains(20));
    }

    // REQ: OA-MEAS-010
    #[test]
    fn the_civil_date_arithmetic_matches_known_epochs() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        // 2026-12-10 15:00:00 UTC is 1796914800 (the ZJX hour of row w2-51).
        assert_eq!(
            days_from_civil(2026, 12, 10) * 86_400 + 15 * 3600,
            1_796_914_800
        );
    }

    // REQ: OA-MEAS-008
    #[test]
    fn another_centres_copy_neither_supersedes_nor_dates_a_message_of_ours() {
        use crate::shadow::{compare_flight_data, compare_handoffs, Report, Table};
        let row = |recv_ms: i64, centre: &[u8; 4]| Eram {
            recv_ms,
            ts_ms: recv_ms,
            gufi: 1,
            centre: *centre,
            callsign: [0; 8],
            address: None,
            adsb_address: None,
            status: 0,
            assigned_form: oa_fixm::ALT_FORM_SIMPLE,
            assigned_ft: 31_000,
            assigned_hi_ft: 0,
            controlling: None,
            handoff_event: oa_fixm::HANDOFF_INITIATION,
            receiving: None,
            transferring: None,
            accepting: None,
            position: None,
            velocity_dkt: None,
        };
        // Ours, another centre's copy a second later and stamped later, then ours again.
        let first = row(100_000, b"ZJX\0");
        let mut other = row(101_000, b"ZTL\0");
        other.ts_ms = 300_000;
        let second = row(200_000, b"ZJX\0");
        let rows = [first, other, second];
        let mut report = Report::default();
        compare_handoffs(&rows, &Table::new(Vec::new()), &mut report);
        compare_flight_data(&rows, &Table::new(Vec::new()), &mut report);
        // Handoff events, completed, offers, held flights, assigned altitude, controlling unit,
        // plan status.
        let compared: Vec<u64> = report.figures.iter().map(|f| f.compared).collect();
        assert_eq!(compared, [2, 0, 0, 1, 2, 0, 0]);
        let out_of_order = crate::shadow::Class::OutOfOrder;
        assert!(report
            .figures
            .iter()
            .all(|f| !f.classes.contains_key(&out_of_order)));
    }

    // REQ: OA-MEAS-007
    #[test]
    fn a_frame_cut_to_a_center_gives_the_reports_inside_its_box_only() {
        const AT_NS: i64 = 1_797_532_200_000_000_000;
        let row = |icao: u32, lat_e7: i32| oa_adsb::Row {
            time_ns: AT_NS,
            icao,
            lat_e7,
            ..oa_adsb::ROW_EMPTY
        };
        let mut reports = oa_adsb::Reports::default();
        oa_adsb::reports_push(&mut reports, &row(1, 300_000_000));
        oa_adsb::reports_push(&mut reports, &row(2, 500_000_000));
        let mut payload = Vec::new();
        assert!(oa_adsb::encode_payload(&mut payload, &reports, 0, 2).is_ok());
        let mut cut = payload.clone();
        oa_adsb::cut_payload(&mut cut, [265_000_000, 353_556_000, -1, 1]);
        let window = Window {
            from_ns: AT_NS,
            to_ns: AT_NS + 1_000_000_000,
        };
        let mut got = AdsbTimes::default();
        add_reports(&mut got, &cut, window, &mut reports);
        assert_eq!(got.all.keys().collect::<Vec<_>>(), [&1]);
        assert_eq!(got.any_s, [AT_NS / 1_000_000_000]);
    }
}

//! The backup's picture on the display interface (row w5-18, LS-005, OA-DIF-041).
//!
//! When the main engine is lost, the dissimilar backup (row w5-01) is the fallback: it goes on
//! tracking and alerting, and writes its `DIS2` stream (`dissimilar/FORMAT.md`). A display on the
//! interface has no use for that stream, so this adapter reads it, as text and by the documented
//! format only, and writes presentation frames (`docs/interface/PRESENTATION_FRAME.md`) from the
//! backup's tracks and alerts, with a status that says whose picture it is.
//!
//! The adapter reads nothing of the backup's source or the engine's. Every field the backup cannot
//! give is marked not provided in the frame's own way (`PRESENTATION_FRAME.md`, section 7), never
//! filled: no vertical rate, source, radius, callsign, beacon code, flight data, list, route or
//! entry, and no alert grade or margin. The text of an alert is its two addresses.

pub mod status;

use oa_display_interface as dif;

/// The stream the adapter reads: the word after the first space of the first line.
pub const STREAM_WORD: &str = "DIS2";

/// The age at which the backup stops calling a report accepted (`dissimilar/FORMAT.md`, state `A`).
const ACCEPTED_LIMIT_NS: i64 = 5_000_000_000;

/// Why a line was not taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterError {
    /// The first line is not `DIS2 dis-thread ...`: the stream is refused whole.
    NotDis2(String),
    /// A line of a known kind is malformed; the block it belongs to is dropped.
    BadLine(String),
    /// A block's `E` line does not agree with the lines before it; the block is dropped.
    BlockDisagrees { cycle_ms: i64 },
    /// The frame could not be written.
    Encode(String),
}

/// One track of the block, as the backup wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Track {
    addr: u32,
    lat_e7: i32,
    lon_e7: i32,
    alt_ft: Option<i32>,
    ve_mmps: i32,
    vn_mmps: i32,
    state: u8,
    age_ms: u32,
}

/// One conflict alert pair of the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pair {
    a: u32,
    b: u32,
    first_ms: i64,
}

#[derive(Default)]
struct Block {
    cycle_ms: i64,
    tracks: Vec<Track>,
    pairs: Vec<Pair>,
    alert_incomplete: bool,
    ok: bool,
}

/// Reads `DIS2` lines and gives a frame for each block that arrives whole.
#[derive(Default)]
pub struct Adapter {
    started: bool,
    block: Option<Block>,
    sequence: u64,
    ended: Option<String>,
    dropped: u64,
}

fn field<'a>(
    parts: &mut impl Iterator<Item = &'a str>,
    what: &str,
) -> Result<&'a str, AdapterError> {
    parts
        .next()
        .ok_or_else(|| AdapterError::BadLine(format!("missing {what}")))
}

fn num<T: std::str::FromStr>(text: &str, what: &str) -> Result<T, AdapterError> {
    text.parse()
        .map_err(|_| AdapterError::BadLine(format!("{what} is not a number: {text}")))
}

fn addr(text: &str) -> Result<u32, AdapterError> {
    u32::from_str_radix(text, 16)
        .map_err(|_| AdapterError::BadLine(format!("address is not hexadecimal: {text}")))
}

impl Adapter {
    pub fn new() -> Self {
        Self::default()
    }

    /// An adapter whose first frame is update number `sequence + 1`: how a display that was shown
    /// the main engine's updates up to `sequence` sees the backup's as the next ones.
    pub fn after(sequence: u64) -> Self {
        Self {
            sequence,
            ..Self::default()
        }
    }

    /// The reason the stream ended, if the backup said it did (`Z`).
    pub fn ended(&self) -> Option<&str> {
        self.ended.as_deref()
    }

    /// Blocks dropped so far because they were malformed or disagreed with their end line.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Takes one line of the stream (without its line feed). A block's `E` line gives its frame.
    pub fn line(&mut self, line: &str) -> Result<Option<dif::PresentationFrame>, AdapterError> {
        if !self.started {
            let mut words = line.split(' ');
            return if words.next() == Some(STREAM_WORD) && words.next() == Some("dis-thread") {
                self.started = true;
                Ok(None)
            } else {
                Err(AdapterError::NotDis2(line.chars().take(40).collect()))
            };
        }
        let mut parts = line.split(' ');
        let result = match parts.next() {
            Some("B") => self.begin(&mut parts),
            Some("T") => self.track(&mut parts),
            Some("P") => self.pair(&mut parts),
            Some("H") => {
                if let Some(block) = self.block.as_mut() {
                    block.alert_incomplete = line.split(' ').any(|w| w == "ca_incomplete=1");
                }
                Ok(None)
            }
            Some("E") => self.end(&mut parts),
            Some("Z") => {
                parts.next();
                self.ended = Some(parts.next().unwrap_or("").to_owned());
                Ok(None)
            }
            // The heartbeat, the minima, and a line of a kind this version does not know.
            _ => Ok(None),
        };
        if result.is_err() {
            self.block = None;
            self.dropped += 1;
        }
        result
    }

    fn begin<'a>(
        &mut self,
        parts: &mut impl Iterator<Item = &'a str>,
    ) -> Result<Option<dif::PresentationFrame>, AdapterError> {
        let cycle_ms = num(field(parts, "cycle")?, "cycle")?;
        self.block = Some(Block {
            cycle_ms,
            ..Block::default()
        });
        Ok(None)
    }

    fn track<'a>(
        &mut self,
        parts: &mut impl Iterator<Item = &'a str>,
    ) -> Result<Option<dif::PresentationFrame>, AdapterError> {
        let addr = addr(field(parts, "address")?)?;
        let lat_e7 = num(field(parts, "latitude")?, "latitude")?;
        let lon_e7 = num(field(parts, "longitude")?, "longitude")?;
        let alt = field(parts, "altitude")?;
        let alt_ft = if alt == "-" {
            None
        } else {
            Some(num(alt, "altitude")?)
        };
        let ve_mmps = num(field(parts, "east velocity")?, "east velocity")?;
        let vn_mmps = num(field(parts, "north velocity")?, "north velocity")?;
        let state = field(parts, "state")?.bytes().next().unwrap_or(b'?');
        let age_ms = num(field(parts, "age")?, "age")?;
        if let Some(block) = self.block.as_mut() {
            block.tracks.push(Track {
                addr,
                lat_e7,
                lon_e7,
                alt_ft,
                ve_mmps,
                vn_mmps,
                state,
                age_ms,
            });
        }
        Ok(None)
    }

    fn pair<'a>(
        &mut self,
        parts: &mut impl Iterator<Item = &'a str>,
    ) -> Result<Option<dif::PresentationFrame>, AdapterError> {
        let a = addr(field(parts, "address a")?)?;
        let b = addr(field(parts, "address b")?)?;
        let first_ms = num(field(parts, "first")?, "first")?;
        if let Some(block) = self.block.as_mut() {
            block.pairs.push(Pair { a, b, first_ms });
        }
        Ok(None)
    }

    fn end<'a>(
        &mut self,
        parts: &mut impl Iterator<Item = &'a str>,
    ) -> Result<Option<dif::PresentationFrame>, AdapterError> {
        let Some(mut block) = self.block.take() else {
            return Ok(None);
        };
        let cycle_ms: i64 = num(field(parts, "cycle")?, "cycle")?;
        let tracks: usize = num(field(parts, "track count")?, "track count")?;
        let pairs: usize = num(field(parts, "pair count")?, "pair count")?;
        if cycle_ms != block.cycle_ms || tracks != block.tracks.len() || pairs != block.pairs.len()
        {
            return Err(AdapterError::BlockDisagrees {
                cycle_ms: block.cycle_ms,
            });
        }
        block.ok = true;
        self.sequence += 1;
        Ok(Some(frame(&block, self.sequence)))
    }
}

/// The frame of one block.
fn frame(block: &Block, sequence: u64) -> dif::PresentationFrame {
    let mut f = dif::PresentationFrame {
        header: dif::Header {
            // The build and the adaptation are the engine's; the adapter has neither.
            build_id: [0; 32],
            adaptation: [0; 32],
            sequence,
            engine_time_ns: block.cycle_ms.saturating_mul(1_000_000),
            ..dif::Header::default()
        },
        ..dif::PresentationFrame::default()
    };
    f.tracks = block.tracks.iter().map(track_record).collect();
    f.alerts = block
        .pairs
        .iter()
        .enumerate()
        .map(|(rank, p)| alert_record(p, rank))
        .collect();
    f.statuses = statuses(block);
    f.facts = Some(facts(block));
    // No list is the backup's: each says so in the one row the interface keeps for it.
    f.lists = (dif::LIST_HOLD..=dif::LIST_COAST)
        .map(|list| dif::ListRow {
            list,
            state: dif::LIST_STATE_NOT_PROVIDED,
            ..dif::ListRow::default()
        })
        .collect();
    f
}

/// The picture facts: the newest track update, the backup's own limit on an accepted report (its
/// `A` state is a report accepted within 5 s), and that the surveillance picture is drawn. No scope,
/// first report or terrain bit is set: the backup has none of them, and says so by their absence.
fn facts(block: &Block) -> dif::PictureFacts {
    let cycle_ns = block.cycle_ms.saturating_mul(1_000_000);
    let newest_track_ns = block
        .tracks
        .iter()
        .map(|t| t.age_ms)
        .min()
        .map_or(dif::NO_TRACK_TIME, |age| {
            cycle_ns.saturating_sub(i64::from(age).saturating_mul(1_000_000))
        });
    dif::PictureFacts {
        newest_track_ns,
        frozen_limit_ns: ACCEPTED_LIMIT_NS,
        flags: dif::FACT_SURVEILLANCE,
        terrain_refused_caution: 0,
        terrain_refused_warning: 0,
    }
}

fn track_record(t: &Track) -> dif::TrackRecord {
    let mut doubt = dif::DOUBT_SCOPE_BITS_NOT_PROVIDED;
    match t.state {
        b'C' => doubt |= dif::DOUBT_COAST,
        b'G' => doubt |= dif::DOUBT_ON_GROUND,
        _ => {}
    }
    dif::TrackRecord {
        key: t.addr,
        key_kind: dif::KEY_ADDRESS,
        lat_e7: t.lat_e7,
        lon_e7: t.lon_e7,
        altitude_ft: t.alt_ft.unwrap_or(dif::NO_ALTITUDE),
        altitude_kind: if t.alt_ft.is_some() {
            dif::ALT_REPORTED
        } else {
            dif::ALT_UNKNOWN
        },
        east_mmps: t.ve_mmps,
        north_mmps: t.vn_mmps,
        vertical_rate_fpm: dif::NOT_PROVIDED_I32,
        callsign: *b"        ",
        beacon_code: dif::NO_BEACON_CODE,
        beacon_state: dif::BEACON_NONE,
        source_mix: dif::SOURCE_MIX_NOT_PROVIDED,
        doubt,
        r95_mm: dif::R95_NOT_PROVIDED,
        meas_age_ms: t.age_ms,
        scope: None,
    }
}

fn alert_record(p: &Pair, rank: usize) -> dif::AlertRecord {
    let (text, _) = dif::Text::from_str_clipped(&format!("{:06X} {:06X}", p.a, p.b));
    dif::AlertRecord {
        net: dif::NET_CONFLICT_ALERT,
        key_a: p.a,
        key_b: p.b,
        start_ns: p.first_ms.saturating_mul(1_000_000),
        // The backup grades nothing and states no time to loss in the cycle: 0 and not provided.
        grade: 0,
        flags: dif::FLAG_REQUIRED,
        rank: u16::try_from(rank).unwrap_or(u16::MAX),
        mark_a: p.a,
        mark_b: p.b,
        margin: dif::NOT_PROVIDED_I32,
        text,
        ..dif::AlertRecord::default()
    }
}

fn status_record(
    rank: u16,
    subject: u8,
    next_step: u8,
    msg: u16,
    words: &str,
) -> dif::StatusRecord {
    dif::StatusRecord {
        rank,
        kind: dif::STATUS_BACKUP_TRACKING,
        subject,
        flags: dif::FLAG_REQUIRED,
        next_step,
        msg,
        text: dif::Text::from_str_clipped(words).0,
    }
}

fn statuses(block: &Block) -> Vec<dif::StatusRecord> {
    let mut out = vec![
        status_record(
            0,
            0,
            dif::STEP_REPORT_TO_TECHNICIAN,
            status::BACKUP_TRACKING_MSG,
            status::BACKUP_TRACKING,
        ),
        status_record(
            1,
            1,
            dif::STEP_NONE,
            status::BACKUP_PROVIDES_MSG,
            status::BACKUP_PROVIDES,
        ),
    ];
    if block.alert_incomplete {
        out.push(status_record(
            2,
            2,
            dif::STEP_REPORT_TO_TECHNICIAN,
            status::BACKUP_ALERT_INCOMPLETE_MSG,
            status::BACKUP_ALERT_INCOMPLETE,
        ));
    }
    out
}

/// The encoded frame of `frame`.
pub fn encode(frame: &dif::PresentationFrame) -> Result<Vec<u8>, AdapterError> {
    let mut out = Vec::new();
    dif::encode(frame, &mut out).map_err(|e| AdapterError::Encode(format!("{e:?}")))?;
    Ok(out)
}

//! What a day's replay writes for the grader (OA-REG-097, row w2-66, docs/design/FRESH_DAY.md,
//! "What the replay must also write"). Shell (B1, B3).
//!
//! * `tracks-HHHH.bin.gz`, one file per hour of updates, compressed with `oa-deflate`: for every
//!   update a block of a 16-byte header (update number u32, the frame's time in Unix ns i64,
//!   track count u32, all little-endian) and then one 28-byte record per live track: address u32,
//!   latitude and longitude (1e-7 degree) i32, altitude (feet) i32, east and north velocity
//!   (millimetres a second) i32, both `i32::MIN` (not provided) when the track's `O_VELOCITY_UNKNOWN` is set (OA-TRK-453), the track's flags u16 (`O_*` of the tracker) and two zero bytes.
//!   The velocity is the one shown (OA-TRK-493).
//! * `own-velocity-HHHH.bin.gz`, beside each: for every one of those records in turn the east and
//!   north velocity of the row itself, which the alerts read, as two i32 of the same kind. With no
//!   header: the counts are the track file's.
//! * `alerts.tsv`, a line for every conflict-alert episode the session closed (and, at the end of
//!   the run, those still open, state `open`, and those the session still holds after their
//!   conflict lapsed, state `held`, which a longer session would finish later): the two
//!   addresses, the start, the end and the peak time in Unix ns, the first and peak time to loss in seconds, the horizontal separation at the peak and
//!   the smallest predicted horizontal miss in metres, the smallest predicted vertical miss in
//!   feet and the midpoint of the pair in 1e-7 degree.
//!
//! * `open-alerts.tsv`, only when asked for (`--open-alerts`, row w5-01, OA-DIS-020): a line for
//!   every update, with the update number, the frame's time in Unix ns, the number of open alerts and
//!   then each open pair as `addr_a-addr_b` in decimal, tab separated. The dissimilar thread's
//!   comparator reads it while the run goes, since `alerts.tsv` has an alert only once it is closed.
//!
//! * `flights.tsv` (row w5-03, the shadow comparison): a line each time one flight of the
//!   session's flight table changes in a field the comparison with SFDPS reads: the time in Unix
//!   ns, the flight's GUFI, the Mode S address it holds, the centre, the callsign, the plan state,
//!   the assigned and interim altitude (form and feet), the owner unit, the handoff state with its
//!   units, and the doubt bits. A flight is written when first seen, so a flight that never
//!   changes is one line. The table the session shows is read as it is; nothing is added to it.
//!
//! * `joins.tsv` (row w5-03), written at the end of a run that tallies its associations: a line for
//!   each span of cutoffs a plan stood on a track, with how: `address` (the address join), `pick`
//!   (the plan's code alone named the track, whether or not it was joined), `joined` (a code join
//!   the position check confirmed) and `refused` (a pick the plan's address refused and the check
//!   confirmed). A flying plan that states the track's address has also a `stated-` line, which says
//!   that it was drawn on it or the first condition that failed. The GUFI, the track's address, the first and last cutoff in Unix ns.
//!
//! The terrain, final-monitor and Mode C alerts are not in `alerts.tsv` yet: the day runs
//! terrain warning without terrain, and the others have no real adaptation values.
//!
//! The step makes each update's block and lines; the compression and every call on the files are
//! made by the run's record writer (row w2-67).

use crate::runtime::{RegionalFrame, RegionalRuntime};
use crate::scale_memory::{Bytes, Rows};
use crate::whole_nas_writer::{lock, RecordWriter};
use oa_deflate::GzipWriter;
use oa_regional_session::flight::SharedFlightView;
use oa_regional_session::step_io::stall_point;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The header of `alerts.tsv`.
pub const ALERTS_HEADER: &str = "state\taddr_a\taddr_b\tstart_ns\tend_ns\tpeak_ns\tttl_first_s\tttl_peak_s\th_now_peak_m\tmin_h_miss_m\tmin_v_miss_ft\tlat_e7\tlon_e7\n";

/// The header of `flights.tsv`.
pub const FLIGHTS_HEADER: &str = "time_ns\tgufi\taddr\tcentre\tcallsign\tplan_state\tassigned_form\tassigned_a_ft\tassigned_b_ft\tinterim_form\tinterim_a_ft\towner\thandoff_state\thandoff_from\thandoff_to\thandoff_accepted_by\tdoubt\n";

/// The text of `joins.tsv`: where the tally saw each plan, by each way it can reach a track.
fn joins_text(join: &oa_regional_session::plan_join::JoinTally) -> String {
    let mut text = String::from("kind\tgufi\taddr\tfirst_ns\tlast_ns\n");
    let stated = oa_regional_session::plan_join::STATED_KINDS;
    let stated = stated.into_iter().zip(&join.stated_spans);
    for (kind, spans) in [
        ("drawn", &join.drawn_spans),
        ("published", &join.published_spans),
        ("unconfirmed", &join.unconfirmed_spans),
        ("address", &join.by_address_spans),
        ("pick", &join.pick_spans),
        ("joined", &join.confirm.joined_spans),
        ("refused", &join.confirm.refused_spans),
    ]
    .into_iter()
    .chain(stated)
    .chain(
        oa_regional_session::plan_join::BLOCK_KINDS
            .into_iter()
            .zip(&join.block_spans),
    ) {
        for ((gufi, key), times) in &spans.0 {
            for (first, last) in times {
                let _ = writeln!(text, "{kind}\t{gufi:032x}\t{key:06X}\t{first}\t{last}");
            }
        }
    }
    text
}

/// The grader's files, as the record writer holds them. A7.2: cold struct.
struct Files {
    dir: PathBuf,
    /// The track file and the file of the rows' own velocities, and their hour.
    gz: Option<([(GzipWriter, File); 2], u32)>,
    alerts: File,
    flights: File,
    /// The open alerts of each update, when asked for.
    open: Option<File>,
    /// Compressed bytes written to the track files.
    track_bytes: u64,
}

/// The step's side of the grader's files. A7.2: cold struct.
pub struct DayRecorder {
    files: Arc<Mutex<Files>>,
    /// Updates in one hourly track file.
    hour: u32,
    block: Vec<u8>,
    /// The buffer of a block already written, for the next one.
    spare: Arc<Mutex<Vec<u8>>>,
    /// The time of the last update, Unix ns, which says which alerts are shown at the end.
    last_ns: i64,
    /// For each flight of the table the hash of the fields of its last `flights.tsv` line.
    flights_seen: HashMap<u128, u64>,
    /// The bytes the two track compressors hold, which never change; 0 before the first update.
    compressor: u64,
}

impl DayRecorder {
    /// The recorder's buffers, for the memory series.
    pub fn memory_rows(&self, rows: &mut Rows) {
        rows.vec(
            "run",
            "recorder block buffer (DayRecorder.block)",
            &self.block,
        );
        let held = (self.flights_seen.capacity() as u64)
            .saturating_mul((std::mem::size_of::<u128>() + std::mem::size_of::<u64>() + 1) as u64);
        rows.counted(
            "run",
            "recorder flight fields seen (DayRecorder.flights_seen)",
            Bytes {
                reserved: held,
                used: held,
            },
        );
        rows.counted(
            "run",
            "recorder track compressor (GzipWriter, fixed)",
            Bytes {
                reserved: self.compressor,
                used: self.compressor,
            },
        );
    }
}

fn create(path: &Path) -> Result<File, String> {
    oa_sealed::refuse(path)?;
    // seal-allow: create-new run record after path refusal; write only, never reads an input
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("create {}: {e}", path.display()))
}

/// A zero padded code as text; a byte that is not printable ASCII is shown as `?`.
fn code(bytes: &[u8]) -> String {
    let n = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    bytes
        .get(..n)
        .unwrap_or(&[])
        .iter()
        .map(|b| {
            if b.is_ascii_graphic() {
                char::from(*b)
            } else {
                '?'
            }
        })
        .collect()
}

/// A unit and sector value (four bytes of unit, four of sector) as `UNIT/SECTOR`.
fn unit_sector(bytes: &[u8; 8]) -> String {
    format!(
        "{}/{}",
        code(bytes.get(..4).unwrap_or(&[])),
        code(bytes.get(4..).unwrap_or(&[]))
    )
}

/// The fields of a flight a `flights.tsv` line carries, after the time, with no line end.
fn flight_fields(v: &SharedFlightView) -> String {
    let address = if v.address == 0 {
        "-".to_string()
    } else {
        format!("{:06X}", v.address)
    };
    let fields = [
        format!("{:032x}", v.gufi),
        address,
        code(&v.centre),
        code(&v.callsign),
        v.plan_state.to_string(),
        v.assigned.form.to_string(),
        v.assigned.a_ft.to_string(),
        v.assigned.b_ft.to_string(),
        v.interim.form.to_string(),
        v.interim.a_ft.to_string(),
        unit_sector(&v.owner_unit),
        v.handoff_state.to_string(),
        unit_sector(&v.handoff_from),
        unit_sector(&v.handoff_to),
        unit_sector(&v.handoff_accepted_by),
        v.doubt.to_string(),
    ];
    fields.join("\t")
}

/// FNV-1a of a text: the identity of the fields a flight was last written with.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn alert_line(state: &str, a: &oa_ca::Alert) -> String {
    format!(
        "{state}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        a.addr_a,
        a.addr_b,
        a.start_ns,
        a.end_ns,
        a.peak_ns,
        a.ttl_first_s,
        a.ttl_peak_s,
        a.h_now_peak_m,
        a.min_h_miss_m,
        a.min_v_miss_ft,
        a.lat_e7,
        a.lon_e7
    )
}

impl Files {
    /// Writes the block of one update in the files of `hour`: its first `tracks` bytes in the track
    /// file, the rest in that of the rows' own velocities. Then the alerts it closed.
    fn update(
        &mut self,
        hour: u32,
        block: &[u8],
        tracks: usize,
        closed: &str,
        flights: &str,
        open: &str,
    ) -> Result<(), String> {
        if self.gz.as_ref().is_none_or(|(_, h)| *h != hour) {
            self.close_hour()?;
            stall_point(&self.dir, "tracks-create");
            let new = |name: &str| -> Result<_, String> {
                let file = create(&self.dir.join(format!("{name}-{hour:04}.bin.gz")))?;
                Ok((GzipWriter::new(1), file))
            };
            self.gz = Some(([new("tracks")?, new("own-velocity")?], hour));
        }
        let Some((files, _)) = self.gz.as_mut() else {
            return Err("no track file".into());
        };
        let mut written = 0u64;
        let dir = &self.dir;
        let (shown, own) = block.split_at_checked(tracks).unwrap_or((block, &[]));
        for ((gz, file), part) in files.iter_mut().zip([shown, own]) {
            gz.write(part, &mut |b| {
                written += b.len() as u64;
                stall_point(dir, "tracks-write");
                file.write_all(b)
            })
            .map_err(|e| format!("track file: {e}"))?;
            // A sync flush each second, so a run that stops loses at most the second it was in.
            gz.flush(&mut |b| {
                written += b.len() as u64;
                stall_point(dir, "tracks-write");
                file.write_all(b)
            })
            .map_err(|e| format!("track file: {e}"))?;
        }
        self.track_bytes += written;
        if let Some(file) = self.open.as_mut() {
            stall_point(&self.dir, "alerts-write");
            file.write_all(open.as_bytes())
                .map_err(|e| format!("open-alerts.tsv: {e}"))?;
        }
        if !closed.is_empty() {
            stall_point(&self.dir, "alerts-write");
            self.alerts
                .write_all(closed.as_bytes())
                .map_err(|e| format!("alerts.tsv: {e}"))?;
        }
        if !flights.is_empty() {
            stall_point(&self.dir, "flights-write");
            self.flights
                .write_all(flights.as_bytes())
                .map_err(|e| format!("flights.tsv: {e}"))?;
        }
        Ok(())
    }

    fn close_hour(&mut self) -> Result<(), String> {
        let files = self.gz.take().into_iter().flat_map(|(files, _)| files);
        for (mut gz, mut file) in files {
            let mut written = 0u64;
            gz.finish(&mut |b| {
                written += b.len() as u64;
                file.write_all(b)
            })
            .map_err(|e| format!("track file: {e}"))?;
            self.track_bytes += written;
            stall_point(&self.dir, "tracks-sync");
            file.sync_all().map_err(|e| format!("track file: {e}"))?;
        }
        Ok(())
    }

    /// Ends the files: the open hour is closed and the alerts still open are written.
    fn finish(&mut self, open: &str) -> Result<(), String> {
        self.close_hour()?;
        self.alerts
            .write_all(open.as_bytes())
            .map_err(|e| format!("alerts.tsv: {e}"))?;
        self.alerts
            .sync_all()
            .map_err(|e| format!("alerts.tsv: {e}"))?;
        self.flights
            .sync_all()
            .map_err(|e| format!("flights.tsv: {e}"))
    }
}

impl DayRecorder {
    /// Starts the files in the existing directory `dir`, before the run's first update.
    pub fn start(dir: &Path, hour: u32) -> Result<Self, String> {
        Self::start_with(dir, hour, false)
    }

    /// As `start`; `open_alerts` also writes `open-alerts.tsv`, a line for every update.
    pub fn start_with(dir: &Path, hour: u32, open_alerts: bool) -> Result<Self, String> {
        let open = if open_alerts {
            Some(create(&dir.join("open-alerts.tsv"))?)
        } else {
            None
        };
        let mut alerts = create(&dir.join("alerts.tsv"))?;
        alerts
            .write_all(ALERTS_HEADER.as_bytes())
            .map_err(|e| format!("alerts.tsv: {e}"))?;
        let mut flights = create(&dir.join("flights.tsv"))?;
        flights
            .write_all(FLIGHTS_HEADER.as_bytes())
            .map_err(|e| format!("flights.tsv: {e}"))?;
        Ok(Self {
            files: Arc::new(Mutex::new(Files {
                dir: dir.to_path_buf(),
                gz: None,
                alerts,
                flights,
                open,
                track_bytes: 0,
            })),
            hour: hour.max(1),
            block: Vec::new(),
            spare: Arc::new(Mutex::new(Vec::new())),
            last_ns: 0,
            flights_seen: HashMap::new(),
            compressor: 0,
        })
    }

    /// The `flights.tsv` lines of the flights that are new or changed in this update's table.
    fn changed_flights(&mut self, time_ns: i64, views: &[SharedFlightView]) -> String {
        let mut text = String::new();
        for v in views {
            let fields = flight_fields(v);
            let h = fnv(&fields);
            if self.flights_seen.insert(v.gufi, h) != Some(h) {
                text.push_str(&format!("{time_ns}\t{fields}\n"));
            }
        }
        text
    }

    /// Hands the writer update `index` and the alerts it closed. `runtime`, which built `frame`,
    /// says the velocity to publish of a coasting track; without one the rows' own are written.
    pub fn update(
        &mut self,
        index: u32,
        frame: &RegionalFrame,
        runtime: Option<&RegionalRuntime>,
        writer: &mut RecordWriter,
    ) -> Result<(), String> {
        let s = &frame.surveillance;
        if self.compressor == 0 {
            self.compressor = 2 * GzipWriter::new(1).reserved_bytes() as u64;
        }
        self.block.clear();
        self.block.extend_from_slice(&index.to_le_bytes());
        self.block.extend_from_slice(&s.time_ns.to_le_bytes());
        self.block.extend_from_slice(
            &u32::try_from(s.tracks.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for (i, t) in s.tracks.iter().enumerate() {
            let flags = s.flags.get(i).copied().unwrap_or(0);
            // A speed the tracker does not publish as known is written as the interface's
            // not-provided value (`i32::MIN`), never the filter's start value (OA-TRK-453).
            let (east, north) = runtime.map_or((t.east_mmps, t.north_mmps), |rt| {
                rt.shown_velocity_mmps(s.time_ns, t)
            });
            let (east, north) = oa_track_core::published_velocity_mmps(flags, east, north);
            for v in [
                t.address as i32,
                t.lat_e7,
                t.lon_e7,
                t.altitude_ft,
                east,
                north,
            ] {
                self.block.extend_from_slice(&v.to_le_bytes());
            }
            self.block.extend_from_slice(&flags.to_le_bytes());
            self.block.extend_from_slice(&[0, 0]);
        }
        let tracks = self.block.len();
        for (i, t) in s.tracks.iter().enumerate() {
            let flags = s.flags.get(i).copied().unwrap_or(0);
            let own = oa_track_core::published_velocity_mmps(flags, t.east_mmps, t.north_mmps);
            self.block.extend_from_slice(&own.0.to_le_bytes());
            self.block.extend_from_slice(&own.1.to_le_bytes());
        }
        let mut closed = String::new();
        for a in &s.ca_closed {
            closed.push_str(&alert_line("closed", a));
        }
        self.last_ns = s.time_ns;
        let open = if lock(&self.files).open.is_some() {
            let mut line = format!("{index}\t{}\t{}", s.time_ns, s.ca_open.len());
            for a in &s.ca_open {
                line.push_str(&format!("\t{}-{}", a.addr_a, a.addr_b));
            }
            line.push('\n');
            line
        } else {
            String::new()
        };
        let flights = self.changed_flights(s.time_ns, &frame.flight_data);
        let block = std::mem::replace(&mut self.block, std::mem::take(&mut lock(&self.spare)));
        let (files, spare) = (Arc::clone(&self.files), Arc::clone(&self.spare));
        let hour = index / self.hour;
        writer.send(move || {
            lock(&files).update(hour, &block, tracks, &closed, &flights, &open)?;
            *lock(&spare) = block;
            Ok(())
        })
    }

    /// [`Self::finish`] with the alerts the runtime holds at the end of the run.
    pub fn finish_run(
        self,
        writer: &mut RecordWriter,
        runtime: &oa_regional_session::runtime::RegionalRuntime,
    ) -> Result<u64, String> {
        let open = oa_regional_session::measure_access::ca_open_all(runtime);
        let tally = oa_regional_session::runtime::regional_association_tally(runtime)?;
        if let Some(tally) = tally {
            let path = lock(&self.files).dir.join("joins.tsv");
            create(&path)?
                .write_all(joins_text(&tally.join).as_bytes())
                .map_err(|e| format!("joins.tsv: {e}"))?;
        }
        self.finish(writer, &open)
    }

    /// Ends the files once the writer has made every write, and gives the track bytes written.
    pub fn finish(self, writer: &mut RecordWriter, open: &[oa_ca::Alert]) -> Result<u64, String> {
        // `open` is every alert the session holds at the end. One shown at the last update is
        // `open`; one only held, its conflict lapsed, is `held`: a session that went on would finish it.
        let mut text = String::new();
        for a in open {
            let state = if oa_regional_session::measure_access::ca_alert_shown(a, self.last_ns) {
                "open"
            } else {
                "held"
            };
            text.push_str(&alert_line(state, a));
        }
        let files = Arc::clone(&self.files);
        writer.send(move || lock(&files).finish(&text))?;
        writer.drain()?;
        let written = lock(&self.files).track_bytes;
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
    use crate::scale_run::{centre_for, new_runtime, profile_for};
    use oa_regional_session::step_io::{arm_stall, take_stall};
    use std::time::Duration;

    // Derivation: a real frame of a small synthetic run is given one closed alert, which the run
    // would hold only for conflicting aircraft. The recorder hands the update to the writer; the
    // line of the alert is written there, by the thread the stall was reached on, and the file
    // holds the header and the line.
    // REQ: OA-REG-097
    #[test]
    fn a_closed_alert_line_is_written_off_the_step_thread() {
        let load = ScaleLoad::new(LoadSpec {
            seed: 7,
            aircraft: 30,
            variant: LoadVariant::Conus,
        });
        let mut runtime =
            new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
        let mut frame = None;
        for second in 1..=3 {
            let batch = load.batch(second).unwrap();
            frame = Some(crate::runtime::regional_step(&mut runtime, &batch).unwrap());
        }
        let mut frame = frame.unwrap();
        frame.surveillance.ca_closed.push(oa_ca::Alert {
            addr_a: 0xabc001,
            addr_b: 0xdef001,
            start_ns: 10,
            end_ns: 20,
            peak_ns: 15,
            ttl_first_s: 60.0,
            ttl_peak_s: 30.0,
            h_now_peak_m: 1000.0,
            h_miss_peak_m: 900.0,
            min_h_miss_m: 800.0,
            min_v_miss_ft: 500.0,
            h_eff_m: 5000.0,
            v_eff_ft: 1000.0,
            alt_ft: 12_000.0,
            lat_e7: 410_000_000,
            lon_e7: -870_000_000,
            ticks_conflict: 5,
            ticks_current: 3,
            ticks_unevaluated: 1,
            flags: 7,
            ground_either: 1,
            later_ds: 0,
            area_shown: 0,
        });
        let dir = std::env::temp_dir().join(format!("oa-recorder-alerts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        arm_stall(&dir, "alerts-write", Duration::from_millis(50));
        let mut writer = RecordWriter::start().unwrap();
        let mut recorder = DayRecorder::start(&dir, 4).unwrap();
        recorder.update(0, &frame, None, &mut writer).unwrap();
        assert!(recorder.finish(&mut writer, &[]).unwrap() > 0);
        let thread = take_stall(&dir, "alerts-write");
        // seal-allow: test reads the alerts file it wrote in its temp dir
        let alerts = std::fs::read_to_string(dir.join("alerts.tsv")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(alerts.starts_with("state\taddr_a"), "{alerts}");
        assert!(
            alerts.contains("\nclosed\t11255809\t14610433\t10\t20\t15\t"),
            "{alerts}"
        );
        assert_ne!(thread.unwrap(), std::thread::current().id());
    }

    fn view(gufi: u128, owner: [u8; 8]) -> SharedFlightView {
        use oa_regional_session::flight::{EffectiveClearance, SharedAltitude};
        let alt = |a_ft| SharedAltitude {
            form: oa_flight::ALT_SIMPLE,
            reserved_form: [0; 3],
            a_ft,
            b_ft: 0,
        };
        SharedFlightView {
            gufi,
            address: 0xabc001,
            centre: *b"ZJX\0",
            plan_id: [0; 12],
            plan_state: oa_flight::ST_ACTIVE,
            reserved_after_plan_state: [0; 3],
            plan_stamp: oa_flight::Stamp::default(),
            assigned: alt(35_000),
            reserved_after_assigned: [0; 4],
            assigned_stamp: oa_flight::Stamp::default(),
            interim: alt(0),
            reserved_after_interim: [0; 4],
            interim_stamp: oa_flight::Stamp::default(),
            effective_clearance: EffectiveClearance {
                kind: oa_flight::ALT_NONE,
                reserved_before_altitude: [0; 3],
                altitude_ft: 0,
                supported_as_single_level: false,
                reserved_after_supported: [0; 3],
            },
            callsign: *b"TST123\0\0",
            departure: [0; 12],
            arrival: [0; 12],
            reserved_before_identity_stamp: [0; 4],
            identity_stamp: oa_flight::Stamp::default(),
            address_stamp: oa_flight::Stamp::default(),
            owner_unit: owner,
            owner_stamp: oa_flight::Stamp::default(),
            handoff_state: oa_flight::HO_NONE,
            handoff_from: [0; 8],
            handoff_to: [0; 8],
            handoff_accepted_by: [0; 8],
            reserved_before_handoff_stamp: [0; 7],
            handoff_stamp: oa_flight::Stamp::default(),
            doubt: 0,
            reserved_tail: [0; 7],
        }
    }

    // A flight is written the first time the table shows it and again only when a field the
    // comparison reads changes: a second look at an unchanged flight writes nothing, a new owner
    // writes one line, and a second flight is its own line.
    // REQ: OA-MEAS-006
    #[test]
    fn a_flight_is_written_when_first_seen_and_again_only_when_a_compared_field_changes() {
        let dir = std::env::temp_dir().join(format!("oa-recorder-flights-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut recorder = DayRecorder::start(&dir, 4).unwrap();
        let a = view(1, *b"ZJX\x0031\0\0");
        let first = recorder.changed_flights(10, &[a]);
        assert_eq!(first.lines().count(), 1, "{first}");
        assert!(first.starts_with("10\t00000000000000000000000000000001\tABC001\tZJX\tTST123\t2\t"));
        assert_eq!(recorder.changed_flights(11, &[a]), "");
        let moved = view(1, *b"ZTL\x0022\0\0");
        let second = recorder.changed_flights(12, &[moved, view(2, [0; 8])]);
        assert_eq!(second.lines().count(), 2, "{second}");
        assert!(second.contains("\tZTL/22\t"), "{second}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Derivation: with open alerts asked for, an update that has one open alert writes the line
    // "index, time, 1, addr_a-addr_b" to open-alerts.tsv and one with none writes the count 0; without
    // the option no such file exists, which is what every other run has always had.
    // REQ: OA-DIS-020
    #[test]
    fn open_alerts_are_written_only_when_asked_for() {
        let alert = || oa_ca::Alert {
            addr_a: 11,
            addr_b: 22,
            start_ns: 1,
            end_ns: 2,
            peak_ns: 1,
            ttl_first_s: 60.0,
            ttl_peak_s: 30.0,
            h_now_peak_m: 1000.0,
            h_miss_peak_m: 900.0,
            min_h_miss_m: 800.0,
            min_v_miss_ft: 500.0,
            h_eff_m: 5000.0,
            v_eff_ft: 1000.0,
            alt_ft: 12_000.0,
            lat_e7: 410_000_000,
            lon_e7: -870_000_000,
            ticks_conflict: 5,
            ticks_current: 3,
            ticks_unevaluated: 1,
            flags: 7,
            ground_either: 1,
            later_ds: 0,
            area_shown: 0,
        };
        let load = ScaleLoad::new(LoadSpec {
            seed: 7,
            aircraft: 30,
            variant: LoadVariant::Conus,
        });
        let mut runtime =
            new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
        let mut frame =
            crate::runtime::regional_step(&mut runtime, &load.batch(1).unwrap()).unwrap();
        frame.surveillance.time_ns = 5_000_000_000;
        let mut texts = Vec::new();
        for asked in [true, false] {
            let dir = std::env::temp_dir()
                .join(format!("oa-recorder-open-{}-{asked}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut writer = RecordWriter::start().unwrap();
            let mut recorder = DayRecorder::start_with(&dir, 4, asked).unwrap();
            frame.surveillance.ca_open = vec![alert()];
            recorder.update(0, &frame, None, &mut writer).unwrap();
            frame.surveillance.ca_open.clear();
            recorder.update(1, &frame, None, &mut writer).unwrap();
            recorder.finish(&mut writer, &[]).unwrap();
            // seal-allow: test reads the file it wrote in its temp dir
            texts.push(std::fs::read_to_string(dir.join("open-alerts.tsv")).ok());
            let _ = std::fs::remove_dir_all(&dir);
        }
        assert_eq!(
            texts[0].as_deref(),
            Some("0\t5000000000\t1\t11-22\n1\t5000000000\t0\n")
        );
        assert_eq!(texts[1], None);
    }
}

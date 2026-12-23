//! A recorded clip as the load of the scale test (CAP gate J1c, whole-NAS first look). Shell (B1,
//! B3, B7).
//!
//! `regional-scale-load --clip FILE` streams one recorded ADS-B clip (`oa-adsb-clip` output)
//! through the importer's own normalizer ([`stream_normalized_events`], with no SFDPS stream and
//! no evidence files) into the same runtime, profile and measurement as the synthetic load: one
//! receipt cutoff per second, empty seconds ticked, the measurement table of [`scale_run`]
//! printed and, when the scope is drawn, PPM frames written. Seconds count from the first cutoff
//! of the clip. Wall-clock time and memory are measurements only (RULESET B6).

use crate::input::NormalizedEvent;
use crate::recordings_reader::RecordingSource;
use crate::recordings_stream::{stream_normalized_events, NormalizedStreamSummary, StreamInput};
use crate::runtime::{
    regional_drawn_blocks, regional_frame_spec, regional_pixels, RegionalRuntime,
};
use crate::scale_alert_dump::AlertDump;
use crate::scale_heap::HeapSampler;
use crate::scale_load::{LoadSpec, LoadVariant};
use crate::scale_memory::{MemoryReport, MemorySampler};
use crate::scale_rate_dump::RateDump;
use crate::scale_run::{
    centre_for, load_average, measure_step, new_runtime, new_runtime_with_ca_preset, peak_rss_kib,
    percentile, profile_for, report_body, FrameSample, RunConfig, RunResult,
};
use crate::session::ReceiptBatch;
use crate::surveillance::tag_audit::{Audit, Book};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

const SECOND_NS: i64 = 1_000_000_000;
/// Returned by the feed to end the stream at `--to`; not a failure.
pub const STOP: &str = "scale-clip: end of the requested window";
/// The centre code the scale test gives its runtime; the clip is normalized under it.
const CENTRE: [u8; 4] = *b"ZAU1";
/// The code the recorded SFDPS gives the flights of the centre the clip run stands for.
const FLIGHT_CENTRE: [u8; 4] = *b"ZAU\0";
/// Distinct warning texts kept for the report.
const MAX_WARNING_KINDS: usize = 24;
/// Characters of a warning text kept as its key.
const WARNING_KEY_CHARS: usize = 160;

/// The command-line values `--clip` adds to the scale tool. A7.2: cold struct.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipArgs {
    pub clip: Option<PathBuf>,
    /// `--then FILE` (repeatable, with `--whole-nas`): the clips of the days after `--clip`, read
    /// with it as one session.
    pub then: Vec<PathBuf>,
    pub out: Option<PathBuf>,
    pub from_s: i64,
    pub to_s: Option<i64>,
    pub snaps: Vec<i64>,
    pub chicago: bool,
    pub tag_audit: TagAuditMode,
    /// `--report-display`: the reference display reports each frame it draws, as the operator's
    /// display does, and the run counts what the engine made of the reports; needs `--render`.
    pub report_display: bool,
    /// The range the scope runs at, whole nautical miles, in place of the view's own.
    pub range_nm: Option<u32>,
    /// The frame width and height in pixels, in place of the profile's own.
    pub size: Option<(u32, u32)>,
    /// The Mode C intruder alert config file (`--mci-config`), read by the caller.
    pub mci_config: Option<PathBuf>,
    /// Recorded SFDPS files (`--sfdps`, repeatable) streamed with the clip, so tracks have flight
    /// plans associated.
    pub sfdps: Vec<PathBuf>,
    /// `--alert-dump DIR`: the tables of every alert shown ([`crate::scale_alert_dump`]).
    pub alert_dump: Option<PathBuf>,
    /// `--alert-rates`: beside them, what the conflict alert was given of each vertical rate
    /// ([`crate::scale_rate_dump`]).
    pub alert_rates: bool,
    /// `--ca-preset FILE`: conflict alert on this preset (facility ZAU) in place of the
    /// development settings, read by the caller.
    pub ca_preset: Option<PathBuf>,
    /// `--inject-tracker-failure FROM,TO`, `--inject-tracker-drop FROM,TO,EVERY` or
    /// `--inject-output-failure FROM,TO`: the drill of the raw picture.
    pub drill: Option<crate::scale_drill::Drill>,
}

/// Whether a clip run checks that every data block is on its own aircraft (OA-REG-085).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TagAuditMode {
    #[default]
    Off,
    /// Count and print; the run still succeeds.
    Report,
    /// Count and print; any count over zero fails the run.
    Strict,
}

fn clip_number(value: Option<String>, flag: &str) -> Result<i64, String> {
    value
        .ok_or_else(|| format!("{flag} needs a value"))?
        .parse()
        .map_err(|_| format!("{flag} needs a whole number of seconds"))
}

impl ClipArgs {
    /// Takes `flag` (and its value from `rest`) when it is one of the clip flags. `Ok(false)`
    /// leaves the flag to the caller.
    pub fn accept(
        &mut self,
        flag: &str,
        rest: &mut impl Iterator<Item = String>,
    ) -> Result<bool, String> {
        match flag {
            "--clip" => self.clip = Some(PathBuf::from(rest.next().ok_or("--clip needs a path")?)),
            "--then" => self
                .then
                .push(PathBuf::from(rest.next().ok_or("--then needs a path")?)),
            "--out" => self.out = Some(PathBuf::from(rest.next().ok_or("--out needs a path")?)),
            "--from" => self.from_s = clip_number(rest.next(), "--from")?,
            "--to" => self.to_s = Some(clip_number(rest.next(), "--to")?),
            "--snap" => {
                let list = rest.next().ok_or("--snap needs a list of seconds")?;
                for part in list.split(',') {
                    self.snaps
                        .push(clip_number(Some(part.to_string()), "--snap")?);
                }
            }
            "--mci-config" => {
                self.mci_config = Some(PathBuf::from(
                    rest.next().ok_or("--mci-config needs a path")?,
                ))
            }
            "--sfdps" => self
                .sfdps
                .push(PathBuf::from(rest.next().ok_or("--sfdps needs a path")?)),
            "--alert-dump" => {
                self.alert_dump = Some(PathBuf::from(
                    rest.next().ok_or("--alert-dump needs a directory")?,
                ))
            }
            "--alert-rates" => self.alert_rates = true,
            "--ca-preset" => {
                self.ca_preset = Some(PathBuf::from(
                    rest.next().ok_or("--ca-preset needs a path")?,
                ))
            }
            "--inject-tracker-failure" => {
                let text = rest
                    .next()
                    .ok_or("--inject-tracker-failure needs FROM,TO")?;
                self.drill = Some(crate::scale_drill::Drill::parse(&text)?);
            }
            "--inject-tracker-drop" => {
                let text = rest
                    .next()
                    .ok_or("--inject-tracker-drop needs FROM,TO,EVERY")?;
                self.drill = Some(crate::scale_drill::Drill::parse_drop(&text)?);
            }
            "--inject-output-failure" => {
                let text = rest.next().ok_or("--inject-output-failure needs FROM,TO")?;
                self.drill = Some(crate::scale_drill::Drill::parse_output(&text)?);
            }
            "--report-display" => self.report_display = true,
            "--tag-audit" => self.tag_audit = TagAuditMode::Report,
            "--tag-audit-strict" => self.tag_audit = TagAuditMode::Strict,
            "--view" => match rest.next().as_deref() {
                Some("conus") => self.chicago = false,
                Some("chicago") => self.chicago = true,
                _ => return Err("--view is conus or chicago".to_string()),
            },
            "--range" => {
                let text = rest.next().ok_or("--range needs nautical miles")?;
                self.range_nm = match text.parse::<u32>() {
                    Ok(nm @ 1..=20_000) => Some(nm),
                    _ => return Err("--range is whole nautical miles from 1 to 20000".to_string()),
                };
            }
            "--size" => {
                let text = rest.next().ok_or("--size needs WIDTHxHEIGHT")?;
                self.size = match text.split_once('x') {
                    Some((w, h)) => match (w.parse::<u32>(), h.parse::<u32>()) {
                        (Ok(w @ 1..=16_384), Ok(h @ 1..=16_384)) => Some((w, h)),
                        _ => return Err("--size is WIDTHxHEIGHT, each 1 to 16384".to_string()),
                    },
                    None => return Err("--size is WIDTHxHEIGHT, each 1 to 16384".to_string()),
                };
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// What a clip run does. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipConfig {
    pub from_s: i64,
    pub to_s: Option<i64>,
    pub warmup_s: u32,
    pub render: bool,
    pub msaw: bool,
    pub chicago: bool,
    pub range_nm: Option<u32>,
    pub size: Option<(u32, u32)>,
    pub snaps: Vec<i64>,
    pub out: Option<PathBuf>,
    /// The drill of the raw picture, when asked for.
    pub drill: Option<crate::scale_drill::Drill>,
    /// Print one progress line every ten seconds to standard error.
    pub progress: bool,
    /// Read every structure's size after each frame (`--memory`).
    pub memory: bool,
    /// Snapshot the resident memory by mapping at each new peak (`--heap`).
    pub heap: bool,
    /// Print the stage-time table after the report (`--stages`).
    pub stages: bool,
    /// The Mode C intruder alert (OA-DSP-134): judged on every frame and reported; a drawn scope lists and connects an open pair.
    pub mci: Option<crate::mci_session::MciConfig>,
    /// Check every drawn data block against the recorded reports (`--tag-audit`); needs `render`.
    pub tag_audit: TagAuditMode,
    /// The display reports each frame (`--report-display`); needs `render`.
    pub report_display: bool,
    /// Write the tables of every alert shown here (`--alert-dump`).
    pub alert_dump: Option<PathBuf>,
    /// Write what the alerts were given of each vertical rate too (`--alert-rates`).
    pub alert_rates: bool,
    /// The bytes of the conflict-alert preset of the run; none runs the development settings.
    pub ca_preset: Option<Vec<u8>>,
}

/// The tables of the vertical rates, when the run asks for them, on its own conflict-alert settings.
fn rate_dump(
    config: &ClipConfig,
    profile: crate::runtime::RegionalRunProfile,
) -> Result<Option<RateDump>, String> {
    if !config.alert_rates {
        return Ok(None);
    }
    let dir = config
        .alert_dump
        .as_deref()
        .ok_or("--alert-rates needs --alert-dump")?;
    let preset = match &config.ca_preset {
        Some(bytes) => {
            Some(oa_ca::ca_preset_parse(bytes, "ZAU").map_err(|e| format!("preset: {e}"))?)
        }
        None => None,
    };
    let settings = crate::surveillance::regional_ca_config(profile.surveillance, preset.as_ref());
    RateDump::new(settings, dir).map(Some)
}

/// Groups receipt-ordered events into one-second cutoffs and ticks the empty seconds between.
/// A7.2: cold struct.
#[derive(Default)]
pub struct Ticker {
    pending: Vec<NormalizedEvent>,
    pending_text: crate::input::RouteTexts,
    pending_ns: i64,
}

impl Ticker {
    /// Takes one event. A cutoff that closes, and every empty second before the event's, goes to
    /// `step` in order.
    pub fn push(
        &mut self,
        event: NormalizedEvent,
        step: &mut impl FnMut(i64, Vec<NormalizedEvent>, crate::input::RouteTexts) -> Result<(), String>,
    ) -> Result<(), String> {
        self.push_with_text(event, &crate::input::RouteTexts::new(), step)
    }

    /// [`Ticker::push`] for an event that may carry route text, held in `texts`; the cutoff that
    /// closes hands its texts to `step` with its events.
    pub fn push_with_text(
        &mut self,
        mut event: NormalizedEvent,
        texts: &crate::input::RouteTexts,
        step: &mut impl FnMut(i64, Vec<NormalizedEvent>, crate::input::RouteTexts) -> Result<(), String>,
    ) -> Result<(), String> {
        if event.receipt_ns % SECOND_NS != 0 {
            return Err("recorded receipt is not on a one-second cutoff".into());
        }
        if !self.pending.is_empty() {
            match event.receipt_ns.cmp(&self.pending_ns) {
                std::cmp::Ordering::Less => {
                    return Err("recorded cutoffs are not in order".into());
                }
                std::cmp::Ordering::Greater => self.close(Some(event.receipt_ns), step)?,
                std::cmp::Ordering::Equal => {}
            }
        }
        self.pending_ns = event.receipt_ns;
        let place = match &mut event.kind {
            crate::input::EventKind::FiledRoute { text, .. } => Some(text),
            crate::input::EventKind::ActiveCursor { fix, .. } => Some(fix),
            _ => None,
        };
        if let Some(place) = place {
            let bytes = texts.get(*place).ok_or("a route event's text is missing")?;
            *place = self
                .pending_text
                .push(bytes)
                .map_err(|e| format!("route text store: {e:?}"))?;
        }
        self.pending.push(event);
        Ok(())
    }

    /// Takes back the room of a cutoff's events once stepped, for the next cutoff's events: the
    /// events held so far move into it, when its room is larger than the ticker's own.
    pub fn recycle(&mut self, mut spare: Vec<NormalizedEvent>) {
        if self.pending.capacity() < spare.capacity() {
            spare.clear();
            spare.append(&mut self.pending);
            self.pending = spare;
        }
    }

    /// Closes the last cutoff.
    pub fn finish(
        &mut self,
        step: &mut impl FnMut(i64, Vec<NormalizedEvent>, crate::input::RouteTexts) -> Result<(), String>,
    ) -> Result<(), String> {
        self.close(None, step)
    }

    fn close(
        &mut self,
        next_ns: Option<i64>,
        step: &mut impl FnMut(i64, Vec<NormalizedEvent>, crate::input::RouteTexts) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let events = std::mem::take(&mut self.pending);
        let texts = std::mem::take(&mut self.pending_text);
        let receipt_ns = self.pending_ns;
        step(receipt_ns, events, texts)?;
        if let Some(next) = next_ns {
            let mut tick = receipt_ns + SECOND_NS;
            while tick < next {
                step(tick, Vec::new(), crate::input::RouteTexts::new())?;
                tick += SECOND_NS;
            }
        }
        Ok(())
    }
}

/// What a clip run accumulates beside the per-frame samples. A7.2: cold struct.
#[derive(Default)]
pub struct ClipTotals {
    pub frames: Vec<FrameSample>,
    pub previous_rows: u64,
    pub first_receipt_ns: Option<i64>,
    pub empty_ticks: u64,
    pub events_total: u64,
    pub step_ns_total: u64,
    pub peak_tracks: u32,
    pub peak_tracks_second: i64,
    pub peak_tracks_displayed: u32,
    pub ca_open_peak: u64,
    pub ca_closed_total: u64,
    pub msaw_frames: u64,
    pub msaw_degraded_frames: u64,
    pub msaw_open_peak: u64,
    pub msaw_closed_total: u64,
    pub warnings: BTreeMap<String, u64>,
    pub last_warning: String,
    pub snapped: Vec<i64>,
    /// What the scope did in each frame, when the drill runs.
    pub drill_frames: Vec<crate::scale_drill::DrillFrame>,
    /// The drill's counts and changes, and its verdict, once the run is over.
    pub drill_report: Option<Result<String, String>>,
    /// The raw picture's shortfall line, once the run is over: reports the tracker neither took
    /// nor counted a reason for (0 in normal running, OA-DSP-146).
    pub shortfall: String,
}

/// What a frame says that the totals keep.
pub struct FrameFacts<'a> {
    pub ca_open: u64,
    pub ca_closed: u64,
    pub msaw: Option<MsawFacts>,
    pub warnings: &'a [String],
}

/// What a frame's MSAW report says that the totals keep.
pub struct MsawFacts {
    pub open: u64,
    pub closed: u64,
    pub degraded: bool,
}

impl ClipTotals {
    /// Adds one frame; true when it has more live tracks than any before it.
    pub fn add_frame(&mut self, facts: &FrameFacts<'_>, sample: FrameSample, second: i64) -> bool {
        self.events_total += u64::from(sample.events);
        self.step_ns_total = self.step_ns_total.saturating_add(sample.step_ns);
        self.ca_open_peak = self.ca_open_peak.max(facts.ca_open);
        self.ca_closed_total += facts.ca_closed;
        if let Some(m) = &facts.msaw {
            self.msaw_frames += 1;
            self.msaw_open_peak = self.msaw_open_peak.max(m.open);
            self.msaw_closed_total += m.closed;
            if m.degraded {
                self.msaw_degraded_frames += 1;
            }
        }
        for text in facts.warnings {
            let key: String = text.chars().take(WARNING_KEY_CHARS).collect();
            if self.warnings.len() < MAX_WARNING_KINDS || self.warnings.contains_key(&key) {
                *self.warnings.entry(key).or_insert(0) += 1;
            }
        }
        if let Some(text) = facts.warnings.first() {
            self.last_warning.clone_from(text);
        }
        let busiest = sample.tracks > self.peak_tracks;
        if busiest {
            self.peak_tracks = sample.tracks;
            self.peak_tracks_second = second;
            self.peak_tracks_displayed = sample.displayed;
        }
        self.frames.push(sample);
        busiest
    }
}

/// A finished clip run. A7.2: cold struct.
pub struct ClipRun {
    pub result: RunResult,
    pub totals: ClipTotals,
    pub summary: Option<NormalizedStreamSummary>,
    /// The per-structure memory report, when `--memory` asked for it.
    pub memory: Option<MemoryReport>,
    /// The by-mapping resident report, when `--heap` asked for it.
    pub heap: Option<String>,
    /// The Mode C intruder alert's totals, when the run gave a config.
    pub mci: Option<crate::mci_session::MciTotals>,
    /// The tag association audit, when `--tag-audit` asked for it.
    pub tag_audit: Option<TagAuditOutcome>,
    /// The frames the report statuses stood in and what the engine made of the display's reports,
    /// when `--report-display` asked for them.
    pub display_reports: Option<(DisplayTally, crate::display_report::ReportCounts)>,
}

/// What the tag association audit found. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagAuditOutcome {
    pub report: String,
    /// Findings over every class.
    pub total: u64,
}

fn write_ppm(path: &Path, runtime: &RegionalRuntime) -> Result<(), String> {
    let pixels = regional_pixels(runtime)?;
    let spec = regional_frame_spec(runtime)?;
    let mut ppm = Vec::new();
    oa_display::ppm::write_ppm(&mut ppm, &spec, pixels).map_err(|e| format!("PPM: {e}"))?;
    oa_sealed::refuse(path).map_err(|e| format!("guarded output: {e}"))?;
    // A repeated busiest-frame snapshot replaces the earlier one.
    let _ = fs::remove_file(path);
    // seal-allow: create-new frame output after guard refusal; it is never used as input.
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    oa_sealed::Sealed::production()
        .verify_open(path, &file)
        .map_err(|e| e.to_string())?;
    file.write_all(&ppm)
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())
}

/// A net report that is anything but running.
fn net_degraded(report: &oa_safety::net::NetReport) -> bool {
    *report != oa_safety::net::NetReport::Running
}

/// The result of a step with the run's own stop taken as done.
fn stopped_is_done(result: Result<(), String>) -> Result<(), String> {
    match result {
        Err(text) if text.contains(STOP) => Ok(()),
        other => other,
    }
}

/// Whether the frame `index` of the window gets a progress line: every tenth, when asked for.
fn progress_due(progress: bool, index: u32) -> bool {
    progress && index % 10 == 0
}

/// Whether the frame `index` of the window is the first.
fn is_first_frame(index: u32) -> bool {
    index == 0
}

/// Whether the frame `index` of the window is the last of the `warmup_s` seconds of warm-up.
fn ends_warmup(index: u32, warmup_s: u32) -> bool {
    i64::from(index) + 1 == i64::from(warmup_s)
}

struct Stepper<'a> {
    config: &'a ClipConfig,
    runtime: RegionalRuntime,
    totals: ClipTotals,
    started: Instant,
    sampler: Option<MemorySampler>,
    heap: Option<HeapSampler>,
    audit: Option<TagAudit>,
    /// The events of the cutoff just stepped, emptied, for the ticker to take back.
    spare_events: Vec<NormalizedEvent>,
    /// What the engine made of the display's reports, when the display reports.
    reports: Option<DisplayTally>,
    dump: Option<AlertDump>,
    rates: Option<RateDump>,
}

/// The frames in which the report statuses stood, over a run in which the display reports each
/// frame it draws. A7.2: cold struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayTally {
    pub frames: u64,
    /// Frames that carried DISPLAY NOT PRESENTING (status kind 20).
    pub not_presenting: u64,
    /// Frames that carried REQUIRED NOT PRESENTED (status kind 21).
    pub required_not_presented: u64,
    /// Of those, the frames raised by conflict alerts alone, and the frames in which an item of
    /// another net or a status was also not presented.
    pub raised_by_conflicts_only: u64,
    pub raised_with_other_items: u64,
}

/// The recorded reports so far and what the drawn frames have been checked for.
#[derive(Default)]
struct TagAudit {
    book: Book,
    audit: Audit,
}

impl Stepper<'_> {
    /// One receipt cutoff, measured. `Err(STOP)` from the `--to` second on; seconds before
    /// `--from` are skipped.
    fn step(
        &mut self,
        receipt_ns: i64,
        events: Vec<NormalizedEvent>,
        route_text: crate::input::RouteTexts,
    ) -> Result<(), String> {
        let first = *self.totals.first_receipt_ns.get_or_insert(receipt_ns);
        let second = (receipt_ns - first) / SECOND_NS;
        if self.config.to_s.is_some_and(|to| second >= to) {
            return Err(STOP.to_string());
        }
        if second < self.config.from_s {
            return Ok(());
        }
        if events.is_empty() {
            self.totals.empty_ticks += 1;
        }
        if let Some(tag) = self.audit.as_mut() {
            for event in &events {
                tag.book.note(event);
            }
        }
        if let Some(dump) = self.dump.as_mut() {
            for event in &events {
                dump.note(event);
            }
        }
        if let Some(rates) = self.rates.as_mut() {
            for event in &events {
                rates.note(event);
            }
        }
        let batch = ReceiptBatch {
            receipt_ns,
            source_clock_regressions: 0,
            events,
            route_text,
        };
        let index = u32::try_from(second - self.config.from_s).unwrap_or(u32::MAX);
        if let Some(drill) = &self.config.drill {
            drill.apply(&mut self.runtime, second);
        }
        let (sample, frame) = measure_step(
            &mut self.runtime,
            &batch,
            index,
            &mut self.totals.previous_rows,
        )
        .map_err(|text| format!("second {second}: {text}"))?;
        self.spare_events = batch.events;
        self.spare_events.clear();
        if progress_due(self.config.progress, index) {
            eprintln!(
                "second {second} wall {:.0} s tracks {} events {} step {:.0} ms rss {} MiB ca_open {}",
                self.started.elapsed().as_secs_f64(),
                sample.tracks,
                sample.events,
                sample.step_ns as f64 / 1.0e6,
                sample.peak_rss_kib / 1024,
                sample.counters.ca_open
            );
        }
        if let Some(sampler) = self.sampler.as_mut() {
            sampler.sample(&self.runtime, &frame);
            if is_first_frame(index) {
                sampler.stage("after the first frame");
            }
            if ends_warmup(index, self.config.warmup_s) {
                sampler.stage("end of warm-up");
            }
        }
        if let Some(heap) = self.heap.as_mut() {
            let runtime = &self.runtime;
            heap.sample(|| crate::scale_memory::heap_spans(runtime, Some(&frame)));
        }
        if self.config.drill.is_some() {
            self.totals.drill_frames.push(crate::scale_drill::observe(
                second,
                &frame,
                crate::runtime::regional_raw_fallback(&self.runtime)
                    .counts()
                    .active,
                usize::try_from(sample.events).unwrap_or(usize::MAX),
            ));
        }
        if let Some(tag) = self.audit.as_mut() {
            let (drawn, leaders) = regional_drawn_blocks(&self.runtime)
                .ok_or_else(|| format!("second {second}: the tag audit has no drawn frame"))?;
            tag.audit
                .frame(frame.surveillance.time_ns, &drawn, &leaders, &tag.book);
        }
        if let Some(dump) = self.dump.as_mut() {
            dump.frame(&frame.surveillance);
        }
        if let Some(rates) = self.rates.as_mut() {
            let frame = &frame.surveillance;
            rates.frame(
                frame.time_ns,
                &crate::measure_access::rate_rows(&self.runtime, frame.time_ns),
                &frame.tracks,
                &frame.ca_open,
                &crate::measure_access::ca_open_all(&self.runtime),
            )?;
        }
        self.report_display(sample.step_ns, &frame, second)?;
        let busiest = self.record(&frame, sample, second);
        crate::runtime::regional_reclaim(&mut self.runtime, frame);
        self.snapshots(second, index, busiest)
    }

    /// The display's report of the frame just drawn, taken by the engine; and whether the report
    /// statuses stood in the frame. The time the display took is the time of the step, which
    /// includes the draw.
    fn report_display(
        &mut self,
        step_ns: u64,
        _frame: &crate::runtime::RegionalFrame,
        second: i64,
    ) -> Result<(), String> {
        let Some(tally) = self.reports.as_mut() else {
            return Ok(());
        };
        let (not_presenting, required_not_presented) = self.runtime.display_report_statuses_stand();
        tally.frames += 1;
        tally.not_presenting += u64::from(not_presenting);
        tally.required_not_presented += u64::from(required_not_presented);
        if required_not_presented {
            let (_, other) = self.runtime.display_report_causes();
            tally.raised_by_conflicts_only += u64::from(other == 0);
            tally.raised_with_other_items += u64::from(other != 0);
        }
        let latency = i64::try_from(step_ns).unwrap_or(i64::MAX);
        let (bytes, answers) =
            crate::runtime::regional_display_report(&mut self.runtime, 1, latency)
                .map(|(b, a)| (b.to_vec(), a))
                .map_err(|e| format!("second {second}: report: {e}"))?;
        // The engine takes it through the input-log function, as the operator's does.
        let _ =
            crate::runtime::regional_accept_report_answering(&mut self.runtime, answers, &bytes);
        Ok(())
    }

    fn record(
        &mut self,
        frame: &crate::runtime::RegionalFrame,
        sample: FrameSample,
        second: i64,
    ) -> bool {
        let s = &frame.surveillance;
        let msaw = s.msaw.as_ref().map(|m| MsawFacts {
            open: m.open.len() as u64,
            closed: m.closed.len() as u64,
            degraded: net_degraded(&m.report),
        });
        let facts = FrameFacts {
            ca_open: s.ca_open.len() as u64,
            ca_closed: s.ca_closed.len() as u64,
            msaw,
            warnings: &s.warnings,
        };
        self.totals.add_frame(&facts, sample, second)
    }

    /// Writes the requested second's frame and, when this frame is the busiest so far, that one
    /// (after the warm-up).
    fn snapshots(&mut self, second: i64, index: u32, busiest: bool) -> Result<(), String> {
        let (Some(out), true) = (&self.config.out, self.config.render) else {
            return Ok(());
        };
        if busiest && index >= self.config.warmup_s {
            write_ppm(&out.join("busiest.ppm"), &self.runtime)?;
        }
        if self.config.snaps.contains(&second) && !self.totals.snapped.contains(&second) {
            self.totals.snapped.push(second);
            write_ppm(&out.join(format!("second-{second:04}.ppm")), &self.runtime)?;
        }
        Ok(())
    }
}

/// Runs the clip feed through the runtime. `feed` hands every normalized event, in receipt
/// order, to the closure it is given, and returns the normalizer's summary when it has one; an
/// `Err` holding [`STOP`] ends the run early without failing it.
pub fn run_clip_events(
    config: &ClipConfig,
    feed: impl FnOnce(
        &mut dyn FnMut(NormalizedEvent) -> Result<(), String>,
    ) -> Result<Option<NormalizedStreamSummary>, String>,
) -> Result<ClipRun, String> {
    run_clip_events_with_text(config, |sink| {
        feed(&mut |event| sink(event, &crate::input::RouteTexts::new()))
    })
}

/// [`run_clip_events`] for a feed whose events may carry route text: the sink takes the text the
/// event's reference names beside the event.
pub fn run_clip_events_with_text(
    config: &ClipConfig,
    feed: impl FnOnce(
        &mut dyn FnMut(NormalizedEvent, &crate::input::RouteTexts) -> Result<(), String>,
    ) -> Result<Option<NormalizedStreamSummary>, String>,
) -> Result<ClipRun, String> {
    let load_start = load_average();
    let started = Instant::now();
    let mut profile = profile_for(config.render);
    if let Some((width, height)) = config.size {
        profile.surveillance.frame_width = width;
        profile.surveillance.frame_height = height;
    }
    let mut view = centre_for(if config.chicago {
        LoadVariant::Dense
    } else {
        LoadVariant::Conus
    });
    if let Some(nm) = config.range_nm {
        view.range_nm = f64::from(nm);
    }
    if config.report_display && !config.render {
        return Err(
            "--report-display needs --render: the display reports what it drew".to_string(),
        );
    }
    if config.tag_audit != TagAuditMode::Off && !config.render {
        return Err("--tag-audit needs --render: the audit reads the drawn blocks".to_string());
    }
    let rates = rate_dump(config, profile)?;
    let mut runtime = match &config.ca_preset {
        Some(preset) => new_runtime_with_ca_preset(view, profile, config.msaw, preset)?,
        None => new_runtime(view, profile, config.msaw)?,
    };
    if let Some(mci) = &config.mci {
        crate::runtime::regional_enable_mci(&mut runtime, mci)?;
    }
    if let Some(out) = &config.out {
        fs::create_dir_all(out).map_err(|e| e.to_string())?;
    }
    let setup_s = started.elapsed().as_secs_f64();
    let mut stepper = Stepper {
        config,
        runtime,
        totals: ClipTotals::default(),
        started,
        heap: config.heap.then(HeapSampler::new),
        audit: (config.tag_audit != TagAuditMode::Off).then(TagAudit::default),
        reports: config.report_display.then(DisplayTally::default),
        sampler: config.memory.then(|| {
            let mut sampler = MemorySampler::new();
            sampler.stage("after the runtime is built");
            sampler
        }),
        spare_events: Vec::new(),
        dump: config.alert_dump.is_some().then(AlertDump::default),
        rates,
    };
    let mut ticker = Ticker::default();
    let fed = feed(&mut |event, texts| {
        let stepped = ticker.push_with_text(event, texts, &mut |ns, events, route_text| {
            stepper.step(ns, events, route_text)
        });
        ticker.recycle(std::mem::take(&mut stepper.spare_events));
        stepped
    });
    let (summary, complete) = match fed {
        Ok(summary) => (summary, true),
        Err(text) if text.contains(STOP) => (None, false),
        Err(text) => return Err(text),
    };
    if complete {
        stopped_is_done(
            ticker.finish(&mut |ns, events, route_text| stepper.step(ns, events, route_text)),
        )?;
    }
    let wall_s = stepper.started.elapsed().as_secs_f64();
    if let (Some(dump), Some(dir)) = (stepper.dump.take(), &config.alert_dump) {
        dump.write(
            dir,
            crate::runtime::regional_level_bust_alerts_raised(&stepper.runtime),
            crate::runtime::regional_scope_view_px(&stepper.runtime),
        )?;
    }
    if let Some(rates) = stepper.rates.take() {
        rates.finish()?;
    }
    let memory = match stepper.sampler.take() {
        Some(mut sampler) => {
            sampler.clone_probe(&stepper.runtime)?;
            Some(sampler.finish())
        }
        None => None,
    };
    let heap = match stepper.heap.take() {
        Some(heap) => {
            let spans = crate::scale_memory::heap_spans(&stepper.runtime, None);
            Some(heap.finish(spans))
        }
        None => None,
    };
    let mci = crate::runtime::regional_mci_totals(&stepper.runtime).cloned();
    let mut totals = stepper.totals;
    let raw_state = crate::runtime::regional_raw_fallback(&stepper.runtime);
    totals.shortfall = crate::scale_drill::shortfall_line(raw_state.counts())
        + &crate::scale_drill::unexplained_moved_line(raw_state);
    if let Some(drill) = &config.drill {
        let state = crate::runtime::regional_raw_fallback(&stepper.runtime);
        let lines = crate::scale_drill::log_lines(state.counts(), state.log())
            + &crate::scale_drill::unexplained_moved_line(state);
        totals.drill_report = Some(
            crate::scale_drill::verdict(&totals.drill_frames, drill)
                .map(|text| lines.clone() + &text)
                .map_err(|text| lines + &text),
        );
    }
    let tag_audit = stepper.audit.take();
    let display_reports = stepper
        .reports
        .map(|tally| (tally, stepper.runtime.display_report_counts()));
    let result = RunResult {
        config: RunConfig {
            load: LoadSpec {
                seed: 0,
                aircraft: 0,
                variant: LoadVariant::Conus,
            },
            seconds: u32::try_from(totals.frames.len()).unwrap_or(u32::MAX),
            warmup_s: config.warmup_s,
            render: config.render,
            msaw: config.msaw,
            ca_reference: false,
        },
        profile_tracks: profile.surveillance.max_tracks,
        frames: totals.frames.clone(),
        wall_s,
        setup_s,
        load_start,
        load_end: load_average(),
        last_warning: totals.last_warning.clone(),
    };
    Ok(ClipRun {
        result,
        totals,
        summary,
        memory,
        heap,
        mci,
        display_reports,
        tag_audit: tag_audit.map(|t| TagAuditOutcome {
            report: t.audit.report(&t.book),
            total: t.audit.total(),
        }),
    })
}

/// [`run_clip_events`] over a clip file read through the importer's normalizer.
pub fn run_clip_file(
    config: &ClipConfig,
    clip: &Path,
    sfdps: &[PathBuf],
) -> Result<ClipRun, String> {
    let mut inputs = vec![StreamInput {
        source: RecordingSource::Adsb,
        path: clip.to_path_buf(),
    }];
    inputs.extend(sfdps.iter().map(|path| StreamInput {
        source: RecordingSource::Sfdps,
        path: path.clone(),
    }));
    run_clip_events_with_text(config, |sink| {
        stream_normalized_events(&inputs, None, CENTRE, |mut event, _provenance, texts| {
            if event.source == crate::input::SourceKind::Flight {
                // The recorded SFDPS carries every centre's copy of a flight under that centre's
                // code; the runtime here is ZAU1, so only ZAU's flights are kept and are given its
                // code. A feed-state row is about the whole feed and passes unchanged.
                if matches!(event.kind, crate::input::EventKind::FeedState { .. }) {
                    // unchanged
                } else if event.centre == FLIGHT_CENTRE {
                    event.centre = CENTRE;
                } else {
                    return Ok(());
                }
            }
            sink(event, texts)
        })
        .map(Some)
    })
}

/// `min`, `p50`, `p99` and `max` of `values` on one line.
pub fn four(values: &mut [u64]) -> String {
    let min = values.iter().copied().min().unwrap_or(0);
    let max = values.iter().copied().max().unwrap_or(0);
    format!(
        "min {min}  p50 {}  p99 {}  max {max}",
        percentile(values, 50),
        percentile(values, 99)
    )
}

/// The frames in which `pick` is not zero: their count and the first and last frame's second.
pub fn nonzero_frames(
    frames: &[FrameSample],
    pick: impl Fn(&FrameSample) -> u64,
) -> (usize, Option<u32>, Option<u32>) {
    let hit: Vec<u32> = frames
        .iter()
        .filter(|f| pick(f) != 0)
        .map(|f| f.second)
        .collect();
    (hit.len(), hit.first().copied(), hit.last().copied())
}

/// One row per frame, aggregate counts only.
pub fn frames_csv(frames: &[FrameSample]) -> String {
    let mut text = String::from(
        "second,reports,tracks,tentative,step_ms,ca_open,ca_grid_work,ca_work_short\n",
    );
    for f in frames {
        text.push_str(&format!(
            "{},{},{},{},{:.1},{},{},{}\n",
            f.second,
            f.events,
            f.tracks,
            f.tentative,
            f.step_ns as f64 / 1.0e6,
            f.counters.ca_open,
            f.counters.ca_grid_work,
            f.counters.ca_work_short
        ));
    }
    text
}

/// The run-time line: runtime and wall seconds for `window_s` seconds of traffic.
pub fn realtime_line(step_ns_total: u64, wall_s: f64, window_s: i64) -> String {
    let window = window_s.max(1) as f64;
    format!(
        "stepped runtime time {:.1} s of {:.1} s wall for {} s of traffic: real-time factor {:.2} wall/traffic ({:.2} runtime-only)",
        step_ns_total as f64 / 1.0e9,
        wall_s,
        window_s.max(1),
        wall_s / window,
        step_ns_total as f64 / 1.0e9 / window
    )
}

type LossPick = (&'static str, fn(&FrameSample) -> u64);

const LOSSES: [LossPick; 8] = [
    ("CA work_short", |f| f.counters.ca_work_short),
    ("CA tracks_unscanned", |f| f.counters.ca_tracks_unscanned),
    ("CA input_short", |f| f.counters.ca_input_short),
    ("CA candidates_dropped", |f| {
        f.counters.ca_candidates_dropped
    }),
    ("tracks_not_shown", |f| f.counters.tracks_not_shown),
    ("MSAW open_table_refused", |f| {
        f.counters.msaw_open_table_refused
    }),
    ("tracker capacity_refused", |f| {
        f.counters.tracker_capacity_refused
    }),
    ("display refused", |f| f.counters.display_refused),
];

/// The report of a clip run: header, the scale table after the warm-up, whole-window spreads,
/// peaks, loss-counter frame counts, warnings and the run-time line.
pub fn clip_report(run: &ClipRun, config: &ClipConfig) -> String {
    let t = &run.totals;
    let mut out = format!(
        "== recorded clip: {} cutoffs stepped ({} empty), {} reports, view {}{}, {} ==\n(table below: frames after the first {} s)\n",
        t.frames.len(),
        t.empty_ticks,
        t.events_total,
        if config.chicago { "chicago" } else { "conus" },
        config
            .range_nm
            .map_or_else(String::new, |nm| format!(" {nm} NM")),
        if config.render {
            "scope drawn"
        } else {
            "analysis only"
        },
        config.warmup_s
    );
    out.push_str(&report_body(&run.result));
    let mut us: Vec<u64> = t.frames.iter().map(|f| f.step_ns / 1000).collect();
    out.push_str(&format!(
        "whole window frame compute us: {}\n",
        four(&mut us)
    ));
    let mut reports: Vec<u64> = t.frames.iter().map(|f| u64::from(f.events)).collect();
    out.push_str(&format!(
        "whole window reports per frame: {}\n",
        four(&mut reports)
    ));
    let mut tracks: Vec<u64> = t.frames.iter().map(|f| u64::from(f.tracks)).collect();
    out.push_str(&format!(
        "whole window live tracks: {}\n",
        four(&mut tracks)
    ));
    out.push_str(&format!(
        "peak live tracks {} (second {}, displayed {})\n",
        t.peak_tracks, t.peak_tracks_second, t.peak_tracks_displayed
    ));
    out.push_str(&format!(
        "CA: peak open {}  closed episodes {}  open at end {}\n",
        t.ca_open_peak,
        t.ca_closed_total,
        t.frames.last().map_or(0, |f| f.counters.ca_open)
    ));
    if config.msaw {
        out.push_str(&format!(
            "MSAW: frames {}  degraded frames {}  peak open {}  closed episodes {}\n",
            t.msaw_frames, t.msaw_degraded_frames, t.msaw_open_peak, t.msaw_closed_total
        ));
    }
    for (label, pick) in LOSSES {
        let (count, first, last) = nonzero_frames(&t.frames, pick);
        out.push_str(&format!(
            "loss counter {label}: nonzero in {count} frames (first second {first:?}, last {last:?})\n"
        ));
    }
    for (text, frames) in &t.warnings {
        out.push_str(&format!("warning in {frames} frames: {text}\n"));
    }
    out.push_str(&realtime_line(
        t.step_ns_total,
        run.result.wall_s,
        i64::try_from(t.frames.len()).unwrap_or(i64::MAX),
    ));
    out.push_str(&format!(
        "\nprocess peak RSS MiB {}\n",
        peak_rss_kib() / 1024
    ));
    match &run.summary {
        Some(s) => {
            out.push_str(&format!(
            "normalizer: events {} quarantine_rows {} manual_handling {} unprocessed_frames {}\n",
            s.normalized_events, s.quarantine_rows, s.manual_handling_required, s.unprocessed_frames
        ))
        }
        None => out.push_str("normalizer: stream ended early at --to\n"),
    }
    out
}

/// Adds the tag association report to `text`; in strict mode a finding makes it the error.
fn append_tag_audit(
    text: &mut String,
    audit: Option<&TagAuditOutcome>,
    config: &ClipConfig,
) -> Result<(), String> {
    let Some(audit) = audit else { return Ok(()) };
    text.push_str(&audit.report);
    if audit.total > 0 && config.tag_audit == TagAuditMode::Strict {
        return Err(format!(
            "{text}tag association: {} findings, the strict audit fails the run",
            audit.total
        ));
    }
    Ok(())
}

/// Runs the clip and returns its report, writing `frames.csv` beside the frames when `--out`
/// is given.
pub fn run_clip_report(
    config: &ClipConfig,
    clip: &Path,
    sfdps: &[PathBuf],
) -> Result<String, String> {
    let run = run_clip_file(config, clip, sfdps)?;
    if let Some(out) = &config.out {
        let path = out.join("frames.csv");
        oa_sealed::refuse(&path).map_err(|e| format!("guarded output: {e}"))?;
        let _ = fs::remove_file(&path);
        fs::write(&path, frames_csv(&run.totals.frames)).map_err(|e| e.to_string())?;
    }
    let mut text = clip_report(&run, config);
    if config.drill.is_none() {
        text.push_str(&run.totals.shortfall);
    }
    match &run.totals.drill_report {
        Some(Ok(drill)) => text.push_str(drill),
        Some(Err(drill)) => return Err(format!("{text}\n{drill}")),
        None => {}
    }
    if let Some(memory) = &run.memory {
        text.push_str(&memory.to_tsv());
    }
    if config.stages {
        text.push_str(&crate::scale_stages::stage_table(&run.result));
    }
    append_tag_audit(&mut text, run.tag_audit.as_ref(), config)?;
    if let Some((tally, counts)) = &run.display_reports {
        text.push_str(&display_reports_line(tally, counts));
    }
    if let Some(heap) = &run.heap {
        text.push_str(heap);
    }
    if let Some(mci) = &run.mci {
        text.push_str(&crate::mci_session::report(mci));
    }
    Ok(text)
}

/// The display's reports over a run: the frames the two report statuses stood in, and what the
/// engine counted (OA-DIF-016 to OA-DIF-018). The reasons are off area, list full, hidden under an
/// allowed rule and not drawn, in that order.
fn display_reports_line(
    tally: &DisplayTally,
    counts: &crate::display_report::ReportCounts,
) -> String {
    format!(
        "display reports: {} frames, DISPLAY NOT PRESENTING in {} frames, REQUIRED NOT PRESENTED in {} frames ({} by conflict alerts alone, {} with other items); taken {} on time {} late {} refused {:?} (not well formed, frame unknown, repeated, items mismatch); required items not presented by reason {:?}; alerts by net {:?}; conflict alerts by grade (0 to 3) {:?}; statuses by kind {:?}\n",
        tally.frames,
        tally.not_presenting,
        tally.required_not_presented,
        tally.raised_by_conflicts_only,
        tally.raised_with_other_items,
        counts.taken,
        counts.on_time,
        counts.late,
        counts.refused,
        counts.not_presented,
        counts.alerts_by_net,
        counts.conflict_by_grade,
        counts.statuses_by_kind
    )
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    // REQ: OA-DSP-146
    #[test]
    fn the_drill_flags_set_their_own_drill() {
        use crate::scale_drill::{Drill, DrillKind};
        for (flag, value, kind) in [
            ("--inject-tracker-failure", "3,9", DrillKind::Nothing),
            (
                "--inject-tracker-drop",
                "3,9,7",
                DrillKind::Drop { every: 7 },
            ),
            ("--inject-output-failure", "3,9", DrillKind::Output),
        ] {
            let mut args = ClipArgs::default();
            let mut rest = vec![value.to_owned()].into_iter();
            assert_eq!(args.accept(flag, &mut rest), Ok(true), "{flag}");
            assert_eq!(
                args.drill,
                Some(Drill {
                    from_s: 3,
                    to_s: 9,
                    kind
                }),
                "{flag}"
            );
        }
    }

    use super::*;
    use crate::scale_load::ScaleLoad;
    use crate::scale_run::Counters;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(1);

    fn temp_path(label: &str) -> PathBuf {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("oa_scale_clip_{label}_{}_{id}", std::process::id()))
    }

    fn events_at(second: u32) -> Vec<NormalizedEvent> {
        let spec = LoadSpec {
            seed: 7,
            aircraft: 30,
            variant: LoadVariant::Conus,
        };
        ScaleLoad::new(spec).batch(second).unwrap().events
    }

    fn config() -> ClipConfig {
        ClipConfig {
            from_s: 0,
            to_s: None,
            warmup_s: 0,
            render: false,
            msaw: false,
            chicago: false,
            range_nm: None,
            size: None,
            snaps: Vec::new(),
            drill: None,
            out: None,
            progress: false,
            memory: false,
            heap: false,
            stages: false,
            mci: None,
            tag_audit: TagAuditMode::Off,
            report_display: false,
            alert_dump: None,
            alert_rates: false,
            ca_preset: None,
        }
    }

    fn collect(seconds: &[u32]) -> Result<Vec<(i64, usize)>, String> {
        let mut ticker = Ticker::default();
        let mut steps = Vec::new();
        // A ticker that never reaches the next cutoff would fill this vector without end.
        let mut step = |ns: i64, events: Vec<NormalizedEvent>, _: crate::input::RouteTexts| {
            if steps.len() > 1000 {
                return Err("runaway ticker".to_string());
            }
            steps.push((ns, events.len()));
            Ok(())
        };
        for second in seconds {
            for event in events_at(*second) {
                ticker.push(event, &mut step)?;
            }
        }
        ticker.finish(&mut step)?;
        Ok(steps)
    }

    // REQ: OA-REG-070
    #[test]
    fn the_first_frame_is_index_zero_only() {
        assert!(is_first_frame(0));
        assert!(!is_first_frame(1));
        assert!(!is_first_frame(u32::MAX));
    }

    // REQ: OA-REG-070
    #[test]
    fn warm_up_ends_on_the_frame_before_the_warm_up_second_count() {
        assert!(ends_warmup(0, 1));
        assert!(ends_warmup(1, 2));
        assert!(ends_warmup(2, 3));
        assert!(ends_warmup(9, 10));
        assert!(!ends_warmup(2, 2));
        assert!(!ends_warmup(3, 2));
        assert!(!ends_warmup(0, 2));
        assert!(!ends_warmup(1, 1));
        assert!(!ends_warmup(0, 0));
        assert!(!ends_warmup(1, 0));
        // The largest index does not overflow.
        assert!(!ends_warmup(u32::MAX, u32::MAX));
        assert!(ends_warmup(u32::MAX - 1, u32::MAX));
    }

    // REQ: OA-REG-069
    #[test]
    fn ticker_closes_each_second_and_ticks_the_empty_ones_between() {
        let n = |s| events_at(s).len();
        assert!(n(1) > 0 && n(2) > 0 && n(5) > 0);
        let steps = collect(&[1, 2, 5]).unwrap();
        assert_eq!(
            steps,
            vec![
                (SECOND_NS, n(1)),
                (2 * SECOND_NS, n(2)),
                (3 * SECOND_NS, 0),
                (4 * SECOND_NS, 0),
                (5 * SECOND_NS, n(5)),
            ]
        );
        assert_eq!(collect(&[]).unwrap(), vec![]);
        assert_eq!(
            collect(&[3]).unwrap(),
            vec![(3 * SECOND_NS, events_at(3).len())]
        );
    }

    // REQ: OA-REG-069
    #[test]
    fn a_recycled_list_keeps_its_room_and_the_events_held() {
        let mut ticker = Ticker::default();
        let mut sizes = Vec::new();
        let mut step = |_: i64, events: Vec<NormalizedEvent>, _: crate::input::RouteTexts| {
            sizes.push(events.len());
            Ok(())
        };
        let mut spare = Vec::with_capacity(4096);
        for event in events_at(1) {
            ticker.push(event, &mut step).unwrap();
        }
        // The first event of the next second closes the first and is held while the room returns.
        let next = events_at(2);
        ticker.push(next[0], &mut step).unwrap();
        ticker.recycle(std::mem::take(&mut spare));
        for event in &next[1..] {
            ticker.push(*event, &mut step).unwrap();
        }
        ticker.finish(&mut step).unwrap();
        assert_eq!(sizes, vec![events_at(1).len(), next.len()]);
        assert!(ticker.pending.capacity() >= 4096 || ticker.pending.is_empty());
    }

    // REQ: OA-REG-069
    #[test]
    fn ticker_refuses_an_off_grid_or_out_of_order_receipt() {
        let mut ticker = Ticker::default();
        let mut step = |_: i64, _: Vec<NormalizedEvent>, _: crate::input::RouteTexts| Ok(());
        let mut off = events_at(1).remove(0);
        off.receipt_ns += 1;
        assert_eq!(
            ticker.push(off, &mut step),
            Err("recorded receipt is not on a one-second cutoff".to_string())
        );
        for event in events_at(3) {
            ticker.push(event, &mut step).unwrap();
        }
        let early = events_at(2).remove(0);
        assert_eq!(
            ticker.push(early, &mut step),
            Err("recorded cutoffs are not in order".to_string())
        );
    }

    // REQ: OA-REG-069
    #[test]
    fn ticker_passes_a_failed_step_on() {
        let mut ticker = Ticker::default();
        let mut step =
            |_: i64, _: Vec<NormalizedEvent>, _: crate::input::RouteTexts| Err("no".to_string());
        for event in events_at(1) {
            ticker.push(event, &mut step).unwrap();
        }
        let next = events_at(2).remove(0);
        assert_eq!(ticker.push(next, &mut step), Err("no".to_string()));
    }

    fn parse(flags: &[&str]) -> Result<(ClipArgs, Vec<String>), String> {
        let mut args = ClipArgs::default();
        let mut rest = flags.iter().map(|f| f.to_string());
        let mut left = Vec::new();
        while let Some(flag) = rest.next() {
            if !args.accept(&flag, &mut rest)? {
                left.push(flag);
            }
        }
        Ok((args, left))
    }

    // REQ: OA-REG-069
    #[test]
    fn clip_flags_set_their_fields_and_leave_the_rest_to_the_caller() {
        let (args, left) = parse(&[
            "--clip", "a.clip", "--out", "o", "--from", "5", "--to", "9", "--snap", "1,2,3",
            "--view", "chicago", "--render",
        ])
        .unwrap();
        assert_eq!(args.clip, Some(PathBuf::from("a.clip")));
        assert_eq!(args.out, Some(PathBuf::from("o")));
        assert_eq!((args.from_s, args.to_s), (5, Some(9)));
        assert_eq!(args.snaps, vec![1, 2, 3]);
        assert!(args.chicago);
        assert_eq!(left, vec!["--render".to_string()]);
        assert!(!parse(&["--view", "conus"]).unwrap().0.chicago);
        assert_eq!(ClipArgs::default(), parse(&[]).unwrap().0);
        let (viewed, _) = parse(&["--view", "chicago", "--view", "conus"]).unwrap();
        assert!(!viewed.chicago);
    }

    // REQ: OA-REG-069
    #[test]
    fn a_clip_run_with_the_alert_tables_writes_every_report_and_frame() {
        let (args, _) = parse(&["--alert-dump", "d", "--alert-rates", "--ca-preset", "p"]).unwrap();
        assert!(args.alert_rates);
        assert_eq!(args.alert_dump, Some(PathBuf::from("d")));
        assert_eq!(args.ca_preset, Some(PathBuf::from("p")));

        let dir = temp_path("alert_dump");
        let mut run_config = config();
        run_config.alert_dump = Some(dir.clone());
        run_config.alert_rates = true;
        run_config.ca_preset = Some(crate::scale_nuisance::synthetic_preset_text().into_bytes());
        let events: Vec<NormalizedEvent> = (1..4).flat_map(events_at).collect();
        let count = events.len();
        run_clip_events(&run_config, |sink| {
            events.into_iter().try_for_each(sink)?;
            Ok(None)
        })
        .unwrap();
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(read("reports.csv").lines().count(), count + 1);
        assert!(read("run.tsv").starts_with("frames\t3\n"));
        assert!(read("ca.csv").starts_with("a,b,start_s,"));
        assert!(read("msaw.csv").starts_with("a,start_s,"));
        assert!(read("rate_first.csv").starts_with("a,b,start_s,rate_unknown,a_alt_ft,"));
        assert!(read("rate_pairs.csv").starts_with("second,a,b,start_s,conflict,"));
        assert!(read("rate_candidates.csv").contains("\nage,both within 2 s,"));
        assert!(read("rate_deviation.csv").starts_with("steps,age,rate,first_minute,"));
        let _ = fs::remove_dir_all(&dir);
    }

    // REQ: OA-REG-085
    #[test]
    fn the_tag_audit_flags_set_their_mode_and_the_last_one_wins() {
        assert_eq!(parse(&[]).unwrap().0.tag_audit, TagAuditMode::Off);
        assert_eq!(
            parse(&["--tag-audit"]).unwrap().0.tag_audit,
            TagAuditMode::Report
        );
        assert_eq!(
            parse(&["--tag-audit-strict"]).unwrap().0.tag_audit,
            TagAuditMode::Strict
        );
        assert_eq!(
            parse(&["--tag-audit-strict", "--tag-audit"])
                .unwrap()
                .0
                .tag_audit,
            TagAuditMode::Report
        );
    }

    // REQ: OA-REG-069
    #[test]
    fn a_clip_range_is_whole_miles_within_the_projections_bounds() {
        assert_eq!(parse(&[]).unwrap().0.range_nm, None);
        assert_eq!(parse(&["--range", "1"]).unwrap().0.range_nm, Some(1));
        assert_eq!(
            parse(&["--range", "20000"]).unwrap().0.range_nm,
            Some(20_000)
        );
        for bad in ["0", "20001", "-5", "1.5", "far", ""] {
            assert!(parse(&["--range", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["--range"]).is_err());
        assert_eq!(
            parse(&["--size", "1920x1080"]).unwrap().0.size,
            Some((1920, 1080))
        );
        assert_eq!(
            parse(&["--size", "16384x1"]).unwrap().0.size,
            Some((16384, 1))
        );
        for bad in [
            "0x5", "5x0", "16385x5", "5x16385", "1920", "axb", "1920x", "-1x5",
        ] {
            assert!(parse(&["--size", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["--size"]).is_err());
    }

    // REQ: OA-REG-069
    #[test]
    fn clip_flags_refuse_a_missing_or_malformed_value() {
        for flags in [
            &["--clip"][..],
            &["--out"],
            &["--from"],
            &["--from", "x"],
            &["--to"],
            &["--to", "1.5"],
            &["--snap"],
            &["--snap", "1,x"],
            &["--view"],
            &["--view", "mars"],
        ] {
            assert!(parse(flags).is_err(), "{flags:?}");
        }
        assert_eq!(
            parse(&["--from"]).unwrap_err(),
            "--from needs a value".to_string()
        );
        assert_eq!(
            parse(&["--to", "x"]).unwrap_err(),
            "--to needs a whole number of seconds".to_string()
        );
    }

    fn sample(second: u32, ca_open: u64, work_short: u64) -> FrameSample {
        FrameSample {
            second,
            events: 10 + second,
            step_ns: 2_500_000,
            cpu_ns: 0,
            wait_ns: 0,
            ca_reference_ns: 0,
            ca_track_work_max: 0,
            stage_ns: [0; crate::stage_clock::STAGE_COUNT],
            pass_counts: Default::default(),
            shadow: Default::default(),
            peak_rss_kib: 0,
            tracks: 100 + second,
            tentative: 3,
            displayed: 0,
            counters: Counters {
                ca_open,
                ca_work_short: work_short,
                ca_grid_work: 77,
                ..Counters::default()
            },
        }
    }

    // REQ: OA-REG-069
    #[test]
    fn summary_helpers_print_exact_values() {
        let frames = [
            sample(0, 4, 0),
            sample(1, 5, 2),
            sample(2, 6, 0),
            sample(3, 7, 9),
        ];
        assert_eq!(
            nonzero_frames(&frames, |f| f.counters.ca_work_short),
            (2, Some(1), Some(3))
        );
        assert_eq!(
            nonzero_frames(&frames, |f| f.counters.ca_input_short),
            (0, None, None)
        );
        assert_eq!(
            frames_csv(&frames[..2]),
            "second,reports,tracks,tentative,step_ms,ca_open,ca_grid_work,ca_work_short\n\
             0,10,100,3,2.5,4,77,0\n1,11,101,3,2.5,5,77,2\n"
        );
        let mut values = [5, 1, 9, 3, 7];
        assert_eq!(four(&mut values), "min 1  p50 5  p99 9  max 9");
        assert_eq!(four(&mut []), "min 0  p50 0  p99 0  max 0");
        assert_eq!(
            realtime_line(2_000_000_000, 10.0, 4),
            "stepped runtime time 2.0 s of 10.0 s wall for 4 s of traffic: real-time factor 2.50 wall/traffic (0.50 runtime-only)"
        );
        assert_eq!(
            realtime_line(0, 3.0, 0),
            "stepped runtime time 0.0 s of 3.0 s wall for 1 s of traffic: real-time factor 3.00 wall/traffic (0.00 runtime-only)"
        );
    }

    fn facts<'a>(
        ca_closed: u64,
        msaw: Option<MsawFacts>,
        warnings: &'a [String],
    ) -> FrameFacts<'a> {
        FrameFacts {
            ca_open: 3,
            ca_closed,
            msaw,
            warnings,
        }
    }

    // REQ: OA-REG-069
    #[test]
    fn a_frame_adds_its_counts_peaks_and_warnings_to_the_totals() {
        let mut t = ClipTotals::default();
        let first = sample(0, 4, 0);
        assert!(t.add_frame(&facts(2, None, &[]), first, 40));
        assert_eq!((t.peak_tracks, t.peak_tracks_second), (100, 40));
        assert_eq!(t.events_total, 10);
        assert_eq!(t.step_ns_total, 2_500_000);
        assert_eq!((t.ca_open_peak, t.ca_closed_total), (3, 2));
        assert_eq!(t.msaw_frames, 0);
        // The same track count is not busier; a larger one is.
        let mut same = sample(1, 4, 0);
        same.tracks = 100;
        assert!(!t.add_frame(&facts(3, None, &[]), same, 41));
        assert_eq!((t.peak_tracks, t.peak_tracks_second), (100, 40));
        assert_eq!(t.ca_closed_total, 5);
        let mut more = sample(2, 4, 0);
        more.displayed = 9;
        assert!(t.add_frame(&facts(0, None, &[]), more, 42));
        assert_eq!(
            (t.peak_tracks, t.peak_tracks_second, t.peak_tracks_displayed),
            (102, 42, 9)
        );
        assert_eq!(t.events_total, 10 + 11 + 12);
        assert_eq!(t.frames.len(), 3);
    }

    // REQ: OA-REG-069
    #[test]
    fn a_frames_msaw_report_is_counted_open_closed_and_degraded() {
        let mut t = ClipTotals::default();
        let msaw = |open, closed, degraded| {
            Some(MsawFacts {
                open,
                closed,
                degraded,
            })
        };
        t.add_frame(&facts(0, msaw(2, 3, false), &[]), sample(0, 0, 0), 0);
        assert_eq!(
            (
                t.msaw_frames,
                t.msaw_open_peak,
                t.msaw_closed_total,
                t.msaw_degraded_frames
            ),
            (1, 2, 3, 0)
        );
        t.add_frame(&facts(0, msaw(1, 4, true), &[]), sample(1, 0, 0), 1);
        t.add_frame(&facts(0, msaw(5, 2, true), &[]), sample(2, 0, 0), 2);
        assert_eq!(
            (
                t.msaw_frames,
                t.msaw_open_peak,
                t.msaw_closed_total,
                t.msaw_degraded_frames
            ),
            (3, 5, 9, 2)
        );
    }

    // REQ: OA-REG-069
    #[test]
    fn warnings_are_counted_by_their_first_characters_and_kinds_stop_at_the_cap() {
        let mut t = ClipTotals::default();
        let long = format!("{}{}", "a".repeat(WARNING_KEY_CHARS), "tail");
        let other = format!("{}{}", "a".repeat(WARNING_KEY_CHARS), "other");
        t.add_frame(
            &facts(0, None, &[long.clone(), other, "b".to_string()]),
            sample(0, 0, 0),
            0,
        );
        assert_eq!(t.warnings.len(), 2);
        assert_eq!(t.warnings.get(&"a".repeat(WARNING_KEY_CHARS)), Some(&2));
        assert_eq!(t.warnings.get("b"), Some(&1));
        assert_eq!(t.last_warning, long);
        // Fill the table to its cap with distinct kinds: the one that fits is kept, the next is not.
        let mut t = ClipTotals::default();
        let kinds: Vec<String> = (0..=MAX_WARNING_KINDS)
            .map(|n| format!("kind{n:02}"))
            .collect();
        t.add_frame(&facts(0, None, &kinds), sample(0, 0, 0), 0);
        assert_eq!(t.warnings.len(), MAX_WARNING_KINDS);
        assert!(t.warnings.contains_key("kind23"));
        assert!(!t.warnings.contains_key("kind24"));
        // A kind already held still counts once the table is full.
        t.add_frame(&facts(0, None, &["kind05".to_string()]), sample(1, 0, 0), 1);
        assert_eq!(t.warnings.get("kind05"), Some(&2));
        assert_eq!(t.last_warning, "kind05");
    }

    // REQ: OA-REG-069
    #[test]
    fn a_failed_feed_that_is_not_the_stop_fails_the_run() {
        let failed = run_clip_events(&config(), |_| Err("the feed broke".to_string()));
        assert_eq!(failed.err(), Some("the feed broke".to_string()));
    }

    // REQ: OA-REG-069
    #[test]
    fn the_report_prints_the_frame_times_in_microseconds_and_the_run_header_and_body() {
        let mut run = run_clip_events(&config(), feed_seconds(&[1])).unwrap();
        run.totals.frames = vec![sample(0, 4, 0), sample(1, 5, 2)];
        run.result.frames = run.totals.frames.clone();
        run.result.config.seconds = 2;
        let text = clip_report(&run, &config());
        assert!(text
            .contains("whole window frame compute us: min 2500  p50 2500  p99 2500  max 2500\n"));
        let result = &run.result;
        let header = crate::scale_run::report_header(result);
        assert_eq!(
            header,
            format!(
                "== {} variant: {} aircraft, seed {}, 2 s measured after 0 s warm-up, analysis only ==\n",
                result.config.load.variant.name(),
                result.config.load.aircraft,
                result.config.load.seed
            )
        );
        let body = report_body(result);
        assert!(body.lines().next().unwrap().contains("frame compute ms"));
        assert!(body.contains("p50 2.5"));
        assert_eq!(crate::scale_run::report(result), format!("{header}{body}"));
        assert!(text.contains(&body));
    }

    // REQ: OA-REG-069
    #[test]
    fn a_progress_line_is_due_on_every_tenth_frame_when_asked_for() {
        for index in [0, 10, 20, 100] {
            assert!(progress_due(true, index), "{index}");
            assert!(!progress_due(false, index), "{index}");
        }
        for index in [1, 5, 9, 11, 15, 19] {
            assert!(!progress_due(true, index), "{index}");
            assert!(!progress_due(false, index), "{index}");
        }
    }

    // REQ: OA-REG-069
    #[test]
    fn only_a_running_net_is_not_degraded() {
        use oa_safety::net::{NetReport, Reason};
        assert!(!net_degraded(&NetReport::Running));
        assert!(net_degraded(&NetReport::Unavailable {
            reason: Reason::SurveillanceLost
        }));
    }

    // REQ: OA-REG-069
    #[test]
    fn the_runs_own_stop_ends_it_and_any_other_failure_does_not() {
        assert_eq!(stopped_is_done(Ok(())), Ok(()));
        assert_eq!(stopped_is_done(Err(STOP.to_string())), Ok(()));
        assert_eq!(stopped_is_done(Err(format!("second 4: {STOP}"))), Ok(()));
        assert_eq!(
            stopped_is_done(Err("second 4: broke".to_string())),
            Err("second 4: broke".to_string())
        );
    }

    type Summary = Result<Option<NormalizedStreamSummary>, String>;

    fn feed_seconds(
        seconds: &'static [u32],
    ) -> impl FnOnce(&mut dyn FnMut(NormalizedEvent) -> Result<(), String>) -> Summary {
        move |sink| {
            for second in seconds {
                for event in events_at(*second) {
                    sink(event)?;
                }
            }
            Ok(None)
        }
    }

    // REQ: OA-REG-069
    #[test]
    fn a_run_steps_every_cutoff_and_reports_the_profile_and_peaks() {
        let run = run_clip_events(&config(), feed_seconds(&[1, 2, 3, 4, 7])).unwrap();
        let t = &run.totals;
        assert_eq!(t.frames.len(), 7);
        assert_eq!(t.empty_ticks, 2);
        assert_eq!(t.first_receipt_ns, Some(SECOND_NS));
        let sent: usize = [1, 2, 3, 4, 7].iter().map(|s| events_at(*s).len()).sum();
        assert_eq!(t.events_total, sent as u64);
        assert_eq!(run.result.profile_tracks, 12_288);
        assert_eq!(run.result.config.seconds, 7);
        assert!(!run.result.config.render);
        assert!(run.summary.is_none());
        let seconds: Vec<u32> = t.frames.iter().map(|f| f.second).collect();
        assert_eq!(seconds, vec![0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(
            t.peak_tracks,
            t.frames.iter().map(|f| f.tracks).max().unwrap()
        );
        assert!(t.step_ns_total > 0);
        assert!(t.msaw_frames == 0 && t.snapped.is_empty());
        let text = clip_report(&run, &config());
        assert!(text.starts_with(
            &format!("== recorded clip: 7 cutoffs stepped (2 empty), {sent} reports, view conus, analysis only ==\n(table below: frames after the first 0 s)\n")
        ));
        assert!(text.contains(
            "loss counter CA work_short: nonzero in 0 frames (first second None, last None)\n"
        ));
        assert!(text.contains("normalizer: stream ended early at --to\n"));
        assert!(!text.contains("MSAW:"));
    }

    // REQ: OA-REG-069
    #[test]
    fn the_window_skips_before_from_and_stops_at_to() {
        let mut windowed = config();
        windowed.from_s = 1;
        windowed.to_s = Some(3);
        let run = run_clip_events(&windowed, feed_seconds(&[1, 2, 3, 4, 5])).unwrap();
        let seconds: Vec<u32> = run.totals.frames.iter().map(|f| f.second).collect();
        assert_eq!(seconds, vec![0, 1]);
        assert_eq!(run.totals.first_receipt_ns, Some(SECOND_NS));
        // The last cutoff closes at the end of the feed, and stops there too.
        let mut tail = config();
        tail.to_s = Some(1);
        let run = run_clip_events(&tail, feed_seconds(&[1, 2])).unwrap();
        assert_eq!(run.totals.frames.len(), 1);
        let all = run_clip_events(&config(), feed_seconds(&[1, 2])).unwrap();
        assert_eq!(all.totals.frames.len(), 2);
    }

    // REQ: OA-REG-069
    #[test]
    fn a_refused_cutoff_names_its_second() {
        // The runtime has no quarantine for a weather item, so a cutoff holding one is refused.
        let run = run_clip_events(&config(), |sink| {
            for event in events_at(1) {
                sink(event)?;
            }
            let mut weather = events_at(1).remove(0);
            weather.source = crate::input::SourceKind::Weather;
            sink(weather)?;
            for event in events_at(2) {
                sink(event)?;
            }
            Ok(None)
        });
        let text = run.err().expect("a weather item is refused");
        assert!(text.starts_with("second 0: "), "{text}");
    }

    // A cutoff of more events than the limit from one source is taken without the excess and is not
    // refused (OA-TRK-451).
    // REQ: OA-REG-069
    #[test]
    fn a_cutoff_over_the_limit_is_taken_without_its_excess() {
        let one = events_at(1).remove(0);
        let run = run_clip_events(&config(), |sink| {
            for _ in 0..=crate::session::RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT {
                sink(one)?;
            }
            for event in events_at(2) {
                sink(event)?;
            }
            Ok(None)
        });
        assert!(run.is_ok(), "{:?}", run.err());
    }

    // REQ: OA-REG-069
    #[test]
    fn a_failed_feed_fails_the_run() {
        let failed = run_clip_events(&config(), |_| Err("feed broke".to_string()));
        assert_eq!(failed.err(), Some("feed broke".to_string()));
        let off_grid = run_clip_events(&config(), |sink| {
            let mut event = events_at(1).remove(0);
            event.receipt_ns += 1;
            sink(event)?;
            Ok(None)
        });
        assert_eq!(
            off_grid.err(),
            Some("recorded receipt is not on a one-second cutoff".to_string())
        );
    }

    // REQ: OA-REG-069, OA-DSP-078
    #[test]
    fn a_drawn_run_writes_the_asked_frames_and_the_busiest_one() {
        let out = temp_path("frames");
        let mut drawn = config();
        drawn.render = true;
        drawn.msaw = true;
        drawn.warmup_s = 6;
        drawn.snaps = vec![2, 2, 99];
        drawn.out = Some(out.clone());
        static SECONDS: [u32; 12] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let run = run_clip_events(&drawn, feed_seconds(&SECONDS)).unwrap();
        // 1200 x 604 P6 PPM: a 16-byte header and 3 bytes a pixel.
        let size = |name: &str| fs::metadata(out.join(name)).map(|m| m.len()).ok();
        assert_eq!(size("second-0002.ppm"), Some(2_174_416));
        assert_eq!(size("busiest.ppm"), Some(2_174_416));
        assert_eq!(size("second-0099.ppm"), None);
        assert_eq!(run.totals.snapped, vec![2]);
        assert_eq!(run.totals.msaw_frames, 12);
        assert!(run.result.config.render && run.result.config.msaw);
        let text = clip_report(&run, &drawn);
        assert!(text.contains("scope drawn ==\n"));
        assert!(text.contains("MSAW: frames 12  degraded frames "));
        fs::remove_dir_all(&out).unwrap();
    }

    // REQ: OA-REG-069
    #[test]
    fn a_drawn_run_without_an_output_directory_or_before_the_warmup_writes_no_busiest_frame() {
        let mut drawn = config();
        drawn.render = true;
        drawn.snaps = vec![1];
        static SECONDS: [u32; 3] = [1, 2, 3];
        let run = run_clip_events(&drawn, feed_seconds(&SECONDS)).unwrap();
        assert!(run.totals.snapped.is_empty());
        let out = temp_path("warm");
        let mut late = drawn.clone();
        late.out = Some(out.clone());
        late.warmup_s = 50;
        let run = run_clip_events(&late, feed_seconds(&SECONDS)).unwrap();
        assert!(!out.join("busiest.ppm").exists());
        assert_eq!(run.totals.snapped, vec![1]);
        fs::remove_dir_all(&out).unwrap();
    }

    // The audit reads drawn blocks, so it refuses an analysis-only run; on a drawn run it checks
    // every frame, and the strict mode fails the run on a finding while the report mode does not.
    // REQ: OA-REG-085
    #[test]
    fn the_tag_audit_needs_a_drawn_run_and_strict_fails_on_a_finding() {
        let mut off_screen = config();
        off_screen.tag_audit = TagAuditMode::Report;
        let refused = run_clip_events(&off_screen, feed_seconds(&[1, 2])).err();
        assert_eq!(
            refused,
            Some("--tag-audit needs --render: the audit reads the drawn blocks".to_string())
        );
        let mut drawn = config();
        drawn.render = true;
        drawn.tag_audit = TagAuditMode::Report;
        static SECONDS: [u32; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
        let run = run_clip_events(&drawn, feed_seconds(&SECONDS)).unwrap();
        let outcome = run.tag_audit.as_ref().expect("an audit");
        assert!(
            outcome.report.starts_with("tag association: 8 frames, "),
            "{}",
            outcome.report
        );
        assert!(outcome.report.contains("drift: "), "{}", outcome.report);
        let text = run_report_of(&run, &drawn);
        assert!(text.is_ok());
        // The same run with a finding forced into the outcome fails in strict mode only.
        let mut found = run;
        found.tag_audit = Some(TagAuditOutcome {
            report: "tag association: x\n".to_string(),
            total: 2,
        });
        drawn.tag_audit = TagAuditMode::Strict;
        let failed = run_report_of(&found, &drawn).unwrap_err();
        assert!(failed.ends_with("tag association: 2 findings, the strict audit fails the run"));
        drawn.tag_audit = TagAuditMode::Report;
        assert!(run_report_of(&found, &drawn).is_ok());
    }

    fn run_report_of(run: &ClipRun, config: &ClipConfig) -> Result<String, String> {
        let mut text = clip_report(run, config);
        append_tag_audit(&mut text, run.tag_audit.as_ref(), config)?;
        Ok(text)
    }

    // REQ: OA-REG-069
    #[test]
    fn a_range_replaces_the_views_own_and_the_report_says_so() {
        let mut near = config();
        near.chicago = true;
        near.range_nm = Some(5);
        let run = run_clip_events(&near, feed_seconds(&[1, 2])).unwrap();
        assert!(clip_report(&run, &near).contains("view chicago 5 NM, analysis only"));
        let plain = config();
        let run = run_clip_events(&plain, feed_seconds(&[1, 2])).unwrap();
        assert!(clip_report(&run, &plain).contains("view conus, analysis only"));
    }

    // REQ: OA-REG-069
    #[test]
    fn the_chicago_view_runs_the_dense_variant_view() {
        let mut chicago = config();
        chicago.chicago = true;
        let run = run_clip_events(&chicago, feed_seconds(&[1, 2])).unwrap();
        assert_eq!(run.totals.frames.len(), 2);
        assert!(clip_report(&run, &chicago).contains("view chicago, analysis only"));
    }

    // REQ: OA-REG-069
    #[test]
    fn a_clip_file_is_streamed_ticked_and_reported() {
        let dir = temp_path("file");
        fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("hour.clip");
        let base = 1_893_456_780_000_000_000i64;
        let mut bytes = Vec::new();
        for (sequence, offset) in [(1_u64, 0_i64), (2, 1), (3, 4)] {
            let time = base + offset * SECOND_NS;
            let row = crate::recordings::test_support::valid_adsb_row(
                time,
                0x00ab_cdef,
                419_000_000,
                -873_000_000,
            );
            let frame =
                crate::recordings::test_support::adsb_frame(1, 0, sequence, time, None, 0, &[row])
                    .unwrap();
            bytes.extend(crate::recordings::test_support::encode_adsb_frame(&frame).unwrap());
        }
        fs::write(&clip, bytes).unwrap();
        let mut with_out = config();
        with_out.out = Some(dir.join("out"));
        let text = run_clip_report(&with_out, &clip, &[]).unwrap();
        assert!(
            text.contains("== recorded clip: 5 cutoffs stepped (2 empty), 3 reports, view conus")
        );
        assert!(text.contains(
            "normalizer: events 3 quarantine_rows 0 manual_handling 0 unprocessed_frames 0\n"
        ));
        let csv = fs::read_to_string(dir.join("out").join("frames.csv")).unwrap();
        assert_eq!(csv.lines().count(), 6);
        assert!(csv.starts_with("second,reports,tracks,"));
        assert!(run_clip_report(&config(), &dir.join("missing.clip"), &[]).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}

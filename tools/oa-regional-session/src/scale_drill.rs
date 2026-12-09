//! The drill of the raw picture (OA-DSP-146, OA-DSP-146): makes the tracker take nothing, silently
//! drop a fraction of the reports, or fail to build its output, for a stated run of seconds in a
//! loaded session, and checks what the scope does. Shell.
//!
//! The same drill runs on the synthetic load and on a recorded clip. It needs the scope drawn
//! (`--render`): the banner is read from the frame's own text.

use crate::raw_fallback::{PARTIAL_HOLD_FRAMES, RECOVERY_FRAMES};
use crate::runtime::RegionalFrame;
use crate::surveillance::RAW_FAILURE_BANNER;

/// What the drill does to the tracker path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrillKind {
    /// The tracker takes nothing (a full failure).
    Nothing,
    /// The tracker silently drops one report in `every`, before it counts anything (a partial
    /// failure).
    Drop { every: u32 },
    /// The tracker's output for the frame cannot be built.
    Output,
}

/// The seconds the fault is on: `from_s` up to, not including, `to_s`, counted as the tool counts
/// its frames (the clip's seconds from its first receipt; the synthetic load's from 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drill {
    pub from_s: i64,
    pub to_s: i64,
    pub kind: DrillKind,
}

fn whole_seconds(part: &str, flag: &str) -> Result<i64, String> {
    part.trim()
        .parse::<i64>()
        .map_err(|_| format!("{flag} needs whole numbers"))
}

impl Drill {
    /// Reads `FROM,TO` of `--inject-tracker-failure` (the tracker takes nothing).
    pub fn parse(text: &str) -> Result<Self, String> {
        Self::window(text, "--inject-tracker-failure", DrillKind::Nothing)
    }

    /// Reads `FROM,TO` of `--inject-output-failure` (the output cannot be built).
    pub fn parse_output(text: &str) -> Result<Self, String> {
        Self::window(text, "--inject-output-failure", DrillKind::Output)
    }

    /// Reads `FROM,TO,EVERY` of `--inject-tracker-drop` (one report in EVERY is dropped, 2 to 1000).
    pub fn parse_drop(text: &str) -> Result<Self, String> {
        let flag = "--inject-tracker-drop";
        let (window, every) = text
            .rsplit_once(',')
            .filter(|(window, _)| window.contains(','))
            .ok_or_else(|| format!("{flag} needs FROM,TO,EVERY"))?;
        let every = u32::try_from(whole_seconds(every, flag)?)
            .ok()
            .filter(|n| (2..=1000).contains(n))
            .ok_or_else(|| format!("{flag} needs EVERY from 2 to 1000"))?;
        Self::window(window, flag, DrillKind::Drop { every })
    }

    fn window(text: &str, flag: &str, kind: DrillKind) -> Result<Self, String> {
        let (from, to) = text
            .split_once(',')
            .ok_or_else(|| format!("{flag} needs FROM,TO in seconds"))?;
        let drill = Self {
            from_s: whole_seconds(from, flag)?,
            to_s: whole_seconds(to, flag)?,
            kind,
        };
        if drill.from_s < 0 || drill.to_s <= drill.from_s {
            return Err(format!("{flag} needs 0 <= FROM < TO"));
        }
        Ok(drill)
    }

    /// Whether the fault is on in `second`.
    #[must_use]
    pub fn failing(&self, second: i64) -> bool {
        (self.from_s..self.to_s).contains(&second)
    }

    /// The second the picture must be raw from: at once, except that a partial failure is
    /// detected once its shortfall has been held for [`PARTIAL_HOLD_FRAMES`] frames.
    #[must_use]
    pub fn raw_from_s(&self) -> i64 {
        match self.kind {
            DrillKind::Drop { .. } => self.from_s + i64::from(PARTIAL_HOLD_FRAMES) - 1,
            DrillKind::Nothing | DrillKind::Output => self.from_s,
        }
    }

    /// Sets the fault in the runtime for `second`.
    pub fn apply(&self, runtime: &mut crate::runtime::RegionalRuntime, second: i64) {
        let on = self.failing(second);
        match self.kind {
            DrillKind::Nothing => crate::runtime::regional_inject_tracker_failure(runtime, on),
            DrillKind::Drop { every } => {
                crate::runtime::regional_inject_partial_failure(
                    runtime,
                    if on { every } else { 0 },
                );
            }
            DrillKind::Output => crate::runtime::regional_inject_output_failure(runtime, on),
        }
    }

    fn describe(&self) -> String {
        match self.kind {
            DrillKind::Nothing => "tracker takes nothing".to_owned(),
            DrillKind::Drop { every } => {
                format!("tracker silently drops one report in {every}")
            }
            DrillKind::Output => "tracker output cannot be built".to_owned(),
        }
    }
}

/// What the scope did in one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrillFrame {
    pub second: i64,
    /// The frame was the raw picture.
    pub raw: bool,
    /// Reports the frame was given; a frame with none is not a healthy one.
    pub events: u32,
    /// Targets drawn (tracks, or raw positions).
    pub displayed: u32,
    /// The frame's own text carries the notice.
    pub banner: bool,
    /// Conflict alerts shown on the frame, and alerts the frame withheld (counted, not lost).
    pub alerts_shown: u32,
    pub withheld_alerts: u32,
}

/// Reads the frame.
#[must_use]
pub fn observe(second: i64, frame: &RegionalFrame, raw: bool, events: usize) -> DrillFrame {
    let s = &frame.surveillance;
    DrillFrame {
        second,
        raw,
        events: u32::try_from(events).unwrap_or(u32::MAX),
        displayed: s.displayed,
        alerts_shown: u32::try_from(s.ca_open.len()).unwrap_or(u32::MAX),
        withheld_alerts: s.withheld_alerts,
        banner: s
            .warnings
            .iter()
            .any(|text| text.starts_with(RAW_FAILURE_BANNER)),
    }
}

/// Checks the frames against the drill, and gives the report text. `Ok` when every check holds,
/// `Err` with the same text and the first check that failed first in it.
pub fn verdict(frames: &[DrillFrame], drill: &Drill) -> Result<String, String> {
    let mut failures: Vec<String> = Vec::new();
    // The frames from `to_s` on that were given reports are the healthy ones; the RECOVERY_FRAMES-th
    // is the first drawn with tracks again.
    let mut healthy = 0;
    let mut started = false;
    let raw_from = drill.raw_from_s();
    for (at, f) in frames.iter().enumerate() {
        let want_raw = if f.second < raw_from {
            false
        } else if f.second < drill.to_s {
            true
        } else {
            healthy += u32::from(f.events > 0);
            healthy < RECOVERY_FRAMES
        };
        if f.raw != want_raw {
            failures.push(format!(
                "second {}: raw picture {}, wanted {}",
                f.second, f.raw, want_raw
            ));
        }
        if f.raw && !f.banner {
            failures.push(format!(
                "second {}: raw picture without the notice",
                f.second
            ));
        }
        if !f.raw && f.banner {
            failures.push(format!(
                "second {}: the notice on a frame of tracks",
                f.second
            ));
        }
        // An alert shown on the last frame of tracks is withheld, and counted, on the first raw one.
        let before = at.checked_sub(1).and_then(|i| frames.get(i));
        if let Some(p) = before.filter(|p| !p.raw && f.raw) {
            if p.alerts_shown > 0 && f.withheld_alerts == 0 {
                failures.push(format!(
                    "second {}: {} alerts shown before, none counted as withheld",
                    f.second, p.alerts_shown
                ));
            }
        }
        started |= f.displayed > 0;
        // Before the first target is confirmed nothing is expected on the scope.
        if started && f.displayed == 0 {
            failures.push(format!("second {}: no target drawn", f.second));
        }
    }
    let first_raw = frames.iter().find(|f| f.raw).map(|f| f.second);
    let back = frames
        .iter()
        .find(|f| !f.raw && first_raw.is_some_and(|r| f.second > r))
        .map(|f| f.second);
    let raw_frames = frames.iter().filter(|f| f.raw).count();
    let first_drawn = frames
        .iter()
        .position(|f| f.displayed > 0)
        .unwrap_or(frames.len());
    let drawn = frames.get(first_drawn..).unwrap_or_default();
    let blank = drawn.iter().filter(|f| f.displayed == 0).count();
    let fewest = drawn.iter().map(|f| f.displayed).min().unwrap_or(0);
    let withheld = frames.iter().map(|f| f.withheld_alerts).max().unwrap_or(0);
    let mut text = format!(
        "DRILL {} in seconds {} to {} (exclusive); recovery after {} healthy frames\n\
         DRILL frames checked {}\n\
         DRILL first raw frame {} ({} s after the fault began); tracks back at {}; raw frames {}; frames with no target drawn {}; fewest drawn in a frame {}; most alerts withheld and counted in a frame {}\n",
        drill.describe(),
        drill.from_s,
        drill.to_s,
        RECOVERY_FRAMES,
        frames.len(),
        first_raw.map_or("none".to_owned(), |s| s.to_string()),
        first_raw.map_or("none".to_owned(), |s| (s - drill.from_s).to_string()),
        back.map_or("none".to_owned(), |s| s.to_string()),
        raw_frames,
        blank,
        fewest,
        withheld,
    );
    if failures.is_empty() {
        text.push_str("DRILL PASS\n");
        Ok(text)
    } else {
        for line in failures.iter().take(12) {
            text.push_str(&format!("DRILL FAIL {line}\n"));
        }
        Err(text)
    }
}

/// Runs the drill on the synthetic load: `config.warmup_s + config.seconds` seconds, the tracker
/// taking nothing in the drill's seconds. Frames before the warm-up ends are not checked (no
/// aircraft is confirmed yet). `config.render` must be set.
pub fn run_synthetic(
    config: &crate::scale_run::RunConfig,
    drill: &Drill,
) -> Result<String, String> {
    if !config.render {
        return Err("the drill reads the drawn scope: add --render".into());
    }
    let profile = crate::scale_run::profile_for(true);
    let (load, mut runtime) = crate::scale_run::start(config, profile)?;
    let mut frames = Vec::new();
    for second in 1..=config.warmup_s + config.seconds {
        drill.apply(&mut runtime, i64::from(second));
        let batch = load.batch(second)?;
        let events = batch.events.len();
        let frame = crate::runtime::regional_step(&mut runtime, &batch)?;
        if second > config.warmup_s {
            let raw = crate::runtime::regional_raw_fallback(&runtime)
                .counts()
                .active;
            frames.push(observe(i64::from(second), &frame, raw, events));
        }
    }
    let state = crate::runtime::regional_raw_fallback(&runtime);
    let lines = log_lines(state.counts(), state.log());
    match verdict(&frames, drill) {
        Ok(text) => Ok(lines + &text),
        Err(text) => Err(lines + &text),
    }
}

/// The run's shortfall of the tracker: reports offered, those neither taken nor counted for a
/// reason, and the most in one frame; 0 of them in normal running (OA-DSP-146).
#[must_use]
pub fn shortfall_line(c: crate::raw_fallback::RawFallbackCounts) -> String {
    let mut line = format!(
        "RAW FALLBACK shortfall: reports offered {}; neither taken nor counted for a reason {}; most in one frame {}; dropped silently by the drill {}; frames whose output could not be built {}",
        c.offered, c.unexplained, c.max_frame_unexplained, c.dropped_silently, c.build_faults
    );
    // Under the radar fusion, the reports it took in by kind, so the cause is visible.
    if c.fused_offered_adsb + c.fused_offered_plots > 0 {
        line.push_str(&format!(
            "; radar fusion: ADS-B reports {} (unexplained {}), plots {} (unexplained {}), dropped by the drill {}",
            c.fused_offered_adsb,
            c.fused_unexplained_adsb,
            c.fused_offered_plots,
            c.fused_unexplained_plots,
            c.fused_drill_dropped
        ));
    }
    line.push('\n');
    line
}

/// The other counters that moved for the reports no disposition counter explained, one line, or
/// none when every report was explained.
#[must_use]
pub fn unexplained_moved_line(raw: &crate::raw_fallback::RawFallback) -> String {
    let named: Vec<String> = crate::surveillance::OTHER_COUNTER_NAMES
        .iter()
        .zip(raw.unexplained_moved())
        .filter(|(_, &n)| n > 0)
        .map(|(name, n)| format!("{name} {n}"))
        .collect();
    if named.is_empty() {
        String::new()
    } else {
        format!(
            "RAW FALLBACK unexplained reports moved these other counters: {}\n",
            named.join("; ")
        )
    }
}

/// The counts and the log of the run's raw picture, one line each.
#[must_use]
pub fn log_lines(
    c: crate::raw_fallback::RawFallbackCounts,
    log: &[crate::raw_fallback::RawFallbackChange],
) -> String {
    let mut text = format!(
        "RAW FALLBACK changes: {} to raw, {} back; raw frames {}; reports refused for room {}; reports the drill made the tracker refuse {}; log entries lost {}\n",
        c.enters,
        c.exits,
        c.frames_raw,
        c.refused_capacity,
        c.injected_refusals,
        c.log_overflow
    );
    text.push_str(&shortfall_line(c));
    for change in log {
        text.push_str(&format!(
            "RAW FALLBACK log: frame {} time {} ns: {} ({:?})\n",
            change.frame,
            change.time_ns,
            if change.to_raw {
                "to raw positions"
            } else {
                "back to tracks"
            },
            change.cause
        ));
    }
    text
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    fn frames(from: i64, back_at: i64, last: i64) -> Vec<DrillFrame> {
        (1..=last)
            .map(|second| {
                let raw = second >= from && second < back_at;
                DrillFrame {
                    second,
                    raw,
                    events: 100,
                    displayed: 100,
                    banner: raw,
                    alerts_shown: 0,
                    withheld_alerts: 0,
                }
            })
            .collect()
    }

    // REQ: OA-DSP-146
    #[test]
    fn the_drill_passes_a_run_that_steps_down_at_once_and_returns_on_the_stated_frame() {
        let drill = Drill {
            from_s: 20,
            to_s: 30,
            kind: DrillKind::Nothing,
        };
        let ok = frames(20, 30 + i64::from(RECOVERY_FRAMES) - 1, 60);
        assert!(verdict(&ok, &drill).is_ok());
        for late in [1, -1] {
            let bad = frames(20, 30 + i64::from(RECOVERY_FRAMES) - 1 + late, 60);
            assert!(verdict(&bad, &drill).is_err(), "recovery {late} frames off");
        }
        let slow = frames(21, 30 + i64::from(RECOVERY_FRAMES) - 1, 60);
        assert!(verdict(&slow, &drill).is_err(), "banner one frame late");
    }

    // REQ: OA-DSP-146
    #[test]
    fn a_second_with_no_report_does_not_count_toward_the_recovery() {
        let drill = Drill {
            from_s: 5,
            to_s: 8,
            kind: DrillKind::Nothing,
        };
        let back = 8 + i64::from(RECOVERY_FRAMES);
        let mut run = frames(5, back, 30);
        // One empty second inside the run of healthy ones: tracks are back one frame later.
        run[9].events = 0;
        assert!(verdict(&run, &drill).is_ok());
        let run = frames(5, back - 1, 30);
        assert!(verdict(&run, &drill).is_ok());
    }

    // REQ: OA-DSP-146
    #[test]
    fn the_drill_fails_a_blank_frame_and_a_raw_frame_without_the_notice() {
        let drill = Drill {
            from_s: 5,
            to_s: 8,
            kind: DrillKind::Nothing,
        };
        let mut run = frames(5, 8 + i64::from(RECOVERY_FRAMES) - 1, 30);
        run[9].displayed = 0;
        assert!(verdict(&run, &drill).is_err());
        let mut run = frames(5, 8 + i64::from(RECOVERY_FRAMES) - 1, 30);
        run[5].banner = false;
        assert!(verdict(&run, &drill).is_err());
    }

    // REQ: OA-DSP-146
    #[test]
    fn the_synthetic_load_steps_down_in_the_first_failed_frame_and_returns_on_the_stated_one() {
        use crate::scale_load::{LoadSpec, LoadVariant};
        let config = crate::scale_run::RunConfig {
            load: LoadSpec {
                seed: 7,
                aircraft: 300,
                variant: LoadVariant::Conus,
            },
            seconds: 40,
            warmup_s: 5,
            render: true,
            msaw: false,
            ca_reference: false,
        };
        let drill = Drill {
            from_s: 12,
            to_s: 18,
            kind: DrillKind::Nothing,
        };
        let text = run_synthetic(&config, &drill).unwrap_or_else(|e| panic!("{e}"));
        assert!(text.contains("DRILL PASS"), "{text}");
        assert!(text.contains("1 to raw, 1 back"), "{text}");
    }

    fn small_config() -> crate::scale_run::RunConfig {
        use crate::scale_load::{LoadSpec, LoadVariant};
        crate::scale_run::RunConfig {
            load: LoadSpec {
                seed: 7,
                aircraft: 300,
                variant: LoadVariant::Conus,
            },
            seconds: 40,
            warmup_s: 5,
            render: true,
            msaw: false,
            ca_reference: false,
        }
    }

    // A tracker that silently drops one report in four steps the scope down on the 3rd frame, draws
    // a target in every frame, and returns on the stated frame; the report counts the shortfall.
    // REQ: OA-DSP-146
    #[test]
    fn the_synthetic_load_steps_down_on_a_partial_failure_in_the_stated_frames() {
        let drill = Drill {
            from_s: 12,
            to_s: 18,
            kind: DrillKind::Drop { every: 4 },
        };
        assert_eq!(drill.raw_from_s(), 12 + i64::from(PARTIAL_HOLD_FRAMES) - 1);
        let text = run_synthetic(&small_config(), &drill).unwrap_or_else(|e| panic!("{e}"));
        assert!(text.contains("DRILL PASS"), "{text}");
        assert!(text.contains("1 to raw, 1 back"), "{text}");
        assert!(text.contains("first raw frame 14 (2 s after"), "{text}");
        assert!(text.contains("DRILL frames checked 40\n"), "{text}");
        assert!(
            text.contains("DRILL tracker silently drops one report in 4 in seconds 12 to 18"),
            "{text}"
        );
        assert!(text.contains("ReportsDropped"), "{text}");
    }

    // A frame whose output cannot be built steps down in the first failed frame, and the run goes on.
    // REQ: OA-DSP-146
    #[test]
    fn the_synthetic_load_steps_down_when_the_output_cannot_be_built_and_the_run_goes_on() {
        let drill = Drill {
            from_s: 12,
            to_s: 18,
            kind: DrillKind::Output,
        };
        let text = run_synthetic(&small_config(), &drill).unwrap_or_else(|e| panic!("{e}"));
        assert!(text.contains("DRILL PASS"), "{text}");
        assert!(text.contains("first raw frame 12 (0 s after"), "{text}");
        assert!(
            text.contains("DRILL tracker output cannot be built in seconds 12 to 18"),
            "{text}"
        );
        assert!(text.contains("OutputUnbuildable"), "{text}");
        assert!(
            text.contains("frames whose output could not be built 6"),
            "{text}"
        );
    }

    // The drill is not passed by a partial failure that is seen a frame late or early.
    // REQ: OA-DSP-146
    #[test]
    fn the_partial_drill_wants_the_step_down_on_the_third_frame_and_not_on_the_second_or_fourth() {
        let drill = Drill {
            from_s: 20,
            to_s: 30,
            kind: DrillKind::Drop { every: 4 },
        };
        let back = 30 + i64::from(RECOVERY_FRAMES) - 1;
        let mut ok = frames(22, back, 60);
        assert!(verdict(&ok, &drill).is_ok());
        for at in [21, 23] {
            ok = frames(at, back, 60);
            assert!(verdict(&ok, &drill).is_err(), "raw from {at}");
        }
    }

    // An alert shown on the last frame of tracks must be counted as withheld on the first raw one.
    // REQ: OA-DSP-146
    #[test]
    fn the_drill_fails_an_alert_that_vanishes_without_being_counted_as_withheld() {
        let drill = Drill {
            from_s: 5,
            to_s: 8,
            kind: DrillKind::Nothing,
        };
        let mut run = frames(5, 8 + i64::from(RECOVERY_FRAMES) - 1, 30);
        run[3].alerts_shown = 2;
        assert!(verdict(&run, &drill).is_err());
        run[4].withheld_alerts = 2;
        assert!(verdict(&run, &drill).is_ok());
    }

    // The alert check reads the last frame of tracks and the first raw one only: alerts shown in
    // frames that are both tracks, or both raw, ask nothing of the next frame.
    // REQ: OA-DSP-146
    #[test]
    fn the_alert_check_asks_only_of_the_first_raw_frame_after_tracks() {
        let drill = Drill {
            from_s: 5,
            to_s: 8,
            kind: DrillKind::Nothing,
        };
        let back = 8 + i64::from(RECOVERY_FRAMES) - 1;
        let mut run = frames(5, back, 30);
        // Tracks to tracks, and raw to raw: nothing asked.
        run[1].alerts_shown = 3;
        run[5].alerts_shown = 3;
        assert!(verdict(&run, &drill).is_ok());
    }

    // REQ: OA-DSP-146
    #[test]
    fn the_new_flags_read_their_windows_and_refuse_the_rest() {
        assert_eq!(
            Drill::parse_drop("20,30,10"),
            Ok(Drill {
                from_s: 20,
                to_s: 30,
                kind: DrillKind::Drop { every: 10 }
            })
        );
        assert_eq!(
            Drill::parse_output("20,30"),
            Ok(Drill {
                from_s: 20,
                to_s: 30,
                kind: DrillKind::Output
            })
        );
        for bad in [
            "20,30",
            "20,30,1",
            "20,30,1001",
            "30,20,10",
            "20,30,x",
            "20",
        ] {
            assert!(Drill::parse_drop(bad).is_err(), "{bad}");
        }
        assert!(Drill::parse_output("30,20").is_err());
        // The window starts at 0 or later and ends after it starts.
        assert_eq!(Drill::parse("0,1").map(|d| (d.from_s, d.to_s)), Ok((0, 1)));
        assert!(Drill::parse("-1,5").is_err());
        assert!(Drill::parse("5,5").is_err());
    }

    // In normal running no report is left unexplained: the tracker takes it or counts a reason, on
    // both synthetic loads, so the shortfall rule has a measured 0 under its threshold.
    // REQ: OA-DSP-146
    #[test]
    fn normal_running_of_the_synthetic_loads_leaves_no_report_unexplained() {
        use crate::scale_load::{LoadSpec, LoadVariant};
        for variant in [LoadVariant::Conus, LoadVariant::Dense] {
            let mut config = small_config();
            config.load = LoadSpec {
                seed: 11,
                aircraft: 400,
                variant,
            };
            let profile = crate::scale_run::profile_for(true);
            let (load, mut runtime) = crate::scale_run::start(&config, profile).unwrap();
            for second in 1..=config.warmup_s + config.seconds {
                let batch = load.batch(second).unwrap();
                crate::runtime::regional_step(&mut runtime, &batch).unwrap();
            }
            let c = crate::runtime::regional_raw_fallback(&runtime).counts();
            assert!(c.offered > 1000, "{variant:?}: {}", c.offered);
            assert_eq!(
                (c.unexplained, c.max_frame_unexplained, c.enters),
                (0, 0, 0)
            );
        }
    }

    // REQ: OA-DSP-146
    #[test]
    fn the_flag_reads_from_and_to_and_refuses_the_rest() {
        assert_eq!(
            Drill::parse("20,30"),
            Ok(Drill {
                from_s: 20,
                to_s: 30,
                kind: DrillKind::Nothing
            })
        );
        assert!(Drill::parse("30,20").is_err());
        assert!(Drill::parse("20").is_err());
        assert!(Drill::parse("a,b").is_err());
        let drill = Drill {
            from_s: 20,
            to_s: 30,
            kind: DrillKind::Nothing,
        };
        assert!(!drill.failing(19) && drill.failing(20) && drill.failing(29) && !drill.failing(30));
    }

    // The line carries the fusion's reports by kind only when a fusion ran.
    // REQ: OA-DSP-146
    #[test]
    fn the_shortfall_line_names_the_fusions_reports_by_kind_only_under_a_fusion() {
        let plain = crate::raw_fallback::RawFallbackCounts::default();
        assert!(!shortfall_line(plain).contains("radar fusion"));
        assert!(shortfall_line(plain).ends_with("could not be built 0\n"));
        let fused = crate::raw_fallback::RawFallbackCounts {
            fused_offered_adsb: 100,
            fused_unexplained_adsb: 3,
            fused_offered_plots: 50,
            fused_unexplained_plots: 2,
            fused_drill_dropped: 5,
            ..plain
        };
        assert!(shortfall_line(fused).ends_with(
            "; radar fusion: ADS-B reports 100 (unexplained 3), plots 50 (unexplained 2), dropped by the drill 5\n"
        ));
        // A fusion that took in only one kind of report still shows.
        let only_plots = crate::raw_fallback::RawFallbackCounts {
            fused_offered_plots: 7,
            ..plain
        };
        let only_adsb = crate::raw_fallback::RawFallbackCounts {
            fused_offered_adsb: 7,
            ..plain
        };
        assert!(shortfall_line(only_plots).contains("plots 7 (unexplained 0)"));
        assert!(shortfall_line(only_adsb).contains("ADS-B reports 7 (unexplained 0)"));
    }
}

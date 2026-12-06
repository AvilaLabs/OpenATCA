//! The drill of the raw picture (OA-DSP-132): makes the tracker take nothing for a stated run of
//! seconds in a loaded session, and checks what the scope does. Shell.
//!
//! The same drill runs on the synthetic load and on a recorded clip. It needs the scope drawn
//! (`--render`): the banner is read from the frame's own text.

use crate::raw_fallback::RECOVERY_FRAMES;
use crate::runtime::RegionalFrame;
use crate::surveillance::RAW_FAILURE_BANNER;

/// The seconds the tracker takes nothing: `from_s` up to, not including, `to_s`, counted as the
/// tool counts its frames (the clip's seconds from its first receipt; the synthetic load's from 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drill {
    pub from_s: i64,
    pub to_s: i64,
}

impl Drill {
    /// Reads `FROM,TO`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (from, to) = text
            .split_once(',')
            .ok_or("--inject-tracker-failure needs FROM,TO in seconds")?;
        let number = |part: &str| {
            part.parse::<i64>()
                .map_err(|_| "--inject-tracker-failure needs whole seconds".to_string())
        };
        let drill = Self {
            from_s: number(from)?,
            to_s: number(to)?,
        };
        if drill.from_s < 0 || drill.to_s <= drill.from_s {
            return Err("--inject-tracker-failure needs 0 <= FROM < TO".into());
        }
        Ok(drill)
    }

    /// Whether the tracker takes nothing in `second`.
    #[must_use]
    pub fn failing(&self, second: i64) -> bool {
        (self.from_s..self.to_s).contains(&second)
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
    for f in frames {
        let want_raw = if f.second < drill.from_s {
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
    let mut text = format!(
        "DRILL tracker takes nothing in seconds {} to {} (exclusive); recovery after {} healthy frames\n\
         DRILL first raw frame {}; tracks back at {}; raw frames {}; frames with no target drawn {}; fewest drawn in a frame {}\n",
        drill.from_s,
        drill.to_s,
        RECOVERY_FRAMES,
        first_raw.map_or("none".to_owned(), |s| s.to_string()),
        back.map_or("none".to_owned(), |s| s.to_string()),
        raw_frames,
        blank,
        fewest,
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
        crate::runtime::regional_inject_tracker_failure(
            &mut runtime,
            drill.failing(i64::from(second)),
        );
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

/// The counts and the log of the run's raw picture, one line each.
#[must_use]
pub fn log_lines(
    c: crate::raw_fallback::RawFallbackCounts,
    log: &[crate::raw_fallback::RawFallbackChange],
) -> String {
    let mut text = format!(
        "RAW FALLBACK changes: {} to raw, {} back; raw frames {}; reports refused for room {}; reports the drill made the tracker refuse {}; log entries lost {}\n",
        c.enters, c.exits, c.frames_raw, c.refused_capacity, c.injected_refusals, c.log_overflow
    );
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
                }
            })
            .collect()
    }

    // REQ: OA-DSP-132
    #[test]
    fn the_drill_passes_a_run_that_steps_down_at_once_and_returns_on_the_stated_frame() {
        let drill = Drill {
            from_s: 20,
            to_s: 30,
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

    // REQ: OA-DSP-132
    #[test]
    fn a_second_with_no_report_does_not_count_toward_the_recovery() {
        let drill = Drill { from_s: 5, to_s: 8 };
        let back = 8 + i64::from(RECOVERY_FRAMES);
        let mut run = frames(5, back, 30);
        // One empty second inside the run of healthy ones: tracks are back one frame later.
        run[9].events = 0;
        assert!(verdict(&run, &drill).is_ok());
        let run = frames(5, back - 1, 30);
        assert!(verdict(&run, &drill).is_ok());
    }

    // REQ: OA-DSP-132
    #[test]
    fn the_drill_fails_a_blank_frame_and_a_raw_frame_without_the_notice() {
        let drill = Drill { from_s: 5, to_s: 8 };
        let mut run = frames(5, 8 + i64::from(RECOVERY_FRAMES) - 1, 30);
        run[9].displayed = 0;
        assert!(verdict(&run, &drill).is_err());
        let mut run = frames(5, 8 + i64::from(RECOVERY_FRAMES) - 1, 30);
        run[5].banner = false;
        assert!(verdict(&run, &drill).is_err());
    }

    // REQ: OA-DSP-132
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
        };
        let text = run_synthetic(&config, &drill).unwrap_or_else(|e| panic!("{e}"));
        assert!(text.contains("DRILL PASS"), "{text}");
        assert!(text.contains("1 to raw, 1 back"), "{text}");
    }

    // REQ: OA-DSP-132
    #[test]
    fn the_flag_reads_from_and_to_and_refuses_the_rest() {
        assert_eq!(
            Drill::parse("20,30"),
            Ok(Drill {
                from_s: 20,
                to_s: 30
            })
        );
        assert!(Drill::parse("30,20").is_err());
        assert!(Drill::parse("20").is_err());
        assert!(Drill::parse("a,b").is_err());
        let drill = Drill {
            from_s: 20,
            to_s: 30,
        };
        assert!(!drill.failing(19) && drill.failing(20) && drill.failing(29) && !drill.failing(30));
    }
}

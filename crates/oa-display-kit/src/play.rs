//! Playing the scenarios at a display: each frame is handed over, timed by the kit's own clock,
//! and each reply is kept with what was sent. Nothing is judged here; [`crate::evaluate`] does it.

use crate::scenario::{Scenario, Step};
use crate::{DisplayUnderTest, Reply, SilenceShown};
use oa_display_interface as dif;
use std::time::Instant;

/// One frame handed to the display, and what came back.
#[derive(Clone, Debug)]
pub struct FrameRun {
    pub scenario: String,
    pub file: String,
    /// The bytes the kit handed over (the recorded bytes, or with the entry results answered).
    pub sent: Vec<u8>,
    /// The frame as the kit reads it; `None` when the bytes are not a frame this version reads.
    pub frame: Option<dif::PresentationFrame>,
    /// The digest in the frame's header, when the frame was read.
    pub digest: Option<[u8; 32]>,
    /// The scenario says the display must refuse this frame with the version message.
    pub refused_version: bool,
    /// The frame's entry results answer a request the display sent.
    pub answers_entry: bool,
    /// Nanoseconds from the kit handing the frame over to the display's reply, by the kit's clock.
    pub elapsed_ns: u64,
    pub reply: Reply,
}

/// One controller entry made at the display, and the request the display gave back.
#[derive(Clone, Debug)]
pub struct EntryRun {
    pub scenario: String,
    pub entered: dif::EntryRequest,
    /// The bytes of the request the display built; `None` when it cannot be driven.
    pub sent: Option<Vec<u8>>,
}

/// One question about the silence: what the rule says the display must show at the kit's clock,
/// and what the display said it shows.
#[derive(Clone, Debug)]
pub struct SilenceRun {
    pub scenario: String,
    /// The kit's clock at the question, nanoseconds from the start of the run.
    pub at_ns: u64,
    /// What the rule (`oa_display_interface::silence_of`) gives, from the frames the kit handed
    /// over that the interface decodes.
    pub expected: dif::Silence,
    /// The state has just changed, so the screen may still be catching up: within
    /// [`dif::SILENCE_SHOW_WITHIN_NS`] of the limit being reached or of a new frame.
    pub settling: bool,
    /// Entries the display was driven to make while the silence stood.
    pub entries_made: u32,
    /// Entries the display was driven to make that the rule of an engine that goes on
    /// (`oa_display_interface::SwitchEntries`) gives as not made by then.
    pub not_made: u32,
    /// The display's answer; `None` when it states nothing.
    pub shown: Option<SilenceShown>,
}

/// Everything the kit handed over and everything that came back.
#[derive(Clone, Debug, Default)]
pub struct Recording {
    pub scenarios: usize,
    pub frames: Vec<FrameRun>,
    pub entries: Vec<EntryRun>,
    pub silence: Vec<SilenceRun>,
}

/// Whether the screen may still be catching up with the state of the rule at `now`.
fn settling(watch: &dif::SilenceWatch, now: u64) -> bool {
    let age = now.saturating_sub(watch.arrived_ns);
    match dif::silence_of(watch, now) {
        dif::Silence::NoFrame => true,
        dif::Silence::Live => age < dif::SILENCE_SHOW_WITHIN_NS,
        dif::Silence::Silent { .. } => {
            age < watch.limit_ns.saturating_add(dif::SILENCE_SHOW_WITHIN_NS)
        }
    }
}

/// The frame `bytes` with the entry results of the console channel answering the request numbered
/// `seq`; the bytes unchanged when they are not a frame.
fn answered(bytes: &[u8], seq: u64) -> Vec<u8> {
    let Ok((mut frame, _)) = dif::decode(bytes) else {
        return bytes.to_vec();
    };
    for entry in &mut frame.entries {
        if entry.channel == dif::ENTRY_CHANNEL_CONSOLE {
            entry.entry_seq = seq;
        }
    }
    let mut out = Vec::with_capacity(bytes.len());
    match dif::encode(&frame, &mut out) {
        Ok(_) => out,
        Err(_) => bytes.to_vec(),
    }
}

/// Plays every scenario, in order, at `display`.
pub fn play(display: &mut dyn DisplayUnderTest, scenarios: &[Scenario]) -> Recording {
    let mut recording = Recording {
        scenarios: scenarios.len(),
        ..Recording::default()
    };
    // The kit's clock, which only a wait moves, and which a scenario carries on from the one before.
    let mut now = 0u64;
    // The entries of the one display that plays every scenario.
    let mut made = dif::SwitchEntries::default();
    for scenario in scenarios {
        // The number the display's last request carried in this scenario, which the frames that
        // answer it echo.
        let mut last_seq: Option<u64> = None;
        // What the silence rule holds of the frames this scenario has handed over, and the entries
        // the display was driven to make since the last new one.
        let mut watch = dif::SilenceWatch::default();
        let mut silent_entries = 0u32;
        for step in &scenario.steps {
            match step {
                Step::Wait(ns) => {
                    now = now.saturating_add(*ns);
                    display.at(now);
                    recording.silence.push(SilenceRun {
                        scenario: scenario.name.clone(),
                        at_ns: now,
                        expected: dif::silence_of(&watch, now),
                        settling: settling(&watch, now),
                        entries_made: silent_entries,
                        not_made: u32::try_from(made.not_made.len()).unwrap_or(u32::MAX),
                        shown: display.silence(),
                    });
                }
                Step::Enter(entered) => {
                    display.at(now);
                    let sent = display.enter(entered);
                    if sent.is_some()
                        && matches!(dif::silence_of(&watch, now), dif::Silence::Silent { .. })
                        && !settling(&watch, now)
                    {
                        silent_entries += 1;
                    }
                    let seq = sent
                        .as_deref()
                        .and_then(|b| dif::decode_request(b).ok())
                        .map_or(entered.display_seq, |r| r.display_seq);
                    last_seq = Some(seq);
                    if sent.is_some() {
                        made.entered(seq);
                    }
                    recording.entries.push(EntryRun {
                        scenario: scenario.name.clone(),
                        entered: entered.clone(),
                        sent,
                    });
                }
                Step::Frame {
                    file,
                    bytes,
                    answers_entry,
                    refused_version,
                } => {
                    let sent = match (answers_entry, last_seq) {
                        (true, Some(seq)) => answered(bytes, seq),
                        _ => bytes.clone(),
                    };
                    let (frame, digest) = match dif::decode(&sent) {
                        Ok((frame, info)) => (Some(frame), Some(info.digest)),
                        Err(_) => (None, None),
                    };
                    if let Some(frame) = &frame {
                        made.take(frame);
                        if dif::silence_take_frame(&mut watch, now, frame) {
                            silent_entries = 0;
                        }
                    }
                    display.at(now);
                    let start = Instant::now();
                    let reply = display.present(&sent);
                    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
                    recording.frames.push(FrameRun {
                        scenario: scenario.name.clone(),
                        file: file.clone(),
                        sent,
                        frame,
                        digest,
                        refused_version: *refused_version,
                        answers_entry: *answers_entry,
                        elapsed_ns,
                        reply,
                    });
                }
            }
        }
    }
    recording
}

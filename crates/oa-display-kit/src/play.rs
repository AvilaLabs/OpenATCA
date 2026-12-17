//! Playing the scenarios at a display: each frame is handed over, timed by the kit's own clock,
//! and each reply is kept with what was sent. Nothing is judged here; [`crate::evaluate`] does it.

use crate::scenario::{Scenario, Step};
use crate::{DisplayUnderTest, Reply};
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

/// Everything the kit handed over and everything that came back.
#[derive(Clone, Debug, Default)]
pub struct Recording {
    pub scenarios: usize,
    pub frames: Vec<FrameRun>,
    pub entries: Vec<EntryRun>,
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
    for scenario in scenarios {
        // The number the display's last request carried in this scenario, which the frames that
        // answer it echo.
        let mut last_seq: Option<u64> = None;
        for step in &scenario.steps {
            match step {
                Step::Enter(entered) => {
                    let sent = display.enter(entered);
                    let seq = sent
                        .as_deref()
                        .and_then(|b| dif::decode_request(b).ok())
                        .map_or(entered.display_seq, |r| r.display_seq);
                    last_seq = Some(seq);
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

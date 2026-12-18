//! The engine's side of the stream for the demo and for the checks: the session steps one second
//! at a time, each frame goes to every display on the stream, and what the displays send comes
//! back to the session's own entry points.

use oa_display_interface as dif;
use oa_display_stream::{Config, Incoming, IncomingKind, Server};
use oa_regional_session::display_report::ReportCounts;
use oa_regional_session::runtime::{regional_accept_report, regional_step, RegionalRuntime};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use std::path::Path;
use std::time::Instant;

/// The seed and size of the synthetic scene: the kit's own.
const SEED: u64 = 20_261_216;
const AIRCRAFT: usize = 14;

/// What one tick did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tick {
    /// The frame's sequence number.
    pub sequence: u64,
    /// Bytes of the frame.
    pub bytes: usize,
    /// Whether DISPLAY NOT PRESENTING (kind 20) stands in the frame.
    pub not_presenting: bool,
    /// Nanoseconds the stream's publish took.
    pub publish_ns: u64,
    /// Nanoseconds the session's step took, without the stream.
    pub step_ns: u64,
}

/// An entry request the engine took from a display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryNote {
    pub display: u64,
    pub display_seq: u64,
    pub kind: u16,
    /// Whether the request read as a request; the reason when not.
    pub read: Result<(), String>,
}

pub struct Engine {
    pub runtime: RegionalRuntime,
    load: ScaleLoad,
    second: u32,
    pub server: Server,
    /// The entry requests taken, oldest first, until [`Engine::take_entries`].
    entries: Vec<EntryNote>,
    /// Reports the engine refused, and the reason of each.
    pub refusals: Vec<String>,
}

impl Engine {
    /// The session of the dense scene, and a stream on the socket at `socket`.
    pub fn new(socket: &Path, config: Config) -> Result<Engine, String> {
        let load = ScaleLoad::new(LoadSpec {
            seed: SEED,
            aircraft: AIRCRAFT,
            variant: LoadVariant::Dense,
        });
        let runtime = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)?;
        let server = Server::bind(socket, config).map_err(|e| format!("socket: {e}"))?;
        Ok(Engine {
            runtime,
            load,
            second: 0,
            server,
            entries: Vec::new(),
            refusals: Vec::new(),
        })
    }

    /// Steps the session one second and publishes the frame. The step is the session's whole
    /// work for the frame; `publish_ns` is the stream's.
    pub fn tick(&mut self) -> Result<Tick, String> {
        self.second += 1;
        let batch = self.load.batch(self.second)?;
        let t0 = Instant::now();
        regional_step(&mut self.runtime, &batch)?;
        let step_ns = elapsed_ns(t0);
        let t1 = Instant::now();
        self.server.publish(self.runtime.presentation_bytes());
        let publish_ns = elapsed_ns(t1);
        let frame = self
            .runtime
            .presentation_frame()
            .ok_or("the session published no frame")?;
        Ok(Tick {
            sequence: frame.header.sequence,
            bytes: self.runtime.presentation_bytes().len(),
            not_presenting: frame
                .statuses
                .iter()
                .any(|s| s.kind == dif::STATUS_DISPLAY_NOT_PRESENTING),
            publish_ns,
            step_ns,
        })
    }

    /// Takes what the displays have sent: reports go to the session, requests are read and noted.
    /// Everything taken is returned, for a caller that wants the displays' ends too.
    pub fn pump(&mut self) -> Vec<Incoming> {
        let mut taken = Vec::new();
        self.server.take_incoming(&mut taken);
        for message in &taken {
            match message.kind {
                IncomingKind::Report => {
                    if let Err(refused) = regional_accept_report(&mut self.runtime, &message.bytes)
                    {
                        self.refusals.push(refused.reason().to_owned());
                    }
                }
                IncomingKind::Request => {
                    let read = dif::decode_request(&message.bytes);
                    self.entries.push(EntryNote {
                        display: message.display,
                        display_seq: read.as_ref().map_or(0, |r| r.display_seq),
                        kind: read.as_ref().map_or(0, |r| r.kind),
                        read: read.map(|_| ()).map_err(|e| e.reason().to_owned()),
                    });
                }
                // A frame refused whole has no report: the engine counts it missed, as it counts
                // a display that is gone.
                IncomingKind::Refused
                | IncomingKind::Silence
                | IncomingKind::Connected
                | IncomingKind::Disconnected => {}
            }
        }
        taken
    }

    /// The entry requests taken and not yet handed over.
    pub fn peek_entries(&self) -> &[EntryNote] {
        &self.entries
    }

    pub fn take_entries(&mut self) -> Vec<EntryNote> {
        std::mem::take(&mut self.entries)
    }

    pub fn report_counts(&self) -> ReportCounts {
        self.runtime.display_report_counts()
    }

    /// Frames sent since a good report answered one.
    pub fn missed(&self) -> u64 {
        self.runtime.display_reports_missed()
    }
}

fn elapsed_ns(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

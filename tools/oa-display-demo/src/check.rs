//! The conformance kit run at the reference display twice, in process and through the local
//! stream, and the two runs compared (OA-DIF-026).

use oa_display_kit::{run_dir, DisplayUnderTest};
use oa_display_kit_reference::reference_display;
use oa_display_stream::{serve_display, Config, DisplayStats, Server, StreamDisplay};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The two runs.
pub struct Comparison {
    pub in_process: String,
    pub through_stream: String,
    /// Whether any check failed in either run.
    pub failed: bool,
    /// Frames the display on the stream presented.
    pub presented: u64,
    pub stats: Vec<DisplayStats>,
}

impl Comparison {
    /// Whether the two outputs are the same but for the display's own times.
    pub fn same(&self) -> bool {
        comparable(&self.in_process) == comparable(&self.through_stream)
    }

    /// Frames the stream dropped or refused for size, which a run of the kit must not lose.
    pub fn dropped(&self) -> u64 {
        self.stats.iter().map(|s| s.dropped + s.oversize).sum()
    }
}

/// The output with the times of the display left out of the one line that holds them: two runs
/// never take the same time, and the status of that line is still compared.
pub fn comparable(output: &str) -> String {
    output
        .lines()
        .map(|line| {
            if line.contains(": visible_time - ") {
                line.split(':').next().unwrap_or("").to_owned()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Plays the scenarios of `dir` at the reference display in process, and again at a second
/// reference display on a stream of a socket in a directory of its own.
pub fn compare(dir: &Path) -> Result<Comparison, String> {
    let mut local = reference_display()?;
    let (in_process, failed_local) =
        run_dir(&mut local as &mut dyn DisplayUnderTest, dir, &[]).map_err(|e| e.to_string())?;

    let scratch = std::env::temp_dir().join(format!(
        "oa-display-check-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    std::fs::create_dir(&scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    let socket = scratch.join("stream.sock");
    let server = Server::bind(&socket, Config::default()).map_err(|e| e.to_string())?;
    let display_socket = socket.clone();
    let played = Arc::new(AtomicBool::new(false));
    let all_played = Arc::clone(&played);
    let display = std::thread::spawn(move || {
        let mut display = reference_display()?;
        // The kit gives this display its clock, in the messages.
        let go_on = |_: &mut _| !all_played.load(Ordering::Acquire);
        Ok::<_, String>(serve_display(&display_socket, 1, &mut display, go_on))
    });
    let started = Instant::now();
    let id = loop {
        if let Some(id) = server.connected().first() {
            break *id;
        }
        if started.elapsed() > Duration::from_secs(30) {
            return Err("the display did not connect".to_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut over_stream = StreamDisplay::new(&server, id);
    let (through_stream, failed_stream) =
        run_dir(&mut over_stream, dir, &[]).map_err(|e| e.to_string())?;
    let stats = server.stats();
    played.store(true, Ordering::Release);
    drop(server);
    let presented = display
        .join()
        .map_err(|_| "the display thread failed".to_owned())??;
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(Comparison {
        in_process,
        through_stream,
        failed: failed_local || failed_stream,
        presented,
        stats,
    })
}

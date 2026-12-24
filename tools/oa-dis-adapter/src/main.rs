//! `oa-dis-adapter`: reads the dissimilar backup's `DIS2` stream and serves presentation frames from it.
//!
//! ```text
//! oa-dis-adapter --socket PATH [--log FILE] [FILE]
//! ```
//!
//! The stream is read from `FILE`, or standard input, as the backup writes it (a file still being
//! written is read to its end). Each block that arrives whole is encoded and published on the Unix
//! socket at `PATH` (`docs/interface/STREAM.md`). The process ends with the stream: at `Z`, or at the
//! end of the input, after the displays have had the last frame. The start and the end of the run are
//! appended to the log, `PATH.log` unless `--log` names another (OA-AUDIT-024).

mod run_log;

use oa_dis_adapter::{encode, Adapter};
use oa_display_stream::{Config, Server};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

fn run() -> Result<(), String> {
    let mut socket = None::<PathBuf>;
    let mut input = None::<PathBuf>;
    let mut log = None::<PathBuf>;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(PathBuf::from),
            "--log" => log = Some(args.next().ok_or("--log needs a FILE")?.into()),
            other if !other.starts_with("--") && input.is_none() => input = Some(other.into()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let socket = socket.ok_or("usage: oa-dis-adapter --socket PATH [--log FILE] [FILE]")?;
    let log = log.unwrap_or_else(|| {
        let mut beside = socket.clone().into_os_string();
        beside.push(".log");
        beside.into()
    });
    let from = input.as_ref().map_or_else(
        || "standard input".to_owned(),
        |path| format!("{:?}", path.display().to_string()),
    );
    let settings = format!("socket {:?}\tfrom {from}", socket.display().to_string());
    let log = run_log::RunLog::start(log, &settings);
    let mut frames = 0;
    let result = serve(&socket, input, &mut frames);
    let reason = result
        .as_ref()
        .err()
        .map_or("the stream ended", String::as_str);
    log.end(frames, reason);
    result
}

/// Serves the stream of `input` on `socket` to its end, and counts the frames.
fn serve(socket: &Path, input: Option<PathBuf>, frames: &mut u64) -> Result<(), String> {
    let server = Server::bind(socket, Config::default()).map_err(|e| format!("socket: {e}"))?;
    let reader: Box<dyn std::io::Read> = match input {
        Some(path) => {
            Box::new(oa_sealed::open(&path).map_err(|e| format!("{}: {e}", path.display()))?)
        }
        // seal-allow: the backup's own output on a pipe, read as text; it carries no timed input row
        None => Box::new(std::io::stdin()),
    };
    let mut adapter = Adapter::new();
    for line in BufReader::new(reader).lines() {
        let line = line.map_err(|e| format!("read: {e}"))?;
        match adapter.line(&line) {
            Ok(Some(frame)) => {
                server.publish(&encode(&frame).map_err(|e| format!("{e:?}"))?);
                *frames = frames.saturating_add(1);
            }
            Ok(None) => {}
            Err(oa_dis_adapter::AdapterError::NotDis2(first)) => {
                return Err(format!("not a DIS2 stream: {first}"))
            }
            Err(e) => eprintln!("block dropped: {e:?}"),
        }
        if adapter.ended().is_some() {
            break;
        }
    }
    // Let the last frame leave before the socket closes.
    std::thread::sleep(std::time::Duration::from_millis(500));
    drop(server);
    let _ = std::fs::remove_file(socket);
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("oa-dis-adapter: {e}");
        std::process::exit(1);
    }
}

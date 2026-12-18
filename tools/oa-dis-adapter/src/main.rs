//! `oa-dis-adapter`: reads the dissimilar backup's `DIS2` stream and serves presentation frames from it.
//!
//! ```text
//! oa-dis-adapter --socket PATH [FILE]
//! ```
//!
//! The stream is read from `FILE`, or standard input, as the backup writes it (a file still being
//! written is read to its end). Each block that arrives whole is encoded and published on the Unix
//! socket at `PATH` (`docs/interface/STREAM.md`). The process ends with the stream: at `Z`, or at the
//! end of the input, after the displays have had the last frame.

use oa_dis_adapter::{encode, Adapter};
use oa_display_stream::{Config, Server};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

fn run() -> Result<(), String> {
    let mut socket = None::<PathBuf>;
    let mut input = None::<PathBuf>;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(PathBuf::from),
            other if !other.starts_with("--") && input.is_none() => input = Some(other.into()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let socket = socket.ok_or("usage: oa-dis-adapter --socket PATH [FILE]")?;
    let server = Server::bind(&socket, Config::default()).map_err(|e| format!("socket: {e}"))?;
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
            Ok(Some(frame)) => server.publish(&encode(&frame).map_err(|e| format!("{e:?}"))?),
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
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("oa-dis-adapter: {e}");
        std::process::exit(1);
    }
}

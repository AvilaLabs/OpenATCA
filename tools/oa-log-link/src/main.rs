//! `oa-log-link keep COPY SOCKET` keeps a copy of a live session's files in the folder `COPY`, and
//! `oa-log-link send FOLDER SOCKET` sends it those of `FOLDER` (tools/oa-log-link/README.md). Each runs
//! until it is ended, or ends with status 1 and the reason when it cannot go on.

use oa_log_link::{keep, send};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

const USAGE: &str = "usage: oa-log-link keep COPY SOCKET | send FOLDER SOCKET";

fn run(args: &[String]) -> Result<(), String> {
    let [command, folder, socket] = args else {
        return Err(USAGE.into());
    };
    let (folder, socket) = (Path::new(folder), Path::new(socket));
    match command.as_str() {
        "keep" => keep::keep(folder, socket),
        "send" => send::send(
            folder,
            socket,
            send::Options::default(),
            &AtomicBool::new(false),
        ),
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oa-log-link: {error}");
            ExitCode::FAILURE
        }
    }
}

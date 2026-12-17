//! Records the kit's scenarios from the session: `oa-display-kit-record [--check] [DIR]`. With no
//! flag it writes the files to DIR (default `docs/interface/vectors/kit`); with `--check` it
//! writes nothing and exits non-zero when a committed file differs from a fresh recording, is
//! missing, or has no recording.

use oa_display_kit_reference::record::record;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut check = false;
    let mut dir = "docs/interface/vectors/kit".to_owned();
    for arg in std::env::args().skip(1) {
        if arg == "--check" {
            check = true;
        } else {
            dir = arg;
        }
    }
    let files = match record() {
        Ok(files) => files,
        Err(e) => {
            eprintln!("recording failed: {e}");
            return ExitCode::from(2);
        }
    };
    let dir = Path::new(&dir);
    if !check {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("{}: {e}", dir.display());
            return ExitCode::from(2);
        }
        for (name, text) in &files {
            if let Err(e) = std::fs::write(dir.join(name), text) {
                eprintln!("{name}: {e}");
                return ExitCode::from(2);
            }
        }
        println!("wrote {} files to {}", files.len(), dir.display());
        return ExitCode::SUCCESS;
    }
    let mut bad = 0usize;
    for (name, text) in &files {
        // seal-allow: reads the committed synthetic scenarios to compare them with a fresh recording; no data.
        match std::fs::read_to_string(dir.join(name)) {
            Ok(on_disk) if on_disk == *text => {}
            Ok(_) => {
                bad += 1;
                println!("differs from a fresh recording: {name}");
            }
            Err(_) => {
                bad += 1;
                println!("missing: {name}");
            }
        }
    }
    // seal-allow: lists the committed synthetic scenarios for the comparison; no data.
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !files.iter().any(|(n, _)| *n == name) {
                bad += 1;
                println!("committed but not recorded: {name}");
            }
        }
    }
    if bad == 0 {
        println!("the {} committed files are a fresh recording", files.len());
        ExitCode::SUCCESS
    } else {
        println!("{bad} files differ; run oa-display-kit-record to record them again");
        ExitCode::from(1)
    }
}

//! Runs the committed five-minute ZAU excerpt as a node with its comparison lane and writes
//! every checkpoint of both lanes as canonical text (`checkpoint_file`): the file two machines of
//! different architectures compare byte for byte (docs/NODE_NETWORK.md section 6b).
//!
//! Usage: `oa-node-checkpoints [--scalar] <recording> <new_scratch_dir> <out_file>`. The recording is the
//! committed `testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf`. The scratch directory
//! holds the run's input log and audit files and must be new: a run refuses a directory that already
//! holds an input log. With
//! `--scalar` the SHA-256 rounds are the portable ones even on a CPU with the SHA extensions, to
//! show both paths give the same file. Prints the rounds used, the windows and the digest of the
//! file; nothing else.

use oa_node_check::checkpoint_file::render;
use oa_node_check::excerpt;
use std::path::Path;
use std::process::ExitCode;

fn run(args: &[String]) -> Result<(), String> {
    let usage = "usage: oa-node-checkpoints [--scalar] <recording> <new_scratch_dir> <out_file>";
    let (scalar, rest) = match args.split_first() {
        Some((first, rest)) if first == "--scalar" => (true, rest),
        _ => (false, args),
    };
    let [recording, scratch, out] = rest else {
        return Err(usage.into());
    };
    if scalar {
        oa_sha256_ni::force_scalar();
    }
    let run = excerpt::run(Path::new(recording), Path::new(scratch))?;
    let text = render(&run);
    std::fs::write(out, &text).map_err(|e| format!("{out}: {e}"))?;
    println!("sha256 rounds\t{}", oa_sha256_ni::path().name());
    println!("windows\tlive {} lane {}", run.live.len(), run.lane.len());
    println!(
        "file_sha256\t{}",
        oa_sha256::to_hex(&oa_sha256::sha256(text.as_bytes()))
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oa-node-checkpoints: {error}");
            ExitCode::FAILURE
        }
    }
}

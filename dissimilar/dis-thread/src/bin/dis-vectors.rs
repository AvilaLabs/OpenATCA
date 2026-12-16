//! `dis-vectors check FILE` judges every vector of a scenario file through the engine;
//! `dis-vectors write FILE DIR` writes each vector as `DIR/<id>.oaf` for other processes to read.

use dis_thread::vectors::{judge, parse, stream, Kind};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(cmd), Some(file)) = (args.first(), args.get(1)) else {
        eprintln!("usage: dis-vectors check FILE | dis-vectors write FILE DIR");
        return ExitCode::from(2);
    };
    let vectors = match std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|t| parse(&t))
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("dis-vectors: {file}: {e}");
            return ExitCode::FAILURE;
        }
    };
    match cmd.as_str() {
        "check" => {
            let mut failed = 0;
            for v in &vectors {
                let (verdict, _) = judge(v);
                let kind = if verdict.kind == Kind::Positive {
                    "positive"
                } else {
                    "clear"
                };
                println!(
                    "{}\t{}\t{}\t{}",
                    verdict.id,
                    kind,
                    if verdict.passed { "PASS" } else { "FAIL" },
                    verdict.detail
                );
                failed += u32::from(!verdict.passed);
            }
            println!("{} vectors, {} failed", vectors.len(), failed);
            if failed == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "write" => {
            let Some(dir) = args.get(2) else {
                eprintln!("usage: dis-vectors write FILE DIR");
                return ExitCode::from(2);
            };
            for v in &vectors {
                let path = std::path::Path::new(dir).join(format!("{}.oaf", v.id));
                if let Err(e) = std::fs::write(&path, stream(v)) {
                    eprintln!("dis-vectors: {}: {e}", path.display());
                    return ExitCode::FAILURE;
                }
            }
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: dis-vectors check FILE | dis-vectors write FILE DIR");
            ExitCode::from(2)
        }
    }
}

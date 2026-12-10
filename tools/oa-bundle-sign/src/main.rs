//! `oa-bundle-sign keygen DIR KEY_ID`, `sign BUNDLE KEY_ID ECDSA_KEY MLDSA_KEY` and
//! `verify BUNDLE TRUST_FILE` and `version`. See README.md for what the signatures are made with.

use oa_bundle_sign::{keygen, sign_bundle, verify_bundle, version_text, TRUST_MAGIC};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: oa-bundle-sign keygen DIR KEY_ID | sign BUNDLE KEY_ID ECDSA_KEY MLDSA_KEY | verify BUNDLE TRUST_FILE | version";

fn run(args: &[String]) -> Result<String, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["keygen", dir, key_id] => {
            let line = keygen(Path::new(dir), key_id)?;
            Ok(format!("{TRUST_MAGIC}\n{line}"))
        }
        ["sign", bundle, key_id, ecdsa, mldsa] => {
            sign_bundle(
                Path::new(bundle),
                key_id,
                Path::new(ecdsa),
                Path::new(mldsa),
            )?;
            Ok(format!("signed {bundle} with {key_id}\n"))
        }
        ["verify", bundle, trust] => {
            verify_bundle(Path::new(bundle), Path::new(trust))?;
            Ok(format!("{bundle}: both signatures verify\n"))
        }
        ["version"] => Ok(version_text()),
        _ => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("oa-bundle-sign: {reason}");
            ExitCode::FAILURE
        }
    }
}

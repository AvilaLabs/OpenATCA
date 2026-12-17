//! `dis-compare-streams FIRST.dis SECOND.dis [--gate-m M]`: two `DIS2` streams through the
//! comparator, the first in the session's place. Prints the comparator's summary. Both files are
//! read whole, so they must be finished runs.

use oa_dis_compare::args::number;
use oa_dis_compare::compare::{Config, Totals};
use oa_dis_compare::simple_tail::{SCycle, SItem, SimpleTail};
use oa_dis_compare::stream_pair::frame_of;
use std::collections::BTreeMap;
use std::io::Read;
use std::process::ExitCode;

fn cycles(path: &str) -> Result<BTreeMap<i64, SCycle>, String> {
    let mut file =
        oa_sealed::open(std::path::Path::new(path)).map_err(|e| format!("{path}: {e}"))?;
    let mut tail = SimpleTail::new();
    let mut out = BTreeMap::new();
    let mut chunk = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut chunk).map_err(|e| format!("{path}: {e}"))?;
        if n == 0 {
            return Ok(out);
        }
        tail.push(chunk.get(..n).unwrap_or(&[]));
        while let Some(item) = tail.next_item()? {
            if let SItem::Cycle(c) = item {
                out.insert(c.time_ms, c);
            }
        }
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut files, mut gate) = (Vec::new(), 1852.0f64);
    while let Some(a) = args.next() {
        if a == "--gate-m" {
            gate = number(args.next().as_deref());
        } else {
            files.push(a);
        }
    }
    let [first, second] = files.as_slice() else {
        eprintln!("usage: dis-compare-streams FIRST.dis SECOND.dis [--gate-m M]");
        return ExitCode::from(2);
    };
    if !gate.is_finite() {
        eprintln!("--gate-m takes a number");
        return ExitCode::from(2);
    }
    let (a, b) = match (cycles(first), cycles(second)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("dis-compare-streams: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cfg = Config {
        gate_m: gate,
        ..Config::default()
    };
    let mut totals = Totals::new();
    for (t, ca) in &a {
        if let Some(cb) = b.get(t) {
            totals.second(&frame_of(ca), cb, &cfg);
        } else {
            totals.unjoined_main += 1;
        }
    }
    totals.unjoined_simple += b.keys().filter(|t| !a.contains_key(t)).count() as u64;
    print!("{}", totals.summary(5));
    ExitCode::SUCCESS
}

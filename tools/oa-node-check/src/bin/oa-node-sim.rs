//! Runs seeds of the deterministic simulation of the nodes' shell, and replays one
//! (docs/NODE_NETWORK.md section 11).
//!
//! Usage:
//!   `oa-node-sim run <first_seed> <count> [--bug <name>]...`
//!   `oa-node-sim replay <seed> [--bug <name>]... [--drop <i,j,...>]`
//!   `oa-node-sim plan <seed>`
//!
//! `run` prints one line for each seed that fails: the seed, the command that replays it, the
//! plan reduced by dropping faults while it still fails, and what failed; then a summary line.
//! `replay` runs one seed (with the faults dropped that it is told to drop) and prints the plan,
//! every failure and the trace hash. A bug name plants that bug in the nodes, to show a check
//! can fail; the names are `oa_node_check::sim::run::BUGS`.

use oa_node_check::machine::Bugs;
use oa_node_check::sim::plan::Plan;
use oa_node_check::sim::run::{
    bug_named, replay_command, run_plan, run_seed, shrink, Outcome, BUGS,
};
use std::process::ExitCode;

fn number(text: &str, what: &str) -> Result<u64, String> {
    text.parse().map_err(|_| format!("{what} must be a number"))
}

/// The bugs named by `--bug` in the arguments, and the arguments left.
fn take_bugs(args: &[String]) -> Result<(Bugs, Vec<String>), String> {
    let mut bugs = Bugs::none();
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--bug" {
            let name = it.next().ok_or("--bug needs a name")?;
            let bug = bug_named(name).ok_or_else(|| {
                let names: Vec<&str> = BUGS.iter().map(|(n, _)| *n).collect();
                format!("no bug named {name}; the names are {}", names.join(", "))
            })?;
            bugs = bugs.with(bug);
        } else {
            rest.push(arg.clone());
        }
    }
    Ok((bugs, rest))
}

/// The first few failures of each check, and how many more there were.
fn print_failures(outcome: &Outcome) {
    for check in 'a'..='n' {
        let of: Vec<_> = outcome
            .failures
            .iter()
            .filter(|f| f.check == check)
            .collect();
        for failure in of.iter().take(3) {
            println!("  {failure}");
        }
        if of.len() > 3 {
            println!("  ({check}) and {} more", of.len() - 3);
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let (bugs, rest) = take_bugs(args)?;
    let [first, count] = rest.as_slice() else {
        return Err("usage: oa-node-sim run <first_seed> <count> [--bug <name>]...".into());
    };
    let (first, count) = (number(first, "first_seed")?, number(count, "count")?);
    let mut failed = 0u64;
    let (mut excused, mut never_met) = ([0u64; 3], 0u64);
    let (mut demanded, mut undecided, mut late, mut other_inputs) = (0u64, 0u64, 0u64, 0u64);
    let (mut named, mut splits, mut exposed, mut restarts, mut damaged, mut messages) =
        (Vec::new(), 0, 0, 0, 0, 0u64);
    let (mut lag, mut cut_off, mut revisions, mut deep) = (0u64, 0u64, 0u64, 0u64);
    let mut log_bytes = 0usize;
    let mut budget_runs = 0u64;
    let (mut held, mut replayed, mut reads) = (0usize, 0u64, 0u64);
    // The longest time to one member set while a member floods: the lag, the seed, and the lag
    // counted from the window being ready.
    let (mut flood_lag, mut flood_seed, mut flood_ready) = (0u64, 0u64, 0u64);
    for seed in first..first.saturating_add(count) {
        let outcome = run_seed(seed, bugs)?;
        named.extend(outcome.stats.named_after_ms.iter().copied());
        splits += outcome.stats.splits;
        demanded += outcome.stats.demanded;
        undecided += outcome.stats.undecided;
        late += outcome.stats.late;
        other_inputs += outcome.stats.other_inputs;
        for (sum, n) in excused.iter_mut().zip(outcome.stats.excused) {
            *sum += n;
        }
        exposed += outcome.stats.exposed;
        never_met += outcome.stats.never_met;
        restarts += outcome.stats.restarts;
        damaged += outcome.stats.damaged;
        messages += outcome.stats.messages;
        lag = lag.max(outcome.stats.adopt_lag_ms);
        cut_off = cut_off.max(outcome.stats.cut_off_lag_ms);
        revisions += outcome.stats.revisions;
        log_bytes = log_bytes.max(outcome.stats.log_bytes);
        held = held.max(outcome.stats.held_bytes);
        replayed = replayed.max(outcome.stats.replayed);
        reads = reads.max(outcome.stats.log_reads);
        if outcome.stats.flood_lag_ms > flood_lag {
            (flood_lag, flood_seed) = (outcome.stats.flood_lag_ms, seed);
        }
        flood_ready = flood_ready.max(outcome.stats.flood_since_ready_ms);
        deep += outcome.stats.deep_sessions;
        budget_runs += u64::from(outcome.stats.budget_notices > 0);
        let Some(first_failure) = outcome.failures.first() else {
            continue;
        };
        failed += 1;
        println!("FAIL seed {seed}");
        print_failures(&outcome);
        let (dropped, reduced) = shrink(seed, bugs, first_failure.check)?;
        println!("  replay: {}", replay_command(seed, bugs, &dropped));
        print!("{reduced}");
    }
    named.sort_unstable();
    println!(
        "seeds {count} from {first}: {failed} failed; namings demanded by check (b) {demanded} (not demanded, a difference said or named instead: {undecided}; wrong checkpoint after the window left memory: {late}; other inputs: {other_inputs}), excused for a log read that brought nothing {excused:?} (restarted nodes of check (f), runs of (i), windows of (m)), corrupted nodes named {} times (median {} ms, longest {} ms), splits reported {splits}, equivocators exposed {exposed} (not exposed, the two that held the claims never met while they held them: {never_met}), restarts {restarts}, damaged disks {damaged}, longest adoption lag {lag} ms, longest lag cut off from members {cut_off} ms, revisions {revisions}, deep rebuilds {deep}, largest healthy log {log_bytes} bytes, most held of one member {held} bytes, most windows replayed in a minute beyond the largest revision {replayed}, most log reads by one node {reads}, longest time to one member set while a member floods {flood_lag} ms (seed {flood_seed}; {flood_ready} ms counted from the window being ready), runs where a member ran out of its budget {budget_runs}, messages {messages}",
        named.len(),
        named.get(named.len() / 2).copied().unwrap_or(0),
        named.last().copied().unwrap_or(0),
    );
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn replay(args: &[String]) -> Result<ExitCode, String> {
    let (bugs, rest) = take_bugs(args)?;
    let usage = "usage: oa-node-sim replay <seed> [--bug <name>]... [--drop <i,j,...>]";
    let (seed, dropped) = match rest.as_slice() {
        [seed] => (number(seed, "seed")?, Vec::new()),
        [seed, flag, list] if flag == "--drop" => {
            let dropped = list
                .split(',')
                .map(|n| number(n, "--drop").map(|n| n as usize))
                .collect::<Result<Vec<_>, _>>()?;
            (number(seed, "seed")?, dropped)
        }
        _ => return Err(usage.into()),
    };
    let plan = Plan::generate(seed).without(&dropped);
    print!("{plan}");
    let outcome = run_plan(&plan, bugs)?;
    println!("trace {:016x}", outcome.record.trace);
    println!("{:?}", outcome.stats);
    if std::env::var_os("OA_NODE_SIM_NOTICES").is_some() {
        use oa_node_check::machine::Notice;
        for (time, node, notice) in &outcome.record.notices {
            if matches!(
                notice,
                Notice::Revised { .. }
                    | Notice::Deep { .. }
                    | Notice::Budget { .. }
                    | Notice::Disagree { .. }
                    | Notice::Split { .. }
                    | Notice::Compute { .. }
                    | Notice::Voided { .. }
                    | Notice::Phase(_)
            ) {
                println!("  {time} ms n{node} {notice:?}");
            }
        }
    }
    print_failures(&outcome);
    println!("{} failures", outcome.failures.len());
    Ok(if outcome.failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Prints the plan a seed makes, without running it.
fn plan(args: &[String]) -> Result<ExitCode, String> {
    let [seed] = args else {
        return Err("usage: oa-node-sim plan <seed>".into());
    };
    print!("{}", Plan::generate(number(seed, "seed")?));
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((command, rest)) if command == "run" => run(rest),
        Some((command, rest)) if command == "replay" => replay(rest),
        Some((command, rest)) if command == "plan" => plan(rest),
        _ => Err("usage: oa-node-sim run|replay|plan ...".into()),
    };
    result.unwrap_or_else(|e| {
        eprintln!("oa-node-sim: {e}");
        ExitCode::from(2)
    })
}

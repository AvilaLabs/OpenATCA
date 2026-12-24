//! Runs seeds of the deterministic simulation of the nodes' shell, and replays one
//! (docs/NODE_NETWORK.md section 11).
//!
//! Usage:
//!   `oa-node-sim run <first_seed> <count> [--bug <name>]... [--engine real --recording <path>] [--battery N:FROM:TO]... [--late N:FROM:TO]... [--crash N:AT:DOWN]...`
//!   `oa-node-sim replay <seed> [--bug <name>]... [--drop <i,j,...>] [--engine real --recording <path>] [--battery N:FROM:TO]... [--late N:FROM:TO]...`
//!   `oa-node-sim plan <seed>`
//!
//! `run` prints one line for each seed that fails: the seed, the command that replays it, the
//! plan reduced by dropping faults while it still fails, and what failed; then a summary line.
//! `replay` runs one seed (with the faults dropped that it is told to drop) and prints the plan,
//! every failure and the trace hash. A bug name plants that bug in the nodes, to show a check
//! can fail; the names are `oa_node_check::sim::run::BUGS`.
//!
//! `--memory KEEP:RUN` gives every node a memory of KEEP windows in a run of RUN ms.
//! `--crash N:AT:DOWN` adds a crash of node N at AT ms, down for DOWN ms, with its writes kept.
//! `--battery N:FROM:TO` adds to the plan of each seed a loss of mains power at node N from
//! FROM ms to TO ms (`end` for battery to the end of the run), and `--late N:FROM:TO` late live
//! frames at node N for that span (row w5-13, OA-NOD-048 to 055). The plans of the seeds are
//! made without them, so a seed run without the flags is the run it always was. A failure with
//! either flag is not reduced.
//!
//! The engine is the toy one unless `--engine real` is given, with `--recording` the committed
//! excerpt (`testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf`, copied if it has other names
//! linked to it) and `OPENATCA_DATA` set; the same plan then runs with the regional engine on the
//! excerpt's cutoffs. The session refuses to hash an executable that has two names, so the
//! binary is copied before it runs with the real engine. The recording is read once and shared
//! by every seed. A process that runs seeds one after the other grows with the real engine, since
//! the allocator keeps what the engine freed: by about 0.3 GB a seed measured over three, and by
//! about 30 MB a seed measured over about fifty with `MALLOC_MMAP_THRESHOLD_=65536` in its environment,
//! which runs of more than a few seeds set; a sweep runs a few dozen seeds to a process.

use oa_node_check::machine::Bugs;
use oa_node_check::sim::check::Healing;
use oa_node_check::sim::plan::{Fault, Flip, Plan, WHOLE_RUN};
use oa_node_check::sim::real::RealScenario;
use oa_node_check::sim::run::{
    bug_named, replay_command, run_plan, run_real, run_seed, shrink, shrink_real, Outcome, BUGS,
};
use std::path::Path;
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

/// What a run is made with: the toy engine, or the regional engine on a recording.
struct Runner {
    real: Option<(RealScenario, String)>,
    /// The power faults the command line adds to the plan of each seed.
    extra: Vec<Fault>,
}

/// `N:FROM:TO` of `--battery` and `--late`: the node, and the span in ms (`end` for the whole
/// run after FROM).
fn span(text: &str) -> Result<(usize, u64, u64), String> {
    let mut parts = text.split(':');
    let (Some(node), Some(from), Some(to), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("{text} is not N:FROM:TO"));
    };
    let to = if to == "end" {
        WHOLE_RUN
    } else {
        number(to, "TO")?
    };
    Ok((
        usize::try_from(number(node, "N")?).map_err(|_| "N is too large".to_string())?,
        number(from, "FROM")?,
        to,
    ))
}

impl Runner {
    /// The engine named by `--engine` and `--recording` in the arguments, and the arguments left.
    fn take(args: &[String]) -> Result<(Self, Vec<String>), String> {
        let (mut name, mut recording) = (None, None);
        let (mut rest, mut extra) = (Vec::new(), Vec::new());
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--battery" => {
                    let (node, from, to) = span(it.next().ok_or("--battery needs N:FROM:TO")?)?;
                    extra.push(Fault::Power { node, from, to });
                }
                "--crash" => {
                    let (node, at, down_ms) = span(it.next().ok_or("--crash needs N:AT:DOWN")?)?;
                    extra.push(Fault::Crash {
                        node,
                        at,
                        down_ms,
                        keep_permille: 1_000,
                        torn: false,
                        flip: Flip::None,
                        salt: 0,
                    });
                }
                "--memory" => {
                    let text = it.next().ok_or("--memory needs KEEP:RUN")?;
                    let (keep, run_ms) = text.split_once(':').ok_or("--memory needs KEEP:RUN")?;
                    extra.push(Fault::Memory {
                        keep: number(keep, "KEEP")?,
                        run_ms: number(run_ms, "RUN")?,
                    });
                }
                "--late" => {
                    let (node, from, to) = span(it.next().ok_or("--late needs N:FROM:TO")?)?;
                    extra.push(Fault::Late { node, from, to });
                }
                "--engine" => name = Some(it.next().ok_or("--engine needs toy or real")?.clone()),
                "--recording" => {
                    recording = Some(it.next().ok_or("--recording needs a path")?.clone());
                }
                _ => rest.push(arg.clone()),
            }
        }
        let real = match (name.as_deref(), recording) {
            (None | Some("toy"), None) => None,
            (None | Some("toy"), Some(_)) => return Err("--recording is for --engine real".into()),
            (Some("real"), Some(path)) => {
                let scenario = RealScenario::from_recording(Path::new(&path))?;
                Some((scenario, path))
            }
            (Some("real"), None) => return Err("--engine real needs --recording <path>".into()),
            (Some(other), _) => return Err(format!("no engine named {other}: toy or real")),
        };
        Ok((Self { real, extra }, rest))
    }

    /// The plan of a seed, with the power faults of the command line.
    fn plan_of(&self, seed: u64) -> Plan {
        self.extra
            .iter()
            .fold(Plan::generate(seed), |plan, fault| plan.with(*fault))
    }

    fn run(&self, seed: u64, bugs: Bugs) -> Result<Outcome, String> {
        match &self.real {
            Some((scenario, _)) => run_real(scenario, &self.plan_of(seed), bugs),
            None if self.extra.is_empty() => run_seed(seed, bugs),
            None => run_plan(&self.plan_of(seed), bugs),
        }
    }

    fn run_plan(&self, plan: &Plan, bugs: Bugs) -> Result<Outcome, String> {
        match &self.real {
            Some((scenario, _)) => run_real(scenario, plan, bugs),
            None => run_plan(plan, bugs),
        }
    }

    fn shrink(&self, seed: u64, bugs: Bugs, check: char) -> Result<(Vec<usize>, Plan), String> {
        if !self.extra.is_empty() {
            return Ok((Vec::new(), self.plan_of(seed)));
        }
        match &self.real {
            Some((scenario, _)) => shrink_real(scenario, seed, bugs, check),
            None => shrink(seed, bugs, check),
        }
    }

    /// The command that replays a run.
    fn replay_command(&self, seed: u64, bugs: Bugs, dropped: &[usize]) -> String {
        let mut command = replay_command(seed, bugs, dropped);
        if let Some((_, path)) = &self.real {
            command.push_str(&format!(" --engine real --recording {path}"));
        }
        for fault in &self.extra {
            if let Fault::Crash {
                node, at, down_ms, ..
            } = fault
            {
                command.push_str(&format!(" --crash {node}:{at}:{down_ms}"));
                continue;
            }
            if let Fault::Memory { keep, run_ms } = fault {
                command.push_str(&format!(" --memory {keep}:{run_ms}"));
                continue;
            }
            let (flag, node, from, to) = match fault {
                Fault::Power { node, from, to } => ("--battery", node, from, to),
                Fault::Late { node, from, to } => ("--late", node, from, to),
                _ => continue,
            };
            let to = if *to == WHOLE_RUN {
                "end".to_string()
            } else {
                to.to_string()
            };
            command.push_str(&format!(" {flag} {node}:{from}:{to}"));
        }
        command
    }
}

/// The first few failures of each check, and how many more there were.
fn print_failures(outcome: &Outcome) {
    for check in 'a'..='u' {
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
    let (engine, rest) = Runner::take(&rest)?;
    let [first, count] = rest.as_slice() else {
        return Err("usage: oa-node-sim run <first_seed> <count> [--bug <name>]... [--engine real --recording <path>]".into());
    };
    let (first, count) = (number(first, "first_seed")?, number(count, "count")?);
    let mut failed = 0u64;
    let (mut excused, mut never_met) = ([0u64; 3], 0u64);
    // What check (m) gave more time, and the runs that ended with healthy nodes apart and healed
    // when gone on with: how many, the latest time and its seed.
    let (mut healing, mut healed) = (Healing::default(), (0u64, 0u64, 0u64));
    let mut settled_later = (0u64, 0u64);
    let (mut demanded, mut undecided, mut late, mut other_inputs) = (0u64, 0u64, 0u64, 0u64);
    let (mut named, mut splits, mut exposed, mut restarts, mut damaged, mut messages) =
        (Vec::new(), 0, 0, 0, 0, 0u64);
    let (mut lag, mut cut_off, mut revisions, mut deep) = (0u64, 0u64, 0u64, 0u64);
    let mut log_bytes = 0usize;
    let mut budget_runs = 0u64;
    let (mut held, mut replayed, mut reads) = (0usize, 0u64, 0u64);
    let mut replay_lag = 0u64;
    let (mut log_held, mut log_read) = (0usize, 0u64);
    let (mut audited, mut audit_said, mut audits) = (0u64, 0u64, 0u64);
    let (mut audit_sent, mut audit_received, mut digest_bytes) = (0u64, 0u64, 0usize);
    // The longest time to one member set while a member floods: the lag, the seed, and the lag
    // counted from the window being ready.
    let (mut flood_lag, mut flood_seed, mut flood_ready) = (0u64, 0u64, 0u64);
    for seed in first..first.saturating_add(count) {
        let outcome = engine.run(seed, bugs)?;
        named.extend(outcome.stats.named_after_ms.iter().copied());
        splits += outcome.stats.splits;
        demanded += outcome.stats.demanded;
        undecided += outcome.stats.undecided;
        late += outcome.stats.late;
        other_inputs += outcome.stats.other_inputs;
        for (sum, n) in excused.iter_mut().zip(outcome.stats.excused) {
            *sum += n;
        }
        healing = healing.plus(outcome.stats.healing);
        settled_later.0 += outcome.stats.settled_later.0;
        settled_later.1 += outcome.stats.settled_later.1;
        let at = outcome.stats.healed_ms;
        if at > 0 {
            println!("late seed {seed}: apart at the end of the run, one record from {at} ms on");
            healed = (
                healed.0 + 1,
                healed.1.max(at),
                if at > healed.1 { seed } else { healed.2 },
            );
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
        replay_lag = replay_lag.max(outcome.stats.replay_adopt_lag_ms);
        log_held = log_held.max(outcome.stats.log_held_bytes);
        log_read = log_read.max(outcome.stats.log_read_bytes);
        reads = reads.max(outcome.stats.log_reads);
        if outcome.stats.flood_lag_ms > flood_lag {
            (flood_lag, flood_seed) = (outcome.stats.flood_lag_ms, seed);
        }
        flood_ready = flood_ready.max(outcome.stats.flood_since_ready_ms);
        deep += outcome.stats.deep_sessions;
        audited += outcome.stats.audited;
        audit_said = audit_said.max(outcome.stats.audit_said_ms);
        audits += outcome.stats.audits;
        audit_sent = audit_sent.max(outcome.stats.audit_sent_bytes);
        audit_received = audit_received.max(outcome.stats.audit_received_bytes);
        digest_bytes = digest_bytes.max(outcome.stats.digest_bytes);
        budget_runs += u64::from(outcome.stats.budget_notices > 0);
        let Some(first_failure) = outcome.failures.first() else {
            continue;
        };
        failed += 1;
        println!("FAIL seed {seed}");
        print_failures(&outcome);
        let (dropped, reduced) = engine.shrink(seed, bugs, first_failure.check)?;
        println!("  replay: {}", engine.replay_command(seed, bugs, &dropped));
        print!("{reduced}");
    }
    println!(
        "windows check (m) gave the time of an older one still apart: asked at the bound of the last disturbance {}, at a later one's {}, in the run gone on with {}; not asked, past the end of every run {}, no longer held to it in the run gone on with {}. Runs check (i) asked when gone on with, for a value of an old window that came late {}, and could not ask {}. Runs that ended with healthy nodes apart and healed when gone on with {} (latest {} ms, seed {})",
        healing.asked, healing.moved, healing.later, healing.past_end, healing.released, settled_later.0, settled_later.1, healed.0, healed.1, healed.2,
    );
    named.sort_unstable();
    if let Some((scenario, _)) = &engine.real {
        println!(
            "counted over every node and every replay of check (c): {}",
            scenario.refusals().counts()
        );
    }
    println!(
        "seeds {count} from {first}: {failed} failed; namings demanded by check (b) {demanded} (not demanded, a difference said or named instead: {undecided}; wrong checkpoint after the window left memory: {late}; other inputs: {other_inputs}), excused for a log read that brought nothing {excused:?} (restarted nodes of check (f), runs of (i), windows of (m)), corrupted nodes named {} times (median {} ms, longest {} ms), splits reported {splits}, equivocators exposed {exposed} (not exposed, the two that held the claims never met while they held them: {never_met}), restarts {restarts}, damaged disks {damaged}, longest adoption lag {lag} ms, longest lag cut off from members {cut_off} ms, revisions {revisions}, deep rebuilds {deep}, largest healthy log {log_bytes} bytes, most held of one member {held} bytes, most windows adopted again in one tick {replayed}, longest adoption lag while a replay went on {replay_lag} ms, most of its log a node held at once {log_held} bytes, most of its log a node read in a run {log_read} bytes, most log reads by one node {reads}, longest time to one member set while a member floods {flood_lag} ms (seed {flood_seed}; {flood_ready} ms counted from the window being ready), runs where a member ran out of its budget {budget_runs}, equivocators said after the heal of a cut-off that outlasted the memory {audited} (longest from the heal {audit_said} ms), audits {audits} (most bytes sent in a run {audit_sent}, taken in {audit_received}), most bytes of block digests of a node {digest_bytes}, messages {messages}",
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
    let (engine, rest) = Runner::take(&rest)?;
    let usage = "usage: oa-node-sim replay <seed> [--bug <name>]... [--drop <i,j,...>] [--engine real --recording <path>]";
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
    let plan = engine.plan_of(seed).without(&dropped);
    print!("{plan}");
    let outcome = engine.run_plan(&plan, bugs)?;
    println!("trace {:016x}", outcome.record.trace);
    println!("{:?}", outcome.stats);
    if let Some((scenario, _)) = &engine.real {
        println!(
            "counted over every node and every replay of check (c): {}",
            scenario.refusals().counts()
        );
    }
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

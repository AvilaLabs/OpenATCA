//! The simulation in the after-land workflow (docs/NODE_NETWORK.md section 11): what the workflow
//! runs is what the requirement says, and the tests it names exist. The workflow itself is run by
//! the host and is not run here.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::path::Path;

fn read(relative: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(relative),
    )
    .unwrap()
}

// REQ: OA-NOD-036
#[test]
fn the_after_land_workflow_runs_the_toy_shards_and_the_real_seeds_from_the_run_number() {
    // Derivation: OA-NOD-036 says four shards of 3,200 toy seeds, real-engine seeds for about
    // twenty minutes (four at a time, 60 seeds each in ten runs of six, because a process grows
    // with every seed; each seed about 20 s; a run that fails or is killed fails the job) and a pinned trace hash on
    // both architectures, every seed from the run number times 100,000, and that a failing seed
    // prints the replay command. The text of the workflow holds each, and the test it names for
    // the pinned plan is in `tests/real_sim.rs` with the hash pinned in its source.
    let workflow = read(".github/workflows/after-land.yml");
    let toy = workflow
        .split("node-sim-toy:")
        .nth(1)
        .unwrap()
        .split("node-sim-real:")
        .next()
        .unwrap();
    assert!(toy.contains("shard: [0, 1, 2, 3]"));
    assert!(toy.contains("github.run_number }} * 100000 + ${{ matrix.shard }} * 3200"));
    assert!(toy.contains("oa-node-sim run \"$first\" 3200"));
    let real = workflow
        .split("node-sim-real:")
        .nth(1)
        .unwrap()
        .split("node-sim-real-trace:")
        .next()
        .unwrap();
    assert!(real.contains("github.run_number }} * 100000"));
    assert!(real.contains("for batch in 0 1 2 3 4 5 6 7 8 9; do"));
    assert!(real.contains("part * 60 + batch * 6 )) 6 --engine real --recording"));
    assert!(real.contains("--recording \"$recording\" || bad=1"));
    assert!(real.contains("exit \"$bad\""));
    assert!(real.contains("wait \"$pid\" || failed=1"));
    assert!(real.contains("for part in 0 1 2 3"));
    assert!(real.contains("MALLOC_MMAP_THRESHOLD_: 65536"));
    assert!(
        real.contains("^FAIL seed"),
        "the failing seed and its replay command are printed"
    );
    let trace = workflow
        .split("node-sim-real-trace:")
        .nth(1)
        .unwrap()
        .split("\n  # ")
        .next()
        .unwrap();
    assert!(trace.contains("ubuntu-26.04, ubuntu-24.04-arm"));
    let pinned = "a_seed_gives_the_same_trace_hash_with_the_real_engine_on_every_run";
    assert!(trace.contains(pinned));
    let source = read("tools/oa-node-check/tests/real_sim.rs");
    assert!(source.contains(&format!("fn {pinned}()")));
    assert!(source.contains("const PINNED_TRACE: u64 = 0x"));
    // The program prints what the workflow greps for.
    let program = read("tools/oa-node-check/src/bin/oa-node-sim.rs");
    assert!(program.contains("println!(\"FAIL seed {seed}\")"));
    assert!(program.contains("println!(\"  replay: {}\""));
}

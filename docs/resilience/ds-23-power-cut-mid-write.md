# DS-23 Power is cut in the middle of a write

**Status:** Partly covered.

## Scenario

Power fails while state, recordings or evidence are being written.

## Why it matters

Torn writes are the usual cause of corrupted state after a power loss.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- On restart, every stored record is either whole and verified or refused; nothing half-written is
  used.
- The session recovers to the last verified state and replays from it.

## Test

Kill the process and, separately, cut power in a virtual machine at random points during writes,
thousands of times.

## Existing coverage

`crash_after_apply_before_ack_replays_from_verified_prefix` and
`checkpointed_apply_before_ack_recovers_and_continues`
(`crates/oa-scope-replay/tests/outage_drill.rs`);
`integrated_runtime_recomputes_retained_prefix_across_process_death`
(`tools/oa-regional-measure/tests/recovery.rs`). Process kill only, not power loss.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

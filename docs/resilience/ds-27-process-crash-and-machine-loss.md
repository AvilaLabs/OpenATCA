# DS-27 A process crashes or a machine is lost

**Status:** Partly covered.

## Scenario

The serving process dies, or its whole machine is lost.

## Why it matters

This is the common case every system plans for; it is here as the baseline for the harder scenarios.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- A replica takes over with no gap on the scope and no lost alert.
- A replacement process replays to a state checked equal to an unbroken run.

## Test

Kill the serving process and machine at random points during a replay of real traffic.

## Existing coverage

`serving_process_loss_promotes_synchronized_scope_replica` and
`visible_tracker_ca_alert_survives_silent_durable_replacement`
(`crates/oa-scope-replay/tests/outage_drill.rs`);
`integrated_runtime_recomputes_retained_prefix_across_process_death`
(`tools/oa-regional-session/tests/recovery.rs`). Synthetic fixture, not real traffic.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

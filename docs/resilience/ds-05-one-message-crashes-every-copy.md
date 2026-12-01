# DS-05 One message crashes the main system and the backup alike

**Status:** Partly covered.

## Scenario

A single input exposes a defect. The backup receives the same input, runs the same code and fails
the same way.

## Why it matters

NATS (UK), 28 August 2023 (LS-007): a flight plan with two waypoints sharing a name stopped flight
plan processing, and the backup failed on the same plan.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- An input that makes processing fail is quarantined before any replica applies it again.
- The quarantine is shown to the controller and counted; every other input continues.
- Replicas never all apply an input that has already failed on one of them.

## Test

Inject inputs that panic or fail a check in each decoder and in route conversion; confirm the first
failure quarantines the input and no replica fails on it.

## Existing coverage

`poison_input_is_quarantined_before_replacement_application`
(`crates/oa-scope-replay/tests/outage_drill.rs`);
`ambiguous_route_is_quarantined_and_following_healthy_item_commits`
(`tools/oa-regional-session/tests/runtime.rs`); 23 parser fuzz targets (`fuzz/`, docs/FUZZING.md).
Not run across replicas of the regional session.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

# DS-08 Database files deleted while synchronising the backup

**Status:** Partly covered.

## Scenario

Staff repairing a mismatch between the live database and its backup delete files, and the system
serving every flight loses its data.

## Why it matters

FAA NOTAM system, 11 January 2023: contract staff deleted files while correcting synchronisation
between the primary and backup databases; all US domestic departures were stopped (FAA statement, 19
January 2023).

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- No maintenance action can change the primary and every backup at once.
- Stored data is checked by digest at load; missing or damaged data is refused and named, never
  served partly.
- The system keeps running on the last verified data and shows its age.

## Test

Delete and damage stored data files of a running session and its backup in each order; confirm
refusal, continued service and recovery.

## Existing coverage

`durable_prefix_recovers_in_fresh_process_and_refuses_damage`
(`crates/oa-scope-replay/tests/outage_drill.rs`); adaptation packages are checksummed
(`tools/oa-adapt`). No test covers primary and backup at once.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

# DS-02 Deleted data fills storage

**Status:** Partly covered.

## Scenario

Data that users delete is never released, and storage fills over days until the system fails.

## Why it matters

East Coast, August 2015 (LS-002): data deleted by controllers stayed in memory until storage filled;
about 492 delays and 476 cancellations.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Every store has a fixed capacity, and a test fills it, empties it and fills it again.
- A store at capacity refuses new entries visibly; it never grows.
- A long run of create and delete cycles ends with the same free capacity it started with.

## Test

Soak test: a simulated week of commands that create and delete every kind of controller entry,
measuring capacity after each day.

## Existing coverage

`a_forgotten_flight_frees_its_place_so_the_table_fills_to_capacity_again`
(`crates/oa-flight-sfdps/src/replay.rs`). No soak run covers controller entries.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

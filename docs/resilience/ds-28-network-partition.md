# DS-28 The network splits between facilities

**Status:** Not run.

## Scenario

Facilities can no longer reach each other, or reach only some, possibly in one direction.

## Why it matters

Partitions are the classic failure of distributed systems and cause split control where authority is
voted.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Each facility keeps working on its own sensors.
- Control authority never moves by vote; it moves only by explicit handoff, so a partition cannot
  produce two controllers for one aircraft.
- On repair, state is compared and differences are reported.

## Test

Partition a multi-facility simulation in every pattern (clean, partial, one-way, flapping).

## Existing coverage

Designed in docs/NODE_NETWORK.md; not built.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

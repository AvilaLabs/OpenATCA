# DS-25 A processor computes wrong

**Status:** Not run.

## Scenario

A memory bit flips, or a processor core computes some instructions wrongly, without any error being
reported.

## Why it matters

Large operators have found processors that compute wrong silently (Hochschild et al., "Cores that
don't count", 2021; Dixit et al., Meta).

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Replicas fed the same inputs compare state each cycle; a replica that differs is isolated within
  seconds.
- The comparison does not trust the replica in use: if the serving machine is the faulty one,
  service moves.

## Test

Inject wrong results into one replica's tracker at random cycles; measure detection time.

## Existing coverage

Designed in docs/NODE_NETWORK.md sections 5 and 6; not built.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

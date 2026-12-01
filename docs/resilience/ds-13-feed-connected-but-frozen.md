# DS-13 A feed stays connected but stops changing

**Status:** Not run.

## Scenario

A feed keeps its connection and keeps sending, but the content is frozen or repeated.

## Why it matters

A frozen feed passes every liveness check that looks only at the connection.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Liveness is judged on content: positions that stop changing while aircraft should move are
  flagged.
- Aircraft carried only by the frozen feed are marked stale.

## Test

Freeze one feed's content while keeping its frame rate, in a replay of real traffic.

## Existing coverage

None found.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

# DS-03 A failed update takes the backup down too

**Status:** Not run.

## Scenario

A software update fails on the main system, the backup fails with it, and recovery is slowed by a
separate network fault.

## Why it matters

Dallas–Fort Worth, 17 September 2025 (LS-003, secondary source): about seven hours on manual
procedures.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- An update runs on one replica first; the others keep the old version until it has run clean for a
  stated period.
- A failed update rolls back on its own to the last good version, checked by digest.
- The backup never receives an update that has not yet run clean.

## Test

Stage a deliberately broken build on one replica of a running session; measure time to rollback and
confirm the other replicas never loaded it.

## Existing coverage

Not built: staged updates are an M6 deliverable in docs/ROADMAP.md.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

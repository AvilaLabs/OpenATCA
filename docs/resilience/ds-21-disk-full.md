# DS-21 The disk fills

**Status:** Not run.

## Scenario

The disk holding recordings and evidence fills, from logs, recordings or another process.

## Why it matters

Storage exhaustion was the failure in 2015 (DS-02).

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Control functions do not depend on writing to disk.
- A failed write is shown and counted; recording resumes when space returns, with the gap recorded.

## Test

Fill the disk during a running session, then free space.

## Existing coverage

None found.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

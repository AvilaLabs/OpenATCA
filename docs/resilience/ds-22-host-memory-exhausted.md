# DS-22 Another process exhausts memory

**Status:** Partly covered.

## Scenario

Another process on the same machine takes all memory, or the operating system kills a process to
recover it.

## Why it matters

Shared hosts are a common source of failures the application never caused.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- The core allocates nothing after start, so it cannot fail for lack of memory mid-run.
- A killed process is replaced and recovers to a verified state (DS-27).

## Test

Run a memory hog beside a running session until the kernel kills a process.

## Existing coverage

No allocation after start in the core (RULESET C; `validation/oa-alloc-check`). Not run with a
competing process.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

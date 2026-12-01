# DS-26 Two machines disagree on the same input

**Status:** Not run.

## Scenario

Two healthy machines with different processors or libraries compute slightly different results from
the same input.

## Why it matters

Floating-point results from platform maths libraries can differ in the last bit between processors
and library versions.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- The core computes bit for bit the same on every supported machine.
- A difference is reported as a fault, never averaged away.

## Test

Run the same recording on x86-64 and ARM machines and compare state digests every cycle.

## Existing coverage

The tracker core is off platform maths; `oa-track` still calls it (RULESET B9). Not run across
machines.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

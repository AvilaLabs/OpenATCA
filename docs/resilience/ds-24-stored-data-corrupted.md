# DS-24 Stored data is corrupted

**Status:** Partly covered.

## Scenario

Bits on disk change: a failing drive, a bad controller, a cosmic ray.

## Why it matters

Silent corruption on storage is measured at scale by every large operator.

## OpenATCA must

Pass criteria R1 to R5 in [README.md](README.md), and:

- Every stored file is checked by digest when read; a mismatch is refused and named.
- The system continues on the last verified copy.

## Test

Flip random bits in stored state, recordings and adaptation, then restart.

## Existing coverage

Adaptation packages and the MSAW chart are checked by SHA-256;
`durable_prefix_recovers_in_fresh_process_and_refuses_damage`. Not run as random corruption.

## Runs

| Date | Commit | Result | Findings |
|---|---|---|---|
| | | Not run | |

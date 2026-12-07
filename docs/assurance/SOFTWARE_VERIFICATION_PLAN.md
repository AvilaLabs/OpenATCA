# Software verification plan

This plan says how OpenATCA's software is verified under RTCA DO-278A, section 11.3:
- **methods:** what each one establishes is in [VERIFICATION](../VERIFICATION.md);
- **level:** the working assurance level is in the [approval plan](PSAA.md), section 3.

## 1. Independence

- **Who approves a change.** The author of a change does not approve it (RULESET V4). A change to
  safety-related code is reviewed by someone who did not write it.
- **Review records.** A review is recorded with:
  - the commit it reviews;
  - the reviewer;
  - its findings;
  - the disposition of each finding.

  Records are kept in the evidence repository.
- **The gap.** OpenATCA has one maintainer. There is no second organization able to verify
  independently, and AL2 needs one.

## 2. Reviews and analyses

| Item | Checked against | How |
|---|---|---|
| Requirements | [Standards](STANDARDS.md) RQ1 to RQ9; consistency with the hazard log | Review. `oa-trace` checks IDs and links mechanically |
| Design | Standards DS1 to DS7; RULESET A to E | Review. The layering and dependency checks run in CI |
| Code | RULESET | Review, plus clippy with warnings as errors, rustfmt, and the allocation, layering and platform-maths checks |
| Integration | Requirements at the product interface | Tests through the regional session and its command line, not only through library calls |
| Data and control coupling | Standards DS2 | Analysis. Not done yet |
| Worst-case timing and memory | RULESET C and G5 | Memory and work are bounded by construction and checked in CI. Timing is measured; no worst-case analysis exists yet |

## 3. Testing

- **Requirements-based.** Every requirement has at least one test or proof. `oa-trace` fails the
  build otherwise.
- **Normal range.** Each test sets an expected answer before it is run (RULESET G6).
- **Robustness.** Every input class is tested when it is out of range, missing, stale or
  contradictory (RULESET V3). Byte-level decoders are also fuzzed.
- **Data runs.** Requirements measured on recorded FAA or USGS data run against that data outside
  CI. A run counts only once its result is recorded.
- **Hold-out data.** Some recorded days are sealed: no development work may read them
  (`crates/oa-sealed`). They are opened only to score a frozen candidate, so a result cannot be
  tuned to them.
- **Environment.** CI runs on Linux x86-64 and AArch64. The operational hardware is not yet chosen,
  so target-environment testing is still to come.

## 4. Verification of the verification

- **Requirements coverage.** `oa-trace` links every requirement to a test, proof or data run, and
  every hazard to its mitigations. It also lists tests that never run.
- **Test strength.** Mutation testing runs on every change to safety-related code.
  - **Before landing:** code that tracks aircraft, decides alerts, judges routes and runways, reads
    inputs or draws the scope. A change lands only with no surviving mutant in its changed lines.
  - **After landing:** the session crate (`oa-regional-session`) and the replay tool
    (`oa-scope-replay`). A survivor there is listed and fixed as its own work, weak tests around
    alerts first. Until then, a weak test in this code can be on `main`. When the session crate is
    split, the parts that handle alerts move to the first group. The input and recordings files
    are already split out (`oa-regional-input`) and are in the first group.
    The NAM message codec and route-refusal catalogue (`oa-nam`) read inputs and are in the first
    group.
  - A test that misses a deliberate break is strengthened, never removed.
- **Structural coverage.** AL2 needs statement and decision coverage of the requirements-based
  tests. It is not measured yet.
  - **Statement coverage:** measured with the compiler's source-based instrumentation on the
    pinned stable toolchain.
  - **Decision coverage:** measured with the branch instrumentation of the pinned nightly
    toolchain. Results that depend on the nightly build are confirmed on the stable build.
  - **Code no test reaches** is resolved as one of:
    - a missing test, which is added;
    - dead code, which is removed (RULESET S6);
    - deactivated code, which is documented with the reason it cannot run;
    - a missing requirement, which is written.
- **The tools that check.** The verification tools have their own requirements and tests
  (RULESET V5). Their tests include planted faults that each tool must catch.

## 5. When verification is repeated

- Every change runs every CI gate on its exact commit before it lands (configuration management
  plan, section 5.1).
- A defect fix adds a test that fails on the code before the fix. The same pattern is then looked
  for elsewhere.
- Proofs re-run on every change through the `Rust assurance` workflow.
- A baseline re-runs everything, including the data runs. The results are kept with it.

## 6. Records

CI evidence expires after 14 days. Each baseline keeps the following under configuration control:
- the results of every gate, proof and data run;
- the hash of each result;
- the toolchain versions.

Until a baseline is tagged, each result is identified only by the commit CI ran on.

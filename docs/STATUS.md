# Status

This page records what OpenATCA does today, how it is checked, and what it does not yet do. Where
this page and another document disagree, this page is authoritative, and the disagreement is a
defect.

## What OpenATCA is

OpenATCA is an early-stage prototype. It is not certified or approved. It must not be connected to
anything that affects the National Airspace System.

The product is an offline regional session. It replays recorded surveillance and flight data
through the tracker, the safety nets and the controller display. Separate recorders capture the
public FAA and ADS-B feeds. There is no live operational loop.

## Assurance basis

The safety-related chain is developed to RTCA DO-278A Assurance Level 2. The chain runs from
surveillance input through the tracker and the safety nets to the alert display, and it includes
the data that configures it. Tools that verify the product are treated as DO-330 tools. The rules
are in [RULESET.md](RULESET.md). The hazards and safety analyses are in the
[program safety plan](safety/PROGRAM_SAFETY_PLAN.md). The [approval plan](assurance/PSAA.md) lists the life-cycle data and the gaps.

An independent audit of the whole repository against this basis began on 30 November 2026. Its
findings are tracked privately until each one is fixed. The limits below are those it has
confirmed.

## Capabilities and limits

| Function | Implemented in | Current limits |
|---|---|---|
| Airspace model | `oa-airspace`, built by `oa-adapt` from FAA NASR and CIFP | The snapshot's AIRAC cycle is not checked against the session date. |
| Surveillance input | `oa-adsb`, `oa-feed`, regional-session recordings | ADS-B by default; radar plots (CAT048) are taken when a session is started with `--radar-fusion`. Refused and lost input is counted and published; aircraft the tracker loses degrade the nets for that frame. |
| Tracking | `oa-track-core`, `oa-track` | Radar fusion runs in a session started with `--radar-fusion` and is off by default. Every ADS-B aircraft with a valid position is tracked at its own reported accuracy. One that fails the 14 CFR 91.227 bar is flagged low quality and counted. Aircraft without barometric altitude are tracked with altitude unknown. A session holds 12,288 tracks by default (it reserves about 121 MiB, which the console writes at start); the console has no option for a smaller profile. |
| Flight data | `oa-flight`, `oa-flight-sfdps` | Plans attach only on an exact address and callsign match with one claimant. A plan held back as ambiguous, unmatched or refused is marked `FP?` on the target. |
| Conflict alert | `oa-ca` | A session from an issued adaptation package runs on its verified facility preset and refuses to start without one. Snapshot and synthetic sessions run on development settings and show DEVELOPMENT SETTINGS. The preset carries the separation volumes and the limits on operator suppressions and area inhibits; the look-ahead and hysteresis are session values. A suppressed or inhibited conflict is still detected and recorded. No facility preset has yet been issued from FAA values. |
| Minimum safe altitude warning | `oa-msaw`, regional MSAW provider | Floors come from terrain and obstacles. A minimum IFR altitude chart can be loaded; a track below it is counted and listed, not alerted. Approach corridors are entered by hand, and there are no departure or runway corridors. |
| Other safety nets | `oa-safety` | Area proximity warning and approach path monitoring are not implemented. The regional session runs the final monitor (`oa-runway`) only when its issued package carries final-monitor data. |
| Controller display | `oa-display`, `oa-scope-replay` | |
| Developer library | [`openatca-core`](../crates/openatca-core/README.md) | Experimental offline ADS-B replay API. |

Some crates decode feeds that the live product does not use: IWXXM, STDDS, GRIB2, JPEG 2000 and
ASTERIX. NOTAM, TFMS and TBFM feed only the offline replay. They are libraries, not product
capabilities.

## How the code is checked

| Check | Scope | Limits |
|---|---|---|
| Tests | Unit, integration and real-data tests, run in CI on x86-64 and aarch64 Linux | Real-data tests are data runs: ignored in CI, run against the data on request, and failing if it is absent ([DATA.md](../DATA.md)). `oa-trace` counts them apart from CI tests. |
| Traceability | `oa-trace` fails the build if a requirement in the register ([REQUIREMENTS.md](../REQUIREMENTS.md) indexes its area files) has no linked test or proof | It shows that a test exists, not that it is sufficient. |
| Bounded proofs | Kani harnesses registered in `tools/rust_proofs.json`, run in CI ([Verification](VERIFICATION.md)) | Each result holds for its stated bounds and assumptions. |
| Mutation testing | `cargo mutants` on changed safety sources, in CI | A surviving mutant fails the job unless it is reviewed as equivalent. The session crate and the replay tool are tested after landing and never fail it. |
| Fuzzing | libFuzzer targets over the byte-level decoders ([FUZZING.md](FUZZING.md)) | Most targets have run for hours, not weeks. |
| Allocation checks | A counting allocator over named tracker routes | Not every hot path is covered. |
| Determinism | Tracker replay output is compared bit for bit between x86-64 and aarch64 in CI; a node's checkpoints over the committed five-minute ZAU excerpt are compared byte for byte between the two and with a committed digest (docs/NODE_NETWORK.md section 6b) | No other platform is tested. The excerpt is ADS-B surveillance only. |

## Ruleset gaps

These are the rules in [RULESET.md](RULESET.md) that the code does not yet meet.

| Rule | Gap |
|---|---|
| S1 An unknown is never made to look safe | The audit has found such substitutions in the tracker, MSAW and the input path, and is fixing them. |
| S2 No aircraft or alert is removed silently | Ingest and tracker losses are published. The remaining exclusion counts are still being checked. |
| S3 Doubt travels with the data | Some flags do not reach the safety nets or the display. |
| S4 Worse input never hides an aircraft or an alert | The end-to-end test is not yet built. |
| S5 Safety parameters are never invented | The conflict-alert preset does not carry the look-ahead or hysteresis. No facility preset from FAA values exists. |
| S6 Product code is reached by the product | Some product crates hold code with no product caller. |
| S7 Every dataset is current | AIRAC and MVA currency are not checked. |
| S8 A partial input is not presented as complete | Airspace builds and METAR loads accept refused records without publishing them. |
| V3 Decision coverage | Measured after every landing for conflict alert, terrain alert, net state, SHA-256 and 28 files of the display core: 240 regions the tests do not reach, each with a written reason (`docs/verification/coverage/`). Five files of the display core, the tracker and `oa-sha256-ni` are not reviewed yet. |
| A8 Content verified on load | A bare airspace snapshot is not verified against a hash. |
| B6 Bit-for-bit replay | The regional session's frame index includes wall-clock timings. |
| C7 Bounded work | Not uniform. The XML parser has a quadratic case. |
| E7 Ambiguity shown on the target | A plan held back as doubtful shows `FP?`, and with radar fusion on a track that may be two aircraft shows `2AC?`. Other ambiguity is counted and not shown. |

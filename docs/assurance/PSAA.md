# Plan for Software Aspects of Approval

This is the approval plan OpenATCA proposes under RTCA DO-278A, section 11.1. It says how the
software is developed and verified, which life-cycle data exists, and what is still missing. It is
not an approval and claims none.

Under FAA SRM guidance for system acquisitions, the applicant for software approval is the FAA
program office acquiring the system, and the approval authority is the ATO Chief Safety Engineer.
No program office has adopted OpenATCA. This plan is written so that one can, by taking it over
and amending it.

## 1. System overview

OpenATCA is air traffic control automation for en route and terminal facilities. It is intended to
do the work of ERAM and STARS:
- take surveillance input and track aircraft;
- correlate tracks with flight plans;
- run the safety nets, conflict alert and MSAW;
- present traffic and alerts to the controller.

The safety-related chain runs from surveillance input through tracking, flight-data correlation,
conflict alert and MSAW to the alert display. It includes the data that configures the chain:
adaptation, terrain, obstacles, pressure settings and safety-net parameters
([RULESET](../RULESET.md) V1).

The system is not in operational use. It runs on recorded and synthetic traffic.
[STATUS](../STATUS.md) lists what each function does today and its limits.

## 2. Software overview

- **Language and build.** Rust, pinned to 1.89.0. The shipped workspace uses no third-party
  crates (RULESET F1, F6). Its outside software is the operating system, firmware and the Rust
  standard library.
- **Structure.** A pure, deterministic core that does no I/O, and shells that do the I/O
  (RULESET B). Memory and work are bounded, and the real-time core paths do not allocate after
  start (RULESET C).
- **Determinism.** Tracker output is bit-identical on x86-64 and AArch64.
- **Requirements.** 1,559 requirements in [REQUIREMENTS.md](../../REQUIREMENTS.md), each linked to
  at least one test or proof.
- **Hazards.** 21 hazards in the [hazard log](../safety/hazard-log.json), each naming the
  requirements that mitigate it.

## 3. Assurance levels

OpenATCA works to these levels (RULESET V1):
- **AL2** for the safety-related chain;
- **AL3** for other product code.

**These are working levels, not assigned ones.** Under the SRM process a level follows from the
severity of the hazards the software can cause or contribute to. It is assigned through the
operational, comparative and preliminary safety assessments. None of these has been done for
OpenATCA. The hazard log carries candidate severity classes only. Its status is
`DRAFT_NOT_ASSESSED`.

AL2 was chosen as the highest level that is plausible for a safety net whose failure removes a
defence. If the FAA's assessment assigns AL1 to any function, that function needs MC/DC structural
coverage. No Rust toolchain offers MC/DC today (section 7.4).

## 4. Life cycle

The processes run continuously, not in phases. Each change goes through all of them before it
reaches `main`.

| Process | Defined in | Status |
|---|---|---|
| Planning | This plan; [development plan](SOFTWARE_DEVELOPMENT_PLAN.md); [verification plan](SOFTWARE_VERIFICATION_PLAN.md); [configuration management plan](../CONFIGURATION_MANAGEMENT_PLAN.md); [quality assurance plan](SOFTWARE_QUALITY_ASSURANCE_PLAN.md) | Exists, except as noted in section 6 |
| Standards | [Requirements and design standards](STANDARDS.md); code standard in [RULESET](../RULESET.md) | Exists |
| Requirements | [REQUIREMENTS.md](../../REQUIREMENTS.md) and `docs/requirements/` | Exists. Not yet split into high and low level (section 6) |
| Design | Design documents in `docs/`, `docs/design/` and [INTERFACES](../INTERFACES.md) | Partial |
| Code and integration | The workspace | Exists |
| Verification | [VERIFICATION](../VERIFICATION.md) and the verification plan | Exists. Decision coverage not yet measured |
| Configuration management | [Configuration management plan](../CONFIGURATION_MANAGEMENT_PLAN.md) | Exists. No baseline tagged yet |
| Quality assurance | Quality assurance plan | Exists. No independent QA function yet |
| Approval liaison | This plan | No applicant yet |

**Transition criteria.** A change lands on `main` only when both CI workflows have passed on its
exact commit (configuration management plan, section 5.1). That one gate is the transition from
development to the controlled baseline.

## 5. Life-cycle data

| DO-278A item | Where | Status |
|---|---|---|
| 11.1 Plan for software aspects of approval | This document | Draft |
| 11.2 Software development plan | [SOFTWARE_DEVELOPMENT_PLAN.md](SOFTWARE_DEVELOPMENT_PLAN.md) | Draft |
| 11.3 Software verification plan | [SOFTWARE_VERIFICATION_PLAN.md](SOFTWARE_VERIFICATION_PLAN.md) | Draft |
| 11.4 Software configuration management plan | [CONFIGURATION_MANAGEMENT_PLAN.md](../CONFIGURATION_MANAGEMENT_PLAN.md) | Exists |
| 11.5 Software quality assurance plan | [SOFTWARE_QUALITY_ASSURANCE_PLAN.md](SOFTWARE_QUALITY_ASSURANCE_PLAN.md) | Draft |
| 11.6, 11.7 Requirements and design standards | [STANDARDS.md](STANDARDS.md) | Draft |
| 11.8 Code standard | [RULESET.md](../RULESET.md) | Exists |
| 11.9 Software requirements data | [REQUIREMENTS.md](../../REQUIREMENTS.md) | Exists, single level |
| 11.10 Design description | Design documents | Partial |
| 11.11 Source code | The workspace | Exists |
| 11.12 Executable object code | Built reproducibly from a tagged baseline | No baseline yet |
| 11.13, 11.14 Verification cases, procedures and results | Tests, proof harnesses, CI records | Exists. CI records expire after 14 days |
| 11.15 Life-cycle environment configuration index | Toolchain pins in CI and `tools/rust_proofs.json` | Partial |
| 11.16 Software configuration index | Version description document (`tools/generate_vdd.py`) | Generator exists. None issued |
| 11.17 Problem reports | Audit findings, held privately until fixed | Not yet in a controlled numbered form |
| 11.18 Configuration management records | Git history and CI records | Partial |
| 11.19 Quality assurance records | None | Missing |
| 11.20 Software accomplishment summary | None | Written last |

## 6. What is missing

These are the gaps between this plan and what an AL2 approval needs. Each one is either open work or
something only an applicant can supply.

1. **Safety assessment and assigned levels.** These need the FAA's SRM process.
2. **Decision coverage** (RULESET V3). It is not yet measured. See section 7.4.
3. **Independent verification and QA.** OpenATCA has one maintainer. Reviews are done by reviewers
   who did not write the change, but there is no second organization and no QA function independent
   of development. The quality assurance plan says what that function must be.
4. **Requirement levels and trace depth.** The register is one level, traced to tests and proofs.
   It does not yet separate high-level from low-level requirements, flag derived requirements or
   link requirements to code. The [standards](STANDARDS.md) define how it will.
5. **Tool qualification decisions.** Section 7.1.
6. **Retained records.** CI evidence expires after 14 days. Baselines, their configuration index
   and their verification results must be kept under configuration control.
7. **Numbered problem reports.**
8. **Data and control coupling analysis, deactivated-code analysis, and a worst-case timing
   argument.** Memory and work bounds are checked mechanically; these three are not yet documented.

## 7. Additional considerations

### 7.1 Tools

A tool needs qualification under DO-330 when it eliminates, reduces or automates a DO-278A process
and its output is not verified.

- **Compiler.** `rustc` is not qualified for DO-278A or DO-178C. Its output is verified instead:
  - requirements-based tests run on the executable that ships;
  - tracker output is checked bit-identical across two architectures.

  Qualified Rust toolchains exist for automotive, industrial and medical standards, but none for
  aviation. They can supply supporting evidence only.
- **Verification tools** are DO-330 Criterion 3 tools (RULESET V5):
  - `oa-trace`;
  - the proof runner;
  - the allocation checker;
  - the CI gates;
  - the mutation gate.

  Each has its own tests, including planted-fault tests that must fail.
- **Missing:** an inventory that classifies every tool and records, for each, whether it is credited
  and what verifies its output.

### 7.2 Formal methods

Kani bounded proofs, a Creusot proof and TLA+ models are used. Their bounds, stubs and assumptions
are recorded in [VERIFICATION](../VERIFICATION.md).

They are additional evidence today. No test is removed on the strength of a proof. Claiming
verification credit for a proof would need a DO-333 mapping and a soundness argument for each tool.

### 7.3 Software from outside the project

- **No third-party code.** The shipped software contains none. The approved cryptography policy
  ([CRYPTOGRAPHY_POLICY_DRAFT](../security/CRYPTOGRAPHY_POLICY_DRAFT.md)) admits one exception,
  not yet built: a FIPS 140-3 validated module (AWS-LC) for node-to-node links. Under RULESET F6 it
  will run only in a separate gateway process, outside the safety functions.
- **The operating system, firmware and the Rust standard library** are treated as commercial
  off-the-shelf software. The safety functions must detect and contain their faults. That
  analysis belongs to the subsystem hazard analysis.
- **The fuzzing workspace** uses third-party crates. It is test tooling and never ships.

### 7.4 Structural coverage on Rust

Stable `rustc` measures line and region coverage. Branch coverage exists only on the nightly
compiler. MC/DC was removed from the compiler in 2025, and its return is planned as an unstable
feature.

At AL2 the plan is:
1. measure what stable tooling can measure on the requirements-based tests;
2. close decision coverage either with nightly branch coverage, re-run against the pinned stable
   build, or with an alternative method agreed with the approval authority.

### 7.5 Adaptation data

Adaptation data is part of the chain and is verified like code:
- it is loaded only after its hash is checked (RULESET A8);
- it is checked against its source.

A bare airspace snapshot is not yet verified against a hash ([STATUS](../STATUS.md)).

### 7.6 Open development

The source, requirements, tests, proofs and this plan are public. Anyone can rebuild the software
and re-run the verification. This does not replace independent verification (section 6, item 3).
It does let an applicant's reviewers check any claim directly.

## 8. Reviews

The FAA's guidance expects four reviews: planning, development, verification and final approval.
They need an applicant. Until one exists, the plans in section 4 are kept current, so that a
planning review can start from them.

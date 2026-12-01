# Software development plan

This plan says how OpenATCA's software is developed, under RTCA DO-278A, section 11.2.

## 1. Standards

- Requirements and design follow the [standards](STANDARDS.md).
- Code follows [RULESET](../RULESET.md).

## 2. Life cycle

Development is continuous. Each change goes through these steps in order and lands on `main` alone.

1. **Requirement.** New behaviour starts as a requirement in the register, or as a change to one.
   The change is written to the standards before the code is written.
2. **Design.** If the change alters a crate's inputs, outputs, state, bounds or failure behaviour,
   the design description is updated in the same change.
3. **Code and tests.** Each requirement gets a test or proof tagged with its ID.
4. **Verification.** The change is verified under the [verification plan](SOFTWARE_VERIFICATION_PLAN.md).
5. **Landing.** The change lands under the
   [configuration management plan](../CONFIGURATION_MANAGEMENT_PLAN.md), section 5.1.

A defect reverses the order:
1. a test is written that fails on the defect;
2. the requirement is corrected if it was wrong;
3. then the code is fixed.

## 3. Structure

- **Workspace.** One Cargo workspace. Each crate has one purpose and one assurance level
  (standards DS5).
- **Core and shell.** A pure core that does no I/O, and shells that do (RULESET B). The real-time
  core paths have fixed capacities and do not allocate after start (RULESET C).
- **Dependencies.**
  - Within the workspace, dependencies form a layered graph with no cycles, and a core never
    depends on a shell (RULESET F1a).
  - No third-party crate is used (RULESET F1, F6).

## 4. Environment

| Item | Version | Fixed in |
|---|---|---|
| Rust compiler, clippy, rustfmt | 1.89.0 | CI workflows |
| Kani | 0.68.0 | `.github/workflows/rust-proofs.yml`, `tools/rust_proofs.json` |
| Nightly compiler for proof and coverage tools | nightly-2026-08-21 | CI workflows |
| Python, for the checking tools | Standard library only | `tools/` |
| CI | GitHub Actions, Linux x86-64 and AArch64 | `.github/workflows/` |

- The lock file is committed, and builds run with `--locked`.
- Changing a pin is a recorded change (configuration management plan, section 5.2).

The operational target hardware is not yet chosen.

## 5. Data

Input datasets are identified by source and SHA-256 in [DATA.md](../../DATA.md). Adaptation data is
loaded only after its hash is checked (RULESET A8).

FAA operational data is never published. The public repository carries aggregate results only.

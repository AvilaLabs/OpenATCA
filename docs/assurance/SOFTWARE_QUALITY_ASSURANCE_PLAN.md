# Software quality assurance plan

This plan says how OpenATCA checks that its own plans are followed, under RTCA DO-278A, section
11.5. Verification asks whether the software is right. Quality assurance asks whether the process
that produced it was followed.

## 1. The function

- **What it is.** Quality assurance is a role separate from development. Whoever does it has the
  authority to stop a release that does not conform.
- **The gap.** OpenATCA has one maintainer, so no independent quality assurance function exists
  today. Until one does, the checks below are done and recorded, but they are not independent. An
  applicant must supply or name the function.

## 2. What it checks

| Check | Against | When |
|---|---|---|
| Each change landed through the gate | [Configuration management plan](../CONFIGURATION_MANAGEMENT_PLAN.md), section 5.1: both workflows green on the exact commit, then a fast-forward of `main` | Every landing |
| The commit identity is the maintainer's | Configuration management plan, section 5.1 | Every landing |
| A safety-related change has a review record | [Verification plan](SOFTWARE_VERIFICATION_PLAN.md), section 1 | Every landing |
| Nothing protected changed without a record | Configuration management plan, section 5.2 | Every landing |
| Practice matches the plans | All plans | Periodic audit, and before each baseline |
| A baseline is complete | [Approval plan](PSAA.md), section 5 | Conformity review at each baseline |

## 3. Escapes

An escape is a defect that got past the gates. For each one, a record gives:
- what it was;
- which gate should have caught it, and why that gate did not;
- whether the same class of defect exists elsewhere;
- what was changed so the gate catches it next time.

A process that lets the same class through twice is itself a finding.

## 4. Records

Audit and conformity records are kept in the evidence repository. Each record gives:
- what was checked, and against which plan;
- the result;
- any findings, with their disposition.

They are named by date and by the commit or baseline they cover.

# Requirements and design standards

These are the standards for requirements and design under RTCA DO-278A, sections 11.6 and 11.7. The
code standard is [RULESET](../RULESET.md). The severity words are RULESET's: a **MUST** is
inviolable, and a **DEFAULT** holds unless the exception is recorded with its reason.

A rule not yet met by the existing requirements or design is listed under "Where this stands" at
the end. New and changed text meets every rule.

## Requirements

- **RQ1 MUST. One behaviour, testable.**
  - A requirement states one behaviour and the condition under which a test or proof passes.
  - Quantities carry units and tolerances.
- **RQ2 MUST. What, not how.**
  - A requirement says what the software does, not how it is built.
  - It does not record implementation history, module moves or what a test prints.
  - Design belongs in the design description, and the sizing of a bound belongs at the constant
    that sets it.
- **RQ3 DEFAULT. Short.** At most three sentences and 400 characters. A longer one is split, or
  its design detail is moved out under RQ2.
- **RQ4 MUST. Stable identity.**
  - Each requirement has an ID of the form `OA-<area>-<number>`.
  - IDs are never reused. A retired ID is listed in `docs/requirements/RETIRED.txt`.
- **RQ5 MUST. Level and parent.**
  - **High-level:** behaviour observable at a product interface, such as the display, an output
    record, a published count or a refusal.
  - **Low-level:** behaviour of a component that a high-level requirement relies on. It names its
    parent.
  - **Derived:** a requirement with no parent, such as a capacity or a refusal that the design
    introduces. It is marked derived and given to the safety process, which decides whether it
    affects a hazard.
- **RQ6 MUST. Abnormal input is specified.** For each input it handles, a requirement says what
  happens when the input is missing, stale, out of range or contradictory. The answer never makes
  an unknown look safe (RULESET S1).
- **RQ7 MUST. Safety requirements name their hazard.** A requirement that mitigates a hazard is
  listed against it in the [hazard log](../safety/hazard-log.json).
- **RQ8 MUST. Measured claims name their data.**
  - A requirement whose pass condition is measured on recorded data names the dataset and its
    hash.
  - It is a data-run requirement under [VERIFICATION](../VERIFICATION.md).
- **RQ9 DEFAULT. Plain words.**
  - Use the present tense: "is refused", not "shall be refused".
  - Use one term for one thing across the register.
  - Write each abbreviation out at its first use in a file.

## Design

- **DS1 MUST. Every product crate has a design description.** Its `README.md` or a page in
  `docs/design/` states:
  - its purpose;
  - its inputs and outputs, with their types;
  - the state it owns;
  - its bounds: capacities, and work per call;
  - what it refuses, and where it counts the refusal;
  - the requirements it carries.
- **DS2 MUST. Data and control coupling is stated for real-time paths.**
  - For each cycle, the design lists who writes each piece of shared state, and in what order it
    is read.
  - This table is the basis of the coupling analysis.
- **DS3 MUST. Every outside interface is in [INTERFACES](../INTERFACES.md).** Each entry gives the
  format, the version and the owner.
- **DS4 MUST. Every real-time path states its deadline**, and the measurement of its worst case
  (RULESET G5).
- **DS5 MUST. Each crate has one assurance level.**
  - Code at a lower level is kept out of a crate on the safety-related chain.
  - A crate that mixes levels is held to the higher one.
- **DS6 DEFAULT. A decision with alternatives is recorded.** Its design note says:
  - what was chosen;
  - what else was considered;
  - why it was chosen.
- **DS7 MUST. A design description describes what is.** History belongs in version control
  (RULESET H6).

## Where this stands

| Rule | State of the existing material |
|---|---|
| RQ2, RQ3 | 313 of 1,559 requirements are over 400 characters, and 61 are over 800. Many carry design notes or test output. They are being rewritten. |
| RQ5 | Not yet applied. The register is one level, and no requirement names a parent or is marked derived. |
| RQ8 | Applied to data runs. Not yet checked for every measured claim. |
| DS1 | 33 of 67 crates and tools have a `README.md`. Whether each one covers every DS1 item is not yet checked. |
| DS2 | No coupling table exists yet. |
| DS5 | Crate levels are not yet recorded. |

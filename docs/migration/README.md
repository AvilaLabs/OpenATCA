# Migration documents

- [`TRANSITION_PROCEDURE.md`](TRANSITION_PROCEDURE.md): how a facility would move from the legacy
  system to OpenATCA.
- `H2_NONINFERIORITY_V1.json` to `V3.json`: preregistered development comparison protocols. They
  are kept unchanged as the record of what was specified before the runs. The comparators that
  ran them (`M4-H2-G3-OCCUPANCY-TRANSFER-*`, `M4-H2-SFDPS-PUBLISHED-STATE-V1`,
  `M4-H2-AMENDMENT-PROPAGATION-V1`) were removed on 2026-12-01 because no product binary ran them.
  The event comparator they built on remains in `crates/oa-migration-shadow`.

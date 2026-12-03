# oa-sector-plan

The pure core of combining and splitting sectors (tracker row w4-18). It is a core crate
(`no_std`, no `unsafe`, no float, no clock, no I/O, no allocation after construction), classes B1
and B7 of `docs/RULESET.md`. A library only: nothing calls it yet, and it holds no flight, writes
no audit log and never touches a handoff.

- `SectorPlan` holds a fixed set of basic sectors, a fixed set of positions and one configuration
  that gives every sector to exactly one position (a position may hold none). Sectors and
  positions are registered, then `configure` sets the first configuration and closes the tables.
  Identifiers are eight bytes, as in `oa-flight`'s owner field; all zero is not accepted.
- `change` takes a target, the expected version (compare and set), a principal, a time and the
  flights the caller knows. It either refuses by name and changes nothing, or writes the plan
  into the caller's slice, installs the target, adds one to the version and returns the plan
  length and an `AuditRecord` (versions, principal, time, sectors moved, counts). The caller
  applies the plan and writes the record.
- Per flight: no owner stays without one. An owner that held the flight's sector and no longer
  does is listed as a transfer to the new holder (`SectorMoved`). An owner that did not hold the
  sector is left alone. An open handoff is never changed; it is listed `Retained` or
  `NeedsAction` with a reason (`NeedsAction` when the receiver holds no sector after the change,
  or the sector moved to a position other than the receiver).
- The plan lists transfers, then handoffs, each ascending by flight handle, so it does not depend
  on the order of flights, sectors, positions or target lines.
- Undo is an ordinary change to `previous_assignment_at`'s configuration at the current version.
  No transfer is remembered; flights move by where their sector is at that moment.
- Every refusal is a named `Refusal` variant with its own saturating count in `Counts`. A refused
  call changes nothing but its count and writes nothing to the output slice.

Limits (our own, not FAA values): `MAX_SECTORS` 128, `MAX_POSITIONS` 128, `MAX_FLIGHTS` 4096 per
change.

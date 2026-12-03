# oa-hold

The pure core of the table of holds and the list a controller needs from it. It is a core crate
(`no_std`, no `unsafe`, no float, no clock, no I/O, no allocation), classes B1 and B7 of
`docs/RULESET.md`. A library only: nothing calls it yet. It sends nothing and decides no
clearance; it records what the controller entered and says what is due.

- `HoldTable` holds at most `MAX_HOLDS` (1024, our own limit) holds, one per flight, each with a
  version, which is a number from one counter in the table: every accepted enter, amend,
  `revise_efc` and `withdraw_efc` takes the next number, and a number is never given twice. A late
  caller holding the version of a cancelled hold is refused on a new hold of the same flight.
  Cancel takes no number. At `u64::MAX` the four writes are refused as `VersionExhausted`; cancel
  still works. `same_state` compares the counter. A hold is the fix, the inbound course (1 to 360), the turn, the leg (time or distance,
  not zero), an altitude if one was stated, and an EFC if one was given.
- No time limit, leg time or altitude band of any order is written in the crate. `Config` gives
  the two limits it needs (`efc_warn_ns`, `max_efc_ahead_ns`), has no defaults, and is checked by
  `HoldTable::new`: zero, negative, or over `MAX_CONFIG_NS` (our own sanity bound) is refused by
  name.
- `enter`, `amend`, `revise_efc`, `withdraw_efc` and `cancel` take a principal and a time and
  return an `AuditRecord`, or refuse by name and change nothing but that reason's count. Changes
  to an existing hold name the version the caller believes is current. A second enter for a
  flight is refused. `entered_*` are set by `enter` only; `changed_*` follow every accepted write. An amendment that keeps the stored EFC is not checked against the time, so a passed hold can be amended; a changed EFC is checked as in enter. An amendment that would drop a stated EFC is refused; `withdraw_efc` is the
  explicit way.
- `due_list` writes every hold once, in the order passed (longest first), due, no EFC (earliest
  entered first), ahead. `stack` writes the holds at one fix by ascending altitude, with a flag
  where two share an altitude. A slice that is too short is refused and nothing is written.

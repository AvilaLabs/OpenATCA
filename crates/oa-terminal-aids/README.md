# oa-terminal-aids

The geometry core of three terminal aids (tracker row w4-14, first slice). It is a core crate
(`no_std`, no `unsafe`, no I/O, standard library only apart from `oa-math` and `oa-ca`, the latter for conflict alert's solver and constants), classes B1 and B7 of
`docs/RULESET.md`. The caller passes plain values in; this crate reads nothing. No product binary
runs it.

- `crda` gives the converging-runway ghost: for an aircraft inside its own approach region, the
  point on the other approach at the same distance to its reference point, plus a tie or stagger
  offset, and at the same signed lateral offset. Outside the region the result is no ghost; a
  value that is not finite or is out of range is one of 12 named refusals, never no ghost.
- `in_trail` gives, for up to 16 aircraft on one final, each follower's leader (the next aircraft
  ahead by distance to the threshold, ties by a caller-supplied key), the gap, and whether the
  pair is below its caller-supplied required separation now or will be within a caller-supplied
  time at the current closure rate. More aircraft than the capacity is a counted refusal.

- `mci` is the Mode C intruder alert: a pair alert between a controlled track (a flight plan and a code that
  is not VFR) and an untracked Mode C target (no plan, or a VFR code, and an altitude above the caller's base).
  The pair is predicted with conflict alert's own solver (`oa_ca::solve::predict`) against caller-supplied
  horizontal and vertical limits and look-ahead, and every target not judged is counted by reason. The FAA
  gives no public numbers for it, so there are no defaults (OA-DSP-134).

The region sizes, limits and offsets are the caller's. There is no wake-separation table, no
look-ahead constant and no display symbol here: those values need public sources and come later.
The input range limits in the modules are our own choices, not FAA values.

# oa-terminal-aids

The geometry core of two terminal aids (tracker row w4-14, first slice). It is a core crate
(`no_std`, no `unsafe`, no I/O, standard library only apart from `oa-math`), classes B1 and B7 of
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

The region sizes, limits and offsets are the caller's. There is no wake-separation table, no
look-ahead constant and no display symbol here: those values need public sources and come later.
The input range limits in the modules are our own choices, not FAA values.

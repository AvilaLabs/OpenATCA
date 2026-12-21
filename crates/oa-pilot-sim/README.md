# oa-pilot-sim

The simulated pilot of the web demo (OA-DEMO-008) and of the session's training mode (OA-TRN-002; the package is a
product package since that row, so the session may link it). A core crate (`no_std`, no `unsafe`, no allocation, no clock, no
I/O), classes B1 and B7 of `docs/RULESET.md`. The demo engine (`oa-demo-engine`) takes an aircraft off its recording
when the controller clears it and flies it with a `Pilot`, one 1 s step at a time.

- `Clearance` is a heading, a speed, an assigned altitude or `RESUME`. `Pilot::clear` takes it at the time of the entry
  and refuses an altitude outside the sector, a heading outside 0 to 359, a speed of zero or a fifth waiting clearance.
  The pilot acts on it 5 s later and answers with a `Readback`, for example `DAL530 DESCENDING 11000`, and
  `DAL530 LEVEL 11000` when the aircraft is on its altitude.
- The pilot never refuses what it was given and never passes an assigned altitude. A speed outside 160 kt to 340 kt
  (250 kt below 10,000 ft) is flown at the nearest limit and the readback says `MINIMUM` or `MAXIMUM`.
- `PARAMETERS` lists every number of the model with its source or the words "demo assumption". Most are assumptions
  (the climb, descent and speed-change rates, the 25 degree bank, the delay and the capture); the 3 degrees per second
  turn limit is the standard-rate turn and the 250 kt limit is 14 CFR 91.117(a).
- The model is not a type-specific performance model: no wind, no indicated or Mach speed, one set of numbers.
- The arithmetic is `+ - * /` on floating point values and the geodesic of `oa-geo`; the same clearances give the same
  fixes on every host, so a session replays from its input log.

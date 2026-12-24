# oa-ca

Conflict alert: the first of the M5 safety nets (`docs/M5_DESIGN.md` §2). A core crate (`no_std`,
no `unsafe`), class B1 and B7 of `RULESET.md`.

## Use

Create the state once with `ca_new(&CaConfig)`. Each cycle, pass the tracker's live tracks to
`ca_cycle`. It appends finished alerts to an `AlertLog` (open alerts are read with `ca_open`) and altitude losses to an
`EventLog`, and it publishes the net's state to the `oa-safety` table. If the cycle's input is
refused, call `ca_publish_refused` so the table shows the net as unavailable rather than stale.
Call `ca_finish` at the end to close the alerts still open.

Nothing has a default. The look-ahead, the minima of every volume, the hysteresis, the
capacities and the budgets all come from the caller in a `CaConfig`, and `ca_check` refuses a
configuration with a value out of range, naming the value. The one constant is `COAST_V_ALLOWANCE_FT` (100 ft), this
crate's own widening of the vertical minimum for a poor track. No ERAM, STARS or 7110.65 value is
in the crate; the tests use made-up values.

## How a cycle works

1. **Candidates.** A grid of horizontal cells finds every pair that could come within the
   largest minimum in the look-ahead, given each track's speed and 95 % radius up to
   `r95_cap_m`. The pair test may pass pairs that cannot conflict. Its search is bounded by those
   held radii, not by any larger original radius.
2. **Exact test.** Each candidate is predicted in a straight line. The horizontal loss interval
   is the solution of a quadratic, the vertical one of a linear inequality, both with strict
   edges and exact handling of zero relative speed (`solve`). A pair is in conflict when the
   two intervals overlap inside the look-ahead.
3. **Minima.** A volume gives the minima of a place, with a required default volume for a place
   outside every listed one. A pair has three: where each aircraft is, by its own position and
   altitude, and the midpoint at the mean altitude. Its horizontal minimum is the largest of the three, and
   so, by itself, is its vertical one (OA-CA-008). Where the pair will be at places with larger ones,
   it is judged by those there (OA-CA-070, `ahead`). A poor track widens them: both 95 % radii are added to the
   horizontal minimum, and `COAST_V_ALLOWANCE_FT` to the vertical for each coasting or uncertain
   track. A pair with an altitude unknown on either track is tested horizontally only and
   carries `AF_ALT_UNKNOWN`.
4. **Alerts.** One `Alert` per pair, from its first cycle in conflict to its last, held open for
   the hysteresis.
5. **State.** The net publishes `running` when every candidate was evaluated, `degraded` with
   the count when a budget ran out or input was missing, and `unavailable` when the cycle was
   refused.

## Area inhibits

`ca_cycle_with_inhibits` takes the facility's table of inhibits. An area hides the alert of a pair only
while it holds both aircraft and the midpoint, now and at the predicted start of the loss. When a coasting or uncertain
track adds to the vertical limit it must hold the start of the loss predicted with less of that too. An alert
it has hidden and let go is shown at once and hidden again only after `AREA_REHIDE_S` (60 s) without
a break (OA-CA-035).

## Where to start the upper volume

FAA JO 7110.65BB para 4-5-1 gives 1,000 ft up to and including FL 410 and 2,000 ft above it. The crate
holds no level of its own: a preset lists a volume with the 2,000 ft. Start it at 41,300 ft. That is
where EUROCONTROL's guidelines for STCA (Part III, 3.2) set the level, "to allow some tolerance for
normal mode C fluctuation"; from 41,001 ft an aircraft level at FL 410 that reads a little high is
judged at 2,000 ft from one at FL 400. The cost is that an aircraft truly between 41,001 and 41,299 ft is
judged at 1,000 ft.

A session with no preset has no such volume: it is judged at the development settings, and the
conflict probe at 1,000 ft, above FL 410 too.

The conflict probe (`probe`) takes its vertical minimum from the same volumes for each segment of its
prediction, at least 1,000 ft, and its horizontal one, 5 NM, from none (`probe_minima`).

## Facility preset

`ca_preset_parse` reads a facility's conflict-alert preset (`preset.rs`). It is text, one field per
line, in this order:

| Line | Meaning |
|---|---|
| `OACA-PRESET-1` | Format version |
| `facility=<ID>` | Facility identifier, upper-case letters and digits. It must match the package's facility |
| `default=<volume>` | The volume used for a pair outside every listed volume |
| `max_alert_suppression_ns=<n>\|none` | Longest pair or group suppression. `none` means suppression is not admitted |
| `allow_military_group_suppression=true\|false` | Whether a military group may be suppressed |
| `inhibit_max_duration_ns=<n>\|none` | Optional. Longest area inhibit, at least 1 |
| `inhibit_max_start_ahead_ns=<n>\|none` | Optional. Furthest an area inhibit may start after the command, at least 0 |
| `inhibit_max_extent_e7=<n>\|none` | Optional. Widest area inhibit in latitude or longitude, in 1e-7 degree, at least 1 |
| `volume=<volume>` | Zero to 32 further volumes, in priority order |

The three inhibit lines may each be left out, but those present keep this order. A missing or
`none` limit admits no area inhibit: the facility has issued no limit, and none is invented.

A volume is `box,<lat min>,<lat max>,<lon min>,<lon max>,<alt low ft>,<alt high ft>,<horizontal m>,<vertical ft>`
or `polygon,<alt low ft>,<alt high ft>,<horizontal m>,<vertical ft>,<lat>:<lon>,...`, with
coordinates in 1e-7 degree. Any other line, field or order is refused with its reason.

The preset carries no look-ahead or hysteresis. Those are session values.

## Bounded work

The grid scan has a budget of band steps, searches for the first track of a run of cells and tracks visited, and the exact test a
budget of pairs per cycle. Over budget, pairs are evaluated in order of smallest current
horizontal separation, ties broken by address. The rest are counted, and the net reports
degraded. An open alert whose pair was not reached stays open and is marked, never ended by the
gap.

## Stated limits

- A radius above `r95_cap_m` (or one that is unusable) is held to the cap and degrades the cycle.
  Candidate completeness is relative to that held radius: a pair whose original uncapped
  uncertainty would extend beyond the cap-defined search may not become a candidate. The degraded
  state exposes this input limitation; it does not establish coverage of such omitted pairs.
- Prediction is a straight line from the cycle's position and velocity. A turning aircraft is not
  yet predicted; that is build order step 6.
- The grid tests a pair by a local flat approximation (east-west scale at the first track's
  latitude) only while that is a superset test for the pair's own radius and latitudes, and by the
  chord between the two positions on the sphere otherwise (`CycleStats::pairs_chord`). The cell
  search reaches every pair within its radius up to 85 degrees of latitude. Rows above 85 degrees
  are still used, counted in `CycleStats::rows_high_lat`, and the net reports degraded.

## Verification

The conflict-alert core is tested by its own tests. A regional session started from an issued
adaptation package runs on the package's verified preset volumes, and refuses to start without one
(OA-CA-036). Snapshot and synthetic sessions run on development settings and publish the net as
degraded. The preset's alert-control policy is parsed but not applied. The solvers have Kani harnesses (`solve`), registered with the proof suite (`tools/rust_proof_suite.py`). Their results are recorded by the proof runner ([Verification](../../docs/VERIFICATION.md)).

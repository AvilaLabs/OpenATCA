# oa-route-conform

Route conformance: whether an aircraft keeps to its cleared route. The lateral half of tracker
row w4-13 (the altitude half is `alt_conform` in `oa-track-core`, OA-DSP-118). A core crate
(`no_std`, no `unsafe`, no allocation after construction, no clock, no I/O), classes B1 and B7 of
`docs/RULESET.md`. A library only: nothing calls it yet. It suppresses and alters no safety alert.

- `RouteConformer::new(Policy)` checks the caller's lateral limit, number of updates to raise and
  to clear, and longest gap. There are no defaults and no FAA value in the crate; each invalid
  value is refused by name (`PolicyError`).
- `RouteConformer::update(&mut ConformMem, &Input)` takes the time, the position, its own r95,
  the route (at most `MAX_ROUTE_POINTS`, our own limit; more is refused as `RouteTooLong`), the
  route's version and a doubtful flag. It returns `Verdict::NoAlert`, `Verdict::OffRoute` or
  `Verdict::NotJudged(Reason)`.
- The distance is to the nearest point of the whole route (`nearest_on_route`, built on
  `oa-geo`'s geodesic solutions). Off route needs distance minus r95 over the limit; back on
  route needs the distance within the limit; between the two the state is unchanged.
- A `NotJudged` update restarts the consecutive counts and never clears a raised alert; the
  alert stays in `Update::raised` with the reason beside it. A new route version restarts the
  judgement and reports a raised alert's end as `AlertEnd::RouteChanged`. An update not later
  than the last accepted one changes nothing but its count.
- `Verdict::NoAlert` is not a statement that the aircraft is on its route. `Update::evidence`
  tells what was measured.
- Work per update: every point and leg has a proven lower bound (3-D chord, less the leg's
  possible bow, with the margin and its source in `nearest.rs`); candidates are solved exactly
  nearest bound first and the search stops when the next bound exceeds the best exact distance.
  The answer is bit-identical to solving every candidate. `Nearest::solutions` counts the work.

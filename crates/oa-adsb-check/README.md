# oa-adsb-check

Compares an aircraft's reported ADS-B position with radar plots of it (tracker row w4-15, first
slice). It is a core crate (`no_std`, no `unsafe`, no I/O, no allocation after construction),
classes B1 and B7 of `docs/RULESET.md`. The caller passes plain values in; this crate reads
nothing. The regional session runs it with radar fusion on (`tools/oa-regional-session`,
`adsb_check.rs`, OA-REG-105), which gives it every value and keeps its own counts.

- `residual` carries a reported position to the time of one plot by its reported velocity (a
  tangent-plane step; a report with no velocity must be within `stationary_age_ns` of the plot),
  predicts the slant range and azimuth the plot's site would measure of it on WGS-84 (`oa-geo`
  constants), and returns the range difference, the azimuth difference (the shorter way round),
  the bound used for each and whether each is inside. Each bound is
  `gate * sqrt(sigma^2 + position^2) + bias bound`. The position term comes from the reported 95%
  radius divided by 2.4477 (`sqrt(-2 ln 0.05)`, a circular Gaussian error), and for azimuth is
  that sigma over the ground range, at most pi. A missing 95% radius is refused.
- `CheckTable<N>` keeps the last results (a window of at most 16, as a bit field) for up to `N`
  aircraft, one entry per address, listed ascending by address. A state is `Unchecked`, `Agrees`,
  `Suspect` (`bad_needed` of the last `window` results outside the bound), `StaleSuspect` (suspect,
  and no result for longer than `stale_after_ns`) or `Stale`. Only new results clear a suspect
  verdict, never time. Lookups are a binary search. A full table replaces a stale entry that is
  not suspect (the oldest first), else the oldest `StaleSuspect`, counted in `dropped_suspects`;
  the lower address wins a tie. A suspect that is not stale is never replaced: the new address is
  refused and counted. The table never changes a report. `list_into` fills a caller's slice.
- Every refusal is a named `Refusal` variant with its own saturating count. The checks run in a
  fixed order, documented on the enum.

Every threshold (`gate_sigmas`, `window`, `bad_needed`, the age limits, the largest plausible 95%
radius, the stale time) is the caller's; there are no defaults. The input range limits in the
crate are our own choices, not FAA values. Altitudes and heights are taken as given: there is no
pressure or refraction correction here.

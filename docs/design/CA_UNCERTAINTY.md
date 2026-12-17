# Conflict alert from each track's measured uncertainty (row w2-53)

**Declined 17 Dec 2026.** Neither candidate was taken, and no code of either is in the product. The code, tests, requirements
(OA-CA-080 to OA-CA-082 and hazard HZ-CA-003 of the preserved branch, not of the product) and measurement options are preserved in
a git bundle of the branch `wip/ca-uncertainty`: `openatca-audit/bundles/wip-ca-uncertainty-2026-12-17.bundle`. Open items:
`CA-UNCERTAINTY`, `CA-UNMEASURED-VELOCITY`, `CA-LATE-CLIMB-W2-57`. What is in the product from this row is the `--from/--to`
window of `regional-nuisance`, which changes nothing in a session.

**The uncertainty rule is declined** because it fails both parts of the requirement (fewer unnecessary alerts, never later): no
threshold P of the seven tried meets the rule fixed in advance for choosing it (never over 10 s later than today's), it raises far
more alerts for pairs that do not lose separation, and on the real ZJX windows it raises more alerts and more nuisance and opens
alerts of today's pairs over 10 s later, loss alerts among them. It was not a close call.

**The hold of unmeasured-velocity pairs is declined** because it fails the bar agreed in advance (no later alert on the real hours, none at
all on the NTSB recordings): it delays the first alert on the Knoxville event pair by 44 s and on the Potomac midair pair by 115 s,
and opens 1,047 alerts of the 17 Nov hour over 10 s later (181 of class loss), although it removes 2 to 4 % of alerts and the
ADD7D2 run. A spread-widening variant is the one untested idea left.

Section and requirement names below describe the preserved branch.

## Today's rule, in one line

Each track is a point moving in a straight line. The pair's horizontal limit is the volume's minimum plus both tracks' 95 %
radii, its vertical limit the volume's minimum plus 100 ft for each coasting or uncertain track; the pair alerts when the
straight-line paths are inside both limits at some time in the 120 s look-ahead. A rate the tracker does not know is
replaced by a range of plus or minus 10,000 ft/min (OA-CA-064), narrowed to the aircraft's own report (OA-CA-065). The
velocity the tracker holds is used whether it was measured or not.

## The new rule

**Inputs.** Per track, from the tracker's row: the position covariance `[ee, en, nn]`, the velocity covariance, the altitude
variance, the vertical-rate variance, and the flag that the velocity is not provided (`O_VELOCITY_UNKNOWN`, OA-TRK-453).
They reach the alert in a side table beside the `CaTrack` rows (`CaUnc`), sorted by address. A track with no entry takes the
bounds below.

**Relative state.** For a pair (i, j) the relative position `r` and relative velocity `v` are the difference of the two
tracks' states, the tracks independent. Covariance at time `t` after now:
`S(t) = Sp + t^2 Sv`, with `Sp` the sum of the two position covariances and `Sv` the sum of the two velocity covariances
(the position-velocity correlation inside one filter is not published and is taken as zero). Vertically,
`dz(t) = dz + dvz t` with variance `Vz + t^2 Vvz`.

**Unmeasured values.**
* A track whose velocity is not provided contributes mean velocity zero and, on each axis, a standard deviation of
  `max(published, 100 m/s)` (about 194 kt). Its filter velocity is never used as if known: the ADD7D2 case (275 kt at a
  standard deviation of 7 kt, for a 110 kt aircraft) enters as a position with no heading and a 100 m/s spread. The 100 m/s
  is ours: the position-only birth of the tracker has 190 to 290 kt, and a spread of 100 m/s per axis holds 95 % of the
  speeds of the traffic in the recorded hours below 245 m/s.
* A track whose vertical rate is not known (standard deviation above 5 ft/s, `CaTrack.vrate_fpm` NaN) enters as a
  Gaussian whose plus or minus 3 sigma range is the range of OA-CA-064/065 (`unknown_rate_range`): the default
  plus or minus 10,000 ft/min, or the aircraft's own fresh report with its margin. So OA-CA-064's bound is kept as the
  stated conservative bound, but as a spread to be weighed, not as a worst case that must all be alerted.
* A **coasting** track keeps its filter rate and the rate variance the tracker publishes, which the tracker grows while it
  coasts; where the aircraft's altitude is aged (`alt_age_ds`, OA-CA-065) the altitude variance is raised by
  `(drift x age / 3)^2`. The coast flag does not widen any limit: what it stands for is in the covariance. A track with no
  altitude gives a horizontal test only and the alert carries `AF_ALT_UNKNOWN`, as today.

**Probability.** For each time on a 5 s grid over the look-ahead (and the time of the mean paths' closest approach, and the
two ends) the horizontal loss probability `Ph(t) = P(|X| < H)`, `X ~ N(r + v t, S(t))`, is integrated numerically
(Simpson, 96 intervals, along the long axis of `S(t)`; error under 1e-6, tested against the closed form for a circular
case and a brute-force grid for the rest), and the vertical one `Pv(t) = P(|Z| < V)` is the difference of two normal
distribution functions. The pair's loss probability at `t` is `Ph(t) Pv(t)` (the two are independent). `H` and `V` are the
volume's minima for the pair (3 NM or 5 NM, 1,000 ft) with **no** allowance for the radius or the coast: the uncertainty is in
the covariance. A pair alerts when the largest of these exceeds `P`. The largest instantaneous probability stands for the
probability of a loss at any time in the look-ahead; the second is never smaller, so the rule is slightly less sensitive
than the probability it names (stated limit).

**Alert.** The same alert object, hysteresis, grades, list order, suppression and inhibits as today's: only the test of
a pair differs. `ttl` is the first grid time whose probability exceeds `P`.

**Candidates.** The grid search is today's, with each track's search radius raised to the 4.5-sigma reach of its covariance
over the look-ahead; the grid's vertical skip is not taken (it knows no uncertainty). No pair that today's rule tests
is dropped before the test.

## Choosing P

`P` is chosen once, here, from the synthetic families alone (the straight and level pairs of `alert.rs`, and the turn,
climb and descent, dropout, vertical-miss and 5.5 to 8 NM families of `alert_geoms.rs`, with 10 seeds each), before any real
hour is read. The candidates are 0.001, 0.003, 0.01, 0.03, 0.1, 0.3 and 0.5. The rule of choice, fixed now: the largest
`P` for which, over every family, (G1) the new rule misses no pair that today's rule on the tracks warns of, (G2) it is
never more than 10 s later than today's rule on the same tracks for the same pair, and (G3) where the reference (today's
rule on the true states) warns and today's rule is within 10 s of it, the new rule is also within 10 s. The largest such
`P` is taken because the extra alerts fall as `P` rises; it is not tuned on any real hour.

See "Result" below.

## Result

Every figure below is from the runs of 16 Dec 2026 on this branch. `P` was to be chosen on the synthetic families alone,
by the rule above.

### Synthetic families

Both rules, with today's rule on the same tracks (today) and today's with the hold of OA-CA-082 (today+hold), over 2,160
straight-and-level pairs (`alert_rules_straight_level_report`) and 1,920 pairs of the five geometry families
(`alert_rules_geometry_report`, 10 seeds). Columns: `viol` pairs that truly lose separation, `ref_w` those today's rule on
the true states warns of; `miss_ref`, `late_ref`: of those, never warned of and warned of over 10 s after the reference;
`miss_t`, `late_t`: pairs today's rule on the tracks warns of that this rule never warns of, and warns of over 10 s later
than today's; `g3` (G3 above); `extra pairs / alerts / s`: pairs that do not lose separation and the reference does not warn
of, that this rule alerted, their alerts and the seconds of those alerts.

Straight and level (round 4):

| rule | pairs | viol | ref_w | miss_ref | late_ref | miss_t | late_t | g3 | extra pairs | extra alerts | extra s |
|---|---|---|---|---|---|---|---|---|---|---|---|
| today | 2160 | 1440 | 1440 | 0 | 0 | 0 | 0 | 0 | 4 | 4 | 15 |
| today+hold | 2160 | 1440 | 1440 | 0 | 170 | 0 | 178 | 170 | 2 | 2 | 9 |
| unc P=0.001 | 2160 | 1440 | 1440 | 0 | 0 | 0 | 0 | 0 | 480 | 4,047 | 23,598 |
| unc P=0.003 | 2160 | 1440 | 1440 | 0 | 0 | 0 | 1 | 0 | 477 | 3,447 | 17,366 |
| unc P=0.01 | 2160 | 1440 | 1440 | 0 | 3 | 0 | 5 | 3 | 463 | 2,413 | 10,626 |
| unc P=0.03 | 2160 | 1440 | 1440 | 0 | 20 | 0 | 23 | 20 | 422 | 1,290 | 5,474 |
| unc P=0.1 | 2160 | 1440 | 1440 | 0 | 96 | 0 | 103 | 96 | 179 | 247 | 1,277 |
| unc P=0.3 | 2160 | 1440 | 1440 | 0 | 166 | 0 | 182 | 166 | 24 | 24 | 364 |
| unc P=0.5 | 2160 | 1440 | 1440 | 0 | 208 | 0 | 298 | 208 | 3 | 3 | 33 |

The five geometry families together (round 4b: turn, climb and descent, dropout, vertical miss, horizontal pass):

| rule | pairs | viol | ref_w | miss_ref | late_ref | miss_t | late_t | g3 | extra pairs | extra alerts | extra s |
|---|---|---|---|---|---|---|---|---|---|---|---|
| today | 1920 | 1304 | 1304 | 0 | 168 | 0 | 0 | 0 | 153 | 739 | 5,568 |
| today+hold | 1920 | 1304 | 1304 | 0 | 291 | 0 | 143 | 123 | 151 | 729 | 5,460 |
| unc P=0.001 | 1920 | 1304 | 1304 | 0 | 102 | 0 | 44 | 9 | 360 | 1,672 | 39,542 |
| unc P=0.003 | 1920 | 1304 | 1304 | 0 | 110 | 0 | 48 | 11 | 354 | 1,487 | 36,259 |
| unc P=0.01 | 1920 | 1304 | 1304 | 0 | 119 | 0 | 54 | 17 | 325 | 1,314 | 32,466 |
| unc P=0.03 | 1920 | 1304 | 1304 | 0 | 155 | 0 | 87 | 49 | 319 | 1,154 | 28,249 |
| unc P=0.1 | 1920 | 1304 | 1304 | 0 | 214 | 0 | 136 | 94 | 280 | 899 | 20,858 |
| unc P=0.3 | 1920 | 1304 | 1304 | 0 | 299 | 0 | 199 | 136 | 173 | 384 | 12,238 |
| unc P=0.5 | 1920 | 1304 | 1304 | 0 | 348 | 0 | 308 | 181 | 64 | 345 | 3,567 |

By family at P = 0.001 (the per-family tables are printed by the report; `late_t` and `g3`): turn 0 and 0; climb and descent
44 and 9; dropout 0 and 0; vertical miss 0 and 0; horizontal pass 0 and 0. At P = 0.001, extra alerts by family: turn 0,
climb and descent 84 (today's 146), dropout 0, vertical miss 364 (356), horizontal pass 1,224 (237). The reference's own lateness
in climb and descent (153 pairs of 360 for today's rule: the tracker's altitude response, row w2-57) is outside this rule's
reach.

**Result of the synthetic choice.** No candidate `P` meets G2 and G3 over every family: the climb and descent family
has 44 pairs at P = 0.001 that the rule warns of over 10 s later than today's (9 of them where today's is within 10 s of
the reference), and the number rises with `P`. By the rule fixed above, no `P` is chosen. For the measurement on real hours
`P = 0.001`, the smallest candidate and the least late, was run, which is a departure from the rule (stated, and made so
that the real hours test the rule at its best); at larger `P` the rule is later still. At P = 0.001 the rule also raises 480
pairs of the straight-and-level family that do not lose separation (today's: 4), 4,047 alerts against 4.

### Real hours

Each run is one process of `regional-nuisance` (OA-REG-084, OA-REG-103) on the recorded reports, today's alerts from main's
build (`bin` with only the window option added), the new rule from this branch at P = 0.001 (`--ca-uncertainty 0.001`; it
includes the hold for velocity-unknown tracks, which the rule needs) and today's with the hold (`--ca-hold`). Pairs are
matched by pair and overlap in time. "Extra" is an alert with no alert of today's on the pair that overlaps it in time;
"missing" is the reverse; "later" an alert of today's whose pair has an overlapping alert of the rule that opens after it.

24 Nov 2026, ZJX 00:00 to 01:00Z (1,515 aircraft; the aircraft is not in this clip):

| | alerts | loss | near | nuisance | unverifiable | extra | by category | missing | later (over 10 s) |
|---|---|---|---|---|---|---|---|---|---|
| today | 6,482 | 823 | 957 | 3,256 | 1,446 | | | | |
| today+hold | 6,352 | 823 | 955 | 3,154 | 1,420 | 0 | | 130 (2 near) | 71 (30; 1 loss, 9 near) |
| unc 0.001 | 7,008 | 825 | 1,111 | 3,881 | 1,191 | 2,873 | tracking error 2,225, needed 182, unverifiable 399, obnoxious 47, no action 16, repeat 4 | 2,264 (1 loss, 9 near) | 487 (273; 19 loss, 32 near) |

10 Dec 2026, ZJX 15:00 to 16:00Z:

| | alerts | loss | near | nuisance | unverifiable | extra | by category | missing | later (over 10 s) |
|---|---|---|---|---|---|---|---|---|---|
| today | 13,973 | 2,155 | 1,938 | 7,090 | 2,790 | | | | |
| today+hold | 13,421 | 2,153 | 1,923 | 6,710 | 2,635 | 0 | | 556 (2 loss, 11 near) | 274 (153; 14 loss, 32 near) |
| unc 0.001 | 15,586 | 2,165 | 2,314 | 8,874 | 2,233 | 7,075 | tracking error 5,558, needed 441, unverifiable 825, obnoxious 146, no action 86, repeat 19 | 5,323 (45 near) | 988 (545; 18 loss, 59 near) |

12 Dec 2026, ZJX 14:24 to 17:00Z (the window of ADD7D2's reports):

| | alerts | loss | near | nuisance | unverifiable | extra | missing | later (over 10 s) |
|---|---|---|---|---|---|---|---|---|
| today | 92,632 | 19,981 | 13,828 | 42,384 | 16,439 | | | |
| today+hold | 89,530 | 19,971 | 13,665 | 40,524 | 15,370 | 0 | 3,153 (15 loss, 131 near) | 1,971 (1,148; 165 loss, 212 near) |

The rule at 0.001 on this window was run on its first 7 minutes only (14:23:00 to 14:30:00Z, the same window for all three, for
the time the rule takes):

| 12 Dec 14:23 to 14:30Z | alerts | loss | near | nuisance | unverifiable | extra | by category | missing | later (over 10 s) |
|---|---|---|---|---|---|---|---|---|---|
| today | 3,472 | 686 | 584 | 1,606 | 596 | | | | |
| today+hold | 3,304 | 686 | 576 | 1,529 | 513 | 0 | | 170 (8 near) | 76 (45; 9 loss, 12 near) |
| unc 0.001 | 4,728 | 688 | 712 | 2,814 | 514 | 2,300 | tracking error 1,833, needed 154, unverifiable 244, obnoxious 39, no action 22, repeat 8 | 1,017 (2 loss, 18 near) | 191 (91; 1 loss, 10 near) |

17 Nov 2026, the 21Z CONUS hour (`validation/real-hour/PIN`, sha256 2d79f793...5354, 15,139 aircraft, peak 7,378 live tracks):

| | alerts | loss | near | nuisance | unverifiable | extra | missing | later (over 10 s) |
|---|---|---|---|---|---|---|---|---|
| today | 130,305 | 26,280 | 18,292 | 64,144 | 21,589 | | | |
| today+hold | 127,527 | 26,259 | 18,128 | 62,237 | 20,903 | 0 | 2,825 (28 loss, 134 near) | 1,723 (1,047; 181 loss, 216 near) |
| unc 0.001 | not measured | | | | | | | |

The uncertainty rule on this hour was stopped after 47 minutes (today's rule runs it in 7.7 minutes, the hold in 8.7): on the
ZJX hours it takes 6 to 14 times today's time, so it is not finished and no number is given for it. On the three ZJX windows
above it was already later than today's on loss alerts and raised more alerts, more nuisance and more of every category.

### The vertical-rate pairs (OA-CA-064/065), ZJX 10 Dec 15Z

a11882 with ab1b3e: today's two alerts (nuisance, 15:21:55 to 15:34:22Z at 9,739 ft and 32 km at its first second, and 15:36:32 to 15:37:29Z at
6,451 ft and 3.5 km, flags_first 66) are the same with the hold (the hold does not touch a known rate); the rule at 0.001 raises three
nuisance alerts on the pair, (15:24:43 to 15:30:44Z at 9,189 ft and 9.6 km, 15:33:29 to 15:34:22Z at 7,442 ft and 2.1 km, 15:37:01 to 15:37:27Z at 6,647 ft and 4.3 km, the first second of each), so it still opens a
pair 6,600 to 9,200 ft apart. a282e5 with a388e4: today's one alert (nuisance, 22,704 ft apart at its first second, 20.5 km, from 15:46:23Z to the end
of the window) is not raised by the rule at 0.001, and is by the hold (unchanged). So the rule closes one of the two and shortens the other; it does not
remove the cause (a rate unknown, a range of plus or minus 10,000 ft/min), which stays the bound of OA-CA-064.

### ADD7D2, 12 Dec 2026

The aircraft is not in the 24 Nov clip (no report), so the 12 Dec window of its reports (14:23 to 17:00Z, 592 reports in
the ZJX clip; hazard open item `CA-UNMEASURED-VELOCITY` gives that date) was measured. Today's rule gives it 162 alerts.
Held (OA-CA-082): 144; the 18 removed are 15 nuisance, 2 near and 1 unverifiable, 17 of them in the 17 s from 15:41:07Z after
its gap, and 3 others open 9, 55 and 116 s later. Unit test: `a_velocity_that_is_not_measured_is_not_predicted_from`
(a pair 20 km apart at 275 kt: alerts on the filter's velocity, not when held, alerts the cycle after the velocity is measured).

### NTSB recordings

`ppb-run incident FILE --ads NAME --search` (OA-PPB-012): the event pair of the recording and the first alert on it, today's, held, and at 0.001. "Before" is seconds before the
event; the second row of each is the run with the ADS-B reports.

Seconds before the event of the first alert on the event pair, radar plots only / with the ADS-B reports (event pair
as the recording's own closest approach; every rule gives the same first alert where one number is shown):

| recording (event) | today | today+hold | unc 0.001 |
|---|---|---|---|
| Sarasota, DCA23LA179 (17 Feb 2023 01:58:39Z, 319 m, 2 ft) | 19 / 19 | 19 / 19 | 19 / 19 |
| Knoxville, ERA24FA176 (12 Apr 2024 22:07:41Z, 3,014 m, 500 ft) | 306 / 92 | 306 / **48** | 502 / 92 |
| Potomac, DCA25MA108, file 0100-0145Z (30 Jan 2025 01:21:21Z, 773 m, 100 ft) | 196 / 194 | 196 / **79** | not finished |

The hold is later at Knoxville (44 s, with the ADS-B reports) and at the Potomac event (115 s). The uncertainty rule is not later
on either recording it was run on (earlier by 196 s on Knoxville radar-only), but it raises many more alerts on other pairs in the 5
minutes around the event: episodes on other pairs, radar only / with ADS-B: Sarasota 1,318 / 1,780 today, 4,796 / 13,469 unc;
Knoxville 2,186 / 2,139 today, 6,554 / 6,936 unc; and it reported input shortfalls (3,475 and 2,561 rows at Sarasota, against 123 and 0 for today's:
probably the candidate reach of 4.5 sigma clamped at the cap and counted, as OA-CA-080 says; not confirmed). The Potomac run of the uncertainty rule was
stopped after 45 minutes (today's rule takes 1.5 minutes on the same file): it is not measured, so the claim on the
Potomac recording rests on today's and the hold only. The second Potomac file (0145-0230Z) and the CEN16FA172 spreadsheet were not run: the event is in the first file, and CEN16FA172 is a spreadsheet, which `ppb-run` does not read. Numbers of other pairs with the hold, radar only / with ADS-B: Sarasota 974 / 836, Knoxville 1,985 / 1,924,
Potomac 15,814 / 11,413, against today's 26,283 / 23,254 at Potomac.


### Pins and digests

On the preserved branch (nothing of it is in the product, so no pin of the product moved) no digest, frame, alert count or scene moved: the rule and the hold are off in every session, and the recorded-digest tests pass
unchanged. What moved is memory only: conflict alert reserves one more table, `vel_unknown` (4 bytes a track slot, the list of
tracks of no measured velocity), so the session's reserved memory is 64 bytes more in the 16-slot test configuration
(`prefaulted_is_reserved_minus_used_with_exact_numbers`: 8,624,624 to 8,624,688; `start_line_reports_the_prefault_only_when_on`:
9,075,056 to 9,075,120), the count of reserved CA tables of `every_reserved_surveillance_table_is_visited` is 16 from 15, and a
whole-NAS session holds 4 bytes a track slot more (the limit of 112,000 KiB, OA-REG, was not re-measured: the addition is tens of KiB
against about 6,000 KiB of margin). The covariance table is reserved only with the rule on.

### Decision

**Uncertainty rule: declined.** The requirement was fewer unnecessary alerts and never later. (1) On the synthetic families
no candidate `P` meets G2 and G3 (never over 10 s later than today's): the best, 0.001, is over 10 s later than today's on 44 of
540 climb-and-descent pairs, and it raises 480 straight-and-level pairs that do not lose separation where today's raises 4.
(2) On the three real ZJX windows at P = 0.001 it raises more alerts (+8.1 %, +11.5 %, +36 %), more nuisance (+19 %, +25 %,
+75 %), and 273, 545 and 91 alerts of today's pair open over 10 s later (19, 18 and 1 of class loss), and 1 loss and 9 near of today's
on 24 Nov have no alert of the pair. (3) On the NTSB recordings it is not later at Sarasota and Knoxville (the Potomac run was
not finished), but raises 3 to 8 times the alerts on other pairs. It fails both parts of the requirement, and this is not a close
call. The code stays, off by default and measurement-only, so the comparison can be run again (OA-CA-080 and OA-CA-081): what
would move the result is a covariance that grows with the real error of a coasting or climbing track (row w2-57's tracker
altitude response is why `climb_descent` is late for every rule).

**Hold of unmeasured velocity: built, then declined (17 Dec).** It removes 2 to 4 % of the alerts, and removes the run of 17 alerts
that ADD7D2 raised on 12 Dec after its gap, with none extra. It also opens 1,047 of the 17 Nov hour's alerts over 10 s later (181 of class
loss), 153 of the 10 Dec (14 loss), 1,148 of the 12 Dec window (165 loss), 30 of the 24 Nov hour (1 loss), and delays the first alert on
the event pair 44 s at Knoxville and 115 s at the Potomac midair. The requirement was no later alert on the real hours, and on the NTSB
recordings none at all: it is not met, so the hold is declined. The open item `CA-UNMEASURED-VELOCITY` stays open; the variant not tried is a position-only test with the
velocity spread widened instead of zeroed.

**Vertical-rate pairs (items of OA-CA-064/065).** a11882 with ab1b3e is still opened, shorter and at 6,600 to 9,200 ft, by
the uncertainty rule; a282e5 with a388e4 is not; neither is changed by the hold.

**Late climbs (row w2-57).** `climb_descent` is late for today's rule on 153 of 540 pairs and for every candidate; this rule does
not change that and was not chased.

## What is measured, and what decides

Both rules run on the same recorded hours, the new through the measurement option `regional-nuisance --ca-uncertainty P` (and `ppb-run incident --ca-uncertainty P`), today's by the build
of main. Alerts are classed by the nuisance classifier of `regional-nuisance` (OA-REG-084, OA-REG-103), which judges on the
recorded reports and never on the tracker: loss, near, nuisance (in the FAA's seven categories as far as a recording shows
them), unverifiable. Adopt only if the new rule has fewer alerts classed nuisance and none later than today's (for the
NTSB recordings, none later at all). On a close call the numbers are reported and the decision is Connor's.

## The unmeasured velocity, in today's rule

A pair with a track whose velocity is not provided is held to what the measured state supports: its horizontal and
vertical test is made on the two positions now (no extrapolation), and the alert carries `AF_VELOCITY_UNKNOWN`. The shell
tells the alert which tracks these are (`ca_vel_unknown_*`), as it tells it which are untracked (OA-CA-078). The tracker
gives a velocity as known after 4 reports spanning 10 s, so the hold lasts that long (OA-TRK-453). OA-CA-082. The hold is
built and tested, and **not applied in any session**: the shell tells the cycle only when a measurement asks for it
(`--ca-hold`), because on the real hours it delays real alerts (see "Result").

## Limits

No manoeuvre is predicted (a turn or a level-off is as late as today's; row w2-57 owns the tracker's altitude response).
Position-velocity correlation is dropped. Gaussian errors are assumed; the calibration of the tracker's covariance
(`validation/oa-cov-check`, `tests/calibration.rs`) is what makes the probability mean what it says, and a covariance too
small gives too few alerts.

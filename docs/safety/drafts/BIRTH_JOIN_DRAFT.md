# Birth join: draft requirement and hazard text

**DRAFT, pending approval by the project owner. Nothing in this file is in force, nothing here is
traced by `oa-trace`, and the code it describes is off unless `fusion_set_birth_join` is called.**
The current text of OA-TRK-323 in `docs/requirements/tracking.md` and the current
`docs/safety/hazard-log.json` are unchanged by this branch.

## Why the text has to change

OA-TRK-323 says that proximity to another radar's track and equal, absent or conflicting Mode A
codes never cancel a candidate, suppress its free plots or establish duplicate aircraft identity.
The birth join does exactly that in one case: a candidate of one radar is not made into a track of
its own, and its plots go to a young track of another radar, because the two agree in position,
altitude and one stable discrete Mode 3/A code. The code is necessary for the join and is never
enough for it. The join still contradicts the current wording, so it cannot be turned on until the
wording is changed or the join is dropped.

What it is for. A lone aircraft seen by two radars with no radar error gets one radar-only track
per radar at start-up. The ambiguity hold then keeps the two tracks from taking each other's
plots, and each radar's plots starve the other's track for 48 to 60 s. Measured on the 10,500
target world with codes (assumed shares, see the report), the join cuts live duplicate tracks from
about 270 to about 80 and the flights with no plot for over 36 s from about 34 to about 10.

## Draft text of OA-TRK-323

> **OA-TRK-323** Anonymous radar candidates retain their own source-local track hypotheses at
> confirmation. Proximity to another radar's track and equal, absent or conflicting Mode A codes
> never cancel a candidate, suppress its free plots or establish duplicate aircraft identity,
> except as OA-TRK-4NN allows.
>
> **OA-TRK-4NN (draft number)** A fusion layer with the birth join on may join a candidate to a
> radar-only track of another radar, instead of making a track of its own, only when all of these
> hold. The track was confirmed no more than 36 s before the candidate's newest plot. Every track
> inside the chi-square gate 5.0 of the candidate (the radars' bias variances added, the larger of
> the registered and prior ones) is of a different radar and agrees with every other track inside
> that gate. No radar, the candidate's or a track's, had two plots inside the gate in one of the
> last 3 scans. The candidate and every such track have a Mode C altitude within 300 ft plus the
> climb allowed over one scan. The candidate's last two plots and each track's current run carry
> one Mode 3/A code, which is discrete (not 1200 and not any code ending in 00). No other live
> track within 100 km, and no other candidate of the same radar nearby, holds that code. A code
> alone is never enough; no code, a changing code or a shared code means no join.
>
> A joined track is watched for 60 s. If the radars-split flag (OA-TRK-431) rises on it, a later
> plot of the joined radar carries another discrete code, or a later plot of that radar has an
> altitude off the track's by more than 300 ft, the join is undone: the plots of the joined radar
> are left free of that track and that radar's own candidate forms again. The track's filter is
> not rolled back; it keeps what the joined plots gave it.
>
> Each join, each undo and each refusal by reason are counted (`FusionStats::join_*`). The join is
> off by default.

Known limit, to be written into the requirement if it is approved. Two aircraft on one shared
discrete code, a few hundred metres apart and each seen by a different radar, cannot be told from
one aircraft seen twice by any rule on position, altitude and code. The join then joins them. In
the cell tests this is the CODE 3 pair case. The undo removes only the part of it where the paths
later separate beyond what the radars-split detector can resolve.

## Draft hazard-log entry

An amendment of the existing HZ-SURV-ASSOC-001 (plot_to_track_association_and_identity), not a
new hazard. Add to `cause`: "Two aircraft on one discrete Mode 3/A code, close together and each
seen by a different radar, are joined into one track at start-up by the birth join, so one of them
has no track of its own and its position is shown as the other's." The severity class stays as it
is, since the effect (an aircraft with no track of its own) is the one the hazard already names.
Add to `mitigation_requirement_ids`: OA-TRK-4NN (draft), and keep OA-TRK-323, OA-TRK-429 and
OA-TRK-431. Add `verification_refs`:

```json
[
  {"requirement_id": "OA-TRK-4NN", "file": "crates/oa-track/src/shell/fusion.rs",
   "test_name": "one_aircraft_on_one_discrete_code_gets_one_track_with_the_join_on"},
  {"requirement_id": "OA-TRK-4NN", "file": "crates/oa-track/src/shell/fusion.rs",
   "test_name": "no_code_a_shared_code_or_two_codes_is_no_join"},
  {"requirement_id": "OA-TRK-4NN", "file": "crates/oa-track/src/shell/fusion.rs",
   "test_name": "a_missing_or_distant_altitude_is_no_join_whatever_the_code"},
  {"requirement_id": "OA-TRK-4NN", "file": "crates/oa-track/src/shell/fusion.rs",
   "test_name": "a_join_is_undone_by_another_discrete_code_and_its_plots_are_freed"},
  {"requirement_id": "OA-TRK-4NN", "file": "crates/oa-track/src/shell/fusion/split_tests.rs",
   "test_name": "a_raised_radars_split_flag_undoes_a_join_of_the_track_and_frees_the_joined_radars_plots"}
]
```

The open item to record with it. The shared-code case above is not mitigated by the join's own
tests, only bounded by the undo; whether that residual is acceptable for a safety function is the
owner's decision.

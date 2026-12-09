# Fresh day every day

Row w2-66. Requirements for what is built from this page get their IDs when each part is built.
This page is the design of the grader (stage C). Stages A and B (the fetch, the one-times replay) are
in `tools/fresh-day/` and OA-REG-097. Nothing on this page is built yet except those two stages.

## What the row asks for

Each morning the previous UTC day's adsb.lol archive is fetched, cut to the ZJX and F11 area and
replayed at one-times pace through the session (tracking, the safety nets, the scope). The replay is then
graded against the same day's captured STDDS radar tracks, against SFDPS flight data where it was
captured, and against separation measured afterwards from ADS-B. The graded days are the evidence for
the accuracy figures; seven in a row with no unexplained difference finish the row.

FAA data (STDDS, SFDPS, anything made from them) and whole adsb.lol days stay on the laptop. This page
therefore holds no value measured on them.

## Timeline of one day

The replay of a day takes a day, and runs back to back with the next one (decision of the coordinator).
For the day D (UTC):

1. D 00:00 to 24:00: the capture service writes `stdds-day-D`; it keeps the newest three days.
2. D+1, about 04:00: the adsb.lol release for D is published; `fetch-adsblol-day.sh` fetches and cuts it.
3. D+1, after the replay of D-1 has ended: `replay-day.sh` starts the replay of D (24 hours).
4. D+1, right after step 2: `extract-stdds` copies the day's STDDS tracks into a compact local file
   (below), because the capture would be pruned by D+3 and a late replay must not lose its reference.
5. D+2, about 04:00: the replay ends; the grader runs (minutes) and writes the day's report.

A day whose replay fails is skipped, with the cause in its folder (`SKIPPED`). Grading counts it as a missing
day, and it does not count toward the seven.

## What the replay must also write

Grading needs what the session decided, second by second, which the replay does not record yet. Two files
are added to the record directory by the runner:

* `tracks.bin`: for each update, each live track's address, position (1e-7 degree), altitude (feet, absent
  allowed), ground speed and track angle, and the flags that say whether it is confirmed and on the ground.
  About 800 tracks at the evening peak: roughly a gigabyte a day before compression. Decision 1 below.
* `alerts.tsv`: every conflict alert episode of the session (the pair's two addresses, onset time, the
  time it cleared, and the highest severity), as the session's alert log gives them. The same for
  every terrain, final-monitor and Mode C alert. Small.

## The reference files

* `stdds-tracks`, made once per day from the capture with the `oa-stdds` parser (velocity in knots, since
  the units check): for each TAIS record that has a position inside the ZJX box, the source TRACON, track
  number, `mrtTime`, position, reported altitude, velocity, Mode S address (or none), beacon code, and the
  `adsb` flag. The flag is the independence split.
* The cut of the adsb.lol day (already there) is the separation reference and the input of the replay.

## How STDDS tracks are matched to ours

1. By Mode S address when the STDDS record has one (not `000000`) and our tracker has a track of that
   address. Our position at the record's `mrtTime` is interpolated between our two updates around it.
2. A record with no address is matched by gating: a track of ours within a distance gate of the record's
   position at `mrtTime`, within 300 ft when both have an altitude and the altitude is compared on the
   same reference (below), and with the same beacon code when ADS-B carries one. One-to-one, nearest
   first. A record with no address that no track of ours matches is counted as radar-only and is not
   a difference by itself: this feed carries no source for it.
3. The distance gates and the difference thresholds start at values taken from the first graded days'
   spread and are then fixed in this page, not tuned afterwards (decision 3).

For every matched pair the grader keeps the position difference, the speed and track difference, the
altitude difference, and the time of the record.

## The independence split

`adsb` true on a STDDS track means its position comes from ADS-B, so its agreement with a session that is
fed ADS-B says nothing about the session. On the one checked day such tracks sat on the ADS-B position far
more closely than the others. The split:

* **Independent set**: STDDS tracks with `adsb` false. Their agreement with ours is evidence about our
  tracking and about the ADS-B itself. The accuracy figures come from this set only.
* **Dependent set**: STDDS tracks with `adsb` true. They are used to find aircraft present on one side only
  (identity, coverage) and to check the units, never for accuracy.

Both sets are reported with their counts, per TRACON.

## Differences that are not differences

A difference needs an explanation from a closed list; anything else is unexplained. The list is about the
input data and our known limits, never about our own results:

| Class | Meaning |
| --- | --- |
| no ADS-B | The aircraft has no ADS-B report within 10 s of the record, so the session had no input. |
| outside radar cover | Our track lies where the STDDS capture held no track at all that day (cover cells of 1 degree with fewer than a fixed count of records), so no radar could be compared. |
| altitude reference | Altitudes below FL180 differ by a pressure setting (decision 2). Only altitudes above FL180 are compared until then; the others are counted and not graded. |
| ground | Either side says the aircraft is on the ground. |
| input gap | A feed gap the replay marked (ADS-B or STDDS down, a missing hour). |
| no flight plans, no preset, no terrain | A net that was not run is listed `NOT RUN` with its reason, as the replay writes it. Each is an unexplained difference by the rule of the row until it is resolved. |

The day's report ends with the unexplained list and the count. A day passes when the replay finished, every
deadline was met, the unexplained count is zero and no net was `NOT RUN`.

## Separation measured after the fact

From ADS-B only, in the cut, at one second: each aircraft's position, pressure altitude and ground state
interpolated between its reports, never across a gap longer than 15 s.

**Minima.** Operational values, the source being 14 CFR and the FAA order on separation (JO 7110.65): vertical
1,000 ft below FL410. Horizontal 5 NM for aircraft in center airspace, 3 NM within the terminal area of
the Orlando TRACON, taken as within 40 NM of the Orlando airport, and no horizontal minimum between
two aircraft of a pair of parallel finals (separate rule). Decision 4 asks Connor to confirm these.

**What counts.** A pair is lost when it is inside both the horizontal and the vertical minimum at the same
second, for at least 3 s in a row. Not counted: either aircraft on the ground; either aircraft squawking
1200 or another code that marks a flight outside a separation service (counted and listed); a pair of one flight
(same callsign); and pairs at a data gap. Each lost pair becomes one event with its start, end, least
separation and the two addresses.

**Alerted ahead.** The session had a conflict alert episode on that pair that opened at least 10 s before
the event began. Also reported: alerted late (opened inside the event), and not alerted.

**Alerts on pairs that never closed.** An alert episode is a false alert when the pair's least separation
in the 240 s after its onset stays outside 1.5 times the minima. Reported with the least separation so
a too-early alert is not mixed with a pointless one.

Until the session has a facility preset, its conflict alert runs on development volumes (1,300 m, 300 ft,
120 s), smaller than the operational minima. A real loss at the operational minima would then be alerted
late or not at all by design. The report states which volumes the alert ran on, grades "ahead" against
the session's own volumes as well as against the operational minima, and counts "development CA settings"
as a not-run net, which is already an unexplained difference.

## Flight data

SFDPS has no daily capture, so the flight-data comparison (route, assigned altitude, level bust, route
conformance) is `NOT RUN`, "no flight plans", until Connor starts one. With a capture the grader joins
flights to tracks by address or beacon code and checks the nets that need plans.

## What is kept

Everything below is private, under `derived/fresh-day/<day>/` and `raw/adsblol/<day>/`, and never goes to
GitHub.

* The cut (about 0.7 GB), `tracks.bin`, the compact STDDS tracks: the bulk of a day.
* The report: counts, the unexplained list, margins, nets run and not run, separation events and alert
  results. Small. Kept for good.
* A clip around each unexplained difference. A clip is the records of the aircraft involved from 60 s
  before to 60 s after: our tracks, the STDDS records, the ADS-B reports and the alert episodes, as
  text, and the scope frame every 10 s in that window as PPM compressed with `oa-deflate` (decision 5).
  At most 50 clips a day, each a few megabytes, so a day's clips stay under 150 MB.
* Fixed recordings kept for regression pins are marked `PIN` and are never pruned. Days worked on become
  development data: marked `DEV`, never counted as a clean day again, and their figures are not the ones
  reported.

## The 40 GB rolling cap

The cap covers only the folders of this row: the cuts, replay records, reports and clips. The STDDS capture keeps its
own three-day prune and is not counted.

Before each fetch the total is measured. While it is above 40 GB, delete the bulk of the oldest day that
is not `PIN` and not the day being replayed: first its cut, then `tracks.bin`, then its compact STDDS file,
one file at a time, until the total is 36 GB or less. The report and the clips of a day are the last thing
pruned: only when no bulk is left to delete, oldest clips first, never a report. A day whose bulk is deleted
stays in the report history. Roughly two gigabytes of bulk a day makes 20 days of full history under the cap.

## Reported figures

The accuracy figures of the project switch to the latest graded day that is not `DEV`. Each figure carries
its day, the independent-set count it rests on, and the replay's commit. The same figure computed on the
day before is kept beside it.

## The seven in a row

Seven consecutive graded days, each passing as defined above. A skipped day, a day with a missed deadline,
and a day with any unexplained difference (including a net not run) break the run. The count restarts
from zero.

## Decisions asked of the coordinator

1. `tracks.bin` of about a gigabyte a day: keep every second, or every second only for tracks inside a
   cover cell, or every fifth second for matching and every second only around events.
2. The altitude reference: grade only above FL180 until the day's altimeter settings are available, or
   fetch the day's airport reports (about 0.6 MB a day raw for the area's stations, one query, public
   data) and correct STDDS altitudes below the transition level.
3. The first gates: start from the spread of the first three graded days and then freeze; or fix numbers now
   (match gate 1 NM, position difference threshold 1 NM, speed 20 kt, track 15 degrees).
4. The minima in "Separation measured after the fact", and the 40 NM terminal radius around Orlando.
5. The clip contents: data text only, or data and scope frames as above.
6. Whether a pair that includes a squawk 1200 aircraft is graded (it is, with a note) or dropped.

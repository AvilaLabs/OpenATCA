# Fresh day every day

Row w2-66. Requirements for what is built from this page get their IDs when each part is built.
This page is the design of the grader (stage C). Stages A and B (the fetch, the one-times replay) are
in `tools/fresh-day/` and OA-REG-097.

**Frozen version, 9 December 2026.** This page was fixed on that date, before any day was graded, with
the decisions of the coordinator applied. Its SHA-256 is in `FRESH_DAY.sha256` beside it, computed on
this file with the section "Amendments" as it stood when frozen. After that, a change is a dated entry
under "Amendments" and the file is not otherwise edited. A change never applies to a day already
graded; each graded day's report names the version of this page it was graded under.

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

* `tracks.bin`: for each update, every second and always, each live track's address, position (1e-7 degree),
  altitude (feet, absent allowed), ground speed and track angle, and the flags that say whether it is
  confirmed and on the ground. It is compressed per hour with `oa-deflate`. The compressed size of a day is
  reported after the first day.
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
3. The match gate is 1 NM. A matched pair is a gross difference when its position differs by more than 1 NM,
   its speed by more than 20 kt, or its track angle by more than 15 degrees (the track angle only when both
   speeds are over 50 kt). These values are fixed now and are not tuned after graded days are seen.

The gross-difference threshold finds differences; accuracy is reported separately as distributions
(median, 95th percentile and maximum of position, speed, track and altitude difference) on the independent
set. No tuning after seeing graded days.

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
| altitude reference | Altitudes below FL180 differ by a pressure setting. Altitude is graded above FL180 only; horizontal position, speed and track are graded everywhere. Below FL180 the altitude differences are counted and not graded. |
| ground | Either side says the aircraft is on the ground. |
| input gap | A feed gap the replay marked (ADS-B or STDDS down, a missing hour). |
| no flight plans, no preset, no terrain | A net that was not run is listed `NOT RUN` with its reason, as the replay writes it. Each is an unexplained difference by the rule of the row until it is resolved. |

The day's report ends with the unexplained list and the count. A day passes when the replay finished, every
deadline was met, the unexplained count is zero and no net was `NOT RUN`.

## Separation measured after the fact

From ADS-B only, in the cut, at one second: each aircraft's position, pressure altitude and ground state
interpolated between its reports, never across a gap longer than 15 s.

**Minima.** Operational values, the source being 14 CFR and the FAA order on separation (JO 7110.65):
vertical 1,000 ft below FL410. Horizontal 5 NM in centre airspace, and 3 NM within 40 NM of the primary
airport of an approach control of the box (a circle round each airport below). No horizontal minimum applies
between the two aircraft of a pair of parallel finals (a separate rule). A pair between 3 and 5 NM apart
outside those circles is not counted as a loss but reported in its own class, "terminal minimum uncertain",
which counts as explained only when one of the two aircraft is below 10,000 ft and otherwise is unexplained.

**Approach controls of the box.** The facilities of the NASR (cycle 2026-10-29, public) file `ATC_BASE`
whose type is a TRACON, a tower with a TRACON, a RAPCON, a RATCF or an approach-control tower, and whose
airport (`APT_BASE`, by site number) lies in the box 26.5 to 35.36 N, 88.53 to 76.28 W; the two stand-alone
TRACONs of the box (F11 at Orlando, P31 at Pensacola) have no airport in the file and take the airport of
their city, KMCO and KPNS. The airports are AGS, NBC, BHM, CHS, CLT, CHA, NKT, CAE, CBM, DAB, FAY, FLO, RSW, OZR, GSB,
GSP, HSV, JAX, NCA, MOB, MGM, MYR, PAM, SAV, SSC, TLH, TPA, VAD, VPS, DJT (as NASR names the West Palm Beach
site) and ILM, with MCO for F11 and PNS for P31: 33 airports. The list is rebuilt from the NASR file
when a new cycle is adopted, as an amendment.

**What counts.** A pair is lost when it is inside both the horizontal and the vertical minimum at the same
second, for at least 3 s in a row. Not counted: either aircraft on the ground, a pair of one flight (same
callsign), and pairs at a data gap. A pair in which either aircraft squawks 1200 is graded and reported in
its own class with a note: a loss involving a 1200 aircraft is listed, but it is not a missed alert, since
VFR traffic is not separated in most airspace. Each lost pair becomes one event with its start, end, least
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
  text, and the scope frame every 10 s in that window as PPM compressed with `oa-deflate`.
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

## Route store retirement

The route store (route revisions, refusal fences, cursors) has no lifetime count (OA-REG-018). One pass
every 60 s of receipt time retires what is available more than 24 h before, in the pool that replaces by
flight key and in the default one. A retired interval stays in the key's history expiry for 24 h more, so a
lookup reports it expired and not unknown, and a lookup before the 24 h watermark is expired. The tables
hold the flights of 48 hours, so their capacity bounds flights at once. A test drives 300 revisions of one
flight over 30 hours and 4,320 flights over three days through both profiles and asserts the bounds. In
the table of lifetime limits, the row for route revisions and cursors reads: retired after 24 h, expiry
kept 24 h more, one pass a minute, bounded by the flights of 48 hours.

## The seven in a row

Seven consecutive graded days, each passing as defined above. A skipped day, a day with a missed deadline,
and a day with any unexplained difference (including a net not run) break the run. The count restarts
from zero.

## Amendments

None. Entries are dated, say what changed and from which day it applies, and never apply to a day already
graded. The one expected: if Connor decides on the day's METARs, the below-FL180 altitude correction.

## Lifetime limits

A session has no lifetime: nothing may stop it because a count ran out. Each limit that could is listed
with what is done, or why it cannot run out in ten years at the peak rate (3.15e8 seconds).

| Limit | What is done |
| --- | --- |
| Numbered console entries (was 4,096) | A u64 ordinal; only its overflow refuses (row 8). |
| Barometric evidence (was 1,000,000 addresses) | Expiry at 600 s holds the table flat; expiries are counted and written to the manifest (row 9). |
| Rolling input log (was 2^24 records, 4 GiB) | The chunks hold the bounds, the closed chunks stay inside a byte cap, oldest deleted first (row 10). The console's own log stays one plain log that replays from its start. |
| Entry audit chain (was 4,096 records) | No record cap; V2 records are variable length (row 7). |
| Frames and native session seconds | A ring of 512 frames, older rows in `frames.log`; no stop. |
| Controller view generation (u32, was an error at the last) | Comes round to 1 after the last and is never 0. A generation names a view for as long as a selection holds it, which is minutes, so a counter that comes round after 4.29 billion new ones meets none it was handed to (row 11). |
| Control identifiers of inhibitions and alert controls (u32, was refused at the last) | One counter that comes round to 1 after the last and passes over an identifier a control still holds (row 11). At one control a second it would not come round in ten years (3.15e8 is under 4.29e9); the wrap covers a faster source. |
| Local radar keys (3.22e9 serials, was refused at the last) | The serial comes round to 1 after the last key and passes over a key the tracker still holds; the absent-address marker is never issued (row 11, OA-TRK-326). |
| MSAW corridor scan stamp (u32) | Already comes round, clearing its stamps (`wrapping_add`, then reset); unchanged. |
| Flight refusal and conflict logs (1,024 each) | Not a stop. The log keeps its first 1,024 entries and every later one is counted in `refusals_unlisted` and `conflicts_unlisted` (u64, which 3.15e8 seconds at a million a second does not reach). The lists are samples; the counts are the record. Unchanged. |
| Route revisions and cursors (256 each; 8,192 revisions in the flight-plan profile) | Not changed, and not proven. A session takes route text only from a flight-plan feed, and the console has none (SFDPS has no daily capture, so the plan nets are `NOT RUN`). The default profile refuses the 257th revision, and the flight-plan profile replaces by flight key but never retires a key, so 8,192 distinct flights fill it. With a plan feed that would be a lifetime stop; the reclaiming of the revisions of flights past the 24 h retention is parked below until a plan feed exists. |

## Parked items

Found while working on this row, not part of it, kept so they are not lost.

- `radar_import_cli::a_repeated_or_incomplete_radar_option_is_a_usage_error_before_any_output` failed
  once under the full parallel pregate load and passed five times run alone (10 December 2026). It is
  flaky under load. Cleanup list.
- `cargo clippy --all-targets` on `oa-regional-session` also reports `too_many_lines` in
  `crates/oa-zip/src/inflate.rs` (183 of 150) and `crates/oa-geo/src/geodesic.rs` (184 of 150), files
  this row does not touch. Not checked whether they predate it.
- Route revisions of flights past the 24 h retention are never retired (see Lifetime limits). Needed
  before a flight-plan feed runs a session for more than 8,192 flights; the retirement must leave a
  history-expiry for the key, as a replacement does.

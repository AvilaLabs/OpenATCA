# Requirements of the simple thread

Written before any code of the thread, from the design page (`docs/design/DISSIMILAR_THREAD.md`),
the published separation minima and the input format (`docs/ADSB_PAYLOAD.md`, `docs/FEED_FRAMES.md`).
The code was written from this page. The source of `oa-track` and `oa-ca` was not read while writing
it (the rule is recorded in `README.md`); the only text of the main conflict alert read was its
requirement text in `docs/requirements/safety-nets.md`, for the minima, the look-ahead and the hold.

Each line is a requirement of this thread (`DIS-n`); `docs/requirements/dissimilar.md` carries the
product IDs (`OA-DIS-nnn`) and the tests that trace to them.

## Input

* **DIS-1** The thread reads a stream of OAF1 frames (magic, kind, flags, reserved, sequence, receive
  time, JMS time, length, payload, CRC-32) from standard input or a file, with its own parser. A
  frame with a wrong magic, an unknown kind, a nonzero reserved field, a length above 4 MiB or a
  wrong CRC is never passed on; the reader discards one byte, scans for the next magic and counts the
  bytes discarded.
* **DIS-2** A payload of kind MESSAGE with magic `ADS1`, `ADS2` or `ADS3` is read; any other kind is
  counted and ignored. A frame of kind MESSAGE whose payload is not an ADS payload of the length its own
  header gives is not a frame: its bytes are discarded as in DIS-1. A payload with a nonzero reserved
  header field is refused whole. Inside a good payload a record whose latitude or longitude is out of
  range or whose flags use bits 5 to 7 is dropped and counted.
* **DIS-3** A report is used only if its address is an ICAO address, its source is ADS-B class
  (`adsb_icao`, `adsb_icao_nt`, `adsr_icao`, `adsb_other`, `adsr_other`, or absent) and its stale flag
  is clear. Each refusal is counted by reason (non-ICAO address, other source, stale, out of order,
  duplicate time, clock ahead, capacity). No anonymous radar plot is read (scope of this row).
* **DIS-4** Time is the report's own time, to the millisecond. The thread's clock is the latest report
  time. A report more than 300 s ahead of or behind the clock is refused as a clock fault and counted
  (`refused_clock_ahead`, `refused_clock_behind`); 50 such reports in a row, on the same side and
  within 300 s of each other, move the clock to the new time and the thread drops every track
  (counted). Behind was added on 16 Dec 2026 after the poisoned-input drill: three frames with a clock
  a day ahead moved the clock, and every good report after them was behind it, so the thread went
  silent.
* **DIS-5** Input age is the wall time since the last frame was read, published every second even when
  nothing arrives.

## Tracks

* **DIS-10** A track is keyed by the 24-bit Mode S address. There is no association by proximity.
* **DIS-11** Positions, velocities and altitudes are integers (position 1e-7 degree, velocity mm/s,
  altitude thousandths of a foot, time ms). Trigonometry is by integer tables built by integer series;
  lengths of a degree come from the WGS-84 series. No floating point is used.
* **DIS-12** A report carries a position interval (half-width from its NACp, else its NIC, else
  926 m) and a velocity interval (half-width from its NACv, else 10 m/s). NACp, NIC and NACv absent in
  a report are taken from the last report of the same address within 120 s. The velocity is the
  reported ground speed and track; with none, the difference of the last two accepted positions, 1 to
  20 s apart; with neither, zero with a 300 m/s interval.
* **DIS-12b** A report may carry a Mode 3/A code, the four octal digits read as a decimal number (code
  1200 is 1200); absent is absent. A track keeps the newest code it was given and counts it for 36 s
  after the report that gave it, the edge inclusive (three scans of 12 s, the age the main alert counts a
  code for, OA-CA-078); after that the track has no code. A report without a code leaves the held one
  to age out. The code takes no part in the association of reports to tracks.
* **DIS-12a** A report's time is the source's and a position can be older than its time says. The
  position interval is widened by the speed times 0.5 s (a residual of 40 m at 250 m/s was seen in the
  recorded hour before this was added; it is 0.15 s).
* **DIS-13** Prediction is constant velocity. The position interval at a time `dt` after the last
  accepted report is the report's half-width plus the velocity half-width times `dt`. Altitude moves at
  the reported vertical rate; absent rate is zero with a 500 ft/min interval; a rate carries a
  100 ft/min interval; the altitude interval is 50 ft plus that.
* **DIS-14** A report is accepted into a track when its position interval meets the predicted interval
  (box per axis) widened by 6 m/s^2 (a turn at about 30 degrees of bank) over `dt` squared for a manoeuvre. Otherwise it is held as the
  track's one challenger, counted, and the track is not changed. A second report that fits the
  challenger replaces the track (counted); one that fits the track clears the challenger.
* **DIS-15** A new track is tentative. It is confirmed by a second accepted report within 60 s. A
  tentative track is never published and never alerts.
* **DIS-16** A track with no accepted report for 5 s coasts (published, marked); for 60 s it is dropped.
  (The design page names 30 s for one report a second; the recorded hour reports every 11 s at the
  median and every 34 s at the 95th percentile, so 30 s would drop one flight in twenty each time.)
* **DIS-17** A report on the ground updates a track that exists and marks it on the ground; it never
  creates one. A track on the ground takes no part in conflict alert and is published marked.
* **DIS-18** The track table holds 8,192 tracks. A report that would need a 8,193rd is refused and
  counted.
* **DIS-19** A missing altitude stays missing.

## Conflict alert

* **DIS-30** The minima are 5 NM horizontally and 1,000 ft vertically (FAA JO 7110.65, en route radar
  separation 5-5-4, ADS-B 5-5-4; 3 NM terminal needs a 3 NM area, which the thread has no adaptation to
  find, so it uses 5 NM everywhere and alerts for what the main alert clears in terminal areas). Both
  strict: a pass at exactly the minimum is not a loss. These are the defaults; DIS-38 lets a run state
  its own.
* **DIS-30a** A pair of which either aircraft can be at or above 41,300 ft within the horizon has a
  vertical minimum of twice the run's, 2,000 ft for the 1,000 ft of DIS-30 (JO 7110.65 4-5-1 c, 2,000 ft
  above FL 410; 41,300 ft is what OA-CA-008 recommends, to let an aircraft level at FL 410 read a little
  over it), and at most the 100,000 ft of DIS-38. A run given a smaller minimum than the paragraph's keeps
  the same proportion: with 2,000 ft and the intervals of DIS-12, every pair at FL 410 and FL 430 would
  alert in a run that is given 300 ft so as not to. Either can be there when its altitude, taken forward at its vertical rate where that
  climbs, plus its altitude interval at the horizon, reaches 41,300 ft. The rule is judged once for the
  pair, over the whole horizon. With an altitude missing on either track the vertical is not tested
  (DIS-32), which is a larger minimum than either.
* **DIS-30b** **Limit.** The paragraph's 2,000 ft at or above FL 290 for an aircraft not approved for RVSM
  is not applied: the input states no approval. An ADS payload record has bits 5 to 7 of its flags free,
  but a reader of this version drops a record that uses them (DIS-2), so one bit would need a new
  version of the payload, and nothing in an ADS-B report says it.
* **DIS-30c** **Limit.** The intervals are inside the test, so two level aircraft at the minimum are in
  conflict, and so are some above it. Each altitude carries 50 ft and 100 ft a minute, 250 ft at 120 s,
  so a pair that meets then is in conflict up to 500 ft over the minimum: with the minima of DIS-30
  under 1,500 ft apart, or 2,500 ft above FL 410. With no vertical rate reported (500 ft a minute) it is
  up to 2,100 ft over: 3,100 ft and 4,100 ft. Aircraft held at 1,000 ft therefore alert in a run with the
  default minima. A run beside a main alert is to be given that alert's minima (DIS-38), which does not
  take the intervals away.
* **DIS-31** The horizon is 120 s. The reason: it is the look-ahead of the main alert and of the design
  page, which makes the open pairs of the two comparable; the operational value is for the safety
  authority.
* **DIS-32** The horizon is cut into 2 s segments. For a pair, the relative position of the two tracks
  over a segment is the box that holds its two ends, widened by the sum of the two tracks' position
  intervals at the segment's end. The pair is in conflict in the segment when the horizontal distance
  from that box to the origin is under 5 NM and, when both altitudes are known, the relative altitude
  box is within the vertical minimum (DIS-30, DIS-30a) of zero. A pair with either altitude missing is tested
  horizontally only.
* **DIS-33** Only confirmed, airborne tracks are tested. A pair far enough apart that the box of the
  whole horizon misses the minimum is skipped without a segment loop. Candidates come from a grid of
  1.5 degree cells and the eight neighbours.
* **DIS-34** An alert for a pair opens in the first cycle in which the pair is in conflict, at once. It
  is held (it keeps its first cycle, so a pair that returns is the same alert) until 120 s after the last
  cycle in which the pair was in conflict, and then closes. It is shown, listed as a `P` record, only
  while the pair is in conflict and for 3 s after the last cycle in which it was, the 3 s exclusive (the
  display hold of OA-CA-076, so a pair on the edge of the minima does not flicker, and a controller is not
  shown an alert for a pair that left conflict two minutes ago). A held alert that is not shown is
  counted in the health record (`pairs_held`) and not listed. Until 17 Dec 2026 the 120 s was the time an
  alert was listed; at the takeover drill that listed 392 pairs against the main alert's 19.
* **DIS-35** At most 524,288 pair tests are made in a cycle. Past that the cycle is marked incomplete in
  the health record and the rest are counted as not tested.
* **DIS-36** An alert is not suppressed by any other state than that of DIS-37: not by a flight plan, an inhibit or an
  acknowledgement.

## Output

* **DIS-37** A pair of which both tracks are on Mode 3/A code 1200 (DIS-12b) raises no alert. The pair is
  still tested: it is counted in the cycle's pairs in conflict and in its own count (`ca_vfr`), no alert is
  opened or extended for it, and an alert already held for it is not extended, so it is not shown 3 s after
  its last cycle in conflict. A pair with one aircraft on 1200 and the other on another code or none
  alerts as before. Source: OA-CA-078 (the main alert's rule), which rests on JO 7110.65BB, glossary:
  CONFLICT ALERT is between tracked targets, known IFR or VFR aircraft, and 1200 is the VFR code. The
  main alert also needs that neither aircraft has a flight plan; this thread holds no flight plan (scope
  of this row), so it leaves out every pair of two aircraft on 1200. A flight on 1200 that is under IFR or
  is tracked by a controller by hand loses its alert against another such aircraft; the main alert has the
  same limit (HZ-CA-002, residual risk), and here it cannot be narrowed by a plan.
* **DIS-38** A run may be given the minima of the alert: `--min-h-m` metres horizontally (926 to
  100,000) and `--min-v-ft` feet vertically (200 to 100,000), the range the main alert accepts, so that a
  unit mix-up is refused and no stream is written. Without them DIS-30's 5 NM and 1,000 ft apply. The
  stream's second line (`C`) states the minima and the horizon of the run. The reason: the main session
  without a facility preset runs on development volumes of 1,300 m and 300 ft (`docs/design/FRESH_DAY.md`),
  and two alerts of different minima are not comparable; at a facility the backup has to be given the same
  adaptation as the main alert, which is the shared-adaptation common cause of the design page.
* **DIS-40** One block per second of report time, then a health line each second of wall time when no
  block was written. A block holds every published track, every open pair and the health, written as one
  piece and flushed. The format is `FORMAT.md`; it is versioned.
* **DIS-41** Health holds: input age, reports and frames counts and every refusal count by reason, track
  counts (confirmed, tentative, coasting, ground), drops, challengers, pair counts and the cycle's
  processing time.
* **DIS-42** A cycle that is incomplete (budget, capacity) says so; a partial cycle is never reported
  healthy.

## Walls

* **DIS-50** The thread is its own process and shares nothing with the session: it reads its own copy of
  the stream (file or pipe) and writes its own output. It links no crate of the main workspace and no
  outside crate.
* **DIS-51** No input, however malformed, makes the thread stop: a bad frame, a bad record and a bad
  value are counted and skipped.

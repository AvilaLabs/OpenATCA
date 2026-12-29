# Dissimilar thread

## W5 — A second, separately written tracker and conflict alert (dissimilar/)

### The simple thread (dissimilar/dis-thread)

The thread is its own Cargo workspace in `dissimilar/`, std only, with its own parser, maths,
tracker and conflict alert, run as its own process beside the session. Its text is `dissimilar/SPEC.md`;
its output format is `dissimilar/FORMAT.md`. It is a second opinion by a different method, not a
certified or independently developed system.

- **OA-DIS-001** The thread reads OAF1 frames from a file or pipe in any chunking; a frame whose
  header is not valid, whose length is over the bound or whose CRC-32 fails is skipped and counted,
  the reader finds the next frame, and the good frames after a damaged one are all read.
- **OA-DIS-002** The ADS1, ADS2 and ADS3 payloads are read by the thread's own parser; a payload
  with a wrong length, an unknown version or a record out of range is refused and counted under one
  named reason, and an absent value (altitude, velocity, quality) is absent, never zero.
- **OA-DIS-003** All arithmetic of the thread is integer: sine and cosine come from an integer
  table, degree lengths from the WGS-84 series, and positions in 1e-7 degree, velocities in mm/s,
  altitudes in thousandths of a foot and times in ms; the table agrees with the library sine to
  4 parts in 10 million, the degree lengths with the ellipsoid, and displacing then measuring returns
  the displacement.
- **OA-DIS-004** A report refused for a reason of its own (a non-ICAO address, a source other than
  ADS-B, a stale flag, an older time or a repeated time for the aircraft, a time more than 300 s ahead
  of or behind the thread's clock) is counted under that reason and changes no track; 50 clock-fault
  reports in a row, on one side and agreeing with each other, move the thread's clock to them (the
  tracks are dropped and the rebase is counted), and 49 do not, so a clock a day ahead for a few
  frames does not hold the thread there.
- **OA-DIS-005** With no input, and with frames arriving that give no cycle, the thread still writes a
  heartbeat line each second, so a stalled input is told apart from a stalled thread.
- **OA-DIS-006** A report is accepted on a track when it falls inside the predicted box widened by
  the position interval, the velocity interval times the elapsed time, the 6 m/s2 manoeuvre
  allowance and the 0.5 s time allowance times speed (derivation in SPEC.md); the edge is the sum of
  the parts. Two accepted reports confirm a track; a report outside the box is kept as one challenger
  and a second report that fits the challenger replaces the track; a stray report is forgotten.
- **OA-DIS-007** A track coasts after 5 s without a report and is dropped after 60 s; a report on the
  ground never creates a track; velocity is taken from two positions when none is reported; quality
  values are carried for 120 s and then forgotten; the table holds at most 8,192 tracks.
- **OA-DIS-008** The conflict alert opens a pair of confirmed airborne tracks when the reachable
  boxes of the two (relative-motion hulls over 2 s segments of the 120 s horizon, widened by the
  position intervals) are closer than 5 NM horizontally and 1,000 ft vertically, both strictly; with
  an altitude missing on either track only the horizontal test applies, so a missing altitude never
  hides a conflict; a pair across a grid cell edge is found. A pair of which either can be at or above
  41,300 ft within the horizon has twice the run's vertical minimum, 2,000 ft for 1,000 and 100,000 ft at
  the most (SPEC.md DIS-30a). The boxes hold the uncertainty of each altitude, so a pair up to 500 ft over the minimum can
  be in conflict, 2,100 ft over with no vertical rate reported (DIS-30c). 2,000 ft for an
  aircraft not approved for RVSM is not applied, since the input states no approval (DIS-30b).
- **OA-DIS-009** An alert is held for 120 s after the last cycle its pair was in conflict and then
  closes; the edge is exact. A pair that returns inside the hold is the same alert.
- **OA-DIS-010** The thread writes one cycle for each whole second of the input's own time (a report
  at the boundary belongs to that second), the same bytes for the same input however it is cut, and
  continues to write cycles of coasting tracks when the input falls silent, as the format in
  `dissimilar/FORMAT.md`.
- **OA-DIS-011** Damaged input given to the running process is counted in the health line and does
  not stop it or change the tracks of the good frames.
- **OA-DIS-012** The synthetic conflict vectors in `dissimilar/vectors/VECTORS.txt`, frozen by
  SHA-256 before any run, give an alert for each positive vector and none for each clear control.

- **OA-DIS-021** A pair of which both aircraft are on Mode 3/A code 1200 (the code of a report, kept for
  36 s, the edge inclusive, the newest code replacing the older) raises no alert: it is tested, counted in
  the cycle's pairs in conflict and in `ca_vfr`, and no alert is opened or extended for it. A pair with
  one aircraft on 1200 and the other on another code or on none alerts as before. The thread holds no
  flight plan, so every pair of two aircraft on 1200 is left out; the source is OA-CA-078. The code is
  read from the report's squawk field; absent is absent.
- **OA-DIS-022** An alert is shown, listed as a pair of the stream, while its pair is in conflict and
  for 3 s after the last cycle in which it was, the 3 s exclusive; it is held without being shown for
  120 s after that (OA-DIS-009) and counted in `pairs_held`, not listed. The source is the display hold of
  OA-CA-076.
- **OA-DIS-023** A run may be given the horizontal minimum in metres (926 to 100,000) and the vertical
  minimum in feet (200 to 100,000) of the alert; a value outside is refused and no stream is written;
  without them the minima are 5 NM and 1,000 ft. The second line of the stream states the minima and the
  look-ahead of the run.

### The SPARK backup (dissimilar/spark, stage 2)

- **OA-DIS-024** The SPARK thread (`dissimilar/spark`, Ada, written from the spec, the format notes, the
  vectors and the requirements, not from the Rust thread) reads the same input, keeps the same tracks
  and alerts in integer arithmetic only (positions in 1e-7 degree, velocities in mm/s, altitudes in
  thousandths of a foot, times in ms), with every table of fixed size and a counted refusal when one is
  full, and writes the DIS2 stream that the comparator and the drill accept unchanged. Its minima come
  from `--min-h-m` and `--min-v-ft` on the same terms as OA-DIS-023.
- **OA-DIS-025** The SPARK thread is proved at SPARK Silver: `gnatprove` reports no unproved check (no
  possible run-time error, no unproved contract, no flow fault) in any unit but the two named below, and
  the CI job fails on one. The only code outside SPARK is the body of `Dis_IO` (the operating system's
  read, write, poll and clock calls) and the main subprogram.
- **OA-DIS-026** The test of whether two aircraft are in conflict is, in the SPARK thread's contracts, the
  strict minima predicate: a pair is in conflict in a 2 s segment when some point of the segment's
  position interval lies strictly inside the horizontal minimum and, when both altitudes are known,
  strictly inside the vertical minimum; exactly the minimum is not a loss (OA-DIS-009, OA-DIS-023). The
  contracts state it as `Test_Pair`'s postcondition and prove the intervals' nearest point is exact.
- **OA-DIS-027** In the SPARK thread an alert is shown while its pair is in conflict and for 3 s after
  the last cycle in which it was, the 3 s exclusive, and held for 120 s after that, the 120 s inclusive
  (OA-DIS-022); the contracts of `Dis_Rules` state it and the lemmas relating shown to held are proved.
- **OA-DIS-028** In the SPARK thread a pair of two aircraft on code 1200 raises no alert, a code counting
  for 36 s after its report, the edge inclusive (OA-DIS-021); the contracts of `Dis_Rules` state it.
- **OA-DIS-029** The SPARK thread passes all 30 frozen synthetic vectors of OA-DIS-012 (15 positive, 15
  control), checked by `dissimilar/spark/tests/test_vectors.py` and in CI on both architectures.
- **OA-DIS-030** The SPARK thread's reader takes OAF1 frames and ADS payloads on the terms of OA-DIS-001
  and OA-DIS-002 with a parser of its own: a bad magic, kind, reserved field, length or CRC is never
  passed on and the bytes skipped are counted, and a payload of another kind or length is counted and
  not read.
- **OA-DIS-031** The SPARK thread's records of the frozen vectors, with the wall-clock fields removed, are
  byte-for-byte the same on x86-64, on arm64, and for the arm64 build run under QEMU on x86-64, compared in
  CI byte for byte. Timing on arm64 (the
  worst case on error-correcting hardware) is a recorded hole in docs/design/DISSIMILAR_THREAD.md, not a
  claim.
- **OA-DIS-032** The comparator reads two simple-thread streams against each other
  (`dis-compare-streams`), and the drill runs any thread binary with its own arguments
  (`--thread-bin`, `--thread-arg`), so the SPARK thread is compared with the session and with the Rust
  thread by the same tools.
- **OA-DIS-033** Nothing under `dissimilar/spark/` depends on a crate of the main workspace, on the Rust
  thread or on an Ada library beyond the compiler's runtime, and nothing under `dissimilar/dis-thread/`
  depends on the SPARK crate; the Alire toolchain is pinned by version and by lock file.

### Comparison and takeover drill (tools/oa-dis-compare)

- **OA-DIS-013** The comparator reads the simple thread's stream as it grows: a partial line waits, a
  block is read as one cycle, heartbeats and unknown lines are tolerated, and blocks that disagree
  with their end line or a stream that is not the format are refused.
- **OA-DIS-014** The comparator follows the session's track files as they grow, each update as it is
  written, joins each update to its open-alert line (waiting for it), and follows the next hour's file.
- **OA-DIS-015** Track agreement is classed by address (both and within the gate, both and beyond it,
  only in the session, only in the simple thread), pair agreement is classed (open in both, only in
  the session, only in the simple thread) with an explanation of each by separation or by a missing
  track, and the first-alert time difference is taken by matching episodes. Every disagreement is
  counted by class. Agreement is descriptive and is not truth.
- **OA-DIS-016** The drill cuts the window from a clip whole, builds the poisoned copy (4 KiB of bytes
  that are not frames, five frames with a failed CRC, one with latitudes off the globe, three with a
  clock a day ahead), feeds the same bytes to the thread paced by the input time, and reads detection
  time, continuity and the alerts open at the switch from the comparator's report.
- **OA-DIS-017** The live comparator joins the session's updates and the simple thread's cycles by the
  second of the input and reports each joined second.
- **OA-DIS-018** The selector marks the simple thread as the source, once, when the session's output
  has been stale for the limit and the simple thread's own cycles are healthy, and states the age, the
  last input time of the session and the tracks and open pairs of each; it does not mark an unhealthy
  simple thread. The display side of a switch is the buyer's (the interface of row w2-73).
- **OA-DIS-019** Nothing under `dissimilar/` names a crate of the main workspace or an outside crate:
  no dependency of any kind, no path, a lock file with the thread's own package only, and no `use`
  outside std, core, alloc and its own paths. This is checked by a test in the main workspace and by
  `.github/scripts/check_dissimilar_isolation.py` in CI.
- **OA-DIS-020** The session writes the pairs open at each update to `open-alerts.tsv` only when run
  with `--open-alerts` (which needs `--grade-files`); by default it writes no such file and the
  session's output is unchanged.
- **OA-DIS-034** The live comparator carries, in the line it writes each wall second, the running count of tracks
  compared (`both`: an address present in the session's picture and in the simple thread's in a joined second) and of those
  whose two positions are more than the gate apart (`pos_far`; 1 NM unless the run gives another), one count for each track
  and second. This is the field indicator of the geometry hazard that the dissimilar thread gives. It states less than
  "a coordinate accepted with an incorrect result": the two trackers differ in smoothing, lag and gating, so a count over
  the gate does not say which side is wrong, and a position wrong by less than the gate, or wrong the same way in both,
  is not seen.

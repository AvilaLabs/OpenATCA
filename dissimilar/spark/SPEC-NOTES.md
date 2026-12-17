# Notes on the spec, from the SPARK thread

The SPARK thread was written from `../SPEC.md`, `../FORMAT.md`, `../vectors/` and `docs/requirements`,
not from the Rust thread's source or tests (nor the main engine's). Where those texts leave a choice
open, this file says what the SPARK thread did. Nothing here was settled by reading the other thread's
code or by adjusting a value until its output matched; four values were changed after the first
comparison with the Rust thread's output, each because the spec text decides it, and they are listed
under "Changed after a comparison" so the reader can judge that.

## Readings

1. **Alert hold (DIS-34).** An alert is shown while its pair is in conflict and while the cycle is less
   than 3000 ms after the last cycle in which it was (3 s exclusive), and held, not shown, until the
   cycle is more than 120,000 ms after that cycle: held through 120 s inclusive, closed after.
2. **First and last cycle (DIS-4).** The first cycle is the first whole second at or after the first
   report; the last cycle is the second that holds the last report (the cycle's block holds reports
   up to and including its own second). Every report is therefore in the block of some cycle.
3. **Quality tables (DIS-14).** NACp, NIC and NACv map to bounds by the DO-260B tables. NACp 0 or
   absent falls to NIC, then to 926 m; NACv 0 or absent, and NACv above 4, is 10 m/s. The values are
   carried forward per field from the last report that had that field, for 120 s.
4. **Manoeuvre allowance (DIS-14).** The gate widens by half of 6 m/s^2 times the square of the age,
   3*dt^2 metres, plus the velocity half-width times the age.
5. **Derived velocity.** A velocity derived from two positions has the half-width
   (half-width of the old position + that of the new) / dt, with no cap. For the 0.5 s time allowance
   the speed of a derived velocity is |east| + |north|.
6. **Altitude.** Barometric altitude only. A report with no altitude gives the track no altitude from
   that report on (it is never filled from an older one); an alert on a track with no altitude tests the
   horizontal minimum alone.
7. **Challenger (DIS-14).** One challenger per track. A report outside the gate replaces the challenger.
   A report that fits the challenger (and not the track) restarts the track from the challenger and
   this report, as confirmed.
8. **Tentative tracks.** A second report more than 60 s after the first restarts the tentative track
   from the second. A tentative track not confirmed is dropped at age 60 s.
9. **Ground reports.** A ground report updates an existing track and never creates one.
10. **Code (DIS-12b, DIS-37).** The squawk is valid up to 9999, else absent; it is kept from accepted
    reports only, the newest replacing the older, and counts for 36 s after the report that gave it,
    the 36 s edge inclusive.
11. **Coast and drop (DIS-16).** A track coasts when no report was accepted for 5 s (age at least 5000
    ms) and is dropped at 60 s (age at least 60,000 ms).
12. **Budget (DIS-30, DIS-31).** The budget of 524,288 pairs counts the pairs the grid offers; a pair
    is counted as tested when it passes the horizon box. When the budget is exhausted the cycle is
    marked incomplete and the health line says so.
13. **Grid.** 1.5 degree cells with longitude wrapping. Near the poles a degree of longitude is short
    and a cell holds a long strip; the grid is complete for pairs closer than the cell, which holds to
    the horizon box for the speeds and minima the thread accepts, at the latitudes of any airspace the
    thread is run on. This is a known limit above about 80 degrees north or south, not handled.
14. **`ttl_first_ms`.** The start of the first 2 s segment of the look-ahead that is in conflict.
15. **Header word.** `DIS2 dis-thread 0.1.0-spark`. `--min-h-m` and `--min-v-ft` take whole numbers
    only. `cycle_us` of a block is the measured time of the previous cycle.
16. **Capacity.** At most 8,192 tracks, 65,536 open or held alerts and 65,536 pairs in conflict in one
    cycle; past those the new item is refused, counted, and the cycle marked degraded.
17. **Out-of-range pair arithmetic.** A coordinate or velocity beyond the range of the pair arithmetic
    (about 4,000 km from the origin of the pair, or 16,000 m/s) is clamped to the range; the pair test
    itself is exact inside the range. The horizon pre-skip (a box over the whole 120 s) is a
    soundness-tested shortcut, not a proved one; the tests compare it with the exact test over 20,000
    random pairs.
18. **Options.** `--follow`, `--from` and `--to` of the Rust thread are not implemented in the SPARK
    thread; `--max-cycles`, `--input`, `--out`, `--min-h-m` and `--min-v-ft` are.

## Changed after a comparison

- Velocity components are rounded half away from zero (SPEC does not say; the first version truncated,
  which differs from the other by 1 mm/s on negative components).
- The last cycle covers the last report (reading 2 above).
- Coast at 5 s and drop at 60 s are at-least edges (reading 11); the first version had them one report
  late.
- The derived-velocity half-width has no cap (reading 5). The first version capped it at 300 m/s,
  which the spec does not state; removing the cap raised the pair agreement with the other thread on
  the real hour from about 90 % to 99.5 %.

## Known disagreements with the Rust thread on the real hour

About 0.5 % of pair-seconds differ: the first-conflict segment differs by 2 s on about 47 alerts, a few
pairs open one cycle apart, and one aircraft (a559fb) whose reports alternate between two places about
100 km apart is followed by the two threads on different alternatives for 57 s. The cause is the part of
the gate and the challenger the spec leaves open (readings 5 and 7).

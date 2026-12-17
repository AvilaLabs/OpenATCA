# The record stream of `dis-thread` (version DIS2)

The thread writes ASCII lines, one record per line, fields separated by single spaces, lines ending
in a line feed, on standard output or in the file given by `--out`. Every line is written whole; a
consumer that reads a file while it is being written may see a last line without its line feed and
must leave it for the next read.

The first line is `DIS2 dis-thread <crate version>`. A reader that does not know the word after the
first space must refuse the stream. A change to a record's fields, their order or their meaning
changes the word (`DIS2`); a record kind may be added without changing it, and a reader ignores a
line whose first letter it does not know.

The second line is `C <h_min_mm> <v_min_mft> <horizon_ms>`: the minima and the look-ahead of the
conflict alert in this run, in millimetres, thousandths of a foot and milliseconds (9260000 1000000
120000 unless the run was given others, `SPEC.md` DIS-38). Added on 17 Dec 2026; a reader that does not
know the letter skips it, and a reader that compares two runs reads it.

Times are Unix milliseconds of the input's own clock (the time of the reports), except `wall_ms`,
which is the wall clock of the machine the thread runs on. Positions are 1e-7 degree, velocities
mm/s, altitudes feet, addresses six hexadecimal digits.

## One cycle: a block

A block is written for each whole second of input time, as one write, in this order. A reader
trusts a block only when its `E` line has arrived and agrees with the lines before it.

| Line | Fields | Meaning |
|---|---|---|
| `B` | `B <cycle_ms>` | Begins the block of the cycle at `cycle_ms`, a multiple of 1,000. |
| `T` | `T <addr> <lat_e7> <lon_e7> <alt_ft or -> <ve_mmps> <vn_mmps> <state> <age_ms>` | One confirmed track, its position taken forward to `cycle_ms`. `state` is `A` (a report accepted within 5 s), `C` (coasting) or `G` (on the ground). `age_ms` is the time since the last accepted report. `-` is an altitude the thread does not have. Tentative tracks are not written. Ordered by address. |
| `P` | `P <addr_a> <addr_b> <first_ms> <last_ms> <now> <ttl_first_ms>` | One conflict-alert pair that is shown, `addr_a` less than `addr_b`: in conflict in this cycle (`now` is 1) or within 3 s of the last cycle in which it was (`now` is 0, `cycle_ms - last_ms` under 3,000). `first_ms` is the cycle in which this alert opened (an alert is held for 120 s after its last cycle in conflict, so a pair that comes back inside that is the same alert and keeps its `first_ms`), `last_ms` the last cycle in which the pair was in conflict, `ttl_first_ms` the time to the first conflicting 2 s segment when the alert opened. An alert held and not shown is not listed (`pairs_held`). Ordered by pair. Version DIS1 listed a `P` line for the whole 120 s hold; that change of meaning is why the word became `DIS2` on 17 Dec 2026. The comparator reads DIS2 and refuses DIS1. |
| `H` | `H key=value ...` | The cycle's health, below. One line. |
| `E` | `E <cycle_ms> <track_lines> <pair_lines>` | Ends the block and repeats the time and the number of `T` and `P` lines. |

### The health line

All values are non-negative integers unless noted. Counts are since the thread started and only grow,
except the track counts, which are as of this cycle.

* `wall_ms`: the wall clock when the block was written. `input_age_ms`: wall time since the last
  input frame was read. `cycle_us`: processing time of this cycle, microseconds (the time of a read
  batch divided by the cycles it produced).
* `status`: `ok`, or `degraded` when the cycle's conflict-alert work was incomplete. A degraded
  cycle is never reported as ok.
* `confirmed`, `tentative`, `coasting`, `ground`: tracks in the table as of this cycle (`confirmed`
  includes the coasting and the ground ones; `tentative` ones are not written as `T`).
* Reader: `frames`, `bytes_discarded`, `frames_not_message`, `payloads_refused`, `payloads_not_ads`,
  `records`, `records_dropped`.
* Tracker: `reports_in`, `accepted`, `refused_non_icao`, `refused_source`, `refused_stale`,
  `refused_out_of_order`, `refused_duplicate_time`, `refused_clock_ahead`, `refused_clock_behind`, `refused_capacity`,
  `ground_no_track`, `gate_rejects`, `reinits`, `tentative_restarts`, `confirmations`, `dropped`,
  `tentative_expired`, `clock_rebases`.
* Alert: `ca_tracks` (tracks tested this cycle), `ca_considered`, `ca_tested` (pairs), `ca_in_conflict`
  (pairs found in conflict this cycle, those left out for code 1200 included), `ca_vfr` (pairs found in
  conflict this cycle that raise no alert because both aircraft are on code 1200), `ca_not_scanned` (tracks not scanned because the pair budget of
  524,288 was spent), `ca_incomplete` (0 or 1), `pairs_open` (the `P` lines of this cycle), `pairs_held` (alerts held
  for their identity, not in conflict, not shown), `pairs_opened`, `pairs_closed` (the last two since
  start).

## Outside a block

| Line | Fields | Meaning |
|---|---|---|
| `K` | `K <wall_ms> <input_age_ms> <last_cycle_ms>` | Heartbeat: written when no block has been written for a wall second. The thread is alive; its input is `input_age_ms` old; the last block was the cycle at `last_cycle_ms` (0 before the first). |
| `Z` | `Z <last_cycle_ms> <reason>` | The stream ended on purpose: `end_of_input`, `end_of_window`, `max_cycles` or `read_error:<kind>`. A stream with no `Z` ended because the thread did not (killed, or still running). |

## What the thread guarantees and does not

* A cycle exists for every whole second of input time from the first report to the last, even when
  no report arrives in a second (the tracks coast).
* The cycle for second `T` holds every report with time at most `T` and none after; it is written
  when the first report after `T` is read, or at the end of input. A cycle therefore trails the input
  by up to one frame.
* Input time is the reports' time, not the wall clock. When the input is replayed faster or slower
  than real time, `wall_ms` and `input_age_ms` are about the replay.

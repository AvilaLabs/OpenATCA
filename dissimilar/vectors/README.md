# Frozen conflict vectors

`VECTORS.txt` holds 13 positive vectors (`P01` to `P13`) and 13 paired clear controls (`C01` to
`C13`; `C08` is both: a conflict that must not alert before it is inside the horizon, and must alert
after). The file was written and its SHA-256 recorded in `VECTORS.sha256` before the first run of any
vector through the thread, as `docs/design/DISSIMILAR_THREAD.md` asks (evidence gate 4). The commit
that holds both is the freeze: a later change to the file is a new commit with a new hash, and the
old results stay with the old hash.

## Reading a vector

`base LAT LON` and `epoch UNIX_S` set the common point and the time of second 0. A `vector` line
gives the id, `kind=positive|clear`, `duration` in seconds, and for a positive vector `open_by`
(the alert must be open in a cycle at or before this many seconds), optionally `pair=a,b` (which pair
must open), `only_pair=1` (no other pair may open) and `clear_until` (no alert in any cycle before
that second). The `text=` field is last and runs to the end of the line.

An `ac` line gives an aircraft: `trk` degrees true, `gs` knots, `alt` feet (or `none`), `vr` feet per
minute (or `none`), `pass` the second at which the aircraft is at the base point plus the offsets
`n` and `e` (metres north and east), then it flies straight at constant speed. Each aircraft reports
once a second with NACp 10, NIC 9, NACv 4. `ground=1` marks reports on the ground, `source=5` a
multilateration source, `noposvel=1` drops the ground speed and track from the report.

## How the expected values were derived

By geometry, with exact flat-earth arithmetic at 0.1 s steps, without running the thread. The loss
start of a positive vector is the first time the horizontal distance is under 5 NM (9,260 m) and
the vertical distance under 1,000 ft. The thread is expected to open the alert once the loss start
is inside its 120 s horizon (the loss start less 120 s), and `open_by` allows for that with a
margin of at least 8 s for confirmation and the cycle: a loss at 130 s gives `open_by` 30, not 10.
A vector whose loss starts inside the horizon at once (the overtaking ones, loss at 90 s) is given
10 s. Each clear control has its closest approach, or its vertical separation at the closest
approach, at least 0.5 NM or 300 ft beyond the minimum.

| Vector | Loss start (s) | Closest approach and vertical gap |
|---|---|---|
| P01 | 130.1 | 0 m, level |
| P02 | 119.7 | 0 m, level |
| P03 | 90.1 | overtaking, gap closes to 0 |
| P04 | 119.7 | 0 m, climbing through the level |
| P05 | 120.1 | 0 m, descending through the level |
| P06 | 138.1 | 7,408 m (4 NM), level |
| P07 | 119.7 | 0 m, 500 ft apart |
| P08 | 97.1 | 0 m, level |
| P09 | 130.1 | 0 m, one altitude missing |
| P10 | 135.1 | 0 m, 4,000 ft/min closure |
| P11 | 130.1 | 0 m, reports with position only |
| P12 | 130.1 | the pair alone |
| P13 | 90.1 | overtaking, 200 ft apart |
| C01 | none | 10,186 m (5.5 NM), level |
| C02 | none | 0 m, 2,000 ft apart |
| C03 | none | 10,695 m (5.8 NM), level |
| C04 | none | diverging from 12,000 m |
| C05 | none | 14,816 m (8 NM) constant |
| C06 | none | 0 m, at least 1,500 ft apart where within 5.8 NM |
| C07 | none | overtaking, 2,000 ft apart |
| C08 | 140.1 | alert allowed from 20 s; none before 19 s |
| C09 | none | 41,670 m |
| C10 | none | 11,112 m, 1,200 ft apart |
| C11 | none | 11,112 m, same direction |
| C12 | none | on the ground (no track is made) |
| C13 | none | one source is not ADS-B class (not read) |

# fresh-day

Scripts of tracker row w2-66, the daily real-traffic check. FAA data and whole adsb.lol days never
go to GitHub; these scripts and their tests are code only.

* `fetch-adsblol-day.sh` downloads one adsb.lol day archive (ODbL 1.0), cuts it to the ZJX area
  (bounding box of the NASR `ARB_SEG` ZJX boundary points plus 0.5 degree, which holds the Orlando
  TRACON), keeps the cut and deletes the tars once the cut is checked. Exit 2 means the release is
  not published yet.
* `replay-day.sh` plays a cut day at one-times pace through `regional-scale-load --whole-nas --pace
  --snapshot` (see OA-REG-097) and writes its record to `derived/fresh-day/<day>/`.
* `replay-day.sh --day D1 --then-day D2 --then-day D3` plays consecutive days as one session: one process, one
  clock that runs on across each midnight, one input log, one command schedule and one entry audit chain from the first
  day to the last. The cuts' own windows (their `.source` files) must follow one another; a gap or an overlap is
  refused by name before the run starts. The record goes to `derived/fresh-day/<D1>-to-<last>/`. `--from N` and
  `--seconds N` start and end the run N seconds into the first day, to run a seam alone.
* `compare-days` (`tools/oa-fresh-day`) sets two replay records of the same days side by side, second by second, in the tracks and the alert episodes. It serves the check that the one 72-hour session gives what the same days run one at a time give (row w2-67, docs/design/FRESH_DAY.md).
* `fresh-day-replay.service.example` runs a day's replay as a user unit under `guard.sh`.

## Commands through the day

From the second full-day run on, `replay-day.sh` passes `--commands DIR` (a folder `input-log` in the day's folder), so the
cutoffs go through the session's input log and one command is delivered every ten seconds (a query, a refused entry, a
display-only tool entry and an audited entry that the session refuses, in turn). `--no-commands` leaves them out. The day's
folder then also holds `commands.csv` (each command's delivery instant, wait, compute and present times and whether it was
seen), `input-log.tsv` (compressed bytes of the log written and the window on disk, each hour) and the rolling log itself
in `input-log/` (ten-minute gzip chunks, the newest 13 kept). The report's `commands` table gives p50, p95 and maximum of
the response and of the screen time per kind; the response part fails when a command is not seen or a kind's screen p95 is
250 ms or over. The 7 December run was started before this and has none.

## The STDDS reference

`extract-day.sh --day YYYYMMDD` copies the day's STDDS capture out of the prune's reach (a real copy, since the
sealed-data guard refuses an input with more than one name), makes `stdds-extract/DAY/tracks.bin.gz` and `extract.meta`
with `extract-stdds` (the TAIS tracks inside the ZJX box, 48 bytes each, with the source files' sizes and SHA-256, the
counts and the SHA-256 of the records), checks the extract by parsing the capture again and decoding the file, and then
deletes the copy. A capture file that ends without a gzip trailer (a restart of the capture) keeps its flushed frames and
is named in the meta on a `cut` line. Run it as soon as a day has ended.

## Terrain, METARs and SFDPS (local only)

`fetch-terrain-tiles.sh` fetches USGS 3DEP 1 arc-second tiles, one folder and one SOURCE.txt each, in the pattern of
the Denver tiles. The ZJX set is `--lat-from 27 --lat-to 35 --lon-from 77 --lon-to 89`: 68 tiles, 3,191,102,191 bytes
(cells over open sea do not exist on the server and are skipped).

`fetch-metar-day.sh --day YYYY.MM.DD` fetches the day's METAR and SPECI reports for the online stations inside the
day's adsb.lol box from the Iowa Environmental Mesonet archive into `raw/metar/DAY/`, with stations.txt and SOURCE.txt.
The day must be over. `fetch-metar-yesterday.sh` fetches the day before in UTC, once (a day already there is left
alone, a failed folder is moved aside), and names a station count other than 314 in `STATIONS_DIFFER`; the units
`fresh-day-metar.service.example` and `.timer.example` run it daily at 07:30 UTC. They are examples until installed.

The SFDPS capture runs beside the STDDS one as the user unit `openatca-sfdps` (scripts `run-sfdps.sh` and
`prune-sfdps.sh` next to the STDDS ones in `scds/stdds-bin`): one folder `scds/sfdps-day-YYYYMMDD` per UTC day, the three
newest kept, stopped by the hourly prune below 40 GB free. None of this goes to GitHub.

## Shadow comparison (local only)

Row w5-03, `docs/design/SHADOW_COMPARISON.md`. `feed-census (--stdds DIR | --sfdps DIR) --from UNIX_S --to UNIX_S` prints
which elements and fields a feed carries in a window (counts and code values only, no callsign, address or time).
A shadow run is a recorded session hour and then the comparison:

    regional-scale-load --whole-nas --daily --clip CLIP --snapshot SNAP --sfdps FILE.oaf.gz \
        --receive-window START,END --record RUN --grade-files
    shadow-compare --run RUN --adsb CLIP [--stdds-capture DIR | --stdds-extract DIR] [--sfdps DIR] --out NEW

`RUN` must exist before the run (the record writes `tracks-HHHH.bin.gz`, `alerts.tsv` and `flights.tsv` there). `NEW` must
not exist; it gets `report.txt` (a figure per output, each labelled independent or consistency check) and
`differences.tsv` (every difference with its class). Both read recordings only through the sealed guard. The output
holds FAA data (callsigns, addresses) and stays outside the repository. `--trace GUFI,GUFI` prints the SFDPS messages and
our lines of those flights and stops.


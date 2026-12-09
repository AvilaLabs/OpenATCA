# fresh-day

Scripts of tracker row w2-66, the daily real-traffic check. FAA data and whole adsb.lol days never
go to GitHub; these scripts and their tests are code only.

* `fetch-adsblol-day.sh` downloads one adsb.lol day archive (ODbL 1.0), cuts it to the ZJX area
  (bounding box of the NASR `ARB_SEG` ZJX boundary points plus 0.5 degree, which holds the Orlando
  TRACON), keeps the cut and deletes the tars once the cut is checked. Exit 2 means the release is
  not published yet.
* `replay-day.sh` plays a cut day at one-times pace through `regional-scale-load --whole-nas --pace
  --snapshot` (see OA-REG-097) and writes its record to `derived/fresh-day/<day>/`.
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

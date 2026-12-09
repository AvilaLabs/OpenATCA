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

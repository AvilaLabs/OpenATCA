#!/usr/bin/env bash
# Replay one cut adsb.lol day at one-times pace through the whole-NAS session path on the real ZJX
# adaptation snapshot (row w2-66). A whole day takes a day: run it as a user unit, see
# fresh-day-replay.service.example.
#
# usage: replay-day.sh --day YYYY.MM.DD [--seconds N] [--root DIR] [--snapshot FILE] [--bin FILE]
#
# Reads <root>/raw/adsblol/<day>/zjx-<day>.oaf (made by fetch-adsblol-day.sh) and writes a new
# folder <root>/derived/fresh-day/<day>[-<n> seconds] holding the binary's SHA-256, the
# snapshot's, updates.csv (every update: feed, step, lateness), hourly.tsv (one line per hour,
# written as the run goes), report.txt and run.log. Refuses a folder that exists. Exit code is the
# run's: 0 passed the gate, 1 failed it or failed to run, 2 usage.
set -euo pipefail

root=${OA_DATA:-$HOME/Documents/Avila-Labs/openatca-data}
repo=$(cd "$(dirname "$0")/../.." && pwd)
bin=$repo/target/release/regional-scale-load
snapshot=""
day=""
seconds=""
while [ $# -gt 0 ]; do
    case $1 in
        --day) day=${2:?--day needs a value}; shift 2 ;;
        --seconds) seconds=${2:?--seconds needs a value}; shift 2 ;;
        --root) root=${2:?--root needs a value}; shift 2 ;;
        --snapshot) snapshot=${2:?--snapshot needs a value}; shift 2 ;;
        --bin) bin=${2:?--bin needs a value}; shift 2 ;;
        *) echo "replay-day: unknown option $1" >&2; exit 2 ;;
    esac
done
case $day in [0-9][0-9][0-9][0-9].[0-9][0-9].[0-9][0-9]) ;; *) echo "replay-day: --day YYYY.MM.DD" >&2; exit 2 ;; esac
[ -z "$snapshot" ] && snapshot=$root/derived/airspace/zjx-2026-10-29.v3.snap
clip=$root/raw/adsblol/$day/zjx-$day.oaf
[ -f "$root/raw/adsblol/$day/CUT_COMPLETE" ] && [ -f "$clip" ] || { echo "replay-day: no finished cut for $day" >&2; exit 1; }
[ -f "$snapshot" ] || { echo "replay-day: no snapshot $snapshot" >&2; exit 1; }
[ -x "$bin" ] || { echo "replay-day: no binary $bin" >&2; exit 1; }

name=$day${seconds:+-${seconds}s}
out=$root/derived/fresh-day/$name
mkdir -p "$root/derived/fresh-day"
mkdir "$out"   # a folder that exists is refused

# An installed copy, so the hashed binary is the one that ran.
cp "$bin" "$out/regional-scale-load"
( cd "$out" && sha256sum regional-scale-load > binary.sha256 )
sha256sum "$snapshot" > "$out/snapshot.sha256"
git -C "$repo" rev-parse HEAD > "$out/source-commit.txt" 2>/dev/null || true

export OPENATCA_DATA=$root
status=0
"$out/regional-scale-load" --whole-nas --gate --pace --progress \
    --clip "$clip" --snapshot "$snapshot" ${seconds:+--to "$seconds"} \
    --out "$out" --hourly "$out/hourly.tsv" > "$out/report.txt" 2> "$out/run.log" || status=$?
echo "$status" > "$out/exit-status"
exit "$status"

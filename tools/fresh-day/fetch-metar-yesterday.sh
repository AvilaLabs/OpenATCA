#!/usr/bin/env bash
# The daily METAR fetch (row w2-66): yesterday's UTC day, once, through fetch-metar-day.sh. It is
# what the timer runs. A day whose folder already holds its reports is left alone, so a second
# start the same day does nothing; a day that is not over is refused by fetch-metar-day.sh itself.
# The station list is every online station inside the day's box (314 on the days so far); a day
# with a different count is kept and named in STATIONS_DIFFER beside it, never trimmed or padded.
#
# usage: fetch-metar-yesterday.sh [--root DIR] [--stations N]
# Exit: 0 done or already there; 1 the fetch failed; 2 usage. Local only; nothing here goes to GitHub.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${OA_DATA:-$HOME/Documents/Avila-Labs/openatca-data}
expect=314
while [ $# -gt 0 ]; do
    case $1 in
        --root) root=${2:?--root needs a value}; shift 2 ;;
        --stations) expect=${2:?--stations needs a value}; shift 2 ;;
        *) echo "fetch-metar-yesterday: unknown option $1" >&2; exit 2 ;;
    esac
done
day=$(date -u -d 'yesterday' +%Y.%m.%d)
out=$root/raw/metar/$day
if [ -s "$out/metar-$day.csv" ]; then
    echo "fetch-metar-yesterday: $day is already in $out"
    exit 0
fi
# A folder left by a fetch that failed holds SKIPPED and no reports: it is moved aside, not
# overwritten, so the failure stays on record and the day can be fetched again.
if [ -e "$out" ]; then
    mv "$out" "$out.failed-$(date -u +%Y%m%dT%H%M%SZ)"
fi
"$here/fetch-metar-day.sh" --day "$day" --root "$root"
count=$(wc -l < "$out/stations.txt")
if [ "$count" -ne "$expect" ]; then
    echo "$day: $count stations, expected $expect" > "$out/STATIONS_DIFFER"
    echo "fetch-metar-yesterday: $day has $count stations, expected $expect" >&2
fi

#!/usr/bin/env bash
# Fetch one UTC day of METAR and SPECI reports for the ZJX area from the Iowa Environmental Mesonet
# archive (row w2-66). The stations are the online ones of the southeast state networks whose
# coordinates lie inside the box of the day's adsb.lol cut. About 0.6 MB a day.
#
# usage: fetch-metar-day.sh --day YYYY.MM.DD [--root DIR] [--box LAT0,LAT1,LON0,LON1]
# Writes <root>/raw/metar/<day>/metar-<day>.csv (station,valid,metar; valid is UTC), stations.txt and
# SOURCE.txt with the URL, the time and the SHA-256. Refuses a folder that exists. The day must be
# over (UTC). Exit: 0 done; 1 failure; 2 usage. Local only; nothing here goes to GitHub.
set -euo pipefail

root=${OA_DATA:-$HOME/Documents/Avila-Labs/openatca-data}
day=""
box=26.5,35.3556,-88.525,-76.2794
while [ $# -gt 0 ]; do
    case $1 in
        --day) day=${2:?}; shift 2 ;;
        --root) root=${2:?}; shift 2 ;;
        --box) box=${2:?}; shift 2 ;;
        *) echo "fetch-metar-day: unknown option $1" >&2; exit 2 ;;
    esac
done
case $day in [0-9][0-9][0-9][0-9].[0-9][0-9].[0-9][0-9]) ;; *) echo "fetch-metar-day: --day YYYY.MM.DD" >&2; exit 2 ;; esac
ymd=${day//./-}
next=$(date -u -d "$ymd + 1 day" +%F)
[ "$(date -u +%s)" -ge "$(date -u -d "$next 00:00:00" +%s)" ] || { echo "fetch-metar-day: $day is not over yet" >&2; exit 2; }
out=$root/raw/metar/$day
mkdir -p "$root/raw/metar"
mkdir "$out"
fail() { echo "fetch-metar-day: $*" > "$out/SKIPPED"; echo "fetch-metar-day: $*" >&2; exit 1; }

: > "$out/stations.txt"
for net in FL GA SC AL NC MS TN; do
    curl -sf "https://mesonet.agron.iastate.edu/geojson/network/${net}_ASOS.geojson" -o "$out/net-$net.json" || fail "station list $net"
    python3 -I - "$out/net-$net.json" "$box" >> "$out/stations.txt" <<'PY' || fail "station list $net unreadable"
import json, sys
la0, la1, lo0, lo1 = (float(v) for v in sys.argv[2].split(","))
for f in json.load(open(sys.argv[1]))["features"]:
    lon, lat = f["geometry"]["coordinates"][:2]
    if f["properties"].get("online") and la0 <= lat <= la1 and lo0 <= lon <= lo1:
        print(f["id"])
PY
    rm -f "$out/net-$net.json"
done
sort -u -o "$out/stations.txt" "$out/stations.txt"
[ -s "$out/stations.txt" ] || fail "no stations in the box"
query=""
while read -r s; do query="$query&station=$s"; done < "$out/stations.txt"
url="https://mesonet.agron.iastate.edu/cgi-bin/request/asos.py?data=metar&year1=${ymd%%-*}&month1=$((10#${ymd:5:2}))&day1=$((10#${ymd:8:2}))&year2=${next%%-*}&month2=$((10#${next:5:2}))&day2=$((10#${next:8:2}))&tz=Etc/UTC&format=onlycomma&latlon=no&missing=empty&trace=T&direct=no&report_type=3&report_type=4"
curl -sf "$url$query" -o "$out/metar-$day.csv" || fail "download"
rows=$(( $(wc -l < "$out/metar-$day.csv") - 1 ))
[ "$rows" -gt 0 ] || fail "no reports"
{
    echo "Iowa Environmental Mesonet ASOS/METAR archive, UTC day $day"
    echo "URL: $url&station=<$(wc -l < "$out/stations.txt") stations, see stations.txt>"
    echo "Downloaded: $(date -u '+%Y-%m-%d %H:%M') UTC (curl, plain), approved by Connor 9 Dec 2026."
    echo "Reports: $rows; SHA-256: $(sha256sum "$out/metar-$day.csv" | cut -d' ' -f1)"
    echo "Local only: not for GitHub."
} > "$out/SOURCE.txt"
echo "$day: $rows reports, $(stat -c %s "$out/metar-$day.csv") bytes, $(wc -l < "$out/stations.txt") stations"

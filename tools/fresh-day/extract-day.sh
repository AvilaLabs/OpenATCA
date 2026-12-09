#!/bin/bash
# The reference of one finished day (row w2-66): copy the day's STDDS capture out of the prune's
# reach, make the compact extract, check it by reading both again, and only then release the copy.
# The capture keeps only its newest three days, so run this as soon as a day has ended.
#
# usage: extract-day.sh --day YYYYMMDD [--root DIR] [--bin FILE]
#
# The copy is a real copy, not a hard link: the sealed-data guard refuses an input with more than
# one name. A copy of 8.9 GB is held until the check passes, then deleted.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
root=${OPENATCA_DATA:?set OPENATCA_DATA to the data folder}
bin=$repo/target/release/extract-stdds
day=""
while [ $# -gt 0 ]; do
    case $1 in
        --day) day=${2:?--day needs a value}; shift 2 ;;
        --root) root=${2:?--root needs a value}; shift 2 ;;
        --bin) bin=${2:?--bin needs a value}; shift 2 ;;
        *) echo "extract-day: unknown option $1" >&2; exit 2 ;;
    esac
done
case $day in [0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9]) ;; *) echo "extract-day: --day YYYYMMDD" >&2; exit 2 ;; esac
src=$root/scds/stdds-day-$day
hold=$root/derived/fresh-day/stdds-hold/$day.copy
out=$root/derived/fresh-day/stdds-extract/$day
[ -d "$src/rec" ] || { echo "extract-day: no capture $src" >&2; exit 1; }
[ -x "$bin" ] || { echo "extract-day: no binary $bin" >&2; exit 1; }
mkdir -p "$root/derived/fresh-day/stdds-hold" "$root/derived/fresh-day/stdds-extract"
export OPENATCA_DATA=$root
[ -d "$hold" ] || cp -r --no-preserve=links "$src" "$hold"
[ -d "$out" ] || "$bin" --in "$hold" --out "$out"
"$bin" --in "$hold" --out "$out" --check | tee "$out.check.log"
cp -r "$hold/log" "$out/log" 2>/dev/null || true
rm -rf "$hold"
echo "released $(date -u +%FT%TZ): extract checked" > "$out/RELEASED"

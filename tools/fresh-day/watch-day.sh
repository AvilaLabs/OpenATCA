#!/usr/bin/env bash
# Watches a running day replay and stops its unit on a missed deadline or a resident memory over
# the limit (row w2-66). The replay says MISSED DEADLINE on its error stream at once and prints
# its resident memory every ten updates; this reads that log every half minute.
#
# usage: watch-day.sh --day YYYY.MM.DD [--rss-mib N] [--root DIR]
# On a trip it writes ALERT in the day's folder with the cause and stops fresh-day-replay@DAY.
set -euo pipefail
root=${OA_DATA:-$HOME/Documents/Avila-Labs/openatca-data}
limit=1024
day=""
while [ $# -gt 0 ]; do
    case $1 in
        --day) day=${2:?--day needs a value}; shift 2 ;;
        --rss-mib) limit=${2:?--rss-mib needs a value}; shift 2 ;;
        --root) root=${2:?--root needs a value}; shift 2 ;;
        *) echo "watch-day: unknown option $1" >&2; exit 2 ;;
    esac
done
[ -n "$day" ] || { echo "watch-day: --day YYYY.MM.DD" >&2; exit 2; }
dir=$root/derived/fresh-day/$day
until [ -f "$dir/run.log" ]; do sleep 10; done
while systemctl --user is-active --quiet "fresh-day-replay@$day.service"; do
    cause=""
    if grep -q '^MISSED DEADLINE' "$dir/run.log"; then
        cause="$(grep -m1 '^MISSED DEADLINE' "$dir/run.log")"
    else
        rss=$(grep -o 'rss [0-9]* MiB' "$dir/run.log" | tail -n 1 | tr -dc '0-9')
        if [ -n "${rss:-}" ] && [ "$rss" -gt "$limit" ]; then cause="resident memory $rss MiB over $limit MiB"; fi
    fi
    if [ -n "$cause" ]; then
        echo "$(date -u +%FT%TZ) $cause" > "$dir/ALERT"
        systemctl --user stop "fresh-day-replay@$day.service"
        exit 1
    fi
    sleep 30
done

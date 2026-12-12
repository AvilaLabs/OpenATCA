#!/usr/bin/env bash
# Replay one cut adsb.lol day at one-times pace through the whole-NAS session path on the real ZJX
# adaptation snapshot (row w2-66). A whole day takes a day: run it as a user unit, see
# fresh-day-replay.service.example.
#
# usage: replay-day.sh --day YYYY.MM.DD [--then-day YYYY.MM.DD ...] [--from N] [--seconds N] [--root DIR]
#                      [--snapshot FILE] [--bin FILE] [--no-commands] [--memory-series] [--sampler]
#
# With --then-day (repeatable, in order) the days are one session: one process, one clock, one input
# log and audit chain from the first day to the last, with the clock running on across midnight.
# The days must be consecutive; a gap or an overlap between two cuts is refused, naming both,
# before the run starts. The folder is <day>-to-<last day>. --from N starts N seconds into the
# first day and --seconds N ends the run N seconds into it, so a seam can be run alone.
#
# Reads <root>/raw/adsblol/<day>/zjx-<day>.oaf (made by fetch-adsblol-day.sh) and writes a new
# folder <root>/derived/fresh-day/<day>[-<n>s] holding the binary's SHA-256, the snapshot's,
# updates.csv, margins.csv and hourly.tsv (appended as the run goes, flushed each hour),
# report.txt, not-run.txt (the nets that did not do their work, with the reason) and run.log.
# Refuses a folder that exists. A run that fails, or cannot start, leaves SKIPPED with the cause.
# Exit code: 0 finished with every deadline met, 1 a deadline missed or the run failed, 2 usage.
set -euo pipefail

root=${OA_DATA:-$HOME/Documents/Avila-Labs/openatca-data}
repo=$(cd "$(dirname "$0")/../.." && pwd)
bin=$repo/target/release/regional-scale-load
snapshot=""
day=""
then_days=()
from=""
commands=1
memory_series=0
sampler=0
seconds=""
while [ $# -gt 0 ]; do
    case $1 in
        --day) day=${2:?--day needs a value}; shift 2 ;;
        --then-day) then_days+=("${2:?--then-day needs a value}"); shift 2 ;;
        --from) from=${2:?--from needs a value}; shift 2 ;;
        --seconds) seconds=${2:?--seconds needs a value}; shift 2 ;;
        --root) root=${2:?--root needs a value}; shift 2 ;;
        --snapshot) snapshot=${2:?--snapshot needs a value}; shift 2 ;;
        --bin) bin=${2:?--bin needs a value}; shift 2 ;;
        --no-commands) commands=0; shift ;;
        --memory-series) memory_series=1; shift ;;
        --sampler) sampler=1; shift ;;
        *) echo "replay-day: unknown option $1" >&2; exit 2 ;;
    esac
done
case $day in [0-9][0-9][0-9][0-9].[0-9][0-9].[0-9][0-9]) ;; *) echo "replay-day: --day YYYY.MM.DD" >&2; exit 2 ;; esac
[ -z "$snapshot" ] && snapshot=$root/derived/airspace/zjx-2026-10-29.v3.snap
for d in "${then_days[@]}"; do
    case $d in [0-9][0-9][0-9][0-9].[0-9][0-9].[0-9][0-9]) ;; *) echo "replay-day: --then-day YYYY.MM.DD" >&2; exit 2 ;; esac
done
clip=$root/raw/adsblol/$day/zjx-$day.oaf
name=$day${then_days[0]:+-to-${then_days[${#then_days[@]}-1]}}${from:+-from${from}}${seconds:+-${seconds}s}
out=$root/derived/fresh-day/$name
mkdir -p "$root/derived/fresh-day"
mkdir "$out"   # a folder that exists is refused

# A day that cannot be replayed is skipped, and the skip is written in its folder with the cause;
# grading counts it as a missing day.
skip() { echo "$*" > "$out/SKIPPED"; echo "replay-day: skipped: $*" >&2; exit 1; }
[ -f "$root/raw/adsblol/$day/CUT_COMPLETE" ] && [ -f "$clip" ] || skip "no finished cut for $day"
then_args=()
for d in "${then_days[@]}"; do
    [ -f "$root/raw/adsblol/$d/CUT_COMPLETE" ] && [ -f "$root/raw/adsblol/$d/zjx-$d.oaf" ] || skip "no finished cut for $d"
    then_args+=(--then "$root/raw/adsblol/$d/zjx-$d.oaf")
done
[ -f "$snapshot" ] || skip "no snapshot $snapshot"
[ -x "$bin" ] || skip "no binary $bin"

# An installed copy, so the hashed binary is the one that ran.
cp "$bin" "$out/regional-scale-load"
( cd "$out" && sha256sum regional-scale-load > binary.sha256 )
sha256sum "$snapshot" > "$out/snapshot.sha256"
git -C "$repo" rev-parse HEAD > "$out/source-commit.txt" 2>/dev/null || true

export OPENATCA_DATA=$root
status=0
# One command every ten seconds, with the input log kept as a rolling two-hour window (row w2-66).
cmd_args=()
mem_args=()
if [ "$memory_series" = 1 ]; then mem_args=(--memory-series); fi
if [ "$commands" = 1 ]; then mkdir "$out/input-log"; cmd_args=(--commands "$out/input-log"); fi
"$out/regional-scale-load" --whole-nas --daily --pace --progress \
    --clip "$clip" ${then_args[@]+"${then_args[@]}"} --snapshot "$snapshot" ${from:+--from "$from"} ${seconds:+--to "$seconds"} \
    --record "$out" --grade-files "${mem_args[@]}" "${cmd_args[@]}" > "$out/report.txt" 2> "$out/run.log" &
child=$!
# The load that is not the run's own, a line a second, until the run ends (pressure-sample.sh).
if [ "$sampler" = 1 ]; then "$(dirname "$0")/pressure-sample.sh" "$out/pressure.tsv" "$child" & fi
# The unit's stop reaches this shell only: pass it on, so the replay is not left running.
trap 'kill "$child" 2>/dev/null || true' TERM INT
wait "$child" || status=$?
if [ "$status" -gt 128 ]; then wait "$child" 2>/dev/null || true; fi
echo "$status" > "$out/exit-status"
[ "$status" = 0 ] || echo "the run exited $status: $(tail -n 3 "$out/run.log" | tr '\n' ' ')" > "$out/SKIPPED"
exit "$status"

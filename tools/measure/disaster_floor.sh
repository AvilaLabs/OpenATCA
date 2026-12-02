#!/usr/bin/env bash
# Disaster floor (row w5-12): how many aircraft the analysis session (tracking, conflict alert,
# terrain warning, no drawing) sustains on 1 core and a small memory limit.
# Real time = each 1 s frame finishes in under 1 s at p99 (frame compute p99 < 1000 ms).
# CPU: taskset -c 0. Memory: a systemd user scope with MemoryMax (an RSS+cache cgroup limit,
# swap off), falling back to prlimit --as (an address-space limit, NOT the same as RSS).
# Build first: cargo +1.89.0 build --release --locked -p oa-regional-session --bin regional-scale-load
# A run that sets a loss counter (a track refused for capacity, a row dropped) is not a pass.
# Usage: disaster_floor.sh [-b BIN] [-s SECONDS] [-m "64 128 256"] [-n "500 1000 ..."]
set -u
: "${OPENATCA_DATA:?set OPENATCA_DATA to a data root (the sealed-window guard reads it)}"
export OPENATCA_DATA
BIN=target/release/regional-scale-load
SECONDS_RUN=120
MEMS="64 128 256"
NS="500 1000 2000 4000 7000 10000"
while getopts b:s:m:n: o; do
  case $o in b) BIN=$OPTARG;; s) SECONDS_RUN=$OPTARG;; m) MEMS=$OPTARG;; n) NS=$OPTARG;; *) exit 2;; esac
done
if systemd-run --user --scope --quiet -p MemoryMax=64M true 2>/dev/null; then LIMIT=cgroup; else LIMIT=prlimit; fi
echo "# limit method: $LIMIT; core: taskset -c 0; seconds per run: $SECONDS_RUN"
grep -m1 'model name' /proc/cpuinfo | sed 's/^/# /'
printf '# commit: %s\n' "$(git rev-parse --short HEAD)"
printf 'mem_mb\taircraft\tload1\tresult\tp99_ms\tmax_ms\tpeak_rss_mib\n'
for m in $MEMS; do
  for n in $NS; do
    load=$(cut -d' ' -f1 /proc/loadavg)
    out=$(mktemp)
    if [ "$LIMIT" = cgroup ]; then
      systemd-run --user --scope --quiet -p MemoryMax="${m}M" -p MemorySwapMax=0 -- \
        taskset -c 0 "$BIN" --variant conus --aircraft "$n" --seconds "$SECONDS_RUN" --msaw >"$out" 2>"$out.err"
    else
      prlimit --as=$((m * 1024 * 1024)) taskset -c 0 "$BIN" --variant conus --aircraft "$n" \
        --seconds "$SECONDS_RUN" --msaw >"$out" 2>"$out.err"
    fi
    rc=$?
    p99=$(awk '/^ *frame compute ms/{for(i=1;i<=NF;i++)if($i=="p99")print $(i+1)}' "$out")
    mx=$(awk '/^ *frame compute ms/{print $NF}' "$out")
    rss=$(awk '/peak RSS MiB/{print $NF}' "$out")
    if [ $rc -ne 0 ] || [ -z "$p99" ]; then res="FAIL_memory_or_error(rc=$rc)"
    elif grep -q 'LOSS' "$out"; then res=LOSS_counter_set
    elif awk -v p="$p99" 'BEGIN{exit !(p < 1000)}'; then res=real_time
    else res=MISS_real_time; fi
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$m" "$n" "$load" "$res" "${p99:--}" "${mx:--}" "${rss:--}"
    rm -f "$out" "$out.err"
    case $res in real_time) ;; *) break;; esac
  done
done

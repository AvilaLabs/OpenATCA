#!/usr/bin/env bash
# Writes one line a second to FILE while it runs: UTC time, the kernel's cumulative stall time in
# microseconds for IO (some, full) and CPU (some), the number of processes named cargo, rustc, node
# or chrome. Lets a stall in a paced run be matched with load
# that was not the run's own (row w2-66). Run beside the replay; stops when the replay's pid ends.
#
# usage: pressure-sample.sh FILE PID
set -euo pipefail
out=${1:?usage: pressure-sample.sh FILE PID}
pid=${2:?usage: pressure-sample.sh FILE PID}
echo "utc	io_some_us	io_full_us	cpu_some_us	builders" > "$out"
while kill -0 "$pid" 2>/dev/null; do
    io_some=$(awk '/^some/{sub("total=","",$5); print $5}' /proc/pressure/io)
    io_full=$(awk '/^full/{sub("total=","",$5); print $5}' /proc/pressure/io)
    cpu_some=$(awk '/^some/{sub("total=","",$5); print $5}' /proc/pressure/cpu)
    builders=$(ps -eo comm= | awk '$1=="cargo"||$1=="rustc"||$1=="node"||$1 ~ /^chrom/{n++}END{print n+0}')
    printf '%s\t%s\t%s\t%s\t%s\n' "$(date -u +%T)" "$io_some" "$io_full" "$cpu_some" "$builders" >> "$out"
    sleep 1
done

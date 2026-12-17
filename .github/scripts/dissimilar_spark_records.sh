#!/usr/bin/env bash
# Writes the SPARK thread's output records for the frozen synthetic conflict vectors to one file, so
# two runners (x86-64 and arm64) can be compared byte for byte. Reads no FAA data.
#
# usage: dissimilar_spark_records.sh SPARK_BIN DIS_VECTORS_BIN OUT_FILE
#
# Same layout as dissimilar_vector_records.sh: for each vector the SHA-256 of its generated input, then
# the thread's records with the heartbeat lines and the wall-clock fields of the H lines removed (the
# only values that depend on the run and not on the input).
set -euo pipefail
spark=${1:?SPARK thread binary}
vectors=${2:?dis-vectors binary}
out=${3:?output file}
here=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
"$vectors" write "$here/dissimilar/vectors/VECTORS.txt" "$work"
: > "$out"
for f in "$work"/*.oaf; do
  id=$(basename "$f" .oaf)
  echo "## $id input $(sha256sum < "$f" | cut -d' ' -f1)" >> "$out"
  "$spark" --input "$f" --out "$work/$id.dis"
  grep -v '^K ' "$work/$id.dis" \
    | sed -E 's/^(H) wall_ms=[0-9]+ input_age_ms=[0-9]+ cycle_us=[0-9]+/\1/' >> "$out"
done
sha256sum < "$out" | cut -d' ' -f1

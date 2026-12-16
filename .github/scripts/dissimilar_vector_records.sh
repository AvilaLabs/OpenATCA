#!/usr/bin/env bash
# Writes the dissimilar thread's output records for the frozen synthetic conflict vectors to one file,
# so two runners (x86-64 and arm64) can be compared byte for byte. Reads no FAA data.
#
# usage: dissimilar_vector_records.sh TARGET_DIR OUT_FILE   (TARGET_DIR holds release/dis-thread and release/dis-vectors)
#
# For each vector: the SHA-256 of its generated input, then the thread's records with the wall-clock
# fields removed (the heartbeat lines and the first three fields of each H line are the only values
# that depend on the run and not on the input).
set -euo pipefail
target=${1:?target dir}
out=${2:?output file}
here=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
"$target/release/dis-vectors" write "$here/dissimilar/vectors/VECTORS.txt" "$work"
: > "$out"
for f in "$work"/*.oaf; do
  id=$(basename "$f" .oaf)
  echo "## $id input $(sha256sum < "$f" | cut -d' ' -f1)" >> "$out"
  "$target/release/dis-thread" --input "$f" --out "$work/$id.dis"
  grep -v '^K ' "$work/$id.dis" \
    | sed -E 's/^(H) wall_ms=[0-9]+ input_age_ms=[0-9]+ cycle_us=[0-9]+/\1/' >> "$out"
done
sha256sum < "$out" | cut -d' ' -f1

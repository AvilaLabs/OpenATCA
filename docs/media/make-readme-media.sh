#!/bin/bash
# Regenerates docs/media/scope.png and docs/media/scope.gif from fully synthetic inputs.
#
#   docs/media/make-readme-media.sh
#
# 1. The example `readme_media` writes an invented airspace snapshot and an invented ADS-B clip
#    (no FAA data; seeded, so the same files every run).
# 2. The release `oa-scope-replay` draws 30 frames, one every 2 s, 1280x800. `--key-present-only`
#    keeps the colour key to what each frame shows (a product frame lists every entry).
# 3. ImageMagick (a local tool, not a dependency of the repository) makes the PNG and the GIF.
#
# CARGO may name the cargo command to use, for example `CARGO="cargo +1.89.0"`.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
cargo_cmd="${CARGO:-cargo}"
work="${WORK:-$(mktemp -d)}"
mkdir -p "$work"
png_frame="${PNG_FRAME:-16}"   # frame index of the still (2 s a frame from the 300 s start): alert open, both blocks readable

# Where the synthetic clip is centred, the window and the view. Keep in step with the example.
centre="40.0,-100.0"
start=1794773100   # clip start + 300 s
range_nm=32

$cargo_cmd build --release -p oa-scope-replay --bins --examples
target="${CARGO_TARGET_DIR:-$root/target}/release"

"$target/examples/readme_media" "$work/synthetic.snap" "$work/synthetic.oaf"

rm -rf "$work/frames"
"$target/oa-scope-replay" \
    --snapshot "$work/synthetic.snap" --adsb "$work/synthetic.oaf" \
    --centre "$centre" --range-nm "$range_nm" --size 1280x800 \
    --start "$start" --duration-s 60 --step-s 2 --warmup-s 120 --key-present-only \
    --out-dir "$work/frames" | tee "$work/replay-report.txt"
grep -q '^loss     none' "$work/replay-report.txt" || { echo "the replay reported a loss" >&2; exit 1; }

mkdir -p docs/media
frame="$(printf '%s/frames/frame-%04d.ppm' "$work" "$png_frame")"
/usr/bin/magick "$frame" -colors 64 -define png:compression-level=9 docs/media/scope.png
/usr/bin/magick -delay 20 -loop 0 "$work"/frames/frame-*.ppm \
    -resize 960x -colors 48 -dither None -layers OptimizePlus docs/media/scope.gif
ls -l docs/media/scope.png docs/media/scope.gif

#!/bin/bash
# Regenerates docs/media/whole-nas-hour.gif from the public recorded hour.
#
#   OPENATCA_DATA=/path/to/data-root docs/media/make-whole-nas-media.sh
#
# 1. .github/scripts/real_hour.py fetches the recorded hour pinned in validation/real-hour/PIN
#    (adsb.lol, 17 Nov 2026, 21:00Z to 22:00Z, ODbL 1.0) and checks its SHA-256.
# 2. The release `regional-scale-load --whole-nas` runs the hour with every net that works without
#    flight plans and saves one text-free picture (`--frames-view post`) every 10 updates.
# 3. ImageMagick (a local tool, not a dependency of the repository) captions each picture with its
#    recording time and live track count from frames.csv, keeps every second picture, and makes
#    the GIF: 180 frames, 640x360, 16 colours, 0.12 s a frame (the hour at about 167 times real
#    speed). No fuzz in the layer optimisation, so no old position lingers in a later frame.
#
# CARGO may name the cargo command to use, for example `CARGO="cargo +1.89.0"`.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
cargo_cmd="${CARGO:-cargo}"
work="${WORK:-$(mktemp -d)}"
mkdir -p "$work/clip" "$work/frames" "$work/out" "$work/cap"
font="${FONT:-/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf}"

$cargo_cmd build --release -p oa-regional-session --bin regional-scale-load
target="${CARGO_TARGET_DIR:-$root/target}/release"
clip="$(python3 .github/scripts/real_hour.py fetch "$work/clip")"

"$target/regional-scale-load" --whole-nas --clip "$clip" --frames-dir "$work/frames" \
  --frames-every 10 --frames-view post --out "$work/out" > "$work/run.out"

tail -n +2 "$work/frames/frames.csv" | while IFS=, read -r n _update time live _ca; do
  [ $((n % 2)) -eq 0 ] || continue
  f=$(printf '%06d' "$n")
  magick "$work/frames/frame-$f.ppm" -resize 960x540 \
    -fill 'rgba(10,13,17,0.88)' -draw 'roundrectangle 8,8 352,64 6,6' \
    -draw 'roundrectangle 742,520 954,536 3,3' \
    -font "$font" -fill '#7EE2B8' -pointsize 18 -annotate +18+32 "17 NOV 2026  ${time:11:8} UTC" \
    -pointsize 15 -annotate +18+55 "$(printf "%'d" "$live") aircraft tracked every second" \
    -fill '#6E7B83' -pointsize 11 -gravity SouthEast -annotate +10+6 'Traffic data: adsb.lol (ODbL)' \
    "$work/cap/c-$f.png"
done

magick -delay 12 -loop 0 "$work"/cap/c-*.png -resize 640x360 -dither None -colors 16 \
  -layers Optimize docs/media/whole-nas-hour.gif
echo "docs/media/whole-nas-hour.gif written; run report in $work/run.out"

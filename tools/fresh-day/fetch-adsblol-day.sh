#!/usr/bin/env bash
# Fetch one adsb.lol day archive, cut it to a center's area (ZJX + F11 when none is named) and keep
# only the cut (row w2-66).
#
# usage: fetch-adsblol-day.sh [--day YYYY.MM.DD] [--root DIR] [--arb-seg FILE | --box LAT0,LAT1,LON0,LON1]
#                             [--clip BIN] [--margin DEG] [--resume] [--pin FILE] [--center ID]
#
# The day defaults to the previous UTC day. The archive is the GitHub release
# adsblol/globe_history_2026 `v<day>-planes-readsb-prod-0`, two split tar parts (.aa, .ab),
# licence ODbL 1.0. Both parts go into a new folder <root>/<day>/ (an existing folder is refused
# unless --resume, which continues a partly fetched day), their SHA-256 is recorded, and
# `oa-adsb-clip` cuts them to the area and the UTC day. Only when the cut is checked are the tars
# deleted; the cut, its .source sidecar and the hashes stay.
#
# The area is the bounding box of the center's boundary points (`ARB_SEG` of the NASR CSV
# subscription, LOCATION_ID the center, the HIGH and LOW structures) widened by --margin degrees (default 0.5). The
# Orlando TRACON (F11) lies inside that box (NASR has no separate F11 boundary).
#
# With --box the area is given and no NASR file is read (a CI job has none). With --pin FILE the SHA-256
# of the two tar parts must be the ones in FILE (the lines of a SHA256SUMS.tars) or the cut is not made.
# The sealed-window guard of the clip must report 0 rows dropped, or the day is refused.
#
# Exit: 0 done; 2 the release is not published yet (retry later); 1 any other failure.
# Needs only bash, curl, awk, sha256sum, date and stat.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
data=${OA_DATA:-$HOME/Documents/Avila-Labs/openatca-data}
day=$(date -u -d yesterday +%Y.%m.%d)
root=$data/raw/adsblol
arb=""
box=""
pin=""
clip=$repo/target/release/oa-adsb-clip
# The clip tool refuses every path until it knows the data root (sealed-window guard).
export OPENATCA_DATA=$data
margin=0.5
resume=0
center=ZJX

while [ $# -gt 0 ]; do
    case $1 in
        --day) day=${2:?--day needs a value}; shift 2 ;;
        --root) root=${2:?--root needs a value}; shift 2 ;;
        --arb-seg) arb=${2:?--arb-seg needs a value}; shift 2 ;;
        --box) box=${2:?--box needs a value}; shift 2 ;;
        --pin) pin=${2:?--pin needs a value}; shift 2 ;;
        --clip) clip=${2:?--clip needs a value}; shift 2 ;;
        --center) center=${2:?--center needs a value}; shift 2 ;;
        --margin) margin=${2:?--margin needs a value}; shift 2 ;;
        --resume) resume=1; shift ;;
        -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
        *) echo "fetch-adsblol-day: unknown option $1" >&2; exit 1 ;;
    esac
done

die() { echo "fetch-adsblol-day: $*" >&2; exit 1; }
log() { printf '%s %s\n' "$(date -u +%FT%TZ)" "$*" | tee -a "$out/fetch.log" >&2; }

case $day in [0-9][0-9][0-9][0-9].[0-9][0-9].[0-9][0-9]) ;; *) die "bad --day $day" ;; esac
case $center in Z[A-Z][A-Z]) ;; *) die "bad --center $center" ;; esac
name_of_cut=$(printf %s "$center" | tr A-Z a-z)
case $margin in ''|*[!0-9.]*) die "bad --margin $margin" ;; esac
[ -x "$clip" ] || die "no clip binary at $clip (cargo build --release -p oa-adsb --bin oa-adsb-clip)"

# Latest NASR cycle on disk unless one is named, or the box is given.
if [ -z "$box" ] && [ -z "$arb" ]; then
    arb=$(ls -d "$data"/raw/nasr-*/x/ARB_SEG.csv 2>/dev/null | sort | tail -n 1 || true)
fi
[ -n "$box" ] || [ -f "$arb" ] || die "no ARB_SEG.csv (give --arb-seg or --box)"
[ -z "$pin" ] || [ -f "$pin" ] || die "no pin file $pin"

# The UTC day as Unix seconds, for the cut window [from, to).
ymd=${day//./-}
from=$(date -u -d "$ymd 00:00:00" +%s) || die "bad day $day"
to=$((from + 86400))

# The box from the NASR boundary points: ALTITUDE is column 5, LAT_DECIMAL column 12,
# LONG_DECIMAL column 17.
[ -n "$box" ] || box=$(awk -F, -v m="$margin" -v center="$center" '
    { id = $3; gsub(/"/, "", id); level = $5; gsub(/"/, "", level) }
    id == center && (level == "HIGH" || level == "LOW") {
        la = $12 + 0; lo = $17 + 0
        if (!n++ || la < a) a = la
        if (la > b || n == 1) b = la
        if (n == 1 || lo < c) c = lo
        if (n == 1 || lo > d) d = lo
    }
    END { if (n) printf "%.4f,%.4f,%.4f,%.4f", a - m, b + m, c - m, d + m }' "$arb")
[ -n "$box" ] || die "no $center boundary points in $arb"
case $box in *[!0-9.,-]*) die "bad --box $box" ;; esac

out=$root/$day
if [ -e "$out" ] && [ "$resume" = 0 ]; then die "$out exists (use --resume to continue it)"; fi
mkdir -p "$out"
[ ! -e "$out/CUT_COMPLETE" ] || die "$out is already cut"

base=https://github.com/adsblol/globe_history_2026/releases/download/v$day-planes-readsb-prod-0
name=v$day-planes-readsb-prod-0.tar
log "day $day box $box window $from..$to arb ${arb:-none}"

# Remote sizes first; 404 means the release is not published yet.
declare -A want
for p in aa ab; do
    code=$(curl -sIL -o "$out/.head.$p" -w '%{http_code}' "$base/$name.$p" || true)
    if [ "$code" != 200 ]; then
        rm -f "$out/.head.$p"
        if [ "$code" = 404 ]; then log "release $day not published yet"; exit 2; fi
        die "HEAD $name.$p returned $code"
    fi
    want[$p]=$(awk 'tolower($1) == "content-length:" { v = $2 + 0 } END { printf "%d", v }' "$out/.head.$p")
    rm -f "$out/.head.$p"
    [ "${want[$p]}" -gt 0 ] || die "no size for $name.$p"
done

for p in aa ab; do
    f=$out/$name.$p
    if [ -f "$f" ] && [ "$(stat -c %s "$f")" = "${want[$p]}" ]; then
        log "have $name.$p"
    else
        log "fetch $name.$p (${want[$p]} bytes)"
        curl -fL --retry 5 --retry-delay 30 -C - -o "$f" -s -S "$base/$name.$p"
    fi
    got=$(stat -c %s "$f")
    [ "$got" = "${want[$p]}" ] || die "$name.$p is $got bytes, expected ${want[$p]}"
done

( cd "$out" && sha256sum "$name.aa" "$name.ab" > SHA256SUMS.tars )
log "tars hashed: $(tr '\n' ' ' < "$out/SHA256SUMS.tars")"
if [ -n "$pin" ] && ! cmp -s "$out/SHA256SUMS.tars" "$pin"; then
    die "the tars' SHA-256 are not the pinned ones in $pin (the tars are kept)"
fi

cut=$out/$name_of_cut-$day.oaf
rm -f "$cut" "$cut.source"
"$clip" --out "$cut" --box "$box" --from "$from" --to "$to" "$out/$name.aa" "$out/$name.ab" \
    2> "$out/clip.log" || { cat "$out/clip.log" >&2; die "oa-adsb-clip failed (the tars are kept)"; }

# The sealed-window guard of the clip tool: a day that loses rows to it is not usable here.
grep -q '^sealed-window rows dropped: 0$' "$out/clip.log" || die "the sealed-window guard did not report 0 rows dropped (the tars are kept)"

# Check the cut before the tars go: the tool exited 0 (a short archive exits 3), the cut and its
# sidecar exist and are not empty, rows were kept, and the cut's hash is recorded.
[ -s "$cut" ] && [ -s "$cut.source" ] || die "the cut or its sidecar is empty (the tars are kept)"
kept=$(sed -n 's/^kept: //p' "$cut.source")
frames=$(sed -n 's/^frames: //p' "$cut.source")
[ "${kept:-0}" -gt 0 ] && [ "${frames:-0}" -gt 0 ] || die "the cut kept no rows (the tars are kept)"
( cd "$out" && sha256sum "$name_of_cut-$day.oaf" > SHA256SUMS.cut )
log "cut $name_of_cut-$day.oaf $(stat -c %s "$cut") bytes, kept $kept rows, $frames frames"

rm -f "$out/$name.aa" "$out/$name.ab"
printf 'source %s\nlicence ODbL 1.0 (adsblol/globe_history_2026)\nbox %s\nwindow_unix %s %s\n' \
    "$base/$name.{aa,ab}" "$box" "$from" "$to" > "$out/CUT_COMPLETE"
log "done; tars deleted"

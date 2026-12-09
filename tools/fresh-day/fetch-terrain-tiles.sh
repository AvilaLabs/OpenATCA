#!/usr/bin/env bash
# Fetch USGS 3DEP 1 arc-second GeoTIFF tiles from the staged-products "current" path, one folder per
# tile with a SOURCE.txt (URL, time, Last-Modified, size, SHA-256), the pattern of the Denver tiles.
# A tile that already has a folder is left alone; a size that differs from the server's is refused.
#
# usage: fetch-terrain-tiles.sh [--root DIR] --lat-from N --lat-to N --lon-from W --lon-to W
#   Tiles are named nLLwLLL (north edge, west edge, whole degrees). Cells the server does not have
#   (open sea) are skipped and listed. Exit: 0 done; 1 a failure; 2 usage.
set -euo pipefail

root=${OA_DATA:-$HOME/Documents/Avila-Labs/openatca-data}
la0=""; la1=""; lo0=""; lo1=""
while [ $# -gt 0 ]; do
    case $1 in
        --root) root=${2:?}; shift 2 ;;
        --lat-from) la0=${2:?}; shift 2 ;;
        --lat-to) la1=${2:?}; shift 2 ;;
        --lon-from) lo0=${2:?}; shift 2 ;;
        --lon-to) lo1=${2:?}; shift 2 ;;
        *) echo "fetch-terrain-tiles: unknown option $1" >&2; exit 2 ;;
    esac
done
[ -n "$la0$la1$lo0$lo1" ] && [ -n "$la0" ] && [ -n "$la1" ] && [ -n "$lo0" ] && [ -n "$lo1" ] || { echo "fetch-terrain-tiles: all four bounds are needed" >&2; exit 2; }
base=https://prd-tnm.s3.amazonaws.com/StagedProducts/Elevation/1/TIFF/current
dir=$root/raw/terrain
fetched=0; absent=""
for la in $(seq "$la0" "$la1"); do
    for lo in $(seq "$lo0" "$lo1"); do
        cell=$(printf 'n%02dw%03d' "$la" "$lo")
        [ -d "$dir/3dep-$cell" ] && continue
        url=$base/$cell/USGS_1_$cell.tif
        head=$(curl -sI "$url") || { echo "fetch-terrain-tiles: HEAD failed for $cell" >&2; exit 1; }
        case $head in HTTP/*" 200"*) ;; *) absent="$absent $cell"; continue ;; esac
        size=$(printf '%s' "$head" | tr -d '\r' | awk 'tolower($1)=="content-length:"{print $2}')
        modified=$(printf '%s' "$head" | tr -d '\r' | sed -n 's/^[Ll]ast-[Mm]odified: //p')
        part=$dir/.3dep-$cell.part
        rm -rf "$part"; mkdir -p "$part"
        curl -sf -o "$part/USGS_1_$cell.tif" "$url" || { echo "fetch-terrain-tiles: download failed for $cell" >&2; exit 1; }
        got=$(stat -c %s "$part/USGS_1_$cell.tif")
        [ "$got" = "$size" ] || { echo "fetch-terrain-tiles: $cell is $got bytes, server says $size" >&2; exit 1; }
        sum=$(sha256sum "$part/USGS_1_$cell.tif" | cut -d' ' -f1)
        {
            echo "USGS 3DEP 1 arc-second DEM, tile $cell, GeoTIFF"
            echo "URL: $url"
            echo "Downloaded: $(date -u '+%Y-%m-%d %H:%M') UTC (curl, plain), approved by Connor 9 Dec 2026."
            echo "Server Last-Modified: $modified"
            echo "Size: $size bytes"
            echo "SHA-256: $sum"
            echo "Terms: USGS 3DEP, public domain (credit USGS requested). Purpose: terrain for the ZJX fresh-day replay (row w2-66). Local only."
        } > "$part/SOURCE.txt"
        mv "$part" "$dir/3dep-$cell"
        fetched=$((fetched + 1))
        echo "fetched $cell $size"
    done
done
echo "done: $fetched fetched; not on the server:${absent:- none}"

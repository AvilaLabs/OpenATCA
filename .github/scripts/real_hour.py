#!/usr/bin/env python3
"""The pinned real recorded hour (validation/real-hour/PIN): fetch it, check it, check a peak against its limit."""
from __future__ import annotations

import hashlib
import subprocess
import sys
from pathlib import Path

PIN_PATH = Path(__file__).resolve().parents[2] / "validation" / "real-hour" / "PIN"
MARGIN_NUM, MARGIN_DEN = 56000, 52544  # the synthetic limit over its measurement
WHOLE_NAS_KEY = "whole_nas_memory_limit_kib"  # the limit of the whole-NAS run (row w2-39), apart from the one-region limit
MISSING = 3  # exit status of `fetch` when the release is not there


def read_pin(path: Path = PIN_PATH) -> dict[str, str]:
    pin: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            key, _, value = line.partition("=")
            pin[key.strip()] = value.strip()
    return pin


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def limit_for(measured_kib: int) -> int:
    """The measurement with the synthetic margin, rounded up to the next 1,000 KiB."""
    scaled = -(-measured_kib * MARGIN_NUM // MARGIN_DEN)
    return -(-scaled // 1000) * 1000


def fetch(out: Path, pin: dict[str, str]) -> int:
    """Downloads the asset, refuses it unless its SHA-256 is the pinned one, unpacks it and checks that too."""
    out.mkdir(parents=True, exist_ok=True)
    asset = out / pin["asset"]
    got = subprocess.run(
        ["gh", "release", "download", pin["tag"], "--pattern", pin["asset"], "--dir", str(out), "--clobber"],
        stdout=sys.stderr,
        check=False,
    )
    if got.returncode != 0 or not asset.is_file():
        print(f"real hour: release {pin['tag']} has no asset {pin['asset']}", file=sys.stderr)
        return MISSING
    found = sha256_of(asset)
    if found != pin["sha256_asset"]:
        print(f"real hour: REFUSED, asset SHA-256 {found} is not the pinned {pin['sha256_asset']}", file=sys.stderr)
        return 1
    subprocess.run(["zstd", "-d", "-q", "--force", str(asset)], check=True)
    oaf = asset.with_suffix("")
    found = sha256_of(oaf)
    if found != pin["sha256_oaf"]:
        print(f"real hour: REFUSED, unpacked SHA-256 {found} is not the pinned {pin['sha256_oaf']}", file=sys.stderr)
        return 1
    print(oaf)
    return 0


def check_peak(measured_kib: int, pin: dict[str, str], allow_unset: bool, key: str = "memory_limit_kib") -> int:
    limit = pin.get(key, "")
    print(f"real hour: peak resident {measured_kib} KiB, limit {limit + ' KiB' if limit else 'not set'}")
    if not limit:
        print(f"real hour: no limit is pinned yet ({key}); from this measurement it would be {limit_for(measured_kib)} KiB")
        return 0 if allow_unset else 1
    return 0 if measured_kib <= int(limit) else 1


def main(argv: list[str]) -> int:
    if len(argv) >= 3 and argv[1] == "fetch":
        return fetch(Path(argv[2]), read_pin())
    if len(argv) >= 3 and argv[1] == "check-peak":
        key = WHOLE_NAS_KEY if "--whole-nas" in argv[3:] else "memory_limit_kib"
        return check_peak(int(argv[2]), read_pin(), "--allow-unset" in argv[3:], key)
    print("usage: real_hour.py fetch DIR | check-peak KIB [--allow-unset] [--whole-nas]", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))

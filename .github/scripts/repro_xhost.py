#!/usr/bin/env python3
"""Cross-host reproducibility check: list the product binaries, hash them, compare two hosts.

`bins` prints the product binaries of the workspace, read from the member manifests (so a new
binary is picked up without editing a list). `hash` records the SHA-256 of each one built under
`target/release` (plus any `--extra name=path` artifact, such as the wasm demo) and fails if one is
missing. `compare` takes the record of each host, fails on any difference or missing entry, and
for each differing ELF prints the sections that differ and the first differing offsets, using
`readelf` from the runner image.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

FIRST_OFFSETS = 8


def _manifest_lines(text: str) -> dict:
    """The few keys this script reads, for hosts whose Python (before 3.11) has no `tomllib`.

    Understands `[package]` `name`/`autobins`, each `[[bin]]` `name`/`path`, and the
    `[workspace]` `members` list (strings, one or many per line); anything else is ignored.
    """
    out: dict = {"package": {}, "bin": [], "workspace": {"members": []}}
    section = ""
    in_members = False
    for raw in text.splitlines():
        line = raw.split("#", 1)[0].strip()
        if in_members:
            out["workspace"]["members"] += re.findall(r'"([^"]*)"', line.split("]", 1)[0])
            in_members = "]" not in line
            continue
        if line.startswith("["):
            section = line
            if section == "[[bin]]":
                out["bin"].append({})
            continue
        key, _, value = line.partition("=")
        key, value = key.strip(), value.strip()
        if section == "[package]" and key == "name":
            out["package"]["name"] = value.strip('"')
        elif section == "[package]" and key == "autobins":
            out["package"]["autobins"] = value == "true"
        elif section == "[[bin]]" and key in ("name", "path"):
            out["bin"][-1][key] = value.strip('"')
        elif section == "[workspace]" and key == "members":
            out["workspace"]["members"] += re.findall(r'"([^"]*)"', value.split("]", 1)[0])
            in_members = "]" not in value
    return out


def _manifest(path: Path) -> dict:
    text = path.read_text(encoding="utf-8")
    try:
        import tomllib
    except ModuleNotFoundError:
        return _manifest_lines(text)
    return tomllib.loads(text)


def package_bins(crate_dir: Path) -> list[str]:
    """Binary names one package builds: explicit `[[bin]]` entries plus the auto-discovered ones."""
    manifest = _manifest(crate_dir / "Cargo.toml")
    name = manifest["package"]["name"]
    explicit = manifest.get("bin", [])
    found = {entry.get("name", name) for entry in explicit}
    taken = {entry.get("path") for entry in explicit if "path" in entry}
    if manifest["package"].get("autobins", True):
        if (crate_dir / "src/main.rs").is_file() and "src/main.rs" not in taken:
            found.add(name)
        bin_dir = crate_dir / "src/bin"
        if bin_dir.is_dir():
            for entry in sorted(bin_dir.iterdir()):
                rel = f"src/bin/{entry.name}"
                if entry.suffix == ".rs" and entry.is_file() and rel not in taken:
                    found.add(entry.stem)
                elif entry.is_dir() and (entry / "main.rs").is_file() and f"{rel}/main.rs" not in taken:
                    found.add(entry.name)
    return sorted(found)


def workspace_bins(repo: Path) -> list[str]:
    """Every binary of every workspace member, sorted."""
    members = _manifest(repo / "Cargo.toml")["workspace"]["members"]
    names: set[str] = set()
    for member in members:
        names.update(package_bins(repo / member))
    return sorted(names)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def hash_artifacts(repo: Path, release_dir: Path, extra: dict[str, Path]) -> dict[str, dict]:
    """Name -> {sha256, size, path} for every product binary and extra artifact; missing ones raise."""
    wanted = {name: release_dir / name for name in workspace_bins(repo)}
    wanted.update(extra)
    missing = sorted(name for name, path in wanted.items() if not path.is_file())
    if missing:
        raise SystemExit(f"built artifacts missing: {', '.join(missing)}")
    return {
        name: {"sha256": sha256_file(path), "size": path.stat().st_size, "file": path.name}
        for name, path in sorted(wanted.items())
    }


def compare_records(a: dict[str, dict], b: dict[str, dict], expected: list[str]) -> list[str]:
    """One message per binary that is missing from either host or whose digest differs."""
    problems = []
    for name in sorted(set(expected) | set(a) | set(b)):
        if name not in a or name not in b:
            side = "host A" if name not in a else "host B"
            problems.append(f"{name}: missing from {side}")
        elif a[name]["sha256"] != b[name]["sha256"]:
            problems.append(f"{name}: sha256 differs ({a[name]['sha256']} vs {b[name]['sha256']})")
    return problems


def first_differences(left: bytes, right: bytes, count: int = FIRST_OFFSETS) -> list[int]:
    """Offsets of the first `count` differing bytes; a length difference starts at the shorter end."""
    offsets = []
    for index in range(min(len(left), len(right))):
        if left[index] != right[index]:
            offsets.append(index)
            if len(offsets) == count:
                return offsets
    if len(left) != len(right) and len(offsets) < count:
        offsets.append(min(len(left), len(right)))
    return offsets


SECTION = re.compile(
    r"^\s*\[\s*\d+\]\s+(\S+)\s+(\S+)\s+[0-9a-f]+\s+([0-9a-f]+)\s+([0-9a-f]+)", re.MULTILINE
)


def elf_sections(path: Path) -> list[tuple[str, int, int]]:
    """(name, file offset, size) of each section that has file content, from `readelf -SW`.

    NOBITS sections (.bss, .relro_padding) occupy no file bytes, so they are left out; empty for a
    non-ELF file."""
    done = subprocess.run(["readelf", "-SW", str(path)], capture_output=True, text=True, check=False)
    if done.returncode:
        return []
    return [
        (m.group(1), int(m.group(3), 16), int(m.group(4), 16))
        for m in SECTION.finditer(done.stdout)
        if m.group(2) != "NOBITS"
    ]


def differing_sections(left: Path, right: Path) -> list[str]:
    """Names of sections whose bytes (or placement) differ between two ELF files."""
    lbytes, rbytes = left.read_bytes(), right.read_bytes()
    lmap = {n: (o, s) for n, o, s in elf_sections(left)}
    rmap = {n: (o, s) for n, o, s in elf_sections(right)}
    out = []
    for name in sorted(set(lmap) | set(rmap)):
        if name not in lmap or name not in rmap:
            out.append(f"{name} (only on one host)")
            continue
        (lo, ls), (ro, rs) = lmap[name], rmap[name]
        if ls != rs:
            out.append(f"{name} (size {ls} vs {rs})")
        elif lbytes[lo:lo + ls] != rbytes[ro:ro + rs]:
            out.append(f"{name} (same size {ls}, content differs)")
        elif lo != ro:
            out.append(f"{name} (content equal, file offset {lo:#x} vs {ro:#x})")
    return out


def section_at(sections: list[tuple[str, int, int]], offset: int) -> str:
    for name, start, size in sections:
        if start <= offset < start + size:
            return name
    return "outside any section (headers or padding)"


def explain(name: str, left: Path, right: Path) -> list[str]:
    """Report lines for one differing binary: sections that differ and the first differing offsets."""
    lines = [f"--- {name}", f"A {left} ({left.stat().st_size} bytes)", f"B {right} ({right.stat().st_size} bytes)"]
    sections = elf_sections(left)
    if sections:
        for entry in differing_sections(left, right):
            lines.append(f"  differing section: {entry}")
    for offset in first_differences(left.read_bytes(), right.read_bytes()):
        lines.append(f"  first difference at offset {offset:#x} in {section_at(sections, offset)}")
    return lines


def cmd_bins(args: argparse.Namespace) -> int:
    print("\n".join(workspace_bins(args.repo)))
    return 0


def cmd_hash(args: argparse.Namespace) -> int:
    extra = {}
    for item in args.extra:
        name, _, path = item.partition("=")
        extra[name] = Path(path)
    record = hash_artifacts(args.repo, args.release_dir, extra)
    args.out.write_text(json.dumps(record, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    for name, row in record.items():
        print(f"{row['sha256']}  {name}")
    return 0


def cmd_compare(args: argparse.Namespace) -> int:
    a = json.loads((args.a / "hashes.json").read_text(encoding="utf-8"))
    b = json.loads((args.b / "hashes.json").read_text(encoding="utf-8"))
    expected = workspace_bins(args.repo)
    print(f"{'binary':32} {'host A':16} {'host B':16} result")
    for name in sorted(set(expected) | set(a) | set(b)):
        sa = a.get(name, {}).get("sha256", "-")
        sb = b.get(name, {}).get("sha256", "-")
        print(f"{name:32} {sa[:16]:16} {sb[:16]:16} {'same' if sa == sb != '-' else 'DIFFERENT'}")
    problems = compare_records(a, b, expected)
    for problem in problems:
        print(f"::error::{problem}")
    for name in sorted(set(a) & set(b)):
        if a[name]["sha256"] != b[name]["sha256"]:
            for line in explain(name, args.a / a[name]["file"], args.b / b[name]["file"]):
                print(line)
    return 1 if problems else 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[2])
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("bins").set_defaults(run=cmd_bins)
    hasher = sub.add_parser("hash")
    hasher.add_argument("--release-dir", type=Path, required=True)
    hasher.add_argument("--out", type=Path, required=True)
    hasher.add_argument("--extra", action="append", default=[], metavar="NAME=PATH")
    hasher.set_defaults(run=cmd_hash)
    comparer = sub.add_parser("compare")
    comparer.add_argument("a", type=Path)
    comparer.add_argument("b", type=Path)
    comparer.set_defaults(run=cmd_compare)
    args = parser.parse_args(argv)
    return args.run(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

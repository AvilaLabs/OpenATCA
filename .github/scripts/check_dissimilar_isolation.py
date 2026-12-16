#!/usr/bin/env python3
"""The dissimilar thread (dissimilar/, row w5-01) names no crate of the main workspace and no outside crate.

It is its own Cargo workspace, std only. This check reads its manifests, its lock file and its Rust
source and fails when any of these is true:

* a manifest has a dependency of any kind (dependencies, dev-dependencies, build-dependencies, a
  path, a git or registry source), a [patch] or [replace] table, or a workspace dependency table;
* the lock file lists a package other than the thread's own, or a source;
* a Rust file has `extern crate`, a `use` whose first segment is not std, core, alloc, crate, self,
  super or the thread's own library, or a path through a crate named `oa_...`;
* any non-comment text of a manifest, the lock file or a Rust file names a crate of the main
  workspace.

The same rules are checked by tools/oa-dis-compare/tests/isolation.rs inside the main workspace.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
THREAD = ROOT / "dissimilar"
OWN = {"dis-thread", "dis_thread"}
ALLOWED_USE = {"std", "core", "alloc", "crate", "self", "super", "dis_thread"}


def workspace_crates() -> set[str]:
    text = (ROOT / "Cargo.toml").read_text()
    members = re.findall(r'^\s*"([^"]+)",?\s*$', text.split("members = [", 1)[1].split("]", 1)[0], re.M)
    return {m.rsplit("/", 1)[-1] for m in members}


def files(suffixes: tuple[str, ...], names: tuple[str, ...] = ()) -> list[Path]:
    out = []
    for p in sorted(THREAD.rglob("*")):
        if "target" in p.relative_to(THREAD).parts or not p.is_file():
            continue
        if p.suffix in suffixes or p.name in names:
            out.append(p)
    return out


def code_lines(path: Path) -> list[tuple[int, str]]:
    out = []
    for n, line in enumerate(path.read_text().splitlines(), 1):
        stripped = line.strip()
        if path.suffix == ".rs" and stripped.startswith("//"):
            continue
        if path.suffix in (".toml",) or path.name == "Cargo.lock":
            line = line.split("#", 1)[0]
        out.append((n, line))
    return out


def check() -> list[str]:
    bad: list[str] = []
    crates = workspace_crates()
    name_re = re.compile(r"(?<![\w-])(" + "|".join(re.escape(c) for c in sorted(crates)) + r")(?![\w-])")
    name_re_us = re.compile(r"(?<!\w)(" + "|".join(re.escape(c.replace("-", "_")) for c in sorted(crates)) + r")(?!\w)")
    for p in files((".toml",), ("Cargo.lock",)):
        rel = p.relative_to(ROOT)
        section = ""
        names = []
        for n, line in code_lines(p):
            s = line.strip()
            if s.startswith("["):
                section = s.strip("[]").strip()
                if section.startswith(("patch", "replace", "workspace.dependencies")):
                    bad.append(f"{rel}:{n}: table [{section}]")
            elif s and p.name == "Cargo.toml" and "dependencies" in section:
                bad.append(f"{rel}:{n}: a dependency: {s}")
            if p.name == "Cargo.lock":
                if s.startswith("source"):
                    bad.append(f"{rel}:{n}: a package source")
                m = re.match(r'name\s*=\s*"([^"]+)"', s)
                if m:
                    names.append(m.group(1))
            if name_re.search(line):
                bad.append(f"{rel}:{n}: names a crate of the main workspace")
        if p.name == "Cargo.lock" and set(names) - OWN:
            bad.append(f"{rel}: packages other than the thread's own: {sorted(set(names) - OWN)}")
    for p in files((".rs",)):
        rel = p.relative_to(ROOT)
        for n, line in code_lines(p):
            s = line.strip()
            if re.match(r"extern\s+crate\b", s):
                bad.append(f"{rel}:{n}: extern crate")
            m = re.match(r"(?:pub\s+)?use\s+(?:::)?(\w+)", s)
            if m and m.group(1) not in ALLOWED_USE:
                bad.append(f"{rel}:{n}: use of {m.group(1)}")
            if re.search(r"\boa_\w*\s*::", s) or name_re.search(s) or name_re_us.search(s):
                bad.append(f"{rel}:{n}: names a crate of the main workspace")
    return bad


def main() -> int:
    bad = check()
    for b in bad:
        print(f"check_dissimilar_isolation: {b}")
    if bad:
        return 1
    print("check_dissimilar_isolation: dissimilar/ names no crate of the main workspace and no outside crate")
    return 0


if __name__ == "__main__":
    sys.exit(main())

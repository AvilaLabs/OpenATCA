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

The SPARK crate (dissimilar/spark, Ada) is held to the same rule: its Alire manifest depends on the
compiler, the prover and the builder only; it has no Cargo manifest and no Rust file; an Ada unit
`with`s only its own units, Ada.*, Interfaces and System; no non-comment text of it names a crate of
the main workspace; and nothing of the Rust thread names the SPARK crate.

The same rules are checked by tools/oa-dis-compare/tests/isolation.rs inside the main workspace.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
THREAD = ROOT / "dissimilar"
OWN = {"dis-thread", "dis_thread"}
ALLOWED_USE = {"std", "core", "alloc", "crate", "self", "super", "dis_thread"}
ALIRE_DEPENDS = {"gnat_native", "gnatprove", "gprbuild"}
ADA_WITH = {"ada", "interfaces", "system"}


def workspace_crates() -> set[str]:
    text = (ROOT / "Cargo.toml").read_text()
    members = re.findall(r'^\s*"([^"]+)",?\s*$', text.split("members = [", 1)[1].split("]", 1)[0], re.M)
    return {m.rsplit("/", 1)[-1] for m in members}


def spark_files() -> list[Path]:
    SPARK = THREAD / "spark"
    skip = {"obj", "bin", "alire", "config"}
    return [p for p in sorted(SPARK.rglob("*")) if p.is_file() and not skip & set(p.relative_to(SPARK).parts[:-1])]


def check_spark(name_re, name_re_us) -> list[str]:
    """The SPARK crate names no main-workspace crate, no Rust thread and no outside Ada library."""
    bad: list[str] = []
    SPARK = THREAD / "spark"
    if not SPARK.is_dir():
        return bad
    own = {p.stem.lower() for p in spark_files() if p.suffix in (".ads", ".adb")}
    for p in spark_files():
        rel = p.relative_to(ROOT)
        if p.name == "Cargo.toml" or p.suffix == ".rs":
            bad.append(f"{rel}: a Rust file or manifest in the SPARK crate")
        if p.suffix not in (".ads", ".adb", ".gpr", ".toml"):
            continue
        section = ""
        context = True   # the context clauses end where the unit begins
        for n, line in enumerate(p.read_text().splitlines(), 1):
            if p.suffix == ".toml":
                line = line.split("#", 1)[0]
            elif line.strip().startswith("--"):
                continue
            s = line.strip()
            if name_re.search(line) or name_re_us.search(line):
                bad.append(f"{rel}:{n}: names a crate of the main workspace")
            if p.suffix == ".toml":
                if s.startswith("["):
                    section = s.strip("[]").strip()
                elif section == "depends-on" and "=" in s:
                    dep = s.split("=", 1)[0].strip()
                    if dep not in ALIRE_DEPENDS:
                        bad.append(f"{rel}:{n}: a dependency other than the compiler, prover and builder: {dep}")
            elif p.suffix in (".ads", ".adb"):
                if re.match(r"(package|procedure|function|generic)\b", s, re.I):
                    context = False
                m = context and re.match(r"(?:limited\s+|private\s+)?with\s+([A-Za-z0-9_.]+)", s, re.I)
                if m:
                    head = m.group(1).split(".")[0].lower()
                    if head not in ADA_WITH and head not in own:
                        bad.append(f"{rel}:{n}: with of {m.group(1)}")
    for p in files((".toml", ".rs"), ("Cargo.lock",)):
        for n, line in code_lines(p):
            if re.search(r"dis[-_]spark", line, re.I):
                bad.append(f"{p.relative_to(ROOT)}:{n}: names the SPARK crate")
    return bad


def files(suffixes: tuple[str, ...], names: tuple[str, ...] = ()) -> list[Path]:
    SPARK = THREAD / "spark"
    out = []
    for p in sorted(THREAD.rglob("*")):
        if "target" in p.relative_to(THREAD).parts or not p.is_file():
            continue
        if SPARK in p.parents:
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
    bad += check_spark(name_re, name_re_us)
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

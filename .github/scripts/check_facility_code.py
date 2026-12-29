#!/usr/bin/env python3
"""Fail when product source names a facility (OA-MIG-501): a facility differs by its adaptation only.

Reads the Rust sources of the product, tests left out, and looks for centre, TRACON and airport
identifiers in string literals, and for centre codes in the names of items. A line that must name one
carries `// facility-allow: <why>`, on it or on the line before, and the count of them is fixed here.
Usage: check_facility_code.py (from the repository root; stdlib only)
"""
import functools, re, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCOPE = ("crates/*/src", "dissimilar/src", "tools/oa-regional-session/src", "tools/oa-regional-input/src",
         "tools/oa-adapt/src", "tools/oa-node/src")
# The demonstration, which controls nothing and is of one airport by design.
DEMO = "oa-demo-engine"
ALLOW_COUNT = 6

CENTRES = frozenset("""ZAB ZAN ZAU ZBW ZDC ZDV ZFW ZHN ZHU ZID ZJX ZKC ZLA ZLC ZMA ZME ZMP ZNY ZOA ZOB ZSE ZSU
ZTL ZUA""".split())
# Left out as words of another meaning: SCT, the scattered cloud of a weather report, and D10, D21, P50
# and others, which are aircraft types and percentiles.
TRACONS = frozenset("A11 A80 A90 C90 I90 M98 N90 NCT PCT R90 S46 U90 Y90".split())
# The large airports. A bare three-letter name is not looked for, nor KIND: too many are words.
AIRPORTS = frozenset("""KATL KBOS KBWI KCLE KCLT KCVG KDCA KDEN KDFW KDTW KEWR KFLL KHOU KIAD KIAH KJFK KLAS KLAX
KLGA KMCI KMCO KMDW KMEM KMIA KMKE KMSP KOAK KORD KPDX KPHL KPHX KPIT KSAN KSEA KSFO KSJC KSLC KSTL KTPA PANC
PHNL TJSJ""".split())

# Only the marks that the reading below turns on are tokens; the rest is passed over.
TOKEN = re.compile(r'''(?P<skip>//[^\n]*|/\*.*?\*/|[^\w"'/\[\]{}()\#!;=,]+)
    |(?P<text>b?r(?P<hash>\#*)".*?"(?P=hash)|b?"(?:\\.|[^"\\])*")
    |(?P<char>b?'(?:\\[^']+|[^\\'])'|'\w+)
    |(?P<word>\w+)
    |(?P<mark>[\[\]{}()\#!;=,])|(?P<other>.)''', re.S | re.X)
PART = re.compile(r"[A-Z]+(?![a-z])\d*|[A-Z]?[a-z]+\d*|\d+")
# A file holding none of these names no facility: a plain search, which is far quicker than reading it.
PLAIN = tuple(sorted(TRACONS | AIRPORTS | CENTRES | {c.title() for c in CENTRES}))
SMALL = re.compile("z(?:" + "|".join(c[1:].lower() for c in sorted(CENTRES)) + ")(?![a-z])")


# The attributes of an item that no product build holds. `any(test, feature = ..)` is the measurements'.
TEST_ONLY = ("cfg(test)", "cfg(kani)", "cfg(all(test", "cfg(any(test,feature=")
TEST_MOD = re.compile(r'''\#\[cfg\((?:test|all\(test)[^\n]*\]\s*\n(?:\s*\#\[path = "([^"]+)"\]\s*\n)?(?:\s*\#\[[^\n]*\]\s*\n)*
    \s*(?:pub(?:\([a-z]+\))?\ )?mod\ (\w+);''', re.X)


def tokens(source):
    line = 1
    for m in TOKEN.finditer(source):
        kind = m.lastgroup
        if kind not in ("skip", "other"):
            yield kind, m.group(), line
        line += m.group().count("\n")


def closing(toks, i, opening, shut):
    """The index after the bracket that closes the one at `i`."""
    depth = 0
    while i < len(toks):
        depth += (toks[i][1] == opening) - (toks[i][1] == shut)
        i += 1
        if depth == 0:
            return i
    return i


def product_tokens(toks):
    """The tokens outside test items."""
    kept, i = [], 0
    while i < len(toks):
        inner = i + 1 < len(toks) and toks[i + 1][1] == "!"
        at = i + 1 + inner
        if toks[i][1] != "#" or at >= len(toks) or toks[at][1] != "[":
            kept.append(toks[i])
            i += 1
            continue
        end = closing(toks, at, "[", "]")
        said = "".join(t[1] for t in toks[at + 1:end - 1])
        if said != "test" and not said.startswith(TEST_ONLY):
            kept.extend(toks[i:end])
            i = end
            continue
        if inner:
            return []
        i = end
        while i < len(toks) and toks[i][1] not in (";", "{"):
            i = closing(toks, i + 1, "[", "]") if toks[i][1] == "#" else i + 1
        i = closing(toks, i, "{", "}") if i < len(toks) and toks[i][1] == "{" else i + 1
    return kept


def centre(word):
    return word.rstrip("0123456789") in CENTRES and len(word) <= 4


@functools.cache
def names_in_text(literal):
    body = literal[literal.index('"') + 1:literal.rindex('"')]
    found = [w for w in re.split(r"[^A-Za-z0-9]+", body) if centre(w) or w in TRACONS or w in AIRPORTS]
    # A command word or a file name in small letters: "zau", "zau-detailed".
    low = re.match(r"([a-z]{3}\d?)($|[-_.])", body)
    if low and centre(low.group(1).upper()):
        found.append(low.group(1))
    return found


@functools.cache
def names_in_word(word):
    return [p for p in PART.findall(word) if centre(p.upper())]


def findings(source):
    """`(line, name)` of each facility named outside tests."""
    if not (SMALL.search(source) or any(name in source for name in PLAIN)):
        return []
    found = []
    for kind, text, line in product_tokens(list(tokens(source))):
        names = names_in_text(text) if kind == "text" else names_in_word(text) if kind == "word" else []
        found.extend((line, name) for name in names)
    return found


def is_test_file(path):
    return "tests" in path.parts or re.search(r"(^|_)tests?(_support)?\.rs$", path.name) is not None


def check(files, allow_count):
    """The errors over `files`, a mapping of relative path to source."""
    excluded = set()
    for path, source in files.items():
        home = path.parent if path.stem in ("lib", "main", "mod") else path.parent / path.stem
        for given, name in TEST_MOD.findall(source):
            excluded |= {path.parent / given} if given else {home / f"{name}.rs", home / name / "mod.rs"}
    errors, used = [], 0
    for path, source in sorted(files.items()):
        if path in excluded or is_test_file(path):
            continue
        found = findings(source)
        lines = files[path].split("\n")
        allows = {n for n, text in enumerate(lines, 1) if "// facility-allow:" in text}
        spent = set()
        for line, name in found:
            cover = allows & {line, line - 1}
            if cover:
                spent |= cover
            else:
                errors.append(f"{path}:{line}: names {name}; a facility differs by its adaptation only")
        errors.extend(f"{path}:{n}: facility-allow covers no name" for n in sorted(allows - spent))
        used += len(spent)
    if used != allow_count:
        errors.append(f"{used} facility-allow comments, ALLOW_COUNT is {allow_count}")
    return errors


def main():
    files = {p.relative_to(ROOT): p.read_text(errors="replace")
             for scope in SCOPE for base in ROOT.glob(scope) if base.parts[-2] != DEMO for p in base.rglob("*.rs")}
    errors = check(files, ALLOW_COUNT)
    for e in errors:
        print("error:", e)
    print(f"{len(files)} files, {len(errors)} errors")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Generate the handbook reference tables from the code and check the handbook's cited values.

Writes docs/guide/reference/{limits,adaptation,nets,safety-net-requirements,console,tags,feeds}.md. With --check it writes
nothing and fails when a generated file differs from what the code gives now. Either way it
checks the prose under docs/guide/ (everything except reference/):

  <!-- val:oa_ca::COAST_V_ALLOWANCE_FT=100 -->   the value must equal the const in the code
  OA-CA-005                                       a cited requirement must exist and be current

Python standard library only. Expressions in limits.toml consts are limited to the forms
EXPR_FORMS lists; anything else is an error, never a guess.
"""

import argparse
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GUIDE = Path("docs/guide")
REF = GUIDE / "reference"
LIMITS = REF / "limits.toml"
NET_SRC = Path("crates/oa-net-state/src/net.rs")
REQ_DIR = Path("docs/requirements")
SAFETY_REQ = REQ_DIR / "safety-nets.md"
RETIRED = REQ_DIR / "RETIRED.txt"
CONSOLE_SRC = Path("crates/oa-display/src/core/console.rs")
EMERGENCY_SRC = Path("tools/oa-regional-session/src/emergency_console.rs")
TRAFFIC_SRC = Path("crates/oa-display/src/core/traffic.rs")
SAFETY_SRC = Path("crates/oa-display/src/core/safety.rs")
REGEN = "python3 tools/gen_handbook_ref.py"

EXPR_FORMS = (
    "integer or float literal, with an optional minus sign (underscores allowed, e.g. 65_536, 1.0e3)",
    "product or quotient of literals and const names, each defined in the file or imported by it",
    "(e.g. 60 * NS_PER_S, MAX_RADIUS_M / 10.0, MAX_VERTICES as f64)",
    "left shift of two integer literals (e.g. 1 << 20)",
)
INT = r"\d[\d_]*"
FLOAT = r"\d[\d_]*\.\d[\d_]*(?:e[+-]?\d+)?"
NAME = r"[A-Z][A-Z0-9_]*"
TERM = rf"(?:{FLOAT}|{INT}|{NAME})"
RE_PRODUCT = re.compile(rf"^{TERM}(?:\s*[*/]\s*{TERM})*$")
RE_CAST = re.compile(r"\s+as\s+f64\b")
RE_SHIFT = re.compile(rf"^({INT})\s*<<\s*({INT})$")
RE_INT = re.compile(rf"^{INT}$")
RE_FLOAT = re.compile(rf"^{FLOAT}$")
RE_TAG_START = re.compile(r"<!--\s*val:")
RE_TAG = re.compile(r"^<!-- val:([a-z][a-z0-9_]*::[A-Z][A-Z0-9_]*)=(\S+) -->$")
RE_REQ = re.compile(r"OA-[A-Z0-9]+-\d{3}\b")
RE_REQ_DEF = re.compile(r"^\s*- \*\*(OA-[A-Z0-9]+-\d{3})\*\*(.*)$")


class Fail(Exception):
    """One refusal; the text is the whole message."""


def num(text):
    """The number a literal means, int when it has no point or exponent."""
    t = text.replace("_", "")
    return int(t) if RE_INT.match(text) else float(t)


def const_decl(src, name):
    """(type, expression, line) of the one `const NAME` in src, or None when absent."""
    pat = re.compile(
        rf"^[ \t]*(?:pub(?:\([a-z]+\))?[ \t]+)?const[ \t]+{name}[ \t]*:[ \t]*([A-Za-z0-9_]+)[ \t]*="
        r"([^;]*);",
        re.M,
    )
    found = list(pat.finditer(src))
    if len(found) > 1:
        raise Fail(f"const {name} is defined {len(found)} times")
    if not found:
        return None
    m = found[0]
    return m.group(1), " ".join(m.group(2).split()), src.count("\n", 0, m.start()) + 1


def crate_src(root, rel):
    """The src directory (relative to root) of the crate that holds file rel."""
    for parent in Path(rel).parents:
        if parent.name == "src":
            return parent
    raise Fail(f"{rel} is not under a crate's src directory")


def module_file(root, src_dir, modules):
    """The file of module path `modules` under src_dir, or None."""
    base = src_dir.joinpath(*modules)
    for cand in (base.with_suffix(".rs"), base / "mod.rs"):
        if (root / cand).is_file():
            return cand
    return None


# Crates that hold no module of their own and re-export those of another.
REEXPORTS = {"oa_safety": "oa_net_state", "oa_scope_replay": "oa_scope_core"}


def imports(root, rel):
    """{name: file} of the names a file imports with `use crate::m::{..}` or `use oa_x::m::NAME`."""
    src = (root / rel).read_text(encoding="utf-8")
    found = {}
    for m in re.finditer(r"^use\s+((?:crate|oa_[a-z0-9_]+)(?:::[a-z0-9_]+)+)::(\{[^}]*\}|\w+)\s*;", src, re.M):
        path = m.group(1).split("::")
        if path[0] == "crate":
            src_dir = crate_src(root, rel)
        else:
            dirs = [d for d in ("crates", "tools") if (root / d / path[0].replace("_", "-") / "src").is_dir()]
            if not dirs:
                continue
            src_dir = Path(dirs[0]) / path[0].replace("_", "-") / "src"
        target = module_file(root, src_dir, path[1:])
        if target is None and path[0] in REEXPORTS:
            # A crate that re-exports the modules of another (`oa_safety` of `oa_net_state`).
            alias = REEXPORTS[path[0]].replace("_", "-")
            alias_dirs = [d for d in ("crates", "tools") if (root / d / alias / "src").is_dir()]
            if alias_dirs:
                target = module_file(root, Path(alias_dirs[0]) / alias / "src", path[1:])
        if target is None:
            continue
        for name in re.findall(r"\b[A-Z][A-Z0-9_]*\b", m.group(2)):
            found[name] = target
    return found


def find_const(root, rel, name, depth=0):
    """(file, (type, expression, line)) of the const `name` as seen from file rel."""
    if depth > 8:
        raise Fail(f"cannot find const {name}: imports are nested too deeply")
    decl = const_decl((root / rel).read_text(encoding="utf-8"), name)
    if decl is not None:
        return rel, decl
    target = imports(root, rel).get(name)
    if target is None:
        return None
    return find_const(root, target, name, depth + 1)


def evaluate(root, rel, expr, depth=0):
    """The number `expr` means in file rel; refuses any form EXPR_FORMS does not list."""
    if depth > 8:
        raise Fail(f"cannot evaluate {expr!r}: constants refer to each other too deeply")
    expr = RE_CAST.sub("", expr)
    if RE_INT.match(expr) or RE_FLOAT.match(expr):
        return num(expr)
    if expr.startswith("-") and (RE_INT.match(expr[1:]) or RE_FLOAT.match(expr[1:])):
        return -num(expr[1:])
    m = RE_SHIFT.match(expr)
    if m:
        return num(m.group(1)) << num(m.group(2))
    if RE_PRODUCT.match(expr):
        parts = re.split(r"\s*([*/])\s*", expr)
        value = None
        op = "*"
        for term in parts:
            if term in ("*", "/"):
                op = term
                continue
            if re.match(f"^{NAME}$", term):
                found = find_const(root, rel, term)
                if found is None:
                    raise Fail(
                        f"cannot evaluate {expr!r}: {term} is not a const of this file or one it imports"
                    )
                n = evaluate(root, found[0], found[1][1], depth + 1)
            else:
                n = num(term)
            if op == "/" and n == 0:
                raise Fail(f"cannot evaluate {expr!r}: division by zero")
            value = n if value is None else (value * n if op == "*" else value / n)
        return value
    raise Fail(f"cannot evaluate {expr!r}")


def show(value):
    if isinstance(value, float) and value == int(value):
        value = int(value)
    if isinstance(value, int):
        return f"{value:,}"
    text = f"{value:,.12f}".rstrip("0").rstrip(".")
    return text if text not in ("0", "-0") else f"{value:.10g}"


def load_limits(root):
    """The limits.toml entries with their evaluated values; (rows, errors)."""
    path = root / LIMITS
    try:
        entries = tomllib.loads(path.read_text(encoding="utf-8")).get("limit", [])
    except (OSError, tomllib.TOMLDecodeError) as e:
        return [], [f"{LIMITS}: cannot read: {e}"]
    rows, errors, seen = [], [], set()
    for e in entries:
        key = e.get("key", "?")
        missing = [f for f in ("key", "file", "group", "unit", "why") if not e.get(f)]
        if missing:
            errors.append(f"{LIMITS}: {key}: missing field {', '.join(missing)}")
            continue
        if not re.match(r"^[a-z][a-z0-9_]*::[A-Z][A-Z0-9_]*$", key):
            errors.append(f"{LIMITS}: {key}: key must look like crate_name::CONST_NAME")
            continue
        if key in seen:
            errors.append(f"{LIMITS}: {key}: listed twice")
            continue
        seen.add(key)
        name = key.split("::")[1]
        try:
            src = (root / e["file"]).read_text(encoding="utf-8")
        except OSError:
            errors.append(f"{LIMITS}: {key}: file {e['file']} cannot be read")
            continue
        try:
            decl = const_decl(src, name)
            if decl is None:
                raise Fail(f"const {name} not found in {e['file']}")
            value = evaluate(root, Path(e["file"]), decl[1])
        except Fail as f:
            errors.append(f"{LIMITS}: {key}: {f} at {e['file']}")
            continue
        rows.append({**e, "name": name, "value": value, "line": decl[2]})
    return rows, errors


SECONDS = {"ns": 1e9, "microseconds": 1e6, "ms": 1e3}


def with_seconds(value, unit):
    """The value as shown, with the same time in seconds beside it for a timer."""
    text = show(value)
    if unit in SECONDS and value:
        text += f" ({show(value / SECONDS[unit])} s)"
    return text


def render_limits(rows):
    out = [
        "# Limits and capacities",
        "",
        f"Generated by `{REGEN}` from the constants named in `limits.toml`. Do not edit.",
        "",
    ]
    groups = []
    for r in rows:
        if r["group"] not in groups:
            groups.append(r["group"])
    for g in groups:
        out += [f"## {g}", ""]
        for note in [r["note"] for r in rows if r["group"] == g and r.get("note")]:
            out += [note, ""]
        out += ["| Name | Value | Unit | Why it matters | Source |", "| --- | ---: | --- | --- | --- |"]
        for r in rows:
            if r["group"] == g:
                out.append(
                    f"| `{r['key']}` | {with_seconds(r['value'], r['unit'])} | {r['unit']} | {r['why']} | `{r['file']}:{r['line']}` |"
                )
        out.append("")
    return "\n".join(out)


KEY_TABLES = (
    ("Conflict alert", "oa_ca::CaConfig", Path("crates/oa-ca/src/keys.rs"), "CA_KEYS"),
    ("Conflict alert preset", "oa_ca::CaPreset", Path("crates/oa-ca/src/keys.rs"), "CA_PRESET_KEYS"),
    ("Minimum safe altitude warning", "oa_msaw::MsawConfig", Path("crates/oa-msaw/src/keys.rs"), "MSAW_KEYS"),
)
RE_STR = r'"((?:[^"\\]|\\.)*)"'
RE_BOUND = r'Bound::(Unbounded|Incl|Excl|Field)(?:\(((?:[^()]|"[^"]*")*)\))?'


def string_field(block, field, where):
    m = re.search(rf"\b{field}:\s*{RE_STR}\s*,", block)
    if not m:
        raise Fail(f"{where}: no {field}")
    return m.group(1)


def bound_field(root, rel, block, field, where):
    m = re.search(rf"\b{field}:\s*{RE_BOUND}\s*,", block)
    if not m:
        raise Fail(f"{where}: no {field}")
    kind, arg = m.groups()
    if kind == "Unbounded":
        return ("none", None)
    if kind == "Field":
        return ("field", arg.strip('"'))
    try:
        return (kind.lower(), evaluate(root, rel, arg))
    except Fail as f:
        raise Fail(f"{where}: {field}: {f}") from None


def use_line(root, rel, name):
    """file:line of the first use of const `name` in the crate's code besides its keys file."""
    for path in sorted((root / crate_src(root, rel)).rglob("*.rs")):
        if path == root / rel:
            continue
        text = path.read_text(encoding="utf-8")
        text = re.sub(r"^use [^;]*;", lambda m: "\n" * m.group(0).count("\n"), text, flags=re.M)
        m = re.search(rf"\b{name}\b", text)
        if m:
            return f"{path.relative_to(root)}:{text.count(chr(10), 0, m.start()) + 1}"
    return "-"


def parse_keys(root, rel, list_name):
    """The rows of the KeyDoc table `list_name` in file rel, in table order."""
    src = (root / rel).read_text(encoding="utf-8")
    listed = re.search(rf"pub const {list_name}: \[KeyDoc; (\d+)\] = \[([^\]]*)\];", src)
    if not listed:
        raise Fail(f"{rel}: table {list_name} not found")
    names = re.findall(r"[A-Z][A-Z0-9_]*", listed.group(2))
    if int(listed.group(1)) != len(names):
        raise Fail(f"{rel}: {list_name} says {listed.group(1)} rows and lists {len(names)}")
    if len(set(names)) != len(names):
        raise Fail(f"{rel}: {list_name} lists a row twice")
    rows = []
    for const in names:
        m = re.search(rf"pub const {const}: KeyDoc = KeyDoc \{{(.*?)\n\}};", src, re.S)
        if not m:
            raise Fail(f"{rel}: row {const} is listed in {list_name} but not defined")
        where = f"{rel}: {const}"
        block = m.group(1)
        rows.append(
            {
                "const": const,
                "name": string_field(block, "name", where),
                "ty": string_field(block, "ty", where),
                "unit": string_field(block, "unit", where),
                "purpose": string_field(block, "purpose", where),
                "also": string_field(block, "also", where),
                "min": bound_field(root, rel, block, "min", where),
                "max": bound_field(root, rel, block, "max", where),
                "defined": f"{rel}:{src.count(chr(10), 0, m.start()) + 1}",
                "checked": use_line(root, rel, const),
            }
        )
    return rows


def bound_text(bound, unit, low):
    kind, value = bound
    if kind == "none":
        return "none"
    if kind == "field":
        return f"{'>=' if low else '<='} {value}"
    sign = {"incl": ">=" if low else "<=", "excl": ">" if low else "<"}[kind]
    return f"{sign} {with_seconds(value, unit)}"


def render_adaptation(root):
    out = [
        "# Adaptation keys",
        "",
        f"Generated by `{REGEN}` from the key tables in the net crates. Do not edit. A key has no default: the facility issues it. "
        "The check refuses a value outside the range with the key's name. A range stated as another key is compared with that key by the check.",
    ]
    for title, config, rel, list_name in KEY_TABLES:
        out += [
            "",
            f"## {title} (`{config}`)",
            "",
            "| Key | Type | Unit | Minimum | Maximum | What it does | Further conditions | Defined | Checked |",
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
        for r in parse_keys(root, rel, list_name):
            out.append(
                f"| `{r['name']}` | {r['ty']} | {r['unit']} | {bound_text(r['min'], r['unit'], True)} | "
                f"{bound_text(r['max'], r['unit'], False)} | {cell(r['purpose'])} | {cell(r['also'])} | "
                f"`{r['defined']}` | `{r['checked']}` |"
            )
    out.append("")
    return "\n".join(out)


def doc_before(lines, i):
    """The `///` comment lines directly above line i, joined."""
    docs = []
    j = i - 1
    while j >= 0 and lines[j].strip().startswith("///"):
        docs.append(lines[j].strip()[3:].strip())
        j -= 1
    return " ".join(reversed(docs))


def first_sentence(text, limit=200):
    text = " ".join(text.split())
    cut = re.search(r"\.(?:\s|$)", text)
    if cut:
        text = text[: cut.end()].strip()
    if len(text) > limit:
        text = text[: limit - 3].rstrip() + "..."
    return text


def cell(text):
    return text.replace("|", "\\|")


def block(src, header):
    """The lines between `header` and the closing brace at the same level."""
    start = src.find(header)
    if start < 0:
        raise Fail(f"{NET_SRC}: {header.strip()} not found")
    end = src.index("\n}", start)
    return src[start:end].split("\n")


def arms(src, fn, prefix):
    """{Variant: text} of `Prefix::Variant => "text",` arms inside fn."""
    start = src.find(fn)
    if start < 0:
        raise Fail(f"{NET_SRC}: {fn} not found")
    end = src.index("\n}", start)
    return dict(re.findall(rf'{prefix}::(\w+)\s*=>\s*"([^"]*)"', src[start:end]))


def parse_nets(src):
    nets = []
    for line in block(src, "pub enum NetId {"):
        m = re.match(r"\s*(\w+)\s*=\s*(\d+),", line)
        if m:
            nets.append((m.group(1), int(m.group(2))))
    names = arms(src, "pub fn net_name", "NetId")
    reasons = []
    lines = block(src, "pub enum Reason {")
    for i, line in enumerate(lines):
        m = re.match(r"\s*(\w+)\s*=\s*(\d+),", line)
        if m:
            reasons.append((m.group(1), int(m.group(2)), doc_before(lines, i)))
    texts = arms(src, "pub fn reason_text", "Reason")
    count = re.search(r"pub const NET_COUNT: usize = (\d+);", src)
    listed = re.search(r"pub const REASONS: \[Reason; (\d+)\]", src)
    if not count or int(count.group(1)) != len(nets):
        raise Fail(f"{NET_SRC}: NET_COUNT does not equal the NetId variants")
    if not listed or int(listed.group(1)) != len(reasons):
        raise Fail(f"{NET_SRC}: REASONS does not list every Reason variant")
    for v, _ in nets:
        if v not in names:
            raise Fail(f"{NET_SRC}: net_name has no text for NetId::{v}")
    for v, _, _ in reasons:
        if v not in texts:
            raise Fail(f"{NET_SRC}: reason_text has no text for Reason::{v}")
    return nets, names, reasons, texts


def render_nets(src):
    nets, names, reasons, texts = parse_nets(src)
    out = [
        "# Safety nets and their state reasons",
        "",
        f"Generated by `{REGEN}` from `{NET_SRC}`. Do not edit.",
        "",
        "## Nets",
        "",
        "| Code | Name shown | Variant |",
        "| ---: | --- | --- |",
    ]
    for v, code in nets:
        out.append(f"| {code} | {names[v]} | `NetId::{v}` |")
    out += ["", "## Reasons a net is degraded or unavailable", "", "| Code | Text shown | Meaning | Variant |", "| ---: | --- | --- | --- |"]
    for v, code, doc in reasons:
        out.append(f"| {code} | {texts[v]} | {cell(first_sentence(doc))} | `Reason::{v}` |")
    out.append("")
    return "\n".join(out)


def parse_requirements(text):
    """[(id, line, body, withdrawn)] of the `- **ID**` items of one register file."""
    items = []
    open_item = False
    for i, line in enumerate(text.splitlines(), 1):
        m = RE_REQ_DEF.match(line)
        if m:
            items.append([m.group(1), i, m.group(2).strip()])
            open_item = True
        elif open_item and line.startswith(" ") and line.strip():
            items[-1][2] += " " + line.strip()
        else:
            open_item = False
    return [(a, b, c, "WITHDRAWN" in c) for a, b, c in items]


def render_requirements(text):
    out = [
        "# Safety-net requirements",
        "",
        f"Generated by `{REGEN}` from `{SAFETY_REQ}`. Do not edit. Each row is the requirement ID and its first sentence.",
        "",
        "| ID | Statement |",
        "| --- | --- |",
    ]
    for rid, _, body, withdrawn in parse_requirements(text):
        out.append(f"| {rid} | {'WITHDRAWN. ' if withdrawn else ''}{cell(first_sentence(body))} |")
    out.append("")
    return "\n".join(out)


def register(root):
    """({id: withdrawn}, retired ids) over every register file."""
    known = {}
    for p in sorted((root / REQ_DIR).glob("*.md")):
        for rid, _, _, withdrawn in parse_requirements(p.read_text(encoding="utf-8")):
            known[rid] = withdrawn
    retired = set()
    rp = root / RETIRED
    if rp.exists():
        for line in rp.read_text(encoding="utf-8").splitlines():
            if line.strip() and not line.startswith("#"):
                retired.add(line.strip())
    return known, retired


def check_prose(root, limits):
    """Errors in the cited values and requirement IDs of the handbook's prose chapters."""
    errors = []
    by_key = {r["key"]: r for r in limits}
    known, retired = register(root)
    guide = root / GUIDE
    if not guide.is_dir():
        return errors
    for path in sorted(guide.rglob("*.md")):
        rel = path.relative_to(root)
        if (root / REF) in path.parents:
            continue
        for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            where = f"{rel}:{n}"
            for m in RE_TAG_START.finditer(line):
                end = line.find("-->", m.start())
                tag = line[m.start() : end + 3] if end >= 0 else line[m.start() :]
                t = RE_TAG.match(tag)
                if not t:
                    errors.append(f"{where}: malformed tag {tag!r}")
                    continue
                key, said = t.groups()
                if key not in by_key:
                    errors.append(f"{where}: val:{key} is not in {LIMITS}")
                    continue
                try:
                    said_n = num(said) if (RE_INT.match(said) or RE_FLOAT.match(said)) else None
                except ValueError:
                    said_n = None
                if said_n is None:
                    errors.append(f"{where}: malformed tag {tag!r}")
                elif said_n != by_key[key]["value"]:
                    errors.append(
                        f"{where}: val:{key} says {said} but the code has {show(by_key[key]['value'])}"
                    )
            for rid in dict.fromkeys(RE_REQ.findall(line)):
                if rid in retired:
                    errors.append(f"{where}: requirement {rid} is retired")
                elif rid not in known:
                    errors.append(f"{where}: requirement {rid} does not exist")
                elif known[rid]:
                    errors.append(f"{where}: requirement {rid} is withdrawn")
    return errors


def check_reqs(root, text, where):
    """Fail unless every requirement ID in text exists and is current."""
    known, retired = register(root)
    for rid in dict.fromkeys(RE_REQ.findall(text)):
        if rid in retired:
            raise Fail(f"{where}: requirement {rid} is retired")
        if rid not in known:
            raise Fail(f"{where}: requirement {rid} does not exist")
        if known[rid]:
            raise Fail(f"{where}: requirement {rid} is withdrawn")


def parse_rows(root, rel, list_name, struct, fields, lists=()):
    """The rows of the `struct` table `list_name` in file rel, in table order: the string `fields`
    of each row, the string arrays named in `lists`, and where it is defined. Every requirement ID
    a row names must exist and be current."""
    src = (root / rel).read_text(encoding="utf-8")
    listed = re.search(rf"pub const {list_name}: \[{struct}; (\d+)\] = \[([^\]]*)\];", src)
    if not listed:
        raise Fail(f"{rel}: table {list_name} not found")
    names = re.findall(r"[A-Z][A-Z0-9_]*", listed.group(2))
    if int(listed.group(1)) != len(names):
        raise Fail(f"{rel}: {list_name} says {listed.group(1)} rows and lists {len(names)}")
    if len(set(names)) != len(names):
        raise Fail(f"{rel}: {list_name} lists a row twice")
    rows = []
    for const in names:
        m = re.search(rf"pub const {const}: {struct} = {struct} \{{(.*?)\n\}};", src, re.S)
        if not m:
            raise Fail(f"{rel}: row {const} is listed in {list_name} but not defined")
        where = f"{rel}: {const}"
        block = m.group(1)
        row = {f: string_field(block, f, where) for f in fields}
        for name in lists:
            found = re.search(rf"\b{name}:\s*&\[(.*?)\],", block, re.S)
            if not found:
                raise Fail(f"{where}: no {name}")
            row[name] = re.findall(RE_STR, found.group(1))
        row["defined"] = f"{rel}:{src.count(chr(10), 0, m.start()) + 1}"
        check_reqs(root, row["req"], where)
        rows.append(row)
    return rows


def parse_words(root, rel, list_name):
    return parse_rows(root, rel, list_name, "WordDoc", ("word", "args", "example", "does", "taken_by", "req"), ("refusals",))


def render_console(root):
    out = [
        "# Console words",
        "",
        f"Generated by `{REGEN}` from `{CONSOLE_SRC}` and `{EMERGENCY_SRC}`. Do not edit.",
        "",
        *word_table(parse_words(root, CONSOLE_SRC, "CONSOLE_WORDS")),
        "",
        "## Marked emergencies",
        "",
        *word_table(parse_words(root, EMERGENCY_SRC, "EMERGENCY_WORDS")),
        "",
    ]
    return "\n".join(out)


def word_table(rows):
    out = [
        "| Word | Arguments | Example | What it does | Taken by | Refusals | Requirement | Defined |",
        "| --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for r in rows:
        example = f"`{r['example']}`" if r["example"] else ""
        out.append(
            f"| `{r['word']}` | {cell(r['args'])} | {cell(example)} | {cell(r['does'])} | {r['taken_by']} | "
            f"{cell(' / '.join(r['refusals']))} | {r['req']} | `{r['defined']}` |"
        )
    return out


def render_tags(root):
    out = [
        "# Data block tags",
        "",
        f"Generated by `{REGEN}` from `{TRAFFIC_SRC}`. Do not edit.",
        "",
        "| Tag | Kind | What it says | Requirement | Defined |",
        "| --- | --- | --- | --- | --- |",
    ]
    for r in parse_rows(root, TRAFFIC_SRC, "TAG_DOCS", "TagDoc", ("tag", "kind", "means", "req")):
        out.append(f"| `{r['tag']}` | {r['kind']} | {cell(r['means'])} | {r['req']} | `{r['defined']}` |")
    out += [
        "",
        "A dashed ring round a symbol says that its data block had no place and that the block held a doubt tag or an",
        "alert tag. Nothing of the block is shown until it has a place again. The ring is in the colour of traffic, not",
        "of alerts, and it says nothing about which tag the block held (OA-DSP-085).",
        "",
        "An aircraft in an alert can be without a block too. It then shows its symbol with this ring and no alert tag,",
        "and is counted in `DATA BLOCK +n NOT PLACED`. The ring does not flash. `CA` and `LA` are in their",
        "lists. The strip names the first three aircraft with `ALT` and the first three with `RTE` and counts the rest.",
        "`SUA` is on the block alone, so without one nothing on the scope names the aircraft. In a",
        "view of the whole country most aircraft in an alert have no block: 97 in 100 on the recorded hour.",
        "",
    ]
    return "\n".join(out)


def render_feeds(root):
    out = [
        "# Feed notices",
        "",
        f"Generated by `{REGEN}` from `{SAFETY_SRC}`. Do not edit.",
        "",
        "| State | Line shown | What it means | Requirement | Defined |",
        "| --- | --- | --- | --- | --- |",
    ]
    for r in parse_rows(root, SAFETY_SRC, "FEED_NOTICES", "FeedNoticeDoc", ("state", "shown", "means", "req")):
        out.append(f"| `{r['state']}` | `{cell(r['shown'])}` | {cell(r['means'])} | {r['req']} | `{r['defined']}` |")
    out.append("")
    return "\n".join(out)


def generated(root, limits):
    return {
        REF / "limits.md": render_limits(limits),
        REF / "adaptation.md": render_adaptation(root),
        REF / "nets.md": render_nets((root / NET_SRC).read_text(encoding="utf-8")),
        REF / "safety-net-requirements.md": render_requirements((root / SAFETY_REQ).read_text(encoding="utf-8")),
        REF / "console.md": render_console(root),
        REF / "tags.md": render_tags(root),
        REF / "feeds.md": render_feeds(root),
    }


def run(root, check):
    limits, errors = load_limits(root)
    if errors:
        return errors
    try:
        files = generated(root, limits)
    except Fail as f:
        return [str(f)]
    except OSError as e:
        return [f"cannot read a source file: {e}"]
    for rel, text in files.items():
        path = root / rel
        if check:
            have = path.read_text(encoding="utf-8") if path.exists() else None
            if have != text:
                errors.append(f"{rel}: out of date, run {REGEN}")
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
    if check:
        extra = sorted(
            p.relative_to(root)
            for p in (root / REF).glob("*.md")
            if p.relative_to(root) not in files
        )
        errors += [f"{p}: not generated by {REGEN}, remove it" for p in extra]
    return errors + check_prose(root, limits)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--check", action="store_true", help="write nothing; fail on any difference")
    ap.add_argument("--root", type=Path, default=ROOT)
    args = ap.parse_args(argv)
    errors = run(args.root, args.check)
    for e in errors:
        print(e, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())

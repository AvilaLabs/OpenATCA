#!/usr/bin/env python3
"""Check docs/safety/field-monitoring.toml against the hazard log and the code, and write the table.

Every hazard of the hazard log (docs/safety/hazard-log/, read by tools/hazard_log.py) needs an entry;
every counter an entry names must exist in the file it names; every gap must name a hazard-log open
item that is a HOLE (revisit: true).
Usage: field_monitoring.py check | table   (run from the repository root; stdlib only)
"""
import re, sys, tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
import hazard_log  # noqa: E402

TOML = ROOT / "docs/safety/field-monitoring.toml"
TABLE = ROOT / "docs/safety/FIELD_MONITORING.md"
BASES = {"requirement", "measured", "code", "ours"}


def load():
    return tomllib.loads(TOML.read_text()), hazard_log.load()


def found(kind, name, text):
    if kind == "field":
        return re.search(rf"\bpub(?:\([a-z]+\))?\s+{re.escape(name)}\s*:", text) is not None
    if kind == "fn":
        return re.search(rf"\bfn\s+{re.escape(name)}\b", text) is not None
    if kind == "variant":
        return re.search(rf"^\s*{re.escape(name)}\b", text, re.M) is not None
    return False


def problems(data, log, root=ROOT):
    errs, notes = [], []
    ids = [h["id"] for h in log["hazards"]]
    entries = {}
    for h in data.get("hazard", []):
        if h["id"] in entries:
            errs.append(f"{h['id']}: two entries")
        entries[h["id"]] = h
    for i in ids:
        if i not in entries:
            errs.append(f"{i}: no entry in field-monitoring.toml")
    for i in entries:
        if i not in ids:
            errs.append(f"{i}: not a hazard of the hazard log")
    holes = {o["id"]: o for o in log.get("open_items", []) if o.get("revisit") is True}
    for i, h in entries.items():
        inds, gaps = h.get("indicator", []), h.get("gap", [])
        if not inds and not gaps:
            errs.append(f"{i}: neither an indicator nor a gap")
        for n in inds:
            for k in ("means", "names", "kind", "file", "target", "basis"):
                if k not in n:
                    errs.append(f"{i}: indicator lacks {k}")
            b = n.get("basis")
            if b not in BASES:
                errs.append(f"{i}: basis {b!r} is not one of {sorted(BASES)}")
            elif b == "ours":
                for k in ("why", "next"):
                    if not n.get(k):
                        errs.append(f"{i}: basis ours needs {k}")
            elif not n.get("source"):
                errs.append(f"{i}: basis {b} needs source")
            if n.get("lands_with"):
                notes.append(f"{i}: counters in {n['file']} skipped (lands with {n['lands_with']})")
                continue
            path = root / n.get("file", "")
            if not path.is_file():
                errs.append(f"{i}: {n.get('file')} does not exist")
                continue
            text = path.read_text(errors="replace")
            for name in n.get("names", []):
                if not found(n.get("kind"), name, text):
                    errs.append(f"{i}: {name} ({n.get('kind')}) not found in {n['file']}")
        for g in gaps:
            for k in ("missing", "counter", "counts", "hole"):
                if not g.get(k):
                    errs.append(f"{i}: gap lacks {k}")
            if g.get("hole") not in holes:
                errs.append(f"{i}: gap names {g.get('hole')}, which is not an open item with revisit: true")
            elif g["counter"] not in holes[g["hole"]].get("detail", ""):
                errs.append(f"{i}: open item {g['hole']} does not name the counter {g['counter']}")
    return errs, notes


def table(data):
    out = ["# Field monitoring targets per hazard", "",
           "Generated from docs/safety/field-monitoring.toml by .github/scripts/field_monitoring.py; do not edit.", "",
           "| Hazard | Indicator (counters) | Target or alarm | Source of the target |", "|---|---|---|---|"]
    for h in data["hazard"]:
        first = True
        for n in h.get("indicator", []):
            src = n.get("source") if n["basis"] != "ours" else f"ours, unsourced: {n['why']} Next: {n['next']}"
            if n["basis"] == "requirement":
                src = "requirement " + src
            elif n["basis"] == "code":
                src = "code documentation: " + src
            elif n["basis"] == "measured":
                src = "measured baseline " + src
            names = ", ".join(f"`{x}`" for x in n["names"])
            if n.get("lands_with"):
                names += f" (lands with {n['lands_with']})"
            out.append(f"| {h['id'] if first else ''} | {n['means']} {names} in `{n['file']}` | {n['target']} | {src} |")
            first = False
        for g in h.get("gap", []):
            out.append(f"| {h['id'] if first else ''} | no indicator yet for: {g['missing']} Smallest counter: `{g['counter']}`, {g['counts']} | none | HOLE {g['hole']} (revisit: true)." + (f" Next: {g['next']}" if g.get("next") else "") + " |")
            first = False
    return "\n".join(out) + "\n"


def main(argv):
    data, log = load()
    if argv[1:] == ["table"]:
        TABLE.write_text(table(data))
        return 0
    errs, notes = problems(data, log)
    if argv[1:] == ["check"]:
        if TABLE.read_text() != table(data):
            errs.append("docs/safety/FIELD_MONITORING.md is out of date; run field_monitoring.py table")
    for n in notes:
        print("note:", n)
    for e in errs:
        print("error:", e)
    print(f"{len(data['hazard'])} entries, {len(errs)} errors")
    return 1 if errs else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

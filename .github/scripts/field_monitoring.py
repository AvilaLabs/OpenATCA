#!/usr/bin/env python3
"""Check docs/safety/field-monitoring.toml against the hazard log and the code, and write the table.

Every hazard of the hazard log (docs/safety/hazard-log/, read by tools/hazard_log.py) needs an entry
with one to three counts or the reason it has none; every gap must name a hazard-log open item that is
a HOLE (revisit: true). That each name is written by its program is checked by that program's tests.
Usage: field_monitoring.py check | table   (run from the repository root; stdlib only)
"""
import sys, tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
import hazard_log  # noqa: E402

TOML = ROOT / "docs/safety/field-monitoring.toml"
TABLE = ROOT / "docs/safety/FIELD_MONITORING.md"


def load():
    return tomllib.loads(TOML.read_text()), hazard_log.load()


def problems(data, log):
    errs = []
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
        names, reason = h.get("service", []), h.get("no_service_counter")
        if reason:
            if names:
                errs.append(f"{i}: counts and a reason for none")
        elif not 1 <= len(names) <= 3:
            errs.append(f"{i}: needs one to three counts in service, or no_service_counter")
        else:
            for k in ("shows", "reading"):
                if not h.get(k):
                    errs.append(f"{i}: entry lacks {k}")
        gaps = h.get("gap", [])
        for g in gaps:
            for k in ("missing", "counter", "counts", "hole"):
                if not g.get(k):
                    errs.append(f"{i}: gap lacks {k}")
            if g.get("hole") not in holes:
                errs.append(f"{i}: gap names {g.get('hole')}, which is not an open item with revisit: true")
            elif g["counter"] not in holes[g["hole"]].get("detail", ""):
                errs.append(f"{i}: open item {g['hole']} does not name the counter {g['counter']}")
    return errs


def table(data):
    out = ["# What is counted in service for each hazard", "",
           "Generated from docs/safety/field-monitoring.toml by .github/scripts/field_monitoring.py; do not edit.", "",
           "| Hazard | Counts | Written by | What they show | Reading |", "|---|---|---|---|---|"]
    for h in data["hazard"]:
        if h.get("no_service_counter"):
            out.append(f"| {h['id']} | none | nothing | {h['no_service_counter']} | |")
        else:
            names = ", ".join(f"`{x}`" for x in h["service"])
            writers = sorted({"dis-compare" if x.startswith("dis.") else "console" for x in h["service"]})
            out.append(f"| {h['id']} | {names} | {', '.join(writers)} | {h['shows']} | {h['reading']} |")
        for g in h.get("gap", []):
            out.append(f"| {h['id']} | no count yet for: {g['missing']} Smallest counter: `{g['counter']}`, {g['counts']} | | HOLE {g['hole']} (revisit: true)." + (f" Next: {g['next']}" if g.get("next") else "") + " | |")
    return "\n".join(out) + "\n"


def main(argv):
    data, log = load()
    if argv[1:] == ["table"]:
        TABLE.write_text(table(data))
        return 0
    errs = problems(data, log)
    if argv[1:] == ["check"]:
        if TABLE.read_text() != table(data):
            errs.append("docs/safety/FIELD_MONITORING.md is out of date; run field_monitoring.py table")
    for e in errs:
        print("error:", e)
    print(f"{len(data['hazard'])} entries, {len(errs)} errors")
    return 1 if errs else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

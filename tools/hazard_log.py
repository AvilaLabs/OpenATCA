#!/usr/bin/env python3
"""Read the hazard log, which is kept as one small file per entry under docs/safety/hazard-log/.

Layout (every other file or folder there is refused):

    log.json                          the log's own fields (schema, statuses, policies, sources)
    hazards/<id>.json                 one hazard each
    open-items/<id>.json              one open item each
    requirements/safety/<id>.json     one requirement assessment each, by class;
    requirements/non-safety/<id>.json the safety ones also give safety_requirement_ids
    requirements/withdrawn/<id>.json
    requirements/unresolved/<id>.json

One file per entry means two lanes that each add a requirement or a test link to different
entries never touch the same file. `load` puts the pieces back into the single object the
checkers read, with every list in id order. `canonical_bytes` is that object as two-space JSON,
the bytes a digest is taken over. oa-trace (tools/oa-trace/src/hazard_trace.rs) reads the same
layout with the same rules.

Usage: hazard_log.py check   (from the repository root; prints the entry counts)
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LOG_DIR = ROOT / "docs/safety/hazard-log"
LOG_FILE = "log.json"

# (folder, key in the assembled log). safety_requirement_ids comes from requirements/safety.
LISTS = (
    ("hazards", "hazards"),
    ("open-items", "open_items"),
    ("requirements/safety", "safety_requirement_assessments"),
    ("requirements/non-safety", "non_safety_requirement_assessments"),
    ("requirements/withdrawn", "withdrawn_requirement_assessments"),
    ("requirements/unresolved", "unresolved_requirement_assessments"),
)
REQUIREMENT_FOLDERS = {folder for folder, _ in LISTS if folder.startswith("requirements/")}
DERIVED = "safety_requirement_ids"
ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]*")

# On 7 Dec 2026 the split log was 1,841 files and 1,433,745 bytes, the largest file
# (a hazard with its test links) 33,700 bytes. The total cap is the 2 MiB the single
# file had; the per-file cap leaves a hazard room for several hundred verification refs.
# 4 MiB from 23 Dec 2026, when the log came to 1.94 MB on disk and 2 MiB as one document.
MAX_TOTAL_BYTES = 4 * 1024 * 1024
MAX_FILE_BYTES = 128 * 1024
MAX_FILES = 4_096


class HazardLogError(ValueError):
    pass


def _read_json(path: Path, budget: list[int]) -> object:
    if path.is_symlink() or not path.is_file():
        raise HazardLogError(f"{path}: must be a regular file")
    with path.open("rb") as stream:
        raw = stream.read(MAX_FILE_BYTES + 1)
    if len(raw) > MAX_FILE_BYTES:
        raise HazardLogError(f"{path}: exceeds the {MAX_FILE_BYTES}-byte file limit")
    budget[0] -= len(raw)
    budget[1] -= 1
    if budget[0] < 0:
        raise HazardLogError(f"{path}: hazard log exceeds the {MAX_TOTAL_BYTES}-byte total limit")
    if budget[1] < 0:
        raise HazardLogError(f"{path}: hazard log exceeds the {MAX_FILES}-file limit")
    try:
        return json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HazardLogError(f"{path}: {error}") from error


def _entries(folder: Path, budget: list[int]) -> list[dict]:
    if not folder.exists() and not folder.is_symlink():
        return []
    if folder.is_symlink() or not folder.is_dir():
        raise HazardLogError(f"{folder}: must be a folder")
    entries = []
    for path in sorted(folder.iterdir()):
        name = path.name
        if not name.endswith(".json") or not ID.fullmatch(name[: -len(".json")]):
            raise HazardLogError(f"{path}: only <id>.json files belong here")
        entry = _read_json(path, budget)
        if not isinstance(entry, dict):
            raise HazardLogError(f"{path}: must be a JSON object")
        if entry.get("id") != name[: -len(".json")]:
            raise HazardLogError(f"{path}: its id must match the file name")
        entries.append(entry)
    entries.sort(key=lambda entry: entry["id"])
    return entries


def _check_layout(root: Path) -> None:
    allowed = {LOG_FILE, "hazards", "open-items", "requirements"}
    for path in root.iterdir():
        if path.name not in allowed:
            raise HazardLogError(f"{path}: not part of the hazard log layout")
    requirements = root / "requirements"
    if requirements.exists():
        if requirements.is_symlink() or not requirements.is_dir():
            raise HazardLogError(f"{requirements}: must be a folder")
        for path in requirements.iterdir():
            if f"requirements/{path.name}" not in REQUIREMENT_FOLDERS:
                raise HazardLogError(f"{path}: not part of the hazard log layout")


def load(root: Path = LOG_DIR) -> dict:
    if root.is_symlink() or not root.is_dir():
        raise HazardLogError(f"{root}: hazard log folder not found")
    _check_layout(root)
    budget = [MAX_TOTAL_BYTES, MAX_FILES]
    log = _read_json(root / LOG_FILE, budget)
    if not isinstance(log, dict):
        raise HazardLogError(f"{root / LOG_FILE}: must be a JSON object")
    for _, key in LISTS:
        if key in log:
            raise HazardLogError(f"{root / LOG_FILE}: {key} belongs in its own files, not log.json")
    if DERIVED in log:
        raise HazardLogError(f"{root / LOG_FILE}: {DERIVED} comes from requirements/safety, not log.json")
    seen: dict[str, str] = {}
    for folder, key in LISTS:
        log[key] = _entries(root / folder, budget)
        if folder in REQUIREMENT_FOLDERS:
            for entry in log[key]:
                if entry["id"] in seen:
                    raise HazardLogError(
                        f"{root / folder / (entry['id'] + '.json')}: {entry['id']} is also in {seen[entry['id']]}"
                    )
                seen[entry["id"]] = folder
    log[DERIVED] = [entry["id"] for entry in log["safety_requirement_assessments"]]
    return log


def canonical_bytes(log: dict) -> bytes:
    return (json.dumps(log, indent=2) + "\n").encode("utf-8")


def main(argv: list[str]) -> int:
    if argv[1:] != ["check"]:
        print(__doc__.strip().splitlines()[-1], file=sys.stderr)
        return 2
    try:
        log = load()
    except HazardLogError as error:
        print(f"hazard log: {error}", file=sys.stderr)
        return 1
    print(", ".join(f"{key} {len(log[key])}" for _, key in LISTS))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

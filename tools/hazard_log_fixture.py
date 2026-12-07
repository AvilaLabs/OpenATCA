"""Test helper: write a single hazard log object in the folder layout tools/hazard_log.py reads."""
import json
from pathlib import Path

import hazard_log


def write_entry(root: Path, relative: str, content) -> Path:
    """Write one file under the log folder; bytes and str are written as given, other values as JSON."""
    path = Path(root) / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, str):
        content = content.encode("utf-8")
    if not isinstance(content, bytes):
        content = (json.dumps(content, indent=2) + "\n").encode("utf-8")
    path.write_bytes(content)
    return path


def write_layout(root: Path, log: dict) -> Path:
    """Split `log` into log.json plus one file per entry; safety_requirement_ids is derived on load."""
    rest = {key: value for key, value in log.items() if key != hazard_log.DERIVED}
    for folder, key in hazard_log.LISTS:
        for entry in rest.pop(key, []):
            write_entry(root, f"{folder}/{entry['id']}.json", entry)
    write_entry(root, hazard_log.LOG_FILE, rest)
    return Path(root)

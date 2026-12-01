#!/usr/bin/env python3
"""Every `uses:` in the workflows names a full 40-hex commit SHA, never a tag or branch."""
from __future__ import annotations

import re
import sys
from pathlib import Path

USES = re.compile(r"^\s*(?:-\s+)?uses:\s*([^\s#]+)")
PINNED = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_./-]+@[0-9a-f]{40}$")


def floating_uses(text: str, name: str) -> list[str]:
    """One message per `uses:` line that is not pinned to a commit SHA. Local `./` actions pass."""
    problems = []
    for number, line in enumerate(text.splitlines(), 1):
        found = USES.match(line)
        if found and not found.group(1).startswith("./") and not PINNED.match(found.group(1)):
            problems.append(f"{name}:{number}: {found.group(1)} is not pinned to a 40-hex commit SHA")
    return problems


def main(argv: list[str]) -> int:
    root = Path(argv[1]) if len(argv) > 1 else Path(".github/workflows")
    files = sorted(list(root.glob("*.yml")) + list(root.glob("*.yaml")))
    if not files:
        print(f"no workflow files under {root}", file=sys.stderr)
        return 1
    problems = [p for f in files for p in floating_uses(f.read_text(encoding="utf-8"), str(f))]
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

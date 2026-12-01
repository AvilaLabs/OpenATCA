#!/usr/bin/env python3
"""B9 ratchet: the unsplit allowlist and the float-method budget only shrink against the base commit.

CI passes the base commit that the B6 step uses. A file absent at the base has nothing to compare.
"""
import subprocess
import sys

ALLOWLIST = "tools/oa-trace/unsplit-allowlist.txt"
FLOAT_BUDGET = "tools/oa-trace/unsplit-float-budget.txt"


def parse_allowlist(text):
    names = set()
    for line in text.splitlines():
        name = line.split("#", 1)[0].strip()
        if name:
            names.add(name)
    return names


def parse_budget(text):
    budget = {}
    for line in text.splitlines():
        entry = line.split("#", 1)[0].split()
        if not entry:
            continue
        if len(entry) != 2 or not entry[1].isdigit():
            raise ValueError(f"budget entry {line!r} is not `crate count`")
        budget[entry[0]] = int(entry[1])
    return budget


def growth(base_allow, cur_allow, base_budget, cur_budget):
    """Failure messages for every crate or budget that grew relative to the base."""
    errors = []
    for name in sorted(cur_allow - base_allow):
        errors.append(f"{ALLOWLIST}: {name}: B9 allowlist grew; a crate can only leave it")
    for name, count in sorted(cur_budget.items()):
        if name not in base_budget:
            errors.append(f"{FLOAT_BUDGET}: {name}: B9 float budget gained an entry ({count}); budgets only fall")
        elif count > base_budget[name]:
            errors.append(
                f"{FLOAT_BUDGET}: {name}: B9 float budget rose from {base_budget[name]} to {count}; it only falls"
            )
    return errors


def at_base(base, path):
    listed = subprocess.run(["git", "ls-tree", base, "--", path], capture_output=True, text=True, check=True)
    if not listed.stdout.strip():
        return None
    return subprocess.run(["git", "show", f"{base}:{path}"], capture_output=True, text=True, check=True).stdout


def main(argv):
    if len(argv) != 2:
        print("usage: check_b9_ratchet.py <base-commit>", file=sys.stderr)
        return 2
    base = argv[1]
    with open(ALLOWLIST, encoding="utf-8") as f:
        cur_allow = parse_allowlist(f.read())
    with open(FLOAT_BUDGET, encoding="utf-8") as f:
        cur_budget = parse_budget(f.read())
    base_allow_text = at_base(base, ALLOWLIST)
    base_budget_text = at_base(base, FLOAT_BUDGET)
    errors = []
    if base_allow_text is not None and base_budget_text is not None:
        errors = growth(parse_allowlist(base_allow_text), cur_allow, parse_budget(base_budget_text), cur_budget)
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        return 1
    print("B9 ratchet: allowlist and float budget did not grow")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

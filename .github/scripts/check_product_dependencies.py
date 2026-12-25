#!/usr/bin/env python3
"""Fail when a product program's dependency tree holds a measurement, validation or demo crate.

The product programs are the binaries of `oa-regional-session` (oa-regional-console, oa-regional-session,
regional-recording-import, regional-bundle), the node program of `oa-node`, `oa-serve-witness` and `oa-log-link`. Cargo lists dependencies by
package, not by binary, so the tree of the package is the tree of each of its programs. The tree is read with
`cargo tree -e normal -p PACKAGE --prefix none --format "{p}"` (normal edges only: a dev-dependency is not
linked into a program). A package fails when its tree holds `oa-regional-measure`, any crate whose
source lives under `validation/` or `fuzz/`, or a demo crate (a name beginning `oa-demo`).

`check_product_dependencies.py` runs the check; `--tree FILE` reads a saved `cargo tree` listing
instead (the test uses it with a fixture). Row w2-68, first slice.
"""
import re
import subprocess
import sys

# The packages whose programs are the product.
PRODUCT_PACKAGES = ("oa-regional-session", "oa-node", "oa-serve-witness", "oa-log-link")
# Names that never appear in a product program's tree.
FORBIDDEN_NAMES = ("oa-regional-measure",)
FORBIDDEN_PREFIXES = ("oa-demo",)
FORBIDDEN_PATH_PARTS = ("/validation/", "/fuzz/")

LINE = re.compile(r"^(?P<name>[A-Za-z0-9_\-]+) v(?P<version>\S+)(?: \((?P<source>[^)]*)\))?")


def violations(listing):
    """The forbidden crates in a `cargo tree --prefix none --format "{p}"` listing, as sorted lines."""
    found = set()
    for raw in listing.splitlines():
        match = LINE.match(raw.strip())
        if not match:
            continue
        name = match.group("name")
        source = match.group("source") or ""
        padded = "/" + source.replace("\\", "/") + "/"
        if (
            name in FORBIDDEN_NAMES
            or name.startswith(FORBIDDEN_PREFIXES)
            or any(part in padded for part in FORBIDDEN_PATH_PARTS)
        ):
            found.add(f"{name} ({source})" if source else name)
    return sorted(found)


def tree(package):
    out = subprocess.run(
        ["cargo", "tree", "-e", "normal", "-p", package, "--prefix", "none", "--format", "{p}", "--locked"],
        check=True,
        capture_output=True,
        text=True,
    )
    return out.stdout


def main(argv):
    if len(argv) == 3 and argv[1] == "--tree":
        listings = {argv[2]: open(argv[2]).read()}
    elif len(argv) == 1:
        listings = {package: tree(package) for package in PRODUCT_PACKAGES}
    else:
        print("usage: check_product_dependencies.py [--tree FILE]", file=sys.stderr)
        return 2
    failed = False
    for package, listing in listings.items():
        for line in violations(listing):
            print(f"{package}: a product program links {line}")
            failed = True
    if not failed:
        print("product programs link no measurement, validation or demo crate")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

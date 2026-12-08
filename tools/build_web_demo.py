#!/usr/bin/env python3
"""Builds the web demo's static site: the wasm module without its custom sections, and the page files."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess

import web_demo_checks as checks

REPO = Path(__file__).resolve().parent.parent
WEB = REPO / 'tools/oa-web-demo/web'
# The wasm stack is 1 MiB by default; the engine is a quarter of a megabyte by value, so a build
# moves it a few times. Four MiB leaves room, and counts in the memory the budget measures.
STACK_FLAGS = '-C link-arg=-zstack-size=4194304'


def build_wasm(extra_flags=''):
    """Builds the wasm module in release mode and returns the path of the artifact."""
    env = dict(os.environ)
    env['RUSTFLAGS'] = f"{env.get('RUSTFLAGS', '')} {STACK_FLAGS} {extra_flags}".strip()
    command = ['cargo', '+1.89.0', 'build', '--release', '--locked', '--offline', '-p', 'oa-web-demo',
               '--lib', '--target', 'wasm32-unknown-unknown', '--message-format=json-render-diagnostics']
    build = subprocess.run(command, cwd=REPO, env=env, check=True, capture_output=True, text=True, timeout=1800)
    found = []
    for line in build.stdout.splitlines():
        row = json.loads(line)
        if row.get('reason') == 'compiler-artifact' and row['target']['name'] == 'oa_web_demo':
            found.extend(Path(p) for p in row['filenames'] if p.endswith('.wasm'))
    if len(found) != 1:
        raise RuntimeError('expected one oa_web_demo wasm artifact')
    return found[0].resolve(strict=True)


def assemble(out, wasm_path):
    """Writes the shipped files into `out` (a new directory) and returns their bytes by name."""
    out.mkdir(parents=True, exist_ok=False)
    files = {}
    for name in sorted(checks.PAGE | checks.FONTS):
        files[name] = (WEB / name).read_bytes()
    files['demo.wasm'] = checks.strip_custom_sections(Path(wasm_path).read_bytes())
    for name, data in files.items():
        (out / name).parent.mkdir(exist_ok=True)
        (out / name).write_bytes(data)
    return files


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--wasm', type=Path, help='use this module instead of building one')
    args = parser.parse_args()
    wasm = args.wasm or build_wasm()
    files = assemble(args.out, wasm)
    raw = Path(wasm).read_bytes()
    manifest = {
        'raw_wasm_sha256': hashlib.sha256(raw).hexdigest(),
        'files': {name: hashlib.sha256(data).hexdigest() for name, data in files.items()},
    }
    print(json.dumps(manifest, indent=2))


if __name__ == '__main__':
    main()

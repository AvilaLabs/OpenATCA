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


# The files whose names carry a short hash of their content, in the order they are made: each one's
# references are rewritten to the hashed names of the ones before it, so its own hash covers them.
HASHED = ('demo.wasm', 'api.js', 'slides.js', 'demo.css', 'demo.js', 'index.html')
KEPT_NAME = {'index.html'}
# What each file says of another, as exact text, with the logical name that stands in it. Each must be
# found exactly once; a reference the build does not know of fails the build, and the check of the
# shipped set (web_demo_checks.logical_texts) finds any that is left under its fixed name.
REFERENCES = {
    'demo.js': (("'./api.js'", 'api.js'), ("'./slides.js'", 'slides.js'), ("'demo.wasm'", 'demo.wasm')),
    'index.html': (('src="demo.js"', 'demo.js'), ('href="demo.css"', 'demo.css')),
}
# The CI measurement page (never shipped) names the same two files; the budget run makes it name the built ones.
MEASURE_REFERENCES = (("'./api.js'", 'api.js'), ("'demo.wasm'", 'demo.wasm'))
# The module's size in bytes is written into demo.js, for the loading line (the transfer's own length is
# the compressed size, and the bytes counted are the module's).
SIZE_MARK = 'const WASM_BYTES = 0;'


def short_hash(data):
    return hashlib.sha256(data).hexdigest()[:8]


def hashed_name(name, data):
    stem, dot, ext = name.rpartition('.')
    return f'{stem}.{short_hash(data)}.{ext}'


def rewrite(text, references, names):
    """`text` with each reference in `references` made to name its hashed file; each must occur once."""
    for quoted, logical in references:
        if text.count(quoted) != 1:
            raise RuntimeError(f'expected one {quoted}, found {text.count(quoted)}')
        text = text.replace(quoted, quoted.replace(logical, names[logical]))
    return text


def assemble(out, wasm_path):
    """Writes the shipped files into `out` (a new directory), the hashed ones under names that carry a short
    hash of their content, and manifest.json beside them. Returns their bytes by logical name."""
    out.mkdir(parents=True, exist_ok=False)
    files = {}
    for name in sorted(checks.PAGE | checks.FONTS):
        files[name] = (WEB / name).read_bytes()
    raw = Path(wasm_path).read_bytes()
    files['demo.wasm'] = checks.strip_custom_sections(raw)
    names = {}
    for name in HASHED:
        data = files[name]
        if name == 'demo.js':
            text = data.decode('utf-8')
            if text.count(SIZE_MARK) != 1:
                raise RuntimeError('demo.js has no size mark')
            data = text.replace(SIZE_MARK, f"const WASM_BYTES = {len(files['demo.wasm'])};").encode('utf-8')
        if name in REFERENCES:
            data = rewrite(data.decode('utf-8'), REFERENCES[name], names).encode('utf-8')
        files[name] = data
        names[name] = name if name in KEPT_NAME else hashed_name(name, data)
    for name, data in files.items():
        target = out / names.get(name, name)
        target.parent.mkdir(exist_ok=True)
        target.write_bytes(data)
    manifest = {
        'raw_wasm_sha256': hashlib.sha256(raw).hexdigest(),
        'files': {name: hashlib.sha256(data).hexdigest() for name, data in files.items()},
        'names': names,
    }
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return files


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--wasm', type=Path, help='use this module instead of building one')
    args = parser.parse_args()
    wasm = args.wasm or build_wasm()
    assemble(args.out, wasm)
    print((args.out / 'manifest.json').read_text(), end='')


if __name__ == '__main__':
    main()

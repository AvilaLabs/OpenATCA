#!/usr/bin/env python3
"""Checks of the web demo's shipped files (OA-DEMO-010, OA-DEMO-011): what it ships, how big, how fast.

The pure functions here are tested by test_web_demo_checks.py. The browser run is in
check_web_demo_budgets.py and the wasm replay in check_web_demo_parity.py.
"""
import gzip
import hashlib
import json
from pathlib import Path
import re

# The limits of docs/design/WEB_DEMO.md section (g). Sizes are bytes of gzip level 9, megabytes are
# decimal, and times are milliseconds. The traffic cut is inside the wasm file, so the data and the
# map share the wasm limit with the module.
LIMITS = {
    'total_gzip_bytes': 4_000_000,
    'wasm_gzip_bytes': 2_500_000,
    'page_gzip_bytes': 50_000,
    'memory_peak_bytes': 64_000_000,
    'memory_hard_cap_bytes': 128_000_000,
    'tick_p95_ms': 8.0,
    'frame_p95_ms': 16.0,
    'input_to_frame_ms': 100.0,
}

# The fonts (B612, SIL OFL) are the page's own files, beside their licence text. They are not part of the
# page's 50 kB; the total limit counts them.
FONTS = {f'fonts/{name}' for name in ('B612-Regular.woff2', 'B612-Bold.woff2', 'B612Mono-Regular.woff2', 'B612Mono-Bold.woff2', 'OFL.txt')}
PAGE = {'index.html', 'demo.js', 'api.js', 'slides.js', 'demo.css'}
SHIPPED = PAGE | FONTS | {'demo.wasm'}


# The page's own files other than index.html are served under names with a short hash of their content
# (demo.3f2a91c0.wasm), and manifest.json beside them says which is which. It is not a shipped file.
MANIFEST = 'manifest.json'


def read_site(directory):
    """The files of a built site by logical name (the name without its hash), as they are served, and the
    manifest's map of logical to served names. A name the manifest does not hold stays as it is, so the
    check of the shipped set sees it; a served name whose hash is not its content's is a problem."""
    directory = Path(directory)
    served = {path.relative_to(directory).as_posix(): path.read_bytes() for path in sorted(directory.rglob('*')) if path.is_file()}
    manifest = json.loads(served.pop(MANIFEST).decode('utf-8'))
    names = manifest['names']
    by_served = {hashed: logical for logical, hashed in names.items()}
    files = {by_served.get(name, name): data for name, data in served.items()}
    problems = []
    for logical, hashed in names.items():
        data = files.get(logical)
        if data is None:
            problems.append(f'manifest names {hashed} and it is not served')
        elif logical != hashed and f'.{hashlib.sha256(data).hexdigest()[:8]}.' not in hashed:
            problems.append(f'{hashed} is not named for its content')
        elif hashlib.sha256(data).hexdigest() != manifest['files'].get(logical):
            problems.append(f'{hashed} differs from the manifest')
    return files, names, problems


def logical_text(files, names, name):
    """The text of a shipped file with each hashed name read as its logical name, so the checks of what a
    file says hold whatever the hash is. A fixed name left in a reference after the build is reported
    by `stale_references`."""
    text = files.get(name, b'').decode('utf-8', 'replace')
    for logical, hashed in (names or {}).items():
        if logical != hashed:
            text = text.replace(hashed, logical)
    return text


def stale_references(files, names):
    """References that still use a fixed name where the file is served under a hashed one."""
    problems = []
    for name, quoted_names in (('index.html', ('src="{}"', 'href="{}"')), ('demo.js', ("'./{}'", "'{}'"))):
        text = files.get(name, b'').decode('utf-8', 'replace')
        for logical, hashed in names.items():
            if logical == hashed or logical == name:
                continue
            for form in quoted_names:
                if form.format(logical) in text:
                    problems.append(f'{name} still names {logical}')
    return problems


def gzip_size(data):
    # mtime 0 keeps the bytes, and so the size, the same on every run
    return len(gzip.compress(data, compresslevel=9, mtime=0))


def sizes(files):
    """The gzip size of each shipped file, and the three sums the limits name."""
    per_file = {name: gzip_size(data) for name, data in sorted(files.items())}
    return {
        'files': per_file,
        'total_gzip_bytes': sum(per_file.values()),
        'wasm_gzip_bytes': per_file.get('demo.wasm', 0),
        'page_gzip_bytes': sum(size for name, size in per_file.items() if name in PAGE),
    }


def percentile(values, fraction):
    """Nearest rank: the smallest value with at least `fraction` of the samples at or below it."""
    if not values:
        raise ValueError('no samples')
    ordered = sorted(values)
    rank = -(-len(ordered) * fraction // 1)
    return ordered[max(int(rank), 1) - 1]


def evaluate(measured, limits=LIMITS):
    """The limits that a measurement misses, as text; empty when every one holds. A value equal to
    its limit holds."""
    failures = []
    for key, limit in limits.items():
        value = measured.get(key)
        if value is None:
            failures.append(f'{key}: not measured')
        elif value > limit:
            failures.append(f'{key}: {value} is over the limit {limit}')
    return failures


FORBIDDEN_JS = (
    'XMLHttpRequest', 'WebSocket', 'EventSource', 'sendBeacon', 'document.cookie',
    'sessionStorage', 'indexedDB', 'importScripts', 'import(', 'http://', 'https://', 'Worker(',
    'serviceWorker', 'caches.',
)


def static_problems(files, names=None):
    """What is wrong with the shipped set: a file too many or too few, any address that is not the
    page's own, any storage, and any network call but the one fetch of the module."""
    problems = []
    present = set(files)
    if present != SHIPPED:
        problems.append(f'shipped files differ: extra {sorted(present - SHIPPED)} missing {sorted(SHIPPED - present)}')
    problems += stale_references(files, names or {})
    html = logical_text(files, names, 'index.html')
    for token in ('http://', 'https://', 'src="//', 'href="//'):
        if token in html:
            problems.append(f'index.html names an outside address ({token})')
    scripts = re.findall(r'<script\b[^>]*>', html)
    if scripts != ['<script type="module" src="demo.js">']:
        problems.append(f'index.html scripts are not exactly demo.js: {scripts}')
    links = re.findall(r'<link\b[^>]*>', html)
    if links != ['<link rel="stylesheet" href="demo.css">']:
        problems.append(f'index.html links are not exactly demo.css: {links}')
    if re.search(r'<(img|iframe|object|embed|video|audio|form)\b', html):
        problems.append('index.html embeds or submits something')
    if "default-src 'none'" not in html:
        problems.append("index.html has no default-src 'none' policy")
    if "font-src 'self'" not in html:
        problems.append("index.html does not allow the page's own fonts (font-src 'self')")
    css = logical_text(files, names, 'demo.css')
    # The only thing the stylesheet loads is one of the page's own fonts, from fonts/.
    loads = [re.fullmatch(r"""['"]?(fonts/[\w-]+\.woff2)['"]?""", target.strip()) for target in re.findall(r'url\(([^)]*)\)', css)]
    if '@import' in css or any(m is None or m.group(1) not in FONTS for m in loads):
        problems.append('demo.css loads something but its own fonts')
    fetches = 0
    for name in sorted(PAGE & {'demo.js', 'api.js', 'slides.js'} & present):
        text = logical_text(files, names, name)
        for token in FORBIDDEN_JS:
            if token in text:
                problems.append(f'{name} uses {token}')
        if 'localStorage' in text:
            # Only demo.js, only to read and write the intro flag under its one key.
            uses = re.findall(r'localStorage\.(\w+)\(([^),]*)', text)
            if name != 'demo.js' or len(uses) != text.count('localStorage') or any(m not in ('getItem', 'setItem') or k.strip() != 'INTRO_KEY' for m, k in uses):
                problems.append(f'{name} uses localStorage other than for the intro flag')
        for target in re.findall(r"""\bfrom\s+['"]([^'"]+)['"]""", text):
            if not target.startswith('./'):
                problems.append(f'{name} imports {target}')
        fetches += len(re.findall(r'\bfetch\s*\(', text))
    if fetches != 1:
        problems.append(f'the page has {fetches} fetch calls, not one')
    if re.search(r"""load\(\s*['"](?!demo\.wasm['"])""", logical_text(files, names, 'demo.js')):
        problems.append('demo.js loads a module other than demo.wasm')
    return problems


def strip_custom_sections(wasm):
    """The module without its custom sections (names, producers, debug info), which the browser
    never reads. Every other byte is kept, so the module runs the same."""
    if wasm[:8] != b'\x00asm\x01\x00\x00\x00':
        raise ValueError('not a wasm module of version 1')
    out = bytearray(wasm[:8])
    at = 8
    while at < len(wasm):
        section_id = wasm[at]
        size, length = 0, 0
        while True:
            byte = wasm[at + 1 + length]
            size |= (byte & 0x7F) << (7 * length)
            length += 1
            if not byte & 0x80:
                break
        end = at + 1 + length + size
        if end > len(wasm):
            raise ValueError('a section runs past the end of the module')
        if section_id != 0:
            out += wasm[at:end]
        at = end
    return bytes(out)

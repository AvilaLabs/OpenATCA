#!/usr/bin/env python3
"""Replay parity of the web demo (OA-DEMO-009): the native session (`crates/oa-demo-engine/tests/web_replay.rs`) and the actual wasm
module, run through Node's built-in WebAssembly, give the same reference logs and the same frame
digests for free play and the three scenarios, and for a saved problem report with entries and failure drills (OA-DEMO-015)."""
import argparse
import os
from pathlib import Path
import subprocess

import build_web_demo as build

REPO = build.REPO
INTERVAL_MS = 60000


def run(command, **kwargs):
    done = subprocess.run(command, cwd=REPO, capture_output=True, text=True, timeout=1800, **kwargs)
    if done.returncode:
        raise SystemExit(f'{command[0]} failed with status {done.returncode}\n{done.stdout[-4000:]}\n{done.stderr[-4000:]}')
    return done


def native_lines(report):
    """The native reference logs and digests: lines `WEBREPLAY log CHOICE HEX` and `WEBREPLAY digest CHOICE HEX`, and
    for the saved report `WEBREPLAY digest report HEX`."""
    env = dict(os.environ, OA_WEB_REPLAY_INTERVAL_MS=str(INTERVAL_MS), OA_WEB_REPORT=str(report))
    command = ['cargo', '+1.89.0', 'test', '--release', '--locked', '--offline', '-p', 'oa-demo-engine',
               '--test', 'web_replay', '--', '--nocapture', '--test-threads=1']
    out = run(command, env=env).stdout
    # the harness prints `test NAME ... ` before the test runs, so the first line may not start the line
    return [line[line.index('WEBREPLAY '):].split() for line in out.splitlines() if 'WEBREPLAY ' in line]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--site', type=Path, help='an assembled site, to test the same files as the budget run')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    site = args.site or args.out / 'site'
    if not args.site:
        build.assemble(site, build.build_wasm())
    native = args.out / 'native'
    native.mkdir()
    # A report made by the page's own code, saved as a file; the native run replays that file.
    report = native / 'report.json'
    print(run(['node', REPO / 'tools/oa-web-demo/check_parity.mjs', 'make-report', site, report]).stdout)
    lines = native_lines(report)
    if len(lines) < 8:
        raise SystemExit(f'native replay printed {len(lines)} lines')
    for kind, choice, value in (line[1:] for line in lines):
        name = f'log-{choice}.hex' if kind == 'log' else f'digests-{choice}.txt'
        with open(native / name, 'a') as handle:
            handle.write(value + '\n')
    result = run(['node', REPO / 'tools/oa-web-demo/check_parity.mjs', site, native, str(INTERVAL_MS)])
    print(result.stdout)


if __name__ == '__main__':
    main()

#!/usr/bin/env python3
"""Budgets of the web demo (OA-DEMO-010, design section (g)): the gzip size of each shipped file, and
in a headless browser the wasm memory peak and the tick, frame and input times over the scenario
runs; the shipped set has no outside address, storage or second network call (OA-DEMO-011).

The browser is whatever the runner has installed (google-chrome); nothing is downloaded. A local
server hands it the built site and the measurement page, which posts its figures back."""
import argparse
import http.server
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading

import build_web_demo as build
import web_demo_checks as checks

REPO = build.REPO
BROWSERS = ('google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser')
TIMEOUT_S = 1200


def serve(directory, done):
    class Handler(http.server.SimpleHTTPRequestHandler):
        received = None

        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=str(directory), **kwargs)

        def do_POST(self):
            if self.path != '/result':
                self.send_error(404)
                return
            body = self.rfile.read(int(self.headers.get('Content-Length', '0')))
            Handler.received = json.loads(body)
            self.send_response(204)
            self.end_headers()
            done.set()

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, Handler


def measure(site):
    """Runs the measurement page in a headless browser and returns its figures."""
    browser = next((path for name in BROWSERS if (path := shutil.which(name))), None)
    if browser is None:
        raise SystemExit('no headless browser on this runner (looked for ' + ', '.join(BROWSERS) + ')')
    with tempfile.TemporaryDirectory() as scratch:
        served = Path(scratch) / 'served'
        shutil.copytree(site, served)
        # The measurement page names the page's modules by their fixed names; it is given the built ones.
        names = json.loads((served / checks.MANIFEST).read_text())['names']
        shutil.copy(REPO / 'tools/oa-web-demo/ci/measure.html', served / 'measure.html')
        script = (REPO / 'tools/oa-web-demo/ci/measure.js').read_text()
        (served / 'measure.js').write_text(build.rewrite(script, build.MEASURE_REFERENCES, names))
        done = threading.Event()
        server, handler = serve(served, done)
        port = server.server_address[1]
        profile = Path(scratch) / 'profile'
        process = subprocess.Popen(
            [browser, '--headless=new', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage', '--no-first-run',
             '--disable-extensions', f'--user-data-dir={profile}', f'http://127.0.0.1:{port}/measure.html'],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            if not done.wait(TIMEOUT_S):
                raise SystemExit(f'the browser posted no result in {TIMEOUT_S} s')
        finally:
            process.terminate()
            try:
                process.wait(30)
            except subprocess.TimeoutExpired:
                process.kill()
            server.shutdown()
        result = handler.received
    if 'error' in result:
        raise SystemExit('the measurement page failed:\n' + result['error'])
    return result


def figures(site_files, browser_result):
    """The measured values the limits name, from the sizes and the browser's samples."""
    out = {k: v for k, v in checks.sizes(site_files).items() if k != 'files'}
    out['memory_peak_bytes'] = browser_result['memory_peak_bytes']
    out['memory_hard_cap_bytes'] = browser_result['memory_peak_bytes']
    out['tick_p95_ms'] = checks.percentile(browser_result['ticks'], 0.95)
    out['frame_p95_ms'] = checks.percentile(browser_result['frames'], 0.95)
    out['input_to_frame_ms'] = max(browser_result['inputs'])
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--site', type=Path, help='an assembled site; built here when absent')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    site = args.site or args.out / 'site'
    if not args.site:
        build.assemble(site, build.build_wasm())
    site_files, names, site_problems = checks.read_site(site)
    failures = [f'static: {problem}' for problem in site_problems + checks.static_problems(site_files, names)]
    browser_result = measure(site)
    for choice, run in sorted(browser_result['runs'].items()):
        if choice != '0' and not run.get('log_matches_reference'):
            failures.append(f'choice {choice}: the typed session did not log the reference log')
    measured = figures(site_files, browser_result)
    failures += checks.evaluate(measured)
    report = {
        'sizes': checks.sizes(site_files), 'measured': measured, 'limits': checks.LIMITS,
        'runs': browser_result['runs'], 'memory_start_bytes': browser_result['memory_start_bytes'],
        'samples': {k: len(browser_result[k]) for k in ('ticks', 'frames', 'inputs')},
        'tick_max_ms': max(browser_result['ticks']), 'frame_max_ms': max(browser_result['frames']),
        # where a frame's time goes, reported and not limited
        'render_p50_ms': checks.percentile(browser_result['renders'], 0.5),
        'render_p95_ms': checks.percentile(browser_result['renders'], 0.95),
        'paint_p50_ms': checks.percentile(browser_result['paints'], 0.5),
        'paint_p95_ms': checks.percentile(browser_result['paints'], 0.95),
        'frame_p50_ms': checks.percentile(browser_result['frames'], 0.5),
        'user_agent': browser_result['user_agent'], 'failures': failures,
    }
    (args.out / 'budgets.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))
    if failures:
        raise SystemExit('web demo budgets: ' + '; '.join(failures))
    print('web demo budgets PASS')


if __name__ == '__main__':
    main()

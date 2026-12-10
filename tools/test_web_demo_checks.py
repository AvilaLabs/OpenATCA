#!/usr/bin/env python3
"""Tests of web_demo_checks.py: the limits of the web demo, the shipped set, and the strip."""
import copy
import json
from pathlib import Path
import tempfile
import unittest

import build_web_demo as build

import web_demo_checks as w

GOOD = {
    'index.html': (
        b'<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; font-src \'self\'">'
        b'<link rel="stylesheet" href="demo.css"><script type="module" src="demo.js"></script>'
    ),
    'demo.js': b"import {load} from './api.js';\nimport {Intro} from './slides.js';\nawait load('demo.wasm');\n",
    'slides.js': b'export class Intro {}\n',
    'api.js': b"export async function load(url) { return fetch(url); }\n",
    'demo.css': b'@font-face { font-family: B612; src: url(fonts/B612-Regular.woff2) format("woff2"); }\nbody { margin: 0; }\n',
    **{name: b'font' for name in w.FONTS},
    'demo.wasm': b'\x00asm\x01\x00\x00\x00',
}

MEASURED = {key: value for key, value in w.LIMITS.items()}


def leb(n):
    out = bytearray()
    while True:
        byte = n & 0x7F
        n >>= 7
        out.append(byte | (0x80 if n else 0))
        if not n:
            return bytes(out)


class Checks(unittest.TestCase):
    # REQ: OA-DEMO-010
    def test_the_limits_are_those_of_the_design(self):
        self.assertEqual(w.LIMITS['total_gzip_bytes'], 4_000_000)
        self.assertEqual(w.LIMITS['wasm_gzip_bytes'], 2_500_000)
        self.assertEqual(w.LIMITS['page_gzip_bytes'], 50_000)
        self.assertEqual(w.LIMITS['memory_peak_bytes'], 64_000_000)
        self.assertEqual(w.LIMITS['memory_hard_cap_bytes'], 128_000_000)
        self.assertEqual(w.LIMITS['tick_p95_ms'], 8.0)
        self.assertEqual(w.LIMITS['frame_p95_ms'], 16.0)
        self.assertEqual(w.LIMITS['input_to_frame_ms'], 100.0)

    # REQ: OA-DEMO-010
    def test_a_value_at_its_limit_holds_and_one_above_it_fails_each_limit_alone(self):
        self.assertEqual(w.evaluate(MEASURED), [])
        for key, limit in w.LIMITS.items():
            over = dict(MEASURED, **{key: limit + (1 if isinstance(limit, int) else 0.001)})
            failures = w.evaluate(over)
            self.assertEqual(len(failures), 1, key)
            self.assertTrue(failures[0].startswith(f'{key}: '), failures)
            under = dict(MEASURED, **{key: 0})
            self.assertEqual(w.evaluate(under), [], key)

    # REQ: OA-DEMO-010
    def test_a_limit_that_was_not_measured_fails(self):
        for key in w.LIMITS:
            missing = {k: v for k, v in MEASURED.items() if k != key}
            self.assertEqual(w.evaluate(missing), [f'{key}: not measured'])

    # REQ: OA-DEMO-010
    def test_the_percentile_is_the_nearest_rank(self):
        values = list(range(1, 101))
        self.assertEqual(w.percentile(values, 0.95), 95)
        self.assertEqual(w.percentile(values[::-1], 0.95), 95)
        self.assertEqual(w.percentile(list(range(1, 21)), 0.95), 19)
        self.assertEqual(w.percentile(list(range(1, 22)), 0.95), 20)
        self.assertEqual(w.percentile([7], 0.95), 7)
        self.assertEqual(w.percentile([3, 9], 0.0), 3)
        self.assertEqual(w.percentile([3, 9], 1.0), 9)
        with self.assertRaises(ValueError):
            w.percentile([], 0.95)

    # REQ: OA-DEMO-010
    def test_the_sizes_are_gzip_of_each_file_and_sum_by_the_names_of_the_limits(self):
        files = {name: name.encode() * 50 for name in w.SHIPPED}
        got = w.sizes(files)
        for name, data in files.items():
            self.assertEqual(got['files'][name], w.gzip_size(data))
        self.assertEqual(got['total_gzip_bytes'], sum(got['files'].values()))
        self.assertEqual(got['wasm_gzip_bytes'], got['files']['demo.wasm'])
        self.assertEqual(
            got['page_gzip_bytes'],
            sum(got['files'][n] for n in ('index.html', 'demo.js', 'api.js', 'slides.js', 'demo.css')),
        )
        self.assertEqual(w.gzip_size(b'a' * 1000), w.gzip_size(b'a' * 1000))
        self.assertLess(w.gzip_size(b'a' * 1000), 100)

    # REQ: OA-DEMO-011
    def test_the_good_set_has_no_problem(self):
        self.assertEqual(w.static_problems(GOOD), [])

    # REQ: OA-DEMO-011
    def test_a_file_too_many_or_too_few_is_a_problem(self):
        extra = dict(GOOD, **{'tracker.js': b''})
        self.assertIn('extra', w.static_problems(extra)[0])
        short = {k: v for k, v in GOOD.items() if k != 'demo.css'}
        self.assertTrue(any('missing' in p for p in w.static_problems(short)))

    # REQ: OA-DEMO-011
    def test_an_outside_address_a_storage_or_a_second_fetch_is_a_problem(self):
        def with_(name, edit):
            files = copy.deepcopy(GOOD)
            files[name] = edit(files[name])
            return w.static_problems(files)

        self.assertTrue(with_('index.html', lambda b: b + b'<a href="https://example.org/">x</a>'))
        self.assertTrue(with_('index.html', lambda b: b + b'<script src="https://cdn.example/x.js"></script>'))
        self.assertTrue(with_('index.html', lambda b: b + b'<img src="x.png">'))
        self.assertTrue(with_('index.html', lambda b: b.replace(b"default-src 'none'", b'')))
        self.assertTrue(with_('demo.css', lambda b: b + b'a { background: url(x.png) }'))
        self.assertTrue(with_('demo.css', lambda b: b + b'a { src: url(fonts/Other.woff2) }'))
        self.assertTrue(with_('demo.css', lambda b: b + b'a { src: url(https://x.example/B612-Bold.woff2) }'))
        self.assertTrue(with_('demo.css', lambda b: b + b'@import "x.css";'))
        self.assertTrue(with_('index.html', lambda b: b.replace(b"font-src 'self'", b'')))
        for token in w.FORBIDDEN_JS:
            self.assertTrue(with_('demo.js', lambda b, t=token: b + t.encode()), token)
        self.assertTrue(with_('api.js', lambda b: b + b'fetch("/x");'))
        self.assertTrue(with_('demo.js', lambda b: b + b"import x from 'https-free';"))
        self.assertTrue(with_('demo.js', lambda b: b.replace(b'demo.wasm', b'other.wasm')))
        self.assertEqual(with_('api.js', lambda b: b.replace(b'fetch(url)', b'url')), ['the page has 0 fetch calls, not one'])

    # REQ: OA-DEMO-011
    def test_storage_is_only_the_intro_flag_in_demo_js(self):
        def with_(name, extra):
            files = copy.deepcopy(GOOD)
            files[name] += extra
            return w.static_problems(files)

        flag = b"const a = localStorage.getItem(INTRO_KEY);\nlocalStorage.setItem(INTRO_KEY, '1');\n"
        self.assertEqual(with_('demo.js', flag), [])
        self.assertTrue(with_('demo.js', b"localStorage.getItem('other');"))
        self.assertTrue(with_('demo.js', b"localStorage.removeItem(INTRO_KEY);"))
        self.assertTrue(with_('demo.js', b"const s = localStorage;"))
        self.assertTrue(with_('api.js', flag))
        self.assertTrue(with_('slides.js', flag))
        self.assertTrue(with_('demo.js', b'sessionStorage.getItem(INTRO_KEY);'))

    # REQ: OA-DEMO-010
    def test_the_fonts_count_in_the_total_but_not_in_the_page(self):
        got = w.sizes(GOOD)
        self.assertEqual(sorted(w.FONTS), sorted(n for n in GOOD if n.startswith('fonts/')))
        self.assertEqual(got['total_gzip_bytes'], sum(got['files'].values()))
        self.assertEqual(got['page_gzip_bytes'], sum(got['files'][n] for n in w.PAGE))

    # REQ: OA-DEMO-010
    def test_the_strip_keeps_every_section_but_the_custom_ones(self):
        head = b'\x00asm\x01\x00\x00\x00'
        type_section = b'\x01' + leb(4) + b'\x01\x60\x00\x00'
        custom = b'\x00' + leb(6) + b'\x04name\x01'
        wide = b'\x00' + leb(200) + b'\x05debug' + b'x' * 194
        code = b'\x0a' + leb(1) + b'\x00'
        module = head + custom + type_section + wide + code + custom
        self.assertEqual(w.strip_custom_sections(module), head + type_section + code)
        self.assertEqual(w.strip_custom_sections(head), head)
        with self.assertRaises(ValueError):
            w.strip_custom_sections(b'not wasm')
        with self.assertRaises(ValueError):
            w.strip_custom_sections(head + b'\x01' + leb(50) + b'\x00')

    # REQ: OA-DEMO-025
    def test_the_page_has_a_loading_panel_with_a_bar_and_waiting_controls_and_the_build_writes_the_module_size(self):
        html = (build.WEB / 'index.html').read_text()
        page = (build.WEB / 'demo.js').read_text()
        for needle in ('id="startup-line"', '<progress id="startup-bar"', 'id="startup-plain"', '<aside class="rail" id="rail" aria-label="Console" inert aria-busy="true">',
                       'id="about-open" class="key" type="button" aria-haspopup="dialog" disabled', 'id="feedback-open" class="key" type="button" aria-haspopup="dialog" disabled'):
            self.assertEqual(html.count(needle), 1, needle)
        self.assertEqual(page.count(build.SIZE_MARK), 1)
        self.assertIn('progressLine', page)
        self.assertIn("rail.removeAttribute('inert')", page)
        self.assertLess(page.index('state.demo.draw(context)'), page.index('  showReady();'))
        with tempfile.TemporaryDirectory() as scratch:
            site = Path(scratch) / 'site'
            build.assemble(site, self.module(scratch))
            names = json.loads((site / w.MANIFEST).read_text())['names']
            self.assertIn('const WASM_BYTES = 8;', (site / names['demo.js']).read_text())

    # REQ: OA-DEMO-026
    def test_the_page_says_what_failed_what_to_do_that_a_load_is_slow_and_that_scripts_are_needed(self):
        html = (build.WEB / 'index.html').read_text()
        page = (build.WEB / 'demo.js').read_text()
        api = (build.WEB / 'api.js').read_text()
        for needle in ('The demo did not start', 'Reload the page to try again', 'Feedback button', 'connor@avilalabs.org', 'id="startup-detail"', 'still loading',
                       '<noscript>', 'The demo needs JavaScript', 'turn JavaScript on'):
            self.assertIn(needle, html, needle)
        self.assertIn('const SLOW_MS = 10000;', page)
        self.assertIn('showFailure(error)', page)
        for stage in ('download', 'http', 'module', 'abi', 'init'):
            self.assertIn(f"  {stage}: '", api, stage)
        # a failure leaves About and Feedback working
        self.assertLess(page.index('} catch (error) {'), page.index('openHelp();', page.index('} catch (error) {')))

    # REQ: OA-DEMO-028
    def test_the_page_has_a_panel_column_of_at_most_300_px_that_folds_and_a_backslash_key(self):
        html = (build.WEB / 'index.html').read_text()
        css = (build.WEB / 'demo.css').read_text()
        page = (build.WEB / 'demo.js').read_text()
        self.assertEqual(html.count('id="panel-toggle"'), 1)
        self.assertEqual(html.count('id="scope-area"'), 1)
        self.assertIn('--rail: clamp(240px, 19vw, 300px);', css)
        self.assertIn('function setPanel(folded)', page)
        self.assertIn("'Backslash'", page)
        self.assertIn('folded', css)

    # REQ: OA-DEMO-029
    def test_the_full_screen_button_asks_the_scope_area_and_is_hidden_where_the_browser_has_no_api(self):
        html = (build.WEB / 'index.html').read_text()
        page = (build.WEB / 'demo.js').read_text()
        self.assertEqual(html.count('id="fullscreen"'), 1)
        self.assertRegex(html, r'<button id="fullscreen"[^>]* hidden')
        self.assertIn('scopeArea.requestFullscreen()', page)
        self.assertIn('document.fullscreenEnabled', page)

    # REQ: OA-DEMO-033
    def test_the_page_opens_the_toolbar_and_passes_the_ctrl_chords_of_the_entry_line_to_the_engine(self):
        page = (build.WEB / 'demo.js').read_text()
        api = (build.WEB / 'api.js').read_text()
        self.assertIn('state.demo.setToolbar(2);', page)
        self.assertIn('ws_set_toolbar', api)
        self.assertIn('if (event.ctrlKey) {', page)
        self.assertIn('ctrlOf(event.code)', page)
        self.assertIn('state.demo.key(usage, 0, true);', page)
        self.assertIn("=== 'INS'", api)

    # REQ: OA-UI-045
    def test_a_new_session_opens_with_the_toolbar_open_as_the_demo_chooses(self):
        page = (build.WEB / 'demo.js').read_text()
        begin = page[page.index('function begin('):]
        begin = begin[:begin.index('\n}\n')]
        self.assertIn('state.demo.setToolbar(2);', begin)

    # REQ: OA-DEMO-031
    def test_the_page_has_the_text_size_buttons_and_the_five_steps_and_stores_nothing_for_them(self):
        html = (build.WEB / 'index.html').read_text()
        page = (build.WEB / 'demo.js').read_text()
        api = (build.WEB / 'api.js').read_text()
        for needle in ('aria-label="Smaller scope text"', 'aria-label="Larger scope text"', 'id="text-value"'):
            self.assertEqual(html.count(needle), 1, needle)
        self.assertIn('const TEXT_STEPS = [100, 125, 150, 175, 200];', page)
        self.assertIn('ws_set_text_percent', api)
        self.assertNotIn('localStorage.setItem(TEXT', page)

    # REQ: OA-DEMO-027
    def test_a_built_site_reads_back_by_logical_names_and_passes_the_static_checks(self):
        with tempfile.TemporaryDirectory() as scratch:
            site = Path(scratch) / 'site'
            build.assemble(site, self.module(scratch))
            files, names, problems = w.read_site(site)
            self.assertEqual(problems, [])
            self.assertEqual(set(files), w.SHIPPED)
            self.assertEqual(w.static_problems(files, names), [])
            self.assertEqual(sorted(path.name for path in site.iterdir() if path.is_file()), sorted([*names.values(), w.MANIFEST]))
            for logical, hashed in names.items():
                self.assertEqual((site / hashed).read_bytes(), files[logical])

    # REQ: OA-DEMO-027
    def test_a_file_served_under_a_name_that_is_not_its_hash_or_changed_after_the_build_is_a_problem(self):
        with tempfile.TemporaryDirectory() as scratch:
            site = Path(scratch) / 'site'
            build.assemble(site, self.module(scratch))
            _, names, _ = w.read_site(site)
            (site / names['demo.css']).write_bytes(b'body { margin: 1px }')
            _, _, problems = w.read_site(site)
            self.assertEqual(len(problems), 1)
            self.assertIn('is not named for its content', problems[0])
            (site / names['api.js']).unlink()
            self.assertTrue(any('not served' in p for p in w.read_site(site)[2]))

    # REQ: OA-DEMO-027
    def test_a_reference_left_under_a_fixed_name_is_a_problem(self):
        with tempfile.TemporaryDirectory() as scratch:
            site = Path(scratch) / 'site'
            build.assemble(site, self.module(scratch))
            files, names, _ = w.read_site(site)
            for name, old, new in (
                ('index.html', names['demo.js'], 'demo.js'),
                ('index.html', names['demo.css'], 'demo.css'),
                ('demo.js', names['api.js'], 'api.js'),
                ('demo.js', names['demo.wasm'], 'demo.wasm'),
            ):
                broken = dict(files, **{name: files[name].replace(old.encode(), new.encode())})
                self.assertTrue(any(f'still names {new}' in p for p in w.static_problems(broken, names)), (name, new))

    # REQ: OA-DEMO-027
    def test_two_builds_of_the_same_source_give_the_same_names_and_bytes_and_a_changed_module_changes_its_names(self):
        with tempfile.TemporaryDirectory() as scratch:
            module = self.module(scratch)
            first, second = Path(scratch) / 'a', Path(scratch) / 'b'
            build.assemble(first, module)
            build.assemble(second, module)
            listing = sorted(path.relative_to(first).as_posix() for path in first.rglob('*') if path.is_file())
            self.assertEqual(listing, sorted(path.relative_to(second).as_posix() for path in second.rglob('*') if path.is_file()))
            for name in listing:
                self.assertEqual((first / name).read_bytes(), (second / name).read_bytes(), name)
            other = Path(scratch) / 'other.wasm'
            other.write_bytes(module.read_bytes() + b'\x01\x01\x00')
            third = Path(scratch) / 'c'
            build.assemble(third, other)
            a = json.loads((first / w.MANIFEST).read_text())['names']
            c = json.loads((third / w.MANIFEST).read_text())['names']
            self.assertNotEqual(a['demo.wasm'], c['demo.wasm'])
            self.assertNotEqual(a['demo.js'], c['demo.js'])
            self.assertNotEqual((first / 'index.html').read_bytes(), (third / 'index.html').read_bytes())
            for logical in ('api.js', 'slides.js', 'demo.css'):
                self.assertEqual(a[logical], c[logical])

    # REQ: OA-DEMO-027
    def test_the_build_refuses_a_page_whose_references_it_does_not_find_exactly_once(self):
        names = {'api.js': 'api.12345678.js'}
        self.assertEqual(build.rewrite("import './api.js';", (("'./api.js'", 'api.js'),), names), "import './api.12345678.js';")
        with self.assertRaises(RuntimeError):
            build.rewrite('nothing', (("'./api.js'", 'api.js'),), names)
        with self.assertRaises(RuntimeError):
            build.rewrite("'./api.js' './api.js'", (("'./api.js'", 'api.js'),), names)

    @staticmethod
    def module(scratch):
        path = Path(scratch) / 'module.wasm'
        path.write_bytes(b'\x00asm\x01\x00\x00\x00')
        return path


if __name__ == '__main__':
    unittest.main()

// REQ: OA-DEMO-025 - while the module downloads the scope area says how far it is; the controls wait for it.
// REQ: OA-DEMO-026 - a startup that fails says in plain words what failed, shows the error text and what to do,
// a slow load says it is still loading, and a browser without scripts is told so.
// REQ: OA-DEMO-027 - the build names each file by a hash of its content, rewrites every reference to it, and
// gives the same names and bytes for the same source.
// Node checks of the loader, and Chrome (over its DevTools protocol) on a built site: a stand-in module for the
// failures and the progress, and with OA_WEB_SITE (a site built from the real module) the real first frame.
// OA_SHOTS=DIR also saves screenshots of the loading, error and first-frame states there.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {after, before, describe, test} from 'node:test';
import {fileURLToPath, pathToFileURL} from 'node:url';
import {launch, findChrome, serve} from './browser.mjs';

const REPO = fileURLToPath(new URL('../../../', import.meta.url));
const api = await import(new URL('../web/api.js', import.meta.url));
const scratch = mkdtempSync(path.join(tmpdir(), 'oa-startup-'));
after(() => rmSync(scratch, {recursive: true, force: true}));

const leb = (n) => {
  const out = [];
  do {
    let byte = n & 0x7f;
    n >>>= 7;
    if (n) byte |= 0x80;
    out.push(byte);
  } while (n);
  return out;
};
const section = (id, body) => [id, ...leb(body.length), ...body];
// A module of this many bytes of data that exports only its memory: it compiles, and is not the demo's.
function standIn(dataBytes) {
  const memory = section(5, [1, 0, 8]);
  const exported = section(7, [1, 6, ...Buffer.from('memory'), 2, 0]);
  const data = section(11, [1, 0, 0x41, 0, 0x0b, ...leb(dataBytes), ...new Array(dataBytes).fill(7)]);
  return Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0, ...memory, ...exported, ...data]);
}
const EMPTY = Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);

let builds = 0;
function build(label, wasm) {
  builds += 1;
  const name = `${label}-${builds}`;
  const wasmFile = path.join(scratch, `${name}.wasm`);
  writeFileSync(wasmFile, wasm);
  const out = path.join(scratch, name);
  execFileSync('python3', [path.join(REPO, 'tools/build_web_demo.py'), '--out', out, '--wasm', wasmFile], {cwd: REPO, stdio: 'pipe'});
  return out;
}
const manifestOf = (site) => JSON.parse(readFileSync(path.join(site, 'manifest.json'), 'utf8'));

function response(bytes, {status = 200, headers = {}} = {}) {
  const pieces = [bytes.subarray(0, bytes.length >> 1), bytes.subarray(bytes.length >> 1)];
  return new Response(new ReadableStream({
    start(controller) {
      for (const piece of pieces) controller.enqueue(piece);
      controller.close();
    },
  }), {status, headers});
}

describe('the loader', () => {
  test('the progress line names the kilobytes so far and the total, and never more than the total', () => {
    assert.equal(api.progressLine(312_400, 1_100_000), 'Loading the demo, 312 of 1100 KB');
    assert.equal(api.progressLine(0, 1_100_000), 'Loading the demo, 0 of 1100 KB');
    assert.equal(api.progressLine(1_200_000, 1_100_000), 'Loading the demo, 1100 of 1100 KB');
    assert.equal(api.progressLine(312_400, 0), 'Loading the demo, 312 KB');
  });

  test('the body is read in pieces and each piece is reported', async () => {
    const seen = [];
    const bytes = await api.readBody(response(Buffer.alloc(100, 3)), 100, (got, total) => seen.push([got, total]));
    assert.equal(bytes.length, 100);
    assert.deepEqual(seen, [[0, 100], [50, 100], [100, 100]]);
  });

  test('a load counts against the size the build wrote when the transfer is compressed', async () => {
    const seen = [];
    const fetcher = async () => response(EMPTY, {headers: {'content-length': '5', 'content-encoding': 'gzip'}});
    await assert.rejects(api.load('x.wasm', {fetcher, expectedBytes: 0, onProgress: (g, t) => seen.push(t)}), (e) => e.stage === 'abi');
    assert.deepEqual([...new Set(seen)], [0]);
    seen.length = 0;
    await assert.rejects(api.load('x.wasm', {fetcher, expectedBytes: 8, onProgress: (g, t) => seen.push(t)}));
    assert.deepEqual([...new Set(seen)], [8]);
  });

  test('each way startup fails has its own stage and plain words', async () => {
    const stage = async (fetcher) => {
      try {
        await api.load('x.wasm', {fetcher});
      } catch (error) {
        return api.describeFailure(error);
      }
      throw new Error('loaded');
    };
    const down = await stage(async () => { throw new TypeError('Failed to fetch'); });
    assert.equal(down.stage, 'download');
    assert.equal(down.detail, 'Failed to fetch');
    const missing = await stage(async () => new Response('no', {status: 404, statusText: 'Not Found'}));
    assert.equal(missing.stage, 'http');
    assert.match(missing.detail, /404 Not Found/);
    const corrupt = await stage(async () => response(Buffer.from('this is not a module')));
    assert.equal(corrupt.stage, 'module');
    const wrong = await stage(async () => response(standIn(10)));
    assert.equal(wrong.stage, 'abi');
    assert.match(wrong.detail, /lacks ws_click/);
    const other = api.describeFailure(new RangeError('boom'));
    assert.equal(other.stage, 'init');
    assert.equal(other.detail, 'boom');
    for (const {what} of [down, missing, corrupt, wrong, other]) assert.match(what, /\.$/);
  });
});

describe('the build names files by their content', () => {
  const empty = build('hash-a', EMPTY);
  test('two builds of the same source give the same names and the same bytes', () => {
    const again = build('hash-b', EMPTY);
    assert.deepEqual(readdirSync(empty, {recursive: true}).sort(), readdirSync(again, {recursive: true}).sort());
    for (const file of readdirSync(empty, {recursive: true})) {
      if (file === 'fonts') continue;
      assert.ok(readFileSync(path.join(empty, file)).equals(readFileSync(path.join(again, file))), file);
    }
  });

  test('each hashed name carries the first eight hex digits of its content and index.html keeps its name', async () => {
    const {names, files} = manifestOf(empty);
    assert.equal(names['index.html'], 'index.html');
    for (const logical of ['demo.wasm', 'api.js', 'slides.js', 'demo.css', 'demo.js']) {
      assert.match(names[logical], /^[a-z]+\.[0-9a-f]{8}\.(wasm|js|css)$/);
      const {createHash} = await import('node:crypto');
      const sha = createHash('sha256').update(readFileSync(path.join(empty, names[logical]))).digest('hex');
      assert.equal(sha, files[logical]);
      assert.ok(names[logical].includes(`.${sha.slice(0, 8)}.`), logical);
    }
  });

  test('every reference names a file that is there, and none still uses a fixed name', () => {
    const {names} = manifestOf(empty);
    const html = readFileSync(path.join(empty, 'index.html'), 'utf8');
    assert.ok(html.includes(`src="${names['demo.js']}"`) && html.includes(`href="${names['demo.css']}"`));
    const page = readFileSync(path.join(empty, names['demo.js']), 'utf8');
    for (const logical of ['api.js', 'slides.js']) assert.ok(page.includes(`'./${names[logical]}'`), logical);
    assert.ok(page.includes(`'${names['demo.wasm']}'`));
    for (const fixed of ['demo.js', 'demo.css', 'api.js', 'slides.js', 'demo.wasm']) {
      assert.ok(!readdirSync(empty).includes(fixed), `${fixed} is served`);
    }
    assert.ok(!html.includes('"demo.js"') && !html.includes('"demo.css"'));
    assert.ok(!page.includes("'./api.js'") && !page.includes("'demo.wasm'"));
    assert.match(page, /const WASM_BYTES = 8;/);
  });

  test('a change in the module changes its name and the names that hold it, and nothing else', () => {
    const other = build('hash-c', standIn(10));
    const a = manifestOf(empty).names;
    const b = manifestOf(other).names;
    for (const logical of ['demo.wasm', 'demo.js']) assert.notEqual(a[logical], b[logical], logical);
    for (const logical of ['api.js', 'slides.js', 'demo.css']) assert.equal(a[logical], b[logical], logical);
  });

  test('the page imports resolve in Node from the built files', async () => {
    const {names} = manifestOf(empty);
    const built = await import(pathToFileURL(path.join(empty, names['api.js'])).href);
    assert.equal(typeof built.load, 'function');
  });
});

const chrome = findChrome();
const browserTests = chrome || process.env.CI ? describe : describe.skip;

browserTests('the page in a browser', () => {
  let browser;
  before(async () => { browser = await launch(chrome); });
  after(async () => { await browser.close(); });

  const SIZE = 400_000;
  // A held download: the first part is sent and the rest waits for `release()`.
  function held(site, bytes) {
    const names = manifestOf(site).names;
    const state = {release: () => {}, started: false};
    const handler = (request, response) => {
      state.started = true;
      response.writeHead(200, {'content-type': 'application/wasm', 'content-length': String(bytes.length)});
      response.write(bytes.subarray(0, bytes.length >> 1));
      state.release = () => response.end(bytes.subarray(bytes.length >> 1));
    };
    return {overrides: {[`/${names['demo.wasm']}`]: handler}, state};
  }
  const text = (id) => `document.getElementById('${id}').textContent`;
  const visible = (id) => `!document.getElementById('${id}').hidden`;

  test('the line, the bar and the waiting controls show while the module downloads', async () => {
    const site = build('browser-progress', standIn(SIZE));
    const bytes = readFileSync(path.join(site, manifestOf(site).names['demo.wasm']));
    const {overrides, state} = held(site, bytes);
    const web = await serve(site, overrides);
    const page = await browser.page();
    try {
      await page.goto(web.origin);
      const total = Math.round(bytes.length / 1000);
      await page.waitFor(`${text('startup-line')}.startsWith('Loading the demo, ') && ${text('startup-line')}.endsWith(' of ${total} KB')`, 'the progress line');
      const line = await page.eval(text('startup-line'));
      const got = Number(/Loading the demo, (\d+) of/.exec(line)[1]);
      assert.ok(got > 0 && got < total, line);
      assert.equal(await page.eval(`document.getElementById('startup-bar').max`), bytes.length);
      assert.equal(await page.eval(`document.querySelector('.rail').inert`), true);
      assert.equal(await page.eval(`document.getElementById('feedback-open').disabled`), true);
      assert.match(await page.eval(text('startup-plain')), /appears when the download is done/);
      assert.equal(await page.eval(visible('startup-slow')), false);
      state.release();
      await page.waitFor(visible('startup-fail'), 'the failure panel');
    } finally {
      await page.close();
      await web.close();
    }
  });

  test('a load over ten seconds says it is still loading and goes on', async () => {
    const site = build('browser-slow', standIn(SIZE));
    const bytes = readFileSync(path.join(site, manifestOf(site).names['demo.wasm']));
    const {overrides, state} = held(site, bytes);
    const web = await serve(site, overrides);
    const page = await browser.page();
    try {
      await page.goto(web.origin);
      await page.waitFor(`${text('startup-line')}.includes(' of ')`, 'the progress line');
      assert.equal(await page.eval(visible('startup-slow')), false);
      await page.waitFor(visible('startup-slow'), 'the slow notice', 13000);
      assert.match(await page.eval(text('startup-slow')), /still loading/);
      assert.equal(await page.eval(visible('startup-fail')), false);
      state.release();
      await page.waitFor(visible('startup-fail'), 'the load going on to its end');
    } finally {
      await page.close();
      await web.close();
    }
  });

  const failures = [
    ['a corrupt module', (names) => ({[`/${names['demo.wasm']}`]: (_, r) => r.writeHead(200, {'content-type': 'application/wasm'}).end('not a wasm module at all')}), /could not start/, /(magic|expected|WebAssembly|wasm)/i],
    ['a missing module', (names) => ({[`/${names['demo.wasm']}`]: (_, r) => r.writeHead(404).end('gone')}), /did not send/, /404/],
    ['a module that is not the page\'s', () => ({}), /do not belong together/, /lacks ws_click/],
  ];
  for (const [name, overridesOf, what, detail] of failures) {
    test(`${name} gives a message that says what failed, the error text and what to do`, async () => {
      const site = build('browser-failure', standIn(1000));
      const web = await serve(site, overridesOf(manifestOf(site).names));
      const page = await browser.page();
      try {
        await page.goto(web.origin);
        await page.waitFor(visible('startup-fail'), 'the failure panel');
        assert.match(await page.eval(text('startup-what')), what);
        assert.match(await page.eval(text('startup-detail')), detail);
        const panel = await page.eval(`document.getElementById('startup-fail').innerText`);
        assert.match(panel, /The demo did not start/);
        assert.match(panel, /Reload the page/);
        assert.match(panel, /Feedback/);
        assert.match(panel, /connor@avilalabs\.org/);
        assert.equal(await page.eval(visible('startup-line')), false);
        assert.equal(await page.eval(`document.getElementById('startup').getAttribute('role')`), null);
        // Feedback still opens, so a visitor can reach the address and the way to report.
        assert.equal(await page.eval(`document.getElementById('feedback-open').disabled`), false);
        await page.eval(`document.getElementById('feedback-open').click()`);
        assert.equal(await page.eval(`document.getElementById('intro').open`), true);
        if (process.env.OA_SHOTS && name === 'a missing module') {
          await page.eval(`document.getElementById('intro').close()`);
          await page.screenshot(path.join(process.env.OA_SHOTS, 'demo-load-error.png'));
        }
      } finally {
        await page.close();
        await web.close();
      }
    });
  }

  test('with scripts blocked the page says the demo needs them, and says nothing of loading', async () => {
    const site = build('browser-noscript', EMPTY);
    const web = await serve(site);
    const page = await browser.page();
    try {
      await page.call('Emulation.setScriptExecutionDisabled', {value: true});
      await page.goto(web.origin);
      await new Promise((done) => setTimeout(done, 800));
      const words = await page.eval(`document.querySelector('.nojs').innerText`);
      assert.match(words, /The demo needs JavaScript/);
      assert.match(words, /turn JavaScript on/);
      const box = await page.eval(`JSON.stringify(document.querySelector('.nojs').getBoundingClientRect())`);
      assert.ok(JSON.parse(box).height > 0);
      if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, 'demo-load-noscript.png'));
    } finally {
      await page.close();
      await web.close();
    }
  });

  test('with scripts on, the noscript message is not shown', async () => {
    const site = build('browser-script', EMPTY);
    const web = await serve(site);
    const page = await browser.page();
    try {
      await page.goto(web.origin);
      await page.waitFor(visible('startup-fail'), 'the failure panel');
      assert.equal(await page.eval(`document.querySelector('.nojs') === null || getComputedStyle(document.querySelector('.nojs')).display === 'none'`), true);
    } finally {
      await page.close();
      await web.close();
    }
  });

  const real = process.env.OA_WEB_SITE ? test : test.skip;
  real('the real module starts, draws its first frame and opens the controls', async () => {
    const site = path.resolve(process.env.OA_WEB_SITE);
    const names = manifestOf(site).names;
    const bytes = readFileSync(path.join(site, names['demo.wasm']));
    const shots = process.env.OA_SHOTS;
    const {overrides, state} = held(site, bytes);
    const web = await serve(site, shots ? overrides : {});
    const page = await browser.page();
    try {
      if (shots) {
        // The loading state, on a slow connection: the browser is held to 150 kB/s and the shot is taken part of the way.
        await page.call('Network.enable');
        await page.call('Network.emulateNetworkConditions', {offline: false, latency: 300, downloadThroughput: 150_000, uploadThroughput: 150_000});
        await page.goto(web.origin);
        await page.waitFor(`${text('startup-line')}.includes(' of ')`, 'the progress line');
        await new Promise((done) => setTimeout(done, 2500));
        await page.screenshot(path.join(shots, 'demo-load-loading.png'));
        state.release();
        await page.call('Network.emulateNetworkConditions', {offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1});
      } else {
        await page.goto(web.origin);
      }
      await page.waitFor(`document.getElementById('startup').hidden`, 'the scope', 60000);
      assert.equal(await page.eval(`document.querySelector('.rail').inert`), false);
      assert.equal(await page.eval(`document.getElementById('positions').children.length`), 4);
      assert.equal(await page.eval(`document.getElementById('choices').children.length`), 4);
      assert.equal(await page.eval(`document.getElementById('feedback-open').disabled`), false);
      const lit = await page.eval(`(() => { const c = document.getElementById('scope'); const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; let n = 0; for (let i = 0; i < d.length; i += 4) if (d[i] + d[i + 1] + d[i + 2] > 0) n += 1; return n; })()`);
      assert.ok(lit > 1000, `the first frame has ${lit} lit pixels`);
      assert.match(await page.eval(text('clock')), /^21:\d\d:\d\dZ$/);
      if (shots) {
        await page.eval(`document.getElementById('intro').open && document.getElementById('intro-skip').click()`);
        await page.screenshot(path.join(shots, 'demo-load-first-frame.png'));
      }
    } finally {
      await page.close();
      await web.close();
    }
  });
});

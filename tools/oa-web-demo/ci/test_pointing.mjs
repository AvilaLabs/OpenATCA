// REQ: OA-DEMO-032 - in the page, a click on a data block's altitude field or fourth line opens a flyout; a choice is written on
// the entry line and sent by Enter or a second click; Escape shuts the flyout; Ctrl+R recalls the last line entered and
// Insert toggles overstrike. REQ: OA-UI-031 - the flyouts at the window sizes of a laptop and of a desk screen.
// Chrome over its DevTools protocol on a site built from the real module (OA_WEB_SITE); skipped without one. OA_SHOTS=DIR
// saves a screenshot of each flyout open there.
import assert from 'node:assert/strict';
import path from 'node:path';
import {after, before, describe, test} from 'node:test';
import {ctrlChordOf, hidOf} from '../web/api.js';
import {launch, serve} from './browser.mjs';

test('the keys of the message composition area have their usages and the Ctrl chords are only three', () => {
  assert.deepEqual(hidOf('Escape', false), [0x29, 0]);
  assert.deepEqual(hidOf('Insert', false), [0x49, 0]);
  assert.deepEqual(hidOf('End', false), [0x4d, 0]);
  assert.deepEqual(ctrlChordOf('KeyR'), [0x15, 2]);
  assert.deepEqual(ctrlChordOf('ArrowLeft'), [0x50, 2]);
  assert.deepEqual(ctrlChordOf('ArrowRight'), [0x4f, 2]);
  // Any other Ctrl key is the browser's own: Ctrl+W, Ctrl+T, Ctrl+L and the rest are not taken.
  for (const code of ['KeyW', 'KeyT', 'KeyL', 'KeyA', 'ArrowUp', 'Enter', 'Backspace']) assert.equal(ctrlChordOf(code), null, code);
});

const real = process.env.OA_WEB_SITE ? describe : describe.skip;

real('entry by pointing in the page', () => {
  const site = process.env.OA_WEB_SITE ? path.resolve(process.env.OA_WEB_SITE) : '';
  let browser;
  let web;
  before(async () => {
    browser = await launch();
    web = await serve(site);
  });
  after(async () => {
    if (web) await web.close();
    if (browser) await browser.close();
  });

  async function open(width, height) {
    const page = await browser.page();
    await page.call('Emulation.setDeviceMetricsOverride', {width, height, deviceScaleFactor: 1, mobile: false});
    await page.call('Page.addScriptToEvaluateOnNewDocument', {source: keepModule});
    await page.goto(web.origin);
    await page.waitFor(`document.getElementById('startup').hidden`, 'the scope', 60000);
    await page.eval(`document.getElementById('intro').open && document.getElementById('intro-skip').click()`);
    await page.waitFor(`!document.getElementById('intro').open`, 'the slides closed');
    return page;
  }

  const key = (page, code, extra = '') => page.eval(`document.getElementById('scope').dispatchEvent(new KeyboardEvent('keydown', {code: ${JSON.stringify(code)}, key: ${JSON.stringify(code)}, bubbles: true, cancelable: true${extra}}))`);
  const text = (page, id) => page.eval(`document.getElementById('${id}').textContent`);
  // The scope's pixels, to tell what a click drew.
  const pixels = (page) => page.eval(`(() => { const c = document.getElementById('scope'); return Array.from(c.getContext('2d').getImageData(0, 0, c.width, c.height).data); })()`);
  const diff = (a, b) => {
    let box = null;
    for (let n = 0; n < a.length; n += 4) {
      if (a[n] !== b[n] || a[n + 1] !== b[n + 1] || a[n + 2] !== b[n + 2]) {
        const p = n / 4;
        const [x, y] = [p % 960, Math.floor(p / 960)];
        if (y >= 842) continue;
        box = box ? [Math.min(box[0], x), Math.min(box[1], y), Math.max(box[2], x + 1), Math.max(box[3], y + 1)] : [x, y, x + 1, y + 1];
      }
    }
    return box;
  };
  const click = (page, x, y) => page.eval(`(() => {
    const c = document.getElementById('scope');
    const b = c.getBoundingClientRect();
    c.dispatchEvent(new PointerEvent('pointerdown', {pointerType: 'mouse', clientX: ${x} * b.width / c.width + b.left, clientY: ${y} * b.height / c.height + b.top, bubbles: true, cancelable: true, button: 0, buttons: 1}));
  })()`);

  // The page's module, kept where a test can read the guide's marks from it: the data blocks of the frame, each with its rows.
  const keepModule = `(() => {
    const original = WebAssembly.instantiate;
    WebAssembly.instantiate = async (...args) => { const made = await original.apply(WebAssembly, args); window.__module = made.instance ? made.instance.exports : made.exports; return made; };
  })()`;
  const packed = (page, call) => page.eval(`(() => {
    const x = window.__module;
    const v = BigInt.asUintN(64, ${call});
    return v === 0n ? '' : new TextDecoder().decode(new Uint8Array(x.memory.buffer, Number(v >> 32n), Number(v & 0xffffffffn)));
  })()`);
  const marks = async (page) => (await packed(page, 'x.ws_guide()')).split('\n').map((line) => line.split(' ')).filter((f) => f.length > 7)
    .map((f) => ({kind: f[0], x: +f[1], y: +f[2], w: +f[3], h: +f[4], text: f.slice(7).join(' ')}));
  // The flyout that is open: its kind and the rows that can be pressed, with their boxes.
  const flyout = async (page) => {
    const [kind, ...rows] = (await packed(page, 'x.ws_text(9, 0)')).split('\n');
    return kind ? {kind, rows: rows.map((line) => { const [x0, y0, x1, y1, ...words] = line.split(' '); return {box: [+x0, +y0, +x1, +y1], words: words.join(' ')}; })} : null;
  };

  // Runs the free play fast and holds it, and returns where the fields of each full data block are, in pixels of the 960 by 960 frame:
  // a point inside its altitude field and one inside its fourth line.
  async function blocks(page) {
    await page.eval(`document.querySelector('[data-speed="4"]').click()`);
    await new Promise((done) => setTimeout(done, 12000));
    await page.eval(`document.querySelector('[data-speed="0"]').click()`);
    await new Promise((done) => setTimeout(done, 300));
    const all = await marks(page);
    // Rows stand one text-size pitch apart: the second row is the altitude and the fourth the speed line.
    const pitch = (14 * Number(await page.eval(`document.getElementById('scope').dataset.textPercent`))) / 100;
    const found = all.filter((m) => m.kind === 'row' && m.text === 'callsign').map((m) => ({x: m.x, y: m.y, w: m.w, pitch}));
    // The blocks nearest the middle of the scope first, where there is room round them.
    return found.sort((p, q) => Math.abs(p.x - 480) + Math.abs(p.y - 481) - Math.abs(q.x - 480) - Math.abs(q.y - 481));
  }

  // Clicks down each block in turn until the flyout of the kind wanted opens, and returns it with the frame before and after.
  async function openOne(page, list, want) {
    const wait = (ms) => new Promise((done) => setTimeout(done, ms));
    for (const block of list.slice(0, 40)) {
      for (const row of [1.5, 3.5, 2.5, 4.5]) {
        const at = [block.x + block.w / 3, block.y + block.pitch * row];
        await key(page, 'Escape');
        await click(page, ...at);
        await wait(250);
        const first = await flyout(page);
        if (!first || first.kind !== want) continue;
        // The first click selected the aircraft, so that what the second draws is the flyout alone.
        await key(page, 'Escape');
        await wait(250);
        const before = await pixels(page);
        await click(page, ...at);
        await wait(350);
        return {at, before, after: await pixels(page), view: await flyout(page)};
      }
    }
    throw new Error(`no block had room for a ${want} flyout`);
  }

  for (const [w, h] of [[1920, 1000], [1366, 650]]) {
    test(`at ${w} by ${h} the altitude and fourth-line flyouts open, preview a choice, send it and close`, async () => {
      const page = await open(w, h);
      try {
        const list = await blocks(page);
        assert.ok(list.length >= 5, `${list.length} data blocks`);
        const wait = (ms) => new Promise((done) => setTimeout(done, ms));
        const middle = (box) => [(box[0] + box[2]) / 2, (box[1] + box[3]) / 2];
        // A click on the altitude field opens the altitude flyout, beside the block and with its rows to press.
        const altitude = await openOne(page, list, 'Altitude');
        const fly = diff(altitude.before, altitude.after);
        assert.ok(fly && fly[2] - fly[0] > 40 && fly[3] - fly[1] > 80, `the click drew ${fly}`);
        assert.equal(altitude.view.rows[0].words, 'UP');
        assert.equal(altitude.view.rows.at(-1).words, 'DOWN');
        if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, `flyout-altitude-${w}x${h}.png`));
        // A choice is written on the entry line as it would be typed, and nothing is sent.
        const logged = await text(page, 'response');
        const choice = altitude.view.rows.find((r) => /^\d+$/.test(r.words));
        await click(page, ...middle(choice.box));
        await page.waitFor(`/^ASSIGNED ${choice.words}\\d* \\S+$/.test(document.getElementById('entry-text').textContent.replace('|', ''))`, 'the choice on the entry line');
        assert.equal(await text(page, 'response'), logged, 'nothing was sent');
        // A second click on the same choice sends it: the line is empty and the answer is new.
        await click(page, ...middle(choice.box));
        await page.waitFor(`document.getElementById('entry-text').textContent === ''`, 'the entry sent');
        assert.notEqual(await text(page, 'response'), logged);
        assert.equal(await flyout(page), null, 'a send shuts the flyout');
        // Escape shuts a flyout, and the line stays.
        const again = await openOne(page, list, 'Altitude');
        await click(page, ...middle(again.view.rows.find((r) => /^\d+$/.test(r.words)).box));
        await key(page, 'Escape');
        await wait(300);
        assert.equal(await flyout(page), null);
        assert.match(await text(page, 'entry-text'), /^ASSIGNED/);
        await key(page, 'Escape');
        await page.waitFor(`document.getElementById('entry-text').textContent === ''`, 'Escape emptied the line');
        // The fourth line: heading, speed and text sections.
        const fourth = await openOne(page, list, 'Fourth');
        assert.deepEqual(fourth.view.rows.slice(0, 3).map((r) => r.words), ['HDG', 'SPD', 'TXT']);
        if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, `flyout-fourth-heading-${w}x${h}.png`));
        await click(page, ...middle(fourth.view.rows[1].box));
        await wait(300);
        if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, `flyout-fourth-speed-${w}x${h}.png`));
        await click(page, ...middle(fourth.view.rows[2].box));
        await wait(300);
        assert.ok((await flyout(page)).rows.some((r) => r.words === 'ENTER TEXT'));
        if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, `flyout-fourth-text-${w}x${h}.png`));
        await key(page, 'Escape');
        // The keys of the message composition area through the page: typed text, Insert, Ctrl+Left, Ctrl+R.
        for (const code of ['KeyQ', 'KeyZ', 'Space', 'Digit1', 'Digit1', 'Digit0']) await key(page, code);
        await page.waitFor(`document.getElementById('entry-text').textContent === 'qz 110'`, 'the typed text');
        await key(page, 'ArrowLeft', ', ctrlKey: true');
        await page.waitFor(`document.getElementById('entry-text').textContent === 'qz 11|0'`, 'the cursor in the line');
        await key(page, 'Insert');
        await page.waitFor(`document.querySelector('.entry-label').textContent === 'ENTRY INS'`, 'insert said on the label');
        await key(page, 'Insert');
        assert.equal(await text(page, 'entry-text'), 'qz 11|0');
        await key(page, 'Escape');
        await page.waitFor(`document.getElementById('entry-text').textContent === ''`, 'Escape emptied the line');
        // An entry, then Ctrl+R: the line comes back, and the browser's own Ctrl+R (a reload) does not happen.
        for (const code of ['KeyQ', 'KeyZ', 'Space', 'Digit1', 'Digit1', 'Digit0']) await key(page, code);
        await key(page, 'Enter');
        await page.waitFor(`document.getElementById('entry-text').textContent === ''`, 'the line entered');
        await key(page, 'KeyR', ', ctrlKey: true');
        await page.waitFor(`document.getElementById('entry-text').textContent.toUpperCase() === 'QZ 110'`, 'the line recalled');
        assert.equal(await page.eval(`performance.getEntriesByType('navigation').length`), 1);
      } finally {
        await page.close();
      }
    });
  }
});

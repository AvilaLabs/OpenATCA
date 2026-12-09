// REQ: OA-DEMO-032 - in the page, a click on a data block's altitude field or fourth line opens a flyout; a choice is written on
// the entry line and sent by Enter or a second click on it; Escape shuts the flyout and a second Escape empties the line.
// Chrome over its DevTools protocol on a site built from the real module (OA_WEB_SITE); skipped without one. OA_SHOTS=DIR
// saves a screenshot of each flyout open there, at 1920 by 1000 and at 1366 by 650.
import assert from 'node:assert/strict';
import path from 'node:path';
import {after, before, describe, test} from 'node:test';
import {hidOf} from '../web/api.js';
import {launch, serve} from './browser.mjs';

test('the keys of the message composition area have their usages and no Ctrl chord is sent', () => {
  assert.deepEqual(hidOf('Escape', false), [0x29, 0]);
  assert.deepEqual(hidOf('Insert', false), [0x49, 0]);
  assert.deepEqual(hidOf('End', false), [0x4d, 0]);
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

  // Clicks down each block in turn until the flyout of the kind wanted opens; the kind is told by what its middle choice writes on
  // the entry line. Returns the box the flyout drew, from the frame before and after, with the choice's place; the choice is
  // then on the entry line and the flyout is open.
  async function openOne(page, list, want) {
    const wait = (ms) => new Promise((done) => setTimeout(done, ms));
    for (const block of list.slice(0, 40)) {
      for (const row of [1.5, 3.5, 2.5, 4.5]) {
        const at = [block.x + block.w / 3, block.y + block.pitch * row];
        await key(page, 'Escape');
        await key(page, 'Escape');
        await click(page, ...at);
        await wait(250);
        // The first click selected the aircraft, so that what the second draws is the flyout alone.
        await key(page, 'Escape');
        await wait(250);
        const before = await pixels(page);
        await click(page, ...at);
        await wait(350);
        const after = await pixels(page);
        const box = diff(before, after);
        if (!box || box[3] - box[1] < 80) continue;
        // Rows of the flyout are even down it: its title, then its choices; the choice at the middle of the heading section
        // or of the altitudes is a row away from the middle.
        const choice = [(box[0] + box[2]) / 2, box[1] + ((box[3] - box[1]) * 5.5) / (want === 'ASSIGNED' ? 10 : 11)];
        await click(page, ...choice);
        await wait(250);
        if (new RegExp(`^${want} `).test(await text(page, 'entry-text'))) return {box, choice, before, after};
      }
    }
    throw new Error(`no block had room for a flyout of ${want}`);
  }

  for (const [w, h] of [[1920, 1000], [1366, 650]]) {
    test(`at ${w} by ${h} the altitude and fourth-line flyouts open, preview a choice, send it and close`, async () => {
      const page = await open(w, h);
      try {
        const list = await blocks(page);
        assert.ok(list.length >= 5, `${list.length} data blocks`);
        const wait = (ms) => new Promise((done) => setTimeout(done, ms));
        // A click on the altitude field opens the altitude flyout beside the block, and a click on one of its choices writes
        // the entry on the entry line as it would be typed, with the aircraft named, and sends nothing.
        const altitude = await openOne(page, list, 'ASSIGNED');
        assert.ok(altitude.box[2] - altitude.box[0] > 40, `the flyout is ${altitude.box}`);
        assert.match(await text(page, 'entry-text'), /^ASSIGNED \d+ \S+$/);
        assert.doesNotMatch(await text(page, 'response'), /^(ACCEPTED|REFUSED)/, 'nothing was sent');
        if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, `flyout-altitude-${w}x${h}.png`));
        // A second click on the same choice sends it: the line is empty and the answer is new.
        await click(page, ...altitude.choice);
        await page.waitFor(`document.getElementById('entry-text').textContent === ''`, 'the entry sent');
        assert.match(await text(page, 'response'), /^(ACCEPTED|REFUSED)/);
        // Escape shuts a flyout and the line stays; a second Escape empties it.
        const again = await openOne(page, list, 'ASSIGNED');
        await key(page, 'Escape');
        await wait(300);
        assert.match(await text(page, 'entry-text'), /^ASSIGNED/);
        assert.ok(diff(again.after, await pixels(page)), 'the flyout went');
        await key(page, 'Escape');
        await page.waitFor(`document.getElementById('entry-text').textContent === ''`, 'Escape emptied the line');
        // The fourth line opens heading, speed and text, and its middle choice is a heading.
        const fourth = await openOne(page, list, 'HEADING');
        assert.match(await text(page, 'entry-text'), /^HEADING \d+ \S+$/);
        if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, `flyout-fourth-heading-${w}x${h}.png`));
        // The speed and text sections by their tabs, along the second row of the flyout.
        const tab = (share) => [fourth.box[0] + (fourth.box[2] - fourth.box[0]) * share, fourth.box[1] + ((fourth.box[3] - fourth.box[1]) * 1.5) / 11];
        await click(page, ...tab(0.5));
        await wait(300);
        await click(page, ...[(fourth.box[0] + fourth.box[2]) / 2, fourth.choice[1]]);
        await page.waitFor(`/^SPEED \\d+ \\S+$/.test(document.getElementById('entry-text').textContent)`, 'a speed choice');
        if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, `flyout-fourth-speed-${w}x${h}.png`));
        await click(page, ...tab(0.85));
        await wait(300);
        if (process.env.OA_SHOTS) await page.screenshot(path.join(process.env.OA_SHOTS, `flyout-fourth-text-${w}x${h}.png`));
        // Insert and End are keys the entry line takes; the line is the engine's, so typing goes on as before.
        await key(page, 'Escape');
        await key(page, 'Escape');
        await key(page, 'Escape');
        await key(page, 'Insert');
        for (const code of ['KeyQ', 'KeyZ']) await key(page, code);
        await key(page, 'End');
        await page.waitFor(`document.getElementById('entry-text').textContent === 'qz'`, 'the typed text');
        await key(page, 'Insert');
        await key(page, 'Escape');
        await page.waitFor(`document.getElementById('entry-text').textContent === ''`, 'Escape emptied the line');
      } finally {
        await page.close();
      }
    });
  }
});

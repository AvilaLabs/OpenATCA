// REQ: OA-DEMO-028 - on a desktop the panel is a column of at most 300 px and the scope area takes the rest; the scope is as
// large as the area allows at its square shape; one button or the backslash folds the panel to a rail, for the page load.
// REQ: OA-DEMO-029 - a Full screen button at the top of the console puts the scope area full screen through the Fullscreen API,
// and is not shown where the browser has none.
// REQ: OA-DEMO-030 - the console shows the flight data, the two latest answers and the entry line, in that order, at 16 px
// or more and growing with the window, clear of the edges; beside the scope, or under it with less than 300 px to spare.
// REQ: OA-DEMO-031 - the scope's text has five sizes from 100 to 200 percent, set by A- and A+ beside the Full screen button; until a
// button is pressed the page chooses the smallest at which a data block's cap height shows at 9 CSS px or more; nothing is stored.
// Chrome over its DevTools protocol on a site built from the real module (OA_WEB_SITE); skipped without one.
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import path from 'node:path';
import {after, before, describe, test} from 'node:test';
import {launch, serve} from './browser.mjs';

const real = process.env.OA_WEB_SITE ? describe : describe.skip;

real('the web demo layout', () => {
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

  // Opens the page at a window size, past the opening slides.
  async function open(width, height, {mobile = false, before: script} = {}) {
    const page = await browser.page();
    await page.call('Emulation.setDeviceMetricsOverride', {width, height, deviceScaleFactor: 1, mobile});
    if (script) await page.call('Page.addScriptToEvaluateOnNewDocument', {source: script});
    await page.goto(web.origin);
    await page.waitFor(`document.getElementById('startup').hidden`, 'the scope', 60000);
    await page.eval(`document.getElementById('intro').open && document.getElementById('intro-skip').click()`);
    await page.waitFor(`!document.getElementById('intro').open`, 'the slides closed');
    return page;
  }
  const width = (page, id) => page.eval(`document.getElementById('${id}').getBoundingClientRect().width`);
  const press = (page, code, key) => page.eval(`document.getElementById('scope').dispatchEvent(new KeyboardEvent('keydown', {code: ${JSON.stringify(code)}, key: ${JSON.stringify(key)}, bubbles: true}))`);

  test('the scope area is at least 70% of the window and the panel folds to a rail and back, and opens again on a reload', async () => {
    const page = await open(1366, 768);
    try {
      const area = await width(page, 'scope-area');
      assert.ok(area >= 0.7 * 1366, `the scope area is ${area} px of 1366`);
      assert.ok(await width(page, 'side') <= 300);
      await page.eval(`document.getElementById('panel-toggle').click()`);
      assert.ok(await width(page, 'side') <= 48, 'a thin rail');
      assert.ok(await width(page, 'scope-area') > area);
      assert.equal(await page.eval(`document.getElementById('panel-toggle').getAttribute('aria-expanded')`), 'false');
      assert.equal(await page.eval(`getComputedStyle(document.getElementById('rail')).display`), 'none');
      // The page stores nothing for it (OA-DEMO-011): a reload opens the panel again.
      assert.deepEqual(await page.eval(`Object.keys(localStorage).filter((k) => k !== 'openatca-demo-intro-v1')`), []);
      // The backslash opens it again.
      await press(page, 'Backslash', '\\');
      assert.ok(await width(page, 'side') > 200);
      await press(page, 'Backslash', '\\');
      assert.ok(await width(page, 'side') <= 48);
      await page.goto(web.origin);
      await page.waitFor(`document.getElementById('startup').hidden`, 'the scope after a reload', 60000);
      assert.ok(await width(page, 'side') > 200, 'open again after a reload');
    } finally {
      await page.close();
    }
  });

  test('the backslash is on no other key of the demo', async () => {
    const page = await open(1366, 768);
    try {
      await press(page, 'KeyQ', 'q');
      await page.waitFor(`document.getElementById('entry-text').textContent === 'q'`, 'the typed letter');
      await press(page, 'Backslash', '\\');
      assert.equal(await page.eval(`document.getElementById('entry-text').textContent`), 'q', 'the entry line is not touched by the backslash');
      assert.ok(await width(page, 'side') <= 48);
    } finally {
      await page.close();
    }
  });

  test('the scope grows into the room a folded panel leaves', async () => {
    const page = await open(1250, 900);
    try {
      const before = await width(page, 'scope');
      await page.eval(`document.getElementById('panel-toggle').click()`);
      const after = await width(page, 'scope');
      assert.ok(after > before, `the scope went from ${before} to ${after} px`);
      // The frame is square and is not stretched.
      const box = await page.eval(`(() => { const r = document.getElementById('scope').getBoundingClientRect(); return [r.width, r.height]; })()`);
      assert.ok(Math.abs(box[0] - box[1]) < 1.5);
    } finally {
      await page.close();
    }
  });

  test('the Full screen button asks the scope area, with its entry line, to go full screen', async () => {
    const page = await open(1366, 768, {before: `window.__fs = []; Element.prototype.requestFullscreen = function () { window.__fs.push(this.id); return Promise.resolve(); };`});
    try {
      assert.equal(await page.eval(`document.getElementById('fullscreen').hidden`), false);
      assert.equal(await page.eval(`document.getElementById('fullscreen').textContent`), 'Full screen');
      assert.equal(await page.eval(`(() => { const a = document.getElementById('scope-area'); return a.contains(document.getElementById('scope')) && a.contains(document.getElementById('entry-area')) && a.contains(document.getElementById('fullscreen')); })()`), true);
      await page.eval(`document.getElementById('fullscreen').click()`);
      assert.deepEqual(await page.eval(`window.__fs`), ['scope-area']);
    } finally {
      await page.close();
    }
  });

  test('without the Fullscreen API there is no Full screen button', async () => {
    const page = await open(390, 844, {mobile: true, before: `Object.defineProperty(document, 'fullscreenEnabled', {value: false});`});
    try {
      assert.equal(await page.eval(`getComputedStyle(document.getElementById('fullscreen')).display`), 'none');
    } finally {
      await page.close();
    }
  });

  test('the console text is 16 px or more at 1366 wide and larger on a bigger screen, its lines in order and clear of the edges', async () => {
    const small = await open(1366, 768);
    let at1366;
    try {
      at1366 = await small.eval(`parseFloat(getComputedStyle(document.getElementById('entry-text')).fontSize)`);
      assert.ok(at1366 >= 16, `the entry text is ${at1366} px`);
      for (const id of ['response', 'earlier', 'flight-lines']) {
        assert.equal(await small.eval(`parseFloat(getComputedStyle(document.getElementById('${id}')).fontSize)`), at1366, id);
      }
      // Before any answer the answer line says what to do, dimmed.
      assert.equal(await small.eval(`document.getElementById('response').classList.contains('hint')`), true);
      // Typed text shows in the entry area, and an entry gets an answer in the line above it.
      for (const [code, key] of [['KeyQ', 'q'], ['KeyZ', 'z']]) await press(small, code, key);
      await small.waitFor(`document.getElementById('entry-text').textContent === 'qz'`, 'the typed text');
      assert.equal(await small.eval(`getComputedStyle(document.getElementById('entry-text')).textTransform`), 'uppercase');
      await small.eval(`document.getElementById('scope').dispatchEvent(new KeyboardEvent('keydown', {code: 'Enter', key: 'Enter', bubbles: true}))`);
      await small.waitFor(`!document.getElementById('response').classList.contains('hint') && document.getElementById('response').textContent.length > 0`, 'an answer to the entry');
      const rows = await small.eval(`(() => {
        const box = (id) => document.getElementById(id).getBoundingClientRect();
        const [f, b, a, e, c, s] = ['flight-lines', 'earlier', 'response', 'entry-text', 'entry-area', 'scope'].map(box);
        return {order: f.bottom <= b.top + 1 && b.bottom <= a.top + 1 && a.bottom <= e.top + 1, bottom: c.bottom - e.bottom, left: e.left - c.left, beside: c.left >= s.right - 1, inside: c.bottom <= innerHeight && c.right <= innerWidth};
      })()`);
      assert.equal(rows.order, true, 'flight data, the earlier answer, the answer, then the entry line');
      assert.ok(rows.bottom >= 8, `the entry line is ${rows.bottom} px off the bottom of the console`);
      assert.ok(rows.left >= 8, 'and off its left edge');
      assert.equal(rows.beside, true, 'the console stands beside the scope at 1366 by 768');
      assert.equal(rows.inside, true);
    } finally {
      await small.close();
    }
    const large = await open(1920, 1080);
    try {
      const at1920 = await large.eval(`parseFloat(getComputedStyle(document.getElementById('entry-text')).fontSize)`);
      assert.ok(at1920 > at1366, `${at1920} px is not larger than ${at1366} px`);
    } finally {
      await large.close();
    }
  });

  test('on a desktop window that leaves less than 300 px beside the scope the console goes under it, and the scope stays square', async () => {
    const page = await open(1000, 900);
    try {
      const r = await page.eval(`(() => { const s = document.getElementById('scope').getBoundingClientRect(); const c = document.getElementById('entry-area').getBoundingClientRect(); return [document.getElementById('scope-area').classList.contains('below'), c.top >= s.bottom - 1, Math.abs(s.width - s.height), c.bottom <= innerHeight + 0.5]; })()`);
      assert.deepEqual(r.slice(0, 2), [true, true]);
      assert.ok(r[2] < 1.5, 'the scope is square');
      assert.equal(r[3], true, 'the console is on the screen');
    } finally {
      await page.close();
    }
  });

  for (const [w, h] of [[1366, 768], [1366, 650]]) {
    test(`nothing in the panel is cut off at ${w} by ${h}`, async () => {
      const page = await open(w, h);
      try {
        const cut = await page.eval(`(() => {
          const rail = document.getElementById('rail');
          const box = rail.getBoundingClientRect();
          const out = [];
          if (rail.scrollHeight > rail.clientHeight) out.push('scrolls down by ' + (rail.scrollHeight - rail.clientHeight));
          if (rail.scrollWidth > rail.clientWidth) out.push('scrolls across by ' + (rail.scrollWidth - rail.clientWidth));
          for (const el of rail.querySelectorAll('button, summary, p, span, h2')) {
            const r = el.getBoundingClientRect();
            // What is not shown, such as the list of a closed Drills box, cannot be cut off.
            if (!el.checkVisibility() || (r.width === 0 && r.height === 0)) continue;
            if (r.left < box.left - 0.5 || r.right > box.right + 0.5 || r.top < box.top - 0.5 || r.bottom > box.bottom + 0.5) out.push((el.id || el.className || el.textContent.slice(0, 20)) + ' leaves the panel');
            if (el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).overflow !== 'visible') out.push((el.textContent.slice(0, 20)) + ' is clipped');
          }
          if (document.documentElement.scrollHeight > innerHeight || document.documentElement.scrollWidth > innerWidth) out.push('the page scrolls');
          return out;
        })()`);
        assert.deepEqual(cut, []);
      } finally {
        await page.close();
      }
    });
  }

  const textState = (page) => page.eval(`(() => {
    const canvas = document.getElementById('scope');
    const percent = Number(canvas.dataset.textPercent);
    return {
      percent,
      label: document.getElementById('text-value').textContent,
      smallerOff: document.getElementById('text-smaller').disabled,
      largerOff: document.getElementById('text-larger').disabled,
      block: 10 * percent / 100 * canvas.clientWidth / 960,
    };
  })()`);

  test('the page picks a text size where data blocks read, A+ and A- step it through the five sizes, and nothing is stored', async () => {
    const page = await open(1366, 650);
    try {
      const auto = await textState(page);
      assert.ok(auto.percent >= 150, `the page chose ${auto.percent}`);
      assert.ok(auto.block >= 9, `a data block's cap height shows at ${auto.block} CSS px`);
      assert.equal(auto.label, `${auto.percent}%`);
      // The control stands in the console section beside the Full screen button, the buttons named for a screen reader.
      assert.equal(await page.eval(`document.getElementById('text-smaller').getAttribute('aria-label')`), 'Smaller scope text');
      assert.equal(await page.eval(`document.getElementById('text-larger').getAttribute('aria-label')`), 'Larger scope text');
      assert.equal(await page.eval(`document.getElementById('text-larger').closest('.entry-area') !== null && document.getElementById('text-larger').parentElement.parentElement === document.getElementById('fullscreen').parentElement`), true);
      // A- to the smallest size, with its button off, then A+ through each step to the largest.
      const seen = [];
      for (let n = 0; n < 8 && !(await textState(page)).smallerOff; n += 1) await page.eval(`document.getElementById('text-smaller').click()`);
      let now = await textState(page);
      assert.equal(now.percent, 100);
      assert.equal(now.label, '100%');
      assert.equal(now.largerOff, false);
      seen.push(now.percent);
      for (let n = 0; n < 8 && !(await textState(page)).largerOff; n += 1) {
        await page.eval(`document.getElementById('text-larger').click()`);
        now = await textState(page);
        assert.equal(now.label, `${now.percent}%`);
        seen.push(now.percent);
      }
      assert.deepEqual(seen, [100, 125, 150, 175, 200]);
      assert.equal(now.largerOff, true);
      assert.equal(now.smallerOff, false);
      // The size is the engine's: the frame was drawn again and the buttons go on past the end without moving it.
      await page.eval(`document.getElementById('text-larger').click()`);
      assert.equal((await textState(page)).percent, 200);
      await page.eval(`document.getElementById('text-smaller').click()`);
      assert.equal((await textState(page)).percent, 175);
      // Once a button has been pressed the page does not choose again, however the window changes.
      await page.call('Emulation.setDeviceMetricsOverride', {width: 1920, height: 1000, deviceScaleFactor: 1, mobile: false});
      await new Promise((resolve) => setTimeout(resolve, 300));
      assert.equal((await textState(page)).percent, 175);
      // The page stores nothing but the intro flag (OA-DEMO-011).
      assert.deepEqual(await page.eval(`Object.keys(localStorage).filter((k) => k !== 'openatca-demo-intro-v1')`), []);
    } finally {
      await page.close();
    }
  });

  test('a larger window gets a smaller automatic text size, and a reload chooses again', async () => {
    const small = await open(1366, 650);
    const large = await open(1920, 1000);
    try {
      const a = await textState(small);
      const b = await textState(large);
      assert.ok(b.percent <= a.percent, `${b.percent} at 1920 by 1000 and ${a.percent} at 1366 by 650`);
      assert.ok(b.block >= 9 || b.percent === 200, `${b.block}`);
      await small.eval(`document.getElementById('text-smaller').click()`);
      await small.goto(web.origin);
      await small.waitFor(`document.getElementById('startup').hidden`, 'the scope after a reload', 60000);
      assert.equal((await textState(small)).percent, a.percent);
    } finally {
      await small.close();
      await large.close();
    }
  });

  test('a phone keeps its real entry input, the panel below the scope and no fold button', async () => {
    const page = await open(390, 844, {mobile: true});
    try {
      assert.equal(await page.eval(`document.getElementById('entry-input').tagName`), 'INPUT');
      assert.equal(await page.eval(`document.getElementById('entry-input').inputMode`), 'text');
      assert.equal(await page.eval(`getComputedStyle(document.getElementById('panel-toggle')).display`), 'none');
      assert.notEqual(await page.eval(`getComputedStyle(document.getElementById('rail')).display`), 'none');
      assert.ok(await page.eval(`document.getElementById('rail').getBoundingClientRect().top >= document.getElementById('scope').getBoundingClientRect().bottom - 1`));
      assert.ok(await page.eval(`document.documentElement.scrollWidth <= innerWidth`), 'no sideways scroll');
      assert.ok(await page.eval(`parseFloat(getComputedStyle(document.getElementById('entry-text')).fontSize)`) >= 16);
      // The input still takes the keyboard's characters through to the engine and the entry area.
      await page.eval(`(() => { const i = document.getElementById('entry-input'); i.focus(); i.value = 'ab'; i.dispatchEvent(new Event('input', {bubbles: true})); })()`);
      await page.waitFor(`document.getElementById('entry-text').textContent === 'ab'`, 'the typed text on a phone');
    } finally {
      await page.close();
    }
  });
});

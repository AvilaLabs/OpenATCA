// REQ: OA-DEMO-025 - the browser helper the demo's page checks stand on: an evaluation that throws is never a pass, and
// a navigation is finished when the new page is there.
import assert from 'node:assert/strict';
import {after, before, describe, test} from 'node:test';
import {launch, findChrome, serve} from './browser.mjs';
import {mkdtempSync, readdirSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';

const dir = mkdtempSync(path.join(tmpdir(), 'oa-browser-test-'));
writeFileSync(path.join(dir, 'index.html'), '<!doctype html><title>a</title><p id="one">one</p>');
writeFileSync(path.join(dir, 'two.html'), '<!doctype html><title>b</title><p id="two">two</p>');

describe('browser helper', {skip: !findChrome() && 'no Chrome on this machine'}, () => {
  let browser;
  let site;
  let page;
  before(async () => {
    site = await serve(dir);
    browser = await launch();
    page = await browser.page();
  });
  after(async () => {
    if (browser) await browser.close();
    if (site) await site.close();
    rmSync(dir, {recursive: true, force: true});
  });

  test('an expression that throws times out and names the error, it does not return', async () => {
    const started = Date.now();
    await assert.rejects(
      page.waitFor('(() => { throw new Error("no such element") })()', 'a throwing expression', 400),
      /timed out waiting for a throwing expression.*last error .*no such element/s,
    );
    assert.ok(Date.now() - started >= 350, 'it polled until the time was up');
  });

  test('a navigation is done when the new document is there, so its elements can be read at once', async () => {
    await page.goto(`${site.origin}/index.html`);
    assert.equal(await page.eval('document.getElementById("one").textContent'), 'one');
    await page.goto(`${site.origin}/two.html`);
    assert.equal(await page.eval('document.getElementById("two").textContent'), 'two');
  });

  test('closing the browser removes its profile, children included', async () => {
    const profiles = () => readdirSync(tmpdir()).filter((name) => name.startsWith('oa-chrome-'));
    const existing = new Set(profiles());
    const own = await launch();
    await own.page();
    await own.close();
    assert.deepEqual(profiles().filter((name) => !existing.has(name)), []);
  });
});

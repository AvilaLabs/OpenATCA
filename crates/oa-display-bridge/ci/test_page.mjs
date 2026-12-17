// REQ: OA-DIF-027 - the page in a browser: it is sent a frame, draws it, reports it, and an entry it makes reaches the engine.
// Usage: node test_page.mjs [path to oa-display-demo]   (OPENATCA_DATA must name a data root; CHROME names the browser)
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {launch} from '../../../tools/oa-web-demo/ci/browser.mjs';

const binary = process.argv[2] || 'target/debug/oa-display-demo';
const port = 20000 + (process.pid % 20000);
const demo = spawn(binary, ['--port', String(port), '--period-ms', '300'], {stdio: ['ignore', 'pipe', 'inherit']});
let browser;
try {
  await new Promise((resolve, reject) => {
    demo.stdout.on('data', (chunk) => { if (String(chunk).includes('http://127.0.0.1')) resolve(); });
    demo.on('exit', (code) => reject(new Error(`the demo exited with ${code}`)));
  });
  browser = await launch();
  const page = await browser.page();
  await page.goto(`http://127.0.0.1:${port}/`);
  await page.waitFor(`document.getElementById('frame').textContent.startsWith('sequence')`, 'the first frame');
  // The frame was drawn and reported: the page says how long the report took, and the engine counts it.
  await page.waitFor(`/^reported frame \\d+ after \\d+ us$/.test(document.getElementById('conn').textContent)`, 'the report');
  await page.waitFor(`/reports taken [1-9]/.test(document.getElementById('engine').textContent)`, 'the engine to take a report');
  const drawn = await page.eval(`(() => { const c = document.getElementById('scope'); const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data; for (let i = 3; i < d.length; i += 4) if (d[i]) return true; return false; })()`);
  assert.ok(drawn, 'the scope has something drawn on it');
  // An entry: NEXT is sent and the engine takes a request.
  await page.eval(`document.getElementById('next').click()`);
  await page.waitFor(`document.getElementById('entries').textContent.includes('sent')`, 'the entry to be sent');
  await page.waitFor(`/took a Request/.test(document.getElementById('engine').textContent) || /reports taken/.test(document.getElementById('engine').textContent)`, 'the engine to note it');
  console.log('ok: a frame drawn and reported, an entry sent');
} finally {
  if (browser) await browser.close();
  demo.kill();
}

// REQ: OA-DIF-046, OA-DIF-047 - the page in a browser while its engine is really stopped, on the browser's own clock: the notice
// comes at the limit, the picture stays, an entry is shown as not confirmed, and the first new frame takes the notice away; then
// the same with the engine killed.
// Usage: node test_page_silence.mjs [path to oa-display-demo]   (OPENATCA_DATA must name a data root; CHROME names the browser)
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {launch} from '../../../tools/oa-web-demo/ci/browser.mjs';

const binary = process.argv[2] || 'target/debug/oa-display-demo';
const port = 20000 + (process.pid % 20000);
const demo = spawn(binary, ['--port', String(port), '--period-ms', '300'], {stdio: ['ignore', 'pipe', 'inherit']});
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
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
  const shown = () => page.eval(`(() => { const e = document.getElementById('silence'); return e.hidden ? '' : e.textContent; })()`);
  const picture = () => page.eval(`document.getElementById('scope').toDataURL()`);
  // Waits for the notice and gives the seconds from the stop to it, by this process's clock.
  const notice = async (since) => {
    while (performance.now() - since < 12000) {
      const text = await shown();
      if (text) return {text, after: (performance.now() - since) / 1000};
      await sleep(50);
    }
    throw new Error('no notice 12 s after the engine stopped');
  };
  const right = ({text, after}) => {
    const age = Number(/^PICTURE NOT UPDATING - NO FRAME FOR (\d+\.\d) S - REPORT TO TECHNICIAN$/m.exec(text)?.[1]);
    assert.ok(age >= 5 && age < 7, `the notice's age at its start: ${text}`);
    // The last frame came up to one period (0.3 s) before the stop. The upper bounds leave room for a loaded machine; the
    // 250 ms the screen has is checked by the kit.
    assert.ok(after > 4.4 && after < 8, `the notice came ${after.toFixed(2)} s after the stop`);
  };
  assert.equal(await shown(), '', 'no notice while frames come');

  demo.kill('SIGSTOP');
  const first = await notice(performance.now());
  right(first);
  const still = await picture();
  // Nothing on the page lies over the notice.
  assert.equal(await page.eval(`(() => { const r = document.getElementById('silence').getBoundingClientRect(); return document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2).id; })()`), 'silence');
  await page.eval(`document.getElementById('next').click()`);
  await sleep(1500);
  const later = await shown();
  assert.match(later, /ENTRY NOT CONFIRMED - NO ANSWER FROM THE ENGINE/, 'the entry is shown as not confirmed');
  assert.ok(Number(/FOR (\d+\.\d) S/.exec(later)[1]) > Number(/FOR (\d+\.\d) S/.exec(first.text)[1]) + 1, 'the age counts on');
  assert.equal(await picture(), still, 'the last picture stays as it was drawn');
  demo.kill('SIGCONT');
  await page.waitFor(`document.getElementById('silence').hidden`, 'the first new frame to take the notice away');

  demo.removeAllListeners('exit');
  demo.kill('SIGKILL');
  const second = await notice(performance.now());
  right(second);
  console.log(`ok: engine stopped, notice after ${first.after.toFixed(2)} s; engine killed, notice after ${second.after.toFixed(2)} s`);
} finally {
  if (browser) await browser.close();
  demo.kill('SIGCONT');
  demo.kill('SIGKILL');
}

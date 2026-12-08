// REQ: OA-DEMO-010 - the measurement page of CI (never shipped). It plays each scenario with the
// reference controller typing its entries key by key, times every tick, every frame (draw and paint)
// and every key, Enter and click to the redrawn scope, and posts the figures to the CI server.
import {decodeLog, hidOf, load} from './api.js';

const canvas = document.createElement('canvas');
canvas.width = 1280;
canvas.height = 720;
const context = canvas.getContext('2d', {alpha: false});
const FREE_SECONDS = 300;

function keysOf(text) {
  return [...text].map((ch) => {
    if (/[A-Z]/.test(ch)) return hidOf(`Key${ch}`, false);
    if (/[0-9]/.test(ch)) return hidOf(`Digit${ch}`, false);
    if (ch === ' ') return hidOf('Space', false);
    if (ch === '_') return hidOf('Minus', true);
    throw new Error(`no key for ${ch}`);
  });
}

function timed(sink, work) {
  const start = performance.now();
  work();
  sink.push(performance.now() - start);
}

async function main() {
  const demo = await load('demo.wasm');
  const result = {ticks: [], frames: [], renders: [], paints: [], inputs: [], runs: {}, memory_start_bytes: demo.memoryBytes, user_agent: navigator.userAgent};
  for (const choice of [1, 2, 3, 0]) {
    const reference = choice === 0 ? {entries: [], endMs: FREE_SECONDS * 1000} : decodeLog(demo.referenceLog(choice));
    const started = performance.now();
    demo.start(choice);
    result.runs[choice] = {start_ms: performance.now() - started, seconds: 0};
    let next = 0;
    let ended = false;
    while (!ended && !(choice === 0 && demo.nowS >= FREE_SECONDS)) {
      while (next < reference.entries.length && reference.entries[next][0] <= demo.nowS * 1000) {
        for (const [usage, shift] of keysOf(reference.entries[next][1])) {
          timed(result.inputs, () => { demo.key(usage, shift); demo.draw(context); });
        }
        timed(result.inputs, () => { demo.submit(); demo.draw(context); });
        next += 1;
      }
      timed(result.ticks, () => { ended = demo.step(); });
      // The frame is the render in the module and the paint; the two are also kept apart.
      timed(result.frames, () => {
        let pixels;
        timed(result.renders, () => { pixels = demo.render(); });
        timed(result.paints, () => demo.paint(context, pixels));
      });
      result.runs[choice].seconds += 1;
    }
    if (choice !== 0) {
      const live = Array.from(demo.log());
      const want = Array.from(demo.referenceLog(choice));
      result.runs[choice].log_matches_reference = live.length === want.length && live.every((b, i) => b === want[i]);
    }
    timed(result.inputs, () => { demo.click(640, 360); demo.draw(context); });
  }
  // Memory never shrinks, so the size now is the peak.
  result.memory_peak_bytes = demo.memoryBytes;
  return result;
}

let payload;
try {
  payload = await main();
} catch (error) {
  payload = {error: String(error && error.stack ? error.stack : error)};
}
await fetch('/result', {method: 'POST', body: JSON.stringify(payload)});

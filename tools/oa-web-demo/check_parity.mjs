// REQ: OA-DEMO-009 (wasm half) - the reference log of every page choice, and its replay to the same
// frame digests, in the actual wasm module against the native run of the same code;
// and a session typed into the entry line key by key, which logs the same bytes as the reference.
import assert from 'node:assert/strict';
import {readFile, readdir} from 'node:fs/promises';
import path from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';

const [siteDir, nativeDir, interval] = process.argv.slice(2);
assert.equal(process.argv.length, 5, 'usage: check_parity.mjs SITE_DIR NATIVE_DIR INTERVAL_MS');
const {Demo, decodeLog, hidOf} = await import(pathToFileURL(path.join(siteDir, 'api.js')).href);
const {instance} = await WebAssembly.instantiate(await readFile(path.join(siteDir, 'demo.wasm')), {});
const demo = new Demo(instance.exports);
const hex = (bytes) => Buffer.from(bytes).toString('hex');
const INTERVAL_MS = Number(interval);
assert.ok(Number.isInteger(INTERVAL_MS) && INTERVAL_MS > 0);

for (let choice = 0; choice <= 3; choice += 1) {
  const nativeLog = (await readFile(path.join(nativeDir, `log-${choice}.hex`), 'utf8')).trim();
  const wasmLog = demo.referenceLog(choice);
  assert.equal(hex(wasmLog), nativeLog, `choice ${choice}: the reference log differs from the native one`);
  const nativeDigests = (await readFile(path.join(nativeDir, `digests-${choice}.txt`), 'utf8')).trim().split('\n');
  const wasmDigests = demo.replay(choice, INTERVAL_MS, wasmLog);
  assert.ok(wasmDigests.length > 2, `choice ${choice}: too few digests`);
  assert.deepEqual(wasmDigests, nativeDigests, `choice ${choice}: replay digests differ from the native ones`);
  console.log(`choice ${choice}: log ${wasmLog.length} bytes, ${wasmDigests.length} digests equal natively and in wasm`);
}

// A refused log: the same bytes with one flipped is refused, not replayed.
const good = demo.referenceLog(1);
const bad = Uint8Array.from(good);
bad[0] ^= 0xff;
assert.throws(() => demo.replay(1, INTERVAL_MS, bad), /refused/);

// Live: type each reference entry key by key at its time, and the session's own log is the reference log.
function keysOf(text) {
  return [...text].map((ch) => {
    if (/[A-Z]/.test(ch)) return hidOf(`Key${ch}`, false);
    if (/[0-9]/.test(ch)) return hidOf(`Digit${ch}`, false);
    if (ch === ' ') return hidOf('Space', false);
    if (ch === '_') return hidOf('Minus', true);
    throw new Error(`no key for ${ch}`);
  });
}
for (const choice of [1, 2, 3]) {
  const reference = decodeLog(demo.referenceLog(choice));
  demo.start(choice);
  let next = 0;
  for (;;) {
    while (next < reference.entries.length && reference.entries[next][0] === demo.nowS * 1000) {
      for (const [usage, shift] of keysOf(reference.entries[next][1])) demo.key(usage, shift);
      demo.submit();
      next += 1;
    }
    if (demo.step()) break;
  }
  assert.equal(next, reference.entries.length, `choice ${choice}: every reference entry was typed`);
  assert.equal(hex(demo.log()), hex(demo.referenceLog(choice)), `choice ${choice}: the typed session logs the reference log`);
}
console.log('live typed sessions log the reference logs');
console.log('web demo wasm replay parity PASS');

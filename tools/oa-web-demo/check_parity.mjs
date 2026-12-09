// REQ: OA-DEMO-009 (wasm half) - the reference log of every page choice, and its replay to the same
// frame digests, in the actual wasm module against the native run of the same code;
// and a session typed into the entry line key by key, which logs the same bytes as the reference.
// REQ: OA-DEMO-015 (wasm half) - a problem report made by the page's own code from a live session with entries and
// drills, saved as a file, replays in the wasm module to the same frame digests as the native run of its log.
// Two modes: `make-report SITE_DIR OUT.json` writes the report, and `SITE_DIR NATIVE_DIR INTERVAL_MS` compares.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFile, writeFile} from 'node:fs/promises';
import path from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';

const args = process.argv.slice(2);
const makeReport = args[0] === 'make-report';
const [siteDir, nativeDir, interval] = makeReport ? [args[1]] : args;
assert.equal(args.length, 3, 'usage: check_parity.mjs SITE_DIR NATIVE_DIR INTERVAL_MS | make-report SITE_DIR OUT.json');
// The build names its files by a hash of their content; manifest.json says which is which.
const {names} = JSON.parse(await readFile(path.join(siteDir, 'manifest.json'), 'utf8'));
const {Demo, buildReport, decodeLog, hidOf} = await import(pathToFileURL(path.join(siteDir, names['api.js'])).href);
const wasm = await readFile(path.join(siteDir, names['demo.wasm']));
const {instance} = await WebAssembly.instantiate(wasm, {});
const demo = new Demo(instance.exports, createHash('sha256').update(wasm).digest('hex'));
const hex = (bytes) => Buffer.from(bytes).toString('hex');
// The report session: the conflict scenario at LOW SE, entries, and each of the three drills on and off.
const REPORT_CODE = 1 + 2 * 4;
const REPORT_INTERVAL_MS = 1000;
function typeLine(text) {
  for (const ch of text) {
    const [usage, shift] = /[A-Z]/.test(ch) ? hidOf(`Key${ch}`, false) : /[0-9]/.test(ch) ? hidOf(`Digit${ch}`, false) : hidOf('Space', false);
    demo.key(usage, shift);
  }
  demo.submit();
}
function run(seconds) {
  for (let i = 0; i < seconds; i += 1) demo.step();
}
if (makeReport) {
  demo.start(REPORT_CODE);
  run(185);
  typeLine('SELECT A43B91');
  run(3);
  demo.drill(3, true);
  run(4);
  demo.drill(3, false);
  run(2);
  typeLine('ASSIGNED 11000');
  run(2);
  // The pointer over the frame and off it: taken, and not in the log.
  const entriesBefore = decodeLog(demo.log()).entries.length;
  demo.hover(480, 480);
  demo.hover(-1, -1);
  assert.equal(decodeLog(demo.log()).entries.length, entriesBefore);
  demo.drill(1, true);
  run(7);
  demo.drill(1, false);
  run(4);
  demo.drill(2, true);
  run(3);
  demo.drill(2, false);
  run(12);
  const text = buildReport({note: 'parity check "note" with a \\ backslash', build: demo.build, code: REPORT_CODE, title: demo.title(1), position: demo.position(REPORT_CODE), seconds: demo.nowS, log: demo.log()});
  await writeFile(args[2], text);
  console.log(`report written: ${text.length} bytes, ${decodeLog(demo.log()).entries.length} entries`);
  process.exit(0);
}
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

// The saved report: its log replays in the wasm module to the digests the native run of the same bytes gave.
const report = JSON.parse(await readFile(path.join(nativeDir, 'report.json'), 'utf8'));
assert.equal(report.format, 'openatca-demo-report-1');
assert.equal(report.build.module_sha256, createHash('sha256').update(wasm).digest('hex'));
assert.equal(report.scenario.code, REPORT_CODE);
assert.equal(report.recorded.utc, '2026-11-17T21:' + String(Math.floor(report.recorded.seconds / 60)).padStart(2, '0') + ':' + String(report.recorded.seconds % 60).padStart(2, '0') + 'Z');
const reportLog = Uint8Array.from(Buffer.from(report.log_hex, 'hex'));
const reportEntries = decodeLog(reportLog).entries.map((entry) => entry[1]);
for (const line of ['DRILL CA', 'DRILL END CA', 'DRILL FEED', 'DRILL END FEED', 'DRILL TRACKER', 'DRILL END TRACKER']) assert.ok(reportEntries.includes(line), line);
const nativeReport = (await readFile(path.join(nativeDir, 'digests-report.txt'), 'utf8')).trim().split('\n');
const wasmReport = demo.replay(report.scenario.code, REPORT_INTERVAL_MS, reportLog);
assert.ok(wasmReport.length > 40, 'the report replays to many frames');
assert.deepEqual(wasmReport, nativeReport, 'the report: replay digests differ from the native ones');
console.log(`report: ${reportEntries.length} entries, ${wasmReport.length} digests equal natively and in wasm`);
console.log('web demo wasm replay parity PASS');

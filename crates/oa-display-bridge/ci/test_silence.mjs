// REQ: OA-DIF-047 - the silence rule of the page is the rule of the interface: the page's marked block is run
// against docs/interface/vectors/silence.txt, the file the interface crate's own test runs, and against a page
// whose elements are stubs for what it shows. No browser is needed.
// Usage: node --test test_silence.mjs
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import vm from 'node:vm';

const here = new URL('.', import.meta.url);
const html = readFileSync(new URL('../web/index.html', here), 'utf8');
const vectors = readFileSync(new URL('../../../docs/interface/vectors/silence.txt', here), 'utf8');
const block = html.slice(html.indexOf('// BEGIN SILENCE RULE'), html.indexOf('// END SILENCE RULE'));
assert.ok(block.includes('silenceOf'), 'the page holds the marked block');

function rule() {
  const context = vm.createContext({});
  vm.runInContext(`${block}\nthis.api = { silenceNew, silenceTake, silenceOf, silenceWords, SILENCE_WORDS };`, context);
  return context.api;
}

test('the page runs every line of the shared vectors to the result they state', () => {
  const r = rule();
  let w = r.silenceNew();
  let checked = 0;
  for (const raw of vectors.split('\n')) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const [call, want] = line.split('=>').map((x) => x.trim());
    const [verb, ...args] = call.split(/\s+/);
    let got;
    if (verb === 'reset') { w = r.silenceNew(); continue; }
    if (verb === 'take') {
      const limit = args[2] === '-' ? null : BigInt(args[2]);
      got = r.silenceTake(w, BigInt(args[0]), BigInt(args[1]), limit) ? 'new' : 'repeat';
    } else if (verb === 'late') {
      const limit = args[3] === '-' ? null : BigInt(args[3]);
      got = r.silenceTake(w, BigInt(args[0]), BigInt(args[2]), limit, BigInt(args[1])) ? 'new' : 'repeat';
    } else if (verb === 'at') {
      const s = r.silenceOf(w, BigInt(args[0]));
      got = s.state === 'silent' ? `silent ${s.age}` : s.state;
    } else if (verb === 'words') {
      got = r.silenceWords(BigInt(args[0]));
    } else {
      assert.fail(`a line the test does not know: ${line}`);
    }
    if (want !== undefined) { assert.equal(got, want, line); checked += 1; }
  }
  assert.ok(checked >= 53, `${checked} results checked`);
});

test('the page words are the interface words', () => {
  const r = rule();
  const rs = readFileSync(new URL('../../oa-display-interface/src/silence.rs', here), 'utf8');
  for (const words of [r.SILENCE_WORDS.noframe, r.SILENCE_WORDS.entry]) {
    assert.ok(rs.includes(`"${words}"`), words);
  }
});

test('the notice is above every layer, outside the scope, and the scope is never cleared by it', () => {
  assert.match(html, /#silence\{position:fixed;top:0;left:0;right:0;z-index:2147483647/);
  const shown = html.slice(html.indexOf('function silenceShow'), html.indexOf('setInterval(silenceShow'));
  assert.ok(!shown.includes('scope.') && !shown.includes('draw('), 'showing the notice does not touch the picture');
});

test('only a new frame clears the count of entries, and an entry is counted unless the rule says live', () => {
  assert.match(html, /if \(!silenceTake\(watch, clockNs\(\), BigInt\(m\.seq\), BigInt\(m\.limit_ns\), BigInt\(m\.late_ns\)\)\) \{ send\(\{ t: "drawn", seq: m\.seq \}\); return; \}\n\s*entriesUnanswered = 0;/);
  assert.match(html, /if \(silenceOf\(watch, clockNs\(\)\)\.state !== "live"\) entriesUnanswered \+= 1;/);
});

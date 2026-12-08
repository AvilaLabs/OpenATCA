// REQ: OA-DEMO-009 - the phone's entry input reaches the engine through the keys of the physical keyboard.
import assert from 'node:assert/strict';
import {test} from 'node:test';
import {codeOfChar, EntryMirror} from '../web/api.js';

function mirror() {
  const calls = [];
  return {calls, m: new EntryMirror({press: (u, s) => calls.push(['key', u, s]), submit: () => calls.push(['enter'])})};
}

test('characters, space and the underscore have keys and the rest have none', () => {
  assert.deepEqual(codeOfChar('q'), ['KeyQ', false]);
  assert.deepEqual(codeOfChar('7'), ['Digit7', false]);
  assert.deepEqual(codeOfChar(' '), ['Space', false]);
  assert.deepEqual(codeOfChar('_'), ['Minus', true]);
  for (const ch of ['.', '/', '-', '?', 'é']) assert.equal(codeOfChar(ch), null);
});

test('typing QZ 110 presses six keys and Enter submits once', () => {
  const {calls, m} = mirror();
  assert.equal(m.sync('qz 110'), 'QZ 110');
  assert.equal(calls.length, 6);
  assert.deepEqual(calls[0], ['key', 0x14, 0]);
  m.enter();
  assert.deepEqual(calls.at(-1), ['enter']);
  assert.equal(m.text, '');
});

test('a deleted character is a Backspace and a replaced one is a Backspace and a key', () => {
  const {calls, m} = mirror();
  m.sync('QZ 11');
  calls.length = 0;
  m.sync('QZ 1');
  assert.deepEqual(calls, [['key', 0x2a, 0]]);
  calls.length = 0;
  m.sync('QZ 2');
  assert.deepEqual(calls, [['key', 0x2a, 0], ['key', 0x1f, 0]]);
});

test('a character with no key is dropped and reset empties the engine line', () => {
  const {calls, m} = mirror();
  assert.equal(m.sync('A.B'), 'AB');
  assert.equal(calls.length, 2);
  calls.length = 0;
  m.reset(3);
  assert.equal(calls.length, 3);
  assert.equal(m.text, '');
});

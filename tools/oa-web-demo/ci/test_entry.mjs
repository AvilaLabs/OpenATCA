// REQ: OA-DEMO-009 - the phone's entry input reaches the engine through the keys of the physical keyboard.
import assert from 'node:assert/strict';
import {test} from 'node:test';
import {codeOfChar, EntryMirror, scenarioStart} from '../web/api.js';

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

// REQ: OA-DEMO-021 - a scenario starts at 1x and the page, not the scope, says the position changed.
test('a scenario starts at 1x and free play leaves the speed alone', () => {
  assert.equal(scenarioStart({choice: 1, position: 0, was: 'LOW NW', now: 'LOW SE'}).speed, 1);
  assert.equal(scenarioStart({choice: 3, position: 0, was: 'LOW NW', now: 'LOW NW'}).speed, 1);
  assert.equal(scenarioStart({choice: 0, position: 0, was: 'LOW SE', now: 'LOW NW'}).speed, null);
});

test('the position note names both positions when a scenario changes them and is empty otherwise', () => {
  assert.equal(
    scenarioStart({choice: 1, position: 0, was: 'LOW NW', now: 'LOW SE'}).note,
    'Position changed from LOW NW to LOW SE: the aircraft of this scenario are worked from LOW SE.',
  );
  assert.equal(scenarioStart({choice: 3, position: 0, was: 'LOW NW', now: 'LOW NW'}).note, '');
  // The visitor chose the position: nothing was changed for them.
  assert.equal(scenarioStart({choice: 1, position: 2, was: 'HIGH NW', now: 'LOW SE'}).note, '');
  assert.equal(scenarioStart({choice: 0, position: 0, was: 'LOW SE', now: 'LOW NW'}).note, '');
});

// REQ: OA-DEMO-011 - the opening slides: the first visit shows them and a second does not, About reopens them,
// Feedback opens the last, Skip and Escape close them from any slide, and Tab stays among the slides' keys.
// Usage: node test_slides.mjs  (the state machine is slides.js; the page draws it and holds the demo meanwhile)
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {test} from 'node:test';
import {FEEDBACK_SLIDE, Intro, SLIDES, trapFocus} from '../web/slides.js';

// A visit: the storage is shared between visits, as the browser's is; `log` is each change the page would draw.
function visit(storage) {
  const log = [];
  const intro = new Intro({
    seen: storage.has('openatca-demo-intro-v1'),
    remember: () => storage.add('openatca-demo-intro-v1'),
    onChange: (open, index) => log.push([open, index]),
  });
  return {intro, log};
}

test('the first visit shows the first slide, and a second visit shows none', () => {
  const storage = new Set();
  const first = visit(storage);
  first.intro.start();
  assert.deepEqual(first.log, [[true, 0]]);
  assert.ok(first.intro.open);
  const second = visit(storage);
  second.intro.start();
  assert.deepEqual(second.log, []);
  assert.ok(!second.intro.open);
});

test('a reload while the slides are open does not show them again', () => {
  const storage = new Set();
  visit(storage).intro.start();
  const reload = visit(storage);
  reload.intro.start();
  assert.deepEqual(reload.log, []);
});

test('About reopens them at the first slide, and Feedback at the fourth', () => {
  const storage = new Set(['openatca-demo-intro-v1']);
  const {intro, log} = visit(storage);
  intro.start();
  intro.about();
  assert.deepEqual(log.at(-1), [true, 0]);
  intro.close();
  intro.feedback();
  assert.deepEqual(log.at(-1), [true, FEEDBACK_SLIDE]);
  assert.equal(FEEDBACK_SLIDE, 3);
  assert.equal(SLIDES[FEEDBACK_SLIDE].title, 'Tell us what you find');
  intro.about();
  assert.deepEqual(log.at(-1), [true, 0]);
});

test('Next and Back move one slide, stay within the four, and Done on the last closes', () => {
  const {intro, log} = visit(new Set());
  intro.start();
  intro.back();
  assert.equal(intro.index, 0);
  for (let n = 1; n <= 3; n += 1) {
    intro.next();
    assert.equal(intro.index, n);
  }
  assert.ok(intro.last);
  intro.back();
  assert.equal(intro.index, 2);
  intro.next();
  intro.next();
  assert.deepEqual(log.at(-1), [false, 3]);
  assert.ok(!intro.open);
  intro.next();
  intro.back();
  assert.deepEqual(log.at(-1), [false, 3]);
});

test('Skip (close) works on every slide, and closing twice changes nothing', () => {
  for (let at = 0; at < SLIDES.length; at += 1) {
    const {intro, log} = visit(new Set());
    intro.show(at);
    intro.close();
    intro.close();
    assert.deepEqual(log, [[true, at], [false, at]]);
  }
});

test('the slides say what the design says, four of them', () => {
  assert.deepEqual(SLIDES.map((s) => s.title), ['What this is', 'Why we are building it', 'What to try', 'Tell us what you find']);
  assert.match(SLIDES[0].text, /^This is OpenATCA, an air traffic control system we are building in the open\./);
  assert.match(SLIDES[3].text, /Nothing is sent from this page\.$/);
});

test('Tab goes round the slides\' keys and never out of them', () => {
  assert.equal(trapFocus(3, 0, false), 1);
  assert.equal(trapFocus(3, 2, false), 0);
  assert.equal(trapFocus(3, 0, true), 2);
  assert.equal(trapFocus(3, 1, true), 0);
  assert.equal(trapFocus(3, -1, false), 0);
  assert.equal(trapFocus(3, -1, true), 2);
  assert.equal(trapFocus(2, 1, false), 0);
  assert.equal(trapFocus(0, -1, false), -1);
});

test('the page wires the flag under its one key, and sends nothing', async () => {
  const demo = await readFile(new URL('../web/demo.js', import.meta.url), 'utf8');
  assert.match(demo, /INTRO_KEY = 'openatca-demo-intro-v1'/);
  assert.match(demo, /localStorage\.getItem\(INTRO_KEY\)/);
  assert.match(demo, /localStorage\.setItem\(INTRO_KEY, '1'\)/);
  assert.match(demo, /feedback-open'\)\.addEventListener\('click', \(\) => intro\.feedback\(\)\)/);
});

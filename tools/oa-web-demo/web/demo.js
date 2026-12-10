// The controller web demo page. It runs in this browser from static files: one module, no server, no
// network after the module has loaded. The one thing it stores is that the opening slides were shown.
import {DRILLS, EntryMirror, buildReport, ctrlOf, describeFailure, hidOf, load, progressLine, recordedTime, scenarioStart} from './api.js';
import {Intro, SLIDES, trapFocus} from './slides.js';

const SPEEDS = [0, 1, 2, 4];
const MAX_DRAW_HZ = 30;
const MAX_FRAME_MS = 250;

const canvas = document.getElementById('scope');
const context = canvas.getContext('2d', {alpha: false});
const clock = document.getElementById('clock');
const brief = document.getElementById('brief');
const positionNote = document.getElementById('position-note');
const choices = document.getElementById('choices');
const speeds = document.getElementById('speeds');
const positions = document.getElementById('positions');
const POSITIONS = ['LOW NW', 'LOW SE', 'HIGH NW', 'HIGH SE'];
const guideEl = document.getElementById('guide');
const guideLines = document.getElementById('guide-lines');
const guideToggle = document.getElementById('guide-toggle');
const drillList = document.getElementById('drill-list');
const drillsMenu = document.getElementById('drills');
const reportBox = document.getElementById('report');
const reportNote = document.getElementById('report-note');
const FRAME_WIDTH = 960;
// The rows of the frame under this are the entry line and its answer.
const ENTRY_TOP = 842;
const entryInput = document.getElementById('entry-input');
const INTRO_KEY = 'openatca-demo-intro-v1';
const consoleEl = document.querySelector('.console');
const scopeArea = document.getElementById('scope-area');
const panelToggle = document.getElementById('panel-toggle');
const fullscreenButton = document.getElementById('fullscreen');
const textSmaller = document.getElementById('text-smaller');
const textLarger = document.getElementById('text-larger');
const textValue = document.getElementById('text-value');
const responseEl = document.getElementById('response');
const entryTextEl = document.getElementById('entry-text');
const caretEl = document.getElementById('entry-caret');
const modeEl = document.getElementById('entry-mode');
const flyoutEl = document.getElementById('entry-flyout');
const flightEl = document.getElementById('flight-lines');
const earlierEl = document.getElementById('earlier');
const introBox = document.getElementById('intro');
const dataBox = document.getElementById('data');
const startup = document.getElementById('startup');
const startupLine = document.getElementById('startup-line');
const startupBar = document.getElementById('startup-bar');
const startupSlow = document.getElementById('startup-slow');
const startupFail = document.getElementById('startup-fail');
// The module's size in bytes, written in by the build; 0 in the source, where the page then counts without a total.
const WASM_BYTES = 0;
// After this long the page says it is still loading, and goes on.
const SLOW_MS = 10000;

const state = {demo: null, choice: 0, position: 0, code: 0, guide: false, resumeSpeed: 1, speed: 1, accumulatedMs: 0, lastTime: null, lastDraw: 0, dirty: true, ended: false, holds: new Set()};

// The demo is paused while any dialog holds it, and goes on at the speed it had when the last one lets go.
function hold(name, on) {
  if (on) {
    if (state.holds.size === 0) {
      state.resumeSpeed = state.speed;
      setSpeed(0);
    }
    state.holds.add(name);
  } else if (state.holds.delete(name) && state.holds.size === 0) {
    setSpeed(state.resumeSpeed);
  }
}

// The scope is as big as the window leaves it; the page takes its shape from the frame the engine makes.
// Where the frame is drawn at a whole number of device pixels the browser keeps its pixels square.
// The console goes under the scope when the square scope leaves it less than CONSOLE_MIN_PX of the width beside it.
const CONSOLE_MIN_PX = 300;
const desktop = window.matchMedia('(min-width: 901px)');
function fitScope() {
  const ratio = canvas.width / canvas.height;
  document.documentElement.style.setProperty('--ratio', String(ratio));
  const left = scopeArea.clientWidth - Math.min(scopeArea.clientWidth, scopeArea.clientHeight * ratio);
  scopeArea.classList.toggle('below', desktop.matches && left < CONSOLE_MIN_PX);
  const scale = (canvas.clientWidth * window.devicePixelRatio) / canvas.width;
  canvas.classList.toggle('crisp', scale >= 1 && Math.abs(scale - Math.round(scale)) < 0.02);
}

// The console shows what the engine's console band holds: the selected aircraft's flight data, the two latest answers
// and the line typed.
function syncEntry() {
  const typed = state.demo.entryText();
  // The caret stands where the engine's cursor is: a typed character replaces the one under it, or in insert mode goes in
  // before it. The caret has no text, so the entry's text is still exactly the line.
  const at = Math.min(state.demo.cursor(), typed.length);
  const painted = `${typed}\u0000${at}`;
  if (entryTextEl.dataset.painted !== painted) {
    entryTextEl.dataset.painted = painted;
    entryTextEl.replaceChildren(typed.slice(0, at), caretEl, typed.slice(at));
  }
  const insert = state.demo.insertMode();
  if (modeEl.hidden === insert) modeEl.hidden = !insert;
  caretEl.classList.toggle('insert', insert);
  const flyout = state.demo.flyoutText();
  if (flyoutEl.textContent !== flyout) flyoutEl.textContent = flyout;
  flyoutEl.hidden = flyout === '';
  const flight = state.demo.flightLines();
  if (flightEl.textContent !== flight) flightEl.textContent = flight;
  const earlier = state.demo.earlierResponse();
  if (earlierEl.textContent !== earlier) earlierEl.textContent = earlier;
  // With no answer yet the line says what to do, dimmed, so the entry area never reads as a blank strip.
  const answer = state.demo.response() || (typed ? '' : 'TYPE AN ENTRY AND PRESS ENTER');
  if (responseEl.textContent !== answer) responseEl.textContent = answer;
  responseEl.classList.toggle('hint', !state.demo.response());
}

// The panel is open or folded to a thin rail for this page load. The page stores nothing but the intro flag
// (OA-DEMO-011), so a reload opens it again.
function setPanel(folded) {
  consoleEl.classList.toggle('folded', folded);
  panelToggle.setAttribute('aria-expanded', String(!folded));
  panelToggle.setAttribute('aria-label', folded ? 'Show the panel' : 'Hide the panel');
  panelToggle.title = folded ? 'Show the panel (\\ key)' : 'Hide the panel (\\ key)';
  panelToggle.querySelector('.toggle-text').firstChild.textContent = folded ? 'Show panel ' : 'Hide panel ';
  if (state.demo) {
    fitScope();
    state.dirty = true;
  }
}

// The text size of the scope, one of the engine's steps in percent of the sizes it draws at 100 (OA-DEMO-031). The
// console beside the scope is the page's own and keeps its type. Until a button is pressed the page chooses the size:
// the smallest step at which the data block's cap height, 10 px in the 960 px frame, shows at TEXT_MIN_CSS_PX or more
// at the width the scope has, never above 200, and it chooses again only on load and when full screen is entered or left.
// The size is page state: nothing is stored, and a new choice of scenario starts the engine at 100 and is set again.
const TEXT_STEPS = [100, 125, 150, 175, 200];
const TEXT_BLOCK_PX = 10;
const TEXT_MIN_CSS_PX = 9;
const scopeText = {percent: 100, chosen: false, recheck: false};

function showTextSize() {
  const at = TEXT_STEPS.indexOf(scopeText.percent);
  textValue.textContent = `${scopeText.percent}%`;
  canvas.dataset.textPercent = String(scopeText.percent);
  textSmaller.disabled = at <= 0;
  textLarger.disabled = at >= TEXT_STEPS.length - 1;
}

// Sets one step; false, and nothing changed, where the engine refuses it.
function setText(percent) {
  if (!state.demo.setTextPercent(percent)) return false;
  scopeText.percent = percent;
  showTextSize();
  state.dirty = true;
  return true;
}

// A button moves to the next step the engine takes in its direction; a step it refuses is skipped.
function stepText(direction) {
  scopeText.chosen = true;
  for (let at = TEXT_STEPS.indexOf(scopeText.percent) + direction; at >= 0 && at < TEXT_STEPS.length; at += direction) {
    if (setText(TEXT_STEPS[at])) return;
  }
}

function autoText() {
  if (scopeText.chosen) return;
  const shown = (step) => (TEXT_BLOCK_PX * step / 100) * (canvas.clientWidth / FRAME_WIDTH);
  const first = TEXT_STEPS.find((step) => shown(step) >= TEXT_MIN_CSS_PX) ?? TEXT_STEPS[TEXT_STEPS.length - 1];
  for (const step of TEXT_STEPS.filter((s) => s >= first)) if (setText(step)) return;
  setText(100);
}

// Full screen is for the scope area, the scope and its entry line; a browser without the call has no button.
function wireFullscreen() {
  if (!document.fullscreenEnabled || !scopeArea.requestFullscreen) return;
  fullscreenButton.hidden = false;
  fullscreenButton.addEventListener('click', () => {
    if (document.fullscreenElement) document.exitFullscreen();
    else scopeArea.requestFullscreen();
    canvas.focus();
  });
  document.addEventListener('fullscreenchange', () => {
    fullscreenButton.textContent = document.fullscreenElement === scopeArea ? 'Exit full screen' : 'Full screen';
    fitScope();
    // The scope has a new width, so the page chooses again, once more when the window has settled into it.
    scopeText.recheck = true;
    autoText();
    state.dirty = true;
  });
}

function show(seconds) {
  const m = String(Math.floor(seconds / 60)).padStart(2, '0');
  const s = String(seconds % 60).padStart(2, '0');
  clock.textContent = `21:${m}:${s}Z`;
}

// A choice and a position make the code the module takes: the choice in the low two bits, then 1 to 4 for LOW NW, LOW SE, HIGH NW, HIGH SE.
// Position 0 is the choice's own: LOW NW for free play, LOW SE for the conflict and level-off, HIGH NW for the handoff.
function begin(choice, position = 0) {
  const code = choice + position * 4;
  const was = state.demo.position(state.code);
  state.demo.start(code);
  // A new session starts with the toolbar off, and the page opens it, before the text size is set, which has its room to keep.
  state.demo.setToolbar(2);
  // A new session starts at 100 percent; the size the page had is set again.
  if (scopeText.percent !== 100 && !state.demo.setTextPercent(scopeText.percent)) scopeText.percent = 100;
  showTextSize();
  state.choice = choice;
  state.position = position;
  state.code = code;
  for (const button of positions.children) button.setAttribute('aria-pressed', String(button.textContent === state.demo.position(code)));
  state.accumulatedMs = 0;
  state.ended = false;
  state.dirty = true;
  const now = state.demo.position(code);
  brief.textContent = `${state.demo.title(choice)}. ${state.demo.brief(choice)} You are working the ${now} position.`;
  // A scenario works from the position that owns its aircraft, and starts at normal speed. The page says when the
  // position is not the one you had; the scope does not.
  const start = scenarioStart({choice, position, was, now});
  positionNote.textContent = start.note;
  if (start.speed !== null) setSpeed(start.speed);
  for (const button of choices.children) button.setAttribute('aria-pressed', String(Number(button.dataset.choice) === choice));
  syncDrills();
}

// The plain words of the guide: one short line for each part of the screen. Nothing here is FAA material.
const ROW_WORDS = {
  callsign: 'Data block, row 1: callsign',
  altitude: 'Row 2: altitude in hundreds of feet. An arrow shows climbing or descending; ? means not known',
  tags: 'Flags, such as CST for coasting',
  speed: 'Three-letter ID, then ground speed in knots',
  code: 'Transponder code',
  destination: 'Destination airport of the flight plan',
};
const GUIDE_WORDS = {
  status: 'Status block: what the safety nets are doing, and this demo\'s settings',
  entry: 'Entry line: type an entry and press Enter. The line above answers',
  limited: 'Limited block: an aircraft another position works, so only callsign and altitude',
  leader: 'Leader line: joins a data block to its aircraft',
  trail: 'History dots: where the aircraft was at its last reports',
  ring: 'Sector ring: the edge of the sector you are working',
  neighbour: 'Neighbour half: the other position of this sector',
  airway: 'Airway: a dashed route between fixes',
};

// Which marks the guide labels, and with what words: one example of each kind, and every row of one full block.
function guideLabels(marks) {
  const first = (kind, keep = () => true) => marks.find((m) => m.kind === kind && keep(m));
  const labels = [];
  const add = (mark, text) => mark && labels.push({mark, text});
  add(first('status'), GUIDE_WORDS.status);
  const alerts = first('alerts');
  add(alerts, alerts && alerts.text === 'live' ? 'Conflict alert: the aircraft pairs in conflict, by callsign' : 'Conflict alert: pairs in conflict are named here. None now');
  add(first('entry'), GUIDE_WORDS.entry);
  // The full block nearest the middle of the scope, with its rows after it in the marks.
  const centre = (m) => Math.abs(m.x + m.w / 2 - FRAME_WIDTH / 2) + Math.abs(m.y + m.h / 2 - 481);
  const fulls = marks.map((m, i) => [m, i]).filter(([m]) => m.kind === 'block' && m.text === 'full');
  fulls.sort((a, b) => centre(a[0]) - centre(b[0]));
  if (fulls.length > 0) {
    const [block, at] = fulls[0];
    for (let i = at + 1; i < marks.length && marks[i].kind === 'row'; i += 1) add(marks[i], ROW_WORDS[marks[i].text]);
    const leader = marks.slice(at).find((m) => m.kind === 'leader');
    add(leader, GUIDE_WORDS.leader);
    add(marks.slice(at).find((m) => m.kind === 'trail'), GUIDE_WORDS.trail);
  }
  add(first('block', (m) => m.text === 'limited'), GUIDE_WORDS.limited);
  add(first('ring'), GUIDE_WORDS.ring);
  add(first('neighbour'), GUIDE_WORDS.neighbour);
  for (const m of marks.filter((n) => n.kind === 'handoff').slice(0, 2)) {
    const [side, name] = m.text.split(' ');
    add(m, side === 'ours' ? `Handoff point: where aircraft pass to or from ${name}` : `Handoff point of the other position: ${name}`);
  }
  for (const m of marks.filter((n) => n.kind === 'fix').slice(0, 1)) add(m, `Fix ${m.text}: a named point on the map`);
  add(first('airway'), GUIDE_WORDS.airway);
  return labels;
}

// The rows of the frame that hold the map: the labels of the map's parts stand in the empty sides of it, one
// column each, in the order of what they name, and a thin line runs from each to its part.
const MAP_TOP = 160;
const MAP_BOTTOM = 600;
const HEADER_KINDS = ['status', 'alerts', 'entry'];

// Puts the labels over the canvas, each joined to the part it names.
function renderGuide(marks) {
  for (const old of [...guideEl.querySelectorAll('.tag')]) old.remove();
  const k = canvas.clientWidth / FRAME_WIDTH;
  const width = canvas.clientWidth;
  const sides = {left: [], right: []};
  let lines = '';
  const join = (from, to) => { lines += `<line x1="${from[0] / k}" y1="${from[1] / k}" x2="${to[0] / k}" y2="${to[1] / k}"/>`; };
  for (const {mark, text} of guideLabels(marks)) {
    const tag = document.createElement('span');
    tag.className = 'tag';
    tag.textContent = text;
    guideEl.append(tag);
    const item = {mark, tag, w: tag.offsetWidth, h: tag.offsetHeight};
    if (HEADER_KINDS.includes(mark.kind)) {
      // These stand in the header and the console band, beside what they name.
      const toLeft = mark.kind === 'alerts';
      const x = toLeft ? mark.x * k - item.w - 12 : (mark.x + mark.w) * k + 12;
      const y = Math.min(Math.max((mark.y + mark.h / 2) * k - item.h / 2, 0), canvas.clientHeight - item.h);
      tag.style.left = `${x}px`;
      tag.style.top = `${y}px`;
      join(toLeft ? [x + item.w, y + item.h / 2] : [x, y + item.h / 2], toLeft ? [mark.x * k, (mark.y + mark.h / 2) * k] : [(mark.x + mark.w) * k, (mark.y + mark.h / 2) * k]);
      continue;
    }
    const rect = mark.w > 0 && (mark.kind === 'row' || mark.kind === 'block');
    const at = rect ? [mark.x + mark.w / 2, mark.y + mark.h / 2] : [mark.ax, mark.ay];
    item.left = at[0] < FRAME_WIDTH / 2;
    // A rectangle is joined at its edge that faces the label.
    item.to = rect ? [(item.left ? mark.x : mark.x + mark.w) * k, at[1] * k] : [at[0] * k, at[1] * k];
    sides[item.left ? 'left' : 'right'].push(item);
  }
  const top = MAP_TOP * k;
  const bottom = MAP_BOTTOM * k;
  for (const [side, items] of Object.entries(sides)) {
    items.sort((a, b) => a.to[1] - b.to[1]);
    let next = top;
    for (const item of items) {
      item.y = Math.max(item.to[1] - item.h / 2, next);
      next = item.y + item.h + 4;
    }
    let limit = bottom;
    for (const item of items.reverse()) {
      item.y = Math.max(Math.min(item.y, limit - item.h), top);
      limit = item.y - 4;
    }
    for (const item of items) {
      const x = side === 'left' ? 8 : width - item.w - 8;
      item.tag.style.left = `${x}px`;
      item.tag.style.top = `${item.y}px`;
      join([side === 'left' ? x + item.w : x, item.y + item.h / 2], item.to);
    }
  }
  guideLines.innerHTML = lines;
}

function setGuide(on) {
  state.guide = on;
  guideEl.hidden = !on;
  guideToggle.setAttribute('aria-pressed', String(on));
  if (on) renderGuide(state.demo.guide());
  else guideLines.replaceChildren();
}

// The drill buttons follow what the module says is on.
function syncDrills() {
  const mask = state.demo.drills;
  for (const button of drillList.querySelectorAll('button')) button.setAttribute('aria-pressed', String((mask >> (Number(button.dataset.drill) - 1)) & 1));
  const count = [1, 2, 4].filter((bit) => mask & bit).length;
  drillsMenu.querySelector('summary').textContent = count === 0 ? 'Drills' : `Drills (${count} on)`;
}

function saveFile(name, text, type) {
  const link = document.createElement('a');
  link.href = URL.createObjectURL(new Blob([text], {type}));
  link.download = name;
  link.click();
  URL.revokeObjectURL(link.href);
}

function openReport() {
  if (reportBox.open || introBox.open || dataBox.open) return;
  hold('report', true);
  reportBox.showModal();
  reportNote.focus();
}

function saveReport() {
  const {demo} = state;
  const seconds = demo.nowS;
  const text = buildReport({
    note: reportNote.value,
    build: demo.build,
    code: state.code,
    title: demo.title(state.choice),
    position: demo.position(state.code),
    seconds,
    log: demo.log(),
  });
  saveFile(`openatca-report-${demo.build.slice(0, 8)}-${recordedTime(seconds).slice(11, 19).replaceAll(':', '')}.json`, text, 'application/json');
  reportBox.close();
}

function frame(time) {
  const demo = state.demo;
  if (state.lastTime !== null && !state.ended) {
    state.accumulatedMs += Math.min(time - state.lastTime, MAX_FRAME_MS) * state.speed;
    while (state.accumulatedMs >= 1000 && !state.ended) {
      state.accumulatedMs -= 1000;
      state.ended = demo.step();
      state.dirty = true;
    }
  }
  state.lastTime = time;
  if (state.dirty && time - state.lastDraw >= 1000 / MAX_DRAW_HZ) {
    demo.draw(context);
    if (state.guide) renderGuide(demo.guide());
    syncEntry();
    show(demo.nowS);
    state.lastDraw = time;
    state.dirty = false;
  }
  requestAnimationFrame(frame);
}

function setSpeed(speed) {
  state.speed = speed;
  for (const button of speeds.children) button.setAttribute('aria-pressed', String(Number(button.dataset.speed) === speed));
}

function strip(name, text) {
  const field = document.createElement('span');
  field.className = name;
  field.textContent = text;
  return field;
}

// The aircraft a scenario names, one to a line, from its brief; free play names none and starts at the top of the hour.
function stripIds(choice) {
  const ids = [...new Set(state.demo.brief(choice).match(/\b[A-Z]{3}\d{1,4}\b/g) ?? [])];
  return ids.length === 0 ? '21:00' : ids.join('\n');
}

// The text input that mirrors into the entry line, so a phone has a keyboard to type with.
const mirror = new EntryMirror({press: (usage, shift) => state.demo.key(usage, shift), submit: () => state.demo.submit()});

function openKeyboard() {
  mirror.reset(state.demo.entryLength);
  entryInput.value = '';
  entryInput.focus({preventScroll: true});
}

function wireEntryInput() {
  entryInput.addEventListener('input', () => {
    entryInput.value = mirror.sync(entryInput.value);
    state.dirty = true;
  });
  entryInput.addEventListener('keydown', (event) => {
    if (event.key !== 'Enter') return;
    mirror.enter();
    entryInput.value = '';
    state.dirty = true;
    event.preventDefault();
  });
}

function wire() {
  for (let choice = 0; choice <= 3; choice += 1) {
    const button = document.createElement('button');
    button.className = 'strip';
    button.dataset.choice = String(choice);
    const line = document.createElement('span');
    line.className = 'line';
    line.append(strip('name', state.demo.title(choice)), strip('ids', stripIds(choice).replaceAll('\n', ' ')));
    button.append(strip('stub', ''), line);
    button.addEventListener('click', () => { begin(choice); canvas.focus(); });
    choices.append(button);
  }
  POSITIONS.forEach((name, n) => {
    const button = document.createElement('button');
    button.className = 'key';
    button.textContent = name;
    button.addEventListener('click', () => { begin(state.choice, n + 1); canvas.focus(); });
    positions.append(button);
  });
  for (const speed of SPEEDS) {
    const button = document.createElement('button');
    button.className = 'key';
    button.dataset.speed = String(speed);
    button.textContent = speed === 0 ? 'Pause' : `${speed}x`;
    button.addEventListener('click', () => { setSpeed(speed); canvas.focus(); });
    speeds.append(button);
  }
  for (const [code, label, title] of DRILLS) {
    const button = document.createElement('button');
    button.className = 'key';
    button.dataset.drill = String(code);
    button.textContent = label;
    button.title = title;
    button.addEventListener('click', () => {
      state.demo.drill(code, !((state.demo.drills >> (code - 1)) & 1));
      syncDrills();
      state.dirty = true;
      canvas.focus();
    });
    const note = document.createElement('p');
    note.className = 'small';
    note.textContent = title;
    drillList.append(button, note);
  }
  guideToggle.addEventListener('click', () => { setGuide(!state.guide); canvas.focus(); });
  document.getElementById('report-open').addEventListener('click', openReport);
  document.getElementById('report-save').addEventListener('click', saveReport);
  document.getElementById('report-cancel').addEventListener('click', () => reportBox.close());
  reportBox.addEventListener('close', () => { hold('report', false); canvas.focus(); });
  window.addEventListener('resize', () => { fitScope(); state.dirty = true; });
  // The scope area changes size without the window doing so when the panel folds or the area goes full screen.
  new ResizeObserver(() => {
    fitScope();
    if (scopeText.recheck) {
      scopeText.recheck = false;
      autoText();
    }
    state.dirty = true;
  }).observe(scopeArea);
  textSmaller.addEventListener('click', () => { stepText(-1); canvas.focus(); });
  textLarger.addEventListener('click', () => { stepText(1); canvas.focus(); });
  panelToggle.addEventListener('click', () => { setPanel(!consoleEl.classList.contains('folded')); canvas.focus(); });
  wireFullscreen();
  // On a phone a tap on the console's entry line opens the keyboard through the page's real input, as a tap on the
  // scope's own entry line does.
  document.getElementById('entry-area').addEventListener('click', (event) => {
    if (!desktop.matches && event.target !== fullscreenButton) openKeyboard();
  });
  canvas.addEventListener('pointerdown', (event) => {
    const box = canvas.getBoundingClientRect();
    const x = Math.min(Math.max(Math.floor(((event.clientX - box.left) * canvas.width) / box.width), 0), canvas.width - 1);
    const y = Math.min(Math.max(Math.floor(((event.clientY - box.top) * canvas.height) / box.height), 0), canvas.height - 1);
    // A touch on the entry line, or on the scope where it selects nothing, opens the phone's keyboard.
    const logged = state.demo.log().length;
    if (!(event.pointerType === 'touch' && y >= ENTRY_TOP)) state.demo.click(x, y);
    if (event.pointerType === 'touch' && (y >= ENTRY_TOP || state.demo.log().length === logged)) openKeyboard();
    state.dirty = true;
    event.preventDefault();
  });
  // The pointer over an aircraft marks it, as a dwell does on the real scope; off the canvas it marks none.
  const framePoint = (event) => {
    const box = canvas.getBoundingClientRect();
    return [Math.floor(((event.clientX - box.left) * canvas.width) / box.width), Math.floor(((event.clientY - box.top) * canvas.height) / box.height)];
  };
  canvas.addEventListener('pointermove', (event) => {
    if (event.pointerType === 'touch') return;
    state.demo.hover(...framePoint(event));
    state.dirty = true;
  });
  canvas.addEventListener('pointerleave', () => {
    state.demo.hover(-1, -1);
    state.dirty = true;
  });
  wireEntryInput();
  // The wheel and the trackpad never move the scope: no wheel handler is bound to it.
  document.addEventListener('keydown', (event) => {
    if (reportBox.open || introBox.open || dataBox.open || event.metaKey || event.altKey) return;
    // The phone's input takes its own keys, through the mirror below.
    if (event.target === entryInput) return;
    // The chords of the entry line: Ctrl+R puts the last line back (and the browser does not reload), Ctrl+Left and Ctrl+Right
    // move the cursor. Any other Ctrl key is the browser's.
    if (event.ctrlKey) {
      const usage = event.shiftKey ? null : ctrlOf(event.code);
      if (usage === null) return;
      state.demo.key(usage, 0, true);
      state.dirty = true;
      event.preventDefault();
      return;
    }
    // A focused key or summary takes Enter and Space itself.
    if (event.target.closest('button, summary') && (event.code === 'Enter' || event.code === 'Space')) return;
    // The backslash folds and unfolds the panel; no entry character and no view key is on it.
    if (event.code === 'Backslash' && !event.shiftKey) {
      setPanel(!consoleEl.classList.contains('folded'));
      event.preventDefault();
      return;
    }
    // G is for the guide only when nothing is typed: no entry word starts with it. ? is not an entry character.
    if (event.code === 'KeyG' && !event.shiftKey && state.demo.entryLength === 0) {
      setGuide(!state.guide);
      event.preventDefault();
      return;
    }
    if (event.key === '?') {
      openReport();
      event.preventDefault();
      return;
    }
    if (event.code === 'Enter') {
      state.demo.submit();
    } else {
      const key = hidOf(event.code, event.shiftKey);
      if (key === null) return;
      state.demo.key(key[0], key[1]);
    }
    state.dirty = true;
    event.preventDefault();
  });
  document.getElementById('save-log').addEventListener('click', () => {
    saveFile('openatca-demo-input.log', state.demo.log(), 'application/octet-stream');
  });
}

// The opening slides: the first visit, About, and Feedback (which opens the last). The flag is the only thing stored.
function slidesSeen() {
  try {
    return localStorage.getItem(INTRO_KEY) !== null;
  } catch {
    return false;
  }
}

function slidesRemember() {
  try {
    localStorage.setItem(INTRO_KEY, '1');
  } catch {
    // Storage is off: the slides show once for each page load.
  }
}

function wireIntro() {
  const deck = introBox.querySelector('.slides');
  const next = document.getElementById('intro-next');
  const back = document.getElementById('intro-back');
  const count = document.getElementById('intro-count');
  const slides = SLIDES.map(({title, text}, n) => {
    const slide = document.createElement('section');
    slide.className = 'slide';
    slide.id = `slide-${n + 1}`;
    const heading = document.createElement('h2');
    heading.id = `slide-title-${n + 1}`;
    heading.textContent = title;
    const body = document.createElement('p');
    body.textContent = text;
    slide.append(heading, body);
    deck.append(slide);
    return slide;
  });
  const controls = () => [document.getElementById('intro-skip'), back, next].filter((control) => !control.disabled);
  const intro = new Intro({
    seen: slidesSeen(),
    remember: slidesRemember,
    onChange: (open, index) => {
      slides.forEach((slide, n) => {
        slide.classList.toggle('current', n === index);
        slide.toggleAttribute('inert', n !== index);
        slide.setAttribute('aria-hidden', String(n !== index));
      });
      introBox.setAttribute('aria-labelledby', `slide-title-${index + 1}`);
      count.textContent = `${index + 1} of ${SLIDES.length}`;
      back.disabled = index === 0;
      next.textContent = intro.last ? 'Done' : 'Next';
      if (open) {
        hold('intro', true);
        const was = introBox.open;
        if (!was) introBox.showModal();
        // Next takes the focus on opening, and again if the key that had it has just gone dark.
        if (!was || !controls().includes(document.activeElement)) next.focus();
      } else {
        if (introBox.open) introBox.close();
        hold('intro', false);
        canvas.focus();
      }
    },
  });
  next.addEventListener('click', () => intro.next());
  back.addEventListener('click', () => intro.back());
  document.getElementById('intro-skip').addEventListener('click', () => intro.close());
  document.getElementById('about-open').addEventListener('click', () => intro.about());
  document.getElementById('feedback-open').addEventListener('click', () => intro.feedback());
  // Escape closes a modal dialog by itself; the close event brings the state into line.
  introBox.addEventListener('close', () => intro.close());
  introBox.addEventListener('keydown', (event) => {
    if (event.key !== 'Tab') return;
    const list = controls();
    const to = trapFocus(list.length, list.indexOf(document.activeElement), event.shiftKey);
    if (to >= 0) {
      list[to].focus();
      event.preventDefault();
    }
  });
  return intro;
}

function wireData() {
  document.getElementById('data-open').addEventListener('click', () => {
    hold('data', true);
    dataBox.showModal();
  });
  document.getElementById('data-close').addEventListener('click', () => dataBox.close());
  dataBox.addEventListener('close', () => { hold('data', false); canvas.focus(); });
}

// The scope area says what the page is doing until the first frame is drawn: how far the module has come, a
// line that it is slow after SLOW_MS, or what failed and what to do.
function showProgress(received, total) {
  startupLine.textContent = progressLine(received, total);
  startupBar.max = total > 0 ? total : 1;
  if (total > 0) startupBar.value = Math.min(received, total);
  else startupBar.removeAttribute('value');
}

function showFailure(error) {
  const {what, detail} = describeFailure(error);
  document.getElementById('startup-what').textContent = what;
  document.getElementById('startup-detail').textContent = detail;
  startup.hidden = false;
  startup.classList.add('failed');
  document.querySelector('.rail').setAttribute('inert', '');
  startupFail.hidden = false;
  startupLine.hidden = true;
  startupBar.hidden = true;
  startupSlow.hidden = true;
  document.getElementById('startup-plain').hidden = true;
  startup.removeAttribute('role');
  startupFail.setAttribute('role', 'alert');
}

function showReady() {
  startup.hidden = true;
  const rail = document.querySelector('.rail');
  rail.removeAttribute('inert');
  rail.removeAttribute('aria-busy');
}

// About and Feedback open the slides, which need no module; Feedback is how a failure is reported.
let intro = null;
function openHelp() {
  intro = wireIntro();
  for (const id of ['about-open', 'feedback-open']) document.getElementById(id).disabled = false;
}

const slowTimer = setTimeout(() => { startupSlow.hidden = false; }, SLOW_MS);
try {
  state.demo = await load('demo.wasm', {onProgress: showProgress, expectedBytes: WASM_BYTES});
  wire();
  wireData();
  openHelp();
  begin(0);
  document.getElementById('licence').textContent = state.demo.licence();
  setSpeed(1);
  fitScope();
  autoText();
  // The first frame is drawn now, not on the next animation frame, so the scope is never seen black once the module is in.
  state.demo.draw(context);
  syncEntry();
  show(state.demo.nowS);
  clearTimeout(slowTimer);
  showReady();
  canvas.focus({preventScroll: true});
  intro.start();
  requestAnimationFrame(frame);
} catch (error) {
  clearTimeout(slowTimer);
  showFailure(error);
  if (intro === null) {
    try {
      openHelp();
    } catch {
      // The slides are not available either; the failure text carries the address.
    }
  }
}

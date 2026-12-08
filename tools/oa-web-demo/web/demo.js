// The controller web demo page. It runs in this browser from static files: one module, no server, no
// network after the module has loaded, no storage.
import {DRILLS, buildReport, hidOf, load, recordedTime} from './api.js';

const SPEEDS = [0, 1, 2, 4];
const MAX_DRAW_HZ = 30;
const MAX_FRAME_MS = 250;

const canvas = document.getElementById('scope');
const context = canvas.getContext('2d', {alpha: false});
const clock = document.getElementById('clock');
const brief = document.getElementById('brief');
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
const FRAME_WIDTH = 1280;

const state = {demo: null, choice: 0, position: 0, code: 0, guide: false, resumeSpeed: 1, speed: 1, accumulatedMs: 0, lastTime: null, lastDraw: 0, dirty: true, ended: false};

function show(seconds) {
  const m = String(Math.floor(seconds / 60)).padStart(2, '0');
  const s = String(seconds % 60).padStart(2, '0');
  clock.textContent = `Recorded time 17 Nov 2026 21:${m}:${s}Z`;
}

// A choice and a position make the code the module takes: the choice in the low two bits, then 1 to 4 for LOW NW, LOW SE, HIGH NW, HIGH SE.
// Position 0 is the choice's own: LOW NW for free play, LOW SE for the conflict and level-off, HIGH NW for the handoff.
function begin(choice, position = 0) {
  const code = choice + position * 4;
  state.demo.start(code);
  state.choice = choice;
  state.position = position;
  state.code = code;
  for (const button of positions.children) button.setAttribute('aria-pressed', String(button.textContent === state.demo.position(code)));
  state.accumulatedMs = 0;
  state.ended = false;
  state.dirty = true;
  brief.textContent = `${state.demo.title(choice)}. ${state.demo.brief(choice)} You are working the ${state.demo.position(code)} position.`;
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
  add(alerts, alerts && alerts.text === 'live' ? 'Alert list: aircraft pairs in conflict, by callsign' : 'Alert list: pairs in conflict are named here. None now');
  add(first('entry'), GUIDE_WORDS.entry);
  // The full block nearest the middle of the scope, with its rows after it in the marks.
  const centre = (m) => Math.abs(m.x + m.w / 2 - FRAME_WIDTH / 2) + Math.abs(m.y + m.h / 2 - 380);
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
  if (reportBox.open) return;
  state.resumeSpeed = state.speed;
  setSpeed(0);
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

function wire() {
  for (let choice = 0; choice <= 3; choice += 1) {
    const button = document.createElement('button');
    button.dataset.choice = String(choice);
    button.textContent = state.demo.title(choice);
    button.addEventListener('click', () => { begin(choice); canvas.focus(); });
    choices.append(button);
  }
  POSITIONS.forEach((name, n) => {
    const button = document.createElement('button');
    button.textContent = name;
    button.addEventListener('click', () => { begin(state.choice, n + 1); canvas.focus(); });
    positions.append(button);
  });
  for (const speed of SPEEDS) {
    const button = document.createElement('button');
    button.dataset.speed = String(speed);
    button.textContent = speed === 0 ? 'Pause' : `${speed}x`;
    button.addEventListener('click', () => { setSpeed(speed); canvas.focus(); });
    speeds.append(button);
  }
  for (const [code, label, title] of DRILLS) {
    const button = document.createElement('button');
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
  reportBox.addEventListener('close', () => { setSpeed(state.resumeSpeed); canvas.focus(); });
  window.addEventListener('resize', () => { state.dirty = true; });
  canvas.addEventListener('pointerdown', (event) => {
    const box = canvas.getBoundingClientRect();
    const x = Math.min(Math.max(Math.floor(((event.clientX - box.left) * canvas.width) / box.width), 0), canvas.width - 1);
    const y = Math.min(Math.max(Math.floor(((event.clientY - box.top) * canvas.height) / box.height), 0), canvas.height - 1);
    state.demo.click(x, y);
    state.dirty = true;
    event.preventDefault();
  });
  // The wheel and the trackpad never move the scope: no wheel handler is bound to it.
  document.addEventListener('keydown', (event) => {
    if (reportBox.open || event.ctrlKey || event.metaKey || event.altKey) return;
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

try {
  state.demo = await load('demo.wasm');
  wire();
  begin(0);
  document.getElementById('licence').textContent = state.demo.licence();
  setSpeed(1);
  canvas.focus({preventScroll: true});
  requestAnimationFrame(frame);
} catch (error) {
  document.getElementById('error').textContent = `The demo did not start: ${error.message}`;
}

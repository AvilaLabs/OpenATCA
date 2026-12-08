// The controller web demo page. It runs in this browser from static files: one module, no server, no
// network after the module has loaded, no storage.
import {hidOf, load} from './api.js';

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

const state = {demo: null, choice: 0, position: 0, speed: 1, accumulatedMs: 0, lastTime: null, lastDraw: 0, dirty: true, ended: false};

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
  for (const button of positions.children) button.setAttribute('aria-pressed', String(button.textContent === state.demo.position(code)));
  state.accumulatedMs = 0;
  state.ended = false;
  state.dirty = true;
  brief.textContent = `${state.demo.title(choice)}. ${state.demo.brief(choice)} You are working the ${state.demo.position(code)} position.`;
  for (const button of choices.children) button.setAttribute('aria-pressed', String(Number(button.dataset.choice) === choice));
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
    if (event.ctrlKey || event.metaKey || event.altKey) return;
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
    const link = document.createElement('a');
    link.href = URL.createObjectURL(new Blob([state.demo.log()], {type: 'application/octet-stream'}));
    link.download = 'openatca-demo-input.log';
    link.click();
    URL.revokeObjectURL(link.href);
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

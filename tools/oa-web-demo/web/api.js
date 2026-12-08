// The page's view of the wasm module: scalar calls in, pixels and text read back out of its memory.
// Nothing here touches the network except one fetch of the module itself, at load.

const FRAME_WIDTH = 960;
const FRAME_HEIGHT = 960;

const decoder = new TextDecoder();

// USB HID usages of the characters an entry may hold, and of the view keys the engine takes.
export function hidOf(code, shift) {
  if (/^Key[A-Z]$/.test(code)) return [0x04 + code.charCodeAt(3) - 65, 0];
  if (/^Digit[1-9]$/.test(code) && !shift) return [0x1e + code.charCodeAt(5) - 49, 0];
  if (code === 'Digit0' && !shift) return [0x27, 0];
  if (code === 'Space') return [0x2c, 0];
  if (code === 'Minus') return shift ? [0x2d, 1] : [0x2d, 0];
  if (code === 'Equal' && !shift) return [0x2e, 0];
  if (code === 'Backspace') return [0x2a, 0];
  if (code === 'Home') return [0x4a, 0];
  const arrows = {ArrowRight: 0x4f, ArrowLeft: 0x50, ArrowDown: 0x51, ArrowUp: 0x52};
  return code in arrows ? [arrows[code], 0] : null;
}

// The key code of a character an entry may hold, or null: letters, digits, space and the underscore.
export function codeOfChar(ch) {
  if (/^[A-Za-z]$/.test(ch)) return [`Key${ch.toUpperCase()}`, false];
  if (/^[0-9]$/.test(ch)) return [`Digit${ch}`, false];
  if (ch === ' ') return ['Space', false];
  if (ch === '_') return ['Minus', true];
  return null;
}

export class EntryMirror {
  // `press(usage, shift)` and `submit()` are the engine's own calls.
  constructor({press, submit}) {
    this.press = press;
    this.submit = submit;
    this.text = '';
  }

  // The input's value changed: Backspace for each character taken off its end, then a key for each one added.
  // A character the entry line has no key for is dropped. Returns the text the engine now holds.
  sync(value) {
    let common = 0;
    while (common < this.text.length && common < value.length && this.text[common] === value[common].toUpperCase()) common += 1;
    for (let n = this.text.length; n > common; n -= 1) this.press(...hidOf('Backspace', false));
    this.text = this.text.slice(0, common);
    for (const ch of value.slice(common)) {
      const code = codeOfChar(ch);
      if (code === null) continue;
      this.press(...hidOf(code[0], code[1]));
      this.text += ch.toUpperCase();
    }
    return this.text;
  }

  enter() {
    this.submit();
    this.text = '';
  }

  // The engine's line was emptied or typed into by something else: take it as it is, empty it through the keys.
  reset(engineLength) {
    for (let n = 0; n < engineLength; n += 1) this.press(...hidOf('Backspace', false));
    this.text = '';
  }
}

// The SHA-256 of bytes as hex, or 'unavailable' where the browser offers no digest (a page not served securely).
async function sha256Hex(bytes) {
  try {
    const digest = await crypto.subtle.digest('SHA-256', bytes);
    return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('');
  } catch {
    return 'unavailable';
  }
}

export async function load(url = 'demo.wasm') {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`the module did not load: ${response.status}`);
  const module = await response.arrayBuffer();
  const {instance} = await WebAssembly.instantiate(module, {});
  return new Demo(instance.exports, await sha256Hex(module));
}

export class Demo {
  // `build` is the SHA-256 of the module that runs, which is what a saved report must be replayed on.
  constructor(exports, build = 'unknown') {
    this.x = exports;
    this.build = build;
  }

  get memoryBytes() {
    return this.x.memory.buffer.byteLength;
  }

  bytes(packed) {
    const value = BigInt.asUintN(64, packed);
    const offset = Number(value >> 32n);
    const length = Number(value & 0xffffffffn);
    return length === 0 ? new Uint8Array(0) : new Uint8Array(this.x.memory.buffer, offset, length);
  }

  text(packed) {
    return decoder.decode(this.bytes(packed));
  }

  ok(status, what) {
    if (status < 0) throw new Error(`${what} refused with status ${status}`);
    return status;
  }

  start(choice) {
    this.ok(this.x.ws_start(choice), 'start');
  }

  // One second of session time; true when the choice has ended.
  step() {
    return this.ok(this.x.ws_step(), 'step') === 1;
  }

  key(usage, shift) {
    this.ok(this.x.ws_key(usage, shift), 'key');
  }

  submit() {
    this.ok(this.x.ws_submit(), 'submit');
  }

  click(x, y) {
    this.ok(this.x.ws_click(x, y), 'click');
  }

  // The pointer is over a pixel of the frame, or off it (-1, -1). Nothing is logged.
  hover(x, y) {
    this.ok(this.x.ws_hover(x, y), 'hover');
  }

  // Switches a failure drill on or off; it is logged as an entry, so a log replays it.
  drill(kind, on) {
    this.ok(this.x.ws_drill(kind, on ? 1 : 0), 'drill');
  }

  // The drills switched on, one bit each: bit 0 the feed, bit 1 the tracker, bit 2 conflict alert.
  get drills() {
    return this.x.ws_drills();
  }

  // Characters typed in the entry line and not yet entered.
  get entryLength() {
    return this.x.ws_entry_len();
  }

  // Where each part of the last frame drawn is, in pixels of the 960 by 960 frame.
  guide() {
    return parseGuide(this.text(this.x.ws_guide()));
  }

  // Draws the scope in the module: the RGBA pixels, in the module's memory.
  render() {
    const pixels = this.bytes(this.x.ws_render());
    if (pixels.length !== FRAME_WIDTH * FRAME_HEIGHT * 4) throw new Error('no frame');
    return pixels;
  }

  // Puts rendered pixels on a 2D context.
  paint(context, pixels) {
    context.putImageData(new ImageData(new Uint8ClampedArray(pixels.buffer, pixels.byteOffset, pixels.length), FRAME_WIDTH, FRAME_HEIGHT), 0, 0);
  }

  // Draws the scope into a 2D context.
  draw(context) {
    this.paint(context, this.render());
  }

  get nowS() {
    return this.x.ws_now_s();
  }

  get endS() {
    return this.x.ws_end_s();
  }

  licence() {
    return this.text(this.x.ws_licence());
  }

  title(choice) {
    return this.text(this.x.ws_text(0, choice));
  }

  position(choice) {
    return this.text(this.x.ws_text(2, choice));
  }

  brief(choice) {
    return this.text(this.x.ws_text(1, choice));
  }

  // The running session's input log, encoded; a copy.
  log() {
    return this.bytes(this.x.ws_log()).slice();
  }

  referenceLog(choice) {
    return this.bytes(this.x.ws_reference_log(choice)).slice();
  }

  // Replays an encoded log on a fresh engine; the frame digests as hex, 64 characters each.
  replay(choice, intervalMs, log) {
    this.x.ws_replay_reset();
    for (const byte of log) this.ok(this.x.ws_replay_byte(byte), 'replay byte');
    const count = this.ok(this.x.ws_replay_run(choice, intervalMs), 'replay');
    const digests = [];
    for (let i = 0; i < count; i += 1) {
      let hex = '';
      for (let w = 0; w < 4; w += 1) {
        hex += BigInt.asUintN(64, this.x.ws_digest_word(i, w)).toString(16).padStart(16, '0');
      }
      digests.push(hex);
    }
    return digests;
  }
}

// The entries of an encoded input log: [[atMs, text], ...], and its end time in ms.
export function decodeLog(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  const entries = [];
  const endMs = Number(view.getBigUint64(8, true));
  const count = view.getUint32(16, true);
  let at = 20;
  for (let i = 0; i < count; i += 1) {
    const atMs = Number(view.getBigUint64(at, true));
    const length = view.getUint16(at + 9, true);
    entries.push([atMs, decoder.decode(bytes.subarray(at + 11, at + 11 + length))]);
    at += 11 + length;
  }
  return {entries, endMs};
}

// The failure drills of the page: the module's code, the button's words and what it does.
export const DRILLS = [
  [1, 'Surveillance feed lost', 'No position reports reach the tracker. The scope shows the feed and frozen-picture notices.'],
  [2, 'Tracker restart', 'Raw positions only. Recorded reports arrive about every 7 s and raw positions older than 3 s are not drawn, so most aircraft drop out. The tracks return about 10 s after you end it.'],
  [3, 'Conflict alert unavailable', 'The conflict alert reports itself unavailable. No pairs are listed or tagged until you end it.'],
];

// The marks of the guide, from the module's lines `kind x y w h ax ay text`.
export function parseGuide(text) {
  const marks = [];
  for (const line of text.split('\n')) {
    const [kind, x, y, w, h, ax, ay, ...rest] = line.split(' ');
    if (!kind || [x, y, w, h, ax, ay].some((n) => !Number.isInteger(Number(n)))) continue;
    marks.push({kind, x: +x, y: +y, w: +w, h: +h, ax: +ax, ay: +ay, text: rest.join(' ')});
  }
  return marks;
}

const SESSION_START_UTC_S = Date.UTC(2026, 10, 17, 21, 0, 0) / 1000;

// The recorded time of a second of the session, as ISO 8601 UTC.
// What starting a choice does to the page: a scenario (choice above 0) starts at 1x, whatever speed the last one
// ended at, and says in the panel, not on the scope, when it is worked from another position than the page had.
export function scenarioStart({choice, position, was, now}) {
  const scenario = choice > 0;
  const moved = scenario && position === 0 && now !== was;
  return {
    speed: scenario ? 1 : null,
    note: moved ? `Position changed from ${was} to ${now}: the aircraft of this scenario are worked from ${now}.` : '',
  };
}

export function recordedTime(seconds) {
  return new Date((SESSION_START_UTC_S + seconds) * 1000).toISOString().replace('.000Z', 'Z');
}

// A problem report: one JSON text holding the note, the build, what was running, the recorded time and the encoded
// input log as hex, which replays to the same frames.
export function buildReport({note, build, code, title, position, seconds, log}) {
  return JSON.stringify({
    format: 'openatca-demo-report-1',
    build: {module_sha256: build},
    scenario: {code, title, position},
    recorded: {utc: recordedTime(seconds), seconds},
    log_hex: Array.from(log, (b) => b.toString(16).padStart(2, '0')).join(''),
    note,
  }, null, 1);
}

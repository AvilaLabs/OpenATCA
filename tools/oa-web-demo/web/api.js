// The page's view of the wasm module: scalar calls in, pixels and text read back out of its memory.
// Nothing here touches the network except one fetch of the module itself, at load.

const FRAME_WIDTH = 1280;
const FRAME_HEIGHT = 720;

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

export async function load(url = 'demo.wasm') {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`the module did not load: ${response.status}`);
  const {instance} = await WebAssembly.instantiate(await response.arrayBuffer(), {});
  return new Demo(instance.exports);
}

export class Demo {
  constructor(exports) {
    this.x = exports;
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

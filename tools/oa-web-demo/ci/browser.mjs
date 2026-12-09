// A headless Chrome driven over its DevTools protocol, with nothing but Node's own modules, and a static
// server for a built site that a test can make misbehave. CI-only helpers; they ship nothing.
import {spawn} from 'node:child_process';
import {existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync} from 'node:fs';
import http from 'node:http';
import {homedir, tmpdir} from 'node:os';
import path from 'node:path';

const TYPES = {'.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.wasm': 'application/wasm', '.woff2': 'font/woff2', '.json': 'application/json', '.txt': 'text/plain'};

// The browser of this machine: CHROME, a Chrome or Chromium on the path, or one of Playwright's own downloads.
export function findChrome() {
  const candidates = [process.env.CHROME];
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    for (const name of ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser']) candidates.push(path.join(dir, name));
  }
  const cache = path.join(homedir(), '.cache/ms-playwright');
  if (existsSync(cache)) {
    for (const entry of readdirSync(cache).sort()) {
      if (entry.startsWith('chromium-')) candidates.push(path.join(cache, entry, 'chrome-linux64/chrome'));
    }
  }
  return candidates.find((file) => file && existsSync(file)) || null;
}

// `site` is a built site directory. `overrides` maps a request path to `(request, response) => void` for the
// files a test wants to break or slow down; everything else is served as a file.
export function serve(site, overrides = {}) {
  const server = http.createServer((request, response) => {
    const url = new URL(request.url, 'http://localhost');
    const handler = overrides[url.pathname];
    if (handler) {
      handler(request, response);
      return;
    }
    const file = path.join(site, url.pathname === '/' ? 'index.html' : decodeURIComponent(url.pathname));
    if (!file.startsWith(site) || !existsSync(file) || !statSync(file).isFile()) {
      response.writeHead(404, {'content-type': 'text/plain'}).end('not found');
      return;
    }
    response.writeHead(200, {'content-type': TYPES[path.extname(file)] || 'application/octet-stream'}).end(readFileSync(file));
  });
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve({
    server,
    origin: `http://127.0.0.1:${server.address().port}`,
    close: () => new Promise((done) => { server.closeAllConnections(); server.close(done); }),
  })));
}

export async function launch(binary = findChrome()) {
  const profile = mkdtempSync(path.join(tmpdir(), 'oa-chrome-'));
  const child = spawn(binary, ['--headless=new', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage', '--no-first-run',
    '--disable-extensions', '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank'], {stdio: ['ignore', 'ignore', 'pipe']});
  const endpoint = await new Promise((resolve, reject) => {
    let seen = '';
    child.stderr.on('data', (chunk) => {
      seen += chunk;
      const found = /DevTools listening on (ws:\/\/\S+)/.exec(seen);
      if (found) resolve(found[1]);
    });
    child.on('exit', () => reject(new Error(`the browser exited: ${seen.slice(-300)}`)));
  });
  const socket = new WebSocket(endpoint);
  await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
  let next = 0;
  const waiting = new Map();
  socket.onmessage = ({data}) => {
    const message = JSON.parse(data);
    if (message.id !== undefined && waiting.has(message.id)) {
      const {resolve, reject} = waiting.get(message.id);
      waiting.delete(message.id);
      if (message.error) reject(new Error(`${message.error.message}`));
      else resolve(message.result);
    }
  };
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    next += 1;
    waiting.set(next, {resolve, reject});
    socket.send(JSON.stringify({id: next, method, params, ...(sessionId ? {sessionId} : {})}));
  });
  return {
    async page() {
      const {targetId} = await send('Target.createTarget', {url: 'about:blank'});
      const {sessionId} = await send('Target.attachToTarget', {targetId, flatten: true});
      const call = (method, params) => send(method, params, sessionId);
      await call('Page.enable');
      await call('Runtime.enable');
      await call('Emulation.setDeviceMetricsOverride', {width: 1366, height: 768, deviceScaleFactor: 1, mobile: false});
      const page = {
        call,
        async goto(url) {
          await call('Page.navigate', {url});
        },
        async eval(expression) {
          const {result, exceptionDetails} = await call('Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true});
          if (exceptionDetails) throw new Error(`in the page: ${exceptionDetails.text} ${result && result.description}`);
          return result.value;
        },
        // Polls an expression until it is truthy; the failure says what was waited for and the last value.
        async waitFor(expression, what, ms = 15000) {
          const end = Date.now() + ms;
          let last;
          while (Date.now() < end) {
            try {
              last = await page.eval(expression);
            } catch (error) {
              last = String(error);
            }
            if (last) return last;
            await new Promise((done) => setTimeout(done, 50));
          }
          throw new Error(`timed out waiting for ${what}; last value ${JSON.stringify(last)}`);
        },
        async screenshot(file) {
          const {data} = await call('Page.captureScreenshot', {format: 'png'});
          const {writeFileSync} = await import('node:fs');
          writeFileSync(file, Buffer.from(data, 'base64'));
        },
        async close() {
          await send('Target.closeTarget', {targetId});
        },
      };
      return page;
    },
    async close() {
      socket.close();
      child.kill();
      await new Promise((done) => (child.exitCode === null ? child.once('exit', done) : done()));
      rmSync(profile, {recursive: true, force: true, maxRetries: 10, retryDelay: 200});
    },
  };
}

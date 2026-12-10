// Loads the web client's pages in headless Chromium and records every request each page makes:
// when it starts and ends, its bytes raw, gzipped and brotli-compressed, and the rows it carries.
//   SERVER    the server's address, serving the web client at /ui/, e.g. http://127.0.0.1:7878
//   KEY       a key the server accepts
//   PROJECT   OWNER/REPO
//   ITEM      an item id for the item panel
//   WORD      a word to search for
//   SLOW      1 to throttle the browser to 1 Mbit/s each way with 200 ms added to each request
// Prints one JSON object per case on stdout.
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { brotliCompressSync, gzipSync } from 'node:zlib';

const { SERVER, KEY, PROJECT, ITEM, WORD } = process.env;
const SLOW = process.env.SLOW === '1';
const PORT = 9300 + Math.floor(Math.random() * 500);
const QUIET_MS = SLOW ? 4000 : 1500;

const profile = mkdtempSync(join(tmpdir(), 'web-pages-'));
const chrome = spawn('chromium', [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', 'about:blank',
], { stdio: 'ignore' });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function target() {
  for (let i = 0; i < 100; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
      const page = list.find((t) => t.type === 'page');
      if (page) return page.webSocketDebuggerUrl;
    } catch {
      // Not up yet.
    }
    await sleep(100);
  }
  throw new Error('chromium did not start');
}

const ws = new WebSocket(await target());
await new Promise((r) => ws.addEventListener('open', r));
let seq = 0;
const waiting = new Map();
const handlers = [];
ws.addEventListener('message', (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id && waiting.has(msg.id)) {
    const { resolve, reject } = waiting.get(msg.id);
    waiting.delete(msg.id);
    if (msg.error) reject(new Error(JSON.stringify(msg.error)));
    else resolve(msg.result);
  } else if (msg.method) {
    for (const h of handlers) h(msg);
  }
});
const send = (method, params = {}) =>
  new Promise((resolve, reject) => {
    const id = ++seq;
    waiting.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, method, params }));
  });

let reqs = new Map();
let t0 = 0;
let lastActivity = 0;
handlers.push((m) => {
  const p = m.params;
  if (m.method === 'Network.requestWillBeSent') {
    if (p.request.url.startsWith('data:')) return;
    reqs.set(p.requestId, { url: p.request.url, start: p.timestamp, bytes: 0, done: false, type: p.type });
    lastActivity = Date.now();
  } else if (m.method === 'Network.responseReceived') {
    const r = reqs.get(p.requestId);
    if (r) {
      r.status = p.response.status;
      r.headersAt = p.timestamp;
      r.encoding = p.response.headers['content-encoding'] ?? p.response.headers['Content-Encoding'] ?? '';
    }
  } else if (m.method === 'Network.dataReceived') {
    const r = reqs.get(p.requestId);
    if (r) r.bytes += p.dataLength;
  } else if (m.method === 'Network.loadingFinished') {
    const r = reqs.get(p.requestId);
    if (r) {
      r.end = p.timestamp;
      r.wire = p.encodedDataLength;
      r.done = true;
      lastActivity = Date.now();
    }
  } else if (m.method === 'Network.loadingFailed') {
    const r = reqs.get(p.requestId);
    if (r) {
      r.end = p.timestamp;
      r.failed = p.errorText;
      r.done = true;
      lastActivity = Date.now();
    }
  }
});

const streaming = (r) => r.url.includes('/changes');

async function settle() {
  const began = Date.now();
  for (;;) {
    await sleep(100);
    const open = [...reqs.values()].filter((r) => !r.done && !streaming(r));
    if (!open.length && Date.now() - lastActivity > QUIET_MS) return;
    if (Date.now() - began > 180_000) return;
  }
}

/** The rows a JSON answer carries: an array's length, or the lengths of an object's arrays. */
function rows(body) {
  try {
    const v = JSON.parse(body);
    if (Array.isArray(v)) return v.length;
    const parts = {};
    for (const [k, x] of Object.entries(v ?? {})) {
      if (Array.isArray(x)) parts[k] = x.length;
      else if (x && typeof x === 'object') {
        for (const [k2, y] of Object.entries(x)) if (Array.isArray(y)) parts[`${k}.${k2}`] = y.length;
      }
    }
    return parts;
  } catch {
    return null;
  }
}

async function report(name) {
  const out = [];
  for (const [id, r] of reqs) {
    if (streaming(r)) {
      out.push({ path: '/changes (stream)', startMs: Math.round((r.start - t0) * 1000) });
      continue;
    }
    const u = new URL(r.url);
    let raw = null;
    let gz = null;
    let br = null;
    let n = null;
    if (!r.failed && r.status && r.status !== 304) {
      try {
        const b = await send('Network.getResponseBody', { requestId: id });
        const buf = b.base64Encoded ? Buffer.from(b.body, 'base64') : Buffer.from(b.body);
        raw = buf.length;
        gz = gzipSync(buf, { level: 6 }).length;
        br = brotliCompressSync(buf).length;
        if (!u.pathname.startsWith('/ui/')) n = rows(buf.toString());
      } catch {
        // Body evicted: keep the wire count.
      }
    }
    out.push({
      path: decodeURIComponent(u.pathname + u.search),
      status: r.status ?? r.failed,
      startMs: Math.round((r.start - t0) * 1000),
      endMs: r.end ? Math.round((r.end - t0) * 1000) : null,
      wire: r.wire ?? null,
      raw,
      gzip: gz,
      brotli: br,
      encoding: r.encoding,
      rows: n,
    });
  }
  out.sort((a, b) => a.startMs - b.startMs);
  const finished = out.filter((r) => r.endMs != null);
  const total = (k) => finished.reduce((a, r) => a + (r[k] ?? 0), 0);
  console.log(JSON.stringify({
    case: name,
    slow: SLOW,
    requests: finished.length,
    lastEndMs: Math.max(0, ...finished.map((r) => r.endMs)),
    raw: total('raw'),
    gzip: total('gzip'),
    brotli: total('brotli'),
    wire: total('wire'),
    each: out,
  }));
}

function begin() {
  reqs = new Map();
  t0 = 0;
}

async function stamp() {
  const { result } = await send('Runtime.evaluate', { expression: 'performance.timeOrigin', returnByValue: true });
  return result.value;
}

/** A cold load of `path`: a new document with nothing cached. */
async function cold(name, path) {
  await send('Page.navigate', { url: 'about:blank' });
  await sleep(300);
  begin();
  const first = new Promise((r) => {
    const h = (m) => {
      if (m.method === 'Network.requestWillBeSent' && !m.params.request.url.startsWith('data:')) {
        t0 = m.params.timestamp;
        handlers.splice(handlers.indexOf(h), 1);
        r();
      }
    };
    handlers.push(h);
  });
  await send('Page.navigate', { url: `${SERVER}${path}` });
  await first;
  await settle();
  await report(name);
}

/** A move inside the loaded page to `path`, the way a click on a link makes it. */
async function within(name, path) {
  begin();
  await send('Runtime.evaluate', {
    expression: `history.pushState(null, '', ${JSON.stringify(path)}); dispatchEvent(new PopStateEvent('popstate')); 0`,
  });
  await settle();
  const starts = [...reqs.values()].map((r) => r.start);
  t0 = starts.length ? Math.min(...starts) : 0;
  await report(name);
}

await send('Network.enable', { maxTotalBufferSize: 200_000_000, maxResourceBufferSize: 50_000_000 });
await send('Page.enable');
await send('Runtime.enable');
await send('Page.navigate', { url: `${SERVER}/ui/` });
await sleep(1500);
await send('Runtime.evaluate', { expression: `localStorage.setItem('docket.key', ${JSON.stringify(KEY)})` });
if (SLOW) {
  await send('Network.emulateNetworkConditions', {
    offline: false, latency: 200, downloadThroughput: 125_000, uploadThroughput: 125_000,
  });
}

const base = `/ui/${PROJECT}`;
await send('Network.setCacheDisabled', { cacheDisabled: true });
await cold('cold overview', base);
await cold('cold work', `${base}/work`);
await cold('cold plans', `${base}/plans`);
await cold('cold item panel', `${base}?i=${ITEM}`);
await cold('cold search', `${base}/work?q=${encodeURIComponent(WORD)}`);
await send('Network.setCacheDisabled', { cacheDisabled: false });
await cold('warm overview', base);
await within('to work', `${base}/work`);
await within('to plans', `${base}/plans`);
await within('to overview', base);
await within('open item panel', `${base}?i=${ITEM}`);
await within('to search', `${base}/work?q=${encodeURIComponent(WORD)}`);

ws.close();
chrome.kill();
await sleep(300);
rmSync(profile, { recursive: true, force: true });
process.exit(0);

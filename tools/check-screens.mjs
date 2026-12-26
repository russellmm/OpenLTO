// Opens every screen of OpenLTO's window, and its large dialogs, at several window sizes, and says which ones show nothing or
// don't fit. It uses Edge without a window (Chrome on Linux), and a new data folder with a virtual tape:
//   cargo build --release -p openlto-service --example window-server && node tools/check-screens.mjs
import fs from 'node:fs'; import os from 'node:os'; import path from 'node:path'; import { spawn } from 'node:child_process'; import { fileURLToPath } from 'node:url';
const here = path.dirname(path.dirname(fileURLToPath(import.meta.url))), sleep = ms => new Promise(r => setTimeout(r, ms)), port = 20000 + process.pid % 9000, dbg = port + 10000;
const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'openlto-screens-')), files = path.join(temp, 'files', 'sub');
fs.mkdirSync(files, { recursive: true }); for (let i = 0; i < 40; i++) fs.writeFileSync(path.join(files, `file ${i}.txt`), 'x'.repeat(i * 100));
// A tape with a history, so that all lists have something in them.
const data = path.join(temp, 'data'); fs.mkdirSync(data);
const point = (when, kind, wrote) => ({ when, kind, name: 'Things', wrote, read: wrote, twice: .003, write_retries: 0, read_retries: 0, read_again: 0, corrections: 120, failed: 0, hottest: 40, loads: 3, life_written: 1e12, life_read: 1e12, whole: kind === 'test', sure: true });
fs.writeFileSync(path.join(data, 'health.json'), JSON.stringify({ PRETEND01: [point(1.79e9, 'test', 5e10), point(1.7905e9, 'backup', 6e9)] }));
const server = spawn(path.join(here, `target/release/examples/window-server${process.platform === 'win32' ? '.exe' : ''}`), [String(port), data, path.join(temp, 'tape')], { stdio: 'ignore', env: { ...process.env, PRETEND_SPEED: '25' } });
const edge = spawn(process.platform === 'win32' ? 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe' : 'google-chrome', ['--headless=new', `--remote-debugging-port=${dbg}`, `--user-data-dir=${path.join(temp, 'edge')}`, '--no-first-run', '--disable-gpu', '--disable-renderer-backgrounding', '--disable-backgrounding-occluded-windows', '--disable-background-timer-throttling', 'about:blank'], { stdio: 'ignore' });
let bad = 0;
try {
  let t; for (let i = 0; i < 80 && !t; i++) { try { t = (await (await fetch(`http://127.0.0.1:${dbg}/json`)).json()).find(x => x.type === 'page'); } catch {} if (!t) await sleep(200); }
  const ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise(r => ws.onopen = r);
  let n = 0; const waiting = new Map(), errors = []; ws.onmessage = e => { const m = JSON.parse(e.data); if (m.id) { waiting.get(m.id)?.(m.result ?? m.error); waiting.delete(m.id); } else if (m.method === 'Runtime.exceptionThrown') errors.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text); };
  const ask = (method, params = {}) => new Promise(r => { waiting.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  const js = async code => { const r = await ask('Runtime.evaluate', { expression: `(async()=>{const pause=ms=>new Promise(r=>setTimeout(r,ms));${code}})()`, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? JSON.stringify(r)); return r.result.value; };
  await ask('Runtime.enable'); await ask('Page.enable'); await ask('Page.navigate', { url: `http://127.0.0.1:${port}/` }); await sleep(2000);
  await js(`await call('prepare_tape', { tape: 'PRETEND01', typed: 'PRETEND01', name: 'Things' }); await call('backup', { name: 'Things', wanted: { include: [${JSON.stringify(path.join(temp, 'files'))}] }, tape: 'PRETEND01', check: true }); for (let i = 0; i < 100 && await call('job', {}); i++) await pause(200); location.reload()`).catch(() => {});
  await sleep(2500);
  const screens = await js(`return $$('nav [data-go], nav button').map(b => b.dataset.go || b.dataset.key).filter(Boolean)`);
  const look = `const box = e => { const r = e?.getBoundingClientRect(); return r ? [Math.round(r.width), Math.round(r.height)] : [0, 0]; };`;
  const say = (what, w, why) => { bad++; console.log(`${what} at ${w}: ${why}`); };
  console.log('Screens:', screens.join(', '));
  if (screens.length < 10) say('The menu', '', 'there should be 10 screens');
  for (const [w, h] of [[560, 700], [900, 700], [1100, 760], [1280, 860], [1281, 860], [1500, 1000], [1920, 1080]]) {
    await ask('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: 1, mobile: false });
    for (const s of screens) {
      const r = await js(`go('${s}'); await pause(200); ${look} const p = $('#main > *') || $('main > *'); return { page: box(p), text: (p?.innerText || '').trim().length, over: document.documentElement.scrollWidth - innerWidth }`);
      if (r.page[0] < 200 || r.page[1] < 80 || r.text < 20) say(s, w, `nothing to see: ${JSON.stringify(r)}`); else if (r.over > 1) say(s, w, `${r.over} pixels too wide`);
    }
    for (const [id, text, over] of await js(`return HELP.map(t => { HELP_CLICKS.help(t.id); const a = $('article'); return [t.id, a.innerText.length, Math.max(document.documentElement.scrollWidth - innerWidth, $('#main').scrollWidth - $('#main').clientWidth)]; })`)) {
      if (text < 300) say(`help about ${id}`, w, 'nothing to read'); else if (over > 1) say(`help about ${id}`, w, `${over} pixels too wide`);
    }
    for (const [name, code] of [['history of a tape', `healthDialog('PRETEND01')`], ['wide dialog', `dialog(html\`<h2>Test</h2><p>Some text in here</p>\`, true)`], ['small dialog', `dialog(html\`<h2>Test</h2><p>Some text in here</p>\`)`]]) {
      const r = await js(`${code}; await pause(150); ${look} const d = $('#dialog'), b = box(d), t = d.innerText.length; d.close(); return { b, t, over: b[0] - innerWidth }`);
      if (r.b[0] < 200 || r.b[1] < 60 || r.t < 10) say(name, w, `it's open, but there's nothing to see: ${JSON.stringify(r)}`); else if (r.over > 0) say(name, w, 'wider than the window');
    }
  }
  if (errors.length) { bad++; console.log(errors.join('\n')); }
  // Its own way out also ends the processes it started.
  await Promise.race([ask('Browser.close'), sleep(2000)]);
} finally { server.kill(); edge.kill(); await sleep(500); try { fs.rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }); } catch {} }
console.log(bad ? `${bad} problems` : 'Every screen and dialog shows up at every size'); process.exit(bad ? 1 : 0);

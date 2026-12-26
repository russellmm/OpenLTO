import fs from 'node:fs'; import { spawn, execFileSync } from 'node:child_process';
const edge = 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', root = 'F:/Claude/OpenLTO/target/demo';
export const sleep = ms => new Promise(r => setTimeout(r, ms));
export async function open({ data, tape, port = 8796, w = 1280, h = 800, dsf = 2, speed = '1', hub }) {
  const server = spawn('F:/Claude/OpenLTO/target/release/examples/window-server.exe', [port, data, tape], { stdio: ['ignore', 'ignore', 'inherit'], env: { ...process.env, PRETEND_SPEED: speed, ...hub ? { PRETEND_HUB: hub } : {} } });
  const dbg = 9400 + port % 100, profile = `${root}/edge-${port}-${Date.now()}`;
  const b = spawn(edge, ['--headless=new', `--remote-debugging-port=${dbg}`, `--user-data-dir=${profile}`, '--no-first-run', '--hide-scrollbars', '--disable-gpu', '--disable-renderer-backgrounding', '--disable-backgrounding-occluded-windows', '--disable-background-timer-throttling', '--force-prefers-color-scheme=dark', 'about:blank'], { stdio: 'ignore' });
  let t; for (let i = 0; i < 80 && !t; i++) { try { t = (await (await fetch(`http://127.0.0.1:${dbg}/json`)).json()).find(x => x.type === 'page'); } catch {} if (!t) await sleep(200); }
  const ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise(r => ws.onopen = r);
  let n = 0; const wait = new Map(), on = {};
  ws.onmessage = e => { const m = JSON.parse(e.data); if (m.id) { wait.get(m.id)?.(m.result ?? m.error); wait.delete(m.id); } else on[m.method]?.(m.params); };
  const ask = (method, params = {}) => new Promise(r => { wait.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  const js = async code => { const r = await ask('Runtime.evaluate', { expression: `(async()=>{const pause=ms=>new Promise(r=>setTimeout(r,ms));${code}})()`, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails.exception?.description ?? r)); return r.result.value; };
  await ask('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: dsf, mobile: false });
  await ask('Page.enable'); await ask('Page.navigate', { url: `http://127.0.0.1:${port}/` }); await sleep(1500);
  // Only made-up drives in the pictures, and none of this computer's.
  await js(`const pause2 = ms => new Promise(r => setTimeout(r, ms)), real = call; call = async (n, a) => { if (n === 'folder' && (!a || !a.path)) return { entries: [{ name: 'Alex (your files)', path: 'C:\\\\Users\\\\Alex', file: false, size: 0, start: 'home' }, { name: 'C: (Windows)', path: 'C:\\\\', file: false, size: 0, start: 'drive' }, { name: 'M: (Media)', path: 'M:\\\\', file: false, size: 0, start: 'drive' }], more: 0 }; let r; for (let i = 0; ; i++) try { r = await real(n, a); break; } catch (e) { if (!(e instanceof TypeError) || i > 5) throw e; await pause2(150); } if (n === 'drive' && r?.model) r.card = 41; if (n === 'data_state') { r.folder = 'D:\\\\OpenLTO'; r.usual = 'C:\\\\Users\\\\Alex\\\\AppData\\\\Local\\\\OpenLTO'; r.free = 1.42e12; } return r; }; folders.clear(); document.head.append(Object.assign(document.createElement('style'), { textContent: '.scroll:focus-visible{outline:none}' })); await pause(300)`);
  const take = (...a) => all.take_(...a), all = { ask, js, on, shot: async (file, o = {}) => { for (let n = 0; n < 8; n++) { await take(file, o); if (o.format === 'jpeg' || !execFileSync('python', [root + '/tools/tiled.py', file]).toString().includes('tiled')) return; await sleep(700); } throw new Error('always tiled: ' + file); }, take_: async (file, o = {}) => { let r; for (let i = 0; i < 6 && !r?.data; i++) { if (i) { console.log('again', file); await ask('Page.bringToFront'); } r = await Promise.race([ask('Page.captureScreenshot', { format: 'png', ...o }), sleep(5000)]); if (i && r?.data) { await sleep(600); r = await ask('Page.captureScreenshot', { format: 'png', ...o }); await sleep(300); r = await ask('Page.captureScreenshot', { format: 'png', ...o }); } } if (o.format !== 'jpeg') for (let i = 0; i < 2; i++) { await sleep(250); const again = await Promise.race([ask('Page.captureScreenshot', { format: 'png', ...o }), sleep(5000)]); if (again?.data) r = again; } fs.writeFileSync(file, Buffer.from(r.data, 'base64')); }, close: async () => { await ask('Browser.close').catch(() => 0); server.kill(); b.kill(); } };
  return all;
}
// Moves everything in a copy of the made-up data to a few minutes ago, so that the pictures say "Today" on any day.
export function lately(folder) {
  const all = ['jobs', 'activity', 'tapes', 'health'].map(n => [`${folder}/${n}.json`]).map(([f]) => [f, JSON.parse(fs.readFileSync(f, 'utf8'))]);
  const later = Math.round(Date.now() / 1000) - 480 - Math.max(...all.find(([f]) => f.endsWith('activity.json'))[1].map(a => a.ended || a.started));
  const move = v => { if (v && typeof v === 'object') for (const k of Object.keys(v)) if (typeof v[k] === 'number' && ['started', 'ended', 'made', 'written', 'when', 'since'].includes(k) && v[k] > 1e9) v[k] += later; else move(v[k]); };
  for (const [f, v] of all) { move(v); fs.writeFileSync(f, JSON.stringify(v, null, 1)); }
}

// Runs JavaScript in OpenLTO's real window on Windows and takes a picture of it (- for none):
//   node tools/window-devtools.mjs 9333 picture.png "return document.title"
// Start the window first with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333 and OPENLTO_DATA set to a test folder.
import fs from 'node:fs';
const [port, shot, code] = process.argv.slice(2);
let t; for (let i = 0; i < 40 && !t; i++) { try { t = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(x => x.type === 'page'); } catch {} if (!t) await new Promise(r => setTimeout(r, 250)); }
const ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise(r => ws.onopen = r);
let n = 0; const ask = (method, params = {}) => new Promise(r => { const id = ++n; const on = e => { const m = JSON.parse(e.data); if (m.id === id) { ws.removeEventListener('message', on); r(m.result ?? m.error); } }; ws.addEventListener('message', on); ws.send(JSON.stringify({ id, method, params })); });
const r = await ask('Runtime.evaluate', { expression: `(async()=>{const pause=ms=>new Promise(r=>setTimeout(r,ms));${code}})()`, awaitPromise: true, returnByValue: true });
console.log(t.url, JSON.stringify(r.result?.value ?? r.exceptionDetails ?? r));
if (shot !== '-') fs.writeFileSync(shot, Buffer.from((await ask('Page.captureScreenshot')).data, 'base64'));
ws.close();

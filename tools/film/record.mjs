// Goes through OpenLTO like a person would, and keeps a picture of every state plus where the mouse goes.
//   node record.mjs OUT-FOLDER [a|b]
import { open, sleep } from './cdp.mjs'; import fs from 'node:fs';
const r = 'F:/Claude/OpenLTO/target/demo', out = process.argv[2], which = process.argv[3], stamp = Date.now();
fs.mkdirSync(out + '/live', { recursive: true });
const copy = (a, b) => { fs.cpSync(a, b, { recursive: true }); return b; };
function film(p, name) {
  const line = []; let n = 0;
  const shot = async () => { const f = `${name}${String(++n).padStart(3, '0')}.png`; await p.shot(`${out}/${f}`); return f; };
  return {
    line,
    say: text => line.push({ say: text }),
    /** Shows what's there now. `zoom` is what to look at closely. */
    hold: async (secs, zoom) => { line.push({ img: await shot(), secs, zoom: zoom ? await p.js(`const b = (${zoom}).getBoundingClientRect(); return [b.x, b.y, b.width, b.height]`) : null }); },
    /** Moves the mouse to something, clicks, and shows what comes of it. */
    click: async (what, { wait = 500, secs = .9, after = .5 } = {}) => {
      const img = await shot(), to = await p.js(`const b = (${what}).getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]`);
      line.push({ img, move: to, secs });
      await p.js(`(${what}).click()`); await sleep(wait);
      line.push({ img: await shot(), secs: after });
    },
    /** Moves the mouse to something and leaves it there. */
    point: async (what, secs = .9, after = 1.5) => {
      const img = await shot(), to = await p.js(`const b = (${what}).getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]`);
      line.push({ img, move: to, secs, still: true }, { img, secs: after });
    },
    type: async (what, text) => { for (let i = 1; i <= text.length; i++) { await p.js(`const e = ${what}; e.value = ${JSON.stringify(text.slice(0, i))}; e.dispatchEvent(new Event('input', { bubbles: true }))`); await sleep(i === text.length ? 1500 : 60); line.push({ img: await shot(), secs: i === text.length ? .6 : .1 }); } },
  };
}
const by = (name, value) => `$$('[data-${name}]').find(e => e.dataset.${name} === ${JSON.stringify(value)})`;
async function backup() {
  const p = await open({ data: copy(r + '/A-shown2', `${r}/run-${stamp}-a`), tape: copy(r + '/A/tape1', `${r}/run-${stamp}-tape`), w: 1280, h: 720, dsf: 1.5, port: 8797 }), f = film(p, 'a');
  await sleep(2500);
  f.say('Pick the folders you want to keep');
  await f.hold(1.2);
  await f.click(by('go', 'backup'), { wait: 700 });
  await f.click(`$('[data-new]')`, { wait: 900 });
  await f.type(`$('#name')`, 'Photos and videos');
  await f.click(by('open', 'M:\\'), { wait: 700, after: .4 });
  await f.click(by('pick', 'M:\\Photos'), { wait: 1500, after: .5 });
  await f.click(by('pick', 'M:\\Videos'), { wait: 2500, after: .5 });
  await f.hold(1.8, `$$('#main .two > .card').at(-1)`);
  f.say('Choose a tape. New backups go after what’s already on it');
  await f.click(`$$('[data-step="1"]').at(-1)`, { wait: 600 });
  await f.click(`$('input[name=target][value=DM26001417]')`, { wait: 600, after: 1.4 });
  f.say('Start it now, or set a schedule');
  await f.click(`$$('[data-step="2"]').at(-1)`, { wait: 600, after: 1.8 });
  await f.click(`$('[data-start]')`, { wait: 1500, after: .2 });
  // The whole backup as it happens, to be shown faster.
  f.say('OpenLTO keeps the tape moving at full speed, then reads everything back to check it');
  const begun = Date.now(), times = [];
  for (let i = 0; i < 9000; i++) {
    const [step, bytes] = await p.js(`return [data.job?.step ?? '', data.job?.done.bytes ?? 0]`), going = step !== '', name = `live/${String(i).padStart(4, '0')}.jpg`;
    times.push([(Date.now() - begun) / 1000, name, step, bytes]);
    await p.shot(`${out}/${name}`, { format: 'jpeg', quality: 92 });
    if (!going) break;
    await sleep(['writing', 'checking'].includes(step) ? 60 : 400);
  }
  f.line.push({ live: times });
  await sleep(1500);
  f.say('Green means backed up and verified'); await f.hold(3.2);
  fs.writeFileSync(out + '/a.json', JSON.stringify(f.line)); console.log('backup', times.length, times.at(-1)[0]); await p.close();
}
async function rest() {
  const data = copy(r + '/B-shown2', `${r}/run-${stamp}-b`), health = JSON.parse(fs.readFileSync(data + '/health.json'));
  // A tape that was taken off the list some time ago.
  health.DM17050031 = [{ ...health.DM19020077[0], kind: 'backup', name: 'Office files', twice: .041, corrections: 176, wrote: 3.18e11, read: 3.18e11 }];
  fs.writeFileSync(data + '/health.json', JSON.stringify(health));
  const p = await open({ data, tape: r + '/tape1', w: 1280, h: 720, dsf: 1.5, port: 8796 }), f = film(p, 'b');
  await sleep(3000);
  await p.js(`document.head.append(Object.assign(document.createElement('style'), { textContent: '.scroll:focus-visible{outline:none}' })); go('files'); await pause(7000); view.pictures = true; await narrow({ type: 'Photos', text: '.jpg' }); await pause(2500); await narrow({ type: '', text: '' }); go('overview')`);
  f.say('Find any file without putting a tape in');
  await f.click(by('go', 'files'), { wait: 900, after: .4 });
  await f.type(`$('#files')`, 'italy');
  await f.hold(1);
  f.say('See which tapes it’s on, and where you keep them');
  await f.click(`$$('.pictures button').find(b => b.textContent.includes('IMG_2119'))`, { wait: 900, after: .4 }); await f.hold(2.6, `$('aside.card')`);
  f.say('Restore a whole backup, a folder or a single file');
  await f.click(`$('.copies [data-copy]')`, { wait: 900, after: .6 });
  await f.click(by('go', 'restore'), { wait: 1400, after: .4 }); await f.hold(2.4, `$$('#main .card').at(-1)`);
  f.say('Keep track of every tape');
  await f.click(by('go', 'tapes'), { wait: 700, after: 1.8 });
  f.say('See early when a tape is wearing out');
  await f.click(by('tape', 'DM19020077'), { wait: 500, after: .5 });
  await f.click(by('health', 'DM19020077'), { wait: 600, after: .4 }); await f.hold(3.4, `$('#dialog')`);
  await p.js(`$('#dialog').close()`);
  f.say('Compare them all, even ones you’ve taken off your list');
  await f.click(by('go', 'tools'), { wait: 700, after: .5 });
  await p.js(`$('[data-key=compare]').scrollIntoView({ block: 'center' })`); await sleep(400); await f.hold(4.2, `$('[data-key=compare]')`);
  f.say('Test tapes, recover old ones, and free up disk space safely');
  await p.js(`$('#main').scrollTo({ top: 0 })`); await sleep(400); await f.hold(2.8);
  f.say('Know how your drive and the tape in it are doing');
  await f.click(by('go', 'drive'), { wait: 700, after: 2.8 });
  f.say('Encrypt a tape, and keep its key in a file or on paper');
  await f.click(by('go', 'settings'), { wait: 700, after: .3 });
  await p.js(`$('[data-makekey]').scrollIntoView({ block: 'center' })`); await sleep(400); await f.hold(.7);
  await f.click(`$('[data-makekey]')`, { wait: 1200, after: .5 }); await f.hold(1.6, `$('#dialog')`);
  await f.point(`$('[data-printkey]')`, .9, 1.6);
  fs.writeFileSync(out + '/b.json', JSON.stringify(f.line)); console.log('rest'); await p.close();
}
await Promise.all([which !== 'b' && backup(), which !== 'a' && rest()].filter(Boolean)); process.exit(0);

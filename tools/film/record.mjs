// Goes through OpenLTO like a person would, and keeps a picture of every state plus where the mouse goes.
//   node record.mjs OUT-FOLDER [choose|live|green|internet|rest]   (without one, all of them, in this order)
// Only `live` writes anything to a disk: 5 GB, to a practice tape. `green` shows how that one ended.
import { open, sleep, lately, packed } from './cdp.mjs'; import fs from 'node:fs';
const r = 'F:/Claude/OpenLTO/target/demo', out = process.argv[2], which = process.argv[3], stamp = Date.now();
fs.mkdirSync(out + '/live', { recursive: true });
const copy = (a, b) => { fs.cpSync(a, b, { recursive: true }); if (fs.existsSync(`${b}/activity.json`)) { lately(b); packed(b); } return b; };
const keep = (name, f) => { fs.writeFileSync(`${out}/${name}.json`, JSON.stringify(f.line)); console.log(name); };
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
/** A job that's only on the screen. Nothing is downloaded or written. */
const pretend = job => `data.job = { kind: 'backup', name: 'Nova-12B', tape_name: 'Photos and videos 1', all: { files: 8, bytes: 24.7e9 }, started: Date.now() / 1000 - 60, stopping: false, check: true, need: null, copy: 0, file: '', file_size: 0, file_done: 0, speed: null, seconds_left: null, buffer: 0, reel: .3, ...${JSON.stringify(job)} }; polling = true; draw()`;
const by = (name, value) => `$$('[data-${name}]').find(e => e.dataset.${name} === ${JSON.stringify(value)})`;
async function choose() {
  const p = await open({ data: copy(r + '/A-shown2', `${r}/run-${stamp}-a`), tape: r + '/A/tape1', w: 1280, h: 720, dsf: 1.5, port: 8797 }), f = film(p, 'a');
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
  // The real one is in `live`.
  await p.js(`CLICKS.start = () => { go('overview'); ${pretend({ name: 'Photos and videos', step: 'getting-ready', all: { files: 265, bytes: 5.1e9 }, done: { files: 0, bytes: 0 }, reel: 0 })} }`);
  await f.click(`$('[data-start]')`, { wait: 900, after: .5 });
  keep('choose', f); await p.close();
}
async function live() {
  const data = copy(r + '/A-shown2', `${r}/run-${stamp}-live`), p = await open({ data, tape: copy(r + '/A/tape1', `${r}/run-${stamp}-tape`), w: 1280, h: 720, dsf: 1.5, port: 8797 }), f = film(p, 'l');
  await sleep(2500);
  await p.js(`CLICKS.new(); await pause(500); opened.add('M:\\\\'); await open('M:\\\\'); await pause(300); pick('M:\\\\Photos', true); pick('M:\\\\Videos', true); plan.name = 'Photos and videos'; plan.tape = 'DM26001417'; draw(); await pause(2000); await start('backup', planned())`);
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
  await sleep(1500); keep('live', f); await p.close(); fs.rmSync(`${out}/ended`, { recursive: true, force: true }); fs.cpSync(data, `${out}/ended`, { recursive: true });
}
async function green() {
  const data = copy(`${out}/ended`, `${r}/run-${stamp}-g`), jobs = JSON.parse(fs.readFileSync(data + '/jobs.json'));
  // None of the others is overdue.
  for (const j of jobs) if (j.when) j.when.since = Math.round(Date.now() / 1000);
  fs.writeFileSync(data + '/jobs.json', JSON.stringify(jobs));
  const p = await open({ data, tape: r + '/tape1', w: 1280, h: 720, dsf: 1.5, port: 8795 }), f = film(p, 'g');
  await sleep(3500); f.say('Green means backed up and verified'); await f.hold(3.2);
  keep('green', f); await p.close();
}
async function internet() {
  const { pretendHub } = await import('file:///F:/Claude/OpenLTO/tools/pretend-hub.mjs'), hub = await pretendHub();
  const p = await open({ data: copy(r + '/A-shown2', `${r}/run-${stamp}-c`), tape: r + '/tape1', w: 1280, h: 720, dsf: 1.5, port: 8798, hub: hub.site }), f = film(p, 'c');
  await sleep(2500); await p.js(`go('backup'); CLICKS.new(); await pause(900)`);
  f.say('Back up AI models and other files straight from the internet');
  await f.click(`$('[data-webnew]')`, { wait: 600, after: .3 });
  await f.type(`$('#webtext')`, 'nova');
  await f.click(`$$('[data-weblook] button').find(b => b.textContent === 'Find')`, { wait: 1200, after: .3 }); await f.hold(1.6, `$('#dialog')`);
  await f.click(`$$('[data-webpick]').find(b => b.dataset.webpick.endsWith('Nova-12B'))`, { wait: 1200, after: 1.2 });
  await f.click(`$('[data-webadd]')`, { wait: 2500, after: .8 });
  await f.click(by('pick', 'https://huggingface.co/demo-lab/Nova-12B/original'), { wait: 1800, after: .6 }); await f.hold(1.8);
  f.say('They go through memory straight to the tape. Nothing is saved on your disks');
  await p.js(`go('overview'); ${pretend({ step: 'winding', done: { files: 0, bytes: 0 }, download: { done: 4.1e9, all: 24.7e9, speed: 186e6, waiting: true } })}`); await sleep(400);
  await f.hold(1.5);
  for (let i = 0; i <= 24; i++) {
    const done = 9.94e9 + i * 1.6e8, speed = 158e6 + Math.sin(i) * 3e6;
    await p.js(pretend({ step: 'writing', done: { files: 4, bytes: done }, download: { done: Math.min(24.7e9, done + 4.4e9 + i * 3e7), all: 24.7e9, speed: 186e6 + Math.cos(i) * 2e6, waiting: false }, speed, average: 158e6, seconds_left: (24.7e9 - done) / 158e6 + 156, copying: { average: (24.7e9 - done) / 158e6, lately: (24.7e9 - done) / speed }, verifying: { average: 156, lately: null }, buffer: .09 + i * .0006, file: 'https://huggingface.co/demo-lab/Nova-12B/model-00003-of-00005.safetensors', file_size: 4.93e9, file_done: i * 1.6e8 + 8e7, reel: .3 + i * .001 }));
    await sleep(60); await f.hold(i ? .16 : .5, `$('.field > div')`);
  }
  keep('internet', f); await p.close(); hub.close();
}
async function rest() {
  const data = copy(r + '/B-shown2', `${r}/run-${stamp}-b`), health = JSON.parse(fs.readFileSync(data + '/health.json'));
  // A tape that was taken off the list some time ago.
  health.DM17050031 = [{ ...health.DM19020077[0], kind: 'backup', name: 'Office files', twice: .041, corrections: 176, wrote: 3.18e11, read: 3.18e11 }];
  fs.writeFileSync(data + '/health.json', JSON.stringify(health));
  const p = await open({ data, tape: r + '/tape1', w: 1280, h: 720, dsf: 1.5, port: 8796 }), f = film(p, 'b');
  await sleep(3000);
  await p.js(`document.head.append(Object.assign(document.createElement('style'), { textContent: '.scroll:focus-visible{outline:none}' })); await set({ columns: { files: { name: 175, size: 72, took: 72, modified: 90, made: 105, tapes: 150 } } }); go('files'); await pause(7000); view.pictures = true; await narrow({ type: 'Photos', text: '.jpg' }); await pause(2500); view.pictures = false; const d = (await call('files', { text: 'IMG_6210.jpg', most: 5 })).files[0], f = await call('file', { id: d.id }); await narrow({ type: '', text: '', folder: f.folder_id });
    go('restore'); await pause(900); const b = backups.find(b => b.tape === 'DM26002417'); view.group = b.job; await openPlace(b.tape, b.path + '/M/Photos/2024/Italy'); go('overview')`);
  f.say('See how large your files are, and how much tape they take');
  await f.click(by('go', 'files'), { wait: 900, after: .4 }); await f.hold(3, `$('#main table')`);
  f.say('Find any file without putting a tape in');
  await f.click(`$('.crumbs [data-enter="0"]')`, { wait: 900, after: .4 });
  await f.type(`$('#files')`, 'italy');
  await f.click(`$('[data-pictures="1"]')`, { wait: 2500, after: .4 });
  await f.hold(1);
  f.say('See which tapes it’s on, and where you keep them');
  await f.click(`$$('.pictures button').find(b => b.textContent.includes('IMG_2119'))`, { wait: 900, after: .4 }); await f.hold(2.6, `$('aside.card')`);
  f.say('Restore a whole backup, a folder or a single file');
  await f.click(`$('.copies [data-copy]')`, { wait: 900, after: .6 });
  await f.click(by('go', 'restore'), { wait: 1400, after: .4 }); await f.hold(1.8, `$$('#main .card').at(-1)`);
  f.say('What you pick on one screen is checked on the other, too');
  await f.hold(2.6, `$$('#main .card')[1]`);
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
  f.say('Encrypt a tape, and keep its key in a file or on paper');
  await f.click(by('go', 'settings'), { wait: 700, after: .3 });
  await p.js(`$('[data-makekey]').scrollIntoView({ block: 'center' })`); await sleep(400); await f.hold(.7);
  await f.click(`$('[data-makekey]')`, { wait: 1200, after: .5 }); await f.hold(1.6, `$('#dialog')`);
  await f.point(`$('[data-printkey]')`, .9, 1.6);
  await p.js(`$('#dialog').close()`);
  f.say('Know how your drive and the tape in it are doing');
  await f.click(by('go', 'drive'), { wait: 700, after: 2.2 });
  f.say('Wondering how something works? OpenLTO explains it');
  await f.click(`$('[data-help=heat]')`, { wait: 700, after: 2.6 });
  await f.click(`$('article [data-help=""]')`, { wait: 600, after: 1.4 });
  await f.type(`$('#helpfind')`, 'second copy'); await f.hold(1.2);
  keep('rest', f); await p.close();
}
for (const [name, part] of Object.entries({ choose, live, green, internet, rest })) if (!which || which === name) await part();
process.exit(0);

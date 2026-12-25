import { open, sleep } from './cdp.mjs'; import fs from 'node:fs';
const r = 'F:/Claude/OpenLTO/target/demo', out = 'F:/Claude/OpenLTO/docs/pictures';
// node pictures.mjs online: choosing folders, and models from a pretend Hugging Face. Nothing is written.
// node pictures.mjs after drive health: only these. node pictures.mjs during: only the backup.
const only = process.argv.slice(3), stamp = Date.now(), copy = (a, b) => fs.cpSync(a, b, { recursive: true });
// Moves everything in a copy of the made-up data to a few minutes ago, so that the pictures say "Today" on any day.
function lately(folder) {
  const all = ['jobs', 'activity', 'tapes', 'health'].map(n => [`${folder}/${n}.json`]).map(([f]) => [f, JSON.parse(fs.readFileSync(f, 'utf8'))]);
  const later = Math.round(Date.now() / 1000) - 480 - Math.max(...all.find(([f]) => f.endsWith('activity.json'))[1].map(a => a.ended || a.started));
  const move = v => { if (v && typeof v === 'object') for (const k of Object.keys(v)) if (typeof v[k] === 'number' && ['started', 'ended', 'made', 'written', 'when', 'since'].includes(k) && v[k] > 1e9) v[k] += later; else move(v[k]); };
  for (const [f, v] of all) { move(v); fs.writeFileSync(f, JSON.stringify(v, null, 1)); }
}
async function after() {
  copy(r + '/B-shown2', `${r}/pic-${stamp}-b`); lately(`${r}/pic-${stamp}-b`);
  const p = await open({ data: `${r}/pic-${stamp}-b`, tape: r + '/tape1', dsf: 1.5, port: 8796 });
  const s = async (n, code, ms = 700) => { if (only.length && !only.includes(n)) return; await p.js(code); await sleep(ms); await p.shot(`${out}/${n}.png`); console.log(n); };
  await sleep(3500);
  await s('overview', `go('overview')`);
  await s('saved', `view.making = false; go('backup')`);
  await s('files', `view.pictures = true; go('files'); await pause(2500); await narrow({ type: 'Photos', text: '.jpg' }); await pause(5000); const b = $$('.pictures button').find(b => b.textContent.includes('IMG_2119')); b.click(); await pause(900)`, 1500);
  await s('tapes', `go('tapes'); CLICKS.tape('DM23110582')`);
  await s('health', `healthDialog('DM19020077')`);
  await s('drive', `$('#dialog').close(); go('drive'); await pause(500)`);
  await s('tools', `$('#dialog').close(); go('tools')`);
  await s('compare', `$('#dialog').close(); go('tools'); await pause(500); $('[data-key=compare]').scrollIntoView({ block: 'center' })`);
  await s('restore', `go('restore'); await pause(900); const b = backups[0]; view.group = b.job; await openPlace(b.tape, b.path); await openPlace(b.tape, b.path + '/M/Photos/2026/Iceland'); shown.entries.filter(e => !e.file || /62(10|13|16)\\.jpg/.test(e.name)).slice(0, 4).forEach(e => restoreToo(b.tape, e)); draw()`);
  await s('help', `HELP_CLICKS.help('grades')`);
  await s('light', `await set({ theme: 'light' }); go('overview')`);
  await p.close();
}
async function during() {
  copy(r + '/A-shown2', `${r}/pic-${stamp}-a`); copy(r + '/A/tape1', `${r}/pic-${stamp}-tape`); lately(`${r}/pic-${stamp}-a`);
  const p = await open({ data: `${r}/pic-${stamp}-a`, tape: `${r}/pic-${stamp}-tape`, dsf: 1.5, port: 8797 });
  await sleep(2500);
  await p.js(`CLICKS.new(); await pause(500); opened.add('M:\\\\'); await open('M:\\\\'); await pause(300); pick('M:\\\\Photos', true); pick('M:\\\\Videos', true); plan.name = 'Photos and videos'; draw(); await pause(2000)`);
  await p.shot(out + '/choose.png');
  await p.js(`plan.tape = 'DM26001417'; plan.when.days = []; await start('backup', planned()); await pause(500)`);
  for (let i = 0; i < 200; i++) { const s = await p.js(`return data.job?.step === 'writing' ? data.job.done.bytes / data.job.all.bytes : 0`); if (s > .42) break; await sleep(300); }
  await p.shot(out + '/backing-up.png'); console.log('backing-up'); await p.close();
}
async function online() {
  const { pretendHub } = await import('file:///F:/Claude/OpenLTO/tools/pretend-hub.mjs'), hub = await pretendHub();
  copy(r + '/A-shown2', `${r}/pic-${stamp}-o`); lately(`${r}/pic-${stamp}-o`);
  const p = await open({ data: `${r}/pic-${stamp}-o`, tape: r + '/tape1', dsf: 1.5, port: 8798, hub: hub.site });
  await sleep(2500);
  await p.js(`CLICKS.new(); await pause(500); opened.add('M:\\\\'); await open('M:\\\\'); await pause(300); pick('M:\\\\Photos', true); pick('M:\\\\Videos', true); plan.name = 'Photos and videos'; draw(); await pause(3000)`);
  await p.shot(out + '/choose.png'); console.log('choose');
  await p.js(`CLICKS.new(); await pause(500); CLICKS.webnew(); web.text = 'nova'; await webLook('nova'); await pause(400)`);
  await p.shot(out + '/internet-find.png'); console.log('internet-find');
  await p.js(`await webLook('https://huggingface.co/demo-lab/Nova-12B'); WEB_CLICKS.webadd(); for (let i = 0; i < 50 && !(sum && !counting); i++) await pause(100); pick('https://huggingface.co/demo-lab/Nova-12B/original', false); await pause(2500); document.activeElement?.blur(); draw(); await pause(300)`);
  await p.shot(out + '/internet.png'); console.log('internet'); await p.close(); hub.close();
}
await Promise.all(process.argv[2] === 'online' ? [online()] : process.argv[2] === 'after' ? [after()] : process.argv[2] === 'during' ? [during()] : [after(), during()]); process.exit(0);

import { open, sleep } from './cdp.mjs'; import fs from 'node:fs';
const r = 'F:/Claude/OpenLTO/target/demo', out = 'F:/Claude/OpenLTO/docs/pictures';
// node pictures.mjs after drive health: only these.
const only = process.argv.slice(3), stamp = Date.now(), copy = (a, b) => fs.cpSync(a, b, { recursive: true });
async function after() {
  copy(r + '/B-shown2', `${r}/pic-${stamp}-b`);
  const p = await open({ data: `${r}/pic-${stamp}-b`, tape: r + '/tape1', dsf: 1.5, port: 8796 });
  const s = async (n, code, ms = 700) => { if (only.length && !only.includes(n)) return; await p.js(code); await sleep(ms); await p.shot(`${out}/${n}.png`); console.log(n); };
  await sleep(3500);
  await s('overview', `go('overview')`);
  await s('files', `view.pictures = true; go('files'); await pause(2500); await narrow({ type: 'Photos', text: '.jpg' }); await pause(5000); const b = $$('.pictures button').find(b => b.textContent.includes('IMG_2119')); b.click(); await pause(900)`, 1500);
  await s('tapes', `go('tapes'); CLICKS.tape('DM23110582')`);
  await s('health', `healthDialog('DM19020077')`);
  await s('drive', `$('#dialog').close(); go('drive'); await pause(500)`);
  await s('tools', `$('#dialog').close(); go('tools')`);
  await s('compare', `$('#dialog').close(); go('tools'); await pause(500); $('[data-key=compare]').scrollIntoView({ block: 'center' })`);
  await s('restore', `go('restore'); await pause(900); const b = backups[0]; view.group = b.job; await openPlace(b.tape, b.path); await openPlace(b.tape, b.path + '/M/Photos/2026/Iceland'); shown.entries.filter(e => !e.file || /62(10|13|16)\\.jpg/.test(e.name)).slice(0, 4).forEach(e => restoreToo(b.tape, e)); draw()`);
  await s('light', `await set({ theme: 'light' }); go('overview')`);
  await p.close();
}
async function during() {
  copy(r + '/A-shown2', `${r}/pic-${stamp}-a`); copy(r + '/A/tape1', `${r}/pic-${stamp}-tape`);
  const p = await open({ data: `${r}/pic-${stamp}-a`, tape: `${r}/pic-${stamp}-tape`, dsf: 1.5, port: 8797 });
  await sleep(2500);
  await p.js(`CLICKS.new(); await pause(500); opened.add('M:\\\\'); await open('M:\\\\'); await pause(300); pick('M:\\\\Photos', true); pick('M:\\\\Videos', true); plan.name = 'Photos and videos'; draw(); await pause(2000)`);
  await p.shot(out + '/choose.png');
  await p.js(`plan.tape = 'DM26001417'; plan.when.days = []; await start('backup', planned()); await pause(500)`);
  for (let i = 0; i < 200; i++) { const s = await p.js(`return data.job?.step === 'writing' ? data.job.done.bytes / data.job.all.bytes : 0`); if (s > .42) break; await sleep(300); }
  await p.shot(out + '/backing-up.png'); console.log('backing-up'); await p.close();
}
await Promise.all(process.argv[2] === 'after' ? [after()] : [after(), during()]); process.exit(0);

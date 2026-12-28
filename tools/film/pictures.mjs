import { open, sleep, lately, packed } from './cdp.mjs'; import fs from 'node:fs';
const r = 'F:/Claude/OpenLTO/target/demo', out = 'F:/Claude/OpenLTO/docs/pictures';
// node pictures.mjs online: choosing folders, and models from a pretend Hugging Face. Nothing is written.
// node pictures.mjs after drive health: only these. node pictures.mjs during: only the backup.
const only = process.argv.slice(3), stamp = Date.now(), copy = (a, b) => fs.cpSync(a, b, { recursive: true });
async function after() {
  copy(r + '/B-shown2', `${r}/pic-${stamp}-b`); lately(`${r}/pic-${stamp}-b`); packed(`${r}/pic-${stamp}-b`);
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
  copy(r + '/A-shown2', `${r}/pic-${stamp}-a`); copy(r + '/A/tape1', `${r}/pic-${stamp}-tape`); lately(`${r}/pic-${stamp}-a`); packed(`${r}/pic-${stamp}-a`);
  const p = await open({ data: `${r}/pic-${stamp}-a`, tape: `${r}/pic-${stamp}-tape`, dsf: 1.5, port: 8797 });
  await sleep(2500);
  await p.js(`CLICKS.new(); await pause(500); opened.add('M:\\\\'); await open('M:\\\\'); await pause(300); pick('M:\\\\Photos', true); pick('M:\\\\Videos', true); plan.name = 'Photos and videos'; draw(); await pause(2000)`);
  await p.shot(out + '/choose.png');
  // A backup that's only on the screen, so nothing has to be written for this picture.
  await p.js(`go('overview'); data.job = { kind: 'backup', name: 'Photos and videos', tape_name: 'Photos and videos 1', step: 'writing', done: { files: 203, bytes: 2.7e9 }, all: { files: 265, bytes: 5.1e9 }, speed: 160e6, average: 158e6, seconds_left: 51, elapsed: 21, elapsed_part: 21, so_far: { twice: 0.0004, retries: 0, corrections: null }, copying: { average: 15, lately: 15 }, verifying: { average: 36, lately: null }, buffer: 1, download: null, file: 'M:\\\\Photos\\\\2026\\\\Iceland\\\\Raw\\\\IMG_6213.CR3', file_size: 41e6, file_done: 2e7, started: Date.now() / 1000 - 17, stopping: false, check: true, reel: .12, need: null, copy: 0 }; data.drive = { ...data.drive, in_use: true, live: true, temperature: 41 }; polling = true; draw(); await pause(500)`);
  await p.shot(out + '/backing-up.png'); console.log('backing-up'); await p.close();
}
async function online() {
  const { pretendHub } = await import('file:///F:/Claude/OpenLTO/tools/pretend-hub.mjs'), hub = await pretendHub();
  copy(r + '/A-shown2', `${r}/pic-${stamp}-o`); lately(`${r}/pic-${stamp}-o`); packed(`${r}/pic-${stamp}-o`);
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

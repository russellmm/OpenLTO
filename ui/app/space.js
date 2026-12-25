// Which files on this computer are safe on two tapes, so that they could be deleted.
const SAFETY = [
  ['good', 'Safe to delete', 'On two tapes and verified on both.'], ['warn', 'Not verified yet', 'On two tapes, but not verified on both. Put the tapes in and click “Check every file”.'], ['warn', 'On only one tape', 'Back these up to a second tape first.'],
  ['warn', 'Changed since the backup', 'Your tapes have a different version. Run the backup again first.'], ['bad', 'Not backed up', 'These files aren’t on any of your real tapes.'],
];
let space = null, spaceFolder = '', spaceAsked = 0; // what was found, and the folder it's about
async function spaceLook(below = '') {
  const mine = ++spaceAsked;
  for (;;) {
    let s;
    try { s = await call('safe_state', { below }); } catch (e) { return fail(e); }
    if (mine !== spaceAsked) return;
    space = s; draw();
    if (!s.busy) return;
    await new Promise(r => setTimeout(r, 400));
    if (mine !== spaceAsked || view.screen !== 'space') return;
  }
}
async function spaceBegin() {
  if (!spaceFolder.trim()) return;
  try { await call('safe_begin', { folder: spaceFolder }); } catch (e) { return fail(e); }
  space = { busy: true, seen: 0 }; draw(); spaceLook();
}
const spaceTool = () => tool('space', 'folder', 'Free up disk space', 'Shows which files on this computer are safe on two tapes, so you know what you can delete. OpenLTO doesn’t delete anything itself.', html`<div class="row last"><button class="go" data-space>Choose a folder…</button></div>`);
const sumOf = sums => sums.reduce((a, s) => ({ files: a.files + s.files, bytes: a.bytes + s.bytes }), { files: 0, bytes: 0 });
/** One folder in a word or two: safe if everything in it is. */
function folderTag(sums) {
  const total = sumOf(sums).files;
  return sums[0].files === total ? tag('good', 'Safe to delete') : sums[0].files ? tag('warn', `${number(sums[0].files)} of ${count(total)} safe`) : tag(sums[4].files === total ? 'bad' : 'warn', sums[4].files === total ? 'Not backed up' : 'Not safe yet');
}
function spacePage() {
  const s = space, back = html`<button data-go="tools">Back to Tools</button>`, chooser = html`<section class="card"><div class="row" style="flex-wrap:nowrap"><input type="text" id="spacefolder" value="${spaceFolder}" placeholder="${data.windows ? 'D:\\Photos' : '/home/me/photos'}" aria-label="Folder to check" spellcheck="false">${window.__TAURI__ ? html`<button style="flex:none" data-spacechoose>Choose…</button>` : ''}<button class="go" style="flex:none" data-spacego ${s?.busy || !spaceFolder.trim() ? raw('disabled') : ''}>${s && !s.busy && !s.error ? 'Check again' : 'Check this folder'}</button></div></section>`;
  const top = head('Free up disk space', 'See which files are verified on two tapes. OpenLTO doesn’t delete anything itself.', back);
  if (!s || s.id === 0) return page([top, chooser]);
  if (s.busy) return page([top, chooser, html`<section class="card"><p>Checking… ${count(s.seen || 0)} so far</p><div class="bar busy" style="margin-top:10px" role="progressbar" aria-label="Checking"><i></i></div></section>`]);
  if (s.error) return page([top, chooser, note('bad', s.error)]);
  const all = sumOf(s.all), sep = slash(), parts = s.below ? s.below.split(sep) : [], here = sumOf(s.here);
  if (!all.files) return page([top, chooser, html`<section class="card"><p class="soft">There are no files in this folder.</p></section>`]);
  return page([top, chooser, html`<div class="two"><section class="card">
      <div class="crumbs"><button class="link" data-below="">${s.folder}</button>${parts.map((p, i) => html`${icon('right')}<button class="link" data-below="${parts.slice(0, i + 1).join(sep)}">${p}</button>`)}<span class="soft push">${total(here.files, here.bytes)}</span></div>
      ${grid('space', [{ id: 'name', name: 'Name' }, { id: 'size', name: 'Size', cls: 'num' }, { id: 'state', name: 'Status', min: 150 }], [...s.folders.map(d => html`<tr data-key="d${d.name}"><td><span class="file">${icon('folder')}<button class="link plain" data-below="${[...parts, d.name].join(sep)}"><b>${d.name}</b></button></span></td><td class="num">${size(sumOf(d.sums).bytes)}</td><td>${folderTag(d.sums)}</td></tr>`),
        ...s.files.map(f => html`<tr data-key="f${f.name}"><td><span class="file">${icon('file')}<span class="path">${f.name}</span></span></td><td class="num">${size(f.size)}</td><td>${tag(SAFETY[f.state][0], SAFETY[f.state][1])}</td></tr>`)], 'files tight')}
      ${s.file_count > s.files.length ? html`<p class="soft" style="margin-top:12px">Showing the first ${number(s.files.length)} of ${count(s.file_count)} here.</p>` : ''}</section>
    <aside class="card beside"><small>You can free up</small><p class="big">${size(s.all[0].bytes)}</p><p class="soft">${count(s.all[0].files)} of ${number(all.files)}</p>
      <dl class="lines close" style="margin:12px 0">${SAFETY.map(([, name, why], i) => s.all[i].files ? html`<div title="${why}"><dt>${name}</dt><dd>${number(s.all[i].files)}, ${size(s.all[i].bytes)}</dd></div>` : '')}</dl>
      <div class="stack">${SAFETY.map(([kind, name, why], i) => i && s.all[i].files ? html`<p class="soft"><b>${name}:</b> ${why}</p>` : '')}${s.all[0].files ? note('plain', 'After you delete files from this computer, the tapes are your only copies. Keep the two tapes in different places.') : ''}</div></aside></div>`], true);
}
const SPACE_CLICKS = {
  space: () => { space = null; go('space'); }, below: v => spaceLook(v), spacego: spaceBegin,
  spacechoose: async () => { const f = await call('choose_folder'); if (f) { spaceFolder = f; draw(); spaceBegin(); } },
};

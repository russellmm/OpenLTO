// Where OpenLTO keeps its own files: how much space they take, and moving them.
const DATA_PARTS = { list: 'Lists of the files on your tapes', previews: 'Previews', practice: 'Practice tapes', other: 'History and settings' };
let dataState = null;
async function loadDataState() {
  try { dataState = await call('data_state'); draw(); } catch (e) { console.error(e); }
}
function dataCard() {
  const s = dataState, row = (name, value) => html`<div><dt>${name}</dt><dd>${value}</dd></div>`;
  return html`<section class="card" data-key="data"><h2 style="margin-bottom:6px">OpenLTO’s data</h2><p class="soft">Your file lists, previews, history and settings. Files you back up to real tapes aren’t kept here.</p>
    ${s ? html`<p style="margin:10px 0 4px">${pathOf(s.folder)}</p><dl class="lines close">${s.parts.filter(p => p.bytes || p.what !== 'practice').map(p => row(DATA_PARTS[p.what], size(p.bytes)))}${row(html`<b>Total</b>`, size(s.parts.reduce((n, p) => n + p.bytes, 0)))}${s.free == null ? '' : row('Free on this drive', size(s.free))}</dl>
    <button data-moveask style="margin-top:12px" ${data.job ? raw('disabled') : ''}>Change location…</button>${data.job ? html`<p class="soft hint">You can change it when the current job is done.</p>` : ''}` : html`<p class="soft" style="margin-top:10px">Adding it up…</p>`}
    <p class="soft" style="margin-top:14px">OpenLTO ${data.version}</p></section>`;
}
function askMove() {
  dialog(html`<form data-movelook><h2>Where should OpenLTO keep its data?</h2><p>Choose a folder on any drive. If you use OpenLTO in both Windows and Linux, choose a folder that both can open, and pick the same one in each.</p>
    <label for="datafolder"><b>Folder</b></label><div class="row" style="flex-wrap:nowrap;margin:6px 0 4px;justify-content:flex-start"><input type="text" id="datafolder" placeholder="${data.windows ? 'D:\\OpenLTO' : '/mnt/data/OpenLTO'}" spellcheck="false" autocomplete="off">${window.__TAURI__ ? html`<button type="button" style="flex:none" data-movechoose>Choose…</button>` : ''}</div>
    <p class="soft">It’s in ${pathOf(dataState.folder)} now.${dataState.folder === dataState.usual ? '' : html` <button type="button" class="link" data-moveusual>Use the default folder</button>`}</p>
    <div class="row"><button type="button" data-close>Cancel</button><button class="go">Next</button></div></form>`);
}
/** Says what will happen before anything does. */
async function lookAtFolder() {
  const p = await call('look_at_folder', { folder: $('#datafolder').value }), slow = p.network ? note('plain', 'This folder is on the network. OpenLTO can only start when it’s connected, and your lists may load more slowly.') : '';
  if (p.has) return dialog(html`<h2>Use the data in this folder?</h2><p>${pathOf(p.folder)} already has OpenLTO data, maybe from another computer or from Linux or Windows.</p><p>OpenLTO will use it instead of what you have now. The two aren’t combined, but nothing is deleted: your current data stays in ${pathOf(dataState.folder)}.</p>${slow}<div class="row"><button data-close>Cancel</button><button class="go" data-moveuse="${p.folder}">Use this data</button></div>`);
  dialog(html`<h2>Move OpenLTO’s data?</h2><p>It moves to ${pathOf(p.folder)}.</p><p>OpenLTO copies ${size(p.needs)}, checks the copy, and then deletes the data from the old folder.${p.practice ? ' Your practice tapes move, too.' : ''}</p>${p.keys ? note('warn', 'Your encryption keys move, too. Anyone who can open the new folder can read them, so don’t choose a folder you share with other people.') : ''}${slow}<div class="row"><button data-close>Cancel</button><button class="go" data-movenow="${p.folder}">Move it</button></div>`);
}
async function moveData(folder, use) {
  const bar = (share, text) => dialog(html`<h2>${use ? 'Opening the data…' : 'Moving OpenLTO’s data…'}</h2><p>${text}</p><div class="bar ${share == null ? 'busy' : ''}" role="progressbar" aria-label="Moving"><i style="${share == null ? '' : `width:${share}%`}"></i></div>`);
  let done = false, open;
  // Everything else the window asks for waits, and then gets the answer from the new place.
  waitFor(new Promise(r => { open = r; }));
  bar(null, use ? 'This only takes a moment.' : 'Don’t turn off the computer. OpenLTO keeps the old data until the copy is checked.');
  $('#dialog').dataset.stay = '';
  const moving = call('move_data', { folder, use }).finally(() => { done = true; });
  (async () => { while (!done && !use) { await new Promise(r => setTimeout(r, 300)); const s = await call('move_state').catch(() => null); if (!done && s?.all) bar(Math.round(s.done / s.all * 100), `${size(Math.min(s.done, s.all / 2))} of ${size(s.all / 2)} copied${s.done > s.all / 2 ? ', checking the copy' : ''}. OpenLTO keeps the old data until the copy is checked.`); } })();
  try {
    const r = await moving;
    sessionStorage.setItem('moved', JSON.stringify({ ...r, use }));
    // Nothing on the screen is about the new data, so the window starts over.
    location.reload();
  } catch (e) { waitFor(null); open(); delete $('#dialog').dataset.stay; fail(e); }
}
/** After the window has started over. */
function sayMoved() {
  const r = JSON.parse(sessionStorage.getItem('moved') || 'null'); if (!r) return;
  sessionStorage.removeItem('moved'); go('settings');
  dialog(html`<h2>${r.use ? 'OpenLTO uses the data in this folder now' : 'OpenLTO’s data has moved'}</h2><p>${pathOf(r.folder)}</p>${r.left ? html`<p>Some of the old files couldn’t be deleted. You can delete them yourself in ${pathOf(r.left)}.</p>` : ''}<div class="row"><button class="go" data-close>Done</button></div>`);
}
/** The setting belongs to this computer, since another one has other drives. */
function temporaryCard() {
  return html`<section class="card" data-key="temporary"><h2 style="margin-bottom:6px">Temporary files</h2><p class="soft">Only copying one tape to another needs these. OpenLTO can keep the files in memory, or save them in this folder until they’re on the new tape. You choose each time you copy a tape.</p>
    <p style="margin:10px 0 0">${data.temporary ? pathOf(data.temporary) : html`<span class="soft">No folder chosen yet.</span>`}</p><button data-askfolder style="margin-top:12px">${data.temporary ? 'Change folder…' : 'Choose a folder…'}</button></section>`;
}
function askTemporary() {
  dialog(html`<form data-temporary><h2>Where should temporary files go?</h2><p>If you want to spare an SSD, choose a folder on a hard drive. A full tape needs up to 2.5 TB, and the disk should handle about 160 MB a second. OpenLTO deletes the files when it’s done.</p>
    <label for="tempfolder"><b>Folder</b></label><div class="row" style="flex-wrap:nowrap;margin:6px 0 4px;justify-content:flex-start"><input type="text" id="tempfolder" value="${data.temporary || ''}" placeholder="${data.windows ? 'E:\\Temporary' : '/mnt/data/temporary'}" spellcheck="false" autocomplete="off">${window.__TAURI__ ? html`<button type="button" style="flex:none" data-tempchoose>Choose…</button>` : ''}</div><p class="soft">Leave it empty to choose a folder each time.</p>
    <div class="row"><button type="button" data-close>Cancel</button><button class="go">Save</button></div></form>`);
}
const DATA_CLICKS = {
  askfolder: askTemporary, tempchoose: async () => { const f = await call('choose_folder'); if (f) $('#tempfolder').value = f; },
  moveask: askMove, movenow: v => moveData(v, false), moveuse: v => moveData(v, true), moveusual: () => { $('#datafolder').value = dataState.usual; },
  movechoose: async () => { const f = await call('choose_folder'); if (f) $('#datafolder').value = f; },
};
/** A backup that was set up in the other system can only run there. */
const elsewhere = b => dialog(html`<h2>“${b.name}” was set up in ${b.elsewhere}</h2><p>It backs up folders by their ${b.elsewhere} paths, so you can only run or change it there. You can still restore its files here.</p><div class="row"><button class="go" data-close>OK</button></div>`);

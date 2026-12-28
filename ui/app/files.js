// The Files screen: every file on every tape, each one once, by the folder it was in on disk.
const GROUPS = [
  ['Photos', '.jpg .jpeg .png .gif .heic .heif .tif .tiff .bmp .webp .dng .cr2 .cr3 .crw .nef .arw .raf .rw2 .orf .psd .psb .xmp'], ['Videos', '.mov .mp4 .m4v .mkv .avi .mxf .mts .m2ts .mpg .mpeg .wmv .braw .r3d .webm'],
  ['Music and sound', '.mp3 .wav .flac .m4a .aac .aif .aiff .ogg .wma .opus'], ['Documents', '.pdf .doc .docx .xls .xlsx .ppt .pptx .txt .rtf .md .csv .odt .ods .pages .numbers .key .epub'],
  ['Archives and disk images', '.zip .rar .7z .tar .gz .tgz .bz2 .xz .zst .iso .img .vhd .vhdx .vmdk'],
].map(([name, types]) => [name, types.split(' ')]);
const SHOW = [['', 'All files'], ['one-tape', 'On only one tape'], ['versions', 'With older versions'], ['gone', 'Not in your latest backups']];
const EXPLAIN = {
  'one-tape': 'Only one tape has a good copy of their newest version. If that tape is lost or damaged, you lose them. Practice tapes don’t count as a second copy.', versions: 'These files changed between backups, so your tapes hold more than one version of them.',
  gone: 'These files were deleted, moved or left out later, so only your older backups have them.',
};
const all = () => ({ folder: 0, text: '', type: '', tape: '', show: '', sort: 'name', down: false, most: 200 });
let wish = all(), list_ = null, file = null, looking = 0, problem = '';
const nothing = () => ({ files: 0, bytes: 0, gone: 0, tapes: [], list: [] });
let taken = nothing(), taking = 0; // what was picked here to restore. OpenLTO keeps it, because it can be every file there is
const plainWish = () => !wish.text.trim() && !wish.type && !wish.tape && !wish.show;

/** What's on the screen, as OpenLTO wants to hear it. */
const asked = () => { const { type, most, ...rest } = wish; return { ...rest, types: GROUPS.find(g => g[0] === type)?.[1] ?? (type ? [type] : []) }; };
/** Asks for what the screen should show. While the list is being updated, it asks again a little later. */
async function lookUp() {
  const mine = ++looking;
  for (;;) {
    try {
      const l = await call('files', { ...asked(), most: wish.most, basket: placesOf() });
      if (mine !== looking) return;
      list_ = l; problem = ''; setTimeout(loadThumbs); if (!taking) taken = l.basket;
    } catch (e) { if (mine !== looking) return; problem = String(e); }
    if (view.screen !== 'files') return;
    draw();
    if (problem || !list_.busy) return;
    await new Promise(r => setTimeout(r, 700));
    if (mine !== looking) return;
  }
}
/** Something about the list changes. It starts at the beginning again. */
function narrow(change) { wish = { ...wish, most: 200, ...change }; draw(); return lookUp(); }
let showing = 0;
async function showFile(id) {
  if (file?.id === id) { showing++; file = null; return draw(); }
  const mine = ++showing;
  let now = null;
  try { now = await call('file', { id, basket: placesOf() }); } catch (e) { fail(e); }
  // Somebody clicked another one in the meantime.
  if (mine !== showing) return;
  file = now;
  draw(); askWhy(file);
  // In a narrow window it goes above the list.
  const card = $('.beside.open'); if (card && getComputedStyle(card).position !== 'sticky') card.scrollIntoView({ block: 'nearest' });
}

/* ---------- how it looks ---------- */
const nameOf = serial => list_.tapes[serial] || serial;
/** Up to two tapes by name, and how many more there are. */
const onTapes = serials => html`${serials.slice(0, 2).map(nameOf).join(', ')}${serials.length > 2 ? html` <span class="soft">and ${serials.length - 2} more</span>` : ''}`;
const keptAt = serial => { const t = data.tapes.find(t => t.serial === serial); return t?.kept ? html`<small>You keep it here: ${t.kept}</small>` : ''; };
const total = (files, bytes) => `${count(files)}, ${size(bytes)}`;
/** What it takes on tape, after the drive has compressed it. That's a guess for each file. */
const tookOf = bytes => bytes == null ? '–' : size(bytes), tookRow = bytes => bytes == null ? '' : html`<div><dt>Takes on tape</dt><dd>About ${size(bytes)}</dd></div>`;
function filesPage() {
  const about = 'Every file on your tapes, by the folder it was in. You don’t need to put a tape in to look.';
  if (problem) return page([head('Files', about), note('bad', problem)]);
  if (!list_) return page([head('Files', about), html`<section class="card"><p class="soft">Opening the list…</p></section>`]);
  const a = list_.all;
  const missing = !list_.busy && list_.unread.length ? note('warn', `OpenLTO lost its list of what’s on ${list_.unread.map(n => `“${n}”`).join(', ')}, so those files are missing here. To get it back from the tape, put the tape in the drive and open Restore.`) : '';
  if (!a.files) return page([head('Files', about), missing, html`<section class="card"><h2>${list_.busy ? 'Getting the list ready…' : 'No files yet'}</h2><p class="soft" style="margin-top:6px">${list_.busy ? 'OpenLTO is building the list of files on your tapes. If there are many, this takes about a minute the first time.' : 'Once you’ve made a backup, all its files show up here.'}</p></section>`]);
  const serials = Object.entries(list_.tapes).sort((x, y) => x[1].localeCompare(y[1])), mixed = new Set(data.tapes.map(t => t.real)).size > 1, option = (v, n, now) => html`<option value="${v}" ${v === now ? raw('selected') : ''}>${n}</option>`;
  const groups = GROUPS.map(([n, types]) => [n, list_.types.filter(t => types.includes(t.type)).reduce((s, t) => s + t.files, 0)]).filter(g => g[1]);
  return page([head('Files', about, html`${list_.busy ? html`<span class="soft">Updating the list…</span>` : ''}<button data-ask="export" ${list_.busy ? raw('disabled') : ''}>Save as a spreadsheet…</button>`), missing,
    html`<section class="card filters"><input type="search" id="files" placeholder="Search by name or folder, or type *.jpg" aria-label="Search all files" value="${wish.text}">
      <select id="filetype" aria-label="File type">${option('', 'All types', wish.type)}${groups.map(([n, c]) => option(n, `${n} (${number(c)})`, wish.type))}${list_.types.slice(0, 60).map(t => option(t.type, `${t.type} (${number(t.files)})`, wish.type))}</select>
      <select id="filetape" aria-label="Tape">${option('', 'All tapes', wish.tape)}${mixed ? [option('real', 'Real tapes', wish.tape), option('practice', 'Practice tapes', wish.tape)] : ''}${serials.map(([s, n]) => option(s, n, wish.tape))}</select>
      <select id="fileshow" aria-label="Which files">${SHOW.map(([v, n]) => option(v, v ? `${n} (${number(a[v.replace('-', '_')])})` : n, wish.show))}</select></section>`,
    html`<div class="two"><section class="card">${filesTable()}</section><aside class="card beside ${file ? 'open' : ''}">${file ? fileCard() : folderCard()}</aside></div>`], true);
}
function filesTable() {
  const l = list_, crumbs = html`<div class="crumbs"><button class="link" data-enter="0">All files</button>${l.crumbs.map(c => html`${icon('right')}<button class="link" data-enter="${c.id}">${c.name}</button>`)}${l.files.some(canShow) ? viewButtons() : ''}<span class="soft push">${l.flat ? `${total(l.count, l.bytes)} found` : l.here ? total(l.here.files, l.here.bytes) : total(l.all.files, l.all.bytes)}</span></div>`;
  const hint = html`${l.flat && l.crumbs.length ? html`<p class="soft" style="margin-bottom:12px">Only in “${l.crumbs.at(-1).name}” and the folders in it. <button class="link" data-everywhere>Look everywhere</button></p>` : ''}${wish.show ? html`<p class="soft" style="margin-bottom:12px">${EXPLAIN[wish.show]}</p>` : ''}`;
  if (!l.files.length && !l.folders.length) return html`${crumbs}${hint}<p class="soft empty">${l.flat ? html`Nothing matches. <button class="link" data-clear>Clear the search and filters</button>` : 'Nothing here anymore.'}</p>`;
  const col = (id, name, cls) => ({ id, name, cls, sorted: wish.sort === id ? wish.down ? 'descending' : 'ascending' : 'none', title: html`<button class="link plain sort" data-sort="${id}">${name}${wish.sort === id ? wish.down ? ' ↓' : ' ↑' : ''}</button>` });
  const every = l.flat ? l.count : l.here ? l.here.files : l.all.files, box = (attribute, state, label, held) => html`<input type="checkbox" ${raw(attribute)} data-mark="${state}" aria-label="${label}" ${state === 'on' ? raw('checked') : ''} ${held ? html`disabled title="${HELD}"` : ''}>`;
  const pictures = view.pictures && l.files.some(canShow), every_ = l.flat ? `Select all ${count(every)} found` : `Select all ${count(every)}`;
  return html`${crumbs}${hint}${pictures && !l.folders.length ? html`<label class="row" style="justify-content:flex-start;gap:9px;margin:4px 0">${allBox('files', stateOf(l.picked, every), l.held ? HELD : every_, l.held)}<span class="soft">Select all</span></label>` : grid('files', [{ id: 'pick', name: '', fixed: 30, title: allBox('files', stateOf(l.picked, every), l.held ? HELD : every_, l.held) }, col('name', 'Name', ''), col('size', 'Size', 'num'), col('took', 'On tape', 'num hide'), col('modified', 'Changed', 'extra'), col('made', 'Put on tape', 'hide'), { id: 'tapes', name: 'Tapes', cls: 'hide', min: 120 }], html`
    ${l.folders.map(d => html`<tr data-key="d${d.id}"><td>${box(`data-wantin="${d.id}"`, stateOf(d.picked, d.files), `Pick everything in ${d.name} to restore`, d.held)}</td><td><span class="file">${icon(d.name.endsWith(':\\') ? 'drive' : 'folder')}<span class="beside-name"><button class="link plain" data-down="${d.id}"><b>${d.name}</b></button><small>${count(d.files)}</small></span></span></td><td class="num">${size(d.bytes)}</td><td class="num soft hide">${tookOf(d.took)}</td><td class="extra"></td><td class="soft hide">${day(d.made)}</td><td class="soft hide">${onTapes(d.tapes)}</td></tr>`)}
    ${(pictures ? [] : l.files).map(f => html`<tr data-key="f${f.id}" aria-selected="${file?.id === f.id}"><td>${box(`data-want="${f.id}"`, f.picked ? 'on' : 'off', `Pick ${f.name} to restore`, f.held)}</td><td><span class="file">${thumbOf(f) ? html`<img class="thumb" src="${thumbOf(f)}" alt="" loading="lazy">` : icon('file')}<span class="beside-name"><button class="link plain" data-file="${f.id}">${f.name}</button>${l.flat ? html`<small>${pathOf(f.folder)}</small>` : ''}${f.latest || wish.show === 'gone' ? '' : html`<small>Not in your latest backups</small>`}</span></span></td><td class="num">${size(f.size)}</td><td class="num soft hide">${tookOf(f.took)}</td><td class="soft extra">${day(f.modified)}</td><td class="soft hide">${day(f.made)}</td><td class="soft hide">${onTapes(f.tapes)}</td></tr>`)}`, 'files tight')}
    ${pictures ? picturesOf(l.files) : ''}${l.count > l.files.length ? html`<div class="row" style="margin-top:14px"><span class="soft">Showing ${number(l.files.length)} of ${count(l.count)}.</span>${wish.most < 5000 ? html`<button data-more>Show more</button>` : html`<span class="soft">Search or open a folder to narrow it down.</span>`}</div>` : ''}`;
}
/** What to do with the files that were picked, on either screen. */
function pickedCard() {
  const n = basketOf.size + taken.files, bytes = [...basketOf.values()].reduce((a, p) => a + p.size.bytes, taken.bytes);
  return n ? html`<div class="note plain ${taking ? 'counting' : ''}" style="margin-top:16px;display:block"><p><b>${count(n, basketOf.size ? 'item' : 'file')} picked to restore</b></p><p class="soft">${size(bytes)}</p>${taken.gone && taken.gone < taken.files ? html`<p class="soft" style="margin-top:6px">${taken.gone === 1 ? '1 of them isn’t' : `${number(taken.gone)} of them aren’t`} in your latest backups, maybe because you deleted ${taken.gone === 1 ? 'it' : 'them'}. <button class="link" data-ungone>Leave ${taken.gone === 1 ? 'it' : 'them'} out</button></p>` : ''}<div class="row" style="margin-top:10px"><button class="go" data-go="restore">Go to Restore</button><button data-unpick>Clear</button></div></div>` : '';
}
function folderCard() {
  const a = list_.all, d = list_.here;
  if (d) return html`<h2 class="path">${d.name}</h2>${d.path === d.name ? '' : html`<p class="soft" style="margin-top:4px">${pathOf(d.path)}</p>`}<dl class="lines" style="margin:8px 0"><div><dt>Holds</dt><dd>${total(d.files, d.bytes)}</dd></div>${tookRow(d.took)}<div><dt>Last new or changed file</dt><dd>${day(d.made)}</dd></div><div><dt>${d.tapes.length === 1 ? 'Tape' : 'Tapes'}</dt><dd>${d.tapes.map(nameOf).join(', ')}</dd></div></dl><p class="soft hint">This includes files that have since been deleted from your computer.</p><button data-newest="${d.id}" style="margin-top:14px">See it in Restore</button>${pickedCard()}`;
  return html`<h2>All your tapes</h2><dl class="lines" style="margin:8px 0"><div><dt>Total</dt><dd>${total(a.files, a.bytes)}</dd></div>${tookRow(a.took)}<div><dt>Tapes with files</dt><dd>${number(data.tapes.filter(t => t.used.files).length)} of ${number(data.tapes.length)}</dd></div>${SHOW.slice(1).map(([v, n]) => { const c = a[v.replace('-', '_')]; return html`<div><dt>${n}</dt><dd>${c ? html`<button class="link" data-show="${v}">${number(c)}</button>` : 'None'}</dd></div>`; })}</dl><p class="soft hint">Each file is counted once, at the size of its newest version. Click a file to see which tapes it’s on.</p><p class="soft hint">“On tape” is what’s left after the drive compresses a file. ${see('packed', 'How does OpenLTO know?')}</p>${pickedCard()}`;
}
function fileCard() {
  const f = file, thumb = thumbOf({ ...f, ...f.copies[0], id: f.id, name: f.name }), why = !thumb && canShow(f) && NO_PREVIEW[whyNot.get(f.id)], tapes = new Set(f.copies.map(c => c.tape)).size, versions = [...new Set(f.copies.map(c => `${c.size} ${c.modified}`))];
  return html`<div class="row" style="flex-wrap:nowrap;align-items:start"><h2 class="path">${f.name}</h2><button class="twist push" data-unfile aria-label="Close">${icon('bad')}</button></div>${thumb ? html`<img class="preview" src="${thumb}" alt="Preview of ${f.name}">` : ''}<p class="soft" style="margin-top:4px">${pathOf(f.folder)}</p>${why ? html`<p class="soft hint" style="margin:8px 0">${why}</p>` : ''}
    ${wish.folder !== f.folder_id || list_.flat ? html`<button class="link" data-enter="${f.folder_id}" style="margin-top:6px">Open this folder</button>` : ''}
    <p style="margin:14px 0 4px"><b>${tapes === 1 ? 'On 1 tape' : `On ${tapes} tapes`}${versions.length > 1 ? `, in ${versions.length} versions` : ''}</b></p>${f.latest ? '' : html`<p class="soft hint" style="margin-top:0">This file isn’t in your latest backups. It was deleted, moved or left out.</p>`}
    <ul class="copies">${f.copies.map(c => html`<li data-key="${c.tape}${c.path}"><div class="row"><b>${c.tape_name}</b>${c.real ? '' : html`<small>Practice tape</small>`}</div>${keptAt(c.tape)}<small>${c.job ? `${c.job}, ${when(c.made)}` : 'Written by another program'}<br>${size(c.size)}${c.took == null ? '' : `, about ${size(c.took)} on tape`}<br>Changed ${when(c.modified)}</small>${c.damaged ? tag('bad', 'Damaged on the tape') : ''}
      ${c.picked ? html`<div class="row">${tag('good', 'Picked')}${c.held ? html`<small>${HELD}</small>` : html`<button class="link" data-uncopy="${c.run}">Remove</button>`}</div>` : html`<button data-copy="${c.run}">Pick to restore</button>`}</li>`)}</ul>${pickedCard()}`;
}

/* ---------- picking files to restore ---------- */
let taker = Promise.resolve();
const HELD = 'You picked its folder on the Restore screen';
/** What was picked on the Restore screen. OpenLTO needs it to check the same files here. */
const placesOf = () => [...basketOf.values()].map(p => ({ tape: p.tape, path: p.path }));
/** Checks or unchecks files, one after the other. It can be every file on every tape. */
function take(what) {
  taking++; draw();
  taker = taker.then(async () => {
    try {
      const keys = [...basketOf.keys()], now = await call('pick_files', { drive: data.drive?.state === 'ready' && data.drive.tape?.serial || '', basket: placesOf(), ...what });
      now.dropped?.forEach(i => basketOf.delete(keys[i])); taken = now;
    } catch (e) { fail(e); }
    if (--taking) return;
    const id = file?.id;
    if (id) try { const f = await call('file', { id, basket: placesOf() }); if (file?.id === id) file = f; } catch { file = null; }
    if (view.screen === 'files') await lookUp(); else { await countTook(); draw(); }
  });
  return taker;
}
/** A file, or everything in a folder. With a tape chosen above the list, it's the copy on that tape. */
function wantFile(id, on) { const f = list_.files.find(f => f.id === id); if (f) f.picked = on; return take({ on, file: id, wish: { tape: wish.tape } }); }
function wantFolder(id, on) { const d = list_.folders.find(d => d.id === id); if (d) d.picked = on ? d.files : 0; return take({ on, wish: { folder: id, below: true } }); }
function wantAll(on) {
  list_.picked = on ? 1e12 : 0; list_.files.forEach(f => { f.picked = on; }); list_.folders.forEach(d => { d.picked = on ? d.files : 0; });
  return take({ on, wish: { ...asked(), below: true } });
}
const FILE_CLICKS = {
  // Folders that only hold one other folder are passed through on the way down.
  down: async v => { let last; do { last = v; await FILE_CLICKS.enter(v); if (list_?.here?.id === +v && !list_.files.length && list_.folders.length === 1) v = list_.folders[0].id; } while (v !== last); },
  enter: v => narrow({ folder: +v, text: '', type: '', tape: '', show: '', ...(wish.sort === 'modified' ? { sort: 'name', down: false } : {}) }).then(() => { $('#main').scrollTop = 0; }), file: v => showFile(+v), unfile: () => { file = null; draw(); },
  sort: v => narrow(wish.sort === v ? { down: !wish.down } : { sort: v, down: v !== 'name' }), more: () => { wish.most = Math.min(5000, wish.most * 5); lookUp(); }, everywhere: () => narrow({ folder: 0 }), clear: () => narrow({ text: '', type: '', tape: '', show: '' }), show: v => narrow({ show: v }),
  copy: v => take({ on: true, file: file.id, run: +v }), uncopy: v => take({ on: false, file: file.id, run: +v }), unpick: () => { basketOf.clear(); return take({ on: false, wish: { below: true } }); },
  ungone: () => take({ on: false, wish: { below: true, show: 'gone' } }), untake: (v, d) => take({ on: false, file: +v, run: +d.run }),
  newest: async v => { try { const p = await call('newest_place', { folder: +v }); view.query = ''; view.screen = 'restore'; await browse(); const b = backups.find(b => b.tape === p.tape && within2(p.path, b.path)); if (b) view.group = view.by === 'tape' ? b.tape_name : b.job; await openPlace(p.tape, p.path); } catch (e) { fail(e); } },
};

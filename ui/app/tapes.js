// The Tapes screen: every tape in a list, and the one that was picked beside it.
const TAPE_KINDS = { all: 'All tapes', real: 'Real tapes', practice: 'Practice tapes' };
/** What each column sorts by. Tapes without a value go last, whichever way it's sorted. */
const TAPE_ORDER = {
  name: t => t.name.toLowerCase(), verified: t => verifiedPart(t), grade: t => { const i = Object.keys(GRADES).indexOf(gradeOf(t)); return i < 0 ? null : i; }, holds: t => t.used.bytes, free: t => t.program ? null : t.free, written: t => t.written, kept: t => t.kept.toLowerCase() || null,
};
/** From the newest job with enough data, which can be a backup or a full test. */
const gradeOf = t => healthOf(t.serial)?.lately.grade || data.tested.find(x => x.serial === t.serial)?.grade;
/** Whether what OpenLTO wrote to a tape was read back: 1 for everything, .5 for some of it, 0 for nothing. */
const verifiedPart = t => !t.verified ? null : t.verified.damaged ? -1 : !t.verified.left ? 1 : t.verified.left < t.verified.all ? .5 : 0;
const verifiedWord = t => ({ 1: ['good', 'Yes'], .5: ['warn', 'Partly'], 0: ['warn', 'Not yet'], '-1': ['bad', 'Damaged files'] })[verifiedPart(t)];
const kindOf = t => t.program ? 'other' : t.used.files ? 'ours' : 'blank';

/** The tapes the list shows, in its order. */
function tapeList() {
  const words = view.tapeFind.toLowerCase().split(/\s+/).filter(Boolean), by = TAPE_ORDER[view.tapeSort], way = view.tapeDown ? -1 : 1;
  const found = data.tapes.filter(t => (view.tapeKind === 'all' || t.real === (view.tapeKind === 'real')) && words.every(w => `${t.name} ${t.serial} ${t.kept} ${t.notes} ${t.program}`.toLowerCase().includes(w)));
  return found.sort((a, b) => {
    const x = by(a), y = by(b);
    return x == null || y == null ? (x == null) - (y == null) : (typeof x === 'string' ? x.localeCompare(y, undefined, { numeric: true }) : x - y) * way || a.name.localeCompare(b.name, undefined, { numeric: true });
  });
}
/** One line about a tape in the drive that isn't in the list. The Drive screen says more about it. */
function newcomer() {
  const t = data.drive.tape, off = data.job || data.drive.in_use ? raw('disabled') : '';
  return html`<section class="card newcomer">${icon('drive')}<p><b>${t.label ? `“${t.label}”` : { blank: 'A new tape', test: 'Tape from an OpenLTO test' }[t.kind] || 'A tape'}</b> is in the drive and isn’t in your list yet.</p><div class="row">${t.kind === 'blank' || t.kind === 'test' ? html`<button class="go" data-ask="prepare" ${t.write_protected || !t.changeable ? raw('disabled') : off}>${t.kind === 'blank' ? 'Get it ready…' : 'Erase it for backups…'}</button>` : html`<button class="go" data-read ${off}>${t.kind === 'ltfs' ? 'Add to my tapes' : 'See what’s on it'}</button>`}<button data-go="drive">See the drive</button></div></section>`;
}
function tapesPage() {
  const add = html`<button data-ask="new">New practice tape…</button>`, about = 'Your real tapes, and practice tapes, which are folders on this computer that work the same way.', visitor = stranger() ? newcomer() : '';
  if (!data.tapes.length) return page([head('Tapes', about), visitor, html`<section class="card"><h2>No tapes yet</h2><p class="soft" style="margin:6px 0 14px">Make a practice tape to try OpenLTO. It only takes up as much space as the files you put on it.</p>${add}</section>`]);
  const list = tapeList(), t = current(), mixed = data.tapes.some(t => t.real) && data.tapes.some(t => !t.real);
  // An empty column for where they're kept would only take space from the names.
  const kept = data.tapes.some(t => t.kept), dated = kept ? 'extra' : 'hide';
  const col = (id, name, cls = '') => ({ id, name, cls, sorted: view.tapeSort === id ? view.tapeDown ? 'descending' : 'ascending' : 'none', title: html`<button class="link plain sort" data-tapesort="${id}">${name}${view.tapeSort === id ? view.tapeDown ? ' ↓' : ' ↑' : ''}</button>` });
  const filters = data.tapes.length > 7 || view.tapeFind || view.tapeKind !== 'all' ? html`<div class="row" style="margin-bottom:10px"><input type="search" id="tapefind" placeholder="Search by name, serial number, place or notes" aria-label="Search your tapes" value="${view.tapeFind}" autocomplete="off" style="flex:1;min-width:180px">${mixed || view.tapeKind !== 'all' ? html`<select id="tapekind" aria-label="Which tapes to show" style="width:auto">${Object.entries(TAPE_KINDS).map(([v, n]) => html`<option value="${v}" ${view.tapeKind === v ? raw('selected') : ''}>${n}</option>`)}</select>` : ''}</div>` : '';
  return page([head('Tapes', about, add), visitor, html`<div class="two"><section class="card">${filters}${list.length ? grid('tapes', [col('name', 'Name'), col('verified', 'Verified'), col('grade', 'Grade'), col('holds', 'Holds', 'num'), col('free', 'Free', 'num'), col('written', 'Last written', dated), kept && { ...col('kept', 'Where you keep it', 'hide'), min: 130 }].filter(Boolean), list.map(x => html`<tr data-key="${x.serial}" data-row="${x.serial}" aria-selected="${x === t}">
      <td><span class="file">${icon(x.real ? 'tapes' : 'folder')}<span class="beside-name"><button class="link plain" data-tape="${x.serial}"><b>${x.name}</b></button>${[inDrive(x) && 'In the drive', !x.real && 'Practice', x.program && 'Only for restoring'].filter(Boolean).map(s => html`<small>${s}</small>`)}${x.key ? html`<span class="look-at key" title="Encrypted with key ${keyName(x.key)}">${icon('lock')}</span>` : ''}${healthOf(x.serial)?.notes.length ? html`<span class="look-at" title="${shortNotes(healthOf(x.serial)).join('. ')}">${icon('warn')}</span>` : ''}</span></span></td>
      <td>${verifiedWord(x) ? html`<span class="grade ${verifiedWord(x)[0]}">${verifiedWord(x)[1]}</span>` : html`<span class="soft">–</span>`}</td><td>${gradeOf(x) ? html`<span class="grade ${GRADES[gradeOf(x)][0]}">${GRADES[gradeOf(x)][1]}</span>` : html`<span class="soft">${x.real ? 'Not yet' : '–'}</span>`}</td><td class="num">${x.used.files ? size(x.used.bytes) : 'Empty'}</td><td class="num">${x.program ? '–' : size(x.free)}</td><td class="soft ${dated}">${x.written ? day(x.written) : 'Never'}</td>${kept ? html`<td class="soft hide path">${x.kept}</td>` : ''}</tr>`), 'files tight tapelist')
      : html`<p class="soft empty">No tape matches that.</p>`}<p class="soft" style="margin-top:10px">${list.length < data.tapes.length ? `${number(list.length)} of ${count(data.tapes.length, 'tape')}` : count(list.length, 'tape')}, with ${size(list.reduce((n, t) => n + t.used.bytes, 0))} on ${list.length === 1 ? 'it' : 'them'}</p></section>${tapeCard(t)}</div>`]);
}
function tapeCard(t) {
  const row = (name, value) => html`<div><dt>${name}</dt><dd class="path">${value}</dd></div>`, h = healthOf(t.serial), grade = gradeOf(t), off = data.job || !atHand(t) ? raw('disabled') : '', v = t.verified, part = verifiedPart(t);
  const told = v && { 1: `Yes${v.when ? `, ${day(v.when)}` : ''}`, .5: `${number(v.all - v.left)} of ${count(v.all, 'backup')}`, 0: 'Not yet', '-1': `${count(v.damaged)} ${v.damaged === 1 ? 'is' : 'are'} damaged` }[part];
  return html`<aside class="card beside"><div class="row" style="gap:12px;flex-wrap:nowrap"><span class="mini">${cartridge({ kind: kindOf(t), full: t.used.bytes / t.capacity })}</span><h2 class="path">${t.name}</h2></div><dl class="lines close" style="margin:10px 0">
      ${row('Holds', t.used.files ? `${count(t.used.files)}, ${size(t.used.bytes)}` : 'Nothing')}${t.program ? row('Written by', t.program) : html`${t.real && t.used.files ? row('Space used', size(t.capacity - t.free)) : ''}${row('Free', `${size(t.free)} of ${size(t.capacity)}`)}`}${told ? row('Verified', word(verifiedWord(t)[0], told)) : ''}${grade ? row('Grade', GRADES[grade][1]) : ''}${row('Last written', when(t.written))}${row('Serial number', t.serial)}${t.key ? row('Encryption', `Key ${keyName(t.key)}`) : ''}${t.real ? row('In the drive', inDrive(t) ? 'Yes' : 'No') : ''}${row('Where you keep it', t.kept || 'Not filled in')}</dl>
    ${t.notes ? html`<p class="notes path">${t.notes}</p>` : ''}<div class="row" style="gap:4px 18px;margin-bottom:12px">${h ? html`<button class="link" data-health="${t.serial}">See its history…</button>` : ''}<button class="link" data-ask="describe">${t.kept || t.notes ? 'Change your notes…' : 'Add where you keep it…'}</button></div>
    ${h?.notes.length ? html`<div class="stack" style="margin-bottom:12px">${noteTexts(h).map(([kind, text]) => note(kind, text))}</div>` : ''}
    ${t.program ? html`<p class="soft" style="margin-bottom:10px">This tape is in another program’s own format. OpenLTO can restore files from it, but can’t add to it.</p>` : ''}${t.cut_off ? note('warn', 'The last backup to this tape was cut off. The files that were already written are safe, and the next backup continues after them.') : ''}
    <div class="row" style="margin-top:14px">${t.used.files ? html`${v?.left ? html`<button class="go" data-verifytape="${t.serial}" title="Reads back everything on this tape that hasn’t been verified yet" ${off}>Verify now</button>` : ''}<button class="${v?.left ? '' : 'go'}" data-browse="${t.serial}">Browse files</button>${part === 0 ? '' : html`<button data-check="${t.serial}" ${off}>Check every file</button>`}` : t.program ? '' : html`<button class="go" data-use="${t.serial}">Use for a backup</button>`}${t.used.files ? html`<button data-copytape="${t.serial}" ${data.job ? raw('disabled') : ''}>Copy to another tape…</button>` : ''}<button data-rename="${t.serial}">Rename…</button><button data-print="${t.serial}">Print a label…</button><button data-ask="erase" ${off}>Erase…</button><button data-ask="remove" ${data.job && !data.job.need ? raw('disabled') : ''}>${t.real ? 'Remove from list…' : 'Delete…'}</button></div></aside>`;
}
/** Everything else goes by a tape's serial number, so it can be renamed at any time. */
function renameDialog(serial) {
  const t = data.tapes.find(t => t.serial === serial); if (!t) return;
  const more = t.program ? 'Nothing on the tape changes. Only OpenLTO uses the new name.' : t.real ? 'Other programs may show the old name until your next backup to this tape.' : '';
  dialog(html`<form data-named="${serial}"><h2>Rename “${t.name}”</h2><p>Its files, backups and history stay as they are. ${more}${t.real ? ' If you printed a label for it, print a new one.' : ''}</p><label for="tapename"><b>New name</b></label><input type="text" id="tapename" maxlength="60" autocomplete="off" value="${t.name}" style="margin-top:6px"><p id="nameerror" role="alert" style="color:var(--bad);margin-top:8px"></p><div class="row"><button type="button" data-close>Cancel</button><button class="go">Rename</button></div></form>`);
  $('#tapename').select();
}
async function renameTape(form) {
  const button = $('button.go', form), old = data.tapes.find(t => t.serial === form.dataset.named)?.name;
  button.disabled = true;
  // The dialog stays open, so that the name can be corrected.
  try { await call('rename_tape', { tape: form.dataset.named, name: $('#tapename').value }); } catch (e) { button.disabled = false; $('#nameerror').textContent = String(e.message || e).replaceAll('\'', '’').replace(/"([^"]*)"/g, '“$1”'); return; }
  if (view.group === old) view.group = '';
  $('#dialog').close(); list_ = null; file = null; found = null;
  await refresh();
  for (const p of basketOf.values()) p.tape_name = data.tapes.find(t => t.serial === p.tape)?.name || p.tape_name;
  await look(true);
}
/** A real tape only leaves the list. A practice tape is deleted. */
async function askRemove() {
  const t = current(), jobs = data.jobs.filter(j => j.tape === t.serial || j.second === t.serial).map(j => `“${j.name}”`), full = t.used.files > 0, needed = full ? await neededBy(t.serial) : '', typed = !t.real && full;
  const uses = jobs.length ? html`<p>${jobs.length > 3 ? `${number(jobs.length)} saved backups go` : `${jobs.join(' and ')} ${jobs.length === 1 ? 'goes' : 'go'}`} to this tape. Pick another tape for ${jobs.length === 1 ? 'it' : 'them'} before you run ${jobs.length === 1 ? 'it' : 'them'} again.</p>` : '';
  dialog(html`<form data-remove="${t.serial}"><h2>${t.real ? `Remove “${t.name}” from the list?` : `Delete “${t.name}”?`}</h2>
    ${t.real ? html`<p><b>Nothing on the tape changes.</b> ${full ? `Its ${count(t.used.files)} won’t show up in Files and Restore anymore. ` : ''}To bring the tape back, put it in the drive and add it again.${t.kept || t.notes ? ' Your notes about it will be gone.' : ''}</p>` : html`<p>${full ? html`<b>It holds ${count(t.used.files)}, ${size(t.used.bytes)}. They’ll be deleted with it, and it can’t be undone.</b>` : 'It’s empty, so you won’t lose anything.'}</p>`}${needed}${uses}
    ${typed ? html`<label for="typed"><b>Type “${t.name}” to go ahead</b></label><input type="text" id="typed" data-must="${t.name}" autocomplete="off" style="margin-top:6px">` : ''}
    <div class="row"><button type="button" data-close>Cancel</button><button class="${t.real ? 'go' : 'danger'}" id="erase" ${typed ? raw('disabled') : ''}>${t.real ? 'Remove from list' : 'Delete'}</button></div></form>`);
}
async function removeTape(form) {
  const tape = form.dataset.remove;
  await call('remove_tape', { tape, typed: $('#typed')?.value ?? '' });
  $('#dialog').close(); view.tape = ''; shown = null; file = null; found = null;
  if (plan.tape === tape) plan.tape = '';
  if (plan.second === tape) plan.second = '';
  if (wish.tape === tape) wish.tape = '';
  for (const [k, p] of basketOf) if (p.tape === tape) basketOf.delete(k);
  await refresh();
}
const TAPE_CLICKS = {
  rename: renameDialog,
  tapesort: id => { if (view.tapeSort === id) view.tapeDown = !view.tapeDown; else (view.tapeSort = id, view.tapeDown = ['holds', 'free', 'written'].includes(id)); draw(); },
};

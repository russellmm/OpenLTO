// Labels for tapes, and a sheet that says what's on one, to print.
const SHEETS = [['label', 'Cartridge label', '78 × 17 mm, for the front of the cartridge'], ['card', 'Card for the case', '100 × 100 mm, with the main folders'], ['contents', 'Contents sheet', 'A full page with every backup and folder']];
let sheetOf = null, sheetKind = 'card'; // the tape that's being printed, with what's on it
const facts = t => [['Serial number', t.serial], ['Holds', t.used.files ? `${count(t.used.files)}, ${size(t.used.bytes)}` : 'Nothing yet'], ['Last written', t.written ? day(t.written) : 'Never'], t.key && ['Encrypted', `Key ${keyName(t.key)}`], t.kept && ['Location', t.kept]].filter(Boolean);
/** The most important folders as lines, and how many there are besides. */
function folderLines(most) {
  const list = sheetOf.folders, rest = list.length - most;
  return html`<table>${list.slice(0, most).map(f => html`<tr><td>${f.path}</td><td>${count(f.files)}</td><td>${size(f.bytes)}</td></tr>`)}</table>${rest > 0 ? html`<p>And ${count(rest, 'more folder')}.</p>` : ''}`;
}
function sheet(kind) {
  const t = sheetOf.tape, name = html`<b class="name">${t.name}</b>`;
  if (kind === 'label') return html`<div class="sheet label">${name}<span>${t.serial}${t.key ? ' · Encrypted' : ''}</span><span>${t.written ? day(t.written) : ''}</span></div>`;
  if (kind === 'card') return html`<div class="sheet card-sheet">${name}<dl>${facts(t).map(([a, b]) => html`<dt>${a}</dt><dd>${b}</dd>`)}</dl>${sheetOf.folders.length ? folderLines(9) : ''}</div>`;
  return html`<div class="sheet contents">${name}<dl>${facts(t).map(([a, b]) => html`<dt>${a}</dt><dd>${b}</dd>`)}</dl>${t.notes ? html`<p>${t.notes}</p>` : ''}
    ${sheetOf.backups.length ? html`<h2>Backups</h2><table>${sheetOf.backups.map(b => html`<tr><td>${b.job}</td><td>${when(b.when)}</td><td>${count(b.size.files)}, ${size(b.size.bytes)}${b.changes_only ? ' (changes only)' : ''}</td></tr>`)}</table>` : ''}${sheetOf.folders.length ? html`<h2>Folders</h2>${folderLines(400)}` : ''}<p class="foot">Printed on ${day(Date.now() / 1000)} with OpenLTO</p></div>`;
}
async function printDialog(serial) {
  const tape = data.tapes.find(t => t.serial === serial);
  try { sheetOf = { tape, folders: await call('tape_folders', { tape: serial }), backups: (await call('backups')).filter(b => b.tape === serial) }; } catch (e) { return fail(e); }
  showSheet();
}
const showSheet = () => dialog(html`<h2>Print for “${sheetOf.tape.name}”</h2><div class="sheets" role="group" aria-label="What to print">${SHEETS.map(([id, name, text]) => html`<button data-sheet="${id}" aria-pressed="${sheetKind === id}"><b>${name}</b><small>${text}</small></button>`)}</div><div class="paper">${sheet(sheetKind)}</div>${sheetKind === 'contents' ? '' : html`<p class="soft" style="margin:10px 0 0">In the print window, set the scale to 100% so the size is right.</p>`}<div class="row"><button data-close>Close</button><button class="go" data-printnow>Print…</button></div>`, true);
const LABEL_CLICKS = {
  print: printDialog, sheet: v => { sheetKind = v; showSheet(); },
  printnow: () => { $('#print').innerHTML = piece(sheet(sheetKind)); window.print(); },
};
// It could be a key, and the next thing somebody prints isn't this.
addEventListener('afterprint', () => { $('#print').innerHTML = ''; });

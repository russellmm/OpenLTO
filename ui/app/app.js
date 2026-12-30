// What happens when somebody clicks, and keeping up with what OpenLTO is doing.
let data = null;
const view = { screen: 'overview', making: false, step: 0, part: 'folders', find: '', tape: '', tapeSort: 'name', tapeDown: false, tapeFind: '', tapeKind: 'all', query: '', by: 'job', group: '', to: 'original', folder: '', existing: 'both', help: '', helpFind: '' };

function draw() {
  if (!data) return;
  const theme = data.settings.theme === 'system' ? matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light' : data.settings.theme;
  document.documentElement.dataset.theme = theme;
  const j = data.job;
  show($('#nav'), html`<div class="logo"><svg viewBox="0 0 28 28" aria-hidden="true"><rect width="28" height="28" rx="7" fill="#5b3a70"/><circle cx="14" cy="14" r="8" fill="none" stroke="#fff" stroke-width="2.4"/><circle cx="14" cy="14" r="2.4" fill="#fff"/></svg><span>OpenLTO</span></div>${SCREENS.map(([id, name]) => html`<button data-go="${id}" title="${name}" ${view.screen === id || id === 'tools' && view.screen === 'space' ? raw('aria-current="page"') : ''}>${icon(id)}<span>${name}</span></button>`)}${j ? html`<div class="now" data-key="now"><b>${j.kind === 'test' ? 'Testing the drive' : j.kind === 'restore' ? 'Restoring your files' : j.kind === 'copy' ? `Copying ${j.name}` : `${j.kind === 'check' && j.part ? 'Verifying' : j.kind === 'check' || j.step === 'checking' ? 'Checking' : 'Backing up'} ${j.name}`}</b><div class="meter" style="margin:7px 0"><i style="width:${share(j) * 100}%"></i></div><span class="soft">${j.need ? 'Waiting for a tape' : j.seconds_left == null ? 'Working…' : `${time(j.seconds_left)} left`}</span></div>` : ''}`);
  show($('#main'), html`<div data-key="${view.screen}">${PAGES[view.screen]()}</div>`);
  if (listed && $('#dialog').open) show($('#dialog'), listed());
  fitLists();
  $$('[data-mark]').forEach(x => { x.indeterminate = x.dataset.mark === 'some'; });
}
const go = screen => { view.screen = screen; if (screen === 'help') view.help = view.helpFind = ''; draw(); $('#main').scrollTop = 0; if (screen === 'restore') browse(); if (screen === 'files') lookUp(); if (screen === 'settings') loadDataState(); };

/* ---------- keeping up ---------- */
let polling = false;
async function refresh() { const { drive, safety, plans } = data || {}; data = { ...await call('everything'), drive, safety, plans }; if (data.job) follow(); draw(); count2(); }
/** How many files are on two tapes. It's asked again while OpenLTO is still going through a list that has changed. */
let count2ing = false;
async function count2() {
  if (count2ing) return;
  count2ing = true;
  try { do { if (data.safety?.busy) await new Promise(r => setTimeout(r, 700)); data.safety = await call('safety'); draw(); } while (data.safety.busy); } catch (e) { console.error(e); }
  count2ing = false;
}
/** Asks how the drive is, every few seconds while nothing else is going on. */
let asking = null;
/** `again` is for right after something ended: an answer that was already on its way may be from before that. */
async function look(again) {
  if (!data || asking && !again) return;
  while (asking) await asking;
  asking = call('drive').then(d => { data.drive = d; draw(); }, e => console.error(e)).then(() => { asking = null; });
  await asking;
  await plans();
}
/** Which backups start by themselves soon. One that has just started shows up this way, too. */
async function plans() {
  if (!data) return;
  try { data.plans = { ...await call('plans'), at: Date.now() }; } catch (e) { return console.error(e); }
  if (data.plans.busy && !data.job && !polling) await refresh(); else draw();
}
setInterval(() => { if (!document.hidden && data?.plans?.coming) draw(); }, 1000);
setInterval(() => { if (!document.hidden) look(); }, 5000);
async function follow() {
  if (polling) return;
  polling = true;
  try {
    for (;;) {
      await new Promise(r => setTimeout(r, 400));
      const j = await call('job');
      if (!j) break;
      data.job = j; draw();
    }
  } catch (e) { fail(e); }
  polling = false;
  await refresh();
  look(true); compare();
  file = null;
  if (view.screen === 'restore') browse(); else if (view.screen === 'files') lookUp();
}
/** Something with the tape that takes a minute or two and can't be stopped halfway. */
async function meanwhile(title, text, name, args) {
  dialog(html`<h2>${title}</h2><p>${text}</p><div class="bar busy" role="progressbar" aria-label="Working"><i></i></div>`);
  $('#dialog').dataset.stay = '';
  try { return await call(name, args); } finally { delete $('#dialog').dataset.stay; await refresh(); await look(true); }
}
/** Asks for something that takes a while, and shows how it goes. */
async function start(name, args) {
  try { await call(name, args); await refresh(); go('overview'); return true; } catch (e) { fail(e); return false; }
}

/* ---------- dialogs ---------- */
function dialog(content, wide) {
  const d = $('#dialog'); listed = null;
  d.className = wide ? 'wide' : '';
  d.innerHTML = piece(content);
  if (!d.open) d.showModal();
}
const fail = e => dialog(html`<h2>That didn’t work</h2><p>${typeof e === 'string' ? e : e.message || 'OpenLTO didn’t say why.'}</p><div class="row"><button class="go" data-close>OK</button></div>`);
/** A dialog isn't drawn again by itself, but its list has to be while somebody drags a column. */
let listed = null;
const list = (title, text, columns, lines) => {
  const now = listed = () => html`<h2>${title}</h2><p>${text}</p><div class="scroll">${grid(columns[2] ? 'out' : 'problems', columns.map((name, i) => ({ id: ['what', 'why', 'size'][i], name, cls: i === 2 ? 'num' : '' })), lines, 'tight')}</div><div class="row"><button class="go" data-close>Done</button></div>`;
  dialog(now(), true);
  listed = now;
};
const troubles = l => l.map(p => html`<tr><td>${pathOf(p.path)}</td><td class="soft">${p.what}</td></tr>`);
const ASK = {
  out: () => list('What’s left out', `These won’t be on the tape.${sum.more_out ? ` This list shows the ${sum.left_out.length} largest of ${number(sum.left_out.length + sum.more_out)}.` : ''}`, ['What', 'Why', 'Size'], sum.left_out.map(o => html`<tr><td>${pathOf(o.what)}<br><small>${count(o.amount.files)}</small></td><td class="soft">${o.why}</td><td class="num">${size(o.amount.bytes)}</td></tr>`)),
  unreadable: () => list('What can’t be read', `The rest is backed up without these.${sum.problem_count > sum.problems.length ? ` These are the first ${sum.problems.length} of ${number(sum.problem_count)}.` : ''}`, ['File or folder', 'Why'], troubles(sum.problems)),
  stop: () => dialog(html`<h2>Stop now?</h2><p>${{ backup: 'OpenLTO finishes with the tape safely first. Files that are already finished stay on the tape and can be restored.', restore: 'The files that are already restored stay where they are.', check: 'Nothing on the tape changes.', copy: 'Nothing on the old tape changes. The new tape is incomplete, so you’ll have to erase it before you try again.', test: 'OpenLTO first erases the test data, which takes about 3 minutes.' }[data.job?.kind] || ''}</p><div class="row"><button data-close>Keep going</button><button class="go" data-stop>Stop</button></div>`),
  lost: () => { const n = data.job?.need; if (n) dialog(html`<h2>Go on without “${n.name}”?</h2><p>${count(n.left.files)}, ${size(n.left.bytes)}, ${n.left.files === 1 ? 'is' : 'are'} only restored from that tape. OpenLTO restores everything else, and lists what’s missing.</p><div class="row"><button data-close>Go back</button><button class="go" data-lost>Continue without it</button></div>`); },
  new: () => dialog(html`<form data-make><h2>New practice tape</h2><p>It’s a folder on this computer that works like a tape. It only takes up as much space as the files you put on it.</p><label for="tapename"><b>Name</b></label><input type="text" id="tapename" maxlength="60" autocomplete="off" value="${`Practice ${data.tapes.length + 1}`}" style="margin:6px 0 14px"><label for="tapesize"><b>How much it can hold</b></label><select id="tapesize" style="margin-top:6px">${[[10, '10 GB'], [100, '100 GB'], [500, '500 GB'], [2500, '2.5 TB, like a real LTO-6 tape']].map(([v, n]) => html`<option value="${v}" ${v === 100 ? raw('selected') : ''}>${n}</option>`)}</select><div class="row"><button type="button" data-close>Cancel</button><button class="go">Make tape</button></div></form>`),
  erase: async () => { const t = current(), needed = await neededBy(t.serial); dialog(html`<form data-erase="${t.serial}"><h2>Erase “${t.name}”?</h2><p>${t.used.files ? `It holds ${count(t.used.files)}, ${size(t.used.bytes)}. Erasing deletes them all, and this can’t be undone.` : 'It’s empty, so you won’t lose anything.'}</p>${needed}<label for="newtapename"><b>New name</b></label><input type="text" id="newtapename" maxlength="60" autocomplete="off" value="${t.name}" style="margin:6px 0 14px">${t.real ? encryptPart(t.key) : ''}<label for="typed"><b>Type “${t.name}” to go ahead</b></label><input type="text" id="typed" data-must="${t.name}" autocomplete="off" style="margin-top:6px"><div class="row"><button type="button" data-close>Cancel</button><button class="danger" id="erase" disabled>Erase tape</button></div></form>`); },
};
/** A warning, if backups on other tapes don't work without this one. */
async function neededBy(tape) {
  const n = await call('needed_by', { tape }).catch(() => null);
  return n?.backups ? html`<div style="margin-bottom:14px">${note('warn', `${count(n.backups, 'backup')} on ${n.tapes.map(t => `“${t}”`).join(', ')} ${n.backups === 1 ? 'needs' : 'need'} the files on this tape. Without it, ${n.backups === 1 ? 'it' : 'they'} can’t be restored completely.`)}</div>` : '';
}
ASK.test = askTest; ASK.remove = askRemove;
ASK.prepare = async () => {
  const t = data.drive.tape, blank = t.kind === 'blank', key = t.label || t.serial, needed = blank ? '' : await neededBy(t.serial);
  dialog(html`<form data-prepare="${t.serial}"><h2>${blank ? 'Get this tape ready' : `Erase ${t.label ? `“${t.label}”` : 'this tape'}?`}</h2><p>${blank ? 'It takes a minute or two.' : 'Everything on it will be erased, and this can’t be undone. It takes a minute or two.'}</p>${needed}<label for="newtapename"><b>${blank ? 'Name' : 'New name'}</b></label><input type="text" id="newtapename" maxlength="60" autocomplete="off" placeholder="Photos 1" style="margin:6px 0 14px">${encryptPart(t.key)}${blank ? '' : html`<label for="typed"><b>Type “${key}” to go ahead</b></label><input type="text" id="typed" data-must="${key}" autocomplete="off" style="margin-top:6px">`}<div class="row"><button type="button" data-close>Cancel</button><button class="${blank ? 'go' : 'danger'}" id="erase" ${blank ? '' : raw('disabled')}>${blank ? 'Get it ready' : 'Erase tape'}</button></div></form>`);
};
ASK.describe = () => { const t = current(); dialog(html`<form data-describe="${t.serial}"><h2>Notes on “${t.name}”</h2><p>Notes are only saved on this computer, not on the tape.</p><label for="kept"><b>Where you keep it</b></label><input type="text" id="kept" maxlength="200" autocomplete="off" placeholder="Shelf 2, or the safe" value="${t.kept}" style="margin:6px 0 14px"><label for="notes"><b>Anything else</b></label><textarea id="notes" maxlength="5000" rows="4" style="margin-top:6px">${t.notes}</textarea><div class="row"><button type="button" data-close>Cancel</button><button class="go">Save</button></div></form>`); };
ASK.export = () => {
  const l = list_, few = l.flat ? l.count : l.here?.files ?? 0, some = l.flat || l.here, option = (v, on, title, text) => html`<label class="opt"><input type="radio" name="rows" value="${v}" ${on ? raw('checked') : ''}><span><b>${title}</b><small>${text}</small></span></label>`;
  dialog(html`<form data-save><h2>Save as a spreadsheet</h2><p>Creates an Excel file with one row per file, including its folder, size, dates, tapes and where you keep them. A second sheet lists your tapes.</p>${some ? html`${option('some', true, l.flat ? 'Only the files you found' : `Only “${l.here.name}”`, count(few))}${option('all', false, 'Every file on your tapes', count(l.all.files))}` : ''}
    ${window.__TAURI__ ? '' : html`<input type="text" id="place" placeholder="Where to save it" aria-label="Where to save it">`}<div class="row"><button type="button" data-close>Cancel</button><button class="go">Save…</button></div></form>`);
};
async function saveList(form) {
  const only = $('[name=rows]:checked', form)?.value === 'some', name = `Files on tape ${new Date().toLocaleDateString('sv')}.xlsx`, wish_ = only ? { ...asked(), below: true } : { below: true };
  const path = window.__TAURI__ ? await call('choose_file', { name }) : $('#place', form).value;
  if (!path) return;
  dialog(html`<h2>Saving the list…</h2><p>With hundreds of thousands of files, this takes a minute or so.</p><div class="bar busy" role="progressbar" aria-label="Working"><i></i></div>`);
  $('#dialog').dataset.stay = '';
  let done;
  try { done = await call('save_list', { wish: wish_, path }); } finally { delete $('#dialog').dataset.stay; }
  dialog(html`<h2>The list is saved</h2><p>${count(done.files)}, in ${pathOf(done.path)}</p><div class="row"><button class="go" data-close>Done</button></div>`);
}
/** The tape that's open on the Tapes screen. */
const current = () => data.tapes.find(t => t.serial === view.tape) || tapeList()[0] || data.tapes[0];
/** The window calls this when somebody closes it in the middle of something. */
function closing() {
  if ('stay' in $('#dialog').dataset) return;
  if (!data?.job) return dialog(html`<h2>OpenLTO is busy with a tape</h2><p>This only takes a minute or two and can’t be stopped halfway. Close the window when it’s done.</p><div class="row"><button class="go" data-close>OK</button></div>`);
  dialog(html`<h2>OpenLTO is still working</h2><p>If you stop it now, it finishes with the tape safely first. Then you can close the window.</p><div class="row"><button data-close>Keep going</button><button class="go" data-stop>Stop</button></div>`);
}

/* ---------- restoring ---------- */
async function browse() {
  try { backups = await call('backups'); opening = false; taken = await call('picked_files'); await countTook(); if (!view.group && backups.length) view.group = view.by === 'tape' ? backups[0].tape_name : backups[0].job; draw(); } catch (e) { fail(e); }
}
/** How many files each of these has that were picked on the Files screen. */
async function tookIn(tape, entries) {
  const places = entries.map(e => ({ tape: e.tape ?? tape, path: e.path }));
  if (!taken.files || !places.length) return new Map();
  const n = await call('picked_in', { places });
  return new Map(places.map((p, i) => [keyOf(p.tape, p.path), n[i]]).filter(p => p[1]));
}
/** The same for the list that's on the screen. */
async function countTook() {
  const list = view.query.trim() ? found?.hits : shown?.entries;
  try { const n = await tookIn(shown?.tape, list || []); if (list === (view.query.trim() ? found?.hits : shown?.entries)) took = n; } catch (e) { fail(e); }
}
/** What's picked on the Restore screen, or unchecked there, isn't picked a second time on the Files screen. */
function untake(places) {
  places.forEach(p => took.delete(keyOf(p.tape, p.path)));
  if (taken.files || taking) take({ on: false, places });
}
/** Opens a folder on a tape. Folders that only hold one other folder are passed through. */
let going = 0;
async function openPlace(tape, path) {
  const mine = ++going;
  try {
    const run = backups.find(b => b.tape === tape && within2(path, b.path)), names = new Map(shown?.tape === tape ? shown.trail.map(c => [c.path, c.name]) : []);
    let c = await call('contents', { tape, path });
    if (run && path === run.path) while (c.entries.length === 1 && !c.entries[0].file) { path = c.entries[0].path; names.set(path, c.entries[0].name); c = await call('contents', { tape, path }); }
    // Somebody clicked another one in the meantime.
    if (mine !== going) return;
    const n = await tookIn(tape, c.entries);
    if (mine !== going) return;
    took = n; shown?.entries.forEach(e => names.set(e.path, e.name));
    const parts = path.split('/'), from = run ? run.path.split('/').length : 1, trail = [];
    for (let n = from; n <= parts.length; n++) { const p = parts.slice(0, n).join('/'); trail.push({ path: p, name: n === from && run ? run.job : names.get(p) || (n === from + 1 && /^[A-Z]$/.test(parts[n - 1]) ? parts[n - 1] + ':' : parts[n - 1]) }); }
    shown = { tape, path, trail, ...c }; view.query = ''; $('#query') && ($('#query').value = '');
    draw();
  } catch (e) { if (mine === going) fail(e); }
}
let typing;
function later(work) { clearTimeout(typing); typing = setTimeout(work, 250); }
/** Finds nothing if it doesn't work, and says why. */
const looked_ = (name, text) => call(name, { text }).catch(e => { fail(e); return { hits: [], count: 0 }; });
const search = () => later(async () => { const q = view.query; if (!q.trim()) return; const r = await looked_('search', q); if (q === view.query) { found = r; await countTook(); draw(); } });
const find = () => later(async () => { const q = view.find; if (!q.trim()) return; const r = await looked_('find', q); if (q === view.find) { hits = r; draw(); } });

/* ---------- clicks ---------- */
const CLICKS = {
  ...FILE_CLICKS, ...TOOL_CLICKS, ...TAPE_CLICKS, ...HEALTH_CLICKS, ...KEY_CLICKS, ...PREVIEW_CLICKS, ...SPACE_CLICKS, ...LABEL_CLICKS, ...COPY_CLICKS, ...DATA_CLICKS, ...WEB_CLICKS, ...HELP_CLICKS,
  // Clicked again, the menu leads back to the list.
  go: v => { if (v === 'backup') { if (view.screen === 'backup') view.making = false; if (!folders.has('')) open(''); } go(v); }, allbackups: () => { view.making = false; go('backup'); }, goon: () => { view.making = true; go('backup'); }, ask: v => ASK[v](), close: () => $('#dialog').close(), stop: async () => { $('#dialog').close(); await call('stop'); if (data.job) { data.job.stopping = true; draw(); } },
  new: () => { view.making = true; plan = { ...fresh(), check: data.settings.check }; view.step = 0; view.part = 'folders'; view.find = ''; recount(); open(''); go('backup'); },
  part: v => { view.part = v; draw(); }, step: v => { view.step = +v; draw(); }, retry: v => open(v), open: v => { opened.has(v) ? (opened.delete(v), draw()) : (opened.add(v), open(v)); },
  unrule: (v, d) => { v === 'types' ? plan.types.delete(d.value) : plan.names.splice(plan.names.indexOf(d.value), 1); recount(); },
  start: () => start('backup', { ...planned(), fresh: plan.again }).then(ok => { if (ok) { plan.saved = true; plan.again = false; view.step = 0; view.making = false; } }),
  savejob: async () => { try { await call('save_backup', planned()); plan.saved = true; view.making = false; await refresh(); await plans(); go('backup'); } catch (e) { fail(e); } },
  day: v => { const d = plan.when.days, n = +v; plan.when.days = d.includes(n) ? d.filter(x => x !== n) : [...d, n].sort(); draw(); },
  startnow: async () => { await call('start_now'); await plans(); }, notnow: async () => { await call('not_now'); await plans(); },
  job: v => { const b = data.jobs.find(j => j.name === v); if (b.elsewhere) return elsewhere(b); load(data.jobs.find(j => j.name === v)); view.making = true; view.step = 0; view.part = 'folders'; open(''); go('backup'); },
  run: v => { const j = data.jobs.find(j => j.name === v); if (j.elsewhere) return elsewhere(j); start('backup', { name: j.name, wanted: j.wanted, tape: j.tape, second: j.second, check: j.check, everything: j.everything, when: j.when }); },
  later: async () => { try { await call('next_tape', { tape: '' }); } catch (e) { fail(e); } }, single: () => { wish = { ...all(), show: 'one-tape' }; list_ = null; file = null; go('files'); },
  forget: forgetDialog, forgetnow: async name => { try { await call('forget_job', { name }); if (plan.name === name) { plan = { ...fresh(), check: data.settings.check }; view.making = false; recount(); } $('#dialog').close(); await refresh(); await plans(); } catch (e) { fail(e); } },
  lost: async () => { $('#dialog').close(); try { await call('next_tape', { tape: '' }); } catch (e) { fail(e); } },
  next: async v => { try { await call('next_tape', { tape: v }); } catch (e) { fail(e); } },
  tape: v => { view.tape = v; draw(); }, use: v => { plan.tape = v; if (plan.second === v) plan.second = ''; compare(); if (!folders.has('')) open(''); view.making = true; go('backup'); }, check: v => start('check', { tape: v }), verify, verifytape: v => start('check', { tape: v, rest: true }),
  eject: async () => { try { await meanwhile('Ejecting the tape…', 'The drive winds it back first, which can take a minute or two.', 'eject', {}); $('#dialog').close(); } catch (e) { fail(e); } },
  read: async () => { try { view.tape = await meanwhile('Reading the tape…', 'OpenLTO is reading the list of files on it. Nothing on the tape changes.', 'read_tape', {}); $('#dialog').close(); go(data.job ? 'overview' : 'tapes'); } catch (e) { fail(e); } },
  browse: v => { view.by = 'tape'; view.group = data.tapes.find(t => t.serial === v).name; shown = null; view.query = ''; go('restore'); },
  by: v => { view.by = v; view.group = backups.length ? v === 'tape' ? backups[0].tape_name : backups[0].job : ''; draw(); }, group: v => { view.group = view.group === v ? '' : v; draw(); },
  place: (v, d) => openPlace(d.on, v), drop: v => { basketOf.delete(v); draw(); },
  choose: async () => { const f = await call('choose_folder'); if (f) { view.folder = f; const at = $('#folder'); if (at) at.value = f; draw(); } },
  restore: () => start('restore', { picks: [...basketOf.values()].map(p => ({ tape: p.tape, path: p.path })), files: taken.files > 0, to: view.to === 'folder' ? view.folder.trim() : null, existing: view.existing }).then(ok => { if (ok) { basketOf.clear(); taken = nothing(); took = new Map(); } }),
  untakeall: () => take({ on: false, wish: { below: true } }), widths: () => set({ columns: {} }),
  warned: v => { const r = data.activity.find(r => r.id === +v); if (r) dialog(html`<h2>${r.name}</h2><p>The drive gave ${warningsOf(r).length === 1 ? 'a warning' : 'these warnings'} during this job, on ${day(r.started)}.</p><div class="tested">${warningsOf(r).map(w => note(w.level, html`<b>${w.what}</b> ${w.advice}`))}</div>${r.checked ? html`<p class="soft">Your files are fine: they were read back and verified.</p>` : ''}<div class="row"><button class="go" data-close>Done</button></div>`); },
  problems: async v => { try { const r = data.activity.find(r => r.id === +v), l = await call('problems', { id: +v }); list(r.name, r.problem_count > l.length ? `The first ${number(l.length)} of ${count(r.problem_count, 'file')} that had a problem.` : `${count(r.problem_count)} had a problem.${r.text === 'Stopped early' || r.result === 'bad' ? '' : ' Everything else went fine.'}`, ['File', 'What happened'], troubles(l)); } catch (e) { fail(e); } },
};
document.addEventListener('click', e => {
  const b = e.target.closest('button'), row = !b && e.target.closest('tr[data-row]');
  if (row) return CLICKS.tape(row.dataset.row);
  if (!b || b.disabled) return;
  for (const [name, value] of Object.entries(b.dataset)) if (CLICKS[name]) return void CLICKS[name](value, b.dataset);
});
document.addEventListener('input', async e => {
  const t = e.target, d = t.dataset;
  if (d.pick) pick(d.pick, t.checked);
  else if (d.want) wantFile(+d.want, t.checked); else if (d.wantin) wantFolder(+d.wantin, t.checked); else if (d.all) ALL[d.all](t.checked);
  else if (d.type) { t.checked ? plan.types.delete(d.type) : plan.types.add(d.type); recount(); }
  else if (d.get) {
    const from = found?.hits.find(h => h.path === d.get && h.tape === d.on) || shown?.entries.find(h => h.path === d.get);
    if (!t.checked) basketOf.delete(keyOf(d.on, d.get));
    else restoreToo(d.on, from);
    untake([{ tape: d.on, path: d.get }]); draw();
  } else if (t.name === 'copyway') {
    $$('[data-way]').forEach(e => { e.hidden = e.dataset.way !== t.value; });
    // What can't be seen isn't checked either: an impossible number there would keep the copy from starting.
    $('#copymemory').disabled = t.value !== 'memory';
  }
  else if (t.name === 'target') { plan.tape = t.value; if (!seconds().some(x => x.serial === plan.second)) plan.second = ''; compare(); } else if (t.id === 'typed') $('#erase').disabled = t.value !== d.must;
  else if (INPUTS[t.id]) INPUTS[t.id](t);
});
/** Everything inside it comes along, so that doesn't have to be picked itself anymore. */
function restoreToo(tape, e) { dropInside(tape, e.path); basketOf.set(keyOf(tape, e.path), { ...e, tape, tape_name: data.tapes.find(x => x.serial === tape)?.name }); }
function dropInside(tape, path) { for (const [k, p] of basketOf) if (p.tape === tape && within2(p.path, path)) basketOf.delete(k); }
/** The box at the top of each list. */
const ALL = {
  files: wantAll,
  restore: on => {
    const hits = view.query.trim() ? found?.hits : null;
    if (hits) hits.forEach(e => on ? covered(e.tape, e.path) || restoreToo(e.tape, e) : dropInside(e.tape, e.path));
    else if (!on) dropInside(shown.tape, shown.path);
    // There are more than the list shows, so it's the folder itself.
    else if (shown.count > shown.entries.length) restoreToo(shown.tape, { name: shown.trail.at(-1).name, path: shown.path, size: shown.size });
    else shown.entries.forEach(e => restoreToo(shown.tape, e));
    untake(hits ? hits.map(e => ({ tape: e.tape, path: e.path })) : [{ tape: shown.tape, path: shown.path }]); draw();
  },
  types: on => { (sum?.types || []).forEach(({ type }) => on ? plan.types.delete(type) : plan.types.add(type)); recount(); },
  folders: on => { treeList().forEach(e => pick(e.path, on)); },
};
const INPUTS = {
  ...WEB_INPUTS,
  files: t => { wish.text = t.value; draw(); later(() => narrow({})); }, filetype: t => narrow({ type: t.value }), filetape: t => narrow({ tape: t.value }), fileshow: t => narrow({ show: t.value }),
  name: t => { plan.name = t.value; plan.saved = data.jobs.some(j => j.name === t.value); later(compare); }, find: t => { view.find = t.value; hits = null; draw(); find(); }, query: t => { view.query = t.value; found = null; draw(); search(); },
  larger: t => { plan.larger = +t.value; recount(); }, years: t => { plan.years = Math.max(0, +t.value); plan.since = +t.value > 0 ? yearsAgo(+t.value) : +t.value < 0 ? plan.since : null; recount(); },
  system: t => { plan.system = t.checked; recount(); }, hidden: t => { plan.hidden = t.checked; recount(); }, check: t => { plan.check = t.checked; draw(); },
  only: () => { plan.everything = false; draw(); }, whole: () => { plan.everything = true; draw(); }, again: t => { plan.again = t.checked; draw(); },
  where: t => { view.to = t.value; draw(); }, folder: t => { view.folder = t.value; draw(); }, existing: t => { view.existing = t.value; },
  helpfind: t => { view.helpFind = t.value; draw(); },
  tapefind: t => { view.tapeFind = t.value; draw(); }, tapekind: t => { view.tapeKind = t.value; draw(); },
  remind: t => set({ remind: +t.value }),
  copymemory: sayRounds,
  toolname: t => { view.toolTape = t.value; draw(); },
  spacefolder: t => { spaceFolder = t.value; draw(); },
  timed: t => { plan.timed = t.checked; if (t.checked && !plan.when.days.length) plan.when.days = [0, 1, 2, 3, 4, 5, 6]; draw(); }, at: t => { plan.when.at = t.value; }, ontape: t => { plan.when.on_tape = t.checked; draw(); }, signin: t => set({ sign_in: t.checked }), minimized: t => set({ minimized: t.checked }), background: t => set({ background: t.checked }),
  stay: t => set(t.checked ? { background: true, ...(data.settings.sign_in ? {} : { sign_in: true, minimized: true }) } : { background: false, sign_in: false }),
  twice: t => { plan.twice = t.checked; if (t.checked && !plan.second && seconds().length === 1) plan.second = seconds()[0].serial; draw(); }, second: t => { plan.second = t.value; draw(); },
  always: t => set({ check: t.checked }), inuse: t => set({ snapshots: t.checked }), previews: t => set({ previews: t.checked }).then(previewsNow), slow: t => set({ real_speed: t.checked }), blocksize: t => set({ block_kb: Number(t.value) }), largeblocks: t => set({ large_blocks: t.checked }), theme: t => set({ theme: t.value }),
};
/** The backup the way it's set up on the screen. */
const planned = () => ({ name: plan.name, wanted: wanted(), tape: plan.tape, second: plan.twice ? plan.second : '', check: plan.check, everything: plan.everything, when: { days: plan.timed ? plan.when.days : [], at: plan.when.at, on_tape: plan.when.on_tape } });
async function set(change) { const before = data.settings; data.settings = { ...data.settings, ...change }; if ('check' in change && !plan.saved) plan.check = change.check; draw(); try { await call('set', data.settings); } catch (e) { data.settings = before; draw(); fail(e); } }
document.addEventListener('submit', async e => {
  e.preventDefault();
  const f = e.target, d = f.dataset;
  if (d.add) {
    const input = $('input', f), v = input.value.trim(); if (!v) return;
    if (d.add === 'types') plan.types.add('.' + v.replace(/^[*.]+/, '').toLowerCase()); else if (!plan.names.some(n => n.toLowerCase() === v.toLowerCase())) plan.names.push(v);
    input.value = ''; recount(); return;
  }
  try {
    if ('save' in d) return await saveList(f);
    if ('weblook' in d) return void (web.text.trim() && await webLook(web.text));
    if ('token' in d) return await saveToken(f);
    if (d.test) return await beginTest(f);
    if (d.remove) return await removeTape(f);
    if (d.named) return await renameTape(f);
    if (d.copytape) return await beginCopy(f);
    if ('movelook' in d) return await lookAtFolder();
    if ('temporary' in d) await call('set_temporary', { folder: $('#tempfolder').value });
    if (d.confirmkey) { try { await call('confirm_key', { id: d.confirmkey, typed: $('#proof').value }); } catch (e) { $('#prooferror').textContent = String(e).replaceAll('\'', '’'); return; } await refresh(); return void dialog(html`<h2>Your key is ready</h2><p>You can now encrypt tapes. Choose “Encrypt this tape” when you erase a tape or get a new one ready.</p><div class="row"><button class="go" data-close>Done</button></div>`); }
    if ('addkey' in d) return await addKey({ text: $('#keytext').value });
    if (d.describe) await call('describe_tape', { tape: d.describe, kept: $('#kept').value, notes: $('#notes').value }); else if ('make' in d) { const s = await call('new_tape', { name: $('#tapename').value, gb: +$('#tapesize').value }); view.tape = s; if (!plan.tape) { plan.tape = s; compare(); } } else if (d.prepare) { await meanwhile('Getting the tape ready…', 'This takes a minute or two. Don’t turn the drive off.', 'prepare_tape', { tape: d.prepare, typed: $('#typed')?.value ?? '', name: $('#newtapename').value, key: chosenKey() }); view.tape = d.prepare; plan.tape = d.prepare; } else if (d.erase) { const t = data.tapes.find(t => t.serial === d.erase), args = { tape: d.erase, typed: $('#typed').value, name: $('#newtapename').value, key: chosenKey() }; await (t.real ? meanwhile('Erasing the tape…', 'This takes a minute or two. Don’t turn the drive off.', 'erase', args) : call('erase', args)); shown = null; file = null; for (const [k, p] of basketOf) if (p.tape === d.erase) basketOf.delete(k); }
    $('#dialog').close(); await refresh();
  } catch (err) { fail(err); }
});
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', draw);
// Something that can't be stopped keeps its message up.
// Nothing of a dialog stays behind, such as a key. Its "close" event would only come with the next picture of the window,
// and never if that's hidden.
new MutationObserver(([{ target }]) => { if (!target.open) { target.innerHTML = ''; listed = null; } }).observe($('#dialog'), { attributeFilter: ['open'] });
$('#dialog').addEventListener('cancel', e => { if ('stay' in e.target.dataset) e.preventDefault(); });
refresh().then(() => { plan.check = data.settings.check; look(); sayMoved(); }, fail);

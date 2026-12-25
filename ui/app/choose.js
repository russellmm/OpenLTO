// Choosing what to back up: the folder tree, the rules, and the running total.
const AGES = [[0, 'Any age'], [1, 'Changed in the last year'], [2, 'Changed in the last 2 years'], [5, 'Changed in the last 5 years'], [10, 'Changed in the last 10 years']];
const SIZES = [[0, 'Any size'], [4e9, 'Up to 4 GB each'], [1e9, 'Up to 1 GB each'], [1e8, 'Up to 100 MB each']];
const fresh = () => ({ name: 'My files', picks: new Map(), web: [], sums: {}, names: [], types: new Set(), larger: 0, years: 0, since: null, hidden: true, system: true, tape: '', twice: false, second: '', check: true, saved: false, everything: false, again: false, when: { days: [], at: '02:00', on_tape: false }, timed: false });
let plan = fresh();
const folders = new Map(), opened = new Set(); // path → what's in it
let sum = null, counting = false, looked = 0, sizes = {}, scanning = 0;
let delta = null, comparing = 0; // what's different from the last backup on the chosen tape, if there is one
let shrunk = {}; // how much room it takes on a real tape: `all` of it, and only what's `new`. Null while that's being worked out

/* ---------- which folders ---------- */
const slash = () => data.windows ? '\\' : '/';
const fold = p => data.windows ? p.toLowerCase() : p;
const within = (p, top) => { if (isWeb(p) || isWeb(top)) return p === top || isHub(top) && p.startsWith(`${top}/`); p = fold(p); top = fold(top); return p === top || p.startsWith(top.endsWith(slash()) ? top : top + slash()); };
/** Every checked or unchecked place is kept. What's inside follows the closest one above it. */
function chosen(path) {
  let best = null;
  for (const [p, on] of plan.picks) if (within(path, p) && (!best || p.length > best[0].length)) best = [p, on];
  return best ? best[1] : false;
}
function mark(path) {
  const on = chosen(path);
  for (const [p, v] of plan.picks) if (v !== on && p !== path && within(p, path)) return 'some';
  return on ? 'on' : 'off';
}
function pick(path, on) {
  for (const p of [...plan.picks.keys()]) if (within(p, path)) plan.picks.delete(p);
  if (chosen(path) !== on) plan.picks.set(path, on);
  recount();
}
const wanted = () => ({
  include: [...plan.picks].filter(p => p[1]).map(p => p[0]), leave_out: [...plan.picks].filter(p => !p[1]).map(p => p[0]),
  folder_names: plan.names, types: [...plan.types], larger_than: plan.larger || null, changed_since: plan.since, skip_hidden: !plan.hidden, skip_system: plan.system,
  ...Object.keys(plan.sums).length ? { sums: plan.sums } : {},
});
const yearsAgo = n => { const d = new Date(); d.setFullYear(d.getFullYear() - n); return d.toISOString().slice(0, 10); };

/** Looks what's in a folder. What was there the last time stays on the screen until then. */
async function open(path) {
  const before = folders.get(path);
  if (before?.busy) return;
  if (!before || before.error) folders.set(path, { entries: [], more: 0, busy: true });
  draw();
  let now;
  try { now = await call('folder', path ? { path } : {}); } catch (e) { now = { entries: [], more: 0, error: e }; }
  folders.set(path, now); draw(); measure();
}

/* ---------- adding it up ---------- */
let soon;
function recount() {
  counting = plan.picks.size > 0; looked = 0; scanning++; comparing++; delta = null; shrunk = {};
  if (!counting) { sum = null; sizes = {}; }
  clearTimeout(soon);
  if (counting) soon = setTimeout(scan, 300);
  draw();
}
async function scan() {
  const mine = scanning;
  try {
    const id = await call('scan', wanted());
    for (;;) {
      const s = await call('scanned');
      if (mine !== scanning || s.id !== id) return;
      if (!s.busy) { if (s.error) throw s.error; sum = s; break; }
      if (looked !== s.folders) { looked = s.folders; draw(); }
      await new Promise(r => setTimeout(r, 200));
    }
  } catch (e) {
    // Something else is being added up by now.
    if (mine !== scanning) return;
    sum = null; fail(e);
  }
  counting = false; sizes = {};
  await Promise.all([measure(), compare(), shrink('all')]); draw();
}
/** Has OpenLTO look at pieces of the files, to see how far the drive can compress them. */
async function shrink(what) {
  const mine = scanning, other = comparing;
  shrunk[what] = null; draw();
  let g;
  try { g = await call('guess', what === 'new' ? { changes: true, tape: plan.tape, name: plan.name } : {}); } catch (e) { console.error(e); }
  if (mine !== scanning || what === 'new' && other !== comparing) return;
  shrunk[what] = g || undefined; draw();
}
/** Finds out how much of it is new or changed. */
async function compare() {
  const mine = ++comparing;
  delta = null;
  if (counting || !sum?.total.files || !plan.tape) return draw();
  delta = { busy: true }; draw();
  let d = null;
  try { d = await call('changes', { tape: plan.tape, name: plan.name }); } catch (e) { console.error(e); }
  if (mine === comparing) { delta = d; draw(); if (d?.write.bytes) shrink('new'); }
}
/** What the next backup writes, compared with the last one. Nothing if it writes everything. */
const since = () => delta && !delta.busy && !plan.everything && !plan.again ? delta : null;
/** Gets the size of the folders that can be seen. */
async function measure() {
  if (counting || !sum) return;
  const paths = plan.web.filter(e => !(e.path in sizes)).map(e => e.path);
  for (const [p, f] of folders) if (p === '' || opened.has(p)) for (const e of f.entries) if (!e.file && !(e.path in sizes)) paths.push(e.path);
  if (paths.length) try { Object.assign(sizes, await call('sizes', { paths })); draw(); } catch (e) { console.error(e); }
}

/* ---------- how it looks ---------- */
/** `*` and `?`, ignoring case. The same as in choose.rs, and as quick for any pattern: only the last star is ever moved. */
function wild(pattern, name) {
  const p = [...pattern.toLowerCase()], n = [...name.toLowerCase()];
  let i = 0, j = 0, star = -1, from = 0;
  while (j < n.length) {
    if (p[i] === '*') { star = i++; from = j; }
    else if (i < p.length && (p[i] === '?' || p[i] === n[j])) { i++; j++; }
    else if (star >= 0) { i = star + 1; j = ++from; }
    else return false;
  }
  return p.slice(i).every(c => c === '*');
}
const filtered = e => !e.file && !e.start && !plan.picks.get(e.path) && plan.names.some(n => wild(n, e.name));
function row(e, depth, ruled, where) {
  const m = mark(e.path), rule = filtered(e), dim = m === 'off' || ruled || rule, amount = e.file && e.start !== 'web' ? size(e.size) : m === 'off' ? '' : sizes[e.path] ? size(sizes[e.path].bytes) : '';
  return html`<li data-key="${e.path}" style="--d:${depth}" class="${dim ? 'dim' : ''}">${e.file || where ? html`<span class="twist"></span>` : html`<button class="twist" data-open="${e.path}" aria-expanded="${opened.has(e.path)}" aria-label="${opened.has(e.path) ? 'Close' : 'Open'} ${e.name}">${icon('right')}</button>`}
    <label><input type="checkbox" data-pick="${e.path}" data-mark="${m}" ${m === 'on' ? raw('checked') : ''}>${icon(e.start === 'home' ? 'overview' : e.start === 'web' ? 'web' : e.start ? 'drive' : e.file ? 'file' : 'folder')}<span class="name">${e.name}${rule && m !== 'off' && !ruled ? html`<span class="tag short">Filtered out</span>` : ''}${where ? html`<small>${pathOf(e.path)}</small>` : e.start === 'web' ? html`<small>${isHub(e.path) ? 'Hugging Face' : e.path.split('/')[2].split('@').pop()}</small>` : ''}</span></label>${e.start === 'web' && !where ? html`<button class="twist" data-dropweb="${e.path}" aria-label="Remove ${e.name}" title="Remove from this backup">${icon('bad')}</button>` : ''}
    <span class="soft num count hide" data-cell="count">${!e.file && m !== 'off' && sizes[e.path] ? count(sizes[e.path].files) : ''}</span><span class="num amount ${counting ? 'counting' : ''}" data-cell="size">${amount}</span></li>`;
}
function rows(path, depth, ruled) {
  const f = folders.get(path), line = text => html`<li style="--d:${depth}" class="soft"><span class="twist"></span><span>${text}</span></li>`;
  if (!f) return '';
  if (f.busy) return line('Opening…');
  if (f.error) return line(html`This folder can’t be opened. ${f.error} <button class="link" data-retry="${path}">Try again</button>`);
  if (!f.entries.length) return line('Empty');
  return [f.entries.map(e => [row(e, depth, ruled), opened.has(e.path) && !e.file ? rows(e.path, depth + 1, ruled || filtered(e)) : '']), f.more ? line(`${number(f.more)} more files, too many to show here. They’re included if the folder is checked.`) : ''];
}
let hits = null;
/** What the box at the top of the tree checks: the drives, or what was found. */
const treeList = () => view.find.trim() ? hits?.hits || [] : [...plan.web, ...folders.get('')?.entries || []];
function folderPart() {
  const looking = view.find.trim(), marks = treeList().map(e => mark(e.path)), w = widthsOf('tree') || {};
  const top = html`<li class="top" data-key="top"><span class="twist"></span><label>${allBox('folders', marks.length && marks.every(m => m === 'on') ? 'on' : marks.some(m => m !== 'off') ? 'some' : 'off', looking ? 'Select everything found' : 'Select all', !marks.length)}<span class="name">Select all</span></label><span class="num count hide" data-col="count" data-cell="count">${grip('count', 'Files', 'left')}Files</span><span class="num amount" data-col="size" data-cell="size">${grip('size', 'Size', 'left')}Size</span></li>`;
  return html`<div class="row find"><input type="search" id="find" placeholder="Find a file or folder in what you checked" aria-label="Find a file or folder in what you checked" value="${view.find}"><button data-webnew>Add from the internet…</button></div>
    <ul class="tree" data-grid="tree" data-key="${looking ? 'hits' : 'tree'}" style="${w.count ? `--count:${w.count}px;` : ''}${w.size ? `--size:${w.size}px` : ''}">${top}${looking ? !hits ? html`<li class="soft">Searching…</li>` : !hits.count ? html`<li class="soft">Nothing you checked has that name.</li>` : [hits.hits.map(h => row(h, 0, false, true)), hits.count > hits.hits.length ? html`<li class="soft">${number(hits.count - hits.hits.length)} more. Type more of the name to narrow it down.</li>` : ''] : [plan.web.map(e => [row(e, 0, false), !e.file && opened.has(e.path) ? rows(e.path, 1, false) : '']), rows('', 0, false)]}</ul>
    <p class="soft hint">Check the folders you want, then uncheck anything inside them you don’t need. New files in a checked folder are included the next time you back it up.</p>`;
}
const chips = (list, from) => list.length ? html`<div class="row chips">${list.map(x => html`<span class="tag">${x}<button data-unrule="${from}" data-value="${x}" aria-label="Remove ${x}">${icon('bad')}</button></span>`)}</div>` : '';
const KNOWN = { '.lrdata': 'Lightroom previews', '.lrcat-data': 'Lightroom edits' };
function typePart() {
  const list = [...sum?.types || []].sort((a, b) => b.amount.bytes - a.amount.bytes), max = Math.max(1, ...list.map(t => t.amount.bytes)), known = new Set(list.map(t => t.type)), most = 100;
  return html`${list.length ? html`<p class="soft" style="margin-bottom:10px">These are the file types in the folders you checked. Uncheck the ones you don’t need.</p>${grid('types', [{ id: 'pick', name: '', fixed: 30, title: allBox('types', stateOf(list.filter(t => !plan.types.has(t.type)).length, list.length), 'Select all') }, { id: 'type', name: 'Type' }, { id: 'share', name: 'Share', cls: 'hide' }, { id: 'files', name: 'Files', cls: 'num hide' }, { id: 'size', name: 'Size', cls: 'num' }], list.slice(0, most).map(({ type: t, amount: a }, i) => html`<tr data-key="${t}" class="${plan.types.has(t) ? 'dim' : ''}"><td><input type="checkbox" id="type${i}" data-type="${t}" ${plan.types.has(t) ? '' : raw('checked')}></td><td><label for="type${i}"><b class="path">${t}</b>${KNOWN[t] ? html` <small>${KNOWN[t]}</small>` : ''}</label></td><td class="hide" ${widthsOf('types') ? '' : raw('style="width:38%"')}><div class="meter"><i style="width:${Math.max(1, a.bytes / max * 100)}%"></i></div></td><td class="num soft hide">${number(a.files)}</td><td class="num">${size(a.bytes)}</td></tr>`), `types tight ${counting ? 'counting' : ''}`)}${list.length > most ? html`<p class="soft hint">And ${count(list.length - most, 'smaller type')}.</p>` : ''}` : html`<p>${counting ? 'Counting…' : 'Check a folder first. Then its file types show up here.'}</p>`}
    <form class="row adder" data-add="types"><label for="newtype"><b>Always leave out another type</b></label><input type="text" id="newtype" data-keep placeholder=".iso" autocomplete="off"><button>Add</button></form>${chips([...plan.types].filter(t => !known.has(t)), 'types')}`;
}
function filterPart() {
  const choose = (id, list, now) => html`<select id="${id}">${list.map(([v, n]) => html`<option value="${v}" ${v === now ? raw('selected') : ''}>${n}</option>`)}</select>`;
  return html`<h3>Leave out folders with these names</h3><p class="soft">This applies to every folder with that name, wherever it is. Use * as a wildcard. For example, *.lrdata leaves out Lightroom’s previews.</p>${chips(plan.names, 'names')}<form class="row adder" data-add="names"><input type="text" id="newname" data-keep placeholder="Folder name, such as node_modules" aria-label="Folder name" autocomplete="off"><button>Add</button></form>
    <div class="pair"><div><label for="larger"><b>File size</b></label>${choose('larger', SIZES, plan.larger)}</div><div><label for="years"><b>File age</b></label>${choose('years', plan.since && !plan.years ? [...AGES, [-1, `Changed since ${plan.since}`]] : AGES, plan.since && !plan.years ? -1 : plan.years)}</div></div>
    <label class="opt" style="margin-top:16px"><input type="checkbox" id="system" ${plan.system ? raw('checked') : ''}><span><b>Leave out system files</b><small>The Recycle Bin and other files Windows makes for itself.</small></span></label><label class="opt"><input type="checkbox" id="hidden" ${plan.hidden ? raw('checked') : ''}><span><b>Include hidden files</b><small>Many programs keep their settings in hidden files.</small></span></label>`;
}

/* ---------- saved backups ---------- */
function load(job) {
  const w = job.wanted;
  plan = { ...fresh(), name: job.name, picks: new Map([...w.include.map(p => [p, true]), ...w.leave_out.map(p => [p, false])]), names: [...w.folder_names], types: new Set(w.types), web: webIn(w), sums: { ...w.sums }, larger: w.larger_than || 0, since: w.changed_since, hidden: !w.skip_hidden, system: w.skip_system, tape: data.tapes.some(t => t.serial === job.tape) ? job.tape : '', twice: !!job.second, second: data.tapes.some(t => t.serial === job.second) ? job.second : '', check: job.check, saved: true, everything: job.everything, when: { days: [...job.when.days], at: job.when.at || '02:00', on_tape: job.when.on_tape }, timed: job.when.days.length > 0 };
  view.find = ''; recount();
}

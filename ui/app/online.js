// Files from the internet: finding them, and how they look among the folders. Hugging Face's models are like folders, and
// any other address is one file.
const HUB = 'https://huggingface.co/';
const isWeb = p => /^https?:\/\//.test(p);
/** The same as in web.rs. */
const isHub = p => p.startsWith(HUB) && !['/resolve/', '/blob/', '?'].some(x => p.includes(x));
/** The model or dataset something is in. */
const repoOf = p => p.split('/').slice(0, p.startsWith(`${HUB}datasets/`) ? 6 : 5).join('/');
const lastName = p => { const n = p.split(/[?#]/)[0].split('/').filter(Boolean).pop(); try { return decodeURIComponent(n); } catch { return n; } };
/** How it stands at the top of the folders. */
const webEntry = (path, more = {}) => isHub(path) ? { name: repoOf(path).slice(HUB.length), path: repoOf(path), file: false, start: 'web' } : { name: lastName(path), path, file: true, start: 'web', size: 0, ...more };
function addWeb(path, more) {
  const e = webEntry(path, more);
  if (!plan.picks.size && plan.name === 'My files') plan.name = e.name.split('/').pop().slice(0, 80);
  const i = plan.web.findIndex(w => w.path === e.path);
  if (i < 0) plan.web.push(e); else plan.web[i] = e;
  if (!e.file) { opened.add(e.path); open(e.path); }
  pick(path, true);
}
/** What a saved backup has from the internet. */
const webIn = w => [...new Map([...w.include, ...w.leave_out].filter(isWeb).map(p => webEntry(p)).map(e => [e.path, e])).values()];

/* ---------- finding them ---------- */
let web = null; // what the dialog shows
const webStart = () => ({ text: '', datasets: false, busy: false, error: '', found: null, one: null, sum: '' });
function webDialog() {
  const w = web, one = w.one;
  dialog(html`<form data-weblook><h2>Add files from the internet</h2><p>Files go straight to the tape. OpenLTO downloads them into memory and checks them there, so nothing is saved on your disks.</p>
    <label for="webtext"><b>Paste a link, or search Hugging Face for a model</b></label><div class="row" style="justify-content:flex-start;margin-top:6px;gap:8px"><input type="text" id="webtext" data-keep autocomplete="off" spellcheck="false" placeholder="https://… or the name of a model" value="${w.text}" style="flex:1 1 260px;width:auto"><select id="webkind" aria-label="What to search for" style="width:auto">${[['', 'Models'], ['1', 'Datasets']].map(([v, n]) => html`<option value="${v}" ${!!v === w.datasets ? raw('selected') : ''}>${n}</option>`)}</select><button ${w.busy ? raw('disabled') : ''}>Find</button></div></form>
    <div data-key="answer" style="margin-top:14px">${w.busy ? html`<p class="soft">Asking the website…</p>` : w.error ? note('warn', w.error) : one ? oneFound(one) : w.found ? manyFound(w.found) : ''}</div>
    <div class="row">${one && w.found ? html`<button class="left" data-webback>Back to the list</button>` : ''}<button data-close>Cancel</button>${one && !w.busy ? html`<button class="go" data-webadd>Add to this backup</button>` : ''}</div>`, true);
}
function manyFound(found) {
  if (!found.length) return html`<p class="soft">Hugging Face has nothing with that name.</p>`;
  return html`<div class="scroll">${grid('models', [{ id: 'name', name: 'Name' }, { id: 'downloads', name: 'Downloads', cls: 'num hide' }, { id: 'updated', name: 'Updated', cls: 'hide' }, { id: 'go', name: '', min: 90 }], found.map(f => html`<tr data-key="${f.path}"><td><b class="path">${f.name}</b>${f.gated ? html` <small>Ask for access first</small>` : ''}</td><td class="num soft hide">${number(f.downloads)}</td><td class="soft hide">${f.changed ? day(f.changed) : ''}</td><td class="num"><button data-webpick="${f.path}">Choose</button></td></tr>`), 'tight')}</div>`;
}
function oneFound(o) {
  if (o.kind === 'link') return html`<dl class="lines"><div><dt>File</dt><dd class="path">${o.name}</dd></div><div><dt>Size</dt><dd>${size(o.size)}</dd></div><div><dt>Place on the tape</dt><dd class="path">${o.to}</dd></div></dl>
    ${o.page ? note('warn', 'This is a web page, not a download. If you want a file from it, copy the link of its download button instead.') : ''}${o.whole ? note('warn', html`This website only sends the whole file at once, so it has to fit in memory. Let OpenLTO use more memory for downloads in Settings first.`) : ''}
    <label for="websum" style="display:block;margin-top:12px"><b>Checksum</b> (optional)</label><input type="text" id="websum" data-keep autocomplete="off" spellcheck="false" placeholder="SHA-256, SHA-512, SHA-1 or MD5" value="${web.sum}" style="margin:6px 0"><p class="soft hint" style="margin-top:0">If the website lists one, paste it here, and OpenLTO makes sure that you get exactly that file. Without it, OpenLTO can only check the size of the download.</p>`;
  return html`<dl class="lines"><div><dt>${o.name.startsWith('datasets/') ? 'Dataset' : 'Model'}</dt><dd class="path">${o.name.split('@')[0]}</dd></div>${o.branches.length > 1 ? html`<div style="align-items:center"><dt><label for="webbranch">Version</label></dt><dd><select id="webbranch" style="width:auto;max-width:300px">${o.branches.map(b => html`<option value="${b}" ${b === o.branch || encodeURIComponent(b) === o.branch ? raw('selected') : ''}>${b}</option>`)}</select></dd></div>` : ''}${o.inside ? html`<div><dt>Only this part</dt><dd class="path">${o.inside}</dd></div>` : ''}<div><dt>Size</dt><dd>${size(o.bytes)}, ${count(o.files)}</dd></div><div><dt>Updated</dt><dd>${day(o.changed)}</dd></div></dl><p class="soft hint">After you add it, you can uncheck the files you don’t need. Every file is compared with its checksum on Hugging Face.</p>`;
}
let webAsks = 0;
async function webLook(text) {
  const mine = ++webAsks;
  Object.assign(web, { busy: true, error: '', one: null }); webDialog();
  let r, error = '';
  try { r = await call('web_look', { text, datasets: web.datasets }); } catch (e) { error = String(e).replaceAll('\'', '’'); }
  // The dialog was closed, or something else is being looked for.
  if (mine !== webAsks || !$('#dialog').open) return;
  web.busy = false; web.error = error;
  if (r?.kind === 'found') web.found = r.found; else if (r) { web.one = r; web.sum = ''; }
  webDialog();
}
const SUM = /(^|[^0-9a-f])([0-9a-f]{32}|[0-9a-f]{40}|[0-9a-f]{64}|[0-9a-f]{128})($|[^0-9a-f])/i;
const WEB_CLICKS = {
  webnew: () => { web = webStart(); webDialog(); $('#webtext').focus(); },
  webpick: v => webLook(v),
  webback: () => { web.one = null; web.error = ''; webDialog(); },
  webadd: () => {
    const o = web.one;
    if (o.kind === 'link') {
      const sum = $('#websum').value.trim();
      if (sum && !SUM.test(sum)) { web.sum = sum; web.error = ''; return void ($('#websum').setCustomValidity('That isn’t a checksum OpenLTO knows.'), $('#websum').reportValidity()); }
      if (sum) plan.sums[o.path] = sum; else delete plan.sums[o.path];
      addWeb(o.path, { size: o.size });
    } else addWeb(o.path);
    $('#dialog').close();
  },
  dropweb: v => { plan.web = plan.web.filter(w => w.path !== v); delete plan.sums[v]; for (const p of [...plan.picks.keys()]) if (within(p, v)) plan.picks.delete(p); recount(); },
  tokenoff: async () => { try { await call('web_token', { token: '' }); await refresh(); } catch (e) { fail(e); } },
};
const WEB_INPUTS = {
  webtext: t => { web.text = t.value; }, webkind: t => { web.datasets = !!t.value; }, websum: t => { web.sum = t.value; t.setCustomValidity(''); },
  webbranch: t => { const o = web.one; webLook(`${o.repo}${t.value === 'main' ? '' : `@${encodeURIComponent(t.value)}`}${o.inside ? `/${o.inside}` : ''}`); },
  webmemory: async t => { try { await call('web_memory', { gb: +t.value }); await refresh(); } catch (e) { fail(e); } },
};
/** Only keeps a token that Hugging Face knows. */
async function saveToken(form) {
  const button = $('button', form), error = $('#tokenerror');
  button.disabled = true; error.textContent = '';
  try { await call('web_token', { token: $('#token').value }); $('#token').value = ''; await refresh(); } catch (e) { error.textContent = String(e).replaceAll('\'', '’'); }
  button.disabled = false;
}

/* ---------- settings ---------- */
function onlineCard() {
  const o = data.online, now = o.automatic ? `${o.automatic} GB` : 'less than 1 GB';
  return html`<section class="card" data-key="online"><h2 style="margin-bottom:6px">Files from the internet</h2><p class="soft">Some models on Hugging Face are only for people who accepted their terms. To back those up, OpenLTO needs your access token. You can create one on huggingface.co under Settings, Access Tokens. Read access is enough.</p>
    ${o.name ? html`<div class="row" style="justify-content:flex-start;margin:12px 0" data-key="signed">${tag('good', `Signed in to Hugging Face as ${o.name}`)}<button data-tokenoff>Remove token</button></div>` : html`<form class="row" data-token style="justify-content:flex-start;margin:12px 0 0" data-key="token"><input type="password" id="token" data-keep autocomplete="off" spellcheck="false" placeholder="hf_…" aria-label="Hugging Face token" style="flex:1 1 220px;max-width:380px;width:auto"><button>Save token</button></form><p id="tokenerror" role="alert" style="color:var(--bad);margin:6px 0 12px"></p>`}
    <label for="webmemory" class="soft">Memory for downloads</label><select id="webmemory" style="max-width:320px;margin-top:6px;display:block">${[0, 2, 4, 8, 16, 32, 64, 128, 256].filter(g => g < o.all || !g).map(g => html`<option value="${g}" ${o.memory === g ? raw('selected') : ''}>${g ? `${g} GB` : `Automatic (${now} right now)`}</option>`)}</select><p class="soft hint">Tape drives are usually faster than the internet, so OpenLTO collects files in memory first and then writes them in one go. With more memory, the tape has to stop less often.</p></section>`;
}

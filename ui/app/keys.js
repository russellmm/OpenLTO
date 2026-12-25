// Encrypted tapes: making a key, keeping a copy of it, and choosing one for a tape.
const keyName = id => `${id.slice(0, 4)}-${id.slice(4)}`;
const savedKeys = () => data.keys.filter(k => k.saved);
function encryptionCard() {
  return html`<section class="card" data-key="encryption"><h2 style="margin-bottom:6px">Encryption</h2><p class="soft">An encrypted tape can only be read with its key, so your files stay private if it’s lost or stolen. Only its name can still be seen. You choose this when you erase a tape or get a new one ready. The drive does the work, so backups are just as fast.</p>
    ${data.keys.length ? html`<ul class="look" style="margin:12px 0">${data.keys.map(k => html`<li class="row" data-key="${k.id}">${icon('lock')}<span><b>Key ${keyName(k.id)}</b><small>Created ${day(k.made)}. ${k.tapes ? `Used by ${count(k.tapes, 'tape')}.` : 'Not used yet.'}</small></span><span class="push row" style="gap:8px">${k.saved ? html`<button data-showkey="${k.id}">Save another copy…</button>` : html`${tag('warn', 'No copy yet')}<button class="go" data-showkey="${k.id}">Save a copy…</button>`}</span></li>`)}</ul>` : ''}
    <div class="row" style="margin-top:12px">${data.keys.length ? '' : html`<button class="go" data-makekey>Create a key…</button>`}<button data-havekey>Add a key you already have…</button>${data.keys.length ? html`<button data-makekey>Create another key…</button>` : ''}</div></section>`;
}
/** Shows a key so that a person can save it. A new one can only be used after they show that they did. */
async function showKey(id) {
  let sheet;
  try { sheet = await call('key_sheet', { id }); } catch (e) { return fail(e); }
  const code = sheet.split('\n').filter(l => l.startsWith('    ')).map(l => l.trim()), known = data.keys.find(k => k.id === id)?.saved;
  dialog(html`<form data-confirmkey="${id}"><h2>Save a copy of key ${keyName(id)}</h2><p><b>If you lose this key, you lose everything on the tapes that use it.</b> Nobody can recover it for you, so keep a copy somewhere other than this computer. A printed copy is a good idea, too.</p>
    <pre class="code">${code.join('\n')}</pre><div class="row" style="justify-content:flex-start;margin:0 0 16px"><button type="button" data-savekey="${id}">Save as a file…</button><button type="button" data-printkey="${id}">Print…</button><span class="soft" id="keysaved"></span></div>
    ${known ? '' : html`<label for="proof"><b>To confirm you have a copy, type the last two groups of the code</b></label><input type="text" id="proof" autocomplete="off" spellcheck="false" placeholder="XXXX XXXX" style="margin-top:6px;max-width:220px"><p id="prooferror" role="alert" style="color:var(--bad);margin:6px 0 0"></p>`}
    <div class="row"><button type="button" data-close>${known ? 'Done' : 'Not now'}</button>${known ? '' : html`<button class="go">Confirm</button>`}</div></form>`, true);
}
const haveKey = () => dialog(html`<form data-addkey><h2>Add a key you already have</h2><p>You need this to read tapes that were encrypted on another computer. Paste or type the code, or choose the file you saved.</p><textarea id="keytext" rows="4" autocomplete="off" spellcheck="false" placeholder="XXXX XXXX XXXX XXXX" aria-label="The code"></textarea><div class="row"><button type="button" class="left" data-keyfile>Choose a file…</button><button type="button" data-close>Cancel</button><button class="go">Add key</button></div></form>`);
async function addKey(args) {
  const id = await call('add_key', args);
  await refresh();
  dialog(html`<h2>Key ${keyName(id)} was added</h2><p>OpenLTO can now read tapes that use this key.</p><div class="row"><button class="go" data-close>Done</button></div>`);
}
/** For the dialogs that erase a tape. Practice tapes can't be encrypted. */
function encryptPart(now) {
  const keys = savedKeys();
  return html`<label class="opt" style="border:0;padding:4px 0 ${keys.length > 1 ? 8 : 14}px"><input type="checkbox" id="crypt" ${keys.length ? '' : raw('disabled')} ${now && keys.some(k => k.id === now) ? raw('checked') : ''}><span><b>Encrypt this tape</b><small>${keys.length ? 'It can only be read with your key.' : 'To encrypt tapes, first create a key in Settings.'}</small></span></label>${keys.length > 1 ? html`<select id="cryptkey" aria-label="Key" style="margin:0 0 14px 29px;width:auto">${keys.map(k => html`<option value="${k.id}" ${k.id === now ? raw('selected') : ''}>Key ${keyName(k.id)}</option>`)}</select>` : ''}`;
}
const chosenKey = () => $('#crypt')?.checked ? $('#cryptkey')?.value ?? savedKeys()[0].id : null;
const KEY_CLICKS = {
  makekey: async () => { try { const id = await call('new_key'); await refresh(); await showKey(id); } catch (e) { fail(e); } },
  showkey: showKey, havekey: haveKey,
  savekey: async id => {
    const path = window.__TAURI__ ? await call('choose_file', { kind: 'key', name: `OpenLTO key ${keyName(id)}.txt` }) : prompt('Where to save it');
    if (!path) return;
    try { await call('save_key', { id, path }); $('#keysaved').textContent = 'Saved.'; } catch (e) { $('#keysaved').textContent = String(e); }
  },
  printkey: async id => {
    try { $('#print').innerHTML = piece(html`<pre class="sheet key">${await call('key_sheet', { id })}</pre>`); window.print(); } catch (e) { fail(e); }
  },
  keyfile: async () => { const path = window.__TAURI__ ? await call('choose_file', { kind: 'open' }) : prompt('Which file'); if (path) try { await addKey({ path }); } catch (e) { fail(e); } },
};

// Small pictures of photos and videos, made from the files on this computer.
const NO_PICTURES = ['.psb', '.xmp', '.braw', '.r3d']; // photos and videos that OpenLTO can't make a picture of
const PICTURE_TYPES = new Set([...GROUPS[0][1], ...GROUPS[1][1]].filter(t => !NO_PICTURES.includes(t)));
const thumbs = new Map(); // a file's version → its picture, or null if there is none
let previewsState = null, fetching = false;
const typeOf = name => { const i = name.lastIndexOf('.'); return i > 0 ? name.slice(i).toLowerCase() : ''; };
const versionOf = f => `${f.id}|${f.size}|${f.modified}`;
const canShow = f => data.settings.previews && PICTURE_TYPES.has(typeOf(f.name));
const thumbOf = f => canShow(f) ? thumbs.get(versionOf(f)) : null;
/** Gets the pictures for what's on the screen. Ones that aren't made yet are asked for again a little later. */
async function loadThumbs() {
  if (fetching || view.screen !== 'files' || !list_) return;
  const wanted = list_.files.filter(f => canShow(f) && !thumbs.has(versionOf(f))).slice(0, 300);
  if (!wanted.length) return;
  fetching = true;
  try {
    const got = await call('previews', { ids: wanted.map(f => f.id) });
    wanted.forEach(f => thumbs.set(versionOf(f), got[f.id] || null));
    // It's only there to be quick, so it doesn't have to grow forever.
    if (thumbs.size > 6000) [...thumbs.keys()].slice(0, 3000).forEach(k => thumbs.delete(k));
    draw();
  } catch (e) {
    // They're asked for again in a few seconds, and not right away: that would go on without a pause.
    fetching = false;
    return console.error(e);
  }
  fetching = false;
  if (list_?.files.some(f => canShow(f) && !thumbs.has(versionOf(f)))) loadThumbs();
}
const NO_PREVIEW = {
  gone: 'There’s no preview because the original file isn’t in this folder anymore. To get one, put the tape in and click “Check every file” on the Tapes screen.',
  away: 'There’s no preview because the drive this file was on isn’t connected. To get one, connect the drive, or put the tape in and click “Check every file” on the Tapes screen.',
  changed: 'There’s no preview because the original file has changed since this backup. To get one, put the tape in and click “Check every file” on the Tapes screen.',
  windows: 'There’s no preview yet. Previews of raw photos and some videos can only be made in Windows.',
  failed: 'There’s no preview because OpenLTO couldn’t open the original as a picture or video. It may be damaged or in a format OpenLTO can’t show.',
  soon: 'OpenLTO hasn’t made a preview of this file yet. It makes them while no tape is in use.',
};
const whyNot = new Map(); // a file's number → why it has no preview
/** Finds out why the file beside the list has no preview. */
async function askWhy(f) {
  const thumb = f && thumbOf({ ...f, ...f.copies[0], id: f.id, name: f.name });
  if (!f || !canShow(f) || thumb) return;
  try { whyNot.set(f.id, await call('why_no_preview', { id: f.id })); } catch (e) { console.error(e); }
  if (file?.id === f.id) draw();
}
/** Has the missing ones made, and hears how far that is. */
async function previewsNow() {
  if (!data?.settings.previews) return;
  const before = previewsState?.count;
  try { previewsState = await call('previews_state'); } catch (e) { return console.error(e); }
  // There are new ones, so what had none may have one now.
  if (previewsState.count !== before) whyNot.clear(), [...thumbs].filter(([, t]) => !t).forEach(([k]) => thumbs.delete(k));
  if (view.screen === 'files') loadThumbs();
  if (view.screen === 'settings') draw();
}
setInterval(() => { if (!document.hidden && data) previewsNow(); }, 6000);
const viewButtons = () => html`<span class="seg small" role="group" aria-label="How to show the files">${[[false, 'List'], [true, 'Pictures']].map(([v, n]) => html`<button data-pictures="${v ? 1 : ''}" aria-pressed="${!!view.pictures === v}">${n}</button>`)}</span>`;
/** Folders in the usual way, and the files as pictures. */
function picturesOf(files) {
  return html`<ul class="pictures">${files.map(f => { const t = thumbOf(f); return html`<li data-key="p${f.id}" aria-selected="${file?.id === f.id}"><input type="checkbox" data-want="${f.id}" aria-label="Pick ${f.name} to restore" ${f.picked ? raw('checked') : ''} ${f.held ? html`disabled title="${HELD}"` : ''}><button data-file="${f.id}" title="${f.name}">${t ? html`<img src="${t}" alt="" loading="lazy">` : html`<span class="none">${icon('file')}</span>`}<span>${f.name}</span></button></li>`; })}</ul>${files.some(f => canShow(f) && thumbs.get(versionOf(f)) === null) && !previewsState?.busy ? html`<p class="soft hint" style="margin-top:14px">Some of these files don’t have a preview. Click one to see why.</p>` : ''}`;
}
function previewsCard() {
  const s = previewsState;
  return html`<section class="card" data-key="previews"><h2 style="margin-bottom:6px">Previews</h2><label class="opt"><input type="checkbox" id="previews" ${data.settings.previews ? raw('checked') : ''}><span><b>Make small previews of photos and videos</b><small>You can see them in Files without the tape. OpenLTO makes them from the originals on this computer while no tape is in use. If the originals are gone, it makes them when you verify a backup or check a tape.</small></span></label>
    ${s?.count ? html`<div class="row" style="margin-top:8px"><span class="soft">${count(s.count, 'preview')}, ${size(s.bytes)}${s.busy && data.settings.previews ? '. Making more…' : ''}</span>${data.settings.previews ? '' : html`<button data-clearpreviews>Delete them</button>`}</div>` : ''}</section>`;
}
const PREVIEW_CLICKS = {
  pictures: v => { view.pictures = !!v; draw(); loadThumbs(); },
  clearpreviews: async () => { try { await call('clear_previews'); thumbs.clear(); previewsState = await call('previews_state'); draw(); } catch (e) { fail(e); } },
};

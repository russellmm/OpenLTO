// Copying one tape to another.
let copyFolder = '';
const emptyTapes = from => data.tapes.filter(t => t.serial !== from.serial && t.real === from.real && !t.program && !t.used.files);
/** Real tapes take a while: this is at a usual speed, for reading, writing and checking. */
const copyTime = t => time(t.used.bytes / 140e6 * 3 + 600);
/** Memory is counted the way Windows does it. */
const GB = 2 ** 30;
let copyWay = null; // what's known about the memory, and what was chosen in the dialog
async function copyDialog(serial) {
  const from = data.tapes.find(t => t.serial === serial);
  let memory = { free: 0, all: 0 };
  try { memory = await call('memory'); } catch (e) { console.error(e); }
  const most = Math.floor(memory.free / GB), needs = Math.max(1, Math.ceil(from.used.bytes / GB));
  // Memory is the better choice if everything fits at once.
  copyWay = { from, most, all: memory.all, suggested: Math.min(needs, most), way: needs <= most ? 'memory' : 'disk' };
  drawCopy();
}
function drawCopy() {
  const { from, most, all, suggested, way } = copyWay, list = emptyTapes(from), option = (v, title, text) => html`<label class="opt"><input type="radio" name="copyway" value="${v}" ${way === v ? raw('checked') : ''} ${v === 'memory' && most < 1 ? raw('disabled') : ''}><span><b>${title}</b><small>${text}</small></span></label>`;
  dialog(html`<form data-copytape="${from.serial}"><h2>Copy “${from.name}” to another tape</h2><p>The new tape gets every backup on this one, with the same files and dates. Nothing on “${from.name}” changes.${from.program ? ' The copy is a regular LTFS tape, so you no longer need the program that made this one.' : ''}</p>
    ${list.length ? html`<label for="copyto"><b>Copy to</b></label><select id="copyto" style="margin:6px 0 14px">${list.map(t => html`<option value="${t.serial}">${t.name}, ${size(t.free)} free</option>`)}</select>
    <b>Where to keep the files in between</b>${from.real ? html`<p class="soft" style="margin:2px 0 0">There’s only one drive, so OpenLTO reads the files first and then writes them to the new tape.</p>` : ''}
    ${option('memory', 'In memory', most < 1 ? 'There isn’t enough free memory right now.' : 'Nothing is written to your disks.')}
    <div data-way="memory" style="margin:0 0 6px 29px" ${way === 'memory' ? '' : raw('hidden')}><label class="row" style="justify-content:flex-start;gap:8px">Use up to <input type="number" id="copymemory" min="1" max="${most}" step="1" value="${suggested}" style="width:100px" ${way === 'memory' ? '' : raw('disabled')}> GB</label><p class="soft" id="copyrounds" style="margin:6px 0"></p>
      <p class="soft hint">OpenLTO suggested ${number(suggested)} GB. Up to ${number(most)} GB of your ${number(Math.round(all / GB))} GB can be used right now. ${from.real ? 'The tape runs at the same speed whatever you choose. With less memory, you switch tapes more often, and each switch adds a few minutes for rewinding, ejecting and finding the right place again. More memory means fewer switches, but leaves less for other programs until the copy is done.' : 'With less memory, it takes more rounds.'}</p></div>
    ${option('disk', 'In a folder on a disk', `Writes ${size(from.used.bytes)} to the disk, and deletes it when the copy is done.`)}
    <div data-way="disk" style="margin:0 0 6px 29px" ${way === 'disk' ? '' : raw('hidden')}><div class="row" style="flex-wrap:nowrap;justify-content:flex-start"><input type="text" id="copyfolder" aria-label="Folder for temporary files" value="${copyFolder || data.temporary || ''}" placeholder="${data.windows ? 'E:\\' : '/mnt/data'}" spellcheck="false">${window.__TAURI__ ? html`<button type="button" style="flex:none" data-copychoose>Choose…</button>` : ''}</div><p class="soft hint">${from.real ? `If the disk has ${size(from.used.bytes + 10e9)} free, you only have to switch tapes once. With less space, it takes several rounds. The disk should handle about 160 MB a second. If it’s slower, the drive has to keep stopping and starting.` : 'Any disk with enough free space will do.'}</p></div>
    ${from.real ? html`<p class="soft">Reading, writing and checking takes about ${copyTime(from)}, plus the time to switch tapes.</p>` : ''}${from.real && !inDrive(from) ? note('plain', `Put “${from.name}” in the drive to start.`) : ''}` : note('plain', `You need an empty ${from.real ? 'tape' : 'practice tape'} to copy to. ${from.real ? 'Put one in the drive and add it to your list first.' : 'Make a new one first.'}`)}
    <div class="row"><button type="button" data-close>Cancel</button>${list.length ? html`<button class="go" ${from.real && !inDrive(from) ? raw('disabled') : ''}>Start copying</button>` : ''}</div></form>`, true);
  sayRounds();
}
/** What the chosen amount of memory means for the person who has to switch the tapes. */
function sayRounds() {
  const at = $('#copyrounds'); if (!at) return;
  const { from, most } = copyWay, gb = +$('#copymemory').value, rounds = Math.ceil(from.used.bytes / (gb * GB));
  at.innerHTML = piece(!(gb >= 1) ? html`Enter how many GB to use.` : gb > most ? html`Only ${number(most)} GB can be used right now.` : rounds <= 1 ? html`<b>Everything fits at once${from.real ? ', so you switch tapes once' : ''}.</b>`
    : html`<b>${size(from.used.bytes)} takes about ${number(rounds)} rounds${from.real ? `, so you switch tapes about ${number(2 * rounds - 1)} times` : ''}.</b>`);
}
async function beginCopy(form) {
  const memory = $('[name=copyway]:checked', form).value === 'memory';
  if (!memory) copyFolder = $('#copyfolder').value.trim();
  await call('copy_tape', { from: form.dataset.copytape, to: $('#copyto').value, ...memory ? { memory: Math.round(+$('#copymemory').value * GB) } : { folder: copyFolder } });
  $('#dialog').close(); await refresh(); go('overview');
}
/** What the Overview says while it waits for one of the two tapes. */
const copyWait = (j, n) => n.role === 'write'
  ? [`Now put in “${n.name}”`, `OpenLTO has read the files from “${j.name}”. It continues once “${n.name}” is in the drive.`]
  : [`Put “${n.name}” back in`, `${n.left.files ? `There ${n.left.files === 1 ? 'is' : 'are'} ${count(n.left.files, 'more file')} to copy from it, ${size(n.left.bytes)}. ` : ''}${n.kept ? `You keep it here: ${n.kept}. ` : ''}OpenLTO continues once it’s in the drive.`];
const COPY_CLICKS = {
  copytape: copyDialog,
  copychoose: async () => { const f = await call('choose_folder'); const at = $('#copyfolder'); if (f && at) at.value = f; },
};

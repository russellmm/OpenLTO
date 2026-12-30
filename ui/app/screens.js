// The screens. Each one is drawn from what OpenLTO last said.
const SCREENS = [['overview', 'Overview'], ['backup', 'Back up'], ['restore', 'Restore'], ['files', 'Files'], ['tapes', 'Tapes'], ['drive', 'Drive'], ['tools', 'Tools'], ['activity', 'Activity'], ['settings', 'Settings'], ['help', 'Help']];
const KINDS = { backup: 'Backup', restore: 'Restore', check: 'Check', test: 'Drive test', copy: 'Copy' };
const head = (title, text, right = '') => html`<div class="head"><div><h1>${title}</h1><p>${text}</p></div><div class="row">${right}</div></div>`;
const page = (content, wide) => html`<div class="page ${wide ? 'wide' : ''}">${content}</div>`;
const share = j => j.all.bytes ? Math.min(1, j.done.bytes / j.all.bytes) : 0;
const result = r => tag(r.result === 'run' ? 'run' : r.result, r.text);

/** A guess has no more than two digits that mean anything. */
const roughly = n => { const p = 10 ** Math.max(0, Math.floor(Math.log10(n || 1)) - 1); return Math.round(n / p) * p; };
/** Somebody has to put in a tape. */
function waiting(j) {
  const n = j.need, d = data.drive, t = d?.state === 'ready' ? d.tape : null, known = t && data.tapes.find(x => x.serial === t.serial), stop = html`<button data-ask="stop" ${j.stopping ? raw('disabled') : ''}>${j.stopping ? 'Stopping…' : 'Stop…'}</button>`;
  const say = (title, text, now, buttons = '') => [html`<h1>${title}</h1><p>${text}</p>${now ? html`<p style="margin-top:12px">${now}</p>` : ''}<div class="row">${buttons}${stop}</div>`, slot()];
  const out = html`<button data-eject>Eject the tape</button>`, loading = d?.state === 'loading' ? 'The drive is loading a tape…' : '';
  if (!n.another && !n.copy && !n.role) return say(`Put in “${n.name}”`, `The next ${count(n.left.files)} to restore ${n.left.files === 1 ? 'is' : 'are'} on that tape. ${n.kept ? `You keep it here: ${n.kept}. ` : ''}OpenLTO continues on its own once it’s in the drive.`, loading || (t && t.serial !== n.tape ? `The tape in the drive is ${known ? `“${known.name}”` : 'a different one'}.` : ''), html`${t && t.serial !== n.tape ? out : ''}<button data-ask="lost">I don’t have this tape…</button>`);
  if (n.role) { const [title, text] = copyWait(j, n); return say(title, text, loading || (t && t.serial !== n.tape ? `The tape in the drive is ${known ? `“${known.name}”` : 'a different one'}.` : ''), t && t.serial !== n.tape ? out : ''); }
  if (n.copy) return say(`Now put in “${n.name}”`, `It’s for the second copy of ${j.name}: ${count(n.left.files)}, ${size(n.left.bytes)}. ${n.kept ? `You keep it here: ${n.kept}. ` : ''}OpenLTO continues on its own once it’s in the drive.`, loading || (t && t.serial !== n.tape ? `The tape in the drive is ${known ? `“${known.name}”` : 'a different one'}.` : ''), html`${t && t.serial !== n.tape ? out : ''}<button data-later>Do this later</button>`);
  const title = `“${n.name}” is full`, text = `${j.done.files ? `${size(j.done.bytes)} ${j.check ? 'is on tape and checked' : 'is on tape'}. ` : ''}The remaining ${size(n.left.bytes)} can go on another tape. You’ll need all of these tapes to restore everything, so keep them together.`;
  if (!n.real) return say(title, text, '', html`${data.tapes.filter(x => !x.real && !n.used.includes(x.serial) && x.free > x.capacity / 100).slice(0, 4).map(x => html`<button class="go" data-next="${x.serial}">Go on with “${x.name}”, ${size(x.free)} free</button>`)}<button data-ask="new">New practice tape…</button>`);
  if (!t) return say(title, text, loading || (d?.state === 'cleaning' ? 'There’s a cleaning cartridge in the drive.' : 'Put another tape in the drive.'));
  if (n.used.includes(t.serial)) return say(title, text, 'This tape is still in the drive. Take it out and put in another one.', out);
  if (t.write_protected) return say(title, text, 'The tape in the drive is write-protected. Eject it, slide the tab on the cartridge, and put it back in.', out);
  if (!t.changeable) return say(title, text, 'OpenLTO’s drive helper was started without permission to change the tape in the drive.', out);
  if (known?.program) return say(title, text, `The tape in the drive, “${known.name}”, was written by ${known.program}. OpenLTO can’t write to it.`, out);
  if (known) return say(title, text, `“${known.name}” is in the drive, with ${size(d.tape.free)} free.${known.used.files ? ` It already holds ${count(known.used.files)}. They stay on it.` : ''}`, html`<button class="go" data-next="${t.serial}">Continue on this tape</button>${out}`);
  return say(title, text, t.kind === 'ltfs' ? `The tape in the drive, ${t.label ? `“${t.label}”` : 'which has no name'}, isn’t in your list yet.` : t.kind === 'blank' ? 'There’s a new tape in the drive.' : t.kind === 'test' ? 'The tape in the drive only has data from an OpenLTO test.' : 'OpenLTO doesn’t recognize the tape in the drive.', html`${t.kind === 'ltfs' ? html`<button class="go" data-read>Add to my tapes</button>` : ''}<button class="${t.kind === 'blank' ? 'go' : ''}" data-ask="prepare">${t.kind === 'blank' ? 'Get it ready…' : 'Erase and use it…'}</button>${out}`);
}
/** The file it's at, on one line. What's on a tape is in folders for its backup, which don't say anything new. */
function fileLine(j) {
  const path = ['writing', 'checking', 'restoring', 'reading', 'copying'].includes(j.step) && (j.file || '').replace(/^OpenLTO\/[^/]+\/[^/]+\//, '');
  if (!path) return html`<p class="at" data-key="at"></p>`;
  const cut = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1;
  return html`<p class="at" data-key="at" title="${path}"><b>${path.slice(cut)}</b>${j.file_size >= 1e9 ? html`<span class="much">${size(j.file_done)} of ${size(j.file_size)}</span>` : ''}<span>${path.slice(0, cut).replace(/(.)[\\/]$/, '$1')}</span></p>`;
}
/** What the drive says while it works. Its advice is for later, since there's a tape in it now. */
function driveNotes(j) {
  const d = data.drive, warm = d?.live && d.temperature >= 55 && !j.stopping;
  return html`${warm ? note('warn', html`<b>The drive is at ${d.temperature} °C, which is too warm.</b> Make sure air can get to it. OpenLTO stops the job safely at 57 °C.`) : ''}${(j.warnings || []).map(w => note(w.level, html`<b>${w.what}</b> When this job is done: ${w.advice}`))}`;
}
/** What the drive warned about during a job that's over. */
const warningsOf = r => (r.alerts || []).map(n => data.warnings?.[n]).filter(Boolean);
function working(j) {
  if (j.need) return waiting(j);
  if (j.kind === 'test') return testing(j);
  const [now, after] = {
    'getting-ready': ['Getting the tape ready…'], winding: ['Winding to the place for your new files…', j.download ? `${size(j.download.done)} of ${size(j.download.all)} downloaded` : ''], ejecting: ['Ejecting the tape. The drive winds it back first, which can take a minute or two…'], looking: ['Looking through your folders…'], saving: ['Saving the list of files to the tape…'], finishing: ['Finishing the tape…'],
    listing: ['Checking the list of files on the tape…'], writing: j.download && !j.done.bytes ? [html`Downloading into memory first, so the tape doesn’t have to stop and start…`, `${size(j.download.done)} of ${size(j.download.all)} downloaded`] : !j.done.bytes ? ['Loading files into memory first, so the tape doesn’t have to stop and start…'] : [html`<b>${size(j.done.bytes)} of ${size(j.all.bytes)}</b> written`, j.download?.waiting ? 'The tape waits while more is downloaded into memory' : j.check ? 'Next, OpenLTO reads everything back to check it' : ''], checking: [html`<b>${size(j.done.bytes)} of ${size(j.all.bytes)}</b> checked`], restoring: [html`<b>${size(j.done.bytes)} of ${size(j.all.bytes)}</b> restored`], reading: [html`<b>${size(j.done.bytes)} of ${size(j.all.bytes)}</b> read from “${j.name}”`, 'Next, OpenLTO writes it to the new tape'], copying: [html`<b>${size(j.done.bytes)} of ${size(j.all.bytes)}</b> written to “${j.tape_name}”`, 'Next, OpenLTO reads the new tape back to check it'],
  }[j.step], moving = ['writing', 'checking', 'restoring', 'reading', 'copying'].includes(j.step) && !(j.step === 'writing' && !j.done.bytes), part = Math.round(share(j) * 100);
  const title = j.kind === 'restore' ? 'Restoring your files' : j.kind === 'copy' ? `Copying “${j.name}”` : j.kind === 'check' ? `${j.part ? 'Verifying' : 'Checking'} ${j.name}` : j.step === 'checking' ? `Checking ${j.name}` : `Backing up ${j.name}`;
  return [html`<h1>${title}</h1><p>${j.kind === 'copy' ? `“${j.tape_name}” is in the drive.` : j.kind === 'restore' ? `From the tape “${j.tape_name}”.` : j.kind === 'check' ? j.part ? `Reading back what hasn’t been verified yet on the tape “${j.tape_name}”.` : 'Reading every file on the tape.' : j.step === 'checking' ? `Reading it back from the tape “${j.tape_name}” to make sure every file is right.`  : `To the tape “${j.tape_name}”${j.copy ? `, copy ${j.copy} of 2` : ''}.`} Keep OpenLTO open until it’s done.</p>
    <div class="bar ${moving ? '' : 'busy'}" role="progressbar" aria-valuemin="0" aria-valuemax="100" ${moving ? raw(`aria-valuenow="${part}"`) : ''} aria-label="Progress"><i style="${moving ? `width:${share(j) * 100}%` : ''}"></i></div><div class="steps"><span>${now}</span><span>${after}</span></div>${fileLine(j)}${driveNotes(j)}
    <div class="row"><button data-ask="stop" ${j.stopping ? raw('disabled') : ''}>${j.stopping ? 'Stopping…' : 'Stop…'}</button></div>`, reels(j.reel || 0, !moving && j.step !== 'finishing')];
}
function testing(j) {
  const half = j.all.bytes / 2, bar = ['writing', 'checking'].includes(j.step) && j.done.bytes > 0;
  const [now, after] = {
    erasing: ['Erasing the tape. This takes a minute or two…'], basics: ['Running basic checks on the tape. This takes a few minutes…'], writing: bar ? [html`<b>${size(j.done.bytes)} of ${size(half)}</b> written`, 'Next, OpenLTO reads everything back and compares it'] : ['Writing…'],
    checking: bar ? [html`<b>${size(Math.max(0, j.done.bytes - half))} of ${size(half)}</b> read back`] : ['Rewinding to read everything back…'], jumping: ['Checking a few random spots on the tape…'], finishing: ['Getting the tape ready for backups again. This takes about 3 minutes…'],
  }[j.step] || ['Getting ready…'], part = Math.round(share(j) * 100);
  return [html`<h1>Testing the drive</h1><p>With the tape “${j.tape_name}”. Keep OpenLTO open until it’s done.</p>
    <div class="bar ${bar ? '' : 'busy'}" role="progressbar" aria-valuemin="0" aria-valuemax="100" ${bar ? raw(`aria-valuenow="${part}"`) : ''} aria-label="Progress"><i style="${bar ? `width:${share(j) * 100}%` : ''}"></i></div><div class="steps"><span>${now}</span><span>${after}</span></div>${driveNotes(j)}
    <div class="row"><button data-ask="stop" ${j.stopping ? raw('disabled') : ''}>${j.stopping ? 'Stopping…' : 'Stop…'}</button></div>`, reels(Math.max(0, j.reel || 0), !bar && !['basics', 'jumping'].includes(j.step))];
}
/** “A”, or “A”, “B” and “C” for something that took several. */
/** The tapes that still have to be checked before a backup is verified, by the names they have now. */
const leftToCheck = r => [...new Set((r.unproven || []).map(p => p.tape))].map(s => `“${data.tapes.find(t => t.serial === s)?.name || s}”`);
const inWords = l => l.length < 3 ? l.join(' and ') : `${l.slice(0, -1).join(', ')} and ${l.at(-1)}`;
const tapesOf = r => r.tapes?.length > 1 ? `the tapes ${r.tapes.slice(0, -1).map(t => `“${t}”`).join(', ')} and “${r.tapes.at(-1)}”` : `the tape “${r.tape_name}”`;
const HOT = ': the drive was too hot', CHECK_STOPPED = 'Stopped before everything was verified';
function finished(r) {
  if (!r) return [html`<h1>Put your files on tape</h1><p>Pick the folders you want to keep, pick a tape, and OpenLTO does the rest. It reads everything back afterward to make sure it’s right.</p><div class="row"><button class="go" data-go="backup">Back up files</button></div>`, slot()];
  const again = html`<button class="${r.problem_count ? '' : 'go'}" data-go="backup">Back up files</button><button data-go="restore">Restore files</button>`, see = r.problem_count ? html`<button class="go" data-problems="${r.id}">See which files</button>` : '', at = when(r.ended ?? r.started), amount = `${count(r.done.files)}, ${size(r.done.bytes)}`, hot = r.text.endsWith(HOT);
  if (hot) r = { ...r, text: r.text.slice(0, -HOT.length) };
  const frozen = r.frozen ? ` ${r.frozen === 1 ? '1 file was' : `${count(r.frozen)} were`} in use, so OpenLTO took ${r.frozen === 1 ? 'it' : 'them'} from a snapshot.` : '', took = r.took && r.done.files ? ` On tape, ${r.done.files === 1 ? 'it takes' : 'they take'} about ${size(r.took)}.` : '';
  const say = (title, text, buttons) => [html`<h1>${title}</h1><p>${hot ? html`<b>The drive got too hot, so OpenLTO stopped.</b> Let it cool down and make sure air can get to it before you continue. ` : ''}${took && text.endsWith(`${at}.`) ? `${text.slice(0, -at.length - 2)}${took} ${at}.` : text}${frozen}</p>${warningsOf(r).map(w => note(w.level, html`<b>The drive gave a warning: ${w.what}</b> ${w.advice}`))}<div class="row">${buttons}</div>`, stack(r.result === 'good')];
  if (r.kind === 'test') return say(r.result === 'bad' ? 'The drive didn’t pass the test' : r.tested ? r.result === 'good' ? 'The drive passed the test' : r.text.startsWith('Passed, with a warning') ? 'The drive passed, but gave a warning' : 'The drive passed, but something isn’t right' : 'The test was stopped', `${testResult(r)} ${r.tested ? `The tape was “${r.tape_name}”. ` : ''}${at}.`, html`${data.tested.some(x => x.serial === r.tape) ? html`<button class="go" data-tested="${r.tape}">See the details</button>` : ''}<button data-go="tools">Back to Tools</button>`);
  // Whatever came of it, it's not there anymore.
  if (r.gone) return say(`${r.name} is no longer on tape`, `${data.tapes.some(t => t.serial === r.tape) ? `“${r.tape_name}” was erased after this backup` : 'Its practice tape was deleted'}, so these files can’t be restored from it. To write them again, run the backup again. The backup was from ${at.replace(/^(Today|Yesterday)/, d => d.toLowerCase())}.`, html`<button class="go" data-go="backup">Back up files</button><button data-go="restore">Restore files</button>`);
  const first = r.kind === 'backup' && r.pass !== r.id && data.activity.find(x => x.id === r.pass), part = x => `“${x.tape_name}”: ${x.done.files ? `${count(x.done.files)}, ${size(x.done.bytes)}, written${x.checked ? ' and verified' : ''}` : 'nothing had changed'}.`;
  if (first && r.text === 'Second copy not made yet') return say(`${r.name} still needs its second copy`, `“${first.tape_name}” is done. When you have “${r.tape_name}”, put it in the drive and run this backup again. ${at}.`, html`<button class="go" data-run="${r.name}">Run it again</button><button data-go="restore">Restore files</button>`);
  const late = first && data.jobs.find(j => j.name === r.name)?.copies.find(c => c.state === 'behind' && c.tape === first.tape);
  if (late && first.result === 'good' && r.result === 'good') return say(`${r.name} is on both tapes, but some files changed in between`, `“${r.tape_name}” has the newest versions. To bring “${first.tape_name}” up to date, run this backup again. ${at}.`, html`<button class="go" data-run="${r.name}">Run it again</button><button data-go="restore">Restore files</button>`);
  if (first && first.result === 'good' && r.result === 'good') return say(`Both copies of ${r.name} are up to date`, `${part(first)} ${part(r)} ${at}.`, again);
  if (r.result === 'bad') return say(r.kind === 'restore' ? 'Your files weren’t all restored' : r.kind === 'copy' ? `“${r.name}” wasn’t copied` : r.kind === 'check' ? r.done.files || r.problem_count ? `${r.name} has a problem` : `${r.name} wasn’t ${r.part ? 'verified' : 'checked'}` : `${r.name} didn’t finish`, `${r.text}${/[.!?]$/.test(r.text) ? '' : '.'} ${at}.`, [see, again]);
  const bare = r.unknown ? `The drive read ${r.unknown < r.done.files ? count(r.unknown) : r.unknown === 1 ? 'it' : 'them'} without errors. Another program wrote ${r.unknown === 1 ? 'it' : 'them'} without checksums, so OpenLTO can’t fully verify ${r.unknown === 1 ? 'it' : 'them'}. ` : '';
  if (r.kind === 'restore') return say(r.result === 'good' ? 'Your files are back' : r.text, `${amount} restored. ${r.result !== 'good' || !r.done.files ? '' : r.unknown ? bare : 'Every file was verified. '}${at}.`, [see, again]);
  if (r.kind === 'copy') return say(r.result === 'good' ? `“${r.name}” is copied` : r.text === 'Copied, not verified' ? `“${r.name}” is copied, not verified` : r.problem_count ? `“${r.name}” is copied, but ${count(r.problem_count)} had problems` : `Copying “${r.name}” stopped early`, `${r.done.files ? `${amount}, now on “${r.tape_name}”${r.checked ? ' and verified' : ''}. ` : ''}${r.result === 'good' ? 'Keep the two tapes in different places. ' : r.text.startsWith('Stopped') ? `${r.text}. ` : ''}${at}.`, [see, again]);
  if (r.kind === 'check') return say(r.result === 'good' ? r.part ? `${r.name} is verified` : `Everything on ${r.name} is fine` : r.text, `${amount}, read back from the tape. ${bare}${at}.`, again);
  if (r.text === 'Stopped early') return say(`${r.name} was stopped early`, r.done.files ? `${amount} ${r.done.files === 1 ? 'was' : 'were'} written to ${tapesOf(r)} and can be restored. The next backup writes the rest. ${at}.` : `No files were written. ${at}.`, [see, again]);
  const later = r.result === 'warn' && !r.problem_count ? data.jobs.some(b => b.name === r.name && b.to_verify?.length) ? ' To verify them, click “Verify” on the Back up screen.' : ` To verify them, pick ${inWords(leftToCheck(r)) || 'the tape'} on the Tapes screen.` : '';
  if (r.text === 'Backed up, not verified') return say(`${r.name} is backed up, not verified`, `${amount} on ${tapesOf(r)}. ${r.tapes?.length > 1 && leftToCheck(r).length < r.tapes.length ? 'Some of the files haven’t been read back to verify them yet.' : 'The files weren’t read back to verify them.'}${later} ${at}.`, again);
  if (r.text === CHECK_STOPPED) return say(`${r.name} is backed up, not verified`, `${amount} on ${tapesOf(r)}. The check was stopped before all of them were read back.${later} ${at}.`, again);
  if (r.text === 'Only the new files are verified') return say(`${r.name} is backed up, not all verified`, `${amount}, new or changed, on ${tapesOf(r)}, read back and verified. Files from earlier backups haven’t been verified yet.${later} ${at}.`, again);
  if (r.text === 'Nothing has changed, not verified') return say(`${r.name} is up to date, not verified`, `Nothing has changed since the last backup, so there was nothing to write. But some files on ${tapesOf(r)} haven’t been verified yet.${later} ${at}.`, again);
  if (r.result === 'warn') return say(r.problem_count ? `${count(r.problem_count)} in ${r.name} had ${r.problem_count === 1 ? 'a problem' : 'problems'}` : `${r.name}: ${r.text[0].toLowerCase()}${r.text.slice(1)}`, `${amount} on ${tapesOf(r)}. ${at}.`, [see, again]);
  if (r.text === 'Nothing has changed') return say(`${r.name} is up to date`, `Nothing has changed since the last backup, so there was nothing to write. ${r.unchanged.files === 1 ? 'Your file is' : `All ${count(r.unchanged.files)} are`} already on ${tapesOf(r)}. ${at}.`, again);
  if (r.unchanged) return say(`${r.name} is backed up`, `${r.done.files ? `${count(r.done.files, 'new or changed file')}, ${size(r.done.bytes)}, ${r.done.files === 1 ? 'is' : 'are'} now on ${tapesOf(r)}.` : `No files were new or changed, but some were deleted. OpenLTO noted that on the tape “${r.tape_name}”.`} ${r.unchanged.files ? `The other ${count(r.unchanged.files)} ${r.unchanged.files === 1 ? 'is' : 'are'} the same as before. ` : ''}${!r.done.files ? '' : r.checked ? 'The new files were read back and verified. ' : 'The new files weren’t read back to verify them. '}${at}.`, again);
  return say(`${r.name} is backed up`, `${amount} on ${tapesOf(r)}. ${r.checked ? 'Every file was read back and verified.' : 'The files weren’t read back to verify them.'} ${at}.`, again);
}

/** The tapes that can hold the second copy: real ones next to a real one, practice tapes next to a practice tape. */
const seconds = () => { const first = data.tapes.find(t => t.serial === plan.tape); return first ? data.tapes.filter(t => t !== first && !t.program && t.real === first.real) : []; };
function secondCopy() {
  const list = seconds(), t = list.find(t => t.serial === plan.second);
  return html`<div data-key="second" style="margin-top:22px"><h2 style="margin-bottom:6px">Second copy</h2><label class="opt" style="border:0"><input type="checkbox" id="twice" ${plan.twice ? raw('checked') : ''}><span><b>Make a second copy on another tape</b><small>If one tape is lost or damaged, you still have everything. Keep the two in different places. OpenLTO writes one and then the other, and tells you when to switch tapes.${plan.web.length ? ' Files from the internet are downloaded again for the second one.' : ''}</small></span></label>
    ${!plan.twice ? '' : !plan.tape ? html`<p class="soft">Choose the first tape above.</p>` : list.length ? html`<select id="second" aria-label="Tape for the second copy" style="max-width:420px"><option value="" ${t ? '' : raw('selected')}>Choose a tape…</option>${list.map(x => html`<option value="${x.serial}" ${x === t ? raw('selected') : ''}>${x.name}, ${size(x.free)} free</option>`)}</select>` : html`<p class="soft">You need one more ${data.tapes.find(t => t.serial === plan.tape).real ? 'tape for this. Put it in the drive to add it to your list.' : 'practice tape for this.'}</p>`}</div>`;
}
/** How a saved backup's copies are doing. Green is only for two that were read back. */
const word = (kind, text) => html`<span class="grade ${kind}">${text}</span>`;
/** Whether what a saved backup wrote is still somewhere, and if not, why. */
function lostSince(b, r) {
  if (!r || ['run', 'bad'].includes(r.result) || !(r.done.files || r.unchanged) || b.copies.some(c => c.state !== 'missing')) return '';
  const { tape } = b.copies[0] || {};
  return data.tapes.some(t => t.serial === tape) ? 'Erased from the tape' : /^PRACTICE/.test(tape) ? 'Practice tape deleted' : 'Tape not in your list';
}
/** How many copies of a saved backup there are, in a word or two. */
function copyWord(b, r) {
  const lost = lostSince(b, r);
  if (lost) return html`<span class="soft">${lost === 'Tape not in your list' ? 'Not known' : 'None'}</span>`;
  if (!r) return html`<span class="soft">None yet</span>`;
  if (b.copies.length < 2) return html`<span class="soft">1 copy</span>`;
  const name = c => data.tapes.find(t => t.serial === c.tape)?.name, bad = b.copies.find(c => c.state !== 'ok');
  if (bad) return html`<span class="beside-name">${word('warn', `${b.copies.filter(c => c.state === 'ok').length} of 2`)}<small>${!name(bad) ? 'One tape was removed from OpenLTO' : bad.state === 'behind' ? `“${name(bad)}” is behind` : `Not on “${name(bad)}” yet`}</small></span>`;
  return b.copies.every(c => c.verified) ? word('good', '2 of 2') : html`<span class="beside-name">${word('warn', '2 of 2')}<small>Not all verified</small></span>`;
}
const lastRun = b => data.activity.find(r => r.kind === 'backup' && r.name === b.name);
/** How a saved backup is doing: good, warn, bad or plain, and in words. */
function standing(b) {
  const r = lastRun(b), lost = lostSince(b, r);
  if (lost) return ['warn', lost];
  if (!r) return ['plain', 'Not run yet'];
  return r.result === 'run' ? ['plain', 'Running'] : [r.result, r.result === 'bad' && r.text.length > 40 ? 'Failed' : r.text.startsWith(CHECK_STOPPED) ? 'Backed up, not verified' : r.text];
}
/** Whether files of a saved backup still have to be read back. If something else went wrong, running it again comes first. */
const canVerify = b => !!b.to_verify?.length && !['bad', 'run'].includes(lastRun(b)?.result);
/** Starts reading back what's left of a backup, if one of its tapes is in the drive. If not, it says which one to put in. */
function verify(name) {
  const b = data.jobs.find(j => j.name === name), tapes = b.to_verify.map(s => data.tapes.find(t => t.serial === s)).filter(Boolean), t = tapes.find(atHand);
  if (t) return start('check', { tape: t.serial, backup: name });
  const names = tapes.map(t => `“${t.name}”`), kept = tapes.length === 1 && tapes[0].kept;
  dialog(html`<h2>Put ${names.length > 1 ? 'one of its tapes' : names[0]} in the drive</h2><p>${names.length > 1 ? `${name} still has to be verified on ${inWords(names)}. Do them one at a time, in any order.` : `That’s the tape with ${name} on it.`} Then click “Verify” again.${kept ? html` You keep it here: <b>${kept}</b>.` : ''}</p><div class="row"><button class="go" data-close>OK</button></div>`);
}
/** Only the columns that say something. */
function savedList() {
  const twice = data.jobs.some(b => b.copies.length > 1), timed = data.jobs.some(nextStart), name = s => data.tapes.find(t => t.serial === s)?.name || (/^PRACTICE/.test(s) ? 'Deleted' : 'Not in your list'), tight = twice && timed ? 'extra' : 'mid', ran = twice || data.jobs.some(canVerify) ? 'mid' : 'hide';
  const cols = [{ id: 'name', name: 'Name' }, { id: 'when', name: 'Last run', cls: ran }, { id: 'result', name: 'Last result' }, twice && { id: 'copies', name: 'Copies' }, { id: 'tape', name: 'Tape', cls: tight }, timed && { id: 'next', name: 'Next run', cls: 'mid' }, { id: 'go', name: '', min: data.jobs.some(canVerify) ? 205 : 150 }].filter(Boolean);
  return grid(`saved${twice ? '2' : ''}${timed ? 't' : ''}`, cols, data.jobs.map(b => {
    const r = lastRun(b), now = data.job?.kind === 'check' && data.job.part && data.job.name === b.name, [kind, text] = now ? ['plain', 'Verifying'] : standing(b);
    return html`<tr data-key="${b.name}"><td><button class="link plain" data-job="${b.name}"><b>${b.name}</b></button></td><td class="soft ${ran}">${r ? when(r.started) : 'Never'}</td><td>${kind === 'plain' ? html`<span class="soft">${text}</span>` : word(kind, text)}</td>${twice ? html`<td>${copyWord(b, r)}</td>` : ''}<td class="soft ${tight} path">${[b.tape, b.second].filter(Boolean).map(name).join(', ')}</td>${timed ? html`<td class="soft mid">${nextStart(b).replace(/^Runs (.)/, (_, c) => c.toUpperCase())}</td>` : ''}
      <td class="num acts">${canVerify(b) ? html`<button class="link" data-verify="${b.name}" aria-label="Verify ${b.name}" title="Reads this backup back from the tape to make sure every file is right" ${data.job ? raw('disabled') : ''}>Verify</button>` : ''}${b.elsewhere ? html`<small>Runs in ${b.elsewhere}</small>` : html`<button class="link" data-run="${b.name}" aria-label="Run ${b.name} again" ${data.job ? raw('disabled') : ''}>${r ? 'Run again' : 'Run'}</button>`}<button class="link" data-forget="${b.name}" aria-label="Remove ${b.name} from your saved backups">Remove</button></td></tr>`;
  }), 'files tight tapelist saved');
}
/** The Back up screen, once there are backups to run again. A new one starts from here. */
const savedPage = () => page([head('Back up', 'Your saved backups. Run one again to bring it up to date, or click its name to change it.', html`<button class="go" data-new>New backup</button>`), plansCard(),
  plan.picks.size && !plan.saved ? html`<section class="card newcomer" data-key="draft">${icon('backup')}<p>You haven’t finished setting up <b>${plan.name || 'your new backup'}</b>.</p><div class="row"><button data-goon>Continue</button></div></section>` : '',
  html`<section class="card">${savedList()}</section>`]);
/** For the Overview screen: how the backups are doing. Everything that can be done with them is on the Back up screen. */
function backupsCard() {
  if (!data.jobs.length) return '';
  const notes = data.jobs.map(b => { const [kind, text] = standing(b), late = b.copies.length > 1 && kind === 'good' && b.copies.find(c => c.state !== 'ok'); return ['warn', 'bad'].includes(kind) ? [b.name, text, kind] : late ? [b.name, late.state === 'behind' ? 'One copy is behind' : 'Only on one tape', 'warn'] : null; }).filter(Boolean);
  const next = Object.entries(data.plans?.next || {}).filter(([n]) => data.jobs.some(b => b.name === n)).sort((a, b) => a[1] - b[1])[0], good = data.jobs.filter(b => standing(b)[0] === 'good').length;
  return html`<section class="card" data-key="backups"><div class="row"><h2>Backups</h2><span class="push">${notes.length ? tag(notes.some(n => n[2] === 'bad') ? 'bad' : 'warn', `${number(notes.length)} ${notes.length === 1 ? 'needs' : 'need'} attention`) : good === data.jobs.length ? tag('good', 'All verified') : ''}</span></div>
    <dl class="lines" style="margin-top:6px"><div><dt>Saved backups</dt><dd>${number(data.jobs.length)}</dd></div>${next ? html`<div><dt>Next run</dt><dd>${next[0]}, ${upcoming(next[1])}</dd></div>` : ''}${notes.slice(0, 4).map(([name, text, kind]) => html`<div data-key="${name}"><dt class="path">${name}</dt><dd>${word(kind, text)}</dd></div>`)}${notes.length > 4 ? html`<div><dt>And ${number(notes.length - 4)} more</dt><dd></dd></div>` : ''}</dl><button data-go="backup" style="margin-top:12px;width:100%">See your backups</button></section>`;
}
/** Only the way it's set up goes. What's on tape stays. */
function forgetDialog(name) {
  const b = data.jobs.find(j => j.name === name); if (!b) return;
  dialog(html`<h2>Remove “${name}” from your saved backups?</h2><p><b>Nothing on your tapes changes,</b> and you can still restore files from its backups. Only the way it’s set up is removed: its folders, filters and tape. ${b.when.days.length || b.when.on_tape ? 'It won’t run automatically anymore.' : ''}</p><div class="row"><button data-close>Cancel</button><button class="go" data-forgetnow="${name}">Remove</button></div>`);
}
function safetyCard() {
  const s = data.safety;
  if (!s?.files) return '';
  const two = s.files - s.one_tape;
  return html`<section class="card" data-key="safety"><div class="row"><h2>Files on two tapes</h2><span class="push">${s.busy ? html`<span class="soft">Counting…</span>` : s.one_tape ? tag('warn', two ? `${Math.floor(two / s.files * 100)}%` : 'None yet') : tag('good', 'All of them')}</span></div><div class="meter" style="margin:12px 0 10px"><i style="width:${two / s.files * 100}%"></i></div>
    ${s.one_tape ? html`<p>${count(s.one_tape)}, ${size(s.one_tape_bytes)}, ${s.one_tape === 1 ? 'is' : 'are'} on only one tape. If that tape is lost or damaged, you lose ${s.one_tape === 1 ? 'that backup' : 'those backups'}.</p><p class="soft" style="margin-top:4px">To fix this, open a saved backup and choose a tape for a second copy.</p><div class="row" style="margin-top:12px"><button data-single>See these files</button></div>` : html`<p class="soft">Every file is on at least two tapes. Keep the tapes in different places.</p>`}</section>`;
}

const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
/** Whether OpenLTO runs whenever the computer does, as automatic backups need. */
const staysOn = () => data.settings.sign_in && data.settings.background;
/** How OpenLTO starts, and what closing its window does. */
function startingCard() {
  const s = data.settings, option = (id, on, name, text, off) => html`<label class="opt"><input type="checkbox" id="${id}" ${on ? raw('checked') : ''} ${off ? raw('disabled') : ''}><span><b>${name}</b><small>${text}</small></span></label>`;
  const icon = data.windows ? 'Look for its icon in the notification area, next to the clock.' : 'Look for its icon in the bar with the clock. If your desktop doesn’t show one, open OpenLTO again to bring the window back.';
  return html`<section class="card" data-key="starting"><h2 style="margin-bottom:6px">Starting and closing</h2>
    ${option('signin', s.sign_in, data.windows ? 'Start with Windows' : 'Start when I sign in', data.windows ? 'OpenLTO starts when you sign in to Windows.' : 'OpenLTO starts together with your desktop.')}
    ${option('minimized', s.minimized, 'Start minimized', data.windows ? 'When OpenLTO starts with Windows, you only see its icon next to the clock. If you open it yourself, its window always shows.' : 'When OpenLTO starts at sign-in, its window stays closed. If you open it yourself, its window always shows.', !s.sign_in)}
    ${option('background', s.background, 'Keep OpenLTO running when I close its window', icon)}
    ${s.sign_in && s.background ? '' : html`<p class="soft" style="margin-top:6px">Automatic backups need both “${data.windows ? 'Start with Windows' : 'Start when I sign in'}” and “Keep OpenLTO running when I close its window” turned on, because they only run while OpenLTO is running.</p>`}</section>`;
}
/** When this backup starts by itself. */
function whenPart() {
  const w = plan.when, auto = plan.timed || w.on_tape;
  return html`<div data-key="when"><h2 style="margin:18px 0 6px">Run automatically</h2><label class="opt"><input type="checkbox" id="timed" ${plan.timed ? raw('checked') : ''}><span><b>On certain days</b><small>If the computer is off or the tape isn’t in the drive, it runs as soon as possible.</small></span></label>
    ${plan.timed ? html`<div class="row inner" data-key="days" style="margin:0 0 12px 29px;gap:6px">${DAYS.map((d, i) => html`<button type="button" class="day" data-day="${i}" aria-pressed="${w.days.includes(i)}">${d}</button>`)}<label for="at" class="soft" style="margin-left:10px">at</label><input type="time" id="at" value="${w.at}" style="width:auto"></div>` : ''}
    <label class="opt"><input type="checkbox" id="ontape" ${w.on_tape ? raw('checked') : ''}><span><b>When I insert its tape</b><small>OpenLTO updates that tape automatically. You have 30 seconds to cancel.</small></span></label>
    ${auto ? html`<label class="opt" data-key="stay"><input type="checkbox" id="stay" ${staysOn() ? raw('checked') : ''}><span><b>Keep OpenLTO running in the background</b><small>Automatic backups only run while OpenLTO is running. With this on, it starts when you sign in to your computer, and keeps running after you close the window.</small></span></label>` : ''}</div>`;
}
/** A time that's still to come. */
const upcoming = seconds => { const d = new Date(seconds * 1000), days = Math.round((new Date(d).setHours(0, 0, 0, 0) - new Date().setHours(0, 0, 0, 0)) / 864e5), clock = d.toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit' }); return `${days === 0 ? 'today' : days === 1 ? 'tomorrow' : d.toLocaleDateString('en-US', { weekday: 'long' })} at ${clock}`; };
const nextStart = b => { const t = data.plans?.next[b.name]; return [t && `Runs ${upcoming(t)}`, b.when.on_tape && (t ? 'or when you insert its tape' : 'Runs when you insert its tape')].filter(Boolean).join(', '); };
/** Backups that are about to start, or would if their tape were there. */
function plansCard() {
  const p = data.plans; if (!p || data.job) return '';
  const left = p.coming ? Math.max(0, Math.round(p.coming.at - p.now - (Date.now() - p.at) / 1000)) : 0;
  return html`${p.coming ? html`<section class="card newcomer" data-key="coming">${icon('activity')}<p>${p.coming.tape ? html`You inserted “${p.coming.tape_name}”, so <b>${p.coming.name}</b>` : html`It’s time for <b>${p.coming.name}</b>. It`} starts ${left > 2 ? `in ${left} seconds` : 'now'}.</p><div class="row"><button class="go" data-startnow>Start now</button><button data-notnow>Not this time</button></div></section>` : ''}
    ${p.waiting.map(w => html`<section class="card newcomer" data-key="wait${w.name}">${icon('tapes')}<p>It’s time for <b>${w.name}</b>. ${w.tapes.length ? `Put ${w.tapes.map(t => `“${t}”`).join(' or ')} in the drive, and it starts automatically.` : 'Its tape isn’t in your list anymore, so choose another one.'}</p>${w.tapes.length ? '' : html`<div class="row"><button data-job="${w.name}">Open it</button></div>`}</section>`)}`;
}

const perSecond = n => n == null ? '–' : `${size(n)}/s`;
/** How long the copying or verifying has taken so far. The whole job only shows if that's more. */
const elapsed = j => { const all = j.elapsed || 0, part = j.need ? all : j.elapsed_part ?? all; return ['Elapsed time', passed(part), all - part >= 1 ? `Whole job: ${passed(all)}` : '']; };
/** By the average speed since the start, and below that, by the speed of the last 30 seconds. */
const timeLeft = (name, l) => [`${name} (avg)`, l?.average == null ? '–' : l.average ? time(l.average) : 'Done', l?.lately ? `Last 30 sec: ${time(l.lately)}` : ''];

/** The numbers of a job that's over, and of nothing else. What's on all tapes is on the Files screen. */
const finishedFacts = r => !r ? [] : [...r.kind === 'test' ? [['Test data', size(r.done.bytes)]] : [[{ restore: 'Files restored', check: r.part ? 'Files verified' : 'Files checked', copy: 'Files copied' }[r.kind] || 'Files written', number(r.done.files)], ['Size', size(r.done.bytes), r.took ? `${size(r.took)} on tape` : '']], ['Time taken', r.ended > r.started ? passed(r.ended - r.started) : '–'], [r.tapes?.length > 1 ? 'Tapes' : 'Tape', r.tapes?.length > 1 ? r.tapes.join(', ') : r.tape_name]];

const PAGES = {
  overview() {
    const j = data.job, [text, picture] = j ? working(j) : finished(data.activity[0]);
    const buffer = j?.kind === 'backup' && j.step === 'writing' ? `Memory buffer: ${Math.min(100, Math.round(j.buffer * 100))}%` : '';
    const facts = j ? [j.download && ['winding', 'writing'].includes(j.step) ? ['Download', j.download.done >= j.download.all ? 'Done' : j.download.speed == null ? '–' : `${size(j.download.speed)}/s`, j.speed && !j.download.waiting ? `tape ${size(j.speed)}/s` : ''] : ['Speed', perSecond(j.speed), buffer], [j.download ? 'Average tape speed' : 'Average speed', perSecond(j.average), j.download ? buffer : ''], elapsed(j), ...j.copying ? [timeLeft('Time left copying', j.copying), timeLeft('Time left verifying', j.verifying)] : [timeLeft('Time left', j.left)], j.kind === 'test' ? ['Drive temperature', data.drive?.temperature == null ? '–' : `${data.drive.temperature} °C`] : ['Files', number(j.done.files), j.all.files ? `of ${number(j.all.files)}` : '']]
      : finishedFacts(data.activity[0]);
    return html`<section class="field"><div data-key="${j ? 'job' : 'idle'}">${text}</div><div data-key="${j ? 'job' : 'idle'}">${picture}</div></section>${facts.length ? html`<dl class="facts ${j ? 'many' : ''}" style="--n:${facts.length}">${facts.map(([a, b, c]) => html`<div><dt>${a}</dt><dd>${b} ${c ? html`<small>${c}</small>` : ''}</dd></div>`)}</dl>` : ''}${page(html`${plansCard()}
      <div class="tiles">${backupsCard()}<section class="card" data-key="drive">${driveCard()}</section>${safetyCard()}${lookCard()}</div>`)}`;
  },
  backup() {
    if (!view.making && data.jobs.length) return savedPage();
    const steps = ['What to back up', 'Which tape', 'Options'], total = sum?.total || { files: 0, bytes: 0 }, out = sum?.all_out || { files: 0, bytes: 0 };
    const tape = data.tapes.find(t => t.serial === plan.tape), last = since(), write = last ? last.write : total, room = (!tape || tape.real) && !counting && !delta?.busy ? last ? shrunk.new : shrunk.all : undefined, settled = tape && !counting && !delta?.busy && room !== null && write.files > 0, needs = room ? room.bytes : write.bytes, more = settled && needs > tape.free ? Math.max(2, Math.ceil((needs - tape.free) / tape.capacity) + 1) : 0, close = settled && !more && room?.most > tape.free, rules = plan.names.length + !!plan.larger + !!plan.since + !plan.hidden;
    const body = [
      () => html`<label for="name"><b>Name</b></label><input type="text" id="name" maxlength="80" value="${plan.name}" style="margin:6px 0 18px"><div class="parts" role="group" aria-label="What to back up">${[['folders', 'Folders and files'], ['types', `File types${plan.types.size ? ` (${plan.types.size} left out)` : ''}`], ['filters', `Filters${rules ? ` (${rules})` : ''}`]].map(([id, n]) => html`<button data-part="${id}" aria-pressed="${view.part === id}">${n}</button>`)}</div><div data-key="${view.part}">${{ folders: folderPart, types: typePart, filters: filterPart }[view.part]()}</div>`,
      () => html`<h2 style="margin-bottom:6px">Choose a tape</h2>${data.tapes.some(t => !t.program) ? grid('targets', [{ id: 'name', name: 'Tape' }, { id: 'free', name: 'Free', cls: 'num' }, { id: 'holds', name: 'Holds', cls: 'num' }, { id: 'kept', name: 'Where you keep it', cls: 'hide', min: 130 }], data.tapes.filter(t => !t.program).map(t => html`<tr data-key="${t.serial}" aria-selected="${plan.tape === t.serial}"><td><label class="file"><input type="radio" name="target" value="${t.serial}" ${plan.tape === t.serial ? raw('checked') : ''}><span class="beside-name"><b>${t.name}</b>${[inDrive(t) && 'In the drive', !t.real && 'Practice', t.cut_off && 'Last backup was cut off'].filter(Boolean).map(x => html`<small>${x}</small>`)}</span></label></td><td class="num">${size(t.free)}</td><td class="num">${t.used.files ? size(t.used.bytes) : 'Empty'}</td><td class="soft hide path">${t.kept}</td></tr>`), 'files tight tapelist') : ''}<p class="soft hint" style="margin-top:8px">New backups are added after what’s already on the tape. Nothing is erased.</p>${data.tapes.length ? '' : html`<p class="soft empty">You don’t have any tapes yet.</p>`}${stranger() ? html`<div style="margin-top:12px">${note('plain', html`The tape in your drive isn’t in this list yet. <button class="link" data-go="drive">Add it</button>`)}</div>` : ''}<div class="row" style="margin-top:12px">${tape ? html`<button data-rename="${tape.serial}">Rename “${tape.name}”…</button>` : ''}<button data-ask="new">New practice tape…</button></div>${secondCopy()}`,
      () => html`<h2 style="margin-bottom:6px">What to write</h2><label class="opt"><input type="radio" name="write" id="only" ${plan.everything ? '' : raw('checked')}><span><b>Only what’s new or changed</b> (recommended)<small>The first backup on a tape includes everything. After that, only new and changed files are added, so it’s faster and uses less tape. You can still restore everything as it was on any backup date.</small></span></label>
        ${delta && !delta.busy && !plan.everything ? html`<label class="opt inner" data-key="again"><input type="checkbox" id="again" ${plan.again ? raw('checked') : ''}><span><b>Write everything this time</b><small>Adds a new, complete copy to this tape. It’s worth doing now and then, so you have more than one copy of files that never change.</small></span></label>` : ''}<label class="opt" data-key="whole"><input type="radio" name="write" id="whole" ${plan.everything ? raw('checked') : ''}><span><b>Everything, every time</b><small>Takes longer and fills the tape faster, but every backup is a complete copy.</small></span></label>
        ${whenPart()}<h2 style="margin:18px 0 6px">When it’s done</h2><label class="opt" data-key="check" style="border:0"><input type="checkbox" id="check" ${plan.check ? raw('checked') : ''}><span><b>Check every file it wrote</b><small>Reads the files back from the tape and compares them. This takes about as long as writing them. You can also turn this off and do it another day, with “Verify” on the Back up screen.</small></span></label>${plan.saved ? html`<div class="opt" style="cursor:default"><span><b>Saved backup</b><small>Removing it from your list doesn’t delete anything from your tapes.</small><button data-forget="${plan.name}" style="margin-top:8px">Remove from my backups</button></span></div>` : ''}`,
    ][view.step]();
    const ready = !counting && total.files > 0, other = plan.twice && data.tapes.find(t => t.serial === plan.second), there = tape && (atHand(tape) || other && atHand(other)), chosen = tape && (!plan.twice || other);
    return page([head(plan.saved ? plan.name : 'Back up files', 'Pick your folders, pick a tape, and start.', html`${data.jobs.length ? html`<button data-allbackups>All backups</button>` : ''}<button data-new>Start over</button>`), html`<div class="tabs">${steps.map((s, i) => html`<button data-step="${i}" ${i === view.step ? raw('aria-current="step"') : ''}>${i + 1}. ${s}</button>`)}</div>
      <div class="two"><section class="card" data-key="step${view.step}">${body}</section><aside class="card"><small>This backup</small><p class="big ${counting || delta?.busy ? 'counting' : ''}">${size(write.bytes)}</p><p class="soft">${counting ? looked ? `Counting… ${count(looked, 'folder')} so far` : 'Counting…' : delta?.busy ? 'Comparing with the last backup…' : last ? `${count(write.files)} new or changed since the last backup` : count(total.files)}</p>${room === null ? html`<p class="soft counting">Working out its size on tape…</p>` : room ? html`<p style="margin-top:6px"><b>About ${size(roughly(room.bytes))} on tape</b></p><p class="soft">${room.bytes > write.bytes * .95 ? 'These files don’t compress much.' : 'The drive compresses your files. This is an estimate based on samples of them.'}</p>` : ''}
      <dl class="lines" style="margin:12px 0 16px">${last ? html`<div><dt>Last backup</dt><dd>${when(last.when)}</dd></div><div><dt>Same as before</dt><dd>${last.same.files ? `${count(last.same.files)}, ${size(last.same.bytes)}` : 'Nothing'}</dd></div>${last.gone.files ? html`<div><dt>Deleted since then</dt><dd>${count(last.gone.files)}</dd></div>` : ''}` : ''}<div><dt>Left out</dt><dd>${out.files ? html`<button class="link" data-ask="out">${count(out.files)}</button>` : 'Nothing'}</dd></div><div><dt>Tape</dt><dd>${tape ? tape.name : 'Not chosen yet'}</dd></div>${tape ? html`<div><dt>Free on it</dt><dd>${size(tape.free)}</dd></div>` : ''}<div><dt>Second copy</dt><dd>${plan.twice ? other ? other.name : 'Not chosen yet' : 'No'}</dd></div><div><dt>Check when it’s done</dt><dd>${plan.check ? 'Yes' : 'No'}</dd></div></dl>
      <div class="stack">${last?.nothing ? note('plain', 'Nothing has changed since the last backup. OpenLTO looks again when you start.') : ''}${sum?.problem_count ? html`<div class="note warn">${icon('warn')}<p>${count(sum.problem_count, 'file or folder', 'files or folders')} can’t be read. <button class="link" data-ask="unreadable">See why</button></p></div>` : ''}${more ? note('plain', `This takes about ${more} tapes. When “${tape.name}” is full, OpenLTO asks for ${tape.real ? 'the next one' : 'another practice tape'} and continues there. You’ll need all of them to restore everything.`) : close ? note('plain', `This should just fit on “${tape.name}”, but it’s close. If it doesn’t fit, OpenLTO asks for another tape and continues there.`) : ''}${plan.check ? '' : note('warn', 'If you skip checking, you won’t know whether the backup can be read.')}${tape && !there ? note('plain', `Put ${other ? `“${tape.name}” or “${other.name}”` : `“${tape.name}”`} in the drive to start.`) : ''}${data.job && view.step === 2 ? note('plain', 'OpenLTO is busy with a tape right now. You can start this when it’s done.') : ''}
      <div class="row">${view.step ? html`<button data-step="${view.step - 1}">Back</button>` : ''}${view.step < 2 ? html`<button class="go" style="flex:1" data-step="${view.step + 1}" ${view.step ? chosen ? '' : raw('disabled') : ready ? '' : raw('disabled')}>Next</button>` : html`<button data-savejob ${ready && chosen && !data.job ? '' : raw('disabled')}>Save</button><button class="go" style="flex:1" data-start ${ready && chosen && there && !data.job ? '' : raw('disabled')}>Start backup</button>`}</div></div></aside></div>`]);
  },
  restore() {
    return page([head('Restore files', 'Look through every tape you’ve written. You don’t need to put a tape in to look.'), html`<div class="browse"><section class="card" id="tree">${branches()}</section>
      <section class="card"><input type="search" id="query" placeholder="Search all tapes for a file or folder" aria-label="Search all tapes" value="${view.query}"><div style="margin-top:14px">${listing()}</div></section>
      <aside class="card">${basket()}</aside></div>`], true);
  },
  files: () => filesPage(), space: () => spacePage(),
  tools: () => toolsPage(), help: () => helpPage(),
  tapes: () => tapesPage(),
  drive() {
    const d = data.drive;
    if (!d) return page([head('Drive', 'Checking the drive…'), html`<section class="card"><p class="soft">This takes a second or two.</p></section>`]);
    if (!d.model) return page([head('Drive', 'Your tape drive and the tape in it'), html`<section class="card">${driveCard()}</section>`]);
    const n = v => v == null ? 'Not known' : number(v), hot = d.temperature >= 57 ? 'too hot' : d.temperature >= 55 ? 'too warm' : d.temperature >= 50 ? 'warm' : 'normal';
    return page([head('Drive', html`${d.model}, firmware ${d.firmware}`, html`<button data-eject ${data.job && !data.job.need || !['ready', 'problem'].includes(d.state) ? raw('disabled') : ''}>Eject the tape</button>`),
      d.in_use ? note('plain', d.live ? 'OpenLTO is using the drive right now. The temperatures are up to date. The other numbers are from before it started.' : 'OpenLTO is busy with a tape right now. These numbers are from before it started.') : '', d.alerts.map(a => note(a.level, html`<b>${a.what}</b> ${a.advice}`)),
      d.cleaning === 'now' ? note('bad', html`<b>The drive needs cleaning.</b> Put in a cleaning cartridge. The drive does the rest and ejects it when it’s done, usually within 5 minutes.`) : d.cleaning === 'due' ? note('warn', html`<b>The drive is due for cleaning.</b> Put in a cleaning cartridge when you’re done with this tape. The drive does the rest and ejects it when it’s done.`) : '', d.temperature >= 55 ? note('warn', `The drive is too warm. Make sure air can get to it${d.live ? '. At 57 °C, OpenLTO stops safely' : ', or let it rest for a while'}.`) : '',
      html`<div class="two"><section class="card">${loaded()}</section>
      <section class="card"><h2 style="margin-bottom:6px">Health</h2><dl class="lines"><div><dt>Drive temperature</dt><dd>${d.temperature == null ? 'Not known' : `${d.temperature} °C, ${hot}`}</dd></div>${d.was_too_hot == null ? '' : html`<div><dt>Ever too hot</dt><dd>${!d.was_too_hot ? 'No' : d.too_hot_ago == null ? 'Yes' : `Yes, ${d.too_hot_ago ? `${count(d.too_hot_ago, 'power-on hour')} ago` : 'within the last hour'}`}</dd></div>`}${cardLine(d)}<div><dt>Needs cleaning</dt><dd>${{ no: 'No', due: 'Soon', now: 'Yes, now' }[d.cleaning] || 'Not known'}</dd></div><div><dt>Used since last cleaning</dt><dd>${d.hours_since_cleaning == null ? 'Not known' : count(d.hours_since_cleaning, 'hour')}</dd></div><div><dt>Total write failures</dt><dd>${n(d.failed_writes)}</dd></div><div><dt>Total read failures</dt><dd>${n(d.failed_reads)}</dd></div><div><dt>Hours of use</dt><dd>${d.hours == null ? 'Not known' : count(d.hours, 'hour')}</dd></div><div><dt>Tapes loaded</dt><dd>${n(d.loads)}</dd></div><div><dt>Serial number</dt><dd>${d.serial}</dd></div></dl><p style="margin-top:10px">${see('heat', 'How warm may the drive get?')}</p></section></div>`]);
  },
  activity() {
    return page([head('Activity', 'Everything OpenLTO has done'), html`<section class="card">${data.activity.length ? grid('activity', [{ id: 'when', name: 'When' }, { id: 'what', name: 'What' }, { id: 'type', name: 'Type', cls: 'hide' }, { id: 'amount', name: 'Amount', cls: 'num hide' }, { id: 'result', name: 'Result' }, { id: 'go', name: '', min: 142 }], data.activity.map(r => html`<tr data-key="${r.id}"><td class="soft">${when(r.started)}${r.result !== 'run' && r.ended > r.started ? html`<br><small>Took ${passed(r.ended - r.started)}</small>` : ''}</td><td><b>${r.name}</b><br><small>${r.kind === 'check' && r.name === r.tape_name ? '' : `${{ restore: 'From', test: 'With', check: 'On' }[r.kind] || 'To'} ${r.tapes?.length > 1 ? r.tapes.join(', ') : r.tape_name}`}</small></td><td class="hide">${KINDS[r.kind]}</td><td class="num hide">${r.done.files ? html`${size(r.done.bytes)}<br><small>${count(r.done.files)}${r.took ? `, ${size(r.took)} on tape` : ''}</small>` : r.kind === 'test' && r.done.bytes ? size(r.done.bytes) : ''}</td><td>${r.result === 'bad' && r.text.length > 40 ? html`${tag('bad', 'Failed')}<br><small>${r.text}</small>` : result(r)}${r.tapes?.length > 1 && r.result !== 'run' && leftToCheck(r).length ? html`<br><small>Still to check: ${inWords(leftToCheck(r))}</small>` : ''}${warningsOf(r).length ? html`<br><small><button class="link" data-warned="${r.id}">${warningsOf(r).length === 1 ? 'Warning' : 'Warnings'} from the drive</button></small>` : ''}</td><td class="num">${r.problem_count ? html`<button data-problems="${r.id}">See which files</button>` : ''}</td></tr>`)) : html`<p class="soft">Nothing yet. Backups, restores, checks and drive tests show up here.</p>`}</section>`], true);
  },
  settings() {
    return page([head('Settings', 'Most people never need to change these.'), html`<section class="card"><h2 style="margin-bottom:6px">Backups</h2><label class="opt"><input type="checkbox" id="always" ${data.settings.check ? raw('checked') : ''}><span><b>Check new backups when they’re done</b><small>Reads every file back from the tape. You can still turn it off for a single backup.</small></span></label>${data.windows ? html`<label class="opt"><input type="checkbox" id="inuse" ${data.settings.snapshots ? raw('checked') : ''}><span><b>Back up files that other programs are using</b><small>Such as Lightroom catalogs, databases and mailboxes. When OpenLTO finds a file that’s in use, it copies it from a temporary Windows snapshot. This doesn’t work on network drives.</small></span></label>` : ''}</section>
      ${startingCard()}
      <section class="card" data-key="blocks"><h2 style="margin-bottom:6px">Tape blocks</h2><p class="soft" style="margin-bottom:10px">Tapes are written in blocks of one size. A tape keeps its block size until it’s erased, and OpenLTO reads both.</p><label for="blocksize" class="soft">Block size for new and erased tapes</label><select id="blocksize" style="max-width:320px;margin-top:6px;display:block">${[[512, '512 KB (recommended)'], [256, '256 KB']].map(([v, n]) => html`<option value="${v}" ${data.settings.block_kb === v ? raw('selected') : ''}>${n}</option>`)}</select>${data.windows ? '' : html`<label class="opt" style="margin-top:10px"><input type="checkbox" id="largeblocks" ${data.settings.large_blocks ? raw('checked') : ''}><span><b>Allow 512 KB blocks on Linux</b><small>Required for compatibility with tapes written with 512 KB blocks if your drive is connected through Thunderbolt, where Linux limits each block to 256 KB. It works with LSI SAS2 cards. Only while OpenLTO uses such a tape, a small part of it runs with administrator rights. All it can do is read and write blocks on the tape.</small></span></label>`}<p style="margin-top:10px">${see('blocks', 'Which block size should I use?')}</p></section>
      ${onlineCard()}
      ${previewsCard()}
      ${encryptionCard()}
      <section class="card"><h2 style="margin-bottom:6px">Reminders</h2><p class="soft" style="margin-bottom:10px">Tapes can go bad in storage without anyone noticing. OpenLTO reminds you on the Overview screen when it’s time to check one.</p><label for="remind" class="soft">Remind me when a tape hasn’t been checked for</label><select id="remind" style="max-width:320px;margin-top:6px;display:block">${[[6, '6 months'], [12, 'A year'], [24, '2 years'], [36, '3 years'], [0, 'Don’t remind me']].map(([v, n]) => html`<option value="${v}" ${data.settings.remind === v ? raw('selected') : ''}>${n}</option>`)}</select></section>
      <section class="card"><h2 style="margin-bottom:6px">Practice tapes</h2><label class="opt"><input type="checkbox" id="slow" ${data.settings.real_speed ? raw('checked') : ''}><span><b>Run at real tape speed</b><small>Backups, restores and checks take as long as on an LTO-6 drive: about 160 MB a second, plus the time to wind the tape. Turn it off to try things quickly.</small></span></label></section>
      <section class="card"><h2 style="margin-bottom:10px">Appearance</h2><label for="theme" class="soft">Colors</label><select id="theme" style="max-width:320px;margin-top:6px;display:block">${[['system', 'Same as my computer'], ['light', 'Light'], ['dark', 'Dark']].map(([v, n]) => html`<option value="${v}" ${data.settings.theme === v ? raw('selected') : ''}>${n}</option>`)}</select>${Object.keys(data.settings.columns || {}).length ? html`<p class="soft" style="margin:16px 0 8px">You’ve changed the width of some columns.</p><button data-widths>Reset all column widths</button>` : ''}</section>
      ${temporaryCard()}
      ${dataCard()}`]);
  },
};

/* ---------- the drive ---------- */
const inDrive = t => t.real && data.drive?.state === 'ready' && data.drive.tape?.serial === t.serial;
/** Whether the tape can be used right now. Practice tapes always can. */
const atHand = t => !t.real || inDrive(t);
/** A tape in the drive that isn't in the list yet. */
const stranger = () => data.drive?.state === 'ready' && data.drive.tape && !data.tapes.some(t => t.serial === data.drive.tape.serial);
const STATES = { empty: ['plain', 'No tape in it'], loading: ['run', 'Loading a tape'], cleaning: ['run', 'Cleaning cartridge in it'], ready: ['good', 'Ready'], problem: ['warn', 'Not ready'] };
const cardLine = d => d?.card == null ? '' : html`<div><dt>SAS card temperature</dt><dd>${d.card} °C</dd></div>`;
/** What the drive has counted during this job, for the tape that's in it. It asks every 30 seconds. */
function soFar() {
  const j = data.job, s = !j?.need && j?.so_far; if (!s) return '';
  const what = { backup: 'This backup', restore: 'This restore', check: 'This check', copy: 'This copy', test: 'This test' }[j.kind] || 'This job', several = j.kind === 'copy' || data.activity.find(r => r.result === 'run')?.tapes.length > 1;
  const row = (name, value) => html`<div><dt>${name}</dt><dd>${value}</dd></div>`, writes = ['writing', 'copying'].includes(j.step), reads = ['checking', 'restoring', 'reading'].includes(j.step);
  return html`<h3 style="margin-top:14px">${what}${several ? ', on this tape' : ' so far'}</h3><dl class="lines">${s.twice != null || writes ? row('Rewritten', s.twice == null ? '–' : share100(s.twice)) : ''}${row('Retries', number(s.retries))}${s.corrections != null || reads ? row('Corrected per 1,000 data sets', s.corrections == null ? '–' : perThousand(s.corrections)) : ''}</dl><p style="margin-top:8px">${see('numbers', 'What do these numbers mean?')}</p>`;
}
function driveCard() {
  const d = data.drive, warmth = cardLine(d), say = (title, text) => html`<h2 style="margin-bottom:6px">${title}</h2><p class="soft">${text}</p>${warmth && html`<dl class="lines" style="margin-top:10px">${warmth}</dl>`}`;
  if (!d) return say('Tape drive', 'Checking the drive…');
  if (d.state === 'none') return say('No tape drive', 'OpenLTO can’t find a tape drive. Check that it’s turned on and connected. You can still use practice tapes, and look through the files on tapes you’ve written.');
  if (d.state === 'rights') return say('Tape drive', data.windows ? 'Windows only lets administrators use a tape drive. Close OpenLTO, open it again, and choose Yes when Windows asks.' : 'You don’t have permission to use the tape drive. If you just installed OpenLTO, sign out and back in. Otherwise, add yourself to the “tape” group.');
  if (d.state === 'busy') return say('Tape drive', d.winding ? 'The tape is winding right now. That can take a few minutes.' : 'Another OpenLTO program is using it right now.');
  if (!d.model) return say('The tape drive isn’t answering', d.text);
  const t = d.tape && data.tapes.find(t => t.serial === d.tape.serial), [kind, text] = d.in_use ? ['run', 'Busy'] : STATES[d.state];
  return html`<div class="row" style="margin-bottom:6px"><h2>Tape drive</h2><span class="push">${tag(kind === 'plain' ? 'tapes' : kind, text)}</span></div><dl class="lines"><div><dt>Tape</dt><dd>${d.tape ? t?.name || d.tape.label || 'Not in your list yet' : 'None'}</dd></div><div><dt>Drive temperature</dt><dd>${d.temperature == null ? 'Not known' : `${d.temperature} °C`}</dd></div>${warmth}<div><dt>Needs cleaning</dt><dd>${{ no: 'No', due: 'Soon', now: 'Yes, now' }[d.cleaning] || 'Not known'}</dd></div></dl>${soFar()}<button data-go="drive" style="margin-top:12px;width:100%">${stranger() ? d.tape.kind === 'ltfs' ? 'Add this tape' : 'See this tape' : 'See the drive'}</button>`;
}
/** The tape in the drive, and what can be done with it. */
function loaded() {
  const d = data.drive, t = d.tape, off = data.job || d.in_use ? raw('disabled') : '', fixed = t?.write_protected || !t?.changeable ? raw('disabled') : off;
  if (d.state !== 'ready' || !t) return html`<h2 style="margin-bottom:6px">${{ empty: 'No tape in the drive', loading: 'Loading the tape…', cleaning: 'Cleaning cartridge' }[d.state] || 'The tape isn’t ready'}</h2><p class="soft">${{ empty: 'Put a tape in, and it shows up here.', loading: 'This takes up to a minute or two.', cleaning: 'The drive cleans itself and ejects the cartridge when it’s done.' }[d.state] || d.text}</p>`;
  const known = data.tapes.find(x => x.serial === t.serial), used = known?.used.files;
  const [kind, title, text, buttons] = known?.program ? ['other', known.name, `Written by ${known.program}. Holds ${count(used)}, ${size(known.used.bytes)}. OpenLTO can restore files from it, but can’t add to it.`, html`<button class="go" data-browse="${t.serial}">Browse files</button>`]
    : known ? [used ? 'ours' : 'blank', known.name, used ? `Holds ${count(used)}, ${size(known.used.bytes)}. ${size(known.free)} is free.` : `Empty and ready to use. It holds ${size(known.capacity)}.`, html`${used ? html`<button data-browse="${t.serial}">Browse files</button>` : ''}<button class="go" data-use="${t.serial}" ${fixed}>Back up to this tape</button>`]
    : t.kind === 'ltfs' ? ['ours', t.label || 'A tape without a name', 'This tape uses LTFS, the format OpenLTO uses. It isn’t in your list yet. OpenLTO can read what’s on it without changing anything.', html`<button class="go" data-read ${off}>Add to my tapes</button><button data-ask="prepare" ${fixed}>Erase it instead…</button>`]
      : t.kind === 'blank' ? ['blank', 'A new tape', 'This tape has never been used. Give it a name, and it’s ready for backups in a minute or two.', html`<button class="go" data-ask="prepare" ${fixed}>Get it ready…</button>`]
      : t.kind === 'test' ? ['ours', 'Tape from an OpenLTO test', 'This tape only has data from an OpenLTO test. You can use it for another test, or erase it and use it for backups.', html`<button class="go" data-ask="test" ${fixed}>Test again…</button><button data-ask="prepare" ${fixed}>Erase it for backups…</button>`]
        : ['other', t.label || 'Unrecognized tape', `${t.program ? `It was written by ${t.program}` : 'It isn’t in the LTFS format'}. If it’s from Uranium Backup, OpenLTO can restore its files. Looking at what’s on it changes nothing.`, html`<button class="go" data-read ${off}>See what’s on it</button><button data-ask="prepare" ${fixed}>Erase it instead…</button>`];
  return html`<div class="loaded"><div>${cartridge({ kind, full: known ? known.used.bytes / known.capacity : 0 })}</div><div><small>In the drive</small><h2 style="font-size:22px">${title}</h2><p class="soft" style="margin:6px 0 14px">${text}</p><div class="row">${buttons}</div></div></div>
    ${t.write_protected ? html`<div style="margin-top:14px">${note('plain', 'This tape is write-protected, so nothing on it can be changed. To write to it, eject it and slide the tab on the cartridge.')}</div>` : !t.changeable ? html`<div style="margin-top:14px">${note('plain', 'OpenLTO’s drive helper was started without permission to change this tape, so it can’t be changed by accident.')}</div>` : ''}
    ${known ? noteTexts(healthOf(t.serial)).map(([kind, text]) => html`<div style="margin-top:14px">${note(kind, text)}</div>`) : ''}
    <dl class="lines" style="margin-top:14px">${lastKnown(t.serial, known)}<div><dt>Type</dt><dd>${t.type || 'Not known'}</dd></div><div><dt>Serial number</dt><dd>${t.serial}</dd></div><div><dt>Times loaded</dt><dd>${t.loads == null ? 'Not known' : number(t.loads)}</dd></div></dl>${healthOf(t.serial)?.points.length ? html`<button class="link" data-health="${t.serial}" style="margin-top:8px">See its history…</button>` : ''}`;
}

/* ---------- restoring ---------- */
let backups = [], opening = true, shown = null, found = null; // every backup on the tapes, the open folder, the search results
const basketOf = new Map(); // tape and path → what was picked
const keyOf = (tape, path) => `${tape}|${path}`;
let took = new Map(); // how many files each line of the list has that were picked on the Files screen
function branches() {
  const groups = new Map(), by = view.by === 'tape' ? b => b.tape_name : b => b.job;
  backups.forEach(b => groups.set(by(b), [...groups.get(by(b)) || [], b]));
  return html`<div class="seg" role="group" aria-label="Arrange by">${[['job', 'By backup'], ['tape', 'By tape']].map(([id, n]) => html`<button data-by="${id}" aria-pressed="${view.by === id}">${n}</button>`)}</div>
    ${backups.length ? html`<ul class="branches">${[...groups].map(([name, list]) => html`<li data-key="${name}"><button data-group="${name}" aria-expanded="${view.group === name}">${icon(view.by === 'tape' ? 'tapes' : 'stack')}${name}</button>${view.group === name ? html`<ul>${list.map(b => html`<li data-key="${b.tape}${b.path}"><button data-place="${b.path}" data-on="${b.tape}" ${!view.query && shown && shown.tape === b.tape && within2(shown.path, b.path) ? raw('aria-current="true"') : ''}><span class="beside-name"><span>${when(b.when)}</span><small>${view.by === 'tape' ? b.job : b.tape_name}${b.changes_only ? ', changes only' : ''}${b.result === 'complete' ? '' : `, ${{ stopped: 'stopped early', 'tape full': 'tape was full', 'cut off': 'cut off' }[b.result] || b.result}`}</small></span></button></li>`)}</ul>` : ''}</li>`)}</ul>` : html`<p class="soft empty">${opening ? 'Opening the list…' : 'There are no backups on your tapes yet.'}</p>`}`;
}
const within2 = (path, top) => path === top || path.startsWith(top + '/');
/** Whether a folder that something is in was picked. */
const covered = (tape, path) => { for (let i; (i = path.lastIndexOf('/')) > 0;) { path = path.slice(0, i); if (basketOf.has(keyOf(tape, path))) return true; } return false; };
/** The folders that hold something that was picked. */
function holders() {
  const all = new Set();
  for (const p of basketOf.values()) for (let path = p.path, i; (i = path.lastIndexOf('/')) > 0;) { path = path.slice(0, i); const k = keyOf(p.tape, path); if (all.has(k)) break; all.add(k); }
  return all;
}
const markOf = (tape, e, some) => { const k = keyOf(tape, e.path), n = took.get(k); return basketOf.has(k) || covered(tape, e.path) || n && n >= e.size.files ? 'on' : n || some.has(k) ? 'some' : 'off'; };
function pickRow(tape, e, where, some) {
  const mark = markOf(tape, e, some), above = covered(tape, e.path);
  return html`<tr data-key="${tape}${e.path}"><td><input type="checkbox" data-get="${e.path}" data-on="${tape}" data-mark="${mark}" aria-label="Restore ${e.name}" ${mark === 'on' ? raw('checked') : ''} ${above ? raw('disabled') : ''}></td><td><span class="file">${icon(e.file ? 'file' : 'folder')}<span class="beside-name">${e.file ? e.name : html`<button class="link plain" data-place="${e.path}" data-on="${tape}">${e.name}</button>`}${where ? html`<small>${where}</small>` : ''}</span></span></td>${where ? '' : html`<td class="soft hide num">${day(e.when)}</td>`}<td class="num">${size(e.size.bytes)}</td></tr>`;
}
function listing() {
  const some = holders(), box = (marks, label, off) => ({ id: 'pick', name: '', fixed: 30, title: allBox('restore', marks.every(m => m === 'on') ? 'on' : marks.some(m => m !== 'off') ? 'some' : 'off', label, off || !marks.length) });
  const table = (first, list, extra, dates = true) => html`${grid(dates ? 'restore' : 'search', [first, { id: 'name', name: 'Name' }, ...dates ? [{ id: 'changed', name: 'Changed', cls: 'hide num' }] : [], { id: 'size', name: 'Size', cls: 'num' }], list, 'tight')}${extra ? html`<p class="soft hint">${extra}</p>` : ''}`;
  if (view.query.trim()) {
    if (!found) return html`<p class="soft empty">Searching…</p>`;
    if (!found.count) return html`<p class="soft empty">No file or folder on your tapes matches that. Try a shorter word.</p>`;
    const run = e => backups.find(b => b.tape === e.tape && within2(e.path, b.path)), newest = [...found.hits].sort((a, b) => (run(b)?.when ?? 0) - (run(a)?.when ?? 0));
    return html`<div class="row" style="margin-bottom:10px"><h2>Search results</h2><span class="soft push">${number(found.count)} found</span></div>${table(box(newest.map(e => markOf(e.tape, e, some)), found.count > newest.length ? `Select the first ${number(newest.length)}` : 'Select all'), newest.map(e => pickRow(e.tape, e, html`${pathOf(place(e))} · Changed ${day(e.when)}. In ${run(e)?.job ?? e.tape_name}${run(e) ? `, ${when(run(e).when)}` : ''}`, some)), found.count > found.hits.length ? `Showing the first ${found.hits.length}. Type more of the name to narrow it down.` : '', false)}`;
  }
  if (!shown) return html`<p class="soft empty">${opening ? '' : backups.length ? 'Pick a backup on the left, or search for a file by name.' : 'Once you’ve made a backup, you can look through it here.'}</p>`;
  const run = backups.find(b => b.tape === shown.tape && within2(shown.path, b.path));
  return html`<div class="crumbs">${shown.trail.map((c, i) => html`${i ? icon('right') : ''}<button class="link" data-place="${c.path}" data-on="${shown.tape}">${c.name}</button>`)}<span class="soft push">${count(shown.count, 'item')}</span></div>${run?.changes_only ? html`<p class="soft" style="margin-bottom:10px">This backup only wrote what had changed, but you’re seeing everything as it was at the time.</p>` : ''}${shown.missing != null ? note('warn', `This backup depends on an earlier one on the tape “${shown.missing}”, which isn’t in OpenLTO. Files that are only on that tape aren’t shown.`) : ''}${table(box(shown.entries.map(e => markOf(shown.tape, e, some)), 'Select all', covered(shown.tape, shown.path)), shown.entries.map(e => pickRow(shown.tape, e, '', some)), shown.count > shown.entries.length ? `Showing the first ${number(shown.entries.length)}. Search to find the others, or restore the whole folder.` : '')}`;
}
/** The folder a file on tape came from, as it was on disk. */
function place(e) {
  const parts = e.path.split('/').slice(3, -1);
  return !parts.length ? '' : parts[0] === 'root' ? '/' + parts.slice(1).join('/') : /^[A-Z]$/.test(parts[0]) ? `${parts[0]}:\\${parts.slice(1).join('\\')}` : parts.join('\\');
}
function basket() {
  const picked = [...basketOf.values()], total = picked.reduce((a, p) => ({ files: a.files + p.size.files, bytes: a.bytes + p.size.bytes }), taken), tapes = [...new Set([...picked.map(p => p.tape), ...taken.tapes])].map(s => data.tapes.find(t => t.serial === s)).filter(Boolean), most = 100;
  if (!picked.length && !taken.files) return html`<h2>Nothing picked yet</h2><p class="soft" style="margin-top:6px">Check the files or folders you want back.</p>`;
  const to = view.to;
  return html`<small>To restore</small><p class="big">${size(total.bytes)}</p><p class="soft">${count(total.files)}</p><ul class="lines close scroll" style="margin:8px 0">${taken.list.map(p => html`<li data-key="${p.file} ${p.run}"><span class="path">${p.name}<br><small>${pathOf(p.folder)}</small></span><button class="link" data-untake="${p.file}" data-run="${p.run}">Remove</button></li>`)}${taken.files > taken.list.length ? html`<li data-key="many"><span>${count(taken.files)} you picked on the Files screen</span><button class="link" data-untakeall>Remove</button></li>` : ''}${picked.slice(0, most).map(p => html`<li data-key="${keyOf(p.tape, p.path)}"><span class="path">${p.name}</span><button class="link" data-drop="${keyOf(p.tape, p.path)}">Remove</button></li>`)}${picked.length > most ? html`<li data-key="rest" class="soft">And ${number(picked.length - most)} more</li>` : ''}</ul>${picked.length > 1 ? html`<button class="link" data-unpick>Remove all</button>` : ''}
    <h3 style="margin-top:14px">${tapes.length === 1 ? 'From this tape' : `From these ${tapes.length} tapes`}</h3>${tapes.map(t => html`<p class="soft" data-key="${t.serial}">${t.name}${t.kept && !inDrive(t) ? html`<br><small>You keep it here: ${t.kept}</small>` : ''}</p>`)}
    <h3 style="margin:14px 0 6px">Put them in</h3><select id="where" aria-label="Where to put restored files"><option value="original" ${to === 'original' ? raw('selected') : ''}>Their original folders</option><option value="folder" ${to === 'folder' ? raw('selected') : ''}>Another folder…</option></select>${to === 'folder' ? html`<div class="row" style="margin-top:8px"><input type="text" id="folder" placeholder="${data.windows ? 'D:\\Restored' : '/home/me/restored'}" aria-label="Folder to restore to" value="${view.folder}" style="flex:1 1 120px;width:auto">${window.__TAURI__ ? html`<button data-choose>Choose…</button>` : ''}</div>` : ''}
    <h3 style="margin:14px 0 6px">If a file already exists</h3><select id="existing" aria-label="If a file already exists">${[['both', 'Keep both'], ['newer', 'Keep the newer one'], ['skip', 'Skip it'], ['replace', 'Replace it']].map(([v, n]) => html`<option value="${v}" ${view.existing === v ? raw('selected') : ''}>${n}</option>`)}</select>
    ${data.job ? html`<div style="margin-top:14px">${note('plain', 'OpenLTO is busy with a tape right now. You can restore when it’s done.')}</div>` : ''}<button class="go" data-restore style="width:100%;margin-top:16px" ${data.job || to === 'folder' && !view.folder.trim() ? raw('disabled') : ''}>Restore</button>`;
}

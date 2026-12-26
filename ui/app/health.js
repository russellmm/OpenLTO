// How each tape does over time, and which ones need a look.
const KINDS_OF_WORK = { backup: 'Backup', check: 'Check', restore: 'Restore', test: 'Full test', copy: 'Copy' };
const healthOf = serial => data.health?.[serial];
const warningsIn = p => (p?.alerts || []).map(n => data.warnings?.[n]).filter(Boolean);
/** In words, what somebody should know about a tape. The worst comes first. */
const noteTexts = h => (h?.notes || []).map(n => ({
  failed: ['bad', `On ${day(n.when)}, the drive couldn’t write or read some of the data on this tape, even after retrying. Check every file on it, and copy what you need to another tape.`],
  alerts: [warningsIn(n).some(w => w.level === 'bad') ? 'bad' : 'warn', `On ${day(n.when)}, the drive gave ${warningsIn(n).length === 1 ? 'a warning' : 'warnings'}: ${warningsIn(n).map(w => `${w.what} ${w.advice}`).join(' ')}`],
  writing: ['warn', `The drive had to rewrite ${share100(n.to)} of the last large job. That’s usually ${share100(n.from)} for this tape. It may have been a one-time problem, so see how the next backup goes before you stop using the tape.`],
  reading: ['warn', 'This tape needed much more error correction than usual. The data still came back correctly, but make sure you have a second copy of what’s on it.'],
  unread: ['warn', `This tape hasn’t been fully checked since ${day(n.since)}. Put it in the drive and click “Check every file”, so you find any problem while you can still fix it.`],
}[n.kind]));
/** The same in a few words, for lists. */
const shortNotes = h => (h?.notes || []).map(n => ({ failed: 'Had read or write failures', alerts: 'The drive gave a warning', writing: 'Needed more rewriting than usual', reading: 'Needed more error correction than usual', unread: `Not checked since ${day(n.since)}` }[n.kind]));
const tapesToLookAt = () => data.tapes.filter(t => healthOf(t.serial)?.notes.length);
function lookCard() {
  const list = tapesToLookAt(), bad = list.some(t => noteTexts(healthOf(t.serial)).some(([kind]) => kind === 'bad'));
  return list.length ? html`<section class="card" data-key="look"><div class="row"><h2>Tapes that need attention</h2><span class="push">${tag(bad ? 'bad' : 'warn', number(list.length))}</span></div><ul class="look">${list.slice(0, 5).map(t => html`<li data-key="${t.serial}"><button class="link" data-totape="${t.serial}">${t.name}</button><small>${shortNotes(healthOf(t.serial)).join('. ')}</small></li>`)}</ul>${list.length > 5 ? html`<p class="soft">And ${number(list.length - 5)} more, marked in your list of tapes.</p>` : ''}</section>` : '';
}
/** For the Drive screen: how the tape did lately, and when it was used. */
function lastKnown(serial, known) {
  const h = healthOf(serial), l = h?.lately, life = h?.points.find(p => p.life_written != null), checked = h?.points.find(p => p.whole && p.kind !== 'test' && p.when >= (known?.made || 0));
  const row = (name, value, small) => html`<div><dt>${name}${small ? html`<small>${small}</small>` : ''}</dt><dd>${value}</dd></div>`;
  return html`${l?.grade ? html`${row('Grade', gradeTag(l.grade), basedOn(l))}${l.wrote ? row('Rewritten', share100(l.twice)) : ''}${row('Retries', number(l.retries))}` : row('Grade', 'Not known yet', known?.program ? '' : 'OpenLTO can tell how good this tape is after writing at least 4 GB to it, in backups or a full test.')}
    ${known?.used.files ? html`${row('Last written', known.written ? day(known.written) : 'Not known')}${checked ? row('Last fully checked', day(checked.when)) : ''}` : ''}${life ? row('Total written', size(life.life_written)) : ''}`;
}
/** The share written twice in every job with enough data, from the oldest to the newest. */
function overTime(points) {
  const list = points.filter(p => p.twice != null && p.wrote >= 4e9).slice(0, 60).reverse();
  if (list.length < 2) return '';
  const top = Math.max(.05, ...list.map(p => p.twice));
  return html`<h3>Rewritten, job by job</h3><div class="bars few" role="img" aria-label="From ${day(list[0].when)} to ${day(list.at(-1).when)}, at most ${share100(top)}"><small>${share100(top)}</small><div>${list.map(p => html`<span title="${KINDS_OF_WORK[p.kind]}, ${when(p.when)}: ${share100(p.twice)} of ${size(p.wrote)}"><i style="height:${Math.max(1, p.twice / top * 100)}%"></i></span>`)}</div><small>0%</small></div><p class="soft">From ${day(list[0].when)} on the left to ${day(list.at(-1).when)} on the right. Jobs under 4 GB aren’t included, because they’re too small to tell you much.</p>`;
}
/** What a tape is called, with its grade and the number that stays the same whatever it's called. */
const tapeTitle = (serial, name, grade) => html`<div class="row" style="justify-content:flex-start;margin:0"><h2 style="margin:0">${name}</h2>${grade ? gradeTag(grade) : ''}</div><p class="soft" style="margin:2px 0 10px">Serial number ${serial}${data.tapes.some(t => t.serial === serial) ? '' : ' · Not in your list'}</p>`;
function healthDialog(serial) {
  const h = healthOf(serial), t = data.tapes.find(t => t.serial === serial), name = t?.name || data.drive?.tape?.label || serial; if (!h) return;
  const last = h.points.find(p => p.life_written != null || p.loads != null), hot = h.points.map(p => p.was_too_hot).filter(x => x != null), row = (name, value) => html`<div><dt>${name}</dt><dd>${value}</dd></div>`;
  const now = () => html`${tapeTitle(serial, name, h.lately.grade)}<div class="scroll tested">
    ${noteTexts(h).map(([kind, text]) => note(kind, text))}
    <p>${h.points.length ? 'OpenLTO records how this tape performs in every backup, check, restore and test, so you can see whether it’s getting worse.' : 'There’s no history yet. From now on, OpenLTO records how this tape performs in every backup, check, restore and test.'}</p>
    ${h.read || h.lately.grade ? html`<dl class="lines close">${h.lately.grade ? row('Grade based on', basedOn(h.lately)) : ''}${!h.read ? '' : row('Last fully checked', h.points.some(p => p.whole && p.when === h.read) ? when(h.read) : `Never. Written ${day(h.read)}`)}${last?.loads != null ? row('Put in a drive', count(last.loads, 'time')) : ''}${last?.life_written != null ? row('Total written', size(last.life_written)) : ''}${last?.life_read != null ? row('Total read', size(last.life_read)) : ''}${hot.length ? row('Ever too hot in a drive', hot.includes(true) ? 'Yes' : 'No') : ''}</dl>` : ''}
    ${overTime(h.points)}
    ${h.points.length ? html`<h3>All jobs</h3>${grid('health', [{ id: 'when', name: 'When' }, { id: 'what', name: 'What' }, { id: 'wrote', name: 'Written', cls: 'num' }, { id: 'read', name: 'Read', cls: 'num' }, { id: 'twice', name: 'Rewritten', cls: 'num' }, { id: 'tries', name: 'Retries', cls: 'num' }, { id: 'fixes', name: 'Corrected', cls: 'num hide' }], h.points.map(p => html`<tr data-key="${p.when}${p.kind}"><td class="soft">${when(p.when)}</td><td>${KINDS_OF_WORK[p.kind]}${p.kind === 'backup' ? html`, ${p.name}` : ''}${warningsIn(p).map(w => html`<br><small>${w.what}</small>`)}</td><td class="num">${p.wrote ? size(p.wrote) : '–'}</td><td class="num">${p.read ? size(p.read) : '–'}</td><td class="num">${p.wrote && p.twice != null ? share100(p.twice) : '–'}</td><td class="num">${retries(p) == null ? '–' : number(retries(p))}</td><td class="num hide">${p.corrections == null ? '–' : perThousand(p.corrections)}</td></tr>`), 'files tight')}<p class="soft hint">Rewritten: the drive checks data right after writing it, and rewrites anything weak. Retries: the drive had to stop, go back and try again. Corrected: how much data, out of every 1,000 pieces, needed extra error correction.</p>` : ''}</div>
    <div class="row">${data.tested.some(x => x.serial === serial) ? html`<button data-tested="${serial}">Newest full test</button>` : ''}<button class="go" data-close>Done</button></div>`;
  dialog(now(), true); listed = now;
}
const HEALTH_CLICKS = { health: healthDialog, totape: v => { view.tape = v; view.tapeFind = ''; view.tapeKind = 'all'; go('tapes'); } };

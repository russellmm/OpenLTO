// The Tools screen: things that aren't everyday work, such as recovering old tapes and testing the drive.
const TESTS = [[5, 'Short', '5 GB, about 10 minutes', 'A basic check of the drive and the tape. It only covers the first part of the tape.'], [50, 'Medium', '50 GB, about 20 minutes', 'Covers the full length of the tape almost three times. Best for comparing tapes.'], [500, 'Long', '500 GB, about 2 hours', 'A thorough test, for a drive or tape you’re not sure about.']];
let checked = null, cleanings = null; // the last quick check, and how often the drive had been cleaned when the window opened

/** Why the drive can't be used right now, if it can't. */
function driveTrouble() {
  const d = data.drive;
  if (!d) return 'Checking the drive…';
  if (data.job || d.in_use) return 'OpenLTO is busy with a tape right now. You can use these tools when it’s done.';
  if (d.state === 'none') return 'OpenLTO can’t find a tape drive. Check that it’s turned on and connected.';
  if (d.state === 'rights') return data.windows ? 'Windows only lets administrators use a tape drive. Close OpenLTO, open it again, and choose Yes when Windows asks.' : 'You don’t have permission to use the tape drive.';
  if (d.state === 'busy') return d.winding ? 'The tape is winding right now. That can take a few minutes.' : 'Another OpenLTO program is using the drive right now.';
  return d.model ? '' : 'The tape drive isn’t answering.';
}
/** Why there's no tape to work with, if there isn't. */
const tapeTrouble = () => driveTrouble() || { empty: 'There’s no tape in the drive.', loading: 'The drive is loading a tape…', cleaning: 'There’s a cleaning cartridge in the drive.' }[data.drive.state] || (data.drive.state === 'ready' && data.drive.tape ? '' : 'The tape in the drive isn’t ready.');
/** What's in the way of one tool. If it's in the way of all of them, the top of the screen says so once. */
const own = trouble => trouble && trouble !== driveTrouble() ? trouble : '';
const tool = (key, name, title, text, body) => html`<section class="card tool" data-key="${key}"><div class="row">${icon(name)}<h2>${title}</h2></div><p class="soft">${text}</p>${body}</section>`;

function toolsPage() {
  if (cleanings == null && data.drive?.cleanings != null) cleanings = data.drive.cleanings;
  return page([head('Tools', 'Recover old tapes, and check your drive and tapes'), driveTrouble() ? note('plain', driveTrouble()) : '', html`<div class="tools">${recoverTool()}${checkTool()}${testTool()}${cleanTool()}${renameTool()}${spaceTool()}${compareTool()}${reportTool()}</div>`]);
}
function recoverTool() {
  const trouble = tapeTrouble(), t = data.drive?.tape, known = t && data.tapes.find(x => x.serial === t.serial), others = data.tapes.filter(x => x.program && x !== known);
  const [now, button] = trouble ? [own(trouble) && `${trouble}${data.drive?.state === 'empty' ? ' Slide the tab on the old tape to write-protect it, and put it in.' : ''}`, html`<button class="go" disabled>See what’s on it</button>`]
    : known?.program ? [html`<b>${known.name}</b> is in the drive. ${known.program} wrote it, and it holds ${count(known.used.files)}.`, html`<button class="go" data-browse="${t.serial}">Browse files</button>`]
    : known ? [html`<b>${known.name}</b> is in the drive. ${known.used.files ? 'It’s already in your list of tapes.' : 'It’s in your list of tapes, and it’s empty.'}`, known.used.files ? html`<button data-browse="${t.serial}">Browse files</button>` : '']
    : t.kind === 'blank' ? ['The tape in the drive is new. There’s nothing on it.', '']
    : t.kind === 'test' ? ['The tape in the drive only has data from an OpenLTO test, so there’s nothing to recover.', '']
    : [`${t.kind === 'ltfs' ? `The tape in the drive${t.label ? `, “${t.label}”,` : ''} uses LTFS, so OpenLTO can read it.` : 'OpenLTO doesn’t recognize the tape in the drive.'}${t.write_protected ? '' : ' It isn’t write-protected, but looking at it doesn’t change anything.'}`, html`<button class="go" data-read>See what’s on it</button>`];
  return tool('recover', 'restore', 'Recover files from an old tape', 'Works with tapes from Uranium Backup, and from any program that uses LTFS. OpenLTO doesn’t change anything on them.', html`${now ? html`<p>${now}</p>` : ''}
    ${others.length ? html`<p class="soft">You’ve already opened ${others.map((x, i) => html`${i ? ', ' : ''}<button class="link" data-browse="${x.serial}">${x.name}</button>`)}.</p>` : ''}<div class="row last">${button}</div>`);
}
function checkTool() {
  const trouble = driveTrouble();
  return tool('check', 'ok', 'Quick check', 'Checks the drive’s warnings, temperature, past failures and connection. It takes a few seconds, doesn’t need a tape, and changes nothing.', html`${checked ? html`<ul class="checks">${checked.lines.map(l => html`<li class="${l.level}">${icon({ good: 'ok', warn: 'warn', bad: 'bad' }[l.level] || 'activity')}<span><b>${l.what}</b> ${l.text.replaceAll('\'', '’')}</span></li>`)}</ul><small>${when(checked.at)}</small>` : ''}
    <div class="row last"><button class="go" data-checkdrive ${trouble ? raw('disabled') : ''}>${checked ? 'Check again' : 'Check the drive'}</button></div>`);
}
/** Whether the tape in the drive can be used for a test. If not, why. */
function testTrouble() {
  const trouble = tapeTrouble(), t = data.drive?.tape, known = t && data.tapes.find(x => x.serial === t.serial);
  if (trouble) return `${trouble}${data.drive?.state === 'empty' ? ' Put in one that can be erased.' : ''}`;
  if (known?.program) return `“${known.name}” holds files from ${known.program}, so OpenLTO won’t use it for a test. Insert a tape you can erase.`;
  if (t.kind === 'other') return 'OpenLTO doesn’t recognize the tape in the drive, so it won’t use it for a test. If you don’t need what’s on it, erase it on the Drive screen first.';
  if (t.write_protected) return 'The tape in the drive is write-protected. Put in one that can be erased.';
  return t.changeable ? '' : 'OpenLTO’s drive helper was started without permission to change this tape.';
}
const rate = n => `${Math.round(n / 1e6)} MB/s`;
/** What a finished test found, in a sentence or two. */
function testResult(r) {
  const t = r.tested;
  if (!t) return r.text.replace(/([^.!?])$/, '$1.');
  const g = data.tested.flatMap(x => x.tests).find(x => x.id === r.id), twice = g?.twice == null ? '' : ` The drive had to rewrite ${share100(g.twice)} of it, which is ${GRADES[g.grade][2]}.`;
  const advice = r.text.startsWith('Passed, with many') ? ' Test the tape again. If other tapes do badly too, clean the drive. If they don’t, it’s this tape.' : r.text.startsWith('Passed, but slow') ? ' Everything was right, but that’s slow for this drive. Clean it, and try another tape.' : '';
  return `${size(r.done.bytes)} were written and read back without errors.${twice} The drive got no warmer than ${t.hottest} °C.${t.warnings?.length ? ` The drive warns: ${t.warnings.join(' ').replaceAll('\'', '’')}` : ''}${advice}${r.text.includes('has to be erased') ? ' The tape couldn’t be made ready again, so erase it before you use it.' : ''}`;
}
function testTool() {
  const trouble = testTrouble(), t = data.drive?.tape, known = t && data.tapes.find(x => x.serial === t.serial), last = data.activity.find(r => r.kind === 'test' && r.result !== 'run');
  return tool('test', 'drive', 'Full test with a tape', html`Writes test data to a tape, reads it back, and measures the speed and errors. <b>It erases the tape.</b>`, html`${last ? html`<div>${result(last.tested ? { ...last, text: last.text.split(/[,.]/)[0] } : { ...last, text: last.result === 'bad' ? 'Failed' : 'Stopped' })} <small>${when(last.started)}, with ${last.tape_name}</small><p style="margin-top:6px">${testResult(last)}${data.tested.some(x => x.serial === last.tape) ? html` <button class="link" data-tested="${last.tape}">See the details</button>` : ''}</p></div>` : ''}
    ${trouble ? own(trouble) && html`<p class="${last ? 'soft' : ''}">${trouble}</p>` : html`<p>${known ? html`<b>${known.name}</b> is in the drive. ${known.used.files ? `It holds ${count(known.used.files)}, which will be erased.` : 'It’s empty.'}` : t.kind === 'blank' ? 'There’s a new tape in the drive.' : t.kind === 'test' ? 'The tape in the drive only has data from an OpenLTO test. You can use it again.' : `The tape in the drive${t.label ? `, “${t.label}”,` : ''} isn’t in your list.`}</p>`}<div class="row last"><button data-ask="test" ${trouble ? raw('disabled') : ''}>Test with this tape…</button></div>`);
}
function cleanTool() {
  const d = data.drive, trouble = d?.model ? '' : driveTrouble(), done = cleanings != null && d?.cleanings > cleanings, busy = d?.state === 'cleaning';
  const now = (busy ? 'The drive is cleaning itself. It ejects the cartridge when it’s done, usually within 5 minutes.' : { no: 'The drive doesn’t need cleaning.', due: 'The drive is due for cleaning.', now: 'The drive needs cleaning now.' }[d?.cleaning] || 'The drive didn’t say whether it needs cleaning.');
  return tool('clean', 'clean', 'Clean the drive', 'Only clean the drive when it asks for it, because each cleaning wears the heads a little. You need an LTO cleaning cartridge.', html`${done && !busy ? note('good', 'The drive has been cleaned.') : ''}${trouble ? '' : html`<p>${now}</p>`}${busy ? html`<div class="bar busy" role="progressbar" aria-label="Cleaning"><i></i></div>` : ''}${trouble ? '' : html`<p class="soft">${d.cleanings ? `Cleaned ${count(d.cleanings, 'time')} so far${d.hours_since_cleaning == null ? '' : `, the last time ${d.hours_since_cleaning < 1 ? 'less than an hour' : count(d.hours_since_cleaning, 'hour')} of use ago`}.` : 'It has never been cleaned.'} ${busy ? '' : 'To start, eject the tape and put the cleaning cartridge in. The drive does the rest.'}</p>`}`);
}
/** The tape in the drive comes first, but it doesn't have to be there. */
function renameTool() {
  if (!data.tapes.length) return '';
  const there = data.tapes.find(inDrive), t = data.tapes.find(t => t.serial === view.toolTape) || there || tapeList()[0] || data.tapes[0];
  return tool('rename', 'tapes', 'Rename a tape', 'Give a tape another name at any time. Its files and backups stay as they are, and it doesn’t have to be in the drive.', html`<label for="toolname" class="soft">Tape</label><select id="toolname">${[...data.tapes].sort((a, b) => (b === there) - (a === there) || a.name.localeCompare(b.name, undefined, { numeric: true })).map(x => html`<option value="${x.serial}" ${x === t ? raw('selected') : ''}>${x.name}${x === there ? ' (in the drive)' : x.real ? '' : ' (practice)'}</option>`)}</select><div class="row last"><button data-rename="${t.serial}">Rename…</button></div>`);
}
function reportTool() {
  const trouble = driveTrouble();
  return tool('report', 'file', 'Save a report', 'Saves the drive’s details, the quick check and the last full test as a text file, in case you need help from someone. It includes serial numbers, but none of your file names.', html`<div class="row last"><button data-report ${trouble ? raw('disabled') : ''}>Save a report…</button></div>`);
}

/* ---------- how good the tapes are ---------- */
/** How a grade looks, its name, and how much was written twice in words. */
const GRADES = { excellent: ['good', 'Excellent', 'next to nothing'], good: ['good', 'Good', 'normal'], fair: ['warn', 'Fair', 'more than usual'], poor: ['bad', 'Poor', 'a lot'], unknown: ['plain', 'Not known', 'not known'] };
const share100 = n => n == null ? 'Not known' : n < .0005 ? '0%' : `${(n * 100).toFixed(n < .0995 ? 1 : 0)}%`;
const gradeTag = g => tag(GRADES[g][0], GRADES[g][1]);
/** An LTO-6 tape takes this much each time it goes from one end to the other. */
const PASS = 18.75e9;
const speeds = (range, average) => range && range[1] > 0 ? `${Math.round(range[0] / 1e6)}–${Math.round(range[1] / 1e6)} MB/s` : rate(average);
const orUnknown = n => n == null ? 'Not known' : number(n);
/** How often the drive had to stop and try again in a test. */
const retries = t => t.write_retries == null && t.read_retries == null && t.read_again == null ? null : (t.write_retries || 0) + Math.max(t.read_retries || 0, t.read_again || 0);

/** The least and most that was written twice in a tape's last two tests, if they're far apart. */
function differs(x) {
  const all = (x?.tests || []).slice(0, 2).map(t => t.twice).filter(n => n != null), low = Math.min(...all), high = Math.max(...all);
  return all.length > 1 && high - low > .05 ? [low, high] : null;
}
/** What corrections are counted in, for people who read it for the first time. */
const DATA_SET = 'A data set is the unit the drive reads and writes in, about 2.5 MB on an LTO-6 tape.';
const CORRECTED = { id: 'fixes', name: 'Corrected per 1,000 data sets', title: html`Corrected<br><span class="wraps">per 1,000 data sets</span>`, cls: 'num hide' };
const perThousand = n => n < 10 ? n.toFixed(1) : number(Math.round(n));
/** Which jobs a grade comes from. */
const basedOn = l => {
  const jobs = [l.jobs.test && (l.jobs.test === 1 ? 'full test' : `${l.jobs.test} full tests`), l.jobs.backup && count(l.jobs.backup, 'backup'), l.jobs.copy && (l.jobs.copy === 1 ? '1 copy' : `${l.jobs.copy} copies`)].filter(Boolean);
  const text = !jobs.length ? 'reading only' : jobs.length < 3 ? jobs.join(' and ') : `${jobs.slice(0, -1).join(', ')} and ${jobs.at(-1)}`;
  return `${text[0].toUpperCase()}${text.slice(1)}, ${size(l.wrote || l.read)}`;
};
const gradeWord = g => g ? html`<span class="grade ${GRADES[g][0]}">${GRADES[g][1]}</span>` : html`<span class="soft">Not known</span>`;
function compareTool() {
  if (!data.compared.length) return '';
  const row = serial => {
    const l = healthOf(serial).lately, x = data.tested.find(x => x.serial === serial), t = x?.tests[0], none = '–', known = data.tapes.find(t => t.serial === serial);
    return html`<tr data-key="${serial}"><td><span class="file">${icon('tapes')}<span class="beside-name"><b>${known?.name || serial}</b>${known ? '' : html`<small>Not in your list</small>`}${differs(x) ? html`<small>Results vary a lot, so test it again</small>` : ''}</span></span></td><td>${gradeWord(l.grade)}</td><td class="num">${l.wrote ? share100(l.twice) : none}</td><td class="num hide">${number(l.retries)}</td><td class="num hide">${l.corrections == null ? none : perThousand(l.corrections)}</td><td class="num hide spare">${t ? speeds(t.write_range, t.write) : none}</td><td class="num hide spare">${t ? speeds(t.read_range, t.read) : none}</td><td class="mid path">${basedOn(l)}</td><td class="num"><button class="link" data-health="${serial}">Details</button></td></tr>`;
  };
  return html`<section class="card tool all" data-key="compare"><div class="row">${icon('tapes')}<h2>How good your tapes are</h2></div><p class="soft">The best tape is at the top. The grade comes from the tape’s latest backups, copies and full tests, and from any trouble reading it. A backup only uses part of a tape, so run a 50 GB full test to check all of it. Results can vary, so test a tape again before you stop using it. A tape you removed from your list stays here under its serial number, and gets its name back when you add it again. ${see('grades', 'What the grades mean')}</p>
    ${grid('quality', [{ id: 'tape', name: 'Tape' }, { id: 'grade', name: 'Grade' }, { id: 'twice', name: 'Rewritten', cls: 'num' }, { id: 'retries', name: 'Retries', cls: 'num hide' }, CORRECTED, { id: 'write', name: 'Writing', cls: 'num hide spare' }, { id: 'read', name: 'Reading', cls: 'num hide spare' }, { id: 'based', name: 'Based on', cls: 'mid path' }, { id: 'go', name: '', min: 80 }], data.compared.map(row), 'files tight tapelist')}
    <p class="soft hint">Rewritten: the drive checks data right after writing it, and rewrites anything weak. Retries: the drive had to stop, go back and try again. About one for every TB is normal. Corrected: how many out of every 1,000 data sets needed extra error correction. ${DATA_SET} <span class="spare">Writing and Reading: speeds from the latest full test.</span></p></section>`;
}
/** How much was written twice, from the start of the test to its end. */
function alongTheWay(t) {
  if (t.steps.length < 5 || t.steps.every(s => s.twice == null)) return '';
  const top = Math.max(.05, ...t.steps.map(s => s.twice || 0)), worst = t.steps.reduce((a, b) => (b.twice || 0) > (a.twice || 0) ? b : a);
  return html`<h3>Rewritten during the test</h3><div class="bars" role="img" aria-label="At most ${share100(worst.twice)}, ${size(worst.bytes)} into the test"><small>${share100(top)}</small><div>${t.steps.map(s => html`<span title="${size(s.bytes)} into the test: ${share100(s.twice)} rewritten, ${rate(s.speed)}"><i style="height:${Math.max(1, (s.twice || 0) / top * 100)}%"></i></span>`)}</div><small>0%</small></div>
    <p class="soft">From the start of the test to the end, at ${size(t.bytes)}. The worst point was ${size(worst.bytes)} in, at ${share100(worst.twice)}. ${t.bytes > PASS * 1.5 ? `The tape changes direction about every ${size(PASS)}, so a damaged spot would show up more than once.` : ''}</p>`;
}
function testedDialog(serial) {
  const x = data.tested.find(x => x.serial === serial); if (!x) return;
  const t = x.tests[0], apart = differs(x), row = (name, value, why) => html`<div><dt>${name}${why ? html`<small>${why}</small>` : ''}</dt><dd>${value}</dd></div>`, again = retries(t);
  const why = { excellent: 'This tape is in excellent shape.', good: 'This tape is fine for backups.', fair: again && !(t.twice >= .05) ? 'All the data came back correctly, but the drive had to stop and retry more often than it should. You can still use this tape, but keep another copy of your files and test it again before you rely on it.' : 'All the data came back correctly, but the drive had to rewrite more than it should. You can still use this tape, but keep another copy of your files and test it again before you rely on it. If your other tapes do this too, the drive may need cleaning.', poor: 'All the data came back correctly, but the drive struggled with this tape. Don’t use it for anything important.', unknown: 'There isn’t enough information to grade this tape.' }[x.grade];
  const life = [t.made && row('Made', `${t.made}${t.maker ? `, ${t.maker}` : ''}`), t.loads != null && row('Put in a drive', count(t.loads, 'time')), t.life_written != null && row('Written', size(t.life_written)), t.life_read != null && row('Read', size(t.life_read)), t.life_write_retries != null && row('Retries while writing', number(t.life_write_retries)), t.life_read_retries != null && row('Retries while reading', number(t.life_read_retries)), (t.failed_writes != null || t.failed_reads != null) && row('Failures', number((t.failed_writes || 0) + (t.failed_reads || 0)), 'Data the drive couldn’t write or read, even after retrying.')].filter(Boolean);
  const now = () => html`${tapeTitle(serial, x.name, x.grade)}${apart ? '' : html`<p>${why}</p>`}<div class="scroll tested">
    ${apart ? note('warn', `This tape’s results vary a lot: between ${share100(apart[0])} and ${share100(apart[1])} had to be rewritten. The cause could be the drive or the tape, so test it once more. The grade is based on the latest test.`) : ''}
    <h3>Newest test, ${when(t.when)}</h3><dl class="lines">${row('Rewritten', share100(t.twice), 'The drive checks data right after writing it, and rewrites anything weak. Under 1% is excellent, under 5% is good, and 20% or more is poor.')}
      ${t.took ? row('Tape used', `${size(t.took)} for ${size(t.bytes)}`) : ''}
      ${row('Retries', orUnknown(again), 'How many times the drive had to stop, go back and try again. About one for every TB is normal.')}
      ${t.corrections == null ? '' : row('Corrected while reading', `${perThousand(t.corrections)} per 1,000 data sets`, 'How many data sets needed extra error correction. ' + DATA_SET + ' Every tape needs some, so this is only useful for comparing your tapes.')}
      ${row('Writing', speeds(t.write_range, t.write), t.write_range ? `${rate(t.write)} on average, including starts and stops.` : 'Average, including starts and stops.')}${row('Reading', speeds(t.read_range, t.read), t.read_range ? `${rate(t.read)} on average, including starts and stops.` : 'Average, including starts and stops.')}</dl>
    ${t.bytes < PASS ? html`<p class="soft">This test only reached about the first ${Math.round(t.bytes / PASS * 100)}% of the tape’s length. A 50 GB test goes along all of it.</p>` : ''}${alongTheWay(t)}
    ${life.length ? html`<h3>Lifetime totals before this test</h3><dl class="lines">${life}</dl><p class="soft">These totals come from the chip in the cartridge, so they include every drive the tape has been used in.</p>` : html`<p class="soft">Test this tape again to see its age, how much it’s been used, and how it did at each point in the test.</p>`}
    ${t.marked ? html`<p class="soft">The drive raised warning 49, “Diminished Native Capacity”, which means it thinks this tape holds less than it should. But it also reports ${t.capacity ? `a capacity of ${size(t.capacity[0])}, and a new tape holds ${size(t.capacity[1])}` : 'the tape’s full capacity'}, so this looks like a false alarm.</p>` : ''}
    ${x.tests.length > 1 ? html`<h3>All its tests</h3>${grid('tests', [{ id: 'when', name: 'When' }, { id: 'size', name: 'Test', cls: 'num' }, { id: 'twice', name: 'Rewritten', cls: 'num' }, { id: 'grade', name: 'Grade' }], x.tests.map(t => html`<tr><td>${when(t.when)}</td><td class="num">${size(t.bytes)}</td><td class="num">${share100(t.twice)}</td><td>${gradeTag(t.grade)}</td></tr>`))}` : ''}</div>
    <div class="row"><button class="go" data-close>Done</button></div>`;
  dialog(now(), true); listed = now;
}

const TOOL_CLICKS = {
  tested: testedDialog,
  checkdrive: async () => {
    try {
      const c = await meanwhile('Checking the drive…', 'This takes a few seconds.', 'check_drive', {});
      checked = { ...c, at: Date.now() / 1000 }; $('#dialog').close(); draw();
    } catch (e) { fail(e); }
  },
  report: async () => {
    const path = window.__TAURI__ ? await call('choose_file', { kind: 'report' }) : prompt('Where to save it');
    if (!path) return;
    try { const at = await meanwhile('Saving the report…', 'This takes a few seconds.', 'save_report', { path }); dialog(html`<h2>The report is saved</h2><p>${pathOf(at)}</p><div class="row"><button class="go" data-close>Done</button></div>`); } catch (e) { fail(e); }
  },
};
/** Asks how long the test should be, and makes sure that the tape may be erased. */
async function askTest() {
  const t = data.drive.tape, known = data.tapes.find(x => x.serial === t.serial), key = known?.name || t.label || t.serial, blank = t.kind === 'blank' && !known, needed = blank || known && !known.used.files ? '' : await neededBy(t.serial), room = t.total || known?.capacity || 0;
  dialog(html`<form data-test="${t.serial}"><h2>Test the drive with ${blank ? 'this tape' : `“${key}”`}</h2><p>${known?.used.files ? html`<b>The ${count(known.used.files)} on it, ${size(known.used.bytes)}, will be erased, and this can’t be undone.</b> ` : blank || known ? 'It’s empty, so you won’t lose anything. ' : t.kind === 'test' ? 'It should only have data from an OpenLTO test. Everything on it will be erased, and this can’t be undone. ' : html`<b>Everything on it will be erased, and this can’t be undone.</b> `}Afterward, the tape is empty and ready for backups.</p>${needed}
    ${TESTS.map(([gb, name, how, why], i) => html`<label class="opt"><input type="radio" name="gb" value="${gb}" ${i ? '' : raw('checked')} ${gb * 1e9 > room * .9 ? raw('disabled') : ''}><span><b>${name}</b>, ${how}<small>${why}</small></span></label>`)}
    <label for="newtapename" style="display:block;margin-top:12px"><b>New name for the tape</b></label><input type="text" id="newtapename" maxlength="60" autocomplete="off" value="${known?.name || t.label}" placeholder="Test tape" style="margin:6px 0 14px">${blank ? '' : html`<label for="typed"><b>Type “${key}” to go ahead</b></label><input type="text" id="typed" data-must="${key}" autocomplete="off" style="margin-top:6px">`}
    <div class="row"><button type="button" data-close>Cancel</button><button class="${blank ? 'go' : 'danger'}" id="erase" ${blank ? '' : raw('disabled')}>${blank ? 'Start the test' : 'Erase and test'}</button></div></form>`);
}
/** Closes the dialog first, because what comes next is on the Overview. */
async function beginTest(form) {
  const args = { tape: form.dataset.test, gb: +$('[name=gb]:checked', form).value, name: $('#newtapename').value, typed: $('#typed')?.value ?? '' };
  await call('test_drive', args);
  $('#dialog').close(); shown = null; file = null;
  for (const [k, p] of basketOf) if (p.tape === args.tape) basketOf.delete(k);
  await refresh(); go('overview');
}

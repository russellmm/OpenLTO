// A clickable picture of OpenLTO. Every number here is made up. Nothing talks to a tape drive.
const $ = (q, el = document) => el.querySelector(q), $$ = (q, el = document) => [...el.querySelectorAll(q)];
const ICONS = {
  overview: 'M4 11l8-7 8 7v8a1 1 0 0 1-1 1h-5v-6h-4v6H5a1 1 0 0 1-1-1z', backup: 'M12 16V4M7 9l5-5 5 5M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3',
  restore: 'M12 4v12M7 11l5 5 5-5M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3', tapes: 'M4 5h16v14H4zM12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7zM12 12h.01',
  drive: 'M3 7h18v10H3zM6 10.5h9M17.5 13.5h.01M6 13.5h4', activity: 'M12 7v5l3 2M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z',
  settings: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4', ok: 'M5 12.5l4.5 4.5L19 7.5', warn: 'M12 4l9 16H3zM12 10v4M12 17h.01', bad: 'M6 6l12 12M18 6L6 18',
  stack: 'M12 4l9 5-9 5-9-5zM3 14l9 5 9-5', right: 'M9 6l6 6-6 6', folder: 'M3 6h6l2 2h10v11H3z', file: 'M6 3h8l4 4v14H6zM14 3v4h4', lock: 'M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3', run: 'M8 5l11 7-11 7z',
};
const icon = n => `<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="${ICONS[n]}"/></svg>`;
const tag = (kind, text) => `<span class="tag ${kind}">${icon({ good: 'ok', warn: 'warn', bad: 'bad' }[kind] || kind)}${text}</span>`;
const size = gb => gb >= 1000 ? (gb / 1000).toFixed(2) + ' TB' : gb >= 10 ? Math.round(gb) + ' GB' : gb >= 1 ? gb.toFixed(1) + ' GB' : Math.round(gb * 1000) + ' MB';
const count = n => `${n.toLocaleString('en-US')} ${n === 1 ? 'file' : 'files'}`;
const time = h => { const m = Math.round(h * 60); return m >= 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${m} min`; };
const TAPE = 2420, SPEED = 0.158 * 3600; // GB on a tape, GB an hour

const SCREENS = [['overview', 'Overview'], ['backup', 'Back up'], ['restore', 'Restore'], ['tapes', 'Tapes'], ['drive', 'Drive'], ['activity', 'Activity'], ['settings', 'Settings']];
const STATES = [['running', 'Backup running'], ['tape', 'Needs a tape'], ['idle', 'All done'], ['problem', 'Finished with problems']];
const TAPES = [
  { name: 'Photos A', used: 1060, kind: 'ours', where: 'In the drive', last: 'Being written now', holds: 'Photos, full backup', loads: 14, quality: ['good', 'Good'] },
  { name: 'Photos B', used: 1790, kind: 'ours', where: 'Off-site box', last: 'Nov 22, 2026', holds: 'Photos, full backup', loads: 11, quality: ['good', 'Good'] },
  { name: 'Videos 1', used: 2420, kind: 'ours', where: 'Shelf', last: 'Dec 12, 2026', holds: 'Videos, tape 1 of 2', loads: 9, quality: ['good', 'Good'] },
  { name: 'Videos 2', used: 190, kind: 'ours', where: 'Shelf', last: 'Dec 12, 2026', holds: 'Videos, tape 2 of 2', loads: 4, quality: ['good', 'Good'] },
  { name: 'Projects', used: 1130, kind: 'ours', where: 'Shelf', last: 'Dec 19, 2026', holds: 'Projects and Documents, 4 backups', loads: 22, quality: ['warn', 'Getting worse'] },
  { name: 'Unknown tape', used: 2350, kind: 'other', where: 'Shelf', last: '2024', holds: 'Data from another program', loads: 6 },
  { name: 'Blank tape', used: 0, kind: 'blank', where: 'Shelf', last: 'Never used', holds: 'Nothing', loads: 0, quality: ['good', 'New'] },
  { name: 'Cleaning cartridge', used: 0, kind: 'clean', where: 'Shelf', last: 'Dec 23, 2026', holds: 'Used 4 of about 50 times', loads: 4 },
];
const FILES = [ // backup, folder, name, MB, date, tape
  ['Photos', '2023 Airshow', 'DSC_4410.NEF', 47.1, 'Oct 7, 2023', 'Photos B'], ['Photos', '2023 Airshow', 'DSC_4417.NEF', 47.3, 'Oct 7, 2023', 'Photos B'], ['Photos', '2023 Airshow', 'DSC_4433.NEF', 46.8, 'Oct 7, 2023', 'Photos B'], ['Photos', '2023 Airshow', 'Airshow panorama.jpg', 22.4, 'Oct 8, 2023', 'Photos B'],
  ['Photos', '2021 Yosemite', 'Half Dome.jpg', 18.2, 'Jun 12, 2021', 'Photos B'], ['Photos', '2021 Yosemite', 'El Capitan.jpg', 17.5, 'Jun 12, 2021', 'Photos B'], ['Photos', '2021 Yosemite', 'Tunnel View.jpg', 21.6, 'Jun 13, 2021', 'Photos B'], ['Photos', '2019 Italy', 'Florence.jpg', 9.8, 'May 3, 2019', 'Photos B'], ['Photos', '2019 Italy', 'Siena at dusk.jpg', 11.2, 'May 5, 2019', 'Photos B'],
  ['Videos', 'Family', 'Wedding final cut.mov', 86400, 'Sep 2, 2022', 'Videos 1'], ['Videos', 'Family', 'First steps.mp4', 1240, 'Mar 19, 2020', 'Videos 1'], ['Videos', '2023 Airshow', 'Airshow 2023 4K.mov', 112300, 'Oct 9, 2023', 'Videos 2'],
  ['Projects', 'Website', 'site-2026.zip', 6800, 'Dec 1, 2026', 'Projects'], ['Projects', 'House', 'Kitchen plans.pdf', 14.2, 'Aug 21, 2026', 'Projects'], ['Documents', 'Taxes', '2025 return.pdf', 2.1, 'Apr 2, 2026', 'Projects'],
].map(([from, folder, name, mb, date, tape]) => ({ from, folder, name, mb, date, tape, kind: /mov|mp4/.test(name) ? 'video' : /NEF|jpg/.test(name) ? 'photo' : 'file' }));
const mb = n => n >= 1000 ? (n / 1000).toFixed(1) + ' GB' : n.toFixed(1) + ' MB';
const LOG = [
  ['Dec 23, 12:10 PM', 'Photos', 'Backup', '1.06 TB so far', 'run', 'Running'], ['Dec 23, 11:52 AM', 'Drive cleaning', 'Cleaning', '1 minute', 'good', 'Drive is clean'],
  ['Dec 19, 9:00 PM', 'Projects', 'Backup', '388 GB', 'warn', '3 files skipped'], ['Dec 14, 4:15 PM', 'Website', 'Restore', '6.8 GB', 'good', 'Restored'],
  ['Dec 12, 8:30 AM', 'Videos', 'Backup', '2.61 TB', 'good', 'Verified'], ['Dec 5, 9:00 PM', 'Projects', 'Backup', '379 GB', 'good', 'Verified'], ['Nov 28, 9:00 PM', 'Documents', 'Backup', '209 GB', 'bad', 'Stopped: drive was disconnected'],
];
const SKIPPED = [['catalog.lock', 'Another program had it open'], ['render_final.tmp', 'Deleted before it could be read'], ['notes.db', 'You don’t have permission to read it']];
const QUALITY = [0, 0, 1, 0, 0, 2, 1, 0, 0, 1, 18, 47, 22, 4, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0]; // percent rewritten, every 16 GB

const view = { screen: 'overview', state: 'running', step: 0, part: 'folders', find: '', tape: 0, query: '', basket: new Set(['DSC_4417.NEF', 'Wedding final cut.mov']), by: 'from', place: ['Photos', '2023 Airshow'], file: 'DSC_4417.NEF', verify: true, target: 'Blank tape' };

/* ---------- pictures ---------- */
function reels(done) { // supply reel on the left empties onto the one on the right
  const full = 104, hub = 40, pack = f => Math.sqrt(hub ** 2 + f * (full ** 2 - hub ** 2)), l = pack(1 - done), r = pack(done);
  const reel = (x, rad, cls) => `<circle cx="${x}" cy="118" r="112" fill="#ffffff0d" stroke="#ffffff2e"/><circle cx="${x}" cy="118" r="${rad}" fill="url(#pack)"/>
    ${[.3, .55, .8].map(k => `<circle cx="${x}" cy="118" r="${hub + (rad - hub) * k}" fill="none" stroke="#ffffff12"/>`).join('')}
    <g class="spin ${cls}"><circle cx="${x}" cy="118" r="${hub}" fill="#d9c8e6"/><circle cx="${x}" cy="118" r="13" fill="#3b2549"/>${[0, 60, 120, 180, 240, 300].map(a => `<circle cx="${x + 27 * Math.cos(a * Math.PI / 180)}" cy="${118 + 27 * Math.sin(a * Math.PI / 180)}" r="5.5" fill="#3b2549"/>`).join('')}</g>`;
  return `<svg class="reels" viewBox="0 0 480 290" role="img" aria-label="Tape moving from the cartridge to the drive's reel"><defs><radialGradient id="pack"><stop offset=".3" stop-color="#1c1014"/><stop offset="1" stop-color="#7a5562"/></radialGradient></defs>
    ${reel(118, l, '')}${reel(362, r, 'fast')}
    <path d="M${118 - l * .5} ${118 + l * .866} L196 262 H284 L${362 + r * .5} ${118 + r * .866}" fill="none" stroke="#a5828d" stroke-width="3.5" stroke-linejoin="round"/>
    <circle cx="196" cy="256" r="8" fill="#d9c8e6"/><circle cx="284" cy="256" r="8" fill="#d9c8e6"/><rect x="222" y="244" width="36" height="17" rx="4" fill="#fff"/></svg>`;
}
const slot = () => `<svg class="reels" viewBox="0 0 480 290" role="img" aria-label="A tape going into the drive"><rect x="20" y="150" width="440" height="120" rx="12" fill="#1d1024" stroke="#ffffff30"/><rect x="60" y="176" width="300" height="30" rx="4" fill="#000"/>
  <rect x="98" y="24" width="224" height="166" rx="9" fill="#75508c"/><rect x="98" y="24" width="224" height="12" rx="6" fill="#94709f"/><rect x="122" y="54" width="176" height="46" rx="4" fill="#fff"/><path d="M136 71h92M136 84h54" stroke="#75508c" stroke-width="5" stroke-linecap="round"/><path d="M210 116v44M192 144l18 18 18-18" fill="none" stroke="#fff" stroke-width="7" stroke-linecap="round" stroke-linejoin="round"/>
  <rect x="60" y="190" width="300" height="16" fill="#0a050d"/><circle cx="400" cy="191" r="7" fill="#7be0ac"/><rect x="60" y="230" width="96" height="9" rx="4" fill="#ffffff38"/></svg>`;
const done = ok => `<svg class="reels" viewBox="0 0 480 290" role="img" aria-label="${ok ? 'All tapes verified' : 'Some files need attention'}">${[0, 1, 2].map(n => `<g transform="translate(${64 + n * 58} ${74 - n * 26})"><rect width="236" height="200" rx="11" fill="${['#573a69', '#694780', '#7f5a97'][n]}"/><rect width="236" height="13" rx="6" fill="#ffffff26"/></g>`).join('')}
  <rect x="206" y="52" width="184" height="50" rx="4" fill="#fff"/><path d="M220 70h96M220 84h60" stroke="#7f5a97" stroke-width="5" stroke-linecap="round"/><circle cx="298" cy="166" r="42" fill="#fff"/><path d="${ok ? 'M278 167l14 14 27-29' : 'M298 146v24M298 184v.5'}" fill="none" stroke="#5b3a70" stroke-width="9" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
function cartridge(t) {
  const c = { ours: ['#694780', '#8a659f'], other: ['#6a666e', '#88848c'], blank: ['#8d74a0', '#a893b7'], clean: ['#c0602a', '#d98351'] }[t.kind], full = Math.min(1, t.used / TAPE);
  return `<svg viewBox="0 0 150 124" aria-hidden="true"><rect x="2" y="2" width="146" height="120" rx="9" fill="${c[0]}"/><path d="M11 2h128a9 9 0 0 1 9 9H2a9 9 0 0 1 9-9z" fill="${c[1]}"/>
    <rect x="16" y="24" width="118" height="34" rx="3" fill="#fff"/>${t.kind === 'blank' ? '' : `<path d="M25 36h62M25 46h38" stroke="${c[0]}" stroke-width="4" stroke-linecap="round"/>`}
    ${t.kind === 'clean' || t.kind === 'other' ? '' : `<rect x="16" y="100" width="118" height="7" rx="3.5" fill="#00000040"/><rect x="16" y="100" width="${118 * full}" height="7" rx="3.5" fill="#fff"/>`}
    ${t.kind === 'other' ? '<path d="M66 80v-5a9 9 0 0 1 18 0v5M62 80h26v13H62z" fill="none" stroke="#fff" stroke-width="3" stroke-linejoin="round"/>' : '<circle cx="75" cy="79" r="13" fill="#00000030"/><circle cx="75" cy="79" r="5" fill="#ffffffb0"/>'}</svg>`;
}

/* ---------- screens ---------- */
const head = (title, text, right = '') => `<div class="head"><div><h1>${title}</h1><p>${text}</p></div><div class="row">${right}</div></div>`;
const page = html => `<div class="page">${html}</div>`;
const PAGES = {
  overview() {
    const running = view.state === 'running';
    const hero = {
      running: [`<h1>Backing up Photos</h1><p>To the tape “Photos A”. You can close this window; the backup keeps going.</p><div class="bar" role="progressbar" aria-valuenow="58" aria-valuemin="0" aria-valuemax="100" aria-label="Written"><i style="width:58%"></i></div><div class="steps"><span><b>1.06 of 1.84 TB</b> written</span><span>Writing until about <b>3:24 PM</b></span><span>Verified by about <b>6:38 PM</b></span></div><div class="row"><button data-ask="stop">Stop…</button><button data-go="activity">See details</button></div>`, reels(.44)],
      tape: [`<h1>Insert tape 2 of 2</h1><p>The first tape for Videos is full. Take it out and put in a blank tape, or one you no longer need. OpenLTO always asks before it erases anything.</p><div class="row"><button class="go" data-go="tapes">Which tapes can I use?</button><button data-ask="stop">Finish later</button></div>`, slot()],
      idle: [`<h1>Everything is backed up</h1><p>The last backup, Photos, finished today at 6:38 PM. Every file was read back from the tape and matched.</p><div class="row"><button class="go" data-go="backup">Back up files</button><button data-go="restore">Restore files</button></div>`, done(true)],
      problem: [`<h1>3 files weren’t backed up</h1><p>The rest of Projects is on tape and verified: 411,997 files, 388 GB. These 3 couldn’t be read.</p><div class="row"><button class="go">Try those 3 again</button><button data-go="activity">See which files</button></div>`, done(false)],
    }[view.state];
    const facts = running ? [['Speed', '158 MB/s'], ['Time left', '1 h 22 min', 'then verifying'], ['Memory buffer', '96% full'], ['Drive temperature', '46 °C', 'normal']]
      : [['Drive', view.state === 'tape' ? 'Empty' : 'Ready'], ['Tape in the drive', view.state === 'tape' ? 'None' : view.state === 'problem' ? 'Projects' : 'Photos A'], ['Write quality', 'Fair'], ['Drive temperature', '43 °C', 'normal']];
    const jobs = [['Photos', '1.84 TB', running ? ['run', 'Running'] : ['good', 'Verified'], running ? 'Started 12:10 PM' : 'Today'], ['Videos', '2.61 TB', view.state === 'tape' ? ['warn', 'Needs a tape'] : ['good', 'Verified'], view.state === 'tape' ? 'Today' : 'Dec 12'], ['Projects', '388 GB', view.state === 'problem' ? ['warn', '3 files skipped'] : ['good', 'Verified'], view.state === 'problem' ? 'Today' : 'Dec 19'], ['Documents', '212 GB', ['good', 'Verified'], 'Dec 5']];
    return `<section class="field"><div>${hero[0]}</div>${hero[1]}</section><dl class="facts">${facts.map(([a, b, c]) => `<div><dt>${a}</dt><dd>${b} ${c ? `<small>${c}</small>` : ''}</dd></div>`).join('')}</dl>` + page(`
      <div class="two"><section class="card"><div class="row" style="margin-bottom:12px"><h2>Your backups</h2><button class="link push" data-go="backup">New backup</button></div>
        <table><tr><th>Name</th><th class="num hide">Size</th><th>Last result</th><th class="num">When</th></tr>${jobs.map(j => `<tr><td><b>${j[0]}</b></td><td class="num hide">${j[1]}</td><td>${tag(...j[2])}</td><td class="num soft">${j[3]}</td></tr>`).join('')}</table></section>
      <section class="card"><h2 style="margin-bottom:6px">Coming up</h2><dl class="lines"><div><dt>Projects</dt><dd>Friday, 9:00 PM</dd></div><div><dt>Documents</dt><dd>Saturday, 9:00 PM</dd></div></dl><p class="soft" style="margin-top:8px">Friday’s backup needs the tape “Projects” in the drive.</p></section></div>`);
  },
  backup() {
    const steps = ['What to back up', 'Which tape', 'Options'], sum = addUp(), { gb, files } = sum, out = [...sum.out.values()].reduce((a, o) => ({ files: a.files + o.files, gb: a.gb + o.gb }), { files: 0, gb: 0 }), tapes = Math.ceil(gb / TAPE), hours = gb / SPEED;
    const body = [
      () => {
        const filters = RULES.names.length + !!RULES.bigger + !!RULES.since, parts = [['folders', 'Folders and files'], ['types', `File types${RULES.types.size ? ` (${RULES.types.size} left out)` : ''}`], ['filters', `Filters${filters ? ` (${filters})` : ''}`]];
        return `<label for="name"><b>Name</b></label><input type="text" id="name" value="Photos and projects" style="margin:6px 0 18px"><div class="parts" role="group" aria-label="What to back up">${parts.map(([id, n]) => `<button data-part="${id}" aria-pressed="${view.part === id}">${n}</button>`).join('')}</div>${{ folders, types: () => types(sum), filters: filterPart }[view.part]()}`;
      },
      () => `<h2 style="margin-bottom:6px">Choose a tape</h2>${[['Blank tape', 'Ready to use. 2.42 TB free.'], ['Photos B', 'Add to the end of this tape. 630 GB free.'], ['Unknown tape', 'Holds data from another program, so OpenLTO won’t touch it.', 1]].map(([n, d, off]) => `<label class="opt" ${off ? 'style="opacity:.6"' : ''}><input type="radio" name="target" value="${n}" ${view.target === n ? 'checked' : ''} ${off ? 'disabled' : ''}><span><b>${n}</b><small>${d}</small></span></label>`).join('')}<p class="soft" style="margin-top:8px">If the backup needs more than one tape, OpenLTO asks for the next one.</p>`,
      () => `<h2 style="margin-bottom:6px">Options</h2><label class="opt"><input type="checkbox" id="verify" ${view.verify ? 'checked' : ''}><span><b>Verify when it’s done</b><small>Reads the whole tape back and compares every file. Takes about as long as writing.</small></span></label><label class="opt"><input type="checkbox"><span><b>Repeat on a schedule</b><small>For example, every Friday at 9:00 PM.</small></span></label><details class="more"><summary>More options</summary><label class="opt"><input type="checkbox"><span><b>Only back up what’s new or changed</b><small>Faster, but restoring may need the earlier tapes too.</small></span></label><label class="opt"><input type="checkbox" checked><span><b>Let the drive compress files</b><small>Fits more on a tape. Photos and videos won’t get much smaller.</small></span></label><label class="opt"><input type="checkbox"><span><b>Encrypt this backup</b><small>You’ll need the password to restore. If you lose it, nobody can get your files back.</small></span></label><label class="opt"><input type="checkbox"><span><b>Eject the tape when it’s done</b><small>Handy if you store the tape somewhere else.</small></span></label></details>`,
    ][view.step]();
    const small = view.step === 1 && view.target === 'Photos B' && gb > 630;
    return page(head('Back up files', 'Pick your folders, pick a tape, and start.') + `<div class="tabs">${steps.map((s, i) => `<button data-step="${i}" ${i === view.step ? 'aria-current="step"' : ''}>${i + 1}. ${s}</button>`).join('')}</div>
      <div class="two"><section class="card">${body}</section><aside class="card"><small>This backup</small><p class="big">${size(gb)}</p><p class="soft">${count(files)}</p>
      <dl class="lines" style="margin:12px 0 16px"><div><dt>Left out</dt><dd>${out.files ? `<button class="link" data-ask="out">${size(out.gb)}</button>` : 'Nothing'}</dd></div><div><dt>Tapes</dt><dd>${gb ? tapes : '–'}</dd></div><div><dt>Writing</dt><dd>${gb ? time(hours) : '–'}</dd></div><div><dt>Verifying</dt><dd>${!view.verify ? 'Off' : gb ? time(hours) : '–'}</dd></div></dl>
      ${small ? `<div class="note warn" style="margin-bottom:14px">${icon('warn')}<p>Photos B has 630 GB free, so you’ll need another tape too.</p></div>` : ''}${view.verify ? '' : `<div class="note warn" style="margin-bottom:14px">${icon('warn')}<p>Without verifying, you won’t know if the tape can be read.</p></div>`}
      <div class="row">${view.step ? `<button data-step="${view.step - 1}">Back</button>` : ''}<button class="go" style="flex:1" ${gb ? '' : 'disabled'} ${view.step < 2 ? `data-step="${view.step + 1}">Next` : 'data-start>Start backup'}</button></div></aside></div>`);
  },
  restore() {
    return page(head('Restore files', 'Look through every tape you’ve written. You don’t need a tape in the drive.') + `<div class="browse"><section class="card" id="tree"></section>
      <div style="display:grid;gap:20px"><section class="card"><input type="search" id="query" placeholder="Search all tapes, such as “airshow”" aria-label="Search all tapes" value="${view.query.replace(/"/g, '&quot;')}"><div id="found" style="margin-top:14px"></div></section><section class="card" id="detail" aria-label="Selected file"></section></div>
      <aside class="card" id="basket"></aside></div>`);
  },
  tapes() {
    const t = TAPES[view.tape], ours = t.kind === 'ours', about = [['Contents', t.holds], ...(t.kind === 'clean' ? [] : [['Free', t.kind === 'other' ? 'Unknown' : t.used < TAPE ? size(TAPE - t.used) : 'None, it’s full']]), ['Where it is', t.where], [t.kind === 'clean' ? 'Last used' : 'Last written', t.last], ['Times loaded', t.loads]];
    return page(head('Tapes', '8 tapes, 1 of them in the drive', '<button>Look at the tape in the drive</button>') + `<div class="two"><section class="shelf" aria-label="All tapes">${TAPES.map((x, i) => `<button class="tape" data-tape="${i}" aria-pressed="${i === view.tape}">${cartridge(x)}<span><b>${x.name}</b>${x.kind === 'ours' ? (x.used < TAPE ? size(TAPE - x.used) + ' free' : 'Full') : x.kind === 'other' ? 'Protected' : x.kind === 'blank' ? 'Ready to use' : x.holds}</span></button>`).join('')}</section>
      <aside class="card"><h2>${t.name}</h2>${t.quality ? `<p style="margin:8px 0 4px">${tag(t.quality[0], 'Write quality: ' + t.quality[1].toLowerCase())}</p>` : ''}<dl class="lines">${about.map(([a, b]) => `<div><dt>${a}</dt><dd>${b}</dd></div>`).join('')}</dl>
      ${t.kind === 'other' ? `<div class="note plain" style="margin:10px 0">${icon('lock')}<p>OpenLTO didn’t write this tape and can’t read what’s on it. It’s protected until you say otherwise.</p></div>` : ''}${t.quality?.[0] === 'warn' ? `<div class="note warn" style="margin:10px 0">${icon('warn')}<p>The drive has to work harder to write this tape each time. Plan to replace it.</p></div>` : ''}
      <div class="row" style="margin-top:14px">${ours ? '<button class="go" data-go="restore">Browse files</button>' : ''}${view.tape && t.kind !== 'clean' && t.kind !== 'blank' ? '<button data-ask="erase">Erase…</button>' : ''}${t.kind === 'blank' ? '<button class="go" data-go="backup">Use for a backup</button>' : ''}</div></aside></div>`);
  },
  drive() {
    return page(head('Drive', 'HP Ultrium 6250 · LTO-6 · connected through Thunderbolt', '<button data-ask="clean">Clean the drive…</button><button>Test the speed</button>') + `
      <div class="note warn">${icon('warn')}<p><b>The drive had some trouble writing in the last backup.</b> Your files are fine: everything was verified. If it happens again, clean the drive.</p></div>
      <div class="two"><section class="card"><h2>Write quality in the last backup</h2><p class="soft" style="margin-bottom:10px">Data the drive had to write again. Under 5% is normal.</p><div class="chart" id="chart"></div><details style="margin-top:10px"><summary class="soft">Show as a table</summary><table><tr><th>Position on tape</th><th class="num">Written again</th></tr>${QUALITY.map((q, i) => `<tr><td>${i * 16} GB</td><td class="num">${q}%</td></tr>`).join('')}</table></details></section>
      <section class="card"><h2 style="margin-bottom:6px">Health</h2><dl class="lines"><div><dt>Temperature</dt><dd>46 °C, normal</dd></div><div><dt>Needs cleaning</dt><dd>No</dd></div><div><dt>Last cleaned</dt><dd>Today, 11:52 AM</dd></div><div><dt>Failed writes, ever</dt><dd>2</dd></div><div><dt>Failed reads, ever</dt><dd>0</dd></div><div><dt>Tape running time</dt><dd>2,136 hours</dd></div></dl><button style="margin-top:12px;width:100%">Save a report</button></section></div>`);
  },
  activity() {
    return page(head('Activity', 'Everything OpenLTO has done', '<button>Export…</button>') + `<section class="card"><table><tr><th>When</th><th>What</th><th class="hide">Type</th><th class="num hide">Amount</th><th>Result</th></tr>${LOG.map(r => `<tr><td class="soft">${r[0]}</td><td><b>${r[1]}</b></td><td class="hide">${r[2]}</td><td class="num hide">${r[3]}</td><td>${tag(r[4], r[5])}</td></tr>`).join('')}</table></section>
      <section class="card"><h2>Files skipped on Dec 19</h2><p class="soft" style="margin-bottom:10px">Everything else in Projects was backed up and verified.</p><table><tr><th>File</th><th>Why</th></tr>${SKIPPED.map(s => `<tr><td>${s[0]}</td><td>${s[1]}</td></tr>`).join('')}</table></section>`);
  },
  settings() {
    const box = (on, a, b) => `<label class="opt"><input type="checkbox" ${on ? 'checked' : ''}><span><b>${a}</b><small>${b}</small></span></label>`;
    return page(head('Settings', 'Most people never need to change these.') + `<section class="card"><h2 style="margin-bottom:6px">Backups</h2>${box(1, 'Verify every backup', 'Reads each tape back after writing. You can still turn it off for a single backup.')}${box(1, 'Keep the computer awake during a backup', 'Lets it sleep again when the backup is done.')}</section>
      <section class="card"><h2 style="margin-bottom:6px">Notifications</h2>${box(1, 'When a backup finishes or needs a tape', 'Shown even when this window is closed.')}${box(1, 'When the drive needs cleaning', 'OpenLTO won’t start a backup until the drive is clean.')}</section>
      <section class="card"><h2 style="margin-bottom:6px">List of files on your tapes</h2><p class="soft">OpenLTO keeps this list so you can search without a tape. If it’s ever lost, it can be rebuilt from the tapes.</p><div class="row" style="margin-top:14px"><button>Back up the list…</button><button>Rebuild from tapes…</button></div></section>`);
  },
};

/* ---------- choosing what to back up ---------- */
function folders() {
  const q = view.find.trim().toLowerCase(), hit = n => n.name.toLowerCase().includes(q), rows = [];
  const show = (n, depth, ruled) => {
    if (q && !hit(n) && !n.kids.some(function any(k) { return hit(k) || k.kids.some(any); })) return;
    const m = mark(n), t = total(n), open = q ? n.kids.some(function any(k) { return hit(k) || k.kids.some(any); }) || n.open : n.open, rule = ruled || (!n.file && RULES.names.some(r => r.toLowerCase() === n.name.toLowerCase()));
    rows.push(`<li style="--d:${depth}" class="${m === 'off' || rule ? 'dim' : ''}">${n.kids.length ? `<button class="twist" data-open="${n.id}" aria-expanded="${open}" aria-label="${open ? 'Close' : 'Open'} ${n.name}">${icon('right')}</button>` : '<span class="twist"></span>'}<label><input type="checkbox" data-node="${n.id}" data-mark="${m}" ${m === 'on' ? 'checked' : ''}>${icon(n.file ? 'file' : n.parent ? 'folder' : 'drive')}<span class="name">${n.name}${rule && m !== 'off' && !ruled ? '<span class="tag short">Filtered out</span>' : ''}</span></label><span class="soft num hide">${n.file ? '' : count(t.files)}</span><span class="num amount">${size(t.gb)}</span></li>`);
    if (!open) return;
    n.kids.forEach(k => show(k, depth + 1, rule));
    const more = n.kids.length && n.own.reduce((a, o) => a + o[1], 0);
    if (more && !q) rows.push(`<li style="--d:${depth + 1}" class="soft"><span class="twist"></span><span style="padding-left:28px">${count(more)} more</span></li>`);
  };
  ROOTS.forEach(n => show(n, 0, false));
  return `<div class="row find"><input type="search" id="find" placeholder="Find a folder or file" aria-label="Find a folder or file" value="${view.find.replace(/"/g, '&quot;')}"><button>Add a network folder…</button></div>
    <ul class="tree">${rows.join('') || '<li class="soft">No folder or file has that name.</li>'}</ul><p class="soft hint">Uncheck anything you don’t want. New files and subfolders inside a checked folder are included automatically.</p>`;
}
function types(sum) {
  const list = [...sum.types].sort((a, b) => b[1].gb - a[1].gb), max = Math.max(1, ...list.map(t => t[1].gb));
  return `<p class="soft" style="margin-bottom:10px">These are the file types in the folders you chose. Uncheck the ones you don’t need.</p>${list.length ? `<table class="types"><tr><th>Type</th><th class="hide"></th><th class="num hide">Files</th><th class="num">Size</th></tr>${list.map(([t, o]) => `<tr class="${RULES.types.has(t) ? 'dim' : ''}"><td><label class="row"><input type="checkbox" data-type="${t}" ${RULES.types.has(t) ? '' : 'checked'}><b>${t}</b></label></td><td class="hide" style="width:38%"><div class="meter"><i style="width:${Math.max(1, o.gb / max * 100)}%"></i></div></td><td class="num soft hide">${o.files.toLocaleString('en-US')}</td><td class="num">${size(o.gb)}</td></tr>`).join('')}</table>` : '<p>Choose a folder first.</p>'}
    <form class="row adder" data-add="types"><label for="newtype"><b>Always leave out another type</b></label><input type="text" id="newtype" placeholder=".iso" autocomplete="off"><button>Add</button></form>${chips([...RULES.types].filter(t => !sum.types.has(t)), 'types')}`;
}
const chips = (list, from) => `<div class="row chips">${list.map(x => `<span class="tag">${x.replace(/[<&]/g, c => c === '<' ? '&lt;' : '&amp;')}<button data-unrule="${from}" data-value="${x.replace(/"/g, '&quot;')}" aria-label="Remove ${x.replace(/"/g, '&quot;')}">${icon('bad')}</button></span>`).join('')}</div>`;
function filterPart() {
  const pick = (id, list, now) => `<select id="${id}">${list.map(([v, n]) => `<option value="${v}" ${v === now ? 'selected' : ''}>${n}</option>`).join('')}</select>`;
  return `<h3>Leave out folders with these names</h3><p class="soft">Wherever they are, at any depth.</p>${chips(RULES.names, 'names')}<form class="row adder" data-add="names"><input type="text" id="newname" placeholder="Folder name, such as Render cache" aria-label="Folder name" autocomplete="off"><button>Add</button></form>
    <div class="pair"><div><label for="bigger"><b>Back up files of this size</b></label>${pick('bigger', SIZES, RULES.bigger)}</div><div><label for="since"><b>Back up files of this age</b></label>${pick('since', AGES, RULES.since)}</div></div>
    <label class="opt" style="margin-top:16px"><input type="checkbox" checked><span><b>Leave out system files</b><small>The Recycle Bin, swap files and thumbnail caches.</small></span></label><label class="opt"><input type="checkbox" checked><span><b>Include hidden files</b><small>Many programs keep their settings in hidden files.</small></span></label>`;
}

/* ---------- parts that change while you use them ---------- */
function scene(f) { // stands in for the thumbnail kept with the list of files
  const sky = { '2023 Airshow': ['#5aa9dc', '#d7ecf7'], '2021 Yosemite': ['#f0a96b', '#fbe3c0'], '2019 Italy': ['#c76b7c', '#f7cfa6'] }[f.folder] || ['#5c5470', '#a79cc0'];
  const what = { '2023 Airshow': '<path d="M0 132C40 126 70 116 104 101" stroke="#fff" stroke-width="8" stroke-linecap="round" fill="none" opacity=".8"/><path d="M106 104l-12-34 13-4 27 21 28-12-30-39 14-4 52 28 38-14c14-4 22 0 23 4s-6 11-18 16l-34 15-14 53-13 5-9-46-34 13z" fill="#1d3557"/><path d="M208 62l24-9c6-2 11-2 13 0-4 5-12 9-20 12z" fill="#9fd0ee"/>',
    '2021 Yosemite': '<path d="M0 118l52-60 26 22 44-66c30 4 38 28 42 58l36-18 88 64v44H0z" fill="#6f7d92"/><path d="M122 14c30 4 38 28 42 58l-20 26-34-10z" fill="#aab4c2"/><path d="M0 138c80-22 190-20 288-4v28H0z" fill="#33513f"/>',
    '2019 Italy': '<path d="M0 126h288v36H0z" fill="#6d3340"/><path d="M96 126V84h20V44l13-16 13 16v40h60v42z" fill="#93454d"/><path d="M150 84a26 26 0 0 1 52 0z" fill="#b85c4e"/><path d="M28 126V96h40v30zM222 126V90h34v36z" fill="#7d3a46"/>' }[f.folder] || '<path d="M124 56l46 25-46 25z" fill="#fff"/>';
  return `<svg viewBox="0 0 288 162" role="img" aria-label="Preview of ${f.name}" style="width:100%;border-radius:10px"><defs><linearGradient id="sky" x2="0" y2="1"><stop stop-color="${sky[0]}"/><stop offset="1" stop-color="${sky[1]}"/></linearGradient></defs><rect width="288" height="162" fill="url(#sky)"/>${what}</svg>`;
}
function tree() {
  const groups = [...new Set(FILES.map(f => f[view.by]))], [g, sub] = view.place, searching = view.query.trim();
  $('#tree').innerHTML = `<div class="seg" role="group" aria-label="Arrange by">${[['from', 'By backup'], ['tape', 'By tape']].map(([id, n]) => `<button data-by="${id}" aria-pressed="${view.by === id}">${n}</button>`).join('')}</div><ul class="branches">${groups.map(n => `<li><button data-place="${n}|" ${!searching && g === n && !sub ? 'aria-current="true"' : ''}>${icon(view.by === 'tape' ? 'tapes' : 'stack')}${n}</button>${g !== n || searching ? '' : `<ul>${[...new Set(FILES.filter(f => f[view.by] === n).map(f => f.folder))].map(d => `<li><button data-place="${n}|${d}" ${sub === d ? 'aria-current="true"' : ''}>${icon('folder')}${d}</button></li>`).join('')}</ul>`}</li>`).join('')}</ul>`;
}
function found() {
  const q = view.query.trim().toLowerCase(), [g, sub] = view.place, hits = FILES.filter(f => q ? `${f.name} ${f.folder} ${f.from}`.toLowerCase().includes(q) : f[view.by] === g && (!sub || f.folder === sub));
  const wide = q || !sub;
  $('#found').innerHTML = `<div class="row" style="margin-bottom:10px"><h2>${q ? 'Search results' : [g, sub].filter(Boolean).join(' › ')}</h2><span class="soft push">${hits.length} ${hits.length === 1 ? 'file' : 'files'}</span></div>` + (hits.length ? `<table><tr><th></th><th>Name</th>${wide ? '<th class="hide">Folder</th>' : ''}<th class="num">Size</th></tr>${hits.map(f => `<tr class="pick" data-show="${f.name}" ${view.file === f.name ? 'aria-selected="true"' : ''}><td style="width:30px"><input type="checkbox" data-file="${f.name}" aria-label="Restore ${f.name}" ${view.basket.has(f.name) ? 'checked' : ''}></td><td><button class="link plain" data-show="${f.name}">${f.name}</button></td>${wide ? `<td class="soft hide">${f.folder}</td>` : ''}<td class="num">${mb(f.mb)}</td></tr>`).join('')}</table>` : '<p class="soft" style="padding:14px 0">Nothing on your tapes matches that. Try a shorter word.</p>');
}
function detail() {
  const f = FILES.find(x => x.name === view.file), t = TAPES.find(x => x.name === f.tape);
  $('#detail').innerHTML = `${f.kind === 'file' ? '' : scene(f)}<div><h3>${f.name}</h3><dl class="lines"><div><dt>Date</dt><dd>${f.date}</dd></div><div><dt>Size</dt><dd>${mb(f.mb)}</dd></div><div><dt>On tape</dt><dd>${t.name}</dd></div><div><dt>Where it is</dt><dd>${t.where}</dd></div></dl></div>`;
}
function basket() {
  const picked = FILES.filter(f => view.basket.has(f.name)), total = picked.reduce((a, f) => a + f.mb, 0), tapes = [...new Set(picked.map(f => f.tape))];
  $('#basket').innerHTML = !picked.length ? '<h2>Nothing picked yet</h2><p class="soft" style="margin-top:6px">Check the files or folders you want back.</p>' : `<small>To restore</small><p class="big">${mb(total)}</p><ul class="lines" style="margin:8px 0">${picked.map(f => `<li><span>${f.name}</span><button class="link" data-drop="${f.name}">Remove</button></li>`).join('')}</ul>
    <h3 style="margin-top:14px">${tapes.length === 1 ? 'You’ll need this tape' : `You’ll need these ${tapes.length} tapes`}</h3><ul class="lines">${tapes.map(n => `<li><span>${n}</span><span class="soft">${TAPES.find(t => t.name === n).where}</span></li>`).join('')}</ul>
    <h3 style="margin:14px 0 6px">Put them in</h3><select id="place" aria-label="Where to put restored files"><option>Their original folders</option><option>Another folder…</option></select><h3 style="margin:14px 0 6px">If a file already exists</h3><select id="exists" aria-label="If a file already exists"><option>Keep both</option><option>Keep the newer one</option><option>Skip it</option><option>Replace it</option></select><button class="go" style="width:100%;margin-top:16px">Restore</button>`;
}
function chart() {
  const el = $('#chart'), w = el.clientWidth, h = 190, L = 40, B = 26, T = 10, max = 60, x = i => L + i * (w - L - 12) / (QUALITY.length - 1), y = v => T + (h - T - B) * (1 - v / max), pts = QUALITY.map((q, i) => `${x(i)},${y(q)}`);
  el.innerHTML = `<svg viewBox="0 0 ${w} ${h}" role="img" aria-label="Rewritten data stays near zero, except for a peak of 47% at 176 GB">${[0, 20, 40, 60].map(v => `<path d="M${L} ${y(v)}H${w - 12}" stroke="var(--line)"/><text x="${L - 8}" y="${y(v) + 4}" text-anchor="end" font-size="12" fill="var(--soft)">${v}%</text>`).join('')}
    ${[0, 6, 12, 18, 23].map(i => `<text x="${x(i)}" y="${h - 6}" text-anchor="${i === 23 ? 'end' : i ? 'middle' : 'start'}" font-size="12" fill="var(--soft)">${i * 16} GB</text>`).join('')}
    <path d="M${pts.join('L')}L${x(23)},${y(0)}L${L},${y(0)}z" fill="var(--brand)" opacity=".12"/><path d="M${pts.join('L')}" fill="none" stroke="var(--brand)" stroke-width="2" stroke-linejoin="round"/><path id="cross" stroke="var(--soft)" d=""/><circle id="dot" r="0" fill="var(--brand)" stroke="var(--card)" stroke-width="2"/></svg><div class="tip"></div>`;
  const tip = $('.tip', el);
  el.onpointermove = e => { const i = Math.max(0, Math.min(23, Math.round((e.clientX - el.getBoundingClientRect().left - L) / ((w - L - 12) / 23)))); tip.style.cssText = `display:block;left:${Math.max(75, Math.min(w - 75, x(i)))}px;top:${Math.max(32, y(QUALITY[i]) - 10)}px`; tip.textContent = `${QUALITY[i]}% at ${i * 16} GB`; $('#cross').setAttribute('d', `M${x(i)} ${T}V${y(0)}`); const d = $('#dot'); d.setAttribute('cx', x(i)); d.setAttribute('cy', y(QUALITY[i])); d.setAttribute('r', 5); };
  el.onpointerleave = () => { tip.style.display = 'none'; $('#cross').setAttribute('d', ''); $('#dot').setAttribute('r', 0); };
}
function ask(what) {
  const out = [...addUp().out].sort((a, b) => b[1].gb - a[1].gb);
  const t = TAPES[view.tape], d = $('#dialog');
  d.innerHTML = {
    out: () => `<h2>What’s left out</h2><p>These won’t be on the tape.</p><div style="max-height:50vh;overflow:auto"><table><tr><th>What</th><th>Why</th><th class="num">Size</th></tr>${out.map(([n, o]) => `<tr><td>${n.replace(/</g, '&lt;')}<br><small>${count(o.files)}</small></td><td class="soft">${o.why}</td><td class="num">${size(o.gb)}</td></tr>`).join('')}</table></div><div class="row"><button class="go" data-close>Done</button></div>`,
    stop: () => `<h2>Stop this backup?</h2><p>OpenLTO finishes the current file and closes the tape properly. Everything written so far stays readable, and you can continue later.</p><div class="row"><button data-close>Keep going</button><button class="go" data-close>Stop</button></div>`,
    clean: () => `<h2>Clean the drive</h2><p>The drive isn’t asking to be cleaned, and cleaning too often wears the heads. Go ahead if you’ve had trouble writing.</p><div class="note plain">${icon('tapes')}<p>Take out the tape and insert your cleaning cartridge. It starts by itself, takes up to 5 minutes, and comes out when it’s done.</p></div><div class="row"><button data-close>Cancel</button><button class="go" data-close>Start watching</button></div>`,
    erase: () => `<h2>Erase “${t.name}”?</h2><p>${t.kind === 'other' ? 'This tape holds data from another program, and OpenLTO can’t tell what it is.' : `It holds ${size(t.used)}: ${t.holds}.`} Erasing can’t be undone.</p><label for="typed"><b>Type the tape’s name to go ahead</b></label><input type="text" id="typed" autocomplete="off" style="margin-top:6px"><div class="row"><button data-close>Cancel</button><button class="danger" id="erase" data-close disabled>Erase tape</button></div>`,
  }[what]();
  d.showModal();
}
function draw() {
  $('#nav').innerHTML = `<div class="logo"><svg viewBox="0 0 28 28" aria-hidden="true"><rect width="28" height="28" rx="7" fill="#5b3a70"/><circle cx="14" cy="14" r="8" fill="none" stroke="#fff" stroke-width="2.4"/><circle cx="14" cy="14" r="2.4" fill="#fff"/></svg><span>OpenLTO</span></div>` + SCREENS.map(([id, name]) => `<button data-go="${id}" title="${name}" ${view.screen === id ? 'aria-current="page"' : ''}>${icon(id)}<span>${name}</span></button>`).join('') + (view.state === 'running' ? '<div class="now"><b>Backing up Photos</b><div class="meter" style="margin:7px 0"><i style="width:58%"></i></div><span class="soft">1 h 22 min left</span></div>' : '');
  $('#states').innerHTML = STATES.map(([id, name]) => `<button data-state="${id}" aria-pressed="${view.state === id}">${name}</button>`).join('');
  $('#main').innerHTML = PAGES[view.screen]();
  if (view.screen === 'restore') { tree(); found(); detail(); basket(); }
  if (view.screen === 'drive') chart();
  $$('[data-mark=some]').forEach(x => { x.indeterminate = true; });
}
const redraw = focus => { const m = $('#main'), y = m.scrollTop; draw(); m.scrollTop = y; const f = focus && $(focus); if (f) f.focus({ preventScroll: true }); };
document.addEventListener('click', e => {
  const row = e.target.closest('[data-show]');
  if (row && e.target.type !== 'checkbox') { view.file = row.dataset.show; found(); detail(); return; }
  const b = e.target.closest('button'); if (!b) return; const d = b.dataset;
  if (d.place || d.by) { if (d.by) { view.by = d.by; const f = FILES.find(x => x.name === view.file); view.place = [f[d.by], f.folder]; } else view.place = d.place.split('|'); view.query = $('#query').value = ''; tree(); found(); return; }
  if (d.go) { view.screen = d.go; draw(); $('#main').scrollTop = 0; } else if (d.state) { view.state = d.state; view.screen = 'overview'; draw(); } else if (d.part) { view.part = d.part; redraw(`[data-part="${d.part}"]`); } else if (d.open) { NODES[d.open].open = !NODES[d.open].open; redraw(`[data-open="${d.open}"]`); }
  else if (d.unrule) { d.unrule === 'types' ? RULES.types.delete(d.value) : RULES.names.splice(RULES.names.indexOf(d.value), 1); redraw('.adder input'); } else if (d.step) { view.step = +d.step; draw(); }
  else if (d.tape) { view.tape = +d.tape; draw(); $(`[data-tape="${d.tape}"]`).focus(); } else if (d.drop) { view.basket.delete(d.drop); found(); basket(); } else if (d.ask) ask(d.ask);
  else if ('start' in d) { view.state = 'running'; view.screen = 'overview'; view.step = 0; draw(); } else if ('close' in d) $('#dialog').close();
  else if (b.id === 'theme') { const dark = document.documentElement.dataset.theme !== 'dark'; document.documentElement.dataset.theme = dark ? 'dark' : 'light'; b.textContent = dark ? 'Light' : 'Dark'; }
});
document.addEventListener('input', e => {
  const t = e.target, d = t.dataset;
  if (d.node) { setNode(NODES[d.node], t.checked); redraw(`[data-node="${d.node}"]`); } else if (d.type) { t.checked ? RULES.types.delete(d.type) : RULES.types.add(d.type); redraw(`[data-type="${d.type}"]`); }
  else if (t.id === 'find') { const at = t.selectionStart; view.find = t.value; redraw('#find'); $('#find').setSelectionRange(at, at); } else if (t.id === 'bigger' || t.id === 'since') { RULES[t.id] = +t.value; redraw('#' + t.id); }
  else if (d.file) { t.checked ? view.basket.add(d.file) : view.basket.delete(d.file); basket(); }
  else if (t.id === 'query') { view.query = t.value; tree(); found(); } else if (t.id === 'verify') { view.verify = t.checked; draw(); } else if (t.name === 'target') { view.target = t.value; draw(); } else if (t.id === 'typed') $('#erase').disabled = t.value !== TAPES[view.tape].name;
});
document.addEventListener('submit', e => {
  const kind = e.target.dataset.add; if (!kind) return; e.preventDefault();
  let v = $('input', e.target).value.trim(); if (!v) return;
  if (kind === 'types') RULES.types.add('.' + v.replace(/^[*.]+/, '').toLowerCase()); else if (!RULES.names.some(n => n.toLowerCase() === v.toLowerCase())) RULES.names.push(v);
  redraw('.adder input');
});
addEventListener('resize', () => view.screen === 'drive' && chart());
// ?screen=backup&part=types&theme=dark opens the mockup at one place, for pictures of it.
const at = new URLSearchParams(location.search);
if (PAGES[at.get('screen')]) view.screen = at.get('screen');
if (['types', 'filters'].includes(at.get('part'))) view.part = at.get('part');
if (at.get('theme') === 'dark') $('#theme').click();
draw();

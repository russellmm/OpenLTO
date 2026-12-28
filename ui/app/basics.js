// Small tools for the window: asking OpenLTO, writing HTML safely, showing numbers, and the pictures.
const $ = (q, el = document) => el.querySelector(q), $$ = (q, el = document) => [...el.querySelectorAll(q)];

/** Asks OpenLTO something. Outside the real window, a test server on this computer answers. */
let heldBack = null;
/** Holds back everything the window asks for until then, except about moving the data. */
const waitFor = until => { heldBack = until; };
async function call(name, args = {}) {
  if (heldBack && !['move_data', 'move_state'].includes(name)) await heldBack;
  if (window.__TAURI__) return window.__TAURI__.core.invoke('call', { name, args });
  const r = await fetch('/call/' + name, { method: 'POST', headers: { 'X-OpenLTO': '1' }, body: JSON.stringify(args) }), answer = await r.json();
  if ('error' in answer) throw answer.error;
  return answer.ok;
}

/* ---------- HTML ---------- */
class Raw { constructor(s) { this.s = s; } }
const raw = s => new Raw(s);
const escaped = s => String(s).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const piece = v => v == null ? '' : Array.isArray(v) ? v.map(piece).join('') : v instanceof Raw ? v.s : escaped(v);
/** Everything put into it is escaped, unless it was made by `html` or `raw` itself. File names can contain anything. */
const html = (parts, ...values) => raw(parts.reduce((all, p, i) => all + p + (i < values.length ? piece(values[i]) : ''), ''));

/** A path that breaks after a slash when it's too long for its place. */
const pathOf = p => html`<span class="path">${String(p).split(/(?<=[\\/])/).map(part => html`${part}<wbr>`)}</span>`;

/** Changes only what's different, so that focus, scrolling and moving pictures stay as they are. */
function show(el, content) {
  const t = document.createElement('template');
  t.innerHTML = piece(content);
  match(el, t.content);
}
function match(a, b) {
  const old = [...a.childNodes], now = [...b.childNodes];
  now.forEach((n, i) => {
    const o = old[i];
    if (!o) a.append(n);
    else if (o.nodeName !== n.nodeName || o.nodeType === 1 && o.dataset.key !== n.dataset.key) o.replaceWith(n);
    else if (o.nodeType !== 1) { if (o.data !== n.data) o.data = n.data; } else { attributes(o, n); match(o, n); values(o, n); }
  });
  old.slice(now.length).forEach(o => o.remove());
}
function attributes(o, n) {
  for (const { name, value } of [...n.attributes]) if (o.getAttribute(name) !== value) o.setAttribute(name, value);
  // Whether a section is unfolded is up to the person.
  for (const { name } of [...o.attributes]) if (!n.hasAttribute(name) && !(name === 'open' && o.nodeName === 'DETAILS')) o.removeAttribute(name);
}
function values(o, n) {
  if (o.nodeName === 'INPUT') {
    if (o.type === 'checkbox' || o.type === 'radio') { o.checked = n.hasAttribute('checked'); } else if (o !== document.activeElement && !('keep' in o.dataset)) o.value = n.getAttribute('value') ?? '';
  } else if (o.nodeName === 'SELECT') { const pick = $('option[selected]', n); if (pick && o.value !== pick.value) o.value = pick.value; }
}

/* ---------- numbers and dates ---------- */
function size(n) {
  let unit = 'bytes';
  for (const next of ['KB', 'MB', 'GB', 'TB']) { if (n < 999.5) break; n /= 1000; unit = next; }
  if (unit === 'bytes') return n === 1 ? '1 byte' : `${Math.round(n)} bytes`;
  return `${unit === 'TB' ? n.toFixed(2) : n < 9.95 ? n.toFixed(1) : Math.round(n)} ${unit}`;
}
const number = n => n.toLocaleString('en-US');
const count = (n, one = 'file', many = one + 's') => `${number(n)} ${n === 1 ? one : many}`;
function time(seconds) {
  const s = Math.max(0, Math.round(seconds)), m = Math.round(s / 60);
  if (s < 5) return 'a few seconds';
  return s < 60 ? `${Math.ceil(s / 5) * 5} seconds` : m < 60 ? count(m, 'minute') : `${Math.floor(m / 60)} h ${m % 60} min`;
}
/** Time that has passed, rather than an estimate. */
const passed = seconds => seconds < 60 ? count(Math.floor(seconds), 'second') : time(Math.floor(seconds / 60) * 60);
function when(seconds) {
  if (seconds == null) return 'Never';
  const d = new Date(seconds * 1000), now = new Date(), clock = d.toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit' }).replace(/\s/, '\u00a0'), days = Math.round((new Date(now).setHours(0, 0, 0, 0) - new Date(d).setHours(0, 0, 0, 0)) / 864e5);
  if (days === 0 || days === 1) return `${days ? 'Yesterday' : 'Today'}, ${clock}`;
  return `${d.toLocaleDateString('en-US', { month: 'short', day: 'numeric', ...(d.getFullYear() === now.getFullYear() ? {} : { year: 'numeric' }) })}, ${clock}`;
}
const day = seconds => new Date(seconds * 1000).toLocaleDateString('en-US', { month: 'short', day: 'numeric', year: 'numeric' });

/* ---------- pictures ---------- */
const ICONS = {
  web: 'M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM3.5 12h17M12 3.5c5 5 5 12 0 17M12 3.5c-5 5-5 12 0 17',
  files: 'M4 4h7l2 2h7v5M4 4v15h7M16 13a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7zM18.6 19l2.4 2.4',
  overview: 'M4 11l8-7 8 7v8a1 1 0 0 1-1 1h-5v-6h-4v6H5a1 1 0 0 1-1-1z', backup: 'M12 16V4M7 9l5-5 5 5M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3',
  restore: 'M12 4v12M7 11l5 5 5-5M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3', tapes: 'M4 5h16v14H4zM12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7zM12 12h.01',
  drive: 'M3 7h18v10H3zM6 10.5h9M17.5 13.5h.01M6 13.5h4', activity: 'M12 7v5l3 2M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z',
  tools: 'M14.5 6.5a4 4 0 0 1 5-3.9l-2.6 2.6 1.9 1.9 2.6-2.6a4 4 0 0 1-5.3 4.9L8 17.5a2 2 0 0 1-2.9-2.9l8.2-8.1a4 4 0 0 1 1.2 0z', clean: 'M11 3l1.8 5.2L18 10l-5.2 1.8L11 17l-1.8-5.2L4 10l5.2-1.8zM18.5 15l.9 2.6 2.6.9-2.6.9-.9 2.6-.9-2.6-2.6-.9 2.6-.9z',
  settings: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4', ok: 'M5 12.5l4.5 4.5L19 7.5', warn: 'M12 4l9 16H3zM12 10v4M12 17h.01', bad: 'M6 6l12 12M18 6L6 18',
  help: 'M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM9.5 9.7a2.5 2.5 0 1 1 3.7 2.2c-.8.4-1.2.9-1.2 1.8M12 16.6h.01',
  stack: 'M12 4l9 5-9 5-9-5zM3 14l9 5 9-5', right: 'M9 6l6 6-6 6', folder: 'M3 6h6l2 2h10v11H3z', file: 'M6 3h8l4 4v14H6zM14 3v4h4', lock: 'M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3', run: 'M8 5l11 7-11 7z',
};
const icon = n => raw(`<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="${ICONS[n]}"/></svg>`);
const tag = (kind, text) => html`<span class="tag ${kind}">${icon({ good: 'ok', warn: 'warn', bad: 'bad', plain: 'activity' }[kind] || kind)}${text}</span>`;
const note = (kind, text) => html`<div class="note ${kind}">${icon({ plain: 'tapes', good: 'ok' }[kind] || 'warn')}<p>${text}</p></div>`;
/** `done` is how much of the tape has gone from the left reel to the right one. */
function reels(done, still) {
  done = Math.min(1, Math.max(0, done || 0));
  const full = 104, hub = 40, pack = f => Math.sqrt(hub ** 2 + f * (full ** 2 - hub ** 2)), l = pack(1 - done), r = pack(done);
  // Where the tape leaves a reel: the line from the guide just touches what's wound on it.
  const touch = (x, rad, gx, side) => { const dx = gx - x, dy = 262 - 118, far = Math.hypot(dx, dy), a = Math.atan2(dy, dx) + side * Math.acos(rad / far); return `${(x + rad * Math.cos(a)).toFixed(1)} ${(118 + rad * Math.sin(a)).toFixed(1)}`; };
  // The less there is on a reel, the faster it turns. In steps, because every change of speed makes it jump a little.
  const turn = rad => `animation-duration:${Math.round(rad / 7.5) / 2}s`;
  const reel = (x, rad) => `<circle cx="${x}" cy="118" r="112" fill="#ffffff0d" stroke="#ffffff2e"/><circle cx="${x}" cy="118" r="${rad}" fill="url(#pack)"/>
    ${[.3, .55, .8].map(k => `<circle cx="${x}" cy="118" r="${hub + (rad - hub) * k}" fill="none" stroke="#ffffff12"/>`).join('')}
    <g class="spin" style="${turn(rad)}"><circle cx="${x}" cy="118" r="${hub}" fill="#d9c8e6"/><circle cx="${x}" cy="118" r="13" fill="#3b2549"/>${[0, 60, 120, 180, 240, 300].map(a => `<circle cx="${x + 27 * Math.cos(a * Math.PI / 180)}" cy="${118 + 27 * Math.sin(a * Math.PI / 180)}" r="5.5" fill="#3b2549"/>`).join('')}</g>`;
  return raw(`<svg class="reels ${still ? 'still' : ''}" viewBox="0 0 480 290" role="img" aria-label="Tape moving from the cartridge to the drive's reel, ${Math.round(done * 100)}% of the way"><defs><radialGradient id="pack"><stop offset=".3" stop-color="#1c1014"/><stop offset="1" stop-color="#7a5562"/></radialGradient></defs>
    ${reel(118, l)}${reel(362, r)}
    <path d="M${touch(118, l, 196, 1)} L196 262 H284 L${touch(362, r, 284, -1)}" fill="none" stroke="#a5828d" stroke-width="3.5" stroke-linejoin="round"/>
    <circle cx="196" cy="256" r="8" fill="#d9c8e6"/><circle cx="284" cy="256" r="8" fill="#d9c8e6"/><rect x="222" y="244" width="36" height="17" rx="4" fill="#fff"/></svg>`);
}
const slot = () => raw(`<svg class="reels" viewBox="0 0 480 290" role="img" aria-label="A tape going into the drive"><rect x="20" y="150" width="440" height="120" rx="12" fill="#1d1024" stroke="#ffffff30"/><rect x="60" y="176" width="300" height="30" rx="4" fill="#000"/>
  <rect x="98" y="24" width="224" height="166" rx="9" fill="#75508c"/><rect x="98" y="24" width="224" height="12" rx="6" fill="#94709f"/><rect x="122" y="54" width="176" height="46" rx="4" fill="#fff"/><path d="M136 71h92M136 84h54" stroke="#75508c" stroke-width="5" stroke-linecap="round"/><path d="M210 116v44M192 144l18 18 18-18" fill="none" stroke="#fff" stroke-width="7" stroke-linecap="round" stroke-linejoin="round"/>
  <rect x="60" y="190" width="300" height="16" fill="#0a050d"/><circle cx="400" cy="191" r="7" fill="#7be0ac"/><rect x="60" y="230" width="96" height="9" rx="4" fill="#ffffff38"/></svg>`);
const stack = ok => raw(`<svg class="reels" viewBox="0 0 480 290" role="img" aria-label="${ok ? 'Everything is fine' : 'Something isn’t right'}">${[0, 1, 2].map(n => `<g transform="translate(${64 + n * 58} ${74 - n * 26})"><rect width="236" height="200" rx="11" fill="${['#573a69', '#694780', '#7f5a97'][n]}"/><rect width="236" height="13" rx="6" fill="#ffffff26"/></g>`).join('')}
  <rect x="206" y="52" width="184" height="50" rx="4" fill="#fff"/><path d="M220 70h96M220 84h60" stroke="#7f5a97" stroke-width="5" stroke-linecap="round"/><circle cx="298" cy="166" r="42" fill="#fff"/><path d="${ok ? 'M278 167l14 14 27-29' : 'M298 146v24M298 184v.5'}" fill="none" stroke="#5b3a70" stroke-width="9" stroke-linecap="round" stroke-linejoin="round"/></svg>`);
function cartridge(t) {
  const c = { ours: ['#694780', '#8a659f'], other: ['#6a666e', '#88848c'], blank: ['#8d74a0', '#a893b7'], clean: ['#c0602a', '#d98351'] }[t.kind], full = Math.min(1, t.full || 0);
  return raw(`<svg viewBox="0 0 150 124" aria-hidden="true"><rect x="2" y="2" width="146" height="120" rx="9" fill="${c[0]}"/><path d="M11 2h128a9 9 0 0 1 9 9H2a9 9 0 0 1 9-9z" fill="${c[1]}"/>
    <rect x="16" y="24" width="118" height="34" rx="3" fill="#fff"/>${t.kind === 'blank' ? '' : `<path d="M25 36h62M25 46h38" stroke="${c[0]}" stroke-width="4" stroke-linecap="round"/>`}
    ${t.kind === 'clean' || t.kind === 'other' ? '' : `<rect x="16" y="100" width="118" height="7" rx="3.5" fill="#00000040"/><rect x="16" y="100" width="${118 * full}" height="7" rx="3.5" fill="#fff"/>`}
    ${t.kind === 'other' ? '<path d="M66 80v-5a9 9 0 0 1 18 0v5M62 80h26v13H62z" fill="none" stroke="#fff" stroke-width="3" stroke-linejoin="round"/>' : '<circle cx="75" cy="79" r="13" fill="#00000030"/><circle cx="75" cy="79" r="5" fill="#ffffffb0"/>'}</svg>`);
}

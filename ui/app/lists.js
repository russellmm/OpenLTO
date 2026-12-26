// Lists with columns that can be made wider or narrower, and boxes that check everything in a list.
const NARROWEST = 48, WIDEST = 2000;
/** Columns that weren't there yet when somebody may have chosen the widths of the others. */
const LATER = { files: { took: 76 } };
/** Somebody's own widths for a list, in pixels, once they've changed one. */
const widthsOf = id => { const w = data.settings.columns?.[id]; return w && { ...LATER[id], ...w }; };
/** The line between two columns, for dragging. The arrow keys move it too, and a double click fits the column to what's in it. */
const grip = (col, name, side = '') => html`<span class="grip ${side}" data-grip="${col}" role="separator" aria-orientation="vertical" tabindex="0" aria-label="Width of ${name}" title="Drag to change the width. Double-click to fit."></span>`;
const totalWidth = (cols, w) => cols.reduce((s, c) => s + (c.fixed || w[c.id] || 120), 0);
/**
 * A list. Each column has an id and a name, and can have a class, something else to show as its title, or a fixed width.
 * The last one takes what's left, but at least `min` pixels, so it can't be dragged itself.
 */
function grid(id, cols, lines, cls = '') {
  const w = widthsOf(id), last = cols.at(-1);
  return html`<div class="grid" data-key="${id}"><table class="${cls} ${w ? 'sized' : ''}" data-grid="${id}" style="${w ? `width:${totalWidth(cols, w)}px` : ''}"><colgroup>${cols.map(c => html`<col class="${(c.cls || '').match(/\b(hide|spare|extra|mid)\b/g)?.join(' ') || ''}" style="${c.fixed ? `width:${c.fixed}px` : w?.[c.id] && c !== last ? `width:${w[c.id]}px` : ''}">`)}</colgroup>
    <tr>${cols.map(c => html`<th class="${c.cls || ''}" data-col="${c.id}" data-min="${c === last ? c.min || 90 : ''}" data-fixed="${c.fixed || ''}" ${c.sorted ? raw(`aria-sort="${c.sorted}"`) : ''}>${c.title ?? c.name}${c.fixed || c === last ? '' : grip(c.id, c.name)}</th>`)}</tr>${lines}</table></div>`;
}
/** A box at the top of a column of boxes. `state` is on, some or off. */
const allBox = (what, state, label, off) => html`<input type="checkbox" data-all="${what}" data-mark="${state}" aria-label="${label}" title="${label}" ${state === 'on' ? raw('checked') : ''} ${off ? raw('disabled') : ''}>`;
const stateOf = (some, all) => !some ? 'off' : some >= all ? 'on' : 'some';

/** Starts from the widths as they are on the screen. */
function measured(list) {
  const id = list.dataset.grid, w = { ...widthsOf(id) };
  $$('[data-col]', list).forEach(c => { if (!c.dataset.fixed && c.offsetWidth) w[c.dataset.col] = Math.round(c.dataset.min ? Math.min(c.offsetWidth, +c.dataset.min) : c.offsetWidth); });
  return w;
}
/** How narrow a column can get when another one takes its room. */
const least = head => +head.dataset.min || 72;
/**
 * Gives a column another width, starting from the widths in `from`. What it takes when the list is full comes from the
 * columns after it, the nearest first, so that none of them ends up out of sight.
 */
function widen(list, from, col, to) {
  const w = { ...from }, table = list.nodeName === 'TABLE';
  to = Math.min(WIDEST, Math.max(NARROWEST, to));
  if (table && to > w[col]) {
    const heads = $$('[data-col]', list).filter(h => h.offsetWidth), after = heads.slice(heads.findIndex(h => h.dataset.col === col) + 1), sum = heads.reduce((s, h) => s + (+h.dataset.fixed || w[h.dataset.col] || 0), 0);
    let over = to - w[col] - Math.max(0, roomFor(list) - sum);
    for (const h of after) {
      if (over <= 0) break;
      const id = h.dataset.col, give = Math.min(over, Math.max(0, w[id] - least(h)));
      w[id] = Math.round(w[id] - give); over -= give;
    }
    to = Math.max(w[col], to - Math.max(0, over));
  }
  w[col] = Math.round(to);
  data.settings.columns = { ...data.settings.columns, [list.dataset.grid]: w };
  // The first time, every column gets its width. After that only the widths change, which stays smooth in a long list.
  if (table && list.classList.contains('sized')) setWidths(list, w); else draw();
}
const roomFor = list => list.parentElement.clientWidth - 8;
function setWidths(list, w) {
  const heads = $$('[data-col]', list), cols = $$('col', list);
  heads.forEach((h, i) => { if (!h.dataset.fixed && i < heads.length - 1) cols[i].style.width = `${w[h.dataset.col]}px`; });
  list.style.width = `${heads.reduce((s, h) => s + (h.offsetWidth ? +h.dataset.fixed || w[h.dataset.col] || 120 : 0), 0)}px`;
}
/** In a window that's smaller than when somebody chose the widths, all columns get narrower by the same share. */
function fitLists() {
  if (matchMedia('(max-width:820px)').matches) return;
  for (const list of $$('table.sized')) {
    const w = widthsOf(list.dataset.grid), all = $$('[data-col]', list), heads = all.filter(h => h.offsetWidth), fixed = heads.reduce((s, h) => s + (+h.dataset.fixed || 0), 0);
    const sum = heads.reduce((s, h) => s + (h.dataset.fixed ? 0 : w?.[h.dataset.col] || 120), 0), share = (roomFor(list) - fixed) / sum;
    // Some columns aren't shown in a narrow window, and leave theirs to the others.
    if (w && share > 0 && (share < 1 || heads.length < all.length)) setWidths(list, Object.fromEntries(Object.entries(w).map(([k, v]) => [k, Math.max(NARROWEST, Math.floor(v * Math.min(share, 1)))])));
  }
}
addEventListener('resize', () => { if (data) draw(); });
const keepWidths = () => call('set', data.settings).catch(fail);
document.addEventListener('pointerdown', e => {
  const g = e.target.closest?.('[data-grip]'); if (!g || e.button) return;
  e.preventDefault();
  const list = g.closest('[data-grid]'), col = g.dataset.grip, w = measured(list), was = w[col], from = e.clientX, way = g.classList.contains('left') ? -1 : 1;
  let moved = false;
  const move = e => { if (!moved && Math.abs(e.clientX - from) < 3) return; moved = true; widen(list, w, col, was + way * (e.clientX - from)); };
  const end = () => { g.removeEventListener('pointermove', move); g.removeEventListener('lostpointercapture', end); delete document.documentElement.dataset.resizing; if (moved) keepWidths(); };
  g.setPointerCapture(e.pointerId);
  g.addEventListener('pointermove', move); g.addEventListener('lostpointercapture', end);
  document.documentElement.dataset.resizing = '';
});
document.addEventListener('keydown', e => {
  const g = e.target.closest?.('[data-grip]'), step = { ArrowLeft: -16, ArrowRight: 16 }[e.key]; if (!g || !step) return;
  e.preventDefault();
  const list = g.closest('[data-grid]'), w = measured(list);
  widen(list, w, g.dataset.grip, w[g.dataset.grip] + (g.classList.contains('left') ? -step : step)); clearTimeout(keepWidths.soon); keepWidths.soon = setTimeout(keepWidths, 500);
});
document.addEventListener('dblclick', e => {
  const g = e.target.closest?.('[data-grip]'); if (!g) return;
  const list = g.closest('[data-grid]'), col = g.dataset.grip, w = measured(list);
  list.classList.add('fitting');
  const cells = list.nodeName === 'TABLE' ? [$(`[data-col="${col}"]`, list)] : $$(`[data-cell="${col}"]`, list), wide = Math.max(...cells.map(c => c.offsetWidth));
  list.classList.remove('fitting');
  widen(list, w, col, Math.min(1000, wide + 2)); keepWidths();
});

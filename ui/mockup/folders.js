// The sample folders for the Back up screen, and the arithmetic behind its totals.
// A folder is [name, year last changed, [[type, files, GB], ...], [subfolders and files]].
const DRIVES = [
  ['D:', 2026, [], [
    ['Photos', 2026, [], [
      ['2019 Italy', 2019, [['.nef', 5200, 212], ['.jpg', 5200, 31]]], ['2021 Yosemite', 2021, [['.nef', 8100, 338], ['.jpg', 8100, 49]]], ['2023 Airshow', 2023, [['.nef', 14600, 684], ['.jpg', 14600, 96]]],
      ['Family', 2026, [], [['Birthdays', 2025, [['.jpg', 24000, 104], ['.mov', 900, 61]]], ['Vacations', 2026, [['.jpg', 37000, 164], ['.mov', 1000, 57]]]]], ['Lightroom previews', 2026, [['.lrprev', 29500, 44]]]]],
    ['Videos', 2026, [], [['Airshows', 2024, [['.mov', 2100, 1240]]], ['Family', 2025, [['.mp4', 5200, 890]]], ['Exports', 2026, [['.mp4', 310, 412]]], ['Render cache', 2026, [['.tmp', 1800, 68]]]]],
    ['Documents', 2026, [], [
      ['Taxes', 2026, [['.pdf', 1197, 2.96]], [['2023 return.pdf', 2024, [['.pdf', 1, .01]], null], ['2024 return.pdf', 2025, [['.pdf', 1, .01]], null], ['2025 return.pdf', 2026, [['.pdf', 1, .02]], null]]],
      ['House', 2026, [['.pdf', 8400, 29]]], ['Letters', 2022, [['.docx', 24700, 40]]], ['Scans', 2024, [['.pdf', 62000, 140]]]]],
    ['Projects', 2026, [], [['Website', 2026, [['.js', 9000, 6]], [['node_modules', 2026, [['.js', 268000, 31]]]]], ['Robot arm', 2025, [['.step', 12000, 64]]], ['Old projects', 2018, [['.zip', 104000, 243]]], ['Builds', 2026, [['.tmp', 19000, 44]]]]]]],
  ['E:', 2025, [], [
    ['Music', 2025, [], [['FLAC', 2025, [['.flac', 11800, 128]]], ['MP3', 2017, [['.mp3', 20000, 36]]]]],
    ['Archive', 2023, [], [['Disk images', 2023, [['.iso', 100, 480]]], ['Old laptop', 2016, [['.docx', 41000, 310]]], ['Phone backups', 2022, [['.jpg', 17000, 150]]]]]]],
];
const NODES = [];
const grow = ([name, year, own, kids = []], parent) => {
  const n = { id: NODES.length, name, year, own, parent, file: kids === null, on: false, open: false };
  NODES.push(n); n.kids = (kids || []).map(k => grow(k, n)); return n;
};
const ROOTS = DRIVES.map(d => grow(d, null));
const path = n => n.parent ? path(n.parent) + '\\' + n.name : n.name;
const byPath = p => NODES.find(n => path(n) === p);
const each = (n, f) => { f(n); n.kids.forEach(k => each(k, f)); };
// Turning a folder on or off does the same to everything in it. A folder above it keeps its own setting, so new files there still count.
const setNode = (n, on) => { each(n, x => { x.on = on; }); };
const mark = n => { let on = 0, off = 0; each(n, x => { if (x.own.length || !x.kids.length) x.on ? on++ : off++; }); return !on ? 'off' : off ? 'some' : 'on'; };

const RULES = { types: new Set(['.tmp']), names: ['node_modules', 'Lightroom previews'], bigger: 0, since: 0 };
const AGES = [[0, 'Any age'], [2024, 'Changed since 2024'], [2020, 'Changed since 2020']], SIZES = [[0, 'Any size'], [4, 'Up to 4 GB each'], [1, 'Up to 1 GB each'], [.1, 'Up to 100 MB each']];
/** Adds up what goes on tape, what's left out and why, and every file type in the chosen folders. */
function addUp() {
  const sum = { gb: 0, files: 0, out: new Map(), types: new Map() }, add = (m, k, files, gb, more) => { const o = m.get(k) || { files: 0, gb: 0, ...more }; o.files += files; o.gb += gb; m.set(k, o); };
  const walk = (n, name) => {
    name = name || (!n.file && RULES.names.find(r => r.toLowerCase() === n.name.toLowerCase()));
    for (const [type, files, gb] of n.own) {
      if (!n.on) { let p = n; while (p.parent && mark(p.parent) === 'off') p = p.parent; if (p.parent && p.parent.parent) add(sum.out, `${path(p)}`, files, gb, { why: 'You unchecked it' }); continue; }
      if (name) { add(sum.out, `Folders named “${name}”`, files, gb, { why: 'Folder name' }); continue; }
      add(sum.types, type, files, gb);
      if (RULES.types.has(type)) add(sum.out, `${type} files`, files, gb, { why: 'File type' });
      else if (RULES.bigger && gb / files > RULES.bigger) add(sum.out, 'Files that are too big', files, gb, { why: 'File size' });
      else if (RULES.since && n.year < RULES.since) add(sum.out, `Files not changed since ${RULES.since}`, files, gb, { why: 'Date' });
      else { sum.gb += gb; sum.files += files; }
    }
    n.kids.forEach(k => walk(k, name));
  };
  ROOTS.forEach(r => walk(r)); return sum;
}
const total = n => { let gb = 0, files = 0; each(n, x => x.own.forEach(o => { files += o[1]; gb += o[2]; })); return { gb, files }; };
['D:\\Photos', 'D:\\Documents', 'D:\\Projects'].forEach(p => setNode(byPath(p), true));
['D:\\Projects\\Old projects', 'D:\\Documents\\Taxes\\2023 return.pdf'].forEach(p => setNode(byPath(p), false));
['D:', 'D:\\Photos', 'D:\\Projects'].forEach(p => { byPath(p).open = true; });

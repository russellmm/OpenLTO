// Plays Hugging Face and another website, for the checks of OpenLTO's window. Nothing real is asked or downloaded.
//   const hub = await pretendHub({ speed: 50e6 }); ... PRETEND_HUB=hub.site ... hub.close()
import http from 'node:http'; import crypto from 'node:crypto';
const COMMIT = 'c0ffee'.repeat(7).slice(0, 40), sleep = ms => new Promise(r => setTimeout(r, ms));
/** Always the same bytes for the same name. */
const bytes = (name, size) => { const c = crypto.createCipheriv('aes-128-ctr', crypto.createHash('md5').update(name).digest(), Buffer.alloc(16)); return c.update(Buffer.alloc(size)); };
const sha = (kind, b) => crypto.createHash(kind).update(b).digest('hex');
export async function pretendHub({ speed = 0, shard = 3e6 } = {}) {
  const shards = (n, size) => Array.from({ length: n }, (_, i) => [`model-${String(i + 1).padStart(5, '0')}-of-${String(n).padStart(5, '0')}.safetensors`, size]);
  const small = { 'demo-lab/Nova-27B': [['README.md', 6200], ['config.json', 1400], ['tokenizer.json', 70000], ...shards(6, shard), ['original/consolidated.pth', shard * 2]], 'datasets/demo-lab/questions': [['data/train.parquet', 400000], ['README.md', 900]] };
  // These are only there to be looked at.
  const large = { 'demo-lab/Nova-12B': [['README.md', 6200], ['config.json', 1400], ['tokenizer.json', 11.4e6], ...shards(5, 4.93e9), ['original/consolidated.pth', 24.6e9], ['original/params.json', 220]], 'demo-lab/Nova-400B': shards(80, 4.98e9), 'demo-lab/Nova-27B-GGUF': [['Nova-27B-Q4_K_M.gguf', 16.5e9], ['Nova-27B-Q8_0.gguf', 28.6e9]] };
  const kept = new Map();
  const file = (repo, path, size) => { const k = `${repo}/${path}`; if (!kept.has(k)) kept.set(k, bytes(k, size)); return kept.get(k); };
  const listed = repo => small[repo]?.map(([path, size]) => { const b = file(repo, path, size); return { type: 'file', path, size, ...size > 1e5 ? { oid: '0'.repeat(40), lfs: { oid: sha('sha256', b), size, pointerSize: 134 } } : { oid: sha('sha1', Buffer.concat([Buffer.from(`blob ${size}\0`), b])) } }; })
    ?? large[repo]?.map(([path, size]) => ({ type: 'file', path, size, oid: '0'.repeat(40), lfs: { oid: sha('sha256', path), size, pointerSize: 134 } }));
  let budget = Date.now();
  const send = async (req, res, body, more = {}) => {
    const r = /bytes=(\d+)-(\d+)/.exec(req.headers.range || ''), from = r ? +r[1] : 0, to = r ? Math.min(+r[2], body.length - 1) : body.length - 1, part = body.subarray(from, to + 1);
    res.writeHead(r ? 206 : 200, { 'Content-Length': part.length, ...r ? { 'Content-Range': `bytes ${from}-${to}/${body.length}` } : {}, ...more });
    for (let i = 0; i < part.length; i += 65536) {
      const p = part.subarray(i, i + 65536);
      if (speed) { budget = Math.max(budget, Date.now()) + p.length / speed * 1000; if (budget - Date.now() > 5) await sleep(budget - Date.now()); }
      if (!res.write(p) && !res.destroyed) await new Promise(r => { const go = () => { res.off('drain', go); res.off('close', go); r(); }; res.on('drain', go); res.on('close', go); });
      if (res.destroyed) return;
    }
    res.end();
  };
  const server = http.createServer(async (req, res) => {
    const u = new URL(req.url, 'http://localhost'), path = decodeURIComponent(u.pathname), json = (v, code = 200) => { res.writeHead(code, { 'Content-Type': 'application/json' }); res.end(JSON.stringify(v)); };
    const token = req.headers.authorization === 'Bearer hf_demo';
    if (path === '/api/whoami-v2') return token ? json({ name: 'demo' }) : json({}, 401);
    if (path === '/api/models' || path === '/api/datasets') { const all = path === '/api/models' ? [...Object.keys(small), ...Object.keys(large)].filter(n => !n.startsWith('datasets/')) : ['demo-lab/questions'], q = u.searchParams.get('search').toLowerCase(); return json(all.filter(n => n.toLowerCase().includes(q)).map((id, i) => ({ id, downloads: 184203 >> i * 2, likes: 12, lastModified: '2026-11-04T10:00:00.000Z', gated: id.endsWith('400B') && 'manual' }))); }
    let m = /^\/api\/(models|datasets)\/([^/]+\/[^/]+)\/(refs|revision|tree)/.exec(path);
    if (m) {
      const repo = (m[1] === 'datasets' ? 'datasets/' : '') + m[2], files = listed(repo);
      if (!files || repo.endsWith('400B') && !token) return json({}, 401);
      return json(m[3] === 'refs' ? { branches: [{ name: 'main' }, ...repo.endsWith('27B') ? [{ name: '4bit' }] : []] } : m[3] === 'revision' ? { sha: COMMIT, lastModified: '2026-11-04T10:00:00.000Z', gated: false } : files);
    }
    m = /^\/(datasets\/)?([^/]+\/[^/]+)\/resolve\/[^/]+\/(.+)$/.exec(path);
    if (m) { const repo = (m[1] || '') + m[2], f = small[repo]?.find(f => f[0] === m[3]); return f ? send(req, res, file(repo, ...f)) : json({}, 404); }
    if (path === '/files/disc.iso') return send(req, res, file('files', 'disc.iso', 2e6), { ETag: '"1"', 'Last-Modified': 'Wed, 21 Oct 2026 07:28:00 GMT' });
    if (path === '/page') return send(req, res, Buffer.from('<p>Hello'), { 'Content-Type': 'text/html' });
    json({}, 404);
  });
  await new Promise(r => server.listen(0, '127.0.0.1', r));
  const { port } = server.address();
  return { site: `http://127.0.0.1:${port}/`, contents: (repo, path) => file(repo, path, (small[repo] || []).find(f => f[0] === path)?.[1]), disc: () => file('files', 'disc.iso', 2e6), sum: () => sha('sha256', file('files', 'disc.iso', 2e6)), close: () => { server.closeAllConnections(); server.close(); } };
}

import {createServer} from 'node:http';
import {open, readFile} from 'node:fs/promises';
import {pipeline} from 'node:stream/promises';

const files = new Map([['/', 'text/html'], ['/style.css', 'text/css'],
  ['/scene.svg', 'image/svg+xml'], ['/app.js', 'text/javascript'], ['/kex.wasm', 'application/wasm'],
  ['/v6.12/index.z', 'application/octet-stream'], ['/v6.12/history.z', 'application/octet-stream'],
  ['/v6.6/history.z', 'application/octet-stream'], ['/v6.12/lines.z', 'application/octet-stream']]);
const packs = new Set(['/v6.12/source.pack', '/v6.12/history.pack', '/v6.6/history.pack', '/v6.12/lines.pack']);

async function serveSlice(path, req, res) {
  const file = await open(`target/site${path}`);
  try {
    const {size} = await file.stat();
    const range = /^bytes=(\d+)-(\d+)$/.exec(req.headers.range || '');
    const start = Number(range?.[1]), end = Number(range?.[2]);
    if (!range || start > end || end >= size) {
      return res.writeHead(416, {'Content-Range': `bytes */${size}`}).end();
    }
    res.writeHead(206, {'Content-Type': 'application/octet-stream', 'Accept-Ranges': 'bytes',
      'Content-Length': end - start + 1, 'Content-Range': `bytes ${start}-${end}/${size}`});
    await pipeline(file.createReadStream({start, end, autoClose:false}), res);
  } finally {
    await file.close();
  }
}

export const server = createServer(async (req, res) => {
  const path = req.url.split('?')[0];
  res.setHeader('Cache-Control', 'no-store');
  try {
    if (packs.has(path)) return await serveSlice(path, req, res);
    if (!files.has(path)) return res.writeHead(404).end();
    const body = await readFile(`target/site${path === '/' ? '/index.html' : path}`);
    res.writeHead(200, {'Content-Type': files.get(path)}).end(body);
  } catch (error) {
    if (!res.headersSent) res.writeHead(error.code === 'ENOENT' ? 404 : 500).end();
    else res.destroy();
  }
});
if (import.meta.main) {
  server.listen(8080, '127.0.0.1', () => console.log('kex: http://127.0.0.1:8080/'));
}

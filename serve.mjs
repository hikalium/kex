import {createServer} from 'node:http';
import {readFile} from 'node:fs/promises';

const files = new Map([['/', 'text/html'], ['/style.css', 'text/css'],
  ['/scene.svg', 'image/svg+xml'], ['/app.js', 'text/javascript'], ['/kex.wasm', 'application/wasm']]);
export const server = createServer(async (req, res) => {
  const path = req.url.split('?')[0];
  if (!files.has(path)) return res.writeHead(404).end();
  try {
    const body = await readFile(`target/site${path === '/' ? '/index.html' : path}`);
    res.writeHead(200, {'Content-Type': files.get(path), 'Cache-Control': 'no-store'}).end(body);
  } catch {
    res.writeHead(500).end();
  }
});
if (import.meta.main) {
  server.listen(8080, '127.0.0.1', () => console.log('kex: http://127.0.0.1:8080/'));
}

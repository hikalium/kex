import assert from 'node:assert/strict';
import {once} from 'node:events';
import {readFile, readdir} from 'node:fs/promises';
import {createServer} from 'node:http';
import test from 'node:test';
import {chromium} from 'playwright-core';

const root = 'target/pages';
const rev = 'adc218676eef25575469234709c2d87185ca223a';

test('Pages publishes only static assets and a byte-exact partition of the bundle', async () => {
  assert.deepEqual((await readdir(root)).sort(),
    ['app.js','index.html','kex.wasm','scene.svg','style.css','v6.12','v6.6']);
  const html = await readFile(`${root}/index.html`,'utf8');
  const size = Number(html.match(/data-chunk-size="(\d+)"/)[1]);
  assert.ok(size > 0 && size <= 1024 * 1024);
  const pack = await readFile('target/site/v6.12/source.pack');
  // index.z, history.z, lines.z and the history/ and lines/ directories sit
  // beside the source chunks.
  assert.equal((await readdir(`${root}/v6.12`)).length, Math.ceil(pack.length/size) + 5);
  for (let pos = 0; pos < pack.length; pos += size) {
    const part = await readFile(`${root}/v6.12/${pos/size}.bin`);
    assert.ok(part.equals(pack.subarray(pos, pos+size)), `mismatched chunk at ${pos}`);
  }
  for (const version of ['v6.12','v6.6']) {
    const from = `target/site/${version}`, to = `${root}/${version}`;
    assert.ok((await readFile(`${to}/history.z`)).equals(await readFile(`${from}/history.z`)));
    const history = await readFile(`${from}/history.pack`);
    const chunks = await readdir(`${to}/history`);
    assert.equal(chunks.length, Math.ceil(history.length/size));
    const parts = await Promise.all(chunks.map((_, n) => readFile(`${to}/history/${n}.bin`)));
    assert.ok(Buffer.concat(parts).equals(history), `mismatched history chunks in ${version}`);
  }
  assert.deepEqual((await readdir(`${root}/v6.6`)).sort(), ['history','history.z']);
  assert.ok((await readFile(`${root}/v6.12/lines.z`)).equals(await readFile('target/site/v6.12/lines.z')));
  const lines = await readFile('target/site/v6.12/lines.pack');
  const chunks = await readdir(`${root}/v6.12/lines`);
  assert.equal(chunks.length, Math.ceil(lines.length/size));
  const parts = await Promise.all(chunks.map((_, n) => readFile(`${root}/v6.12/lines/${n}.bin`)));
  assert.ok(Buffer.concat(parts).equals(lines), 'mismatched chunks of the line index');
});

test('Pages works under /kex/ with HTTP 200 only and preserves deep links', async t => {
  const files = new Set(await readdir(root, {recursive:true}));
  const requests = [];
  const server = createServer(async (req,res) => {
    const path = req.url.slice('/kex/'.length) || 'index.html';
    if (!req.url.startsWith('/kex/') || !files.has(path) || path === 'v6.12') {
      return res.writeHead(404).end();
    }
    requests.push([path,req.headers.range]);
    const types = {html:'text/html',js:'text/javascript',css:'text/css',svg:'image/svg+xml',wasm:'application/wasm'};
    res.setHeader('Content-Type', types[path.split('.').pop()] || 'application/octet-stream');
    res.end(await readFile(`${root}/${path}`));
  });
  server.listen(0,'127.0.0.1');
  t.after(() => server.close());
  await once(server,'listening');
  const browser = await chromium.launch({executablePath:process.env.CHROMIUM || '/usr/bin/chromium'});
  t.after(() => browser.close());
  const page = await browser.newPage({permissions:['clipboard-read','clipboard-write']});
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.setDefaultTimeout(10000);
  const base = `http://127.0.0.1:${server.address().port}/kex/`;
  await page.goto(base);
  await page.waitForSelector('[data-range=L6775] .selected');
  assert.ok(requests.filter(([path]) => /^v6\.12\/\d+\.bin$/.test(path)).length <= 2);
  await page.waitForSelector('#mails article a[href^="https://lore.kernel.org/all/"]');
  assert.ok(requests.some(([path]) => path === 'v6.12/history.z'));
  assert.ok(requests.filter(([path]) => path.startsWith('v6.12/history/')).length <= 2);
  await page.waitForSelector('#changes article a[href^="https://lore.kernel.org/all/"]');
  assert.ok(requests.some(([path]) => path === 'v6.12/lines.z'));
  assert.ok(requests.filter(([path]) => path.startsWith('v6.12/lines/')).length <= 2);
  const url = `${base}#/linux/${rev}/drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_3_2_0_sh_mask.h:L222948`;
  await page.goto(url);
  await page.waitForSelector('[data-range=L222948] .selected');
  assert.equal(await page.textContent('.selected code'), '#endif');
  await page.click('#copy');
  await page.waitForSelector('#toast:text("Link copied")');
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), url);
  await page.reload();
  await page.waitForSelector('[data-range=L222948] .selected');
  await page.goto(`${base}#/linux/${rev}/virt/lib/irqbypass.c:L1`);
  await page.waitForSelector('[data-path="virt/lib/irqbypass.c"] .selected');
  assert.ok(requests.every(([,range]) => !range));
  assert.deepEqual(errors, []);
});

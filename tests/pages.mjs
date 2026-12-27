import assert from 'node:assert/strict';
import {once} from 'node:events';
import {readFile, readdir} from 'node:fs/promises';
import {createServer} from 'node:http';
import test from 'node:test';
import {chromium} from 'playwright-core';

const root = 'target/pages';
const rev = 'adc218676eef25575469234709c2d87185ca223a';

test('Pages publishes only static assets, the release list and the pack chunks', async () => {
  assert.deepEqual((await readdir(root)).sort(),
    ['app.js','data','index.html','kex.wasm','style.css','v6.12','v6.6']);
  assert.deepEqual((await readdir(`${root}/data`)).sort(), ['pack','releases']);
  const list = await readFile(`${root}/data/releases`,'utf8');
  assert.equal(list, await readFile('target/site/data/releases','utf8'));
  const [header, row] = list.split('\n');
  const chunk = Number(header.match(/^kex 2 (\d+)$/)[1]);
  assert.ok(chunk > 0 && chunk <= 1024 * 1024);
  // Every chunk is published, up to the directory table and the indexes written after it.
  const [offset, packed] = row.split('\t')[2].split(' ').map(Number);
  const count = (await readdir(`${root}/data/pack`)).length;
  assert.equal(count, (await readdir('target/site/data/pack')).length);
  assert.ok(count >= Math.ceil((offset + packed) / chunk));
  for (let n = 0; n < count; n++) {
    const part = await readFile(`${root}/data/pack/${n}`);
    assert.ok(part.equals(await readFile(`target/site/data/pack/${n}`)), `mismatched chunk ${n}`);
    // The last chunk of each build is shorter.
    assert.ok(part.length > 0 && part.length <= chunk, `chunk ${n} has ${part.length} bytes`);
  }
  // The history packs are cut for hosts that serve whole files only.
  const html = await readFile(`${root}/index.html`,'utf8');
  const size = Number(html.match(/data-chunk-size="(\d+)"/)[1]);
  assert.ok(size > 0 && size <= 1024 * 1024);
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
  assert.deepEqual((await readdir(`${root}/v6.12`)).sort(), ['history','history.z','lines','lines.z']);
});

test('Pages works under /kex/ on a server that ignores Range and preserves deep links', async t => {
  const requests = [];
  const server = createServer(async (req,res) => {
    const path = req.url.slice('/kex/'.length) || 'index.html';
    const body = req.url.startsWith('/kex/') && /^[\w.]+(\/[\w.]+){0,2}$/.test(path) &&
      await readFile(`${root}/${path}`).catch(() => null);
    if (!body) return res.writeHead(404).end();
    requests.push([path,req.headers.range]);
    const types = {html:'text/html',js:'text/javascript',css:'text/css',svg:'image/svg+xml',wasm:'application/wasm'};
    res.setHeader('Content-Type', types[path.split('.').pop()] || 'application/octet-stream');
    res.end(body);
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
  await page.goto(`${base}#/linux/${rev}/kernel/sched/core.c:L6775`);
  await page.waitForSelector('[data-range=L6775] .selected');
  // The directory table, the listings of three directories and one file, each in at most two chunks,
  // the chunks with the history index and the line index when their requests have already left,
  // and the chunk with the mail index when a link to a mail is already on the screen.
  const chunks = requests.filter(([path]) => path.startsWith('data/pack/'));
  assert.ok(chunks.length <= 8, `${chunks.length} chunks for the first view`);
  assert.equal(new Set(chunks.map(([path]) => path)).size, chunks.length, 'a chunk was fetched twice');
  await page.waitForSelector('#mails article a[href^="https://lore.kernel.org/all/"]');
  await page.waitForSelector('#changes article a[href^="https://lore.kernel.org/all/"]');
  // The history index and the line index of a published commit come from the pack, each in
  // at most two more chunks, and their copies beside the page are not asked for.
  assert.ok(!requests.some(([path]) => path.startsWith('v6.12/history')));
  assert.ok(!requests.some(([path]) => path.startsWith('v6.12/lines')));
  const all = requests.filter(([path]) => path.startsWith('data/pack/'));
  assert.ok(all.length <= 9, `${all.length} chunks with the history and the lines`);
  assert.equal(new Set(all.map(([path]) => path)).size, all.length, 'a chunk was fetched twice');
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
  await page.fill('#query', 'irqbypass.h');
  await page.waitForSelector('#results:not([aria-busy]) a[href$="/include/linux/irqbypass.h:L1"]');
  // Each of the two page loads learns from its first pack request that the server sends whole chunks.
  assert.equal(requests.filter(([,range]) => range).length, 2);
  // Without a selection the page opens the README, and names it in the address.
  await page.goto(base);
  await page.waitForSelector('[data-path=README][data-range=L1] .selected');
  assert.equal(page.url(), `${base}#/linux/${rev}/README:L1`);
  assert.deepEqual(errors, []);
});

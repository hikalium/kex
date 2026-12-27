import assert from 'node:assert/strict';
import {once} from 'node:events';
import test, {before, after} from 'node:test';
import {deflateSync, inflateSync} from 'node:zlib';
import {chromium} from 'playwright-core';
import {server} from '../serve.mjs';

const executablePath = process.env.CHROMIUM || '/usr/bin/chromium';
// schedule() in v6.12, where most of the tests start.
const start = '#/linux/adc218676eef25575469234709c2d87185ca223a/kernel/sched/core.c:L6775';
let origin;
before(async () => {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  origin = `http://127.0.0.1:${server.address().port}`;
});
after(() => server.close());

async function launch(t, width, args = [], hash = start) {
  const browser = await chromium.launch({executablePath, args});
  const errors = [];
  t.after(async () => {
    await browser.close();
    assert.deepEqual(errors, []);
  });
  const page = await browser.newPage({viewport:{width, height:860}});
  page.setDefaultTimeout(5000);
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(origin + '/?tracking=discard' + hash);
  await page.waitForSelector('.selected');
  return page;
}

test('the page without a selection opens the README, and a file opens at its first line', async t => {
  const p = await launch(t, 1440, [], '');
  const readme = '#/linux/adc218676eef25575469234709c2d87185ca223a/README:L1';
  await p.waitForSelector(`[data-hash="${readme}"] .selected`);
  assert.equal(new URL(p.url()).hash, readme);
  assert.equal(await p.textContent('.selected code'), 'Linux kernel');
  assert.equal(await p.getAttribute('.tree [aria-current=true]', 'title'), 'README');
  // The tree starts at its top, though the README is the last file of the root.
  await p.waitForTimeout(200);
  assert.equal(await p.locator('.tree').evaluate(el => el.scrollTop), 0);
  // The published commit comes before the sample excerpts in the menu.
  assert.deepEqual(await p.locator('#version option').allTextContents(), ['v6.12', 'v6.6']);
  // A file of the tree and a path from the search open at the top, also where the samples
  // hold an excerpt of the file.
  await p.click('.tree summary:text-is("kernel")');
  await p.click('.tree summary:text-is("sched")');
  await p.click('.tree a[title="kernel/sched/core.c"]');
  await p.waitForSelector('[data-path="kernel/sched/core.c"][data-range=L1] .selected');
  await p.fill('#query', 'include/linux/sched.h');
  await p.waitForSelector('#results:not([aria-busy])');
  assert.match(await p.getAttribute('#results a', 'href'), /include\/linux\/sched\.h:L1$/);
  // The brand leads back to the start, and so does the link of an unavailable selection.
  await p.click('.brand');
  await p.waitForSelector(`[data-hash="${readme}"] .selected`);
  await p.evaluate(() => { location.hash = '#/linux/nothing'; });
  assert.equal(await p.textContent('.error a'), 'Open the start page');
  await p.click('.error a');
  await p.waitForSelector(`[data-hash="${readme}"] .selected`);
});

test('range anchor, browser history, bookmarks and a fresh context', async t => {
  const p = await launch(t, 1440);
  const click = (n, shift = false) => p.click(`.num[href$=L${n}]`, {modifiers:shift ? ['Shift'] : []});
  const range = r => p.waitForSelector(`[data-range="${r}"]`);
  await click(6788);
  await range('L6788');
  await click(6775, true);
  await range('L6775-L6788');
  await click(6770, true);
  await range('L6770-L6788');
  await p.goBack();
  await range('L6775-L6788');
  await p.goForward();
  await range('L6770-L6788');
  await click(7577, true);
  await range("L6788-L7577");
  await p.goBack();
  await range("L6770-L6788");
  await p.click('#save');
  await p.reload();
  await range('L6770-L6788');
  assert.equal(await p.getAttribute('#save','aria-pressed'), 'true');
  const session = await p.context().newCDPSession(p);
  const {targetInfo} = await session.send('Target.getTargetInfo');
  await session.send('Browser.setPermission', {
    permission:{name:'clipboard-write',allowWithoutGesture:false}, setting:'denied', origin,
    browserContextId:targetInfo.browserContextId,
  });
  await p.click('#copy');
  await p.waitForSelector('#fallback[open]');
  const url = await p.inputValue('#fallback input');
  assert.equal(url, origin + '/' + new URL(p.url()).hash);
  const other = await p.context().browser().newPage();
  await other.goto(url);
  await other.waitForSelector('.selected');
  assert.equal(await other.locator('.selected').count(), 19);
  assert.ok((await other.locator('.selected').first().boundingBox()).y < 600);
  assert.equal(await other.getAttribute('#save','aria-pressed'), 'false');
});

test('a tab reaches the next multiple of 8 columns, and 80 columns fit beside the panels', async t => {
  // Documentation/process/coding-style.rst: tabs are 8 characters, and lines keep to 80 columns.
  const p = await launch(t, 1440);
  const columns = await p.locator('#code').evaluate(el => {
    const code = el.querySelector('.line code');
    const probe = code.cloneNode(false);
    code.after(probe);
    const width = text => {
      const span = probe.appendChild(document.createElement('span'));
      span.textContent = text;
      const {width} = span.getBoundingClientRect();
      span.remove();
      return width;
    };
    const one = width('0'.repeat(80)) / 80;
    const tabs = ['\t', 'abc\t', '\t\t', 'abcdefgh\t'].map(text => width(text) / one);
    const {paddingLeft, paddingRight} = getComputedStyle(probe);
    const room = (el.clientWidth - code.getBoundingClientRect().left + el.getBoundingClientRect().left
      - parseFloat(paddingLeft) - parseFloat(paddingRight)) / one;
    probe.remove();
    return {tabs, room};
  });
  assert.deepEqual(columns.tabs.map(n => +n.toFixed(2)), [8, 8, 16, 16]);
  assert.ok(columns.room >= 80, `${columns.room} columns`);
});

test('mobile panels and keyboard navigation survive unavailable storage', async t => {
  const p = await launch(t, 390, ['--disable-local-storage']);
  await p.context().setOffline(true);
  await p.click('#save');
  await p.waitForSelector('#toast:text("storage unavailable")');
  await p.click('#info');
  await p.waitForSelector('article a[href^="https://lore.kernel.org/"]');
  await p.click('.ref[href$=L7577]');
  await p.waitForSelector('[data-range=L7577]');
  await p.click('#files');
  await p.selectOption('#version','v6.6');
  await p.waitForSelector('[data-range=L9021]');
  await p.keyboard.press('/');
  await p.keyboard.type('TASK_STRUCT');
  await p.keyboard.press('ArrowDown');
  await p.keyboard.press('ArrowUp');
  await p.keyboard.press('Enter');
  await p.waitForSelector('[data-range=L743]');
  await p.click('#wrap');
  assert.ok(await p.locator('#code').evaluate(el => el.scrollWidth <= el.clientWidth));
});

test('full release: directory, paths, link targets, binary, empty and last lines', async t => {
  const p = await launch(t, 1280);
  const jump = async n => {
    await p.fill('#jump input',String(n));
    await p.press('#jump input','Enter');
    await p.waitForSelector(`[data-range=L${n}]`);
  };
  const search = async path => {
    await p.fill('#query',path);
    await p.press('#query','Enter');
    await p.waitForSelector(`[data-path="${path}"] .selected`);
  };
  await p.fill("#query", "sched");
  assert.ok(await p.isVisible('#results [role=status]:text("Searching file paths")'));
  await p.waitForSelector('#results:not([aria-busy])');
  assert.equal(await p.locator("#results a[href*='kernel/sched/rt.c:']").count(),1);
  assert.equal(await p.locator("#results a[href*='include/linux/sched.h:']").count(),1);
  await p.keyboard.press("Escape");
  await jump(10598);
  assert.match(await p.textContent('.selected code'),/CONFIG_SCHED_CLASS_EXT/);
  // The lines before those on the page are added when their link comes near the view,
  // and the view stays on the lines it showed.
  await p.waitForSelector('.lines[data-complete]');
  assert.equal(await p.getAttribute('.page', 'data-more'), 'u8550');
  assert.equal(await p.locator('.num[href$=":L8550"]').count(), 0);
  const top = () => p.locator('.num[href$=":L8551"]').evaluate(el => el.getBoundingClientRect().top);
  await p.locator('#code').evaluate(el => { el.scrollTop = 600; });
  const before = await top();
  await p.waitForSelector('.page[data-more=u6502]');
  assert.equal(await p.locator('.line').count(), 4096);
  assert.equal(await top(), before);
  assert.match(await p.textContent('.selected code'),/CONFIG_SCHED_CLASS_EXT/);
  // A path from the search opens the file at its first line.
  await search('kernel/sched/fair.c');
  assert.equal(await p.getAttribute('#source', 'data-range'), 'L1');
  await jump(8879);
  await p.waitForSelector('.lines[data-complete]');
  await p.locator('#code').evaluate(el => { el.scrollTop = el.scrollHeight; });
  await p.waitForSelector('.page[data-more=d12463]');
  assert.equal(await p.locator('.line').count(), 4096);
  assert.equal(await p.getAttribute('#source', 'data-range'), 'L8879');
  // The end of the file has no link.
  await p.locator('#code').evaluate(el => { el.scrollTop = el.scrollHeight; });
  await p.waitForSelector('.num[href$=":L13683"]', {state:'attached'});
  assert.deepEqual(await p.locator('.page').evaluateAll(links => links.map(a => a.dataset.more)), ['u8366']);
  await p.click('[data-dir="Documentation/"]>summary');
  await p.click('[title="Documentation/Changes"]');
  await p.waitForSelector('[data-path="Documentation/Changes"] .selected');
  assert.equal(await p.textContent('.selected code'),'process/changes.rst');
  await search('include/uapi/linux/netfilter/xt_CONNMARK.h');
  await search('include/uapi/linux/netfilter/xt_connmark.h');
  await search('Documentation/images/logo.gif');
  assert.match(await p.textContent('.selected code'),/47 49 46 38/);
  await search('drivers/s390/crypto/zcrypt_cex2a.c');
  assert.equal(await p.textContent('.selected code'),'Empty file');
  await search('tools/testing/selftests/devices/probe/boards/Dell Inc.,XPS 13 9300.yaml');
  assert.match(p.url(),/Dell%20Inc\.%2CXPS%2013%209300.yaml:L1$/);
  await p.reload();
  await p.waitForSelector('.selected');
  assert.match(await p.textContent('.selected code'),/SPDX/);
  await search('drivers/gpu/drm/amd/include/asic_reg/dcn/dcn_3_2_0_sh_mask.h');
  await jump(222948);
  assert.equal(await p.textContent('.selected code'),'#endif');
  assert.ok(await p.locator('.line').count() <= 2048);
  await p.evaluate(() => location.hash = location.hash.replace('222948','222949'));
  await p.waitForSelector('.error');
  await p.click('.error a');
  await p.waitForSelector('[data-path=README][data-range=L1] .selected');
  await p.selectOption('#version','v6.6');
  await p.waitForSelector('[data-range=L6764]');
  await p.click('.num[href$=L9026]',{modifiers:['Shift']});
  await p.waitForSelector('#toast:text("same excerpt")');
});

test('local server serves whole chunks and explicit ranges', async () => {
  const url = origin + '/data/pack/0';
  for (const Range of ['bytes=9-1','bytes=0-999999999','bytes=1-2,4-5']) {
    assert.equal((await fetch(url,{headers:{Range}})).status,416);
  }
  const all = await fetch(url);
  assert.equal(all.status,200);
  assert.equal((await all.arrayBuffer()).byteLength,1024 * 1024);
  assert.equal((await fetch(origin + '/data/pack/999999')).status,404);
  assert.equal((await fetch(origin + '/data/build/blobs')).status,404);
  const res = await fetch(url,{headers:{Range:'bytes=0-99'}});
  assert.equal(res.status,206);
  assert.match(res.headers.get('Content-Range'),/^bytes 0-99\//);
  assert.equal((await res.arrayBuffer()).byteLength,100);
});

test('only source content waits for a file; the tree stays live across switches and retry', {timeout:30000}, async t => {
  const p = await launch(t, 1440);
  const tree = await p.locator('.tree').elementHandle();
  await p.locator('[title="kernel/sched/fair.c"]').scrollIntoViewIfNeeded();
  const top = await tree.evaluate(el => el.scrollTop);
  const pending = Promise.withResolvers();
  await p.route('**/data/pack/*', route => pending.resolve(route), {times:1});
  await p.click('[title="kernel/sched/fair.c"]');
  const request = await pending.promise;
  assert.ok(await tree.evaluate(el => el.isConnected), 'file switch removed the file tree');
  assert.equal(await tree.evaluate(el => el.scrollTop), top);
  assert.ok(await p.isVisible('#code [role=status]:text("Loading source")'));
  assert.ok(await p.isVisible('aside'));
  assert.equal(await p.getAttribute('.tree [aria-current=true]', 'title'), 'kernel/sched/fair.c');
  assert.ok(await p.isEnabled('#query'));
  assert.ok(await p.isEnabled('#bookmarks'));
  await p.click('#wrap');
  await p.click('[title="kernel/sched/idle.c"]');
  await p.waitForSelector('[data-path="kernel/sched/idle.c"] .selected');
  await request.continue();
  assert.ok(await tree.evaluate(el => el.isConnected));
  assert.equal(await p.getAttribute('#wrap', 'aria-pressed'), 'true');
  await p.context().setOffline(true);
  await p.click('[title="kernel/sched/fair.c"]');
  await p.waitForSelector('#code #retry');
  assert.ok(await tree.evaluate(el => el.isConnected));
  await p.context().setOffline(false);
  const retry = Promise.withResolvers();
  await p.route('**/data/pack/*', route => retry.resolve(route), {times:1});
  await p.click('#retry');
  const retried = await retry.promise;
  await p.click('[data-dir="Documentation/"]>summary');
  await p.waitForSelector('[title="Documentation/Changes"]');
  const scrolled = await tree.evaluate(el => el.scrollTop);
  await retried.continue();
  await p.waitForSelector('[data-path="kernel/sched/fair.c"] .selected');
  assert.ok(await tree.evaluate(el => el.isConnected));
  assert.ok(await p.isVisible('[title="Documentation/Changes"]'));
  assert.equal(await tree.evaluate(el => el.scrollTop), scrolled);
  assert.equal(await p.locator('#code [role=status], #retry').count(), 0);
});

test('a file shows the lines near the selection first and keeps them for later selections', async t => {
  const p = await launch(t, 1440);
  const complete = () => p.waitForSelector('.lines[data-complete]');
  await complete();
  assert.equal(await p.locator('.line').count(), 2048);
  assert.equal(await p.textContent('.line .num'), '6263');
  const kept = await p.locator('.line.selected').elementHandle();
  await p.click('.num[href$=L6788]');
  await p.waitForSelector('[data-range=L6788]');
  assert.deepEqual(await p.locator('.selected .num').allTextContents(), ['6788']);
  assert.ok(await kept.evaluate(el => el.isConnected), 'a selection on the same page redrew its lines');
  assert.equal(await p.textContent('#position'), 'kernel/sched/core.c:L6788');
  await p.click('.num[href$=L6775]', {modifiers:['Shift']});
  await p.waitForSelector('[data-range=L6775-L6788]');
  assert.equal(await p.locator('.selected').count(), 14);
  await p.click('.ref[href$=L7577]');
  await p.waitForSelector('[data-range=L7577]');
  assert.deepEqual(await p.locator('.selected .num').allTextContents(), ['7577']);
  await p.goBack();
  await p.waitForSelector('[data-range=L6775-L6788]');
  assert.equal(await p.locator('.selected').count(), 14);
  await p.click('[title="kernel/sched/fair.c"]');
  await p.waitForSelector('[data-path="kernel/sched/fair.c"] .selected');
  await complete();
  await p.goBack();
  await p.waitForSelector('[data-path="kernel/sched/core.c"][data-range=L6775-L6788]');
  await complete();
  assert.equal(await p.locator('.selected').count(), 14);
  assert.equal(await p.locator('.line').count(), 2048);
  assert.equal(await p.locator('.page').count(), 2);
  await p.setViewportSize({width:700, height:860});
  const left = (await p.locator('.selected .num').first().boundingBox()).x;
  await p.locator('#code').evaluate(el => { el.scrollLeft = 150; });
  await p.waitForSelector('#code.pan');
  assert.equal(await p.locator('#code').evaluate(el => el.scrollLeft), 150);
  assert.equal((await p.locator('.selected .num').first().boundingBox()).x, left);
  await p.locator('#code').evaluate(el => { el.scrollLeft = 0; });
  await p.waitForSelector('#code:not(.pan)');
});

test('tree keeps shared folders across versions and reveals a collapsed selection', async t => {
  const p = await launch(t, 1440);
  await p.click('[data-dir="mm/"]>summary');
  await p.waitForSelector('[title="mm/memory.c"]');
  await p.selectOption('#version', 'v6.6');
  await p.waitForSelector('[data-range=L6764] .selected');
  assert.ok(await p.isVisible('[title="mm/memory.c"]'));
  await p.click('#collapse');
  assert.equal(await p.isVisible('.tree [aria-current=true]'), false);
  await p.click('.num[href$=L6765]');
  await p.waitForSelector('[data-range=L6765] .selected');
  assert.ok(await p.isVisible('.tree [aria-current=true]'));
});

test('the selected lines name the commits that last changed them', async t => {
  const p = await launch(t, 1280);
  const beside = [];
  p.on('request', request => /\/v6\.12\/lines\.(z|pack)/.test(request.url()) && beside.push(request.url()));
  // schedule() opens at its first line, which one commit changed last.
  const first = '#changes article:first-of-type';
  await p.waitForSelector(`${first} a[href^="https://lore.kernel.org/all/"]`);
  assert.equal(await p.textContent('#changes .count'), '1');
  assert.match(await p.textContent(`${first} a`), /sched: Extract __schedule_loop\(\)/);
  assert.equal(await p.textContent(`${first} .meta a[href^="#/linux/"]`), '6775');
  // A wider selection names more commits, each with the lines it changed.
  await p.click('.num[href$=":L6800"]', {modifiers:['Shift']});
  await p.waitForFunction(() => Number(document.querySelector('#changes .count')?.textContent) > 1);
  const rows = await p.$$eval('#changes article', all => all.length);
  assert.equal(rows, Number(await p.textContent('#changes .count')));
  // A run of lines in the panel selects those lines.
  const run = await p.getAttribute(`${first} .meta a[href^="#/linux/"]`, 'href');
  await p.click(`${first} .meta a[href^="#/linux/"]`);
  await p.waitForFunction(hash => location.hash === hash, run);
  await p.waitForSelector('#changes article');
  // The sample of the older release has no line index, and no panel.
  await p.selectOption('#version', 'v6.6');
  await p.waitForSelector('#source[data-version="v6.6"]');
  await p.waitForSelector('#mails article');
  assert.equal(await p.isHidden('#changes'), true);
  // The release list names the line index of v6.12 in the pack of the data,
  // so the copy beside the page is not asked for.
  assert.deepEqual(beside, []);
});

test('a stable commit reads its line index from the pack and the older lines from its base', async t => {
  const browser = await chromium.launch({executablePath});
  const errors = [];
  t.after(async () => {
    await browser.close();
    assert.deepEqual(errors, []);
  });
  const p = await browser.newPage({viewport:{width:1280, height:860}});
  p.setDefaultTimeout(5000);
  p.on('pageerror', error => errors.push(error.message));
  // A commit of a stable series that shares the files of v6.12. Its line
  // index holds one file: the commit changed the first ten lines of
  // kernel/sched/core.c, and the other lines are those of v6.12. The index
  // lies in a chunk of its own after the pack: the shard, then the root.
  const rev = 'adc218676eef25575469234709c2d87185ca223a';
  const [stable, change] = ['3', '4'].map(digit => digit.repeat(40));
  const text = `C ${change}\nF 10598 0*10,-11*10588 kernel/sched/core.c\n`;
  const shard = deflateSync(text);
  const root = deflateSync(`kex-lines 1\ncommit ${stable}\nbase ${rev}\nfiles 1\nlines 10598\nS ${shard.length} ${text.length} kernel/sched/core.c\n`);
  const chunk = Buffer.concat([shard, root]);
  const number = 5000;
  const asked = [];
  await p.route('**/data/releases', async route => {
    const list = await (await route.fetch()).text();
    const [head, row] = list.split('\n');
    const size = Number(head.split(' ')[2]);
    const fields = row.split('\t').filter(field => !/^(history|lines):/.test(field));
    fields.splice(0, 2, 'linux-6.12.y', stable);
    fields.push(`lines:${number * size + shard.length} ${root.length} ${inflateSync(root).length}`);
    await route.fulfill({body:[head, row, fields.join('\t'), ''].join('\n')});
  });
  await p.route(`**/data/pack/${number}`, async route => {
    const [, start, end] = /^bytes=(\d+)-(\d+)$/.exec(route.request().headers().range).map(Number);
    asked.push(`${start}-${end}`);
    await route.fulfill({status:206, body:chunk.subarray(start, end + 1),
      headers:{'Content-Range':`bytes ${start}-${end}/${chunk.length}`}});
  });
  await p.goto(origin + `/?tracking=discard#/linux/${stable}/kernel/sched/core.c:L6775`);
  await p.waitForSelector(`[data-hash="#/linux/${stable}/kernel/sched/core.c:L6775"] .selected`);
  // Line 6775 is older than the stable index: the index of v6.12 names its commit.
  await p.waitForSelector('#changes article a[title="View commit de1474b46d889ee0367f6e71d9adfeb0711e4a8d"]');
  assert.equal(await p.textContent('#changes .count'), '1');
  assert.equal(await p.textContent('#changes article .meta a[href^="#/linux/"]'), '6775');
  assert.equal(await p.locator('#changes .status').count(), 0);
  // The root and the shard were each read once, by their byte ranges.
  assert.deepEqual(asked, [`${shard.length}-${chunk.length - 1}`, `0-${shard.length - 1}`]);
  // Lines on both sides of the change: the stable commit and the commits of v6.12.
  await p.goto(origin + `/?tracking=discard#/linux/${stable}/kernel/sched/core.c:L9-L12`);
  await p.waitForSelector(`#changes article a[title="View commit ${change}"]`);
  assert.equal(await p.textContent(`#changes article:has(a[title="View commit ${change}"]) .meta a`), '9–10');
  const labels = await p.$$eval('#changes article .meta a', all => all.map(a => a.textContent));
  const covered = labels.flatMap(label => {
    const [first, last = first] = label.split('–').map(Number);
    return Array.from({length:last - first + 1}, (_, i) => first + i);
  });
  assert.deepEqual(covered.sort((a, b) => a - b), [9, 10, 11, 12]);
  assert.equal(await p.locator('#changes .status').count(), 0);
  // A file the stable index leaves out is the file of v6.12, which the sample index of v6.12 does not hold either.
  await p.click('[title="kernel/sched/fair.c"]');
  await p.waitForSelector('[data-path="kernel/sched/fair.c"] .selected');
  await p.waitForSelector('#mails');
  assert.equal(await p.isHidden('#changes'), true);
});

// The middle of the first occurrence of `word` as a whole name on line `n`.
const middle = (p, n, word) => p.locator(`.line:has(.num[href$=":L${n}"]) code`).evaluate((code, word) => {
  const texts = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
  for (let node; (node = texts.nextNode());) {
    const found = new RegExp(`\\b${word}\\b`).exec(node.data);
    if (!found) continue;
    const range = document.createRange();
    range.setStart(node, found.index);
    range.setEnd(node, found.index + word.length);
    const box = range.getBoundingClientRect();
    return [box.x + box.width / 2, box.y + box.height / 2];
  }
}, word);

test('a name in the code or the search box leads to its definitions from the index', async t => {
  const p = await launch(t, 1440);
  const at = (n, word) => middle(p, n, word);
  // Two candidates under opposite conditions: the reader chooses.
  const [x, y] = await at(6780, 'lockdep_assert');
  await p.mouse.move(x, y);
  await p.waitForSelector('main.pointing');
  await p.mouse.click(x, y);
  await p.waitForSelector('#choices:not([hidden]) a');
  assert.equal(await p.textContent('#choices h3'), '2 definitions of lockdep_assert');
  assert.deepEqual(await p.locator('#choices small').allTextContents(),
    ['macro · if defined(CONFIG_LOCKDEP)', 'macro · if !defined(CONFIG_LOCKDEP)']);
  const box = await p.locator('#choices').boundingBox();
  assert.ok(box.y > y && box.x + box.width <= 1440 && box.y + box.height <= 860);
  await p.keyboard.press('Escape');
  await p.waitForSelector('#choices', {state:'hidden'});
  await p.mouse.click(x, y);
  await p.click('#choices a >> nth=1');
  await p.waitForSelector('[data-path="include/linux/lockdep.h"][data-range=L389] .selected');
  assert.ok(await p.isHidden('#choices'));
  // The Context panel keeps the other candidate within reach.
  assert.equal(await p.getAttribute('#candidates a >> nth=1', 'aria-current'), 'true');
  await p.click('#candidates a >> nth=0');
  await p.waitForSelector('[data-range=L278] .selected');
  assert.equal(await p.getAttribute('#candidates a >> nth=0', 'aria-current'), 'true');
  await p.goBack();
  await p.goBack();
  await p.waitForSelector('[data-path="kernel/sched/core.c"][data-range=L6775] .selected');
  assert.equal(await p.locator('#candidates').count(), 0);
  // A name without a definition, a keyword and a click past the end of a line.
  await p.mouse.click(...await at(6780, 'tsk'));
  const end = await p.locator('.line:has(.num[href$=":L6780"]) code').boundingBox();
  await p.mouse.click(end.x + end.width + 200, end.y + 5);
  await p.mouse.click(...await at(6783, 'if'));
  assert.ok(await p.isHidden('#choices'));
  assert.match(p.url(), /core\.c:L6775$/);
  // One unconditional candidate in generic kernel code, beside copies under tools/: open it.
  await p.evaluate(() => { location.hash = location.hash.replace('kernel/sched/core.c:L6775', 'fs/open.c:L1438'); });
  await p.waitForSelector('[data-path="fs/open.c"] .selected code');
  await p.mouse.click(...await at(1438, 'AT_FDCWD'));
  await p.waitForSelector('[data-path="include/uapi/linux/fcntl.h"][data-range=L93] .selected');
  assert.match(await p.textContent('.selected code'), /#define AT_FDCWD/);
  assert.equal(await p.textContent('#candidates summary'), '4 definitions of AT_FDCWD');
  // The search box lists the candidates first.
  await p.fill('#query', 'MAX_NUMNODES');
  await p.waitForSelector('#results h3:text("2 definitions of MAX_NUMNODES")');
  assert.ok(await p.locator('#results a').first().evaluate(a => a.classList.contains('chosen')));
  await p.press('#query', 'Enter');
  await p.waitForSelector('[data-path="include/linux/numa.h"][data-range=L13] .selected');
  // The start of a name is enough: the names that begin with it come with their definitions.
  await p.fill('#query', 'vm_area_struc');
  await p.waitForSelector('#results h3:text("Names that start with vm_area_struc")');
  const named = await p.locator('#results h3:text("Names that start with") ~ a span').allTextContents();
  assert.match(named[0], /^vm_area_structinclude\/linux\/mm_types\.h:\d+ · struct/);
  assert.ok(await p.locator('#results a').first().evaluate(a => a.classList.contains('chosen')));
  // The whole name lists its own definitions first, then the longer names.
  await p.fill('#query', 'schedule');
  await p.waitForSelector('#results h3:text("Names that start with schedule")');
  assert.match(await p.textContent('#results h3 >> nth=0'), /definitions? of schedule$/);
  const longer = await p.locator('#results h3:text("Names that start with") ~ a .badge + span').evaluateAll(all => all.map(span => span.firstChild.data));
  // Eight names at most, those that the most files mention first; the matches of the samples follow them.
  assert.deepEqual(longer.slice(0, 8), ['schedule_work', 'schedule_delayed_work', 'schedule_timeout', 'schedule_timeout_uninterruptible',
    'schedule_timeout_interruptible', 'scheduler_ipi', 'schedule_tail', 'schedule_hrtimeout']);
  // The rows of the list start at its left edge.
  const edges = await p.locator('#results a').evaluateAll(all => all.map(a => Math.round(a.firstElementChild.getBoundingClientRect().x - a.getBoundingClientRect().x)));
  assert.equal(new Set(edges).size, 1, edges.join());
  await p.fill('#query', 'vm_area_struc');
  await p.waitForSelector('#results h3:text("Names that start with vm_area_struc")');
  await p.press('#query', 'Enter');
  await p.waitForSelector('[data-path="include/linux/mm_types.h"] .selected');
  assert.match(await p.textContent('.selected code'), /struct vm_area_struct \{/);
});

test('the start of a frequent kernel name lists that name among the first', async t => {
  const p = await launch(t, 1440);
  // What is typed, the name that leads the list, and names that are in it as well.
  const frequent = [
    ['vm_area', 'vm_area_struct', 'vm_area_alloc', 'vm_area_free'],
    ['vm_', 'vm_area_struct', 'vm_fault', 'vm_operations_struct'],
    ['task_', 'task_struct', 'task_pid_nr'],
    ['sk_b', 'sk_buff', 'sk_buff_head'],
    ['net_dev', 'net_device', 'net_device_ops'],
    ['file_op', 'file_operations'],
    ['inode_', 'inode_operations', 'inode_lock', 'inode_unlock'],
    ['pt_r', 'pt_regs'],
    ['list_for', 'list_for_each_entry', 'list_for_each_entry_safe'],
    ['kmal', 'kmalloc', 'kmalloc_array'],
    ['kfr', 'kfree', 'kfree_skb'],
    ['mutex_l', 'mutex_lock', 'mutex_lock_interruptible'],
    ['spin_lock_', 'spin_lock_irqsave', 'spin_lock_init', 'spin_lock_bh', 'spin_lock_irq'],
    ['rcu_read', 'rcu_read_unlock', 'rcu_read_lock'],
    ['copy_from', 'copy_from_user'],
    ['copy_to', 'copy_to_user'],
    ['EXPORT_SYM', 'EXPORT_SYMBOL_GPL', 'EXPORT_SYMBOL'],
    ['module_i', 'module_init'],
    ['container', 'container_of'],
    ['sched', 'schedule_work', 'schedule', 'schedule_timeout'],
    // Two letters reach thousands of names, and still the frequent ones lead.
    ['sc', 'scatterlist', 'schedule'],
  ];
  for (const [typed, first, ...others] of frequent) {
    await p.fill('#query', typed);
    await p.waitForSelector(`#results h3:text-is("Names that start with ${typed}")`);
    const names = await p.locator('#results h3:text("Names that start with") ~ a .badge + span').evaluateAll(all => all.slice(0, 8).map(span => span.firstChild.data));
    assert.equal(names[0], first, `${typed}: ${names}`);
    for (const name of others) assert.ok(names.includes(name), `${typed} lacks ${name}: ${names}`);
    assert.ok(names.every(name => name.startsWith(typed) && name !== typed), `${typed}: ${names}`);
  }
  // Enter opens the definition of the first name.
  await p.fill('#query', 'vm_area');
  await p.waitForSelector('#results .chosen:has-text("vm_area_struct")');
  await p.press('#query', 'Enter');
  await p.waitForSelector('[data-path="include/linux/mm_types.h"] .selected');
  assert.match(await p.textContent('.selected code'), /struct vm_area_struct \{/);
});

test('a word is offered as a link only where it names a definition of the index', async t => {
  const p = await launch(t, 1440);
  const sha = (await p.getAttribute('#source', 'data-hash')).split('/')[2];
  // Whether the word under the pointer is offered, once any lookup of it has answered.
  const offered = async (n, word) => {
    const lookup = p.waitForResponse(() => true, {timeout:300}).catch(() => {});
    const [x, y] = await middle(p, n, word);
    await p.mouse.move(x + 1, y);
    await p.mouse.move(x, y);
    await lookup;
    await p.waitForFunction(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true)))));
    return p.evaluate(() => document.querySelector('main').classList.contains('pointing'));
  };
  const open = async (path, n) => {
    await p.evaluate(hash => { location.hash = hash; }, `#/linux/${sha}/${path}:L${n}`);
    await p.waitForSelector(`[data-path="${path}"][data-range=L${n}] .selected code`);
  };
  // A comment of a C file: its words are not names, but a function in the code beside it is.
  await open('kernel/sched/core.c', 6746);
  assert.equal(await offered(6746, 'sleep'), false);
  assert.equal(await offered(6749, 'blk_flush_plug'), true);
  // A local variable has no definition in the index: it is no link either.
  assert.equal(await offered(6749, 'tsk'), false);
  // A member is not defined either, but the lines that use it can be listed.
  assert.equal(await offered(6749, 'plug'), true);
  // A document: a word, a name written as a call, a struct, and a name the index lacks.
  await open('Documentation/scheduler/completion.rst', 27);
  assert.equal(await offered(27, 'flag'), false);
  assert.equal(await offered(27, 'completion'), true);
  assert.equal(await offered(39, 'variants'), false);
  assert.equal(await offered(11, 'pthread_barrier'), false);
  await p.mouse.click(...await middle(p, 11, 'pthread_barrier'));
  await p.mouse.click(...await middle(p, 39, 'variants'));
  assert.equal(await offered(39, 'wait_for_completion'), true);
  assert.equal(await p.textContent('#toast'), '');
  assert.equal(await p.locator('#uses').count(), 0);
  await p.mouse.click(...await middle(p, 39, 'wait_for_completion'));
  await p.waitForSelector('#uses[data-name=wait_for_completion]');
  await p.waitForSelector('[data-path="kernel/sched/completion.c"] .selected');
  assert.match(await p.textContent('.selected code'), /wait_for_completion\(struct completion/);
});

test('a path that a file writes leads to the file or the directory it names', async t => {
  const p = await launch(t, 1440);
  const sha = (await p.getAttribute('#source', 'data-hash')).split('/')[2];
  const open = async (path, n) => {
    await p.evaluate(hash => { location.hash = hash; }, `#/linux/${sha}/${path}:L${n}`);
    await p.waitForSelector(`[data-path="${path}"][data-range=L${n}] .selected code`);
  };
  // Points at `word` on line `n`, and gives the text that is underlined once the lookup of
  // it has answered.
  const point = async (n, word) => {
    const lookup = p.waitForResponse(() => true, {timeout:300}).catch(() => {});
    const [x, y] = await middle(p, n, word);
    await p.mouse.move(x + 1, y);
    await p.mouse.move(x, y);
    await lookup;
    await p.waitForFunction(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true)))));
    return [x, y, await p.evaluate(() => [...CSS.highlights.get('name') ?? []].join())];
  };
  const follow = async (n, word, path, to) => {
    const [x, y] = await point(n, word);
    // The headers of every architecture take several requests.
    await p.waitForFunction(path => [...CSS.highlights.get('name') ?? []].join() === path, path);
    await p.mouse.click(x, y);
    if (to) await p.waitForSelector(`[data-path="${to}"] .selected`);
  };
  // The path in the comment at the top of a file, with its full stop left out.
  await open('kernel/sched/core.c', 3);
  await follow(3, 'core', 'kernel/sched/core.c', 'kernel/sched/core.c');
  // A header of the kernel, one beside the file, and one that is reached through `..`.
  await follow(10, 'highmem', 'linux/highmem.h', 'include/linux/highmem.h');
  assert.match(p.url(), /include\/linux\/highmem\.h:L1$/);
  await open('kernel/sched/core.c', 88);
  await follow(88, 'sched', 'sched.h', 'kernel/sched/sched.h');
  await open('kernel/sched/core.c', 97);
  await follow(97, 'io_uring', '../../io_uring/io-wq.h', 'io_uring/io-wq.h');
  // <asm/…> in a file of no architecture: the reader chooses the architecture.
  await open('kernel/sched/core.c', 79);
  await follow(79, 'switch_to', 'asm/switch_to.h');
  await p.waitForSelector('#choices:not([hidden]) a');
  assert.match(await p.textContent('#choices h3'), /^\d+ files for asm\/switch_to\.h$/);
  await p.click('#choices a:has-text("arch/x86/include/asm/switch_to.h")');
  await p.waitForSelector('[data-path="arch/x86/include/asm/switch_to.h"] .selected');
  // In a file of an architecture it is the header of that architecture.
  await open('arch/x86/kernel/setup.c', 50);
  await follow(50, 'realmode', 'asm/realmode.h', 'arch/x86/include/asm/realmode.h');
  // A document and a build file name paths from the root of the tree.
  await open('Documentation/scheduler/sched-design-CFS.rst', 16);
  await follow(16, 'scheduler', 'Documentation/scheduler/sched-eevdf.rst', 'Documentation/scheduler/sched-eevdf.rst');
  await open('Makefile', 354);
  await follow(354, 'scripts', 'scripts/Kbuild.include', 'scripts/Kbuild.include');
  // A path that the tree does not have, a path of the running system and words with a
  // slash are no links.
  await open('Documentation/scheduler/sched-design-CFS.rst', 101);
  for (const [n, word] of [[101, 'debug'], [119, 'reworked'], [143, 'rt']]) {
    assert.equal((await point(n, word))[2], '');
  }
  // A directory is shown in the tree.
  await open('MAINTAINERS', 103);
  await follow(103, '6lowpan', 'net/6lowpan/');
  await p.waitForSelector('details[data-dir="net/6lowpan/"] > summary:focus');
  assert.match(p.url(), /MAINTAINERS:L103$/);
  assert.equal(await p.textContent('#toast'), '');
});

test('a click on a name counts its references, and the list leads to each line', async t => {
  const p = await launch(t, 1440);
  const [x, y] = await p.locator('.line:has(.num[href$=":L6780"]) code').evaluate(code => {
    const texts = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
    for (let node; (node = texts.nextNode());) {
      const at = node.data.indexOf('sched_rt_mutex');
      if (at < 0) continue;
      const range = document.createRange();
      range.setStart(node, at);
      range.setEnd(node, at + 5);
      const box = range.getBoundingClientRect();
      return [box.x + box.width / 2, box.y + box.height / 2];
    }
  });
  // The count needs no file; the lines are read when they are asked for.
  await p.mouse.click(x, y);
  await p.waitForSelector('#uses summary:has-text("References to sched_rt_mutex 5")');
  assert.equal(await p.textContent('#uses .status'), 'In 2 files, in path order.');
  assert.equal(await p.locator('#uses .ref').count(), 0);
  await p.click('#more-uses');
  await p.waitForSelector('#uses .ref');
  const places = await p.locator('#uses .ref small').allTextContents();
  assert.deepEqual(places, ['include/linux/sched.h:961', 'kernel/sched/core.c:6780', 'kernel/sched/core.c:7059', 'kernel/sched/core.c:7065', 'kernel/sched/core.c:7072']);
  assert.equal(await p.textContent('#uses .ref code'), 'unsigned sched_rt_mutex:1;');
  assert.equal(await p.locator('#more-uses').count(), 0);
  // The list stays while the reader walks it, and marks the line that is shown.
  await p.click('#uses .ref[href$="core.c:L7065"]');
  await p.waitForSelector('[data-range=L7065] .selected');
  assert.equal(await p.textContent('#uses .ref[aria-current=true] small'), 'kernel/sched/core.c:7065');
  await p.click('#uses .ref[href$="sched.h:L961"]');
  await p.waitForSelector('[data-path="include/linux/sched.h"][data-range=L961] .selected');
  assert.equal(await p.locator('#uses .ref').count(), 5);
});

test('the Maintainers section reads MAINTAINERS when it is opened and follows the file', async t => {
  const p = await launch(t, 1440);
  // Closed until the reader asks: the file is not fetched for every visitor.
  assert.equal(await p.locator('#maintainers[open]').count(), 0);
  await p.click('#maintainers summary');
  await p.waitForSelector('#maintainers article');
  const sections = await p.locator('#maintainers article > a:first-child').allTextContents();
  assert.deepEqual(sections, ['SCHEDULER', 'THE REST']);
  assert.equal(await p.textContent('#maintainers .count'), '2');
  const people = await p.locator('#maintainers article').first().locator('.meta').allTextContents();
  assert.ok(people.includes('maintainer: Ingo Molnar <mingo@redhat.com>'));
  assert.ok(people.includes('list: linux-kernel@vger.kernel.org'));
  assert.equal(await p.getAttribute('#maintainers a.meta:has-text("list: linux-kernel")', 'href'), 'https://lore.kernel.org/linux-kernel/');
  // The section stays open for the next file, without another fetch of MAINTAINERS.
  await p.goto(origin + '/?tracking=discard#/linux/adc218676eef25575469234709c2d87185ca223a/fs/open.c:L1438');
  await p.reload();
  await p.waitForSelector('[data-path="fs/open.c"] .selected');
  await p.click('#maintainers summary');
  await p.waitForSelector('#maintainers article');
  await p.click('.tree a[title="README"]');
  await p.waitForSelector('[data-path=README] .selected');
  await p.waitForSelector('#maintainers[open] article');
  assert.deepEqual(await p.locator('#maintainers article > a:first-child').allTextContents(), ['THE REST']);
  // The evidence leads to the line of MAINTAINERS that matched.
  const evidence = await p.getAttribute('#maintainers article > a:first-child', 'href');
  assert.match(evidence, /\/MAINTAINERS:L\d+$/);
  await p.click('#maintainers article > a:first-child');
  await p.waitForSelector('[data-path=MAINTAINERS] .selected');
  assert.match(await p.textContent('.selected code'), /^F:\s+\*/);
  // Closing it stops the lookups.
  await p.click('#maintainers summary');
  await p.click('.tree a[title="README"]');
  await p.waitForSelector('[data-path=README] .selected');
  assert.equal(await p.locator('#maintainers[open]').count(), 0);
});

test('a commit of the Mailing list opens the thread of its mail and the other versions', async t => {
  const p = await launch(t, 1440);
  const open = id => `#mails [data-thread="${id}"]`;
  const thread = '#mails .thread';
  const subjects = id => p.locator(`${thread}[data-id="${id}"] a`).evaluateAll(all => all.map(a => a.textContent.split(' · ').pop()));
  // A patch that was posted twice: the commit links the second posting.
  const second = '20240809092240.6921-1-kprateek.nayak@amd.com';
  // The link to a mail names the sender, the date and the subject of the mail itself,
  // and the line of the commit names the author of the commit.
  const linked = `#mails article a.meta[href="https://lore.kernel.org/all/${second}/"]`;
  // A link is filled when it is on the screen, without a click or a pointer.
  await p.locator(linked).scrollIntoViewIfNeeded();
  await p.waitForSelector(`${linked}:has-text("From:")`);
  assert.equal(await p.textContent(linked), 'From: Sample Sender <sender@example.org> · 2024-08-09 · [PATCH v2] sched/core: Introduce SM_IDLE and an idle re-entry fast-path in __schedule()');
  assert.match(await p.textContent(`#mails article:has(${linked.slice(15)}) a.meta:has-text("Commit:")`), /^Commit: .+ · \d{4}-\d\d-\d\d$/);
  await p.click(open(second));
  await p.waitForSelector(`${thread}[data-id="${second}"] a`);
  assert.deepEqual((await subjects(second)).map(s => s.slice(0, 14)), ['[PATCH v2] sch', 'Re: [PATCH v2]']);
  assert.equal(await p.getAttribute(`${thread} a >> nth=0`, 'href'), `https://lore.kernel.org/all/${second}/`);
  assert.equal(await p.textContent(`${thread} .versions b`), 'v2');
  // The earlier posting is one click away, under the same commit.
  await p.click(`${thread} .versions button`);
  await p.waitForSelector(`${thread}[data-id="sample-v1@example.org"] a`);
  assert.deepEqual((await subjects('sample-v1@example.org')).map(s => s.slice(0, 15)), ['[RFC PATCH] sch', 'Re: [RFC PATCH]']);
  assert.equal(await p.textContent(`${thread} .versions b`), 'v1');
  assert.equal(await p.locator(thread).count(), 1);
  // A mail inside a series: the cover letter leads, the linked mail is marked.
  const patch = '20230908162254.999499-4-bigeasy@linutronix.de';
  await p.click(open(patch));
  await p.waitForSelector(`${thread}[data-id="${patch}"] a`);
  assert.deepEqual((await subjects(patch)).map(s => s.slice(0, 15)), ['[PATCH v3 0/7] ', '[PATCH v3 4/7] ', 'Re: [PATCH v3 4']);
  assert.match(await p.textContent(`${thread}[data-id="${patch}"] a[aria-current=true]`), /Extract __schedule_loop/);
  assert.equal(await p.locator(`${thread}[data-id="${patch}"] .versions`).count(), 0);
  // The same button closes it; the other commit keeps its own thread.
  await p.click(open(patch));
  assert.equal(await p.locator(`${thread}[data-id="${patch}"]`).count(), 0);
  assert.equal(await p.locator(thread).count(), 1);

  // A Message-ID in the search box opens its thread, even when no commit links the mail.
  await p.fill('#query', '<sample-v1@example.org>');
  await p.waitForSelector('#results .thread a');
  assert.deepEqual(await p.locator('#results .thread a').evaluateAll(all => all.map(a => a.textContent.split(' · ').pop().slice(0, 15))),
    ['[RFC PATCH] sch', 'Re: [RFC PATCH]']);
  // The other version of the series is looked up in the same box.
  await p.click('#results .versions button');
  await p.waitForSelector(`#results .thread a[href="https://lore.kernel.org/all/${second}/"]`);
  assert.equal(await p.inputValue('#query'), second);
  assert.equal(await p.locator('#results .thread').count(), 1);
  // Text that is no Message-ID, or a mail that the index lacks, adds nothing.
  await p.fill('#query', 'unknown-mail@example.org');
  await p.waitForFunction(() => !document.querySelector('#results .thread'));
  await p.waitForTimeout(400);
  assert.equal(await p.locator('#results .thread').count(), 0);
  await p.keyboard.press('Escape');

  // A release list that names no mail index offers no thread.
  const bare = await p.context().browser().newPage({viewport:{width:1440, height:860}});
  await bare.route('**/data/releases', async route => {
    const list = await (await route.fetch()).text();
    await route.fulfill({body:list.replace(/\tmail:[^\t\n]*/g, '')});
  });
  await bare.goto(origin + '/?tracking=discard' + start);
  await bare.waitForSelector('#mails article .thread-open', {state:'attached'});
  assert.equal(await bare.textContent('#mails article a[data-mail]'), 'Mail');
  assert.equal(await bare.locator('#mails .thread-open').first().isVisible(), false);
});

test('the page reads the data from the site that it names, on another origin', async t => {
  const browser = await chromium.launch({executablePath});
  const errors = [];
  t.after(async () => {
    await browser.close();
    assert.deepEqual(errors, []);
  });
  const p = await browser.newPage({viewport:{width:1440, height:860}});
  p.setDefaultTimeout(5000);
  p.on('pageerror', error => errors.push(error.message));
  // The same server under another host name is another origin. It answers like the data
  // site: any origin may read it, and the range of an answer is visible to the page.
  const site = origin.replace('127.0.0.1', 'localhost') + '/data/';
  const asked = [];
  await p.route(site + '**', async route => {
    asked.push(route.request().url().slice(site.length).split('/')[0]);
    const response = await route.fetch();
    await route.fulfill({response, headers:{...response.headers(),
      'access-control-allow-origin':'*', 'access-control-expose-headers':'Content-Length, Content-Range'}});
  });
  // Nothing is read from the data beside the page.
  await p.route(origin + '/data/**', route => route.abort());
  await p.route(origin + '/?tracking=discard', async route => {
    const response = await route.fetch();
    await route.fulfill({response, body:(await response.text()).replace('<html ', `<html data-site="${site}" `)});
  });
  await p.goto(origin + '/?tracking=discard' + start);
  await p.waitForSelector('[data-range=L6775] .selected');
  await p.click('[title="kernel/sched/fair.c"]');
  await p.waitForSelector('[data-path="kernel/sched/fair.c"] .selected');
  assert.deepEqual([...new Set(asked)].sort(), ['pack', 'releases']);
});

test('every commit of the release list opens from the version menu and by its permalink', async t => {
  const browser = await chromium.launch({executablePath});
  const errors = [];
  t.after(async () => {
    await browser.close();
    assert.deepEqual(errors, []);
  });
  const p = await browser.newPage({viewport:{width:1440, height:860}});
  p.setDefaultTimeout(5000);
  p.on('pageerror', error => errors.push(error.message));
  // Two more commits that share the files of v6.12: the latest of a series
  // `master`, and an older commit of the same series.
  const [latest, older] = ['1', '2'].map(digit => digit.repeat(40));
  await p.route('**/data/releases', async route => {
    const list = await (await route.fetch()).text();
    const [head, row] = list.split('\n');
    const copy = commit => row.replace(/^[^\t]+\t[^\t]+/, 'master\t' + commit);
    // The older commit keeps its source alone, as retention leaves it.
    const bare = copy(older).split('\t').slice(0, 3).join('\t');
    await route.fulfill({body:[head, row, copy(latest), bare, ''].join('\n')});
  });
  // Without a selection the page opens the README of the newest series, which is the
  // branch: the menu lists it first, then the releases, then the sample excerpts.
  await p.goto(origin + '/?tracking=discard');
  await p.waitForSelector(`[data-hash="#/linux/${latest}/README:L1"] .selected`);
  const options = () => p.locator('#version option').allTextContents();
  assert.deepEqual(await options(), ['master', 'v6.12', 'v6.6']);
  // The switch keeps the file and the lines when the other commit has them.
  await p.selectOption('#version', 'v6.12');
  await p.waitForSelector('[data-version="v6.12"][data-path=README] .selected');
  await p.goto(origin + '/?tracking=discard' + start);
  await p.waitForSelector('[data-range=L6775] .selected');
  await p.selectOption('#version', 'master');
  await p.waitForSelector(`[data-hash="#/linux/${latest}/kernel/sched/core.c:L6775"] .selected`);
  assert.equal(await p.textContent('#release'), 'master · ' + latest.slice(0, 12));
  assert.equal(await p.locator('#version').inputValue(), latest);
  assert.match(await p.title(), /Linux master/);
  assert.equal(await p.locator('#limited').count(), 0);
  // Definitions come from the index of the commit that is shown.
  await p.keyboard.press('/');
  await p.keyboard.type('MAX_NUMNODES');
  await p.waitForSelector('#results h3:text("2 definitions of MAX_NUMNODES")');
  assert.ok((await p.getAttribute('#results a', 'href')).startsWith(`#/linux/${latest}/`));
  await p.keyboard.press('Escape');
  await p.click('.tree a[title=README]');
  await p.waitForSelector(`[data-hash="#/linux/${latest}/README:L1"] .selected`);
  // A permalink to an older commit of a series opens, and the menu says which commit it is.
  await p.goto(origin + `/?tracking=discard#/linux/${older}/fs/open.c:L1438`);
  await p.waitForSelector('[data-path="fs/open.c"][data-range=L1438] .selected');
  assert.deepEqual(await options(), ['master', 'master @ ' + older.slice(0, 12), 'v6.12', 'v6.6']);
  assert.equal(await p.locator('#version').inputValue(), older);
  // The older commit has no indexes: its source opens, the page says what
  // is missing, and a click on a name says so instead of doing nothing.
  assert.match(await p.textContent('#limited'), /This commit is published without some of its indexes\. Not available here: definitions, file name search, commit history\./);
  const word = await p.locator('.line:has(.num[href$=":L1438"]) code').evaluate(code => {
    const texts = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
    for (let node; (node = texts.nextNode());) {
      const at = node.data.indexOf('AT_FDCWD');
      if (at < 0) continue;
      const range = document.createRange();
      range.setStart(node, at);
      range.setEnd(node, at + 8);
      const box = range.getBoundingClientRect();
      return {x:box.x + box.width / 2, y:box.y + box.height / 2};
    }
  });
  // Without a definition index no name is a link: the note above says what is missing.
  await p.mouse.click(word.x, word.y);
  await p.click('#limited button');
  await p.waitForSelector(`[data-hash="#/linux/${latest}/fs/open.c:L1438"] .selected`);
  assert.equal(await p.locator('#limited').count(), 0);
  // A sample tree and back: the place that only the samples know leads to a file the commit has.
  await p.selectOption('#version', 'v6.6');
  await p.waitForSelector('[data-version="v6.6"]');
  assert.equal(await p.textContent('#release'), 'v6.6 · Sample');
  await p.selectOption('#version', 'master');
  await p.waitForSelector(`[data-hash^="#/linux/${latest}/"] .selected`);
});

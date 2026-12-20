import assert from 'node:assert/strict';
import {once} from 'node:events';
import test, {before, after} from 'node:test';
import {chromium} from 'playwright-core';
import {server} from '../serve.mjs';

const executablePath = process.env.CHROMIUM || '/usr/bin/chromium';
let origin;
before(async () => {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  origin = `http://127.0.0.1:${server.address().port}`;
});
after(() => server.close());

async function launch(t, width, args = []) {
  const browser = await chromium.launch({executablePath, args});
  const errors = [];
  t.after(async () => {
    await browser.close();
    assert.deepEqual(errors, []);
  });
  const page = await browser.newPage({viewport:{width, height:860}});
  page.setDefaultTimeout(5000);
  page.on('pageerror', error => errors.push(error.message));
  await page.goto(origin + '/?tracking=discard');
  await page.waitForSelector('[data-range=L6775]');
  return page;
}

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
  await p.waitForSelector('#toast:text("same excerpt")');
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

import assert from 'node:assert/strict';
import {once} from 'node:events';
import test, {before, after} from 'node:test';
import {chromium} from 'playwright-core';
import {server} from '../serve.mjs';

const executablePath = process.env.CHROMIUM || '/usr/bin/chromium';
// schedule() in v6.12 with a range selected, so that the selection colors are on the screen.
const start = '#/linux/adc218676eef25575469234709c2d87185ca223a/kernel/sched/core.c:L6775-L6780';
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
  await page.goto(origin + '/?tracking=discard' + start);
  await page.waitForSelector('.selected');
  return page;
}

const theme = p => p.evaluate(() => ({
  attribute: document.documentElement.dataset.theme ?? null,
  stored: localStorage.getItem('kex:theme'),
  checked: document.querySelector('#theme').ariaChecked,
  scheme: getComputedStyle(document.documentElement).colorScheme,
  paper: getComputedStyle(document.body).backgroundColor,
}));

test('the page starts dark, and the switch at the top right keeps its choice in the browser', async t => {
  const p = await launch(t, 1440);
  // Dark without a stored choice, also where the system asks for light.
  await p.emulateMedia({colorScheme:'light'});
  assert.deepEqual(await theme(p),
    {attribute:null, stored:null, checked:'true', scheme:'dark', paper:'rgb(16, 23, 30)'});
  // The switch is the last control of the header, in the top right corner.
  for (const width of [1440, 390]) {
    await p.setViewportSize({width, height:860});
    const box = await p.locator('#theme').boundingBox();
    assert.ok(box.x + box.width > width - 30 && box.x + box.width <= width && box.y + box.height < 60);
    assert.equal(await p.locator('header').evaluate(header =>
      header.scrollWidth <= header.clientWidth), true);
  }
  assert.equal(await p.getAttribute('#theme', 'role'), 'switch');
  await p.click('#theme');
  assert.deepEqual(await theme(p),
    {attribute:'light', stored:'light', checked:'false', scheme:'light', paper:'rgb(255, 255, 255)'});
  // The stored theme is set before the stylesheet paints and before app.js runs.
  await p.route('**/app.js', route => route.abort());
  await p.reload();
  assert.equal((await theme(p)).attribute, 'light');
  await p.unroute('**/app.js');
  await p.reload();
  await p.waitForSelector('.selected');
  assert.equal((await theme(p)).checked, 'false');
  // The keyboard turns it back, and that choice is stored as well.
  await p.focus('#theme');
  await p.keyboard.press('Space');
  assert.deepEqual(await theme(p),
    {attribute:null, stored:'dark', checked:'true', scheme:'dark', paper:'rgb(16, 23, 30)'});
  await p.reload();
  await p.waitForSelector('.selected');
  assert.equal((await theme(p)).checked, 'true');
});

test('the switch changes the theme where the browser stores nothing', async t => {
  const p = await launch(t, 1440, ['--disable-local-storage']);
  await p.click('#theme');
  assert.equal(await p.locator('html').getAttribute('data-theme'), 'light');
  assert.equal(await p.getAttribute('#theme', 'aria-checked'), 'false');
  await p.click('#theme');
  assert.equal(await p.locator('html').getAttribute('data-theme'), null);
});

// Every piece of text on the screen with the contrast between its color and what is painted
// behind it, as WCAG 2 defines the ratio. Returns the pieces below `least`.
function lowContrast(least) {
  const parse = color => {
    const [r, g, b, a = 1] = color.match(/[\d.]+/g).map(Number);
    return {r, g, b, a};
  };
  const over = (top, under) => ({a:1,
    r:top.r * top.a + under.r * (1 - top.a),
    g:top.g * top.a + under.g * (1 - top.a),
    b:top.b * top.a + under.b * (1 - top.a)});
  const luminance = ({r, g, b}) => [r, g, b].map(v => {
    v /= 255;
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  }).reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
  const ratio = (a, b) => {
    const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
    return (high + 0.05) / (low + 0.05);
  };
  const behind = el => {
    const layers = [];
    for (; el; el = el.parentElement) {
      const color = parse(getComputedStyle(el).backgroundColor);
      if (color.a) layers.push(color);
      if (color.a === 1) break;
    }
    return layers.reduceRight((under, top) => over(top, under), parse(getComputedStyle(document.documentElement).colorScheme === 'dark' ? 'rgb(0,0,0)' : 'rgb(255,255,255)'));
  };
  const found = new Map();
  const note = (what, color, back) => {
    const paint = over(parse(color), back);
    const value = ratio(paint, back);
    if (value < least) found.set(what, `${what}: ${color} on rgb(${back.r}, ${back.g}, ${back.b}) is ${value.toFixed(2)}`);
  };
  const texts = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let node; (node = texts.nextNode());) {
    const el = node.parentElement;
    if (!node.data.trim() || el.closest('script,option') || !el.checkVisibility({visibilityProperty:true, opacityProperty:true})) continue;
    const range = document.createRange();
    range.selectNodeContents(node);
    if (!range.getClientRects().length) continue;
    const name = [...el.closest('[id]')?.id ? ['#' + el.closest('[id]').id] : [], el.localName + [...el.classList].map(c => '.' + c).join('')].join(' ');
    note(name, getComputedStyle(el).color, behind(el));
  }
  // The icons are drawn in the text color of their place.
  for (const icon of document.querySelectorAll('svg:not([style]):not(.brand svg)')) {
    if (!icon.checkVisibility()) continue;
    const name = (icon.closest('[id]') ? '#' + icon.closest('[id]').id + ' ' : '') + 'icon ' + icon.querySelector('use')?.getAttribute('href');
    const value = ratio(over(parse(getComputedStyle(icon).color), behind(icon)), behind(icon));
    if (value < 3) found.set(name, `${name}: ${getComputedStyle(icon).color} is ${value.toFixed(2)}`);
  }
  const query = document.querySelector('#query');
  note('placeholder', getComputedStyle(query, '::placeholder').color, behind(query));
  // The underline of a name under the pointer, over the page and over a selected line.
  const paper = behind(document.querySelector('#code'));
  const selected = behind(document.querySelector('.selected code'));
  const light = document.documentElement.dataset.theme === 'light';
  for (const sheet of document.styleSheets) for (const rule of sheet.cssRules) {
    if (!rule.selectorText?.includes('::highlight(name)') || rule.selectorText.includes('data-theme') !== light) continue;
    note('highlight', rule.style.color, paper);
    note('highlight selected', rule.style.color, selected);
  }
  return [...found.values()];
}

// The states that bring every surface of the page to the screen, one after the other.
async function surfaces(p, check) {
  await check('source');
  await p.hover('.line:not(.selected) code');
  // A narrow window keeps the tree closed.
  if (await p.isVisible('nav')) await p.hover('.tree a:not([aria-current=true])');
  await check('hover');
  await p.click('#wrap');
  await p.click('#save');
  await p.waitForSelector('#toast:not(:empty)');
  await check('pressed buttons and the toast');
  await p.click('#bookmarks');
  await p.waitForSelector('#saved:not([hidden])');
  await check('bookmarks');
  await p.keyboard.press('Escape');
  await p.click('#save');
  await p.click('#wrap');
  await p.fill('#query', 'schedule');
  await p.waitForSelector('#results:not([aria-busy]) a');
  await check('search');
  await p.keyboard.press('Escape');
  // A narrow window shows Context over the source once it is asked for.
  if (!await p.isVisible('aside')) await p.click('#info');
  await p.click('.context summary:has-text("Maintainers")');
  await p.waitForSelector('.context details[open]:has(summary:has-text("Maintainers")) :is(article,.status,.ref)');
  if (await p.locator('.thread-open').count()) {
    await p.click('.thread-open >> nth=0');
    await p.waitForSelector('.thread :is(a,.status)');
  }
  await check('context');
  await p.click('#helpButton');
  await p.waitForSelector('#guide[open]');
  await check('help');
  await p.keyboard.press('Escape');
  await p.evaluate(() => { location.hash = '#/linux/nothing'; });
  await p.waitForSelector('.error a');
  await check('error');
}

for (const name of ['dark', 'light']) {
  test(`every text and icon of the ${name} theme stands out from what is behind it`, async t => {
    for (const width of [1440, 600]) {
      const p = await launch(t, width);
      if (name === 'light') await p.click('#theme');
      const low = [];
      await surfaces(p, async state => {
        // AA for text of this size is 4.5; an icon needs 3.
        for (const line of await p.evaluate(lowContrast, 4.5)) low.push(`${width} ${state}: ${line}`);
      });
      assert.deepEqual([...new Set(low)], []);
    }
  });
}

test('the two themes keep the roles of their colors apart', async t => {
  const p = await launch(t, 1440);
  const colors = () => p.evaluate(() => {
    const style = getComputedStyle(document.documentElement);
    const names = ['ink','sub','line','paper','nav','soft','teal','mint','kw','type','macro','comment','string','function','link','code'];
    return Object.fromEntries(names.map(name => [name, style.getPropertyValue('--' + name).trim()]));
  });
  const dark = await colors();
  await p.click('#theme');
  const light = await colors();
  for (const palette of [dark, light]) {
    // Each kind of token has a color of its own, none of them the color of plain code.
    const tokens = ['kw','type','macro','comment','string','function','code'].map(name => palette[name]);
    assert.equal(new Set(tokens).size, tokens.length);
    for (const value of Object.values(palette)) assert.match(value, /^#[0-9a-f]{3,8}$/);
  }
  for (const name of Object.keys(dark)) assert.notEqual(dark[name], light[name], name);
});

// Measurement harness for docs/requirements.md, production conditions 3 and 4.
// Usage: node tests/perf/run.mjs [--rounds=20] [--timeout=10000] [--out=target/perf] [--gate] [--no-range]
import {execFileSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdir, readFile, writeFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import os from 'node:os';
import {parseArgs, promisify} from 'node:util';
import {gzip} from 'node:zlib';
import {chromium} from 'playwright-core';

const rev = 'adc218676eef25575469234709c2d87185ca223a';

// Requirement 4 names the symbols. `from` is a line that uses the symbol, where the move starts.
export const targets = [
  {symbol:'schedule', path:'kernel/sched/core.c', line:6775, from:['kernel/sched/core.c', 7577]},
  {symbol:'task_struct', path:'include/linux/sched.h', line:778, from:['kernel/sched/core.c', 4127]},
  {symbol:'start_kernel', path:'init/main.c', line:903, from:['arch/x86/kernel/head64.c', 507]},
  {symbol:'handle_mm_fault', path:'mm/memory.c', line:6042, from:['arch/x86/mm/fault.c', 1389]},
  {symbol:'do_sys_open', path:'fs/open.c', line:1427, from:['fs/open.c', 1438]},
];

// Requirement 3. Times are p95 in milliseconds, the transfer is the largest first load in bytes.
export const limits = {first:1000, move:50, search:50, coldSearch:250, firstBytes:500 * 1024};
const titles = {
  first:'初回の表示（空キャッシュ）',
  move:'定義への移動（キャッシュ済み）',
  search:'検索候補の描画',
  coldSearch:'検索候補の描画（索引を未取得）',
};
const network = {latency:40, downloadThroughput:20e6 / 8, uploadThroughput:20e6 / 8};
const viewport = {width:1440, height:900};

// The 95th of 100 samples in ascending order; the same rank rule for other counts.
export function p95(values) {
  const sorted = values.toSorted((a, b) => a - b);
  return sorted[Math.ceil(sorted.length * 0.95) - 1];
}

// Serves target/pages the way a static host does: under /kex/, text and Wasm gzipped. Pack chunks
// honor a single byte range unless `ranges` is false, which stands for a host that ignores Range.
async function serve(root, ranges) {
  const types = {html:'text/html', js:'text/javascript', css:'text/css', svg:'image/svg+xml', wasm:'application/wasm'};
  const cache = new Map();
  const load = path => {
    if (!cache.has(path)) {
      const type = types[path.split('.').pop()];
      cache.set(path, readFile(`${root}/${path}`).then(async raw =>
        ({type, raw, packed:type && await promisify(gzip)(raw)})));
    }
    return cache.get(path);
  };
  const server = createServer(async (req, res) => {
    const path = req.url.split('?')[0].slice('/kex/'.length) || 'index.html';
    try {
      if (!req.url.startsWith('/kex/') || !/^[\w.]+(\/[\w.]+){0,2}$/.test(path)) throw new Error('not found');
      const {type, raw, packed} = await load(path);
      const range = ranges && !type && /^bytes=(\d+)-(\d+)$/.exec(req.headers.range || '');
      if (range && +range[1] <= +range[2] && +range[2] < raw.length) {
        return res.writeHead(206, {'Content-Type':'application/octet-stream', 'Cache-Control':'max-age=600',
          'Content-Range':`bytes ${range[1]}-${range[2]}/${raw.length}`}).end(raw.subarray(+range[1], +range[2] + 1));
      }
      const zip = packed && /\bgzip\b/.test(req.headers['accept-encoding'] || '');
      res.writeHead(200, {'Content-Type':type || 'application/octet-stream', 'Cache-Control':'max-age=600',
        ...(zip && {'Content-Encoding':'gzip'})}).end(zip ? packed : raw);
    } catch {
      res.writeHead(404).end();
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {server, base:`http://127.0.0.1:${server.address().port}/kex/`};
}

// Runs in the page. arm() resolves `done` with the time from the operation to the first frame
// painted after the expected result is in the DOM. Without `event` the operation is the navigation.
function probe(auto) {
  const ok = ({results, path, line, symbol}) => {
    if (results) {
      // A busy list is still waiting for the path index, so the search is not finished.
      const list = document.querySelector('#results');
      return list && !list.hidden && !list.ariaBusy && [...list.querySelectorAll('a')].some(a =>
        a.getAttribute('href').endsWith(`/${path}:L${line}`));
    }
    const source = document.querySelector('#source');
    return source?.dataset.path === path && source.dataset.range === 'L' + line &&
      !document.querySelector('#code[aria-busy]') &&
      document.querySelector('#code .selected code')?.textContent.includes(symbol);
  };
  window.__kex = {arm(expect) {
    this.done = new Promise(resolve => {
      let start = expect.event ? null : 0;
      const observer = new MutationObserver(check);
      function check() {
        if (start === null || !ok(expect)) return;
        observer.disconnect();
        requestAnimationFrame(() => {
          const painted = new MessageChannel();
          painted.port1.onmessage = () => resolve(performance.now() - start);
          painted.port2.postMessage(0);
        });
      }
      observer.observe(document, {subtree:true, childList:true, attributes:true, characterData:true});
      if (expect.event) addEventListener(expect.event, e => { start = e.timeStamp; }, {capture:true, once:true});
      check();
    });
  }};
  if (auto) window.__kex.arm(auto);
}

export async function measure({rounds = 20, timeout = 10000, root = 'target/pages', ranges = true,
  executablePath = process.env.CHROMIUM || '/usr/bin/chromium', log = () => {}} = {}) {
  const {server, base} = await serve(root, ranges);
  const browser = await chromium.launch({executablePath});
  const url = (path, line) => `${base}#/linux/${rev}/${path}:L${line}`;

  // A fresh context has empty HTTP and storage caches. `auto` is what the first navigation must show.
  async function open(auto) {
    const context = await browser.newContext({viewport});
    await context.addInitScript(probe, auto);
    const page = await context.newPage();
    page.setDefaultTimeout(timeout);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    const cdp = await context.newCDPSession(page);
    await cdp.send('Network.enable');
    await cdp.send('Network.emulateNetworkConditions', {offline:false, ...network});
    const pending = new Set(), names = new Map(), loaded = [];
    cdp.on('Network.requestWillBeSent', e => {
      pending.add(e.requestId);
      names.set(e.requestId, new URL(e.request.url).pathname.slice('/kex/'.length) || 'index.html');
    });
    const finish = (id, bytes) => pending.delete(id) && loaded.push([id, bytes]);
    cdp.on('Network.loadingFinished', e => finish(e.requestId, e.encodedDataLength));
    cdp.on('Network.loadingFailed', e => finish(e.requestId, 0));
    return {
      context, page, errors,
      arm: expect => page.evaluate(expect => window.__kex.arm(expect), expect),
      done() {
        let timer;
        const late = new Promise((_, reject) => {
          timer = setTimeout(() => reject(new Error(`Timed out after ${timeout} ms`)), timeout);
        });
        return Promise.race([page.evaluate(() => window.__kex.done), late]).finally(() => clearTimeout(timer));
      },
      // Bytes on the wire, headers included, for requests finished since `since`.
      async transfer(since = 0) {
        for (const end = Date.now() + timeout; pending.size;) {
          if (Date.now() > end) throw new Error(`${pending.size} requests still open after ${timeout} ms`);
          await new Promise(resolve => setTimeout(resolve, 5));
        }
        const files = {};
        for (const [id, bytes] of loaded.slice(since)) files[names.get(id)] = (files[names.get(id)] || 0) + bytes;
        return {bytes:Object.values(files).reduce((a, b) => a + b, 0), files};
      },
      mark: () => loaded.length,
      // Lets work that the page deferred past its last paint finish, so that it is not charged to the next operation.
      // The idle callbacks carry a timeout: without one, a page with nothing to draw sometimes never calls them.
      settle: () => page.evaluate(() => new Promise(done =>
        setTimeout(() => requestIdleCallback(() => requestIdleCallback(done, {timeout:500}), {timeout:500}), 100))),
    };
  }

  const scenarios = {};
  // `once` measures one operation and returns {ms, bytes, files}. A throw or page error is a failure.
  async function run(name, setup, once, teardown) {
    const samples = [], failures = [];
    let state = await setup?.();
    for (let round = 0; round < rounds; round++) {
      for (const target of targets) {
        const session = state || await open(name === 'first' ? target : targets[0]);
        try {
          const sample = await once(session, target);
          if (session.errors.length) throw new Error('Page error: ' + session.errors.splice(0).join('; '));
          samples.push({symbol:target.symbol, ...sample});
        } catch (error) {
          failures.push({symbol:target.symbol, round, error:error.message.split('\n')[0]});
          if (state) {
            await state.context.close();
            state = await setup();
          }
        }
        if (!state) await session.context.close();
      }
      log(`${name}: ${round + 1}/${rounds}`);
    }
    await state?.context.close();
    await teardown?.();
    const times = samples.map(s => s.ms), sizes = samples.map(s => s.bytes);
    const largest = samples.find(s => s.bytes === Math.max(...sizes));
    scenarios[name] = {
      runs:rounds * targets.length, failures, limit:limits[name],
      p95:times.length ? p95(times) : null,
      median:times.length ? times.toSorted((a, b) => a - b)[Math.floor(times.length / 2)] : null,
      max:times.length ? Math.max(...times) : null,
      transfer:{min:sizes.length ? Math.min(...sizes) : null, max:largest?.bytes ?? null, largest:largest && {symbol:largest.symbol, files:largest.files}},
      samples:samples.map(({symbol, ms, bytes}) => ({symbol, ms, bytes})),
    };
  }

  // One page with warm caches, standing on the first target.
  async function warm() {
    const session = await open(targets[0]);
    await session.page.goto(url(targets[0].path, targets[0].line));
    await session.done();
    return session;
  }
  async function move(session, target) {
    const [path, line] = target.from;
    await session.arm({path, line, symbol:target.symbol});
    await session.page.evaluate(hash => { location.hash = hash; }, new URL(url(path, line)).hash);
    await session.done();
    // The pointer goes to the link first, and the button is pressed and released as two plain
    // mouse events. Playwright's click() adds its own checks and listeners around the press,
    // which hold the click back by several milliseconds that are not the page's.
    const box = await session.page.locator('#code .selected code a').getByText(target.symbol, {exact:true}).first().boundingBox();
    await session.page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await session.settle();
    const since = session.mark();
    await session.arm({...target, event:'click'});
    await session.page.mouse.down();
    await session.page.mouse.up();
    return {ms:await session.done(), ...await session.transfer(since)};
  }
  async function search(session, target) {
    await session.page.keyboard.press('Escape');
    await session.settle();
    // Focus starts the fetch of the path index. Type at once, so that the fetch is part of the search.
    const since = session.mark();
    await session.page.focus('#query');
    await session.arm({...target, results:true, event:'input'});
    await session.page.keyboard.insertText(target.symbol);
    return {ms:await session.done(), ...await session.transfer(since)};
  }

  try {
    await run('first', null, async (session, target) => {
      await session.page.goto(url(target.path, target.line));
      return {ms:await session.done(), ...await session.transfer()};
    });
    await run('move', async () => {
      const session = await warm();
      for (const target of targets) await move(session, target).catch(() => {});
      session.errors.length = 0;
      return session;
    }, move);
    await run('search', warm, search);
    await run('coldSearch', null, async (session, target) => {
      await session.page.goto(url(targets[0].path, targets[0].line));
      await session.done();
      return search(session, target);
    });
    const version = browser.version();
    const memory = os.totalmem() / 2 ** 30;
    const deviations = [];
    if (os.availableParallelism() !== 4) deviations.push(`論理 CPU が ${os.availableParallelism()} 個（条件は 4）`);
    if (Math.abs(memory - 8) > 1) deviations.push(`RAM が ${memory.toFixed(1)} GiB（条件は 8 GiB）`);
    if (!scenarios.coldSearch.samples.some(s => s.bytes)) deviations.push('検索中の取得が 0 件。索引は初回に全て取得済みで、未取得の索引を使う検索はまだ測れていない');
    if (!ranges) deviations.push('サーバーが Range を無視する設定（--no-range）。pack はチャンク単位で取得する');
    const first = scenarios.first;
    const checks = [
      ...Object.entries(scenarios).map(([name, s]) => [`${name}.p95`, s.p95 !== null && s.p95 <= s.limit]),
      ...Object.entries(scenarios).map(([name, s]) => [`${name}.failures`, !s.failures.length && s.samples.length === s.runs]),
      ['first.transfer', first.transfer.max !== null && first.transfer.max <= limits.firstBytes],
      ['move.cached', scenarios.move.transfer.max === 0],
      ['runs', rounds === 20],
    ];
    let commit = 'unknown';
    try { commit = execFileSync('git', ['rev-parse', 'HEAD'], {encoding:'utf8'}).trim(); } catch {}
    return {
      schema:1, date:new Date().toISOString(), commit, rounds,
      environment:{chromium:version, cpus:os.availableParallelism(), memoryGiB:+memory.toFixed(1), platform:`${os.platform()} ${os.arch()}`,
        node:process.version, network:{mbps:20, roundTripMs:network.latency}, viewport, site:root, ranges, deviations},
      limits, scenarios,
      failed:checks.filter(([, ok]) => !ok).map(([name]) => name),
      pass:checks.every(([, ok]) => ok),
    };
  } finally {
    await browser.close();
    server.close();
  }
}

const kib = bytes => bytes === null ? '—' : (bytes / 1024).toFixed(1) + ' KiB';
const ms = value => value === null ? '—' : value.toFixed(1) + ' ms';
export function summary(report) {
  const {environment:env, scenarios} = report;
  const lines = [
    `判定: ${report.pass ? '合格' : '不合格'}（${report.rounds} 周 × ${targets.length} シンボル、コミット ${report.commit.slice(0, 7)}、${report.date}）`,
    '',
    `環境: Chromium ${env.chromium}、論理 CPU ${env.cpus}、RAM ${env.memoryGiB} GiB、${env.network.mbps} Mbps、往復 ${env.network.roundTripMs} ms、${env.viewport.width}×${env.viewport.height}、${env.site}（gzip あり、Range ${env.ranges === false ? 'なし' : 'あり'}）`,
    '',
    '| 条件 | 目標 (p95) | p95 | 中央値 | 最大 | 成功 | 失敗 |',
    '|---|---:|---:|---:|---:|---:|---:|',
    ...Object.entries(scenarios).map(([name, s]) =>
      `| ${titles[name]} | ${s.limit} ms | ${ms(s.p95)} | ${ms(s.median)} | ${ms(s.max)} | ${s.samples.length}/${s.runs} | ${s.failures.length} |`),
    '',
    `初回の転送量: ${kib(scenarios.first.transfer.min)}〜${kib(scenarios.first.transfer.max)}（目標 ${kib(limits.firstBytes)} 以下）`,
  ];
  const largest = scenarios.first.transfer.largest;
  if (largest) {
    lines.push('', `最大だった ${largest.symbol} の内訳:`, '', '| ファイル | 転送量 |', '|---|---:|',
      ...Object.entries(largest.files).map(([file, bytes]) => `| ${file} | ${kib(bytes)} |`));
  }
  lines.push('', `移動中の転送量: 最大 ${kib(scenarios.move.transfer.max)}。検索中の転送量: 最大 ${kib(scenarios.search.transfer.max)}、索引を未取得の条件で最大 ${kib(scenarios.coldSearch.transfer.max)}`);
  if (env.deviations.length) lines.push('', '条件との差:', '', ...env.deviations.map(d => `- ${d}`));
  const failures = Object.entries(scenarios).flatMap(([name, s]) => s.failures.map(f => `- ${titles[name]} ${f.symbol}（${f.round + 1} 周目）: ${f.error}`));
  if (failures.length) lines.push('', '失敗:', '', ...failures.slice(0, 20), ...(failures.length > 20 ? [`- ほか ${failures.length - 20} 件`] : []));
  if (report.failed.length) lines.push('', `不合格の項目: ${report.failed.join(', ')}`);
  return lines.join('\n') + '\n';
}

if (import.meta.main) {
  const {values} = parseArgs({options:{rounds:{type:'string', default:'20'}, timeout:{type:'string', default:'10000'},
    out:{type:'string', default:'target/perf'}, gate:{type:'boolean', default:false}, 'no-range':{type:'boolean', default:false}}});
  const report = await measure({rounds:Number(values.rounds), timeout:Number(values.timeout), ranges:!values['no-range'], log:line => console.error(line)});
  await mkdir(values.out, {recursive:true});
  await writeFile(`${values.out}/report.json`, JSON.stringify(report, null, 1) + '\n');
  await writeFile(`${values.out}/report.md`, summary(report));
  console.log(summary(report));
  if (values.gate && !report.pass) process.exitCode = 1;
}

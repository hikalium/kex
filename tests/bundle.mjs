import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {closeSync, openSync, readFileSync, readSync} from 'node:fs';
import test from 'node:test';
import {inflateSync} from 'node:zlib';

const rev = 'adc218676eef25575469234709c2d87185ca223a';
const data = 'target/site/data';

test('every Linux v6.12 path and blob in the published data agrees with Git and loads in Wasm', async t => {
  const git = execFileSync('git', ['--no-replace-objects', '--git-dir=target/linux.git', 'ls-tree', '-rz', rev],
    {encoding:'utf8', maxBuffer:32 * 1024 * 1024}).split('\0').slice(0,-1);
  assert.equal(git.length, 86680);
  const list = readFileSync(`${data}/releases`);
  const [header, row] = list.toString().split('\n');
  const size = Number(header.match(/^kex 2 (\d+)$/)[1]);
  const [name, commit, table, ...extra] = row.split('\t');
  assert.deepEqual([name, commit], ['v6.12', rev]);

  const open = new Map();
  t.after(() => open.forEach(closeSync));
  // The pieces of one object as Wasm names them: chunk:skip:take, joined by commas.
  function object(pieces) {
    return inflateSync(Buffer.concat(pieces.split(',').map(piece => {
      const [n, skip, take] = piece.split(':').map(Number);
      if (!open.has(n)) open.set(n, openSync(`${data}/pack/${n}`));
      const bytes = Buffer.alloc(take);
      assert.equal(readSync(open.get(n), bytes, 0, take, skip), take);
      return bytes;
    })));
  }
  // The same object by its location in the pack, computed without Wasm.
  function at(location) {
    let [offset, left, length] = location.split(' ').map(Number);
    const pieces = [];
    while (left) {
      const skip = offset % size, take = Math.min(left, size - skip);
      pieces.push(`${Math.floor(offset / size)}:${skip}:${take}`);
      offset += take;
      left -= take;
    }
    const bytes = object(pieces.join(','));
    assert.equal(bytes.length, length);
    return bytes;
  }

  const {instance:{exports:wasm}} = await WebAssembly.instantiate(readFileSync('target/site/kex.wasm'));
  function upload(bytes) {
    const ptr = wasm.buffer(bytes.length);
    new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
  }
  function run(action, text = '') {
    for (const c of text) wasm.push(c.codePointAt(0));
    const ptr = wasm.run(action);
    return Buffer.from(wasm.memory.buffer, ptr, wasm.length()).toString();
  }
  // Answers every request for index objects, the way web/app.js does. Returns the final answer.
  let fetched = 0;
  function settle(action, text) {
    for (;;) {
      const answer = run(action, text);
      if (!answer.startsWith('want\n')) return answer;
      for (const want of answer.split('\n').slice(1)) {
        const tab = want.indexOf('\t');
        upload(object(want.slice(0, tab)));
        assert.equal(run(12, want.slice(tab + 1)), 'ok', want);
        fetched++;
      }
    }
  }
  upload(list);
  assert.equal(run(11), 'ok');

  const link = path => `#/linux/${rev}/${path.split('/').map(encodeURIComponent).join('/')}`;
  for (const entry of git) {
    const [info, path] = entry.split('\t');
    const [mode, type, id] = info.split(' ');
    assert.equal(type, 'blob');
    const first = link(path) + ':L1';
    const source = settle(4, first);
    assert.match(source, /^source \d+:\d+:\d+(,\d+:\d+:\d+)*$/, path);
    const raw = object(source.slice('source '.length));
    assert.equal(createHash('sha1').update(`blob ${raw.length}\0`).update(raw).digest('hex'), id, path);
    upload(raw);
    assert.equal(run(5, first), 'ready', path);
    let feeds = 0;
    for (let i = -1; (i = raw.indexOf(10, i + 1)) !== -1;) feeds++;
    const lines = raw.includes(0) ? Math.ceil(raw.length / 16)
      : Math.max(1, feeds + (raw.length && raw.at(-1) !== 10 ? 1 : 0));
    assert.equal(run(4, `${link(path)}:L${lines}`), 'ready', path);
    assert.equal(run(4, `${link(path)}:L${lines + 1}`), '', path);
    if (mode === '120000') assert.match(run(0, first), /<span>Symlink · <\/span>/, path);
  }
  assert.equal(run(4, link('kernel/sched/missing.c') + ':L1'), '');
  assert.equal(run(4, link('kernel/missing/core.c') + ':L1'), '');

  // Listings: every directory was needed exactly once, and together they hold the same files as Git.
  const dirs = at(table).toString().trimEnd().split('\n').map(line => line.split('\t'));
  assert.equal(fetched, dirs.length + 1);
  const listed = [];
  for (const [dir, location] of dirs) {
    for (const line of at(location).toString().trimEnd().split('\n')) {
      if (!line.endsWith('/')) listed.push((dir && dir + '/') + line.split('\t')[0]);
    }
  }
  const paths = git.map(entry => entry.split('\t')[1]);
  assert.deepEqual(listed.sort(), paths.toSorted());

  // The path search index: the same paths again, in parts that are named in order.
  const parts = extra.filter(column => column.startsWith('paths.'));
  assert.deepEqual(parts.map(column => column.split(':')[0]), parts.map((_, n) => `paths.${n}`));
  assert.ok(parts.length > 1);
  const indexed = [];
  let packed = 0;
  for (const column of parts) {
    const location = column.split(':')[1];
    packed += Number(location.split(' ')[1]);
    let dir;
    for (const line of at(location).toString().trimEnd().split('\n')) {
      if (line.endsWith('/')) dir = line === '/' ? '' : line;
      else indexed.push(dir + line);
    }
  }
  assert.deepEqual(indexed.sort(), paths.toSorted());
  assert.ok(packed < 400 * 1024, `the path index is ${packed} bytes`);
  run(0, link('kernel/sched/core.c') + ':L1');
  assert.match(run(1, 'xt_connmark.h'), /0 matches/);
  assert.equal(settle(13), 'ready');
  const hits = run(1, 'xt_connmark.h');
  assert.match(hits, /2 matches/);
  assert.match(hits, /include\/uapi\/linux\/netfilter\/xt_CONNMARK\.h:L1'/);
});

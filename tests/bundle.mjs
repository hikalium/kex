import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {inflateSync} from 'node:zlib';

const rev = 'adc218676eef25575469234709c2d87185ca223a';

test('every Linux v6.12 path, byte range and blob agrees with Git and loads in Wasm', async () => {
  const git = execFileSync('git', ['--no-replace-objects', '--git-dir=target/linux.git', 'ls-tree', '-rz', rev],
    {encoding:'utf8', maxBuffer:32 * 1024 * 1024}).split('\0').slice(0,-1);
  const catalog = inflateSync(readFileSync('target/site/v6.12/index.z'));
  const [sha, ...rows] = catalog.toString().trimEnd().split('\n');
  assert.equal(sha, rev);
  assert.equal(git.length, 86680);
  assert.equal(rows.length, git.length);
  const pack = readFileSync('target/site/v6.12/source.pack');
  const {instance:{exports:wasm}} = await WebAssembly.instantiate(readFileSync('target/site/kex.wasm'));
  function upload(bytes) {
    const ptr = wasm.buffer(bytes.length);
    new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
  }
  function run(action, hash) {
    for (const c of hash) wasm.push(c.codePointAt(0));
    const ptr = wasm.run(action);
    return Buffer.from(wasm.memory.buffer, ptr, wasm.length()).toString();
  }
  upload(catalog);
  assert.ok(wasm.install_index());
  let next = 0;
  for (const [i, row] of rows.entries()) {
    const [info,path] = git[i].split('\t');
    const [mode,type,id] = info.split(' ');
    const [name,fields] = row.split('\t');
    assert.equal(type,'blob');
    assert.equal(name,path);
    const [offset,length,size,lines] = fields.split(' ').slice(0,4).map(Number);
    assert.equal(offset,next);
    next += length;
    const raw = inflateSync(pack.subarray(offset,next));
    assert.equal(raw.length,size);
    assert.equal(createHash('sha1').update(`blob ${size}\0`).update(raw).digest('hex'), id, path);
    assert.equal(fields.endsWith(' link'),mode === '120000');
    const hash = `#/linux/${rev}/${path.split('/').map(encodeURIComponent).join('/')}:L${lines}`;
    assert.equal(run(4,hash),`${offset}-${next-1}`,path);
    upload(raw);
    assert.equal(run(5,hash),'ready',path);
  }
  assert.equal(next,pack.length);
});

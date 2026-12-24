import test from 'node:test';
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {inflateSync} from 'node:zlib';

const binary = await readFile('target/site/kex.wasm');
const {instance:{exports:wasm}} = await WebAssembly.instantiate(binary);
function run(action, text='') {
  for (const c of text) wasm.push(c.codePointAt(0));
  const ptr = wasm.run(action);
  return new TextDecoder().decode(new Uint8Array(wasm.memory.buffer, ptr, wasm.length()));
}
const root = '#/linux/adc218676eef25575469234709c2d87185ca223a/kernel/sched/core.c:L6775';
function upload(bytes) {
  new Uint8Array(wasm.memory.buffer, wasm.buffer(bytes.length), bytes.length).set(bytes);
}
// Part of a history pack, as the browser fetches and inflates it.
async function shard(version, range) {
  const [start, end] = range.split('-').map(Number);
  const pack = await readFile(`target/site/${version}/history.pack`);
  return inflateSync(pack.subarray(start, end + 1));
}
const mail = '20230908162254.999499-4-bigeasy@linutronix.de';

test('Wasm resolves searches, lore, selection and release changes', () => {
  const home = run(0);
  assert.ok(home.includes(`data-hash='${root}'`));
  // Without a history index the panel offers only the lore search.
  assert.doesNotMatch(home, /<article>/);
  assert.match(home, /lore.kernel.org\/all\/\?q=schedule'/);
  assert.ok(run(1, 'ScHeDuLe').split("href='")[1].startsWith(root));
  assert.match(run(1, 'include/linux'), /sched.h:L144/);
  assert.match(run(1, 'sched_submit_work(tsk);'), /core.c:L6784/);
  assert.doesNotMatch(run(1, '存在しない'), /href/);
  const range = root + '-L6788';
  assert.equal(run(0, range).match(/line selected/g).length,14);
  assert.ok(run(3,range).includes(range));
  assert.equal(run(3,range+'xxx'),'');
  const earlier = run(2,'v6.6');
  assert.equal(earlier,'#/linux/ffc253263a1375a65fa6c9f62a893e9767fbebfa/kernel/sched/core.c:L6764');
  assert.doesNotMatch(run(0,earlier),/__schedule_loop/);
  assert.equal(run(2,'v6.12'),root);
  assert.equal(run(0, '#/invalid'),'');
});

test('Wasm lists commits with their mails and looks up a mail or a commit', async () => {
  for (const version of ['v6.12','v6.6']) {
    assert.equal(run(21, run(2, version)), '');
    upload(Buffer.from('not an index'));
    assert.equal(run(20, version), '');
    upload(inflateSync(await readFile(`target/site/${version}/history.z`)));
    assert.equal(run(20, version), 'ready');
    const hash = run(2, version);
    run(0, hash);
    assert.match(run(23, hash), /aria-busy/);
    const range = run(21, hash);
    assert.match(range, /^\d+-\d+$/);
    upload(Buffer.from('C broken'));
    assert.equal(run(22, hash), '');
    upload(await shard(version, range));
    assert.equal(run(22, hash), 'ready');
    assert.equal(run(21, hash), '');
    const panel = run(23, hash);
    assert.match(panel, /<article><a target='_blank' rel='noreferrer' title='[^']+' href='https:\/\/lore\.kernel\.org\/all\/[^'?]+\/'>/);
    assert.match(panel, /href='https:\/\/github\.com\/torvalds\/linux\/commit\/[0-9a-f]{40}'/);
    assert.ok(run(0, hash).includes(panel));
  }
  run(0, root);
  // A lore URL, a Message-ID and a commit ID all lead to the commit and its file.
  for (const query of [`https://lore.kernel.org/r/${mail}`, `<${mail}>`, 'de1474b46d88', 'DE1474B46D889EE0367F6E71D9ADFEB0711E4A8D']) {
    let step = run(24, query);
    for (let n = 0; step !== 'html'; n++) {
      assert.match(step, /^\d+-\d+$/, query);
      assert.ok(n < 4);
      upload(await shard('v6.12', step));
      step = run(25);
    }
    const found = run(26);
    assert.match(found, /^<h3>1 commits for (mail|commit) /);
    assert.ok(found.includes('sched: Extract __schedule_loop()'));
    assert.ok(found.includes(`href='https://lore.kernel.org/all/${mail}/'`));
    assert.ok(found.includes("href='#/linux/adc218676eef25575469234709c2d87185ca223a/kernel/sched/core.c:L6775'"));
  }
  for (const plain of ['schedule', 'deadbeef', '6775', 'kernel/sched/core.c', '']) {
    assert.equal(run(24, plain), '', plain);
  }
  let step = run(24, 'nobody@example.org');
  if (step !== 'html') {
    upload(await shard('v6.12', step));
    step = run(25);
  }
  assert.equal(step, 'html');
  assert.match(run(26), /^<h3>No indexed commit for mail nobody@example\.org/);
  assert.match(run(24, 'de1474b46d88'), /^\d+-\d+$/);
  upload(Buffer.from('C broken'));
  assert.equal(run(25), '');
  assert.equal(run(26), '');
});

test('all embedded samples open and rendered ids are unique', async () => {
  const shell = await readFile('target/site/index.html','utf8');
  run(0);
  for (const version of ['v6.6','v6.12']) {
    const view = run(0,run(2,version));
    const files = [...view.matchAll(/href='([^']+)' style='--depth/g)];
    assert.equal(files.length,12);
    for (const [,hash] of files) {
      const page=run(0,hash);
      assert.match(page,/line selected/);
      const ids = [...(shell + page).matchAll(/\bid=['"]([^'"]+)['"]/g)].map(m=>m[1]);
      assert.equal(new Set(ids).size,ids.length);
    }
  }
});

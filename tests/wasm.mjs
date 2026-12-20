import test from 'node:test';
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';

const binary = await readFile('target/site/kex.wasm');
const {instance:{exports:wasm}} = await WebAssembly.instantiate(binary);
function run(action, text='') {
  for (const c of text) wasm.push(c.codePointAt(0));
  const ptr = wasm.run(action);
  return new TextDecoder().decode(new Uint8Array(wasm.memory.buffer, ptr, wasm.length()));
}
const root = '#/linux/adc218676eef25575469234709c2d87185ca223a/kernel/sched/core.c:L6775';

test('Wasm resolves searches, lore, selection and release changes', () => {
  const home = run(0);
  assert.ok(home.includes(`data-hash='${root}'`));
  assert.match(home, /lore.kernel.org\/all\/20230908162254.999499-4-bigeasy@linutronix.de\//);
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

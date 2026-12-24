import assert from 'node:assert/strict';
import {execFileSync, spawnSync} from 'node:child_process';
import test from 'node:test';

const rev = 'adc218676eef25575469234709c2d87185ca223a';
const options = {maxBuffer:64 * 1024 * 1024};
const kex = (...args) => execFileSync('target/release/kex', ['--data', 'target/site/data', ...args], options);
const git = (...args) => execFileSync('git', ['--no-replace-objects', '--git-dir=target/linux.git', ...args], options);

test('kex verify reads every Linux v6.12 file through the data layer', () => {
  const [summary] = kex('--json', 'verify').toString().trim().split('\n').map(JSON.parse);
  assert.deepEqual({release:summary.release, commit:summary.commit, files:summary.files, failed:summary.failed},
    {release:'v6.12', commit:rev, files:86680, failed:0});
  assert.equal(kex('revs').toString(), `v6.12\t${rev}\tlatest\n`);
});

test('kex cat returns the bytes Git stores, for every kind of file', () => {
  const rows = kex('--json', 'ls', '-r', 'v6.12').toString().trim().split('\n').map(JSON.parse);
  assert.equal(rows.length, 86680);
  const sample = rows.filter((row, i) => i % 500 === 0);
  for (const kind of ['text', 'hex', 'bytes', 'link', 'empty']) {
    const found = rows.find(row => row.kind === kind);
    assert.ok(found, kind);
    sample.push(found);
  }
  for (const {path, size} of sample) {
    const bytes = kex('cat', `${rev.slice(0, 12)}:${path}`);
    assert.equal(bytes.length, size, path);
    assert.ok(bytes.equals(git('cat-file', 'blob', `${rev}:${path}`)), path);
  }
});

test('kex cat accepts the permalink the browser copies and separates failures', () => {
  const link = `http://127.0.0.1:8080/#/linux/${rev}/kernel/sched/core.c:L6775-L6788`;
  const lines = kex('cat', link, '-C', '1').toString().split('\n');
  assert.equal(lines.length, 17);
  assert.equal(lines[0], '6774-');
  assert.equal(lines[1], '6775:asmlinkage __visible void __sched schedule(void)');
  assert.equal(lines[15], '6789-');
  const json = kex('--json', 'cat', 'v6.12:kernel/sched/core.c:L6775').toString();
  assert.deepEqual(JSON.parse(json), {v:1, commit:rev, path:'kernel/sched/core.c', line:6775, selected:true,
    text:'asmlinkage __visible void __sched schedule(void)'});
  const status = (...args) => spawnSync('target/release/kex', args).status;
  assert.equal(status('--data', 'target/site/data', 'cat', 'v6.12:kernel/sched/core.c:L999999'), 1);
  assert.equal(status('--data', 'target/site/data', 'cat', 'v6.12:no/such/file'), 1);
  assert.equal(status('--data', 'target/site/data', 'bogus'), 2);
  assert.equal(status('--data', 'target/missing', 'revs'), 3);
});

test('kex def finds definitions of Linux v6.12 by name and ranks them by architecture', () => {
  const def = (...args) => kex('def', 'v6.12', ...args).toString().split('\n');
  assert.deepEqual(def('handle_mm_fault'), [
    'v6.12:include/linux/mm.h:L2442\tfunction\thandle_mm_fault\t!defined(CONFIG_MMU)\t',
    'v6.12:mm/memory.c:L6042\tfunction\thandle_mm_fault\t\tCONFIG_MMU',
    '',
  ]);
  assert.equal(def('task_struct')[0], 'v6.12:include/linux/sched.h:L778\tstruct\ttask_struct\t\t');
  // SYSCALL_DEFINE3(open, ...) defines sys_open.
  assert.equal(def('sys_open')[0], 'v6.12:fs/open.c:L1434\tfunction\tsys_open\t\t1');
  const ranked = def('__switch_to', '--arch', 'x86_64');
  assert.equal(ranked[0], 'v6.12:arch/x86/kernel/process_64.c:L610\tfunction\t__switch_to\t\t!CONFIG_X86_32\tapplies');
  assert.ok(ranked.slice(1, -1).every((row) => row.endsWith('\tother')));
  // The Makefile compiles process_32.c only with CONFIG_X86_32.
  assert.ok(ranked.includes('v6.12:arch/x86/kernel/process_32.c:L155\tfunction\t__switch_to\t\tCONFIG_X86_32\tother'));
  assert.ok(ranked.includes('v6.12:arch/arm64/kernel/process.c:L572\tfunction\t__switch_to\t\t\tother'));
  const missing = spawnSync('target/release/kex', ['--data', 'target/site/data', 'def', 'v6.12', 'no_such_name_in_linux']);
  assert.equal(missing.status, 1);
});

import assert from 'node:assert/strict';
import {execFileSync, spawnSync} from 'node:child_process';
import test from 'node:test';

const rev = 'adc218676eef25575469234709c2d87185ca223a';
const options = {maxBuffer:1024 * 1024 * 1024};
const scan = command => execFileSync('target/release/kex-scan', [command, '--git-dir', 'target/linux.git', '--rev', rev], options);

test('kex-scan reads every C and assembly file of Linux v6.12 without panicking', () => {
  const rows = scan('health').toString().trim().split('\n').map(row => row.split('\t'));
  const count = name => Number(rows.find(row => row[0] === name)[1]);
  assert.equal(count('files'), 61285);
  assert.ok(count('definitions') > 7_000_000);
  // Files whose #if and #endif do not pair up: all are m68k assembly in which a comment line starts with "# if".
  const unbalanced = [...new Set(rows.filter(row => row[0] === 'unbalanced_if').map(row => row[1].split(':')[0]))];
  assert.deepEqual(unbalanced, ['fplsp.S', 'fpsp.S', 'ilsp.S', 'isp.S', 'pfpsp.S'].map(name => `arch/m68k/ifpsp060/src/${name}`));
  // The one file left with open braces is a diff hunk kept under a .c name.
  const braces = rows.filter(row => row[0] === 'braces' && !row[2].includes('unclosed=0')).map(row => row[1]);
  assert.deepEqual(braces, ['tools/perf/check-header_ignore_hunks/lib/list_sort.c']);
});

test('kex-scan finds the definitions that the requirements measure, with their conditions', () => {
  // The list is too long for one string, so rows are searched as bytes.
  const defs = scan('defs');
  const row = text => assert.ok(defs.includes(`\n${text}\n`), text);
  row('schedule\tfunction\tkernel/sched/core.c\t6775\t');
  row('task_struct\tstruct\tinclude/linux/sched.h\t778\t');
  row('start_kernel\tfunction\tinit/main.c\t903\t');
  row('handle_mm_fault\tfunction\tmm/memory.c\t6042\t');
  row('handle_mm_fault\tfunction\tinclude/linux/mm.h\t2442\t!defined(CONFIG_MMU)');
  row('do_sys_open\tfunction\tfs/open.c\t1427\t');
  row('sys_open\tfunction\tfs/open.c\t1434\t');
  row('__x64_sys_openat\tfunction\tfs/open.c\t1441\t');
  row('task_is_running\tmacro\tinclude/linux/sched.h\t144\t');
  row('runqueues\tvariable\tkernel/sched/core.c\t120\t');
});

test('kex-scan rejects arguments it does not understand', () => {
  for (const args of [[], ['defs'], ['refs', '.'], ['defs', '--git-dir', 'target/linux.git']]) {
    const result = spawnSync('target/release/kex-scan', args);
    assert.equal(result.status, 2, args.join(' '));
    assert.match(result.stderr.toString(), /^usage: /);
  }
  assert.equal(spawnSync('target/release/kex-scan', ['defs', 'target/no-such-tree']).status, 3);
});

import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import test from 'node:test';

const rev = 'adc218676eef25575469234709c2d87185ca223a';
const run = (...args) => spawnSync('target/release/kex', ['--data', 'target/site/data', ...args], {encoding:'utf8'});

test('kex names the commits that last changed lines, and their mails', () => {
  const releases = readFileSync('target/site/data/releases', 'utf8');
  assert.match(releases, new RegExp(`^v6\\.12\\t${rev}\\t.*\\tlines:\\d+ \\d+ \\d+(\\t|$)`, 'm'));

  // schedule() and the lines after it.
  const log = run('--json', 'log', 'v6.12:kernel/sched/core.c:L6775-L6788');
  assert.equal(log.status, 0, log.stderr);
  const rows = log.stdout.trim().split('\n').map(JSON.parse);
  const covered = rows.flatMap(row => row.lines).reduce((sum, [a, b]) => sum + b - a + 1, 0);
  assert.equal(covered, 14);
  for (const row of rows) {
    assert.equal(row.kind, 'changed-by');
    assert.equal(row.commit, rev);
    assert.match(row.id, /^[0-9a-f]{40}$/);
  }
  // The sample history index knows this commit, so the row carries its mail.
  const extracted = rows[0];
  assert.equal(extracted.id, 'de1474b46d889ee0367f6e71d9adfeb0711e4a8d');
  assert.equal(extracted.subject, 'sched: Extract __schedule_loop()');
  assert.equal(extracted.refs[0].to['message-id'], '20230908162254.999499-4-bigeasy@linutronix.de');
  assert.ok(rows.slice(1).some(row => row.subject === undefined));

  const link = `https://example.org/#/linux/${rev}/kernel/sched/core.c:L6775`;
  const text = run('log', link);
  assert.equal(text.status, 0, text.stderr);
  assert.match(text.stdout, /^[0-9a-f]{40}\t[^\n]*\n\tlines\tL6775\n/);

  assert.equal(run('log', 'v6.12:kernel/sched/core.c:L10598').status, 0);
  assert.equal(run('log', 'v6.12:kernel/sched/core.c:L10599').status, 1);
  // The sample index holds one file.
  assert.equal(run('log', 'v6.12:kernel/sched/fair.c:L1').status, 1);
});

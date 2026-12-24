import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import test from 'node:test';

const rev = 'adc218676eef25575469234709c2d87185ca223a';
const run = (...args) => spawnSync('target/release/kex', ['--data', 'target/site/data', ...args], {encoding:'utf8'});

test('kex reads the history index from the pack of the data directory', () => {
  const releases = readFileSync('target/site/data/releases', 'utf8');
  assert.match(releases, new RegExp(`^v6\\.12\\t${rev}\\t.*\\thistory:\\d+ \\d+ \\d+(\\t|$)`, 'm'));

  const log = run('--json', 'log', 'v6.12:kernel/sched/core.c');
  assert.equal(log.status, 0, log.stderr);
  const rows = log.stdout.trim().split('\n').map(JSON.parse);
  const reworked = rows.find(row => row.id === 'fd03c5b8585562d60f8b597b4332d28f48abfe7d');
  assert.equal(reworked.commit, rev);
  assert.equal(reworked.refs[0].to['message-id'], '20240813224016.051225657@infradead.org');
  assert.ok(rows.at(-1).total >= rows.at(-1).listed);

  const mail = run('--json', 'mail', 'https://lore.kernel.org/all/20240813224016.051225657@infradead.org/');
  assert.equal(mail.status, 0, mail.stderr);
  assert.equal(JSON.parse(mail.stdout.trim().split('\n')[0]).id, reworked.id);

  assert.equal(run('mail', 'v6.12', 'nobody@example.org').status, 1);
  assert.equal(run('commit', 'v6.12', '0000000000000000000000000000000000000000').status, 1);
});

import assert from 'node:assert/strict';
import test from 'node:test';
import {measure, p95, summary, targets} from './perf/run.mjs';

test('p95 is the 95th of 100 ascending samples', () => {
  assert.equal(p95(Array.from({length:100}, (_, i) => 100 - i)), 95);
  assert.equal(p95([3, 1, 2]), 3);
});

test('one round of the measurement harness completes every operation', {timeout:120000}, async () => {
  const report = await measure({rounds:1});
  for (const [name, scenario] of Object.entries(report.scenarios)) {
    assert.deepEqual(scenario.failures, [], name);
    assert.deepEqual(scenario.samples.map(s => s.symbol), targets.map(t => t.symbol), name);
    assert.ok(scenario.samples.every(s => s.ms > 0), name);
  }
  const {first, move} = report.scenarios;
  assert.ok(first.transfer.largest.files['kex.wasm'] > 0);
  assert.equal(move.transfer.max, 0);
  // A full run is 20 rounds, so one round never passes. Five samples on a shared machine say
  // little about a 95th percentile, so the times are judged by `make perf` alone. What does
  // not depend on the machine is judged here: the bytes of the first load, a move without
  // a request, and no failure.
  assert.ok(report.failed.includes('runs'));
  assert.deepEqual(report.failed.filter(name => name !== 'runs' && !name.endsWith('.p95')), []);
  assert.match(summary(report), /初回の転送量/);
});

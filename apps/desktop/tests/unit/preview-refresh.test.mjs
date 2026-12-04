import assert from 'node:assert/strict';
import { test } from 'node:test';
import { schedulePreview } from '../../src/lib/features/environments/preview-refresh.ts';

test('cancelling a pending preview avoids resolving an intermediate edit', async () => {
  const cancel = schedulePreview(async () => assert.fail('resolved a superseded draft'), () => {}, 0);
  cancel();
  const applied = Promise.withResolvers();
  schedulePreview(async () => 'latest', applied.resolve, 0);
  assert.equal(await applied.promise, 'latest');
});

test('a slow previous environment cannot replace a newer preview', async () => {
  const started = Promise.withResolvers();
  const old = Promise.withResolvers();
  const results = [];
  const cancel = schedulePreview(() => {
    started.resolve();
    return old.promise;
  }, value => results.push(value), 0);
  await started.promise;
  cancel();

  const applied = Promise.withResolvers();
  schedulePreview(async () => 'current', value => {
    results.push(value);
    applied.resolve();
  }, 0);
  await applied.promise;
  old.resolve('obsolete');
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(results, ['current']);
});

import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  activeTasks, addEnvironment, defaultRunnerFields, missingProtectedOrigins, moveEnvironment,
  newRunId, progressPercent, removeEnvironment, requestCountLabel, RUN_LIMITS, validateRunnerForm,
} from '../../src/lib/features/runner/runner.ts';

test('runner form uses Core defaults and validates every bounded field', () => {
  assert.deepEqual(validateRunnerForm(defaultRunnerFields()), {
    numbers: { iterations: 1, delayMs: 0, concurrency: 1, retries: 0, retryDelayMs: 0 }, errors: {},
  });
  const invalid = validateRunnerForm({ iterations: '0', delayMs: '3600001', concurrency: '33', retries: '11', retryDelayMs: '-1' });
  assert.equal(invalid.numbers, null);
  assert.deepEqual(Object.keys(invalid.errors).sort(), ['concurrency', 'delayMs', 'iterations', 'retries', 'retryDelayMs']);
  for (const bad of ['', '1.5', '-1', '1e2', ' 2.0', 'x', '10001']) {
    assert.ok(validateRunnerForm({ ...defaultRunnerFields(), iterations: bad }).errors.iterations, bad);
  }
  assert.equal(validateRunnerForm({ ...defaultRunnerFields(), iterations: '10000', delayMs: '3600000', concurrency: '32', retries: '10', retryDelayMs: '3600000' }).numbers?.iterations, 10000);
  assert.equal(RUN_LIMITS.tasks, 100_000);
});

test('a dataset replaces iterations and invalid iteration text cannot block a dataset run', () => {
  const validation = validateRunnerForm({ ...defaultRunnerFields(), iterations: 'bad', delayMs: '10' }, true);
  assert.deepEqual(validation.errors, {});
  assert.equal(validation.numbers?.iterations, 1);
  assert.equal(validation.numbers?.delayMs, 10);
});

test('environment selection is unique, ordered and capped at 32', () => {
  let selected = [];
  for (let index = 0; index < 35; index++) selected = addEnvironment(selected, `env-${index}`);
  assert.equal(selected.length, 32);
  assert.equal(selected[0], 'env-0');
  assert.equal(selected.at(-1), 'env-31');
  assert.deepEqual(addEnvironment(selected, 'env-0'), selected);
  assert.deepEqual(removeEnvironment(selected, 'env-5').length, 31);
  const moved = moveEnvironment(selected, 'env-3', -1);
  assert.equal(moved[2], 'env-3');
  assert.equal(moved[3], 'env-2');
  assert.deepEqual(moveEnvironment(selected, 'env-0', -1), selected);
  assert.deepEqual(moveEnvironment(selected, 'env-31', 1), selected);
});

test('protected approvals require every origin from the preview and include unresolved environments', () => {
  assert.deepEqual(
    missingProtectedOrigins({ dev: ['https://a.test', 'https://b.test'], qa: ['https://c.test'] }, ['dev', 'qa'], { dev: ['https://a.test'], qa: ['https://c.test'] }),
    [{ environment: 'dev', origins: ['https://b.test'] }],
  );
  assert.deepEqual(
    missingProtectedOrigins({ dev: ['https://a.test'] }, ['dev', 'qa'], { dev: ['https://a.test'] }),
    [{ environment: 'qa', origins: [] }],
  );
  assert.deepEqual(
    missingProtectedOrigins({ dev: ['https://a.test'] }, ['dev'], { dev: ['https://a.test'] }),
    [],
  );
});

test('progress helpers stay bounded and run identifiers match the backend contract', () => {
  assert.equal(activeTasks({ planned: 4, started: 2, executed: 1, passed: 1, failed: 0, errors: 0, cancelled: 0 }), 1);
  assert.equal(progressPercent({ planned: 4, started: 2, executed: 1, passed: 1, failed: 0, errors: 0, cancelled: 0 }), 25);
  assert.equal(progressPercent({ planned: 0, started: 0, executed: 0, passed: 0, failed: 0, errors: 0, cancelled: 0 }), 0);
  assert.equal(progressPercent({ planned: 2, started: 2, executed: 2, passed: 2, failed: 0, errors: 0, cancelled: 0 }), 100);
  assert.match(newRunId(), /^[A-Za-z0-9_-]{1,128}$/);
  assert.equal(requestCountLabel(1), '1 request');
  assert.equal(requestCountLabel(3), '3 requests');
});

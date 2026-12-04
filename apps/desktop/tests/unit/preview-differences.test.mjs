import assert from 'node:assert/strict';
import { test } from 'node:test';
import { variableDifference } from '../../src/lib/features/environments/preview-differences.ts';

const base = { name: 'test', value: 'public', scope: 'environment', path: 'local.yml', secret: false, missing: false };

test('request preview explains value, source, reference and availability differences', () => {
  assert.equal(variableDifference(base, { ...base, path: 'qa.yml' }), null);
  assert.deepEqual(variableDifference(base, { ...base, value: '' }),
    { label: 'Value differs', valueChanged: true, sourceChanged: false });
  assert.deepEqual(variableDifference(base, { ...base, scope: 'collection' }),
    { label: 'Source differs', valueChanged: false, sourceChanged: true });
  assert.deepEqual(variableDifference({ ...base, scope: 'folder' }, { ...base, scope: 'folder', path: 'other.yml' }),
    { label: 'Source differs', valueChanged: false, sourceChanged: true });
  assert.deepEqual(variableDifference(base, { ...base, scope: 'collection', value: 'changed' }),
    { label: 'Value differs', valueChanged: true, sourceChanged: true });
  assert.deepEqual(variableDifference(base, { ...base, scope: null, path: null, value: null, missing: true }),
    { label: 'Missing value', valueChanged: true, sourceChanged: true });
  assert.deepEqual(variableDifference(base, undefined),
    { label: 'Reference differs', valueChanged: true, sourceChanged: false });
});

test('request preview compares secret setup and availability without comparing secret values', () => {
  const secret = { ...base, secret: true, value: null };
  assert.deepEqual(variableDifference(base, secret),
    { label: 'Secret setup differs', valueChanged: true, sourceChanged: false });
  assert.equal(variableDifference(secret, { ...secret, path: 'qa.yml' }), null);
  assert.equal(variableDifference(secret, { ...secret, value: 'redacted by the preview', path: 'qa.yml' }), null);
  assert.deepEqual(variableDifference(secret, { ...secret, missing: true }),
    { label: 'Missing value', valueChanged: true, sourceChanged: false });
  assert.deepEqual(variableDifference(base, { ...secret, missing: true }),
    { label: 'Missing value', valueChanged: true, sourceChanged: false });
});

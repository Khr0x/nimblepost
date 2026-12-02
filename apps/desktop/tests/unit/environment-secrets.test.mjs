import assert from 'node:assert/strict';
import { test } from 'node:test';
import { environmentSecrets } from '../../src/lib/features/environments/secrets.ts';

test('checkout keeps only supplied values still declared as enabled secrets', () => {
  const declarations = [
    { name: 'added', secret: true }, { name: 'unchanged', secret: true },
    { name: 'public' }, { name: 'disabled', secret: true, disabled: true },
  ];
  const supplied = { removed: 'old', unchanged: 'keep', public: 'old', disabled: 'old' };
  assert.deepEqual(environmentSecrets(declarations, supplied), {
    names: ['added', 'unchanged'], values: { unchanged: 'keep' },
  });
  assert.deepEqual(environmentSecrets([], supplied), { names: [], values: {} });
  assert.deepEqual(environmentSecrets(declarations).values, {});
});

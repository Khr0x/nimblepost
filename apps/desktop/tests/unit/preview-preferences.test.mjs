import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readPreviewPreferences, savePreviewPreferences } from '../../src/lib/features/environments/preview-preferences.ts';

test('request preview restores its size and comparison from the local profile', t => {
  const original = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  t.after(() => {
    if (original) Object.defineProperty(globalThis, 'localStorage', original);
    else delete globalThis.localStorage;
  });
  const storage = new Map();
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: key => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, value),
  } });

  const defaults = { compare: null, preferWide: false, preferredWidth: null };
  assert.deepEqual(readPreviewPreferences(), defaults);

  for (const compare of ['QA', '']) {
    const preferences = { compare, preferWide: true, preferredWidth: 560 };
    savePreviewPreferences(preferences);
    assert.deepEqual(readPreviewPreferences(), preferences);
  }

  storage.set('nimblepost.requestPreview', '{"compare":4,"preferWide":"yes","preferredWidth":900}');
  assert.deepEqual(readPreviewPreferences(), { ...defaults, preferredWidth: 840 });
  storage.set('nimblepost.requestPreview', '{');
  assert.deepEqual(readPreviewPreferences(), defaults);
});

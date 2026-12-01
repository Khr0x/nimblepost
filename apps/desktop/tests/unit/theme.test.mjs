import assert from 'node:assert/strict';
import { test } from 'node:test';
import { applyAppearance, readAppearance, resolveScheme, saveAppearance } from '../../src/lib/layout/theme.ts';

test('appearance restores the legacy mode and persists mode and palette independently', (t) => {
  const originalStorage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  t.after(() => {
    if (originalStorage) Object.defineProperty(globalThis, 'localStorage', originalStorage);
    else delete globalThis.localStorage;
  });

  const values = new Map();
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: key => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
  } });

  assert.deepEqual(readAppearance(), { mode: 'dark', palette: 'nimble' });
  values.set('nimblepost.theme', 'light');
  assert.deepEqual(readAppearance(), { mode: 'light', palette: 'nimble' });
  saveAppearance({ mode: 'system', palette: 'ocean' });
  assert.deepEqual(readAppearance(), { mode: 'system', palette: 'ocean' });
  values.set('nimblepost.palette', 'invalid');
  assert.deepEqual(readAppearance(), { mode: 'system', palette: 'nimble' });
  values.set('nimblepost.theme', 'invalid');
  values.set('nimblepost.palette', 'violet');
  assert.deepEqual(readAppearance(), { mode: 'dark', palette: 'violet' });

  Object.defineProperty(globalThis, 'localStorage', { configurable: true, get() { throw new Error('Storage blocked'); } });
  assert.deepEqual(readAppearance(), { mode: 'dark', palette: 'nimble' });
  t.mock.method(console, 'warn', () => {});
  assert.doesNotThrow(() => saveAppearance({ mode: 'light', palette: 'violet' }));
});

test('system follows the reported scheme and only changes the document attributes that differ', (t) => {
  const originalDocument = Object.getOwnPropertyDescriptor(globalThis, 'document');
  t.after(() => {
    if (originalDocument) Object.defineProperty(globalThis, 'document', originalDocument);
    else delete globalThis.document;
  });
  const changes = [];
  const dataset = new Proxy({}, {
    set(target, key, value) {
      changes.push(key);
      return Reflect.set(target, key, value);
    },
  });
  Object.defineProperty(globalThis, 'document', {
    configurable: true, value: { documentElement: { dataset } },
  });

  assert.equal(resolveScheme('dark', false), 'dark');
  assert.equal(resolveScheme('light', true), 'light');
  applyAppearance(resolveScheme('system', true), 'ocean');
  applyAppearance(resolveScheme('system', true), 'ocean');
  applyAppearance(resolveScheme('system', false), 'ocean');
  applyAppearance(resolveScheme('system', false), 'violet');
  assert.deepEqual(changes, ['theme', 'palette', 'theme', 'palette']);
  assert.deepEqual(dataset, { theme: 'light', palette: 'violet' });
});

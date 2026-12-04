import assert from 'node:assert/strict';
import { test } from 'node:test';
import { defaultsProvenance, editableDefaults, refreshDefaultsTabs, refreshDescendantDefaults } from '../../src/lib/features/collections/defaults.ts';

const emptyShared = { options: [], scripts: [], tests: [] };

test('structurally invalid defaults stay retained and cannot receive structured field edits', () => {
  assert.equal(editableDefaults({}), true);
  assert.equal(editableDefaults({request:{headers:[],foreign:'keep'}}), true);
  for (const request of [null,[], 'invalid',15,true]) assert.equal(editableDefaults({request}), false);
});

test('defaults provenance distinguishes case-insensitive header suppression from disabled variables', () => {
  const ancestors = [{ ...emptyShared, path: 'opencollection.yml', headers: [{ name: 'X-Key', disabled: false }, { name: 'X-Repeat', disabled: false }, { name: 'x-repeat', disabled: true }], variables: [{ name: 'token', disabled: false }, { name: 'Token', disabled: false }], auth: 'bearer' },
    { ...emptyShared, path: 'parent/folder.yml', headers: [], variables: [{ name: 'token', disabled: false }], auth: 'inherit' }];
  const value = { request: { headers: [{ name: 'x-key', disabled: true, value: 'SECRET' }], variables: [{ name: 'token', disabled: true }, { name: 'Token', value: 'PRIVATE' }], auth: 'inherit' } };
  const rows = defaultsProvenance(ancestors, 'parent/child/folder.yml', value);
  assert.equal(rows.find(row => row.name === 'X-Key').state, 'overridden');
  assert.equal(rows.find(row => row.name === 'x-key').state, 'suppressed');
  assert.equal(rows.find(row => row.name === 'X-Repeat').state, 'inherited');
  assert.equal(rows.find(row => row.name === 'x-repeat').state, 'disabled');
  assert.equal(rows.find(row => row.name === 'token' && row.path === 'parent/folder.yml').state, 'inherited');
  assert.equal(rows.find(row => row.name === 'Token' && row.path === 'opencollection.yml').state, 'overridden');
  assert.equal(rows.find(row => row.section === 'Auth').state, 'inherited');
  assert.ok(!JSON.stringify(rows).includes('SECRET') && !JSON.stringify(rows).includes('PRIVATE'));
  assert.equal(ancestors[0].headers[0].name, 'X-Key');
});

test('defaults provenance keeps duplicate rows and reports explicit auth overrides without values', () => {
  const source = { ...emptyShared, path: 'opencollection.yml', headers: [], variables: [], auth: 'basic' };
  const rows = defaultsProvenance([source], 'folder/folder.yml', { request: { headers: [{name:'X',value:'1'}, {name:'X',value:'2'}], auth: {type:'apikey',value:'private'} } });
  assert.equal(rows.filter(row => row.name === 'X' && row.state === 'local').length, 2);
  assert.equal(rows.find(row => row.name === 'basic').state, 'overridden');
  assert.equal(rows.find(row => row.name === 'apikey').state, 'local');
  assert.deepEqual(defaultsProvenance([], 'opencollection.yml', {}), []);
  assert.doesNotThrow(() => defaultsProvenance([], 'folder.yml', {request:{headers:'retained invalid field',variables:[null]}}));
});

test('sources track overridden options and additive hooks and assertions without values', () => {
  const source = {
    path: 'opencollection.yml', headers: [], variables: [], auth: null,
    options: ['timeout', 'followRedirects'], scripts: ['before-request'],
    tests: [{ name: 'response.status', disabled: false }],
  };
  const rows = defaultsProvenance([source], 'orders/folder.yml', {
    request: {
      settings: { http: { timeout: 0, followRedirects: false } },
      scripts: [{ type: 'before-request', code: 'PRIVATE_SCRIPT' }],
    },
    extensions: { nimblepost: { assertions: [
      { expression: 'response.headers.Content-Type', value: 'PRIVATE_VALUE', disabled: true },
    ] } },
  });
  assert.deepEqual(rows.map(({ name, state }) => [name, state]), [
    ['Timeout', 'inherited'], ['Follow redirects', 'overridden'],
    ['before-request', 'inherited'], ['response.status', 'inherited'],
    ['Follow redirects', 'local'], ['before-request', 'local'],
    ['response.headers.Content-Type', 'disabled'],
  ]);
  assert.ok(!JSON.stringify(rows).includes('PRIVATE'));
});

test('external changes reload clean collection and folder Defaults in sequence', async () => {
  const reads = [];
  const tab = (folder, name) => ({ folder, dirty: false, editor: { async refreshFromDisk() {
    reads.push('start ' + name);
    await Promise.resolve();
    reads.push('end ' + name);
  } } });
  await refreshDefaultsTabs([tab('', 'collection'), {folder: 'empty', dirty: false}, tab('folder', 'folder')]);
  assert.deepEqual(reads, ['start collection', 'end collection', 'start folder', 'end folder']);
});

test('external changes refresh the sources of dirty folders and keep all dirty revisions', async () => {
  const reads = [];
  const tabs = ['', 'child', 'child/items'].map(folder => ({
    folder, dirty: true,
    editor: {
      async refreshFromDisk() { assert.fail('The draft must be kept'); },
      async refreshSources() { reads.push(folder); }
    }
  }));
  await refreshDefaultsTabs(tabs);
  assert.deepEqual(reads, ['child', 'child/items']);
});

test('saving Defaults refreshes only descendant Sources reads and runs each read in order', async () => {
  const reads = [];
  const folders = ['', 'team', 'team/users', 'team/users/admin', 'team-old', 'team-old/users'];
  const tabs = folders.map(folder => ({ folder, dirty: true, editor: { async refreshSources() {
    reads.push('start ' + folder);
    await Promise.resolve();
    reads.push('end ' + folder);
  } } }));
  const expected = folders => folders.flatMap(folder => ['start ' + folder, 'end ' + folder]);

  await refreshDescendantDefaults('team', tabs);
  assert.deepEqual(reads.splice(0), expected(['team/users', 'team/users/admin']));
  await refreshDescendantDefaults('', tabs);
  assert.deepEqual(reads, expected(folders.slice(1)));
});

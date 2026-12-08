import assert from 'node:assert/strict';
import { test } from 'node:test';
import { comparableRequestDocument, untitledDraft, discardUntitledTab, followRequestMove, refreshTabDraft, refreshExternalTab } from '../../src/lib/features/requests/request-tabs.ts';
import { draftFrom, editDraft } from '../../src/lib/features/requests/draft.ts';

test('verified moves keep independent edits and leave conflicting renames for recovery', () => {
  const source = { name: 'Original', revision: 1, document: { info: { name: 'Original' }, http: { url: 'https://example.com' } } };
  const renamed = { ...source, name: 'Moved', revision: 2, document: { ...source.document, info: { name: 'Moved' } } };
  const tab = { path: 'old.yml', source, draft: draftFrom(source) };
  editDraft(tab.draft, ['http', 'url'], 'https://example.com/edited');
  assert.equal(followRequestMove(tab, 'new.yml', renamed), true);
  assert.equal(tab.path, 'new.yml');
  assert.equal(tab.draft.value.info.name, 'Moved');
  assert.equal(tab.draft.value.http.url, 'https://example.com/edited');
  assert.equal(tab.draft.revision, 2);
  const conflicting = { path: 'old.yml', source, draft: draftFrom(source) };
  editDraft(conflicting.draft, ['info', 'name'], 'Local rename');
  assert.equal(followRequestMove(conflicting, 'new.yml', renamed), false);
  assert.equal(conflicting.draft.value.info.name, 'Local rename');
});

test('Untitled starts in memory and independent tabs retain their own edits', () => {
  const first = untitledDraft();
  const second = untitledDraft();
  assert.equal(first.revision, 0);
  assert.equal(first.value.info.name, 'Untitled');
  assert.deepEqual(first.edits, []);
  editDraft(first, ['http', 'url'], 'https://example.com/one');
  editDraft(second, ['http', 'headers'], [{ name: 'Accept', value: 'application/json' }]);
  assert.equal(second.value.http.url, '');
  assert.equal(first.value.http.headers, undefined);
});

test('discarding an imported request also clears a partially read response', () => {
  const draft = untitledDraft();
  editDraft(draft, ['info', 'name'], 'Imported cURL');
  editDraft(draft, ['http', 'url'], 'http://127.0.0.1/items');
  const tab = {id: 1, root: '/local', path: '', source: null, draft, environment: '', baseUrl: '',
    response: {id: 5, status: 200, bodyBytes: 128 * 1024}, body: 'partial', offset: 64 * 1024,
    decoder: new TextDecoder(), responseDraft: comparableRequestDocument(draft.value), recoveryNotice: 'Recovered draft'};
  discardUntitledTab(tab);
  assert.deepEqual(tab.draft, untitledDraft());
  assert.equal(tab.response, null);
  assert.equal(tab.body, '');
  assert.equal(tab.offset, 0);
  assert.equal(tab.decoder, undefined);
  assert.equal(tab.responseDraft, undefined);
  assert.equal(tab.recoveryNotice, '');
});

test('external refresh reloads clean tabs and preserves edited drafts, including format-only changes', () => {
  const source = { name: 'List', method: 'GET', url: 'https://example.com', revision: 1, diagnostics: [], document: { info: { name: 'List', type: 'http' }, http: { method: 'GET', url: 'https://example.com' }, foreign: { keep: true } } };
  const clean = { source, draft: draftFrom(source), response: { status: 200 }, body: 'old response', offset: 20 };
  const edited = { source, draft: draftFrom(source) };
  editDraft(edited.draft, ['http', 'url'], 'https://example.com/draft');
  const savedDraft = structuredClone(edited.draft);
  const fresh = { ...source, revision: 0, document: { ...source.document, http: { method: 'POST', url: 'https://example.com/external' } } };
  assert.equal(refreshExternalTab(clean, { request: fresh, changed: true }), true);
  assert.equal(clean.draft.value.http.method, 'POST');
  assert.equal(clean.draft.value.foreign.keep, true);
  assert.equal(clean.response, null);
  assert.equal(refreshExternalTab(edited, { request: fresh, changed: true }), false);
  assert.deepEqual(edited.draft, savedDraft);
  assert.equal(edited.source, source);
  assert.match(edited.externalChange, /preserved/);
  assert.equal(refreshExternalTab(edited, { request: source, changed: true }), false, 'Comment-only edits cannot silently rebase the draft');
  assert.ok(edited.externalChange);
  assert.equal(refreshExternalTab(edited, { request: source, changed: false }), false);
  assert.equal(edited.externalChange, '', 'A reverted external change clears the conflict');
});

test('refreshing an expired tab revision preserves edits and refuses external changes', () => {
  const source = { name: 'List', method: 'GET', url: 'https://example.com', revision: 1, diagnostics: [], document: { info: { name: 'List' }, http: { method: 'GET', url: 'https://example.com' } } };
  source.sourceDocument = JSON.stringify(source.document);
  const draft = draftFrom(source);
  editDraft(draft, ['http', 'params'], [{ name: 'limit', value: '25', type: 'query' }]);
  const tab = { source, draft };
  const refreshed = refreshTabDraft(tab, { ...source, revision: 15 });
  assert.equal(refreshed.revision, 15);
  assert.deepEqual(refreshed.edits, draft.edits);
  assert.equal(refreshed.value.http.params[0].name, 'limit');
  const external = { ...source.document, external: true };
  assert.throws(() => refreshTabDraft(tab, { ...source, document: external, sourceDocument: JSON.stringify(external) }), /changed on disk/);
  assert.equal(draft.revision, 1);
});

test('bundled refresh keeps a response after a sibling edit and clears it after an edit to its own request', () => {
  const source = { name: 'Alpha', method: 'GET', url: 'https://example.com/alpha', revision: 1,
    diagnostics: [], document: { info: { name: 'Alpha' }, http: { url: 'https://example.com/alpha' } } };
  const response = { status: 200, bodyBytes: 7 };
  const decoder = new TextDecoder();
  const tab = { source, draft: draftFrom(source), response, body: 'payload', offset: 7, decoder };
  const fresh = { ...source, revision: 0 };
  assert.equal(refreshExternalTab(tab, { request: fresh, changed: true, contentChanged: false }, { bundled: true }), true);
  assert.equal(tab.draft.revision, 0);
  assert.equal(tab.response, response);
  assert.equal(tab.body, 'payload');
  assert.equal(tab.offset, 7);
  assert.equal(tab.decoder, decoder);

  editDraft(tab.draft, ['http', 'url'], 'https://example.com/draft');
  assert.equal(refreshExternalTab(tab, { request: fresh, changed: true, contentChanged: false }, { bundled: true }), false);
  assert.equal(tab.draft.value.http.url, 'https://example.com/draft');
  assert.match(tab.externalChange, /preserved/);
  assert.equal(tab.response, response);

  tab.draft = draftFrom(fresh);
  const changed = { ...fresh, document: { ...fresh.document, http: { url: 'https://example.com/external' } } };
  assert.equal(refreshExternalTab(tab, { request: changed, changed: true, contentChanged: true }, { bundled: true }), true);
  assert.equal(tab.response, null);
  assert.equal(tab.body, '');
  assert.equal(tab.offset, 0);
});

test('reopening applies the same response invalidation as the watcher and installs the fresh revision', () => {
  const source = { name: 'Alpha', revision: 1, diagnostics: [],
    document: { http: { url: 'https://example.com/alpha' } } };
  const response = { id: 3, status: 200 };
  for (const bundled of [false, true]) {
    const tab = { source, draft: draftFrom(source), response, body: 'old payload', offset: 11, decoder: new TextDecoder() };
    const read = { ...source, revision: 2 };
    assert.ok(refreshExternalTab(tab, { request: read, changed: bundled, contentChanged: false }, { bundled, reopen: true }));
    assert.equal(tab.draft.revision, 2);
    assert.equal(tab.response, response);
    assert.equal(tab.body, 'old payload');

    const changed = { ...read, revision: 3, document: { http: { url: 'https://example.com/beta' } } };
    assert.ok(refreshExternalTab(tab, { request: changed, changed: true, contentChanged: true }, { bundled, reopen: true }));
    assert.equal(tab.draft.revision, 3);
    assert.equal(tab.draft.value.http.url, 'https://example.com/beta');
    assert.equal(tab.response, null);
    assert.equal(tab.body, '');
    assert.equal(tab.offset, 0);
    assert.equal(tab.decoder, undefined);
  }
});

test('reactivating an edited tab keeps its original revision and checks physical changes', () => {
  const source = { name: 'Alpha', revision: 10, diagnostics: [],
    document: { http: { url: 'https://example.com/alpha' } } };
  for (const bundled of [false, true]) {
    const tab = { source, draft: draftFrom(source), response: null };
    editDraft(tab.draft, ['http', 'url'], 'https://example.com/editor');
    const original = structuredClone(tab.draft);
    const inspected = { request: { ...source, revision: 0 }, contentChanged: false };

    assert.equal(refreshExternalTab(tab, { ...inspected, changed: false }, { bundled, reopen: true }), false);
    assert.equal(tab.externalChange, '');
    assert.deepEqual(tab.draft, original);

    assert.equal(refreshExternalTab(tab, { ...inspected, changed: true }, { bundled, reopen: true }), false);
    assert.match(tab.externalChange, /changed outside NimblePost/);
    assert.deepEqual(tab.draft, original);

    refreshExternalTab(tab, { ...inspected, changed: null }, { bundled });
    assert.match(tab.externalChange, /changed outside NimblePost/);
    refreshExternalTab(tab, { ...inspected, changed: null }, { bundled, reopen: true });
    assert.match(tab.externalChange, /revision expired/);
    assert.deepEqual(tab.draft, original);
  }
});

test('reloading an edited request clears stale responses and keeps responses after sibling-only changes', () => {
  const source = { name: 'Alpha', revision: 4, diagnostics: [], document: { http: { url: 'https://example.com/alpha' } } };
  const response = { id: 8, status: 200 };
  for (const { bundled, contentChanged, sentEditedDraft } of [
    { bundled: false, contentChanged: true },
    { bundled: true, contentChanged: true },
    { bundled: true, contentChanged: false },
    { bundled: true, contentChanged: false, sentEditedDraft: true },
  ]) {
    const decoder = new TextDecoder();
    const tab = { source, draft: draftFrom(source), response, body: 'first response', offset: 14, decoder, externalChange: 'Conflict' };
    editDraft(tab.draft, ['http', 'url'], 'https://example.com/draft');
    if (sentEditedDraft) tab.responseDraft = comparableRequestDocument(tab.draft.value);
    const url = contentChanged ? 'https://example.com/disk' : source.document.http.url;
    const fresh = { ...source, revision: 6, document: { http: { url } } };

    assert.ok(refreshExternalTab(tab, { request: fresh, changed: true, contentChanged }, { bundled, discardEdits: true }));
    assert.equal(tab.draft.revision, 6);
    assert.equal(tab.draft.value.http.url, url);
    assert.deepEqual(tab.draft.edits, []);
    assert.equal(tab.externalChange, '');
    const stale = contentChanged || sentEditedDraft;
    assert.equal(tab.response, stale ? null : response);
    assert.equal(tab.body, stale ? '' : 'first response');
    assert.equal(tab.offset, stale ? 0 : 14);
    assert.equal(tab.decoder, stale ? undefined : decoder);
  }
});

test('reloading a bundled sibling keeps the response of the sent and saved query despite object key order', () => {
  const sent = {info: {name: 'Alpha'}, http: {method: 'GET', url: '/alpha',
    params: [{type: 'query', name: 'mode', value: 'one'}, {type: 'query', name: 'mode', value: 'two'}]}};
  const view = {name: 'Alpha', revision: 8, diagnostics: [], document: {
    http: {method: 'GET', params: [{name: 'mode', type: 'query', value: 'one'}, {name: 'mode', type: 'query', value: 'two'}], url: '/alpha'},
    info: {name: 'Alpha'}
  }};
  const tab = {source: view, draft: draftFrom(view), responseDraft: comparableRequestDocument(sent),
    response: {status: 200}, body: 'saved payload', offset: 13};
  assert.notEqual(JSON.stringify(sent), JSON.stringify(view.document));
  assert.notEqual(comparableRequestDocument(sent), comparableRequestDocument({...view.document,
    http: {...view.document.http, params: [...view.document.http.params].reverse()}}), 'Array order still affects requests');

  editDraft(tab.draft, ['http', 'url'], '/another');
  assert.ok(refreshExternalTab(tab, {request: {...view, revision: 9}, changed: true, contentChanged: false}, {bundled: true, discardEdits: true}));
  assert.equal(tab.response.status, 200);
  assert.equal(tab.body, 'saved payload');
  assert.equal(tab.offset, 13);
  assert.equal(tab.draft.value.http.url, '/alpha');
  assert.deepEqual(tab.draft.edits, []);
});

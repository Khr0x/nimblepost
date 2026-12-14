import assert from 'node:assert/strict';
import { test } from 'node:test';
import { captureRecovery, restoreRecovery, recoverAsUntitled, detachMissingCollectionRequests } from '../../src/lib/features/requests/recovery.ts';
import { proposalLocation, discardUntitledTab, untitledDraft, refreshTabDraft, refreshExternalTab } from '../../src/lib/features/requests/request-tabs.ts';
import { draftFrom, editDraft } from '../../src/lib/features/requests/draft.ts';

const owner = { root: '/tmp/api', requests: ['saved.yml'], environments: ['local'] };
const source = { name: 'Saved', method: 'GET', url: 'https://example.com', revision: 42, diagnostics: [], document: { info: { name: 'Saved', type: 'http' }, http: { method: 'GET', url: 'https://example.com', headers: [{ name: 'X-Demo', value: '{{token}}' }] }, foreign: { keep: true } } };
source.sourceDocument = JSON.stringify(source.document);
function tab(id, path = '') {
  return { id, root: owner.root, path, source: path ? source : null, draft: path ? draftFrom(source) : untitledDraft(), environment: 'local', baseUrl: 'transient-override', response: { headers: ['sensitive-response'] }, body: 'sensitive-response', offset: 50, secrets: { token: 'execution-secret' } };
}

test('recovery keeps tab order, active draft, full configuration and environment without runtime data', () => {
  const saved = tab(1, 'saved.yml'), unsaved = tab(2);
  saved.decoder = new TextDecoder();
  saved.decoder.decode(Uint8Array.of(0xf0), { stream: true });
  editDraft(saved.draft, ['http', 'url'], 'https://example.com/pending');
  editDraft(unsaved.draft, ['http', 'body'], { type: 'json', data: '{"hello":true}' });
  const activeDraft = structuredClone(unsaved.draft);
  editDraft(activeDraft, ['info', 'name'], 'Active draft');
  const snapshot = captureRecovery(1, [saved, unsaved], 2, activeDraft, 'local', false);
  assert.deepEqual(snapshot.tabs.map(tab => tab.id), [1, 2]);
  assert.equal(snapshot.activeTab, 2);
  assert.equal(snapshot.tabs[1].value.info.name, 'Active draft');
  assert.equal(snapshot.tabs[0].value, undefined);
  assert.equal(JSON.parse(snapshot.tabs[0].sourceDocument).foreign.keep, true);
  const bytes = JSON.stringify(snapshot);
  for (const text of ['execution-secret', 'sensitive-response', 'transient-override', 'revision', 'diagnostics', 'decoder']) assert.equal(bytes.includes(text), false);
  activeDraft.value.info.name = 'Later';
  assert.equal(snapshot.tabs[1].value.info.name, 'Active draft', 'Queued backup is a detached copy');
  const restored = restoreRecovery(snapshot, [owner]);
  assert.deepEqual(restored.map(tab => tab.draft.revision), [0, 0]);
  assert.deepEqual(restored[1].draft.edits, snapshot.tabs[1].edits);
  assert.equal(restored[0].environment, 'local');
  const fresh = refreshTabDraft(restored[0], { ...source, revision: 90 });
  assert.equal(fresh.revision, 90);
  assert.equal(fresh.value.http.url, 'https://example.com/pending');
});

test('missing files and conflicts become unsaved copies without losing fields or overwriting the source', () => {
  const saved = tab(1, 'saved.yml');
  const snapshot = captureRecovery(1, [saved], 1, saved.draft, 'local', false);
  const [missing] = restoreRecovery(snapshot, []);
  assert.equal(missing.path, '');
  assert.equal(missing.source, null);
  assert.equal(missing.root, null);
  assert.equal(missing.draft.value.foreign.keep, true);
  assert.ok(missing.draft.edits.length, 'Recovered copy must be protected when closing its tab');
  editDraft(saved.draft, ['http', 'url'], 'https://example.com/edited');
  const document = { ...source.document, foreign: { keep: false } };
  const changed = { ...source, document, sourceDocument: JSON.stringify(document) };
  assert.throws(() => refreshTabDraft(saved, changed), /changed on disk/);
  recoverAsUntitled(saved, 'File changed.');
  assert.equal(saved.path, '');
  assert.equal(saved.draft.value.foreign.keep, true);
  assert.equal(saved.draft.value.http.url, 'https://example.com/edited');
  assert.equal(changed.document.foreign.keep, false);
  assert.deepEqual(captureRecovery(1, [], 0, null, '', false).tabs, []);
});

test('recovery keeps the selected dotenv ID of each tab and honors clearing the active selection', () => {
  const background = { ...tab(1, 'saved.yml'), environment: '', dotenvId: 2 };
  const active = { ...tab(2), environment: '', dotenvId: 8 };
  const selected = captureRecovery(1, [background, active], 2, active.draft, '', false, 0);
  assert.deepEqual(restoreRecovery(selected, [owner]).map(tab => tab.dotenvId), [2, 0]);
  assert.deepEqual(restoreRecovery(selected, []).map(tab => tab.dotenvId), [undefined, undefined]);
  const cleared = captureRecovery(1, [background, active], 2, active.draft, 'local', false, null);
  assert.deepEqual(cleared.tabs.map(tab => tab.dotenvId), [2, undefined]);
  assert.equal(restoreRecovery(cleared, [owner])[1].environment, 'local');
});

test('forgetting a missing collection detaches only its requests and keeps their edits', () => {
  const saved = tab(1, 'saved.yml');
  const unsaved = tab(2);
  const other = { ...tab(3, 'saved.yml'), root: '/tmp/other' };
  const otherBefore = structuredClone(other);
  editDraft(saved.draft, ['http', 'url'], 'https://example.com/pending');
  editDraft(unsaved.draft, ['info', 'name'], 'Unsaved request');
  const unsavedBefore = structuredClone(unsaved.draft);
  const savedValues = structuredClone(saved.draft.value);
  const savedEdits = structuredClone(saved.draft.edits);
  saved.dotenvId = 0;
  detachMissingCollectionRequests([saved, unsaved, other], owner.root);
  assert.deepEqual(other, otherBefore);
  assert.equal(saved.path, '');
  assert.equal(saved.root, null);
  assert.equal(saved.dotenvId, null);
  assert.equal(saved.environment, '');
  assert.deepEqual(saved.draft.value, savedValues);
  assert.deepEqual(saved.draft.edits, savedEdits);
  assert.equal(unsaved.root, null);
  assert.deepEqual(unsaved.draft, unsavedBefore);
  const snapshot = captureRecovery(1, [saved, unsaved, other], 1, saved.draft, '', false);
  const [restored] = restoreRecovery(snapshot, [{ ...owner, root: other.root }]);
  assert.deepEqual(restored.draft.value, savedValues);
  assert.deepEqual(restored.draft.edits, savedEdits);
});

test('recovery distinguishes original integers that round to the same JavaScript number', () => {
  const saved = tab(1, 'saved.yml');
  const exact = '{"info":{"type":"http","name":"Saved","seq":9007199254740993},"http":{"method":"GET","url":"https://example.com"}}';
  const view = { ...source, sourceDocument: exact, document: JSON.parse(exact) };
  saved.source = view;
  saved.draft = draftFrom(view);
  editDraft(saved.draft, ['http', 'url'], 'https://example.com/pending');
  const snapshot = captureRecovery(1, [saved], 1, saved.draft, 'local', false);
  assert.equal(snapshot.tabs[0].sourceDocument, exact);
  const [restored] = restoreRecovery(snapshot, [owner]);
  assert.equal(refreshTabDraft(restored, view).value.http.url, 'https://example.com/pending');
  const changed = exact.replace('9007199254740993', '9007199254740992');
  assert.deepEqual(JSON.parse(exact), JSON.parse(changed));
  assert.throws(() => refreshTabDraft(restored, { ...view, sourceDocument: changed }), /changed on disk/);
  const [orphan] = restoreRecovery(snapshot, []);
  assert.equal(orphan.path, '');
  assert.equal(orphan.draft.sourceDocument, exact);
  assert.equal(orphan.draft.value.http.url, 'https://example.com/pending');
});

test('a legacy edited snapshot opens as a copy and retains its edits', () => {
  const value = { ...source.document, http: { ...source.document.http, url: 'https://example.com/pending' } };
  const request = { id: 1, root: owner.root, path: 'saved.yml', environment: 'local', value, source: source.document };
  const edited = { ...request, edits: [{ path: ['http', 'url'], value: value.http.url }] };
  const snapshot = { version: 1, workspaceId: 1, activeTab: 1, home: false, tabs: [edited] };
  const [restored] = restoreRecovery(snapshot, [owner]);
  assert.equal(restored.path, '');
  assert.equal(restored.draft.value.http.url, value.http.url);
  assert.match(restored.recoveryNotice, /original revision could not be verified/);
  const [clean] = restoreRecovery({ ...snapshot, tabs: [{ ...request, edits: [] }] }, [owner]);
  assert.equal(clean.path, 'saved.yml');
  assert.ok(clean.restored);
});

test('activating a recovered background draft clears a stale conflict only after checking its exact source', () => {
  const saved = tab(1, 'saved.yml');
  const active = tab(2);
  editDraft(saved.draft, ['http', 'url'], 'https://example.com/pending');
  const snapshot = captureRecovery(1, [saved, active], 2, active.draft, 'local', false);
  const document = { ...source.document, foreign: { keep: false } };
  const changed = { ...source, document, sourceDocument: JSON.stringify(document), revision: 0 };

  for (const bundled of [false, true]) {
    const [restored] = restoreRecovery(snapshot, [owner]);
    refreshExternalTab(restored, { request: changed, changed: null, contentChanged: null }, { bundled });
    assert.match(restored.externalChange, /changed outside NimblePost/);
    assert.throws(() => refreshTabDraft(restored, { ...changed, revision: 90 }), /changed on disk/);
    assert.ok(restored.restored);
    assert.equal(restored.draft.revision, 0);

    const fresh = { ...source, revision: 91 };
    refreshExternalTab(restored, { request: source, changed: null, contentChanged: null }, { bundled });
    refreshTabDraft(restored, fresh);
    assert.equal(restored.externalChange, '');
    assert.equal(restored.restored, false);
    assert.equal(restored.source, fresh);
    assert.equal(restored.draft.revision, 91);
    assert.equal(restored.draft.value.http.url, 'https://example.com/pending');
    assert.deepEqual(restored.draft.edits, snapshot.tabs[0].edits);
  }
});

test('a proposed folder stays tied to the original collection after recovery until saved or discarded', () => {
  const item = tab(1);
  item.suggestedFolder = 'users/qa';
  const snapshot = captureRecovery(1, [item], 1, item.draft, '', false);
  const [restored] = restoreRecovery(snapshot, [owner]);
  assert.deepEqual(proposalLocation(restored), {root: owner.root, folder: 'users/qa'});
  assert.deepEqual(proposalLocation(restoreRecovery(snapshot, [])[0]), {root: null, folder: 'users/qa'});
  assert.equal(proposalLocation({...restored, path: 'saved.yml'}), undefined);
  discardUntitledTab(restored);
  assert.equal(proposalLocation(restored), undefined);
});

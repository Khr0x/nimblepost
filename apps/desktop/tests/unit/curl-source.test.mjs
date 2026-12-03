import assert from 'node:assert/strict';
import { test } from 'node:test';
import { redo, undo } from '@codemirror/commands';
import { CURL_BODY_PAGE_SIZE, createCurlSource, curlBodyPage, pasteCurlSource } from '../../src/lib/features/requests/curl-source.ts';

test('cURL undo and redo preserve the exact bytes of pastes and edits', () => {
  const mixed = "curl --data-raw 'first\r\nsecond\rthird\nlast' https://example.test";
  const lf = mixed.replace(/\r\n?/g, '\n');
  let state = createCurlSource();
  const dispatch = transaction => { state = transaction.state; };
  const paste = (from, to, insert) => {
    dispatch(state.update({ selection: { anchor: from, head: to } }));
    dispatch(pasteCurlSource(state, insert));
  };
  const history = (command, expected) => {
    assert.ok(command({ state, dispatch }));
    assert.equal(state.sliceDoc(), expected);
  };

  paste(0, 0, mixed);
  assert.equal(state.sliceDoc(), mixed);
  dispatch(state.update({ changes: { from: 4, insert: '.exe' }, userEvent: 'input.type' }));
  history(undo, mixed);
  paste(0, state.doc.length, lf);
  history(undo, mixed);
  history(undo, '');
  history(redo, mixed);
  history(redo, lf);
  history(undo, mixed);
  dispatch(state.update({ changes: { from: 4, insert: '.exe' }, userEvent: 'input.type' }));
  assert.equal(state.sliceDoc(), mixed.replace('curl', 'curl.exe'));
  assert.equal(redo({ state, dispatch }), false);
  history(undo, mixed);
  history(redo, mixed.replace('curl', 'curl.exe'));
});

test('cURL preview pages show the entire body without breaking Unicode pairs', () => {
  const prefix = 'x'.repeat(CURL_BODY_PAGE_SIZE - 1);
  const body = prefix + '🙂\r\n\tlast';
  assert.equal(curlBodyPage(body, 0), prefix);
  assert.equal(curlBodyPage(body, 1), '🙂\r\n\tlast');
  assert.equal(curlBodyPage('short', 0), 'short');
});

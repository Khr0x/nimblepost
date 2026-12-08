import assert from 'node:assert/strict';
import { test } from 'node:test';
import { formatJSON } from '../../src/lib/features/responses/response-body.ts';

test('Pretty JSON preserves values, duplicate keys and exact numeric/string tokens', () => {
  const source = '{"id":9007199254740993123,"precise":0.123456789012345678901,"escaped":"\\u0061\\n\\\"\\\\","items":[1,{"empty":{},"array":[]}],"duplicate":1,"duplicate":2}';
  const { pretty, issue } = formatJSON(source);
  assert.equal(issue, null);
  assert.match(pretty, /\n  "id": 9007199254740993123,/);
  assert.match(pretty, /0\.123456789012345678901/);
  assert.ok(pretty.includes('"escaped": "\\u0061\\n\\\"\\\\"'));
  assert.equal(pretty.match(/"duplicate"/g).length, 2);
  assert.deepEqual(JSON.parse(pretty), JSON.parse(source));
  assert.ok(pretty.includes('"empty": {}'));
  assert.ok(pretty.includes('"array": []'));
  assert.equal(source.includes('\n'), false);
});

test('Pretty handles JSON scalars, BOM and whitespace, and leaves invalid or oversized bodies available as raw text', () => {
  for (const source of ['null', 'false', '0', '"hello"', '[]', '{}']) assert.equal(formatJSON(source).pretty, source);
  assert.equal(formatJSON('\uFEFF  { "ok" : true } ').pretty, '{\n  "ok": true\n}');
  for (const source of ['', '<html>text</html>', '{"partial":', '{"bad":NaN}']) assert.deepEqual(formatJSON(source), { pretty: null, issue: 'invalid' });
  assert.deepEqual(formatJSON('"' + 'a'.repeat(2 * 1024 * 1024) + '"'), { pretty: null, issue: 'large' });
  const deep = '['.repeat(2000) + '0' + ']'.repeat(2000);
  assert.deepEqual(formatJSON(deep), { pretty: null, issue: 'large' });
});

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { draftFrom } from '../../src/lib/features/requests/draft.ts';
import { editRequestUrl, requestUrlWithParams } from '../../src/lib/features/requests/request-url.ts';

test('active query params appear in the URL, before the fragment, without losing existing query text', () => {
  const rows = [
    { type: 'query', name: 'tag', value: 'a b&c' },
    { type: 'query', name: 'tag', value: '{{tag}}' },
    { type: 'query', name: 'ignore', value: '{{missing}}', disabled: true },
    { type: 'path', name: 'id', value: '42' },
  ];
  assert.equal(requestUrlWithParams('{{baseUrl}}/users?existing=1#results', rows), '{{baseUrl}}/users?existing=1&tag=a+b%26c&tag={{tag}}#results');
  rows[0].disabled = true;
  assert.equal(requestUrlWithParams('/users', rows), '/users?tag={{tag}}');
  assert.equal(requestUrlWithParams('/users', []), '/users');
});

test('query variable names and typed string values remain editable placeholders', () => {
  assert.equal(requestUrlWithParams('/users', [{type:'query', name:'{{ key }}', value:{type:'string', data:'prefix {{value}} /'}}]), '/users?{{ key }}=prefix+{{value}}+%2F');
});

test('editing the URL preserves hidden sensitive rows with duplicate names and metadata', () => {
  const sensitive = {type: 'query', name: 'tag', value: 'private&value', required: true, sensitive: true, description: 'Edit in Params'};
  const visible = {type: 'query', name: 'tag', value: 'public'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?flag', params: [sensitive, visible]}}});
  assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), '/items?flag&tag=public');
  assert.equal(editRequestUrl(draft, '/new?flag&tag=edited&page=2'), undefined);
  assert.equal(draft.value.http.url, '/new?flag');
  assert.deepEqual(draft.value.http.params, [sensitive, {...visible, value: 'edited'}, {type: 'query', name: 'page', value: '2'}]);
  assert.equal(editRequestUrl(draft, '/new?flag'), undefined);
  assert.deepEqual(draft.value.http.params, [sensitive]);
});

test('editing the displayed URL updates params once and preserves disabled rows and metadata', () => {
  const draft = draftFrom({revision:1, diagnostics:[], document:{http:{url:'/users?existing=1#results', params:[
    {type:'query', name:'tag', value:'one', description:'Keep me'},
    {type:'query', name:'ignore', value:'old', disabled:true},
    {type:'query', name:'tag', value:{type:'string', data:'two'}, description:'Second'},
  ]}}});
  const displayed = requestUrlWithParams(draft.value.http.url, draft.value.http.params);
  editRequestUrl(draft, displayed.replace('tag=one', 'tag=edited'));
  assert.equal(draft.value.http.url, '/users?existing=1#results');
  assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), displayed.replace('tag=one', 'tag=edited'));
  assert.equal(draft.value.http.params.filter(row => !row.disabled && row.name === 'tag').length, 2);
  assert.equal(draft.value.http.params.find(row => row.value === 'edited').description, 'Keep me');
  assert.deepEqual(draft.value.http.params.find(row => row.disabled), {type:'query', name:'ignore', value:'old', disabled:true});
  assert.equal(draft.value.http.params.at(-1).value.data, 'two');
});

test('deleting query text removes active params and keeps disabled and unsupported rows', () => {
  const draft = draftFrom({revision:1, diagnostics:[], document:{http:{url:'/users', params:[
    {type:'query', name:'tag', value:'one'}, {type:'query', name:'off', value:'two', disabled:true}, {type:'path',name:'id',value:'3'},
  ]}}});
  editRequestUrl(draft, '/users#results');
  assert.deepEqual(draft.value.http.params.map(row => row.name), ['off', 'id']);
  assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), '/users#results');
});

test('removing the last query parameter deletes the optional params field', () => {
  const draft = draftFrom({revision:1, diagnostics:[], document:{http:{url:'/users', params:[
    {type:'query', name:'limit', value:'10'},
  ]}}});
  editRequestUrl(draft, '/users');
  assert.deepEqual(draft.value.http, {url:'/users'});
  assert.deepEqual(draft.edits, [{path:['http', 'params'], value:null}]);

  const explicitEmpty = draftFrom({revision:2, diagnostics:[], document:{http:{url:'/users', params:[]}}});
  editRequestUrl(explicitEmpty, '/accounts');
  assert.deepEqual(explicitEmpty.value.http, {url:'/accounts', params:[]});
});

test('changing only the path keeps literal flags, escapes and empty query separators', () => {
  for (const tail of ['?flag&&tag=%7B%7Bterm%7D%7D&keep=A%20B', '?']) {
    const document = {http: {url: '/old' + tail}};
    const draft = draftFrom({revision: 1, diagnostics: [], document});
    editRequestUrl(draft, '/new' + tail);
    assert.equal(draft.value.http.url, '/new' + tail);
    assert.equal(draft.value.http.params, undefined);
    assert.deepEqual(draft.edits, [{path: ['http', 'url'], value: '/new' + tail}]);
  }
});

test('editing mixed query rows preserves the literal prefix and structured metadata', () => {
  const literal = 'tag=raw&flag&tag=%7B%7Bterm%7D%7D&space=A%20B';
  const rows = [
    {type: 'query', name: 'tag', value: '{{other}}', description: 'Active duplicate'},
    {type: 'query', name: 'tag', value: 'off', disabled: true},
    {type: 'query', name: 'more', value: {type: 'string', data: 'one'}}
  ];
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/old?' + literal, params: rows}}});
  const displayed = requestUrlWithParams(draft.value.http.url, draft.value.http.params);
  editRequestUrl(draft, displayed.replace('/old', '/new').replace('more=one', 'more=two'));
  assert.equal(draft.value.http.url, '/new?' + literal);
  assert.deepEqual(draft.value.http.params, [rows[0], rows[1], {...rows[2], value: {type: 'string', data: 'two'}}]);
  assert.deepEqual(draft.edits.map(edit => edit.path), [['http', 'url'], ['http', 'params']]);
});

test('editing a literal duplicate before a flag preserves the matching structured occurrence', () => {
  for (const [structuredValue, literalValue, nextValue] of [
    ['{{set}}', 'A%20B', '{{set}}'],
    ['{{set}}', 'A%20B', '{{newSet}}'],
    ['old', 'A%20B', 'old'],
    ['blue', 'blue', 'blue'],
  ]) {
    const row = {type: 'query', name: 'tag', value: {type: 'string', data: structuredValue}, description: 'Keep this row'};
    const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?tag=old&flag', params: [row]}}});
    const text = '/items?tag=' + literalValue + '&flag&tag=' + nextValue;
    assert.equal(editRequestUrl(draft, text), undefined);
    assert.equal(draft.value.http.url, '/items?tag=' + literalValue + '&flag');
    assert.deepEqual(draft.value.http.params, [{...row, value: {type: 'string', data: nextValue}}]);
    assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), text);
  }
});

test('equal query values preserve the literal prefix and structured row identities', () => {
  const rows = [
    {type: 'query', name: 'tag', value: 'one', description: 'First'},
    {type: 'query', name: 'tag', value: {type: 'string', data: 'two'}, description: 'Second'},
  ];
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?tag=old&flag', params: rows}}});
  assert.equal(editRequestUrl(draft, '/items?tag=two&flag&tag=two&tag=two'), undefined);
  assert.equal(draft.value.http.url, '/items?tag=two&flag');
  assert.deepEqual(draft.value.http.params, [{...rows[0], value: 'two'}, rows[1]]);
  assert.equal(editRequestUrl(draft, '/items?tag=two&flag&tag=two&tag=two&tag=three'), undefined);
  assert.deepEqual(draft.value.http.params, [{...rows[0], value: 'two'}, rows[1], {type: 'query', name: 'tag', value: 'three'}]);
});

test('editing the only literal occurrence preserves its encoded value separately from a repeated row', () => {
  const row = {type: 'query', name: 'tag', value: '{{suffix}}', description: 'Structured'};
  const document = {http: {url: '/items?tag={{old}}', params: [row]}};
  const draft = draftFrom({revision: 1, diagnostics: [], document});
  assert.equal(editRequestUrl(draft, '/items?tag={{replacement}}&tag={{suffix}}'), undefined);
  assert.deepEqual(draft.value.http, {url: '/items?tag={{replacement}}', params: [row]});
  assert.deepEqual(draft.edits, [{path: ['http', 'url'], value: '/items?tag={{replacement}}'}]);

  const deleted = draftFrom({revision: 1, diagnostics: [], document});
  editRequestUrl(deleted, '/items?tag={{suffix}}');
  assert.deepEqual(deleted.value.http, {url: '/items', params: [row]});
});

test('renaming a literal before an unchanged structured row preserves its raw encoding', () => {
  const row = {type: 'query', name: 'tag', value: '{{suffix}}', description: 'Structured'};
  for (const value of ['{{encoded}}', 'A%20B']) {
    const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?tag=' + value, params: [row]}}});
    assert.equal(editRequestUrl(draft, '/items?label=' + value + '&tag={{suffix}}'), undefined);
    assert.deepEqual(draft.value.http, {url: '/items?label=' + value, params: [row]});
    assert.deepEqual(draft.edits, [{path: ['http', 'url'], value: '/items?label=' + value}]);
  }
  const onlyLiteral = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?tag={{encoded}}'}}});
  assert.equal(editRequestUrl(onlyLiteral, '/items?label={{encoded}}'), undefined);
  assert.deepEqual(onlyLiteral.value.http, {url: '/items?label={{encoded}}'});

  const duplicate = {...row, name: 'label', value: '{{encoded}}'};
  const repeated = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?tag={{encoded}}', params: [duplicate]}}});
  assert.equal(editRequestUrl(repeated, '/items?label={{encoded}}&label={{encoded}}'), undefined);
  assert.deepEqual(repeated.value.http, {url: '/items?label={{encoded}}', params: [duplicate]});
});

test('renaming a literal and removing the structured suffix in a paste keeps the literal', () => {
  const row = {type: 'query', name: 'tag', value: '{{suffix}}', description: 'Structured'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?tag={{encoded}}', params: [row]}}});
  assert.equal(editRequestUrl(draft, '/items?label={{encoded}}'), undefined);
  assert.deepEqual(draft.value.http, {url: '/items?label={{encoded}}'});
});

test('renaming a literal while editing the structured suffix keeps both roles', () => {
  const row = {type: 'query', name: 'tag', value: '{{suffix}}', description: 'Structured'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?tag={{encoded}}', params: [row]}}});
  assert.equal(editRequestUrl(draft, '/items?label={{encoded}}&tag={{newSuffix}}'), undefined);
  assert.deepEqual(draft.value.http, {url: '/items?label={{encoded}}', params: [{...row, value: '{{newSuffix}}'}]});
});

test('pasting a literal rename onto a structured name keeps its raw value after deleting a row', () => {
  const rows = [
    {type: 'query', name: 'tag', value: '{{first}}', description: 'First'},
    {type: 'query', name: 'tag', value: '{{second}}', description: 'Second'},
  ];
  const document = {http: {url: '/items?id={{encoded}}', params: rows}};
  for (const [value, row] of [['{{changed}}', rows[0]], ['{{second}}', rows[1]]]) {
    const draft = draftFrom({revision: 1, diagnostics: [], document});
    const text = '/items?tag={{encoded}}&tag=' + value;
    assert.equal(editRequestUrl(draft, text), undefined);
    assert.deepEqual(draft.value.http, {url: '/items?tag={{encoded}}', params: [{...row, value}]});
    assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), text);
  }
});

test('an ambiguous literal rename preserves the pending draft and reports the encoding conflict', () => {
  const row = {type: 'query', name: 'tag', value: '{{encoded}}', description: 'Structured'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {
    url: '/items?id={{encoded}}', params: [row],
  }}});
  editRequestUrl(draft, '/new?id={{encoded}}&tag={{encoded}}');
  const previous = structuredClone(draft);
  assert.match(editRequestUrl(draft, '/new?tag={{encoded}}'), /encoding of a literal query field/i);
  assert.deepEqual(draft, previous);
});

test('a literal keeps its encoding after a preceding literal is removed or moved', () => {
  const rows = [
    {type: 'query', name: 'tag', value: '{{first}}', description: 'First'},
    {type: 'query', name: 'tag', value: '{{second}}', description: 'Second'},
  ];
  for (const text of [
    '/items?tag={{encoded}}&tag={{changed}}',
    '/items?tag={{encoded}}&keep=1&tag={{changed}}',
    '/items?new=7&keep=1&tag={{encoded}}&tag={{changed}}',
  ]) {
    const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {
      url: '/items?keep=1&id={{encoded}}', params: rows,
    }}});
    assert.equal(editRequestUrl(draft, text), undefined);
    assert.deepEqual(draft.value.http, {
      url: text.replace('&tag={{changed}}', ''),
      params: [{...rows[0], value: '{{changed}}'}],
    });
  }
});

test('shifting a literal and changing its template spacing preserves the pasted raw spelling', () => {
  const rows = [
    {type: 'query', name: 'tag', value: '{{first}}'},
    {type: 'query', name: 'tag', value: '{{second}}'},
  ];
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {
    url: '/items?keep=1&id=A%2BB-{{ encoded }}', params: rows,
  }}});
  assert.equal(editRequestUrl(draft, '/items?tag=A%2bB-{{encoded}}&tag={{changed}}'), undefined);
  assert.deepEqual(draft.value.http, {
    url: '/items?tag=A%2bB-{{encoded}}', params: [{...rows[0], value: '{{changed}}'}],
  });
});

test('changing a literal value after deleting a preceding field keeps it in the raw query', () => {
  const rows = [
    {type: 'query', name: 'tag', value: '{{first}}'},
    {type: 'query', name: 'tag', value: '{{second}}'},
  ];
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {
    url: '/items?keep=1&id={{old}}', params: rows,
  }}});
  assert.equal(editRequestUrl(draft, '/items?id={{encoded}}&tag={{changed}}'), undefined);
  assert.deepEqual(draft.value.http, {
    url: '/items?id={{encoded}}', params: [{...rows[0], value: '{{changed}}'}],
  });
});

test('ambiguous query roles are reported when edits remove the positional evidence', () => {
  const rows = [
    {type: 'query', name: 'tag', value: '{{encoded}}'},
    {type: 'query', name: 'tag', value: '{{second}}'},
  ];
  for (const [url, text] of [
    ['/items?keep=1&id={{encoded}}', '/items?tag={{encoded}}'],
    ['/items?tag={{encoded}}', '/items?tag={{newLiteral}}&tag={{changed}}'],
    ['/items?keep=1&tag={{encoded}}', '/items?tag={{newLiteral}}&tag={{changed}}'],
    ['/items?id={{encoded}}', '/items?tag={{newLiteral}}&tag={{changed}}'],
    ['/items?tag={{encoded}}', '/items?tag={{encoded}}'],
  ]) {
    const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url, params: rows}}});
    const previous = structuredClone(draft);
    assert.match(editRequestUrl(draft, text), /encoding of a literal query field/i);
    assert.deepEqual(draft, previous);
  }
});

test('resizing a repeated query preserves metadata for an edit beside an unchanged row', () => {
  const first = {type: 'query', name: 'tag', value: 'one', description: 'First'};
  const second = {type: 'query', name: 'tag', value: 'two', description: 'Second'};
  const added = {type: 'query', name: 'tag', value: 'three'};
  for (const [values, expected] of [
    ['one&tag=two-new&tag=three', [first, {...second, value: 'two-new'}, added]],
    ['three&tag=one&tag=two-new', [added, first, {...second, value: 'two-new'}]]
  ]) {
    const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?flag', params: [first, second]}}});
    assert.equal(editRequestUrl(draft, '/items?flag&tag=' + values), undefined);
    assert.deepEqual(draft.value.http.params, expected);
  }
});

test('reordering repeated query rows moves their descriptions and preserves equal occurrences in order', () => {
  const first = {type: 'query', name: 'tag', value: 'one', description: 'First'};
  const second = {type: 'query', name: 'tag', value: {type: 'string', data: 'two'}, description: 'Second'};
  const third = {...first, description: 'Third'};
  const rows = [first, second, third];
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?flag', params: rows}}});
  const text = '/items?flag&tag=two&tag=one&tag=one';
  assert.equal(editRequestUrl(draft, text), undefined);
  assert.deepEqual(draft.value.http.params, [second, first, third]);
  assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), text);
});

test('reordering percent-encoded query rows keeps descriptions and typed values', () => {
  const red = {type: 'query', name: 'tag', value: 'red apple', description: 'Red'};
  const green = {type: 'query', name: 'tag', value: {type: 'string', data: 'green pear'}, description: 'Green'};
  const plum = {type: 'query', name: 'tag', value: 'plum', description: 'Plum'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {
    url: '/items?flag', params: [red, green, plum],
  }}});
  assert.equal(editRequestUrl(draft, '/items?flag&t%61g=green%20pear&tag=red%20apple&tag=plum'), undefined);
  assert.deepEqual(draft.value.http, {url: '/items?flag', params: [green, red, plum]});
});

test('encoded braces in a pasted field cannot match a structured variable', () => {
  const row = {type: 'query', name: 'tag', value: '{{term}}', description: 'Variable'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items', params: [row]}}});
  const text = '/items?tag=%7b%7bterm%7d%7d&tag={{term}}';
  assert.equal(editRequestUrl(draft, text), undefined);
  assert.deepEqual(draft.value.http, {url: '/items?tag=%7b%7bterm%7d%7d', params: [row]});
});

test('decoding a pasted field cannot create a variable from an invalid template', () => {
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items'}}});
  const previous = structuredClone(draft);
  for (const field of [
    'tag={{%74erm}}',
    'tag={{%C2%A0term%C2%A0}}',
    'tag={{%C2%85term%C2%85}}',
    'tag={{%20term+}}',
    'tag={{%EF%BB%BFterm}}',
    '{{%C2%A0term%C2%A0}}=tag',
  ]) {
    assert.match(editRequestUrl(draft, '/items?' + field), /encoding of a literal query field/i);
    assert.deepEqual(draft, previous);
  }
});

test('a field that cannot be decoded as UTF-8 stays raw with its separators and structured suffix', () => {
  const row = {type: 'query', name: 'tag', value: 'keep', description: 'Keep me'};
  for (const field of ['token=A%FF', 'bad%FF=A', 'token=A%C3%28', 'token=%ED%A0%80', 'token=half%7']) {
    const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items', params: [row]}}});
    const literal = '/items?&' + field + '&';
    assert.equal(editRequestUrl(draft, literal + '&tag=keep'), undefined);
    assert.deepEqual(draft.value.http, {url: literal, params: [row]});
    assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), literal + '&tag=keep');
  }
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items'}}});
  assert.equal(editRequestUrl(draft, '/items?token=A%FF&&'), undefined);
  assert.deepEqual(draft.value.http, {url: '/items?token=A%FF&&'});
});

test('a non-UTF-8 field cannot move after a structured row', () => {
  const row = {type: 'query', name: 'tag', value: 'keep', description: 'Keep me'};
  for (const url of ['/items', '/items?tag=old']) {
    const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url, params: [row]}}});
    const previous = structuredClone(draft);
    assert.match(editRequestUrl(draft, '/items?tag=keep&token=A%FF'), /Keep literal query fields/);
    assert.deepEqual(draft, previous);
  }
});

test('an opaque field anchors a preceding literal and an edited structured row with the same name', () => {
  const row = {type: 'query', name: 'tag', value: 'keep', description: 'Keep me'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items', params: [row]}}});
  assert.equal(editRequestUrl(draft, '/items?tag=prefix&token=A%FF&tag=edited'), undefined);
  assert.deepEqual(draft.value.http, {
    url: '/items?tag=prefix&token=A%FF', params: [{...row, value: 'edited'}],
  });
});

test('editing an opaque key or value preserves the literal role using the other component', () => {
  const row = {type: 'query', name: 'tag', value: 'keep', description: 'Keep me'};
  for (const [url, literal] of [
    ['/items?token=A%FF', '/items?token={{encoded}}'],
    ['/items?%FF={{encoded}}', '/items?id={{encoded}}'],
  ]) {
    const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url, params: [row]}}});
    assert.equal(editRequestUrl(draft, literal + '&tag=keep'), undefined);
    assert.deepEqual(draft.value.http, {url: literal, params: [row]});
  }
});

test('valid UTF-8 stays structured and escaping cannot introduce or overlap a template', () => {
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items'}}});
  const literal = '/items?atom=%7B%7Bterm%7D%7D&brace=%7B{{term}}&close={{term}}%7D%7D';
  const text = literal + '&utf8=A%EF%BF%BD';
  assert.equal(editRequestUrl(draft, text), undefined);
  assert.deepEqual(draft.value.http, {url: literal, params: [{type: 'query', name: 'utf8', value: 'A\uFFFD'}]});
  assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), text);
});

test('editing another field cannot bypass existing structured template validation', () => {
  const row = {type: 'query', name: 'broken', value: '{{unfinished', description: 'Keep me'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items', params: [row]}}});
  const previous = structuredClone(draft);
  const text = requestUrlWithParams(draft.value.http.url, draft.value.http.params);
  assert.match(editRequestUrl(draft, text + '&page=2'), /Keep literal query fields/);
  assert.deepEqual(draft, previous);
});

test('raw and structured templates with Unicode spaces keep their distinct roles', () => {
  const row = {type: 'query', name: 'tag', value: '{{\u0085second\u0085}}', description: 'Structured'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {
    url: '/items?keep=1&id={{\u00a0encoded\u00a0}}', params: [row],
  }}});
  assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params),
    '/items?keep=1&id={{\u00a0encoded\u00a0}}&tag={{\u0085second\u0085}}');
  assert.equal(editRequestUrl(draft, '/items?tag={{encoded}}&tag={{\u2003second\u2003}}'), undefined);
  assert.deepEqual(draft.value.http, {
    url: '/items?tag={{encoded}}', params: [{...row, value: '{{\u2003second\u2003}}'}],
  });
});

test('reordering repeated query rows and editing the remaining value preserves each description', () => {
  const first = {type: 'query', name: 'tag', value: 'one', description: 'First'};
  const second = {type: 'query', name: 'tag', value: 'two', description: 'Second'};
  const third = {type: 'query', name: 'tag', value: 'three', description: 'Third'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?flag', params: [first, second, third]}}});
  assert.equal(editRequestUrl(draft, '/items?flag&tag=two&tag=three&tag=one-new'), undefined);
  assert.deepEqual(draft.value.http.params, [second, third, {...first, value: 'one-new'}]);
});

test('reordering repeated query rows while editing two values preserves exact matches', () => {
  const first = {type: 'query', name: 'tag', value: 'one', description: 'First'};
  const second = {type: 'query', name: 'tag', value: 'two', description: 'Second'};
  const third = {type: 'query', name: 'tag', value: 'three', description: 'Third'};
  const fourth = {type: 'query', name: 'tag', value: 'four', description: 'Fourth'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?flag', params: [first, second, third, fourth]}}});
  assert.equal(editRequestUrl(draft, '/items?flag&tag=three&tag=four&tag=one-new&tag=two-new'), undefined);
  assert.deepEqual(draft.value.http.params, [third, fourth, {...first, value: 'one-new'}, {...second, value: 'two-new'}]);
});

test('a paste that makes values coincide preserves unrelated exact matches after reordering', () => {
  const rows = ['one', 'two', 'three', 'four'].map((value, index) => ({
    type: 'query', name: 'tag', value, description: ['First', 'Second', 'Third', 'Fourth'][index],
  }));
  const document = {http: {url: '/items?flag', params: rows}};
  for (const [text, expected] of [
    ['three&tag=four&tag=two&tag=two', [rows[2], rows[3], {...rows[0], value: 'two'}, rows[1]]],
    ['four&tag=two&tag=three&tag=two', [rows[3], {...rows[0], value: 'two'}, rows[2], rows[1]]],
    ['two&tag=two&tag=three&tag=four', [{...rows[0], value: 'two'}, rows[1], rows[2], rows[3]]],
  ]) {
    const draft = draftFrom({revision: 1, diagnostics: [], document});
    assert.equal(editRequestUrl(draft, '/items?flag&tag=' + text), undefined);
    assert.deepEqual(draft.value.http.params, expected);
  }
});

test('pasting a literal edit and a structured deletion together preserves the surviving row', () => {
  const rows = [
    {type: 'query', name: 'tag', value: 'one', description: 'First'},
    {type: 'query', name: 'tag', value: 'two', description: 'Second'},
  ];
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?tag=raw&flag', params: rows}}});
  const edited = '/items?tag=A%20B&flag&tag=two';
  assert.equal(editRequestUrl(draft, edited), undefined);
  assert.equal(draft.value.http.url, '/items?tag=A%20B&flag');
  assert.deepEqual(draft.value.http.params, [rows[1]]);
  assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), edited);
});

test('a real structured occurrence cannot move before a retained literal flag', () => {
  const rows = [
    {type: 'query', name: 'tag', value: 'one', description: 'First'},
    {type: 'query', name: 'tag', value: 'two', description: 'Second'},
  ];
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?flag', params: rows}}});
  assert.match(editRequestUrl(draft, '/items?tag=one&flag&tag=two'), /Keep literal query fields/);
  assert.deepEqual(draft.edits, []);
});

test('typing an ordinary query value produces a structured row once it has an equals sign', () => {
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/old'}}});
  for (const text of ['/old?', '/old?tag', '/old?tag=', '/old?tag=one']) editRequestUrl(draft, text);
  assert.equal(draft.value.http.url, '/old');
  assert.deepEqual(draft.value.http.params, [{type: 'query', name: 'tag', value: 'one'}]);
});

test('appending a query key keeps existing templates in structured rows for runtime encoding', () => {
  const term = {type: 'query', name: 'q', value: '{{term}}', description: 'Encode the result'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/old?seed=ok', params: [term]}}});
  editRequestUrl(draft, '/new?seed=ok&q={{term}}&flag');
  assert.equal(draft.value.http.url, '/new?seed=ok');
  assert.deepEqual(draft.value.http.params, [term, {type: 'query', name: 'flag', value: ''}]);
});

test('reordering a literal after a structured row keeps the draft and its pending edits', () => {
  const row = {type: 'query', name: 'q', value: '{{name}}', description: 'Keep this row'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/old?flag', params: [row]}}});
  editRequestUrl(draft, '/saved-draft?flag&q={{name}}');
  const previous = structuredClone(draft);
  for (const text of [
    '/new?q={{name}}&flag',
    '/new?q=changed&flag',
    '/new?q={{name}}&literal=%7B%7Bname%7D%7D'
  ]) {
    assert.match(editRequestUrl(draft, text), /Keep literal query fields before structured parameters/);
    assert.deepEqual(draft, previous);
  }
  assert.equal(editRequestUrl(draft, '/new?flag&q={{name}}'), undefined);
  assert.equal(draft.value.http.url, '/new?flag');
  assert.deepEqual(draft.value.http.params, [row]);
});

test('an escaped single brace in a structured value keeps its row when appending a query field', () => {
  const row = {type: 'query', name: 'q', value: 'mark{ {{name}}', description: 'Keep this row'};
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/items?flag', params: [row]}}});
  const text = requestUrlWithParams(draft.value.http.url, draft.value.http.params);
  assert.equal(editRequestUrl(draft, text + '&page=2'), undefined);
  assert.equal(draft.value.http.url, '/items?flag');
  assert.deepEqual(draft.value.http.params, [row, {type: 'query', name: 'page', value: '2'}]);
});

test('an edit to both path and params must fit completely in the draft', () => {
  const draft = draftFrom({revision: 1, diagnostics: [], document: {http: {url: '/old'}}});
  draft.edits = Array.from({length: 1023}, (_, i) => ({path: ['info', 'name'], value: String(i)}));
  const before = structuredClone(draft);
  assert.match(editRequestUrl(draft, '/new?page=1'), /Save first/);
  assert.deepEqual(draft, before);
  draft.edits.pop();
  assert.equal(editRequestUrl(draft, '/new?page=1'), undefined);
  assert.equal(draft.edits.length, 1024);
  assert.equal(requestUrlWithParams(draft.value.http.url, draft.value.http.params), '/new?page=1');
});

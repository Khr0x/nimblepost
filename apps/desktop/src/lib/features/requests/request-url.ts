import type { FieldEdit } from '../../desktop/api';
import { editDraft, editDraftFields, type Config, type Draft } from './draft.ts';
import { placeholderName, variablePlaceholderPattern as queryTemplate } from './url-completion.ts';

function splitUrl(value: string) {
  const hash = value.indexOf('#');
  const address = hash < 0 ? value : value.slice(0, hash);
  const query = address.indexOf('?');
  return { base: query < 0 ? address : address.slice(0, query),
    query: query < 0 ? undefined : address.slice(query + 1), fragment: hash < 0 ? '' : value.slice(hash) };
}

function joinUrl(base: string, query: string | undefined, fragment: string) {
  return base + (query === undefined ? '' : '?' + query) + fragment;
}

function canonicalTemplate(slot: string) {
  return '{{' + placeholderName(slot) + '}}';
}

function encodeForm(value: string) {
  return new URLSearchParams([['', value]]).toString().slice(1);
}

function encodeParam(value: string) {
  // Keep placeholders editable and visible; encode the surrounding literal text.
  return value.split(queryTemplate).map((part, index) => index % 2 ? part : encodeForm(part)).join('');
}

function hasTemplateDelimiters(text: string, beforeSlot: boolean) {
  return text.includes('{{') || text.includes('}}') || (beforeSlot && text.endsWith('{'));
}

function decodeForm(text: string) {
  try {
    return decodeURIComponent(text.replace(/\+/g, ' '));
  } catch (error) {
    // URLSearchParams would replace invalid UTF-8 or escape a malformed percent sequence.
    if (error instanceof URIError) return undefined;
    throw error;
  }
}

function parseQueryPart(text: string) {
  const parts = text.split(queryTemplate);
  let decoded = '';
  let key = '';
  let malformedTemplate = false;
  let changesInterpolation = false;
  for (const [index, part] of parts.entries()) {
    if (index % 2) {
      decoded += part;
      key += canonicalTemplate(part);
      continue;
    }
    const value = decodeForm(part);
    if (value === undefined) return;
    // A decoded opening brace can also join the opening braces of the next slot.
    const beforeSlot = index + 1 < parts.length;
    malformedTemplate ||= hasTemplateDelimiters(part, beforeSlot);
    changesInterpolation ||= value !== part && hasTemplateDelimiters(value, beforeSlot);
    decoded += value;
    key += encodeForm(value);
  }
  return { decoded, key, malformedTemplate, changesInterpolation };
}

function parseQueryField(text: string) {
  if (!text) return { key: text, name: undefined, entry: undefined, literalOnly: false, malformedAfterDecode: false };
  const equals = text.indexOf('=');
  const rawName = equals < 0 ? text : text.slice(0, equals);
  const raw = equals < 0 ? '' : text.slice(equals + 1);
  const name = parseQueryPart(rawName);
  const value = parseQueryPart(raw);
  const nameKey = name?.key ?? rawName;
  const key = equals < 0 ? nameKey : nameKey + '=' + (value?.key ?? raw);
  const entry: [string, string] | undefined = name && value ? [name.decoded, value.decoded] : undefined;
  const changesInterpolation = !!(name?.changesInterpolation || value?.changesInterpolation);
  const malformedAfterDecode = changesInterpolation && !!(name?.malformedTemplate || value?.malformedTemplate);
  return { key, name: name?.decoded, entry, literalOnly: !entry || changesInterpolation, malformedAfterDecode };
}

function rawValue(text: string) {
  const equals = text.indexOf('=');
  return equals < 0 ? undefined : text.slice(equals + 1);
}

const queryOrderIssue = 'Keep literal query fields before structured parameters. This URL edit was not applied.';
const queryEncodingIssue = 'This edit could change the encoding of a literal query field. Edit the literal field and parameter rows separately.';

function delimiterCount(text: string) {
  return text.match(/\{\{|\}\}/g)?.length ?? 0;
}

function renderQueryRow(row: Config) {
  const value = typeof row.value === 'string' ? row.value : row.value?.type === 'string' ? row.value.data : '';
  return `${encodeParam(row.name ?? '')}=${encodeParam(value ?? '')}`;
}

function editableQueryRow(row: Config) {
  return !row.disabled && row.type === 'query' && !row.sensitive;
}

export function requestUrlWithParams(url: string, params: Config[] = []) {
  const entries = params.filter(editableQueryRow).map(renderQueryRow);
  if (!entries.length) return url;
  const { base, query, fragment } = splitUrl(url);
  return `${base}?${[query, ...entries].filter(Boolean).join('&')}${fragment}`;
}

export function editRequestUrl(draft: Draft, text: string) {
  const { base, query, fragment } = splitUrl(text);
  const stored = draft.value.http?.url ?? '';
  const rows: Config[] = Array.isArray(draft.value.http?.params) ? draft.value.http.params : [];
  const literal = splitUrl(stored).query;
  if (query === splitUrl(requestUrlWithParams(stored, rows)).query) {
    const url = joinUrl(base, literal, fragment);
    if (stored !== url) return editDraft(draft, ['http', 'url'], url);
    return;
  }

  // The runtime appends structured rows after the literal query prefix.
  const previousPrefix = literal?.split('&') ?? [];
  const previousLiterals = new Map<string, number>();
  for (const field of previousPrefix) previousLiterals.set(field, (previousLiterals.get(field) ?? 0) + 1);
  const rowsByName = new Map<string, Config[]>();
  const renderedCounts = new Map<string, number>();
  for (const row of rows) {
    if (!editableQueryRow(row)) continue;
    const rendered = renderQueryRow(row).replace(queryTemplate, canonicalTemplate);
    renderedCounts.set(rendered, (renderedCounts.get(rendered) ?? 0) + 1);
    const name = (row.name ?? '').replace(queryTemplate, canonicalTemplate);
    const group = rowsByName.get(name) ?? [];
    group.push(row);
    rowsByName.set(name, group);
  }
  const fields = (query ? query.split('&') : []).map((text, index) => ({
    ...parseQueryField(text), index, text, literal: false, row: undefined as Config | undefined,
  }));
  const occurrences = new Map<string, number>();
  let lastLiteral = -1;
  let requiredLiteralEnd = -1;
  for (const {index, text, key, literalOnly} of fields) {
    const count = (occurrences.get(text) ?? 0) + 1;
    occurrences.set(text, count);
    if (!renderedCounts.has(key) && count <= (previousLiterals.get(text) ?? 0)) lastLiteral = index;
    if (literalOnly) requiredLiteralEnd = index;
  }
  for (const field of fields) {
    const {index, text, key} = field;
    const count = previousLiterals.get(text) ?? 0;
    const left = occurrences.get(text)!;
    occurrences.set(text, left - 1);
    // Leave room for unchanged structured duplicates after the literal prefix.
    field.literal = count > 0 && (index < lastLiteral || left > (renderedCounts.get(key) ?? 0));
    if (field.literal) {
      previousLiterals.set(text, count - 1);
      lastLiteral = Math.max(lastLiteral, index);
    }
  }

  // An edited occurrence can retain its original role even when all literals changed.
  const literalsByName = new Map<string, Set<string>>();
  const literalsByValue = new Map<string, Set<string>>();
  function indexLiteral(index: Map<string, Set<string>>, key: string, text: string) {
    const entries = index.get(key) ?? new Set();
    entries.add(text);
    index.set(key, entries);
  }
  for (const [text, count] of previousLiterals) {
    if (!count) continue;
    const {name, key} = parseQueryField(text);
    const value = rawValue(key);
    if (value !== undefined) {
      if (name !== undefined) indexLiteral(literalsByName, name.replace(queryTemplate, canonicalTemplate), text);
      indexLiteral(literalsByValue, value, text);
    }
  }

  let lastStructuredMatch = -1;
  const candidateCounts = new Map<string, number>();
  const candidateTexts = new Map<string, number>();
  for (const field of fields) {
    if (field.literal || field.literalOnly || !field.entry) continue;
    const name = field.entry[0].replace(queryTemplate, canonicalTemplate);
    candidateCounts.set(name, (candidateCounts.get(name) ?? 0) + 1);
    if (renderedCounts.has(field.key)) {
      lastStructuredMatch = field.index;
      candidateTexts.set(field.key, (candidateTexts.get(field.key) ?? 0) + 1);
    }
  }
  const originalLastLiteral = lastLiteral;
  const fieldsByName = new Map<string, typeof fields>();
  for (const field of fields) {
    if (field.literal || field.literalOnly || !field.entry) continue;
    const name = field.entry[0].replace(queryTemplate, canonicalTemplate);
    const original = previousPrefix[field.index] ?? '';
    const named = literalsByName.get(name);
    const value = rawValue(field.key);
    const sameValue = value === undefined ? undefined : literalsByValue.get(value);
    const preserved = sameValue?.has(original) ? original : sameValue?.values().next().value;
    const extraOccurrence = (candidateCounts.get(name) ?? 0) > (rowsByName.get(name)?.length ?? 0);
    const structuredCount = renderedCounts.get(field.key) ?? 0;
    const textCount = candidateTexts.get(field.key) ?? 0;
    const competesWithRow = structuredCount > 0 && textCount <= structuredCount;
    const encodingDependsOnRole = delimiterCount(field.text) > 0 || field.text !== field.key;
    if (preserved !== undefined && competesWithRow && encodingDependsOnRole) return queryEncodingIssue;

    const atSourcePosition = original.includes('=') && named?.has(original);
    const editLiteral = !competesWithRow && (field.index < originalLastLiteral
      || (value !== undefined && extraOccurrence)
      || (atSourcePosition && field.index < lastStructuredMatch && !structuredCount));
    const namedSource = atSourcePosition ? original : named?.values().next().value;
    const source = preserved !== undefined && !competesWithRow ? preserved
      : editLiteral ? namedSource : undefined;
    if (source !== undefined) {
      field.literal = true;
      lastLiteral = Math.max(lastLiteral, field.index);
      const remaining = previousLiterals.get(source)! - 1;
      previousLiterals.set(source, remaining);
      if (!remaining) {
        const {name: literalName, key} = parseQueryField(source);
        const raw = rawValue(key);
        if (literalName !== undefined) literalsByName.get(literalName.replace(queryTemplate, canonicalTemplate))?.delete(source);
        if (raw !== undefined) literalsByValue.get(raw)?.delete(source);
      }
      candidateCounts.set(name, (candidateCounts.get(name) ?? 0) - 1);
      if (textCount) candidateTexts.set(field.key, textCount - 1);
      continue;
    }
    const originalField = original.includes('=') && previousLiterals.get(original) ? parseQueryField(original) : undefined;
    const unmatchedSensitiveLiteral = originalField
      && (originalField.literalOnly || delimiterCount(original) > 0 || original !== originalField.key);
    if ((named?.size || unmatchedSensitiveLiteral) && !structuredCount && encodingDependsOnRole) {
      return queryEncodingIssue;
    }
    const group = fieldsByName.get(name) ?? [];
    group.push(field);
    fieldsByName.set(name, group);
  }
  for (const [name, original] of rowsByName) {
    const group = fieldsByName.get(name) ?? [];
    const suffix = group.filter(field => field.index > Math.max(lastLiteral, requiredLiteralEnd));
    const candidates = suffix.length >= original.length ? suffix : group;
    matchQueryRows(candidates, original);
  }

  let literalEnd = 0;
  let structured = false;
  let mustKeepStructured = false;
  for (const [index, field] of fields.entries()) {
    const delimiters = delimiterCount(field.text);
    if (!field.literal && field.malformedAfterDecode) return queryEncodingIssue;
    if (field.literal || field.literalOnly) {
      if (mustKeepStructured || (!field.literal && renderedCounts.has(field.key))) return queryOrderIssue;
      literalEnd = index + 1;
    } else if (field.text) {
      if (!structured && !field.row && !delimiters && !field.text.includes('=')) literalEnd = index + 1;
      else {
        structured = true;
        mustKeepStructured ||= !!field.row || delimiters > 0;
      }
    } else if (!structured && literalEnd && literalEnd === index) {
      literalEnd = index + 1;
    }
  }

  const parsed: Config[] = [];
  for (const field of fields.slice(literalEnd)) {
    if (!field.entry) continue;
    const [name, value] = field.entry;
    const original = field.row ?? {};
    parsed.push({ ...original, type: 'query', name, value: original.value?.type === 'string'
      ? { ...original.value, data: value } : value });
  }
  // Rows outside the URL editor keep their values, metadata and relative order.
  let next = 0;
  const params = rows.flatMap(row => !editableQueryRow(row) ? [row] : next < parsed.length ? [parsed[next++]] : []);
  params.push(...parsed.slice(next));
  const rawQuery = literalEnd ? fields.slice(0, literalEnd).map(field => field.text).join('&') : query === '' ? '' : undefined;
  const url = joinUrl(base, rawQuery, fragment);
  const edits: FieldEdit[] = [];
  if (stored !== url) edits.push({ path: ['http', 'url'], value: url });
  if (JSON.stringify(rows) !== JSON.stringify(params)) edits.push({ path: ['http', 'params'], value: params.length ? params : null });
  return editDraftFields(draft, edits);
}

function matchQueryRows(fields: { key: string; row?: Config }[], original: Config[]) {
  const byValue = new Map<string, number[]>();
  for (let index = original.length - 1; index >= 0; index--) {
    const text = renderQueryRow(original[index]).replace(queryTemplate, canonicalTemplate);
    const group = byValue.get(text) ?? [];
    group.push(index);
    byValue.set(text, group);
  }
  const anchors: { field: number; row: number }[] = [];
  for (const [index, field] of fields.entries()) {
    const match = byValue.get(field.key)?.pop();
    if (match !== undefined) {
      field.row = original[match];
      anchors.push({ field: index, row: match });
    }
  }
  if (fields.length === original.length) {
    const unmatched = fields.filter(field => !field.row);
    if (!unmatched.length) return;
    const matched = new Set(anchors.map(anchor => anchor.row));
    const remaining = original.filter((_row, index) => !matched.has(index));
    unmatched.forEach((field, index) => { field.row = remaining[index]; });

    // Only newly identical occurrences lose their exact-match identity.
    const collisions = new Map<string, typeof fields>();
    for (const field of unmatched) {
      if (byValue.has(field.key)) collisions.set(field.key, []);
    }
    if (collisions.size) {
      for (const field of fields) collisions.get(field.key)?.push(field);
      const order = new Map(original.map((row, index) => [row, index]));
      for (const group of collisions.values()) {
        const rows = group.map(field => field.row!).sort((a, b) => order.get(a)! - order.get(b)!);
        group.forEach((field, index) => { field.row = rows[index]; });
      }
    }
    return;
  }
  // Filling a gap is ambiguous when unchanged rows crossed each other.
  if (anchors.some((anchor, index) => index > 0 && anchor.row < anchors[index - 1].row)) return;
  anchors.push({ field: fields.length, row: original.length });
  let field = 0;
  let row = 0;
  for (const anchor of anchors) {
    while (field < anchor.field && row < anchor.row) fields[field++].row = original[row++];
    field = anchor.field + 1;
    row = anchor.row + 1;
  }
}

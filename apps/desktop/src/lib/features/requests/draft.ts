import type { RequestInfo, FieldEdit } from '../../desktop/api';

// OpenCollection can contain fields this UI does not understand; keep them intact.
export type Config = Record<string, any>;
export interface Draft { filePath?: string; revision: number; value: Config; sourceDocument?: string; edits: FieldEdit[]; diagnostics: string[] }
export function draftFrom(view: RequestInfo): Draft {
  return { filePath: view.filePath, revision: view.revision, value: JSON.parse(JSON.stringify(view.document)),
    sourceDocument: view.sourceDocument, edits: [], diagnostics: view.diagnostics };
}
// Keep this bound aligned with Core and the recovery file validator.
export const MAX_DRAFT_EDITS = 1024;
export const editLimitIssue = 'This change would exceed 1,024 pending edits. Save first, then retry the change.';

function replacesLast(last: FieldEdit | undefined, edit: FieldEdit) {
  return last && edit.value !== null && last.value !== null
    && last.path.length === edit.path.length && last.path.every((key, index) => key === edit.path[index]);
}

export function editDraft(draft: Draft, path: string[], value: unknown, ...related: FieldEdit[]) {
  return editDraftFields(draft, [{ path, value }, ...related]);
}

// A single interaction may change both URL and params, or several fields of a secret row.
export function editDraftFields(draft: Draft, edits: FieldEdit[]) {
  let count = draft.edits.length;
  let previous = draft.edits.at(-1);
  for (const edit of edits) {
    if (!replacesLast(previous, edit) && ++count > MAX_DRAFT_EDITS) return editLimitIssue;
    previous = edit;
  }
  for (const edit of edits) {
    applyValue(draft, edit);
    const last = draft.edits.at(-1);
    if (last && replacesLast(last, edit)) last.value = edit.value;
    else draft.edits.push(edit);
  }
}

function applyValue(draft: Draft, { path, value }: FieldEdit) {
  let node = draft.value;
  for (let index = 0; index < path.length - 1; index++) {
    node[path[index]] ??= /^\d+$/.test(path[index + 1]) ? [] : {};
    node = node[path[index]];
  }
  const key = path.at(-1)!;
  if (value === null) { if (Array.isArray(node)) node.splice(Number(key), 1); else delete node[key]; }
  else node[key] = JSON.parse(JSON.stringify(value));
}

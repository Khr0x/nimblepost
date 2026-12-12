import type { DraftLocation, RequestInfo, RequestInspection, ResponseMeta } from '../../desktop/api';
import { draftFrom, editDraft, type Config, type Draft } from './draft.ts';

export interface RequestTab {
  id: number;
  root: string | null;
  path: string;
  suggestedFolder?: string;
  source: RequestInfo | null;
  draft: Draft;
  environment: string;
  dotenvId?: number | null;
  baseUrl: string;
  response: ResponseMeta | null;
  body: string;
  offset: number;
  decoder?: TextDecoder;
  responseDraft?: string;
  restored?: boolean;
  recoveryNotice?: string;
  externalChange?: string;
}

export function proposalLocation(tab?: RequestTab): DraftLocation | undefined {
  return tab && !tab.path && tab.suggestedFolder ? { root: tab.root, folder: tab.suggestedFolder } : undefined;
}

export function untitledDraft(): Draft {
  return draftFrom({ name: 'Untitled', method: 'GET', url: '', revision: 0, diagnostics: [],
    document: { info: { name: 'Untitled', type: 'http' }, http: { method: 'GET', url: '' } } });
}

function clearTabResponse(tab: RequestTab) {
  tab.response = null; tab.body = ''; tab.offset = 0; tab.decoder = undefined;
  tab.responseDraft = undefined;
}

export function discardUntitledTab(tab: RequestTab) {
  tab.draft = untitledDraft();
  delete tab.suggestedFolder;
  tab.recoveryNotice = '';
  clearTabResponse(tab);
}

export function comparableRequestDocument(document: Config | undefined): string | undefined {
  return JSON.stringify(document, (_key, value) => {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return value;
    return Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]));
  });
}

export function refreshTabDraft(tab: RequestTab, fresh: RequestInfo): Draft {
  if (tab.draft.edits.length) {
    if (!tab.draft.sourceDocument || tab.draft.sourceDocument !== fresh.sourceDocument) {
      throw new Error('This request changed on disk. Save or Discard its pending changes before reopening it.');
    }
    tab.draft = { ...tab.draft, filePath: fresh.filePath, revision: fresh.revision, diagnostics: fresh.diagnostics };
  } else {
    tab.draft = draftFrom(fresh);
  }
  tab.source = fresh; tab.restored = false; tab.externalChange = '';
  return tab.draft;
}

export function refreshExternalTab(tab: RequestTab, inspection: RequestInspection, { bundled = false, reopen = false, discardEdits = false } = {}): boolean {
  const source = tab.draft.sourceDocument;
  const freshSource = inspection.request.sourceDocument;
  const contentChanged = inspection.contentChanged ?? (source !== undefined && freshSource !== undefined
    ? source !== freshSource
    : comparableRequestDocument(tab.source?.document) !== comparableRequestDocument(inspection.request.document));
  if (tab.draft.edits.length && !discardEdits) {
    if (inspection.changed || contentChanged) {
      tab.externalChange = 'This file changed outside NimblePost. Your draft is preserved. Reload from disk to discard it, or Save copy to keep both versions.';
    } else if (inspection.changed === false) {
      tab.externalChange = '';
    } else if (reopen) {
      tab.externalChange = 'This document revision expired. Your draft is preserved. Reload from disk to discard it, or Save copy to keep your edits.';
    }
    return false;
  }
  if (!inspection.changed && !contentChanged && !reopen && !discardEdits) { tab.externalChange = ''; return false; }
  tab.source = inspection.request; tab.draft = draftFrom(inspection.request);
  tab.externalChange = ''; tab.restored = false;
  const discardedResponseDraft = discardEdits && tab.responseDraft !== undefined
    && tab.responseDraft !== comparableRequestDocument(inspection.request.document);
  if (contentChanged || (!bundled && inspection.changed) || discardedResponseDraft) {
    clearTabResponse(tab);
  }
  return true;
}

export function followRequestMove(tab: RequestTab, path: string, request: RequestInfo): boolean {
  const edits = tab.draft.edits;
  if (tab.source?.name !== request.name && edits.some(edit => edit.path[0] === 'info' && (edit.path.length === 1 || edit.path[1] === 'name'))) {
    return false;
  }
  const draft = draftFrom(request);
  for (const edit of edits) editDraft(draft, edit.path, edit.value);
  Object.assign(tab, { path, source: request, draft, externalChange: '', recoveryNotice: '', restored: request.revision === 0 && edits.length > 0 });
  return true;
}

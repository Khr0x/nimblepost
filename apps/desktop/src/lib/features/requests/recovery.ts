import type { Collection, DotenvFile, FieldEdit } from '../../desktop/api';
import { editDraft, type Config, type Draft } from './draft.ts';
import type { RequestTab } from './request-tabs';

export interface RecoveryTab {
  id: number; root: string | null; path: string; suggestedFolder?: string; environment: string;
  value?: Config; edits: FieldEdit[]; sourceDocument?: string; dotenvId?: number;
}
export interface RecoverySnapshot {
  version: 1; workspaceId: number; activeTab: number | null; home: boolean; tabs: RecoveryTab[];
}
export interface RecoveryView {
  snapshot: RecoverySnapshot | null; warning: string | null; dotenvFiles?: Record<string, DotenvFile[]>;
}

export function captureRecovery(workspaceId: number, tabs: RequestTab[], activeId: number, draft: Draft | null, environment: string, home: boolean, dotenvId: number | null = null): RecoverySnapshot {
  return JSON.parse(JSON.stringify({ version: 1, workspaceId, activeTab: tabs.some(tab => tab.id === activeId) ? activeId : tabs.at(-1)?.id ?? null, home,
    tabs: tabs.map(tab => {
      const current = tab.id === activeId;
      const file = current ? dotenvId : tab.dotenvId;
      const { sourceDocument, value, edits } = current && draft ? draft : tab.draft;
      return { id: tab.id, root: tab.root, path: tab.path, environment: current ? environment : tab.environment,
        ...(!tab.path && tab.suggestedFolder ? { suggestedFolder: tab.suggestedFolder } : {}),
        ...(file == null ? {} : { dotenvId: file }),
        edits, ...(sourceDocument === undefined ? { value } : { sourceDocument }) };
    }) }));
}

export function restoreRecovery(snapshot: RecoverySnapshot, collections: Collection[]): RequestTab[] {
  return snapshot.tabs.map(saved => {
    const owner = collections.find(owner => owner.root === saved.root && !owner.warning);
    const missing = !!saved.path && (!owner || !owner.requests.includes(saved.path));
    const { sourceDocument } = saved;
    const draft: Draft = { revision: 0, value: saved.value ?? {}, edits: saved.edits, diagnostics: [], sourceDocument };
    if (sourceDocument !== undefined) {
      draft.value = JSON.parse(sourceDocument);
      draft.edits = [];
      for (const { path, value } of saved.edits) editDraft(draft, path, value);
    }
    const tab: RequestTab = { id: saved.id, root: owner?.root ?? null, path: saved.path, source: null,
      ...(!saved.path && saved.suggestedFolder ? { suggestedFolder: saved.suggestedFolder } : {}),
      draft, environment: owner?.environments.includes(saved.environment) ? saved.environment : '',
      dotenvId: owner ? saved.dotenvId : undefined,
      baseUrl: '', response: null, body: '', offset: 0, restored: true };
    if (missing) recoverAsUntitled(tab, 'The original file is unavailable.');
    else if (saved.path && saved.edits.length && sourceDocument === undefined) {
      recoverAsUntitled(tab, 'The original revision could not be verified.');
    }
    return tab;
  });
}

export function recoverAsUntitled(tab: RequestTab, reason: string) {
  tab.path = ''; tab.source = null; tab.draft.revision = 0; delete tab.draft.filePath; tab.restored = false; tab.externalChange = '';
  if (!tab.draft.edits.length) tab.draft.edits.push({ path: ['info', 'name'], value: tab.draft.value.info?.name ?? 'Untitled' });
  tab.recoveryNotice = `${reason} Your request was recovered as an unsaved copy; Save to choose a location.`;
}

export function detachMissingCollectionRequests(tabs: RequestTab[], root: string) {
  for (const tab of tabs) {
    if (tab.root !== root) continue;
    if (tab.path) recoverAsUntitled(tab, 'The collection folder is unavailable.');
    tab.root = null;
    tab.environment = '';
    tab.dotenvId = null;
  }
}

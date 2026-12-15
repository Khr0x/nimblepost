import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import type { RecoverySnapshot, RecoveryView } from '../features/requests/recovery';

let traceIpc = false;
export function traceNativeIpc() { traceIpc = true; }
const invoke = import.meta.env.VITE_NATIVE_VALIDATION === '1'
  ? async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
    if (!traceIpc) return tauriInvoke<T>(command, args);
    const start = performance.now();
    try { return await tauriInvoke<T>(command, args); }
    finally { performance.measure(`native-ipc:${command}`, { start, end: performance.now() }); }
  } : tauriInvoke;

export interface Collection { name: string; root: string; historyKey: string; requests: string[]; folders: string[]; folderNames?: Record<string, string>; environments: string[]; environmentColors?: Record<string, string>; bundled?: boolean; readOnly: boolean; warning?: string | null; missing?: boolean }
export interface WorkspaceView { workspaces: { id: number; name: string }[]; activeWorkspaceId: number; collections: Collection[]; activeCollection: string | null; warning: string | null; watchWarning?: string | null; validationPlan?: { url: string; responses?: boolean; responseDiagnostics?: boolean; fineProfile?: boolean; heapProfile?: boolean; profileReady?: boolean; treeOnly?: boolean; responseOnly?: boolean; heapInspector?: boolean; hideResponseView?: boolean } | null }
export interface CollectionChange { roots: string[]; warning: string | null; workspaceSelection: boolean; registry: boolean; history: boolean; agentDrafts: boolean }
interface WorkspaceRefresh { workspace: WorkspaceView | null; pending: boolean; environment: string | null }
export interface RequestInspection { request: RequestInfo; changed: boolean | null; contentChanged: boolean | null }
export interface DotenvFile { id: number; path: string; name: string; keys: string[] }
export interface FieldEdit { path: string[]; value: unknown }
export interface RequestInfo { filePath?: string; name: string; method: string; url: string; revision: number; document: Record<string, any>; sourceDocument?: string; diagnostics: string[] }
export interface RequestSummary { name: string; method: string }
export interface CurlImport {
  document: {
    info: { name: string; type: 'http' };
    http: { method: string; url: string; headers?: { name: string; value: string }[]; body?: { type: 'text' | 'json' | 'xml'; data: string } };
    settings: { followRedirects: false };
  };
  omittedCredentials: number[];
}
export interface CollectionImportPreview {
  name: string; folder: string; environment: string | null; requestCount: number; folderCount: number;
  items: { id: number; name: string; path: string; kind: 'folder' | 'request'; method: string | null; blocked: string | null; secretNames?: string[] }[];
  variables: { location: string; name: string; secret: boolean; disabled: boolean }[];
  diagnostics: { location: string; severity: 'warning' | 'blocked'; message: string }[];
}
export interface OpenApiCatalog { name: string; fileName: string; servers: { url: string; relative: boolean }[] }
interface CollectionImportSelection { folder: string; requestIds: number[]; reviewed: boolean; acceptOmissions: boolean }
let collectionImportId = 0;
export function nextCollectionImportId() { return ++collectionImportId; }
export interface DefaultsSource {
  path: string;
  headers: { name: string; disabled: boolean }[];
  variables: { name: string; disabled: boolean }[];
  auth: string | null;
  options: string[];
  httpOptions?: { timeout: string | null; followRedirects: boolean | null; maxRedirects: string | null };
  scripts: string[];
  tests: { name: string; disabled: boolean }[];
}
export interface DefaultsView { path: string; document: RequestInfo; ancestors: DefaultsSource[]; missing: boolean }
export interface VariablePreview { name: string; value: string | null; scope: string; path: string; secret: boolean; sensitive?: boolean }
export interface ResponseMeta {
  id: number; status: number; headers: { name: string; value: string }[];
  bodyBytes: number; elapsedMs: number; text: boolean; historyWarning: string | null;
  assertions?: { kind: 'declarative' | 'script'; index: number; status: 'passed' | 'failed' | 'error'; message: string }[];
}
export interface ResolvedVariable { name: string; value: string | null; scope: string | null; path: string | null; secret: boolean; sensitive?: boolean; missing: boolean }
export interface RequestResolution { origin: string | null; destinationIssue: string | null; variables: ResolvedVariable[] }
export interface DraftLocation { root: string | null; folder: string }
export interface SendInput { draftLocation?: DraftLocation; tabId: number; path: string; environment: string | null; dotenvId?: number | null; method: string; url: string; baseUrl: string; revision?: number; edits: FieldEdit[]; secrets: Record<string, string>; document?: Record<string, any> | string; approvedOrigin?: string }
export interface RunProgress { planned: number; started: number; executed: number; passed: number; failed: number; errors: number; cancelled: number }
export interface RunProgressEvent { runId: string; progress: RunProgress }
export interface RunPlanPreview { planId: number; folder: string | null; requests: string[]; iterations: number; environments: string[]; planned: number; origins: Record<string, string[]> }
export interface RunDataset { id: number; name: string }
export interface RunCollectionInput {
  root: string; folder: string | null; iterations: number; datasetId: number | null; environments: string[];
  secrets: Record<string, Record<string, string>>; delayMs: number; failFast: boolean; concurrency: number;
  retries: number; retryDelayMs: number; retryMutations: boolean; allowScripts: boolean;
  protectedEnvironments: string[]; approvedOrigins: Record<string, string[]>;
}
export interface RunSummary {
  runId: string; root: string; folder?: string; status: 'passed' | 'failed' | 'cancelled';
  iterations: number; delayMs: number; failFast: boolean; concurrency: number; retries: number; retryDelayMs: number;
  environments: string[]; planned: number; executed: number; passed: number; failed: number; errors: number; cancelled: number;
}
export interface HistoryEntry { timestamp: number; requestPath: string; collectionKey?: string; requestUrl?: string; method: string; status: number | null; outcome: string; elapsedMs: number; bodyBytes: number }
export interface HistoryView {
  entries: HistoryEntry[];
  warning: string | null;
  retention: { limit: number; defaultLimit: number; maxLimit: number } | null;
}
export interface CreateRequestInput { name: string; collectionRoot?: string; fileName?: string; method?: string; url?: string; folder?: string; edits?: FieldEdit[]; document?: Record<string, any> | string }
export interface RenameRequestInput { revision: number; name: string; fileName: string }
export interface RequestUpdate { collection: Collection; path: string; request: RequestInfo; activationWarning?: string }
export interface GitIssue { code: string; message: string }
export interface GitEntry { path: string; index: string; worktree: string; conflict: boolean; blockedReason: string | null }
export interface GitLocalBranch { name: string; oid: string; upstreamGone: boolean; checkedOut: boolean; merged: boolean }
export interface GitStatus {
  repoRoot: string; hasCheckoutDrafts: boolean; branch: string | null; headOid: string | null; revision: string; syncRevision: string;
  entries: GitEntry[]; outsideStagedCount: number; mutationBlock: GitIssue | null; commitBlock: GitIssue | null;
  upstream: string | null; ahead: number; behind: number;
  sync: {
    branches: GitLocalBranch[]; remotes: string[]; upstream: { remote: string; branch: string } | null;
    remoteBranches: { remote: string; branches: string[] }[] | null;
    upstreamBlock: GitIssue | null;
    worktreeBlock: GitIssue | null; remoteBlock: GitIssue | null;
  } | null;
}
export type GitSide = 'index' | 'worktree';
export type GitAction =
  | { kind: 'status' }
  | { kind: 'diff'; path: string; side: GitSide; revision: string }
  | { kind: 'stage'; path: string; revision: string; fileRevision: string; replacePartial: boolean }
  | { kind: 'stagePaths'; paths: string[]; revision: string }
  | { kind: 'unstage'; paths: string[]; revision: string }
  | { kind: 'commit'; paths: string[]; message: string; revision: string }
  | { kind: 'switchBranch'; branch: string; create: boolean; revision: string }
  | { kind: 'deleteBranch'; branch: string; oid: string; revision: string }
  | { kind: 'fetch'; remote: string; prune?: boolean; revision: string }
  | { kind: 'pull'; revision: string }
  | { kind: 'push'; remote: string; destination: string; revision: string };
export type GitReply =
  | { kind: 'status'; status: GitStatus }
  | { kind: 'diff'; text: string | null; binary: boolean; fileRevision: string | null }
  | { kind: 'mutation'; status: GitStatus | null; effect: 'applied' | 'notApplied' | 'unknown'; oid: string | null; branch: string | null; issue: GitIssue | null; selectionStable: boolean }
  | { kind: 'sync'; status: GitStatus | null; issue: GitIssue | null; worktreeChanged: boolean };

let gitOperationId = 0;
export function nextGitOperationId() { return ++gitOperationId; }

export interface AgentProposal { id: string; name: string; workspace: number; root: string; request: string | null; folder: string }
export type AgentClient = 'Codex' | 'Claude Code' | 'OpenCode';
export type McpAccess = 'browse' | 'requests' | 'full';
export type ClaudeScope = 'user' | 'project';
export interface AccessSetup { access: McpAccess | null; commands: Record<McpAccess, string> }
export interface ClaudeSetup extends AccessSetup { project: string | null }
export interface AgentCommands { claudeProject: Record<McpAccess, string>; opencode: string }
export interface AgentRegistration { configFile: string; alreadyRegistered: boolean }
export const api = {
  codexConnectionSetup: () => invoke<AccessSetup>('codex_connection_setup'),
  claudeConnectionSetup: (scope: ClaudeScope) => invoke<ClaudeSetup | null>('claude_connection_setup', { scope }),
  agentConnectionCommands: () => invoke<AgentCommands>('agent_connection_commands'),
  registerAgent: (client: AgentClient, access?: McpAccess, claudeScope?: ClaudeScope, claudeProject?: string) =>
    invoke<AgentRegistration | null>('register_agent', { client, access, claudeScope, claudeProject }),
  agentDrafts: () => invoke<AgentProposal[]>('list_agent_drafts'),
  openAgentDraft: (id: string) => invoke<{ original: RequestInfo; edits: FieldEdit[] }>('open_agent_draft', { id }),
  dismissAgentDraft: (id: string) => invoke<void>('dismiss_agent_draft', { id }),
  previewPostman: (id: number, collection: string, environment: string | null) => invoke<CollectionImportPreview>('preview_postman', { id, collection, environment }),
  chooseOpenApi: (id: number) => invoke<OpenApiCatalog | null>('choose_openapi', { id }),
  previewOpenApi: (id: number, server: number, origin: string | null) => invoke<CollectionImportPreview>('preview_openapi', { id, server, origin }),
  cancelCollectionImport: (id: number) => invoke<void>('cancel_collection_import', { id }),
  importCollection: (id: number, selection: CollectionImportSelection) => invoke<Collection | null>('import_collection', { id, selection }),
  previewCurlImport: (source: string) => invoke<CurlImport>('preview_curl_import', { source }),
  git: (root: string, operationId: number, action: GitAction, checkoutDraftFiles: string[]) => invoke<GitReply>('git_operation', { input: { root, operationId, action, checkoutDraftFiles } }),
  cancelGit: (operationId: number) => invoke<void>('git_cancel', { operationId }),
  recovery: () => invoke<RecoveryView>('read_recovery'),
  saveRecovery: (snapshot: RecoverySnapshot) => invoke<void>('save_recovery', { snapshot }),
  workspace: () => invoke<WorkspaceView>('read_workspace'),
  applyWorkspaceSelection: (allowSwitch: boolean) => invoke<WorkspaceRefresh>('apply_workspace_selection', { allowSwitch }),
  refreshWorkspaceRegistry: (allowSwitch: boolean) => invoke<WorkspaceRefresh>('refresh_workspace_registry', { allowSwitch }),
  followRequestMove: (root: string, path: string, source: string, reopen: boolean) => invoke<{ path: string; request: RequestInfo } | null>('follow_request_move', { root, path, source, reopen }),
  refreshCollections: () => invoke<WorkspaceView>('refresh_collections'),
  inspectRequest: (root: string, path: string, revision: number, reopen = false) => invoke<RequestInspection>('inspect_request', { root, path, revision, reopen }),
  createWorkspace: (name: string) => invoke<WorkspaceView>('create_workspace', { name }),
  renameWorkspace: (id: number, name: string) => invoke<WorkspaceView>('rename_workspace', { id, name }),
  removeWorkspace: (id: number) => invoke<WorkspaceView>('remove_workspace', { id }),
  selectWorkspace: (id: number) => invoke<WorkspaceView>('select_workspace', { id }),
  selectCollection: (root: string) => invoke<Collection>('select_collection', { root }),
  removeCollection: (root: string, missingOnly: boolean) => invoke<WorkspaceView>('remove_collection', { root, missingOnly }),
  open: () => invoke<Collection | null>('choose_collection'),
  example: () => invoke<Collection>('open_example'),
  createCollection: (name: string, folder: string, activate = true, expectedBase?: string) =>
    invoke<Collection | null>('create_collection', { name, folder, activate, expectedBase }),
  collectionBase: () => invoke<string | null>('read_collection_base'),
  chooseCollectionBase: () => invoke<string | null>('choose_collection_base'),
  clearCollectionBase: () => invoke<void>('clear_collection_base'),
  createRequest: (input: CreateRequestInput) => invoke<RequestUpdate>('create_request', { input }),
  createFolder: (parent: string, name: string, folder: string) => invoke<Collection>('create_folder', { parent, name, folder }),
  renameFolder: (folder: string, name: string) => invoke<Collection>('rename_folder', { folder, name }),
  renameRequest: (input: RenameRequestInput) => invoke<RequestUpdate>('rename_request', { input }),
  prepareRequestDelete: (path: string, editorRevision: number, inspectSource: boolean, allowExpired: boolean) =>
    invoke<{ revision: number; name: string; sourceDocument?: string }>('prepare_request_delete', { path, editorRevision, inspectSource, allowExpired }),
  cancelRequestDelete: (revision: number) => invoke<void>('cancel_request_delete', { revision }),
  deleteRequest: (revision: number) => invoke<Collection>('delete_request', { revision }),
  duplicateRequest: (input: RenameRequestInput) => invoke<RequestUpdate>('duplicate_request', { input }),
  request: (path: string) => invoke<RequestInfo>('read_request', { path }),
  requestSummaries: (root: string, paths: string[]) => invoke<Record<string, RequestSummary>>('read_request_summaries', { root, paths }),
  send: (input: SendInput) => invoke<ResponseMeta>('send_request', { input }),
  cancel: () => invoke<void>('cancel_request'),
  chooseRunDataset: () => invoke<RunDataset | null>('choose_run_dataset'),
  prepareCollectionRun: (input: RunCollectionInput) => invoke<RunPlanPreview>('prepare_collection_run', { input }),
  runCollection: (runId: string, planId: number, input: RunCollectionInput) => invoke<RunSummary>('run_collection', { runId, planId, input }),
  cancelCollectionRun: (runId: string, planId: number) => invoke<boolean>('cancel_collection_run', { runId, planId }),
  chunk: (id: number, offset: number) => invoke<string>('read_response', { id, offset }),
  releaseResponse: (id: number) => invoke<void>('release_response', { id }),
  save: (revision: number, edits: FieldEdit[]) => invoke<RequestInfo>('save_document', { input: { revision, edits } }),
  requestSources: (path: string | null, draftLocation?: DraftLocation) => invoke<DefaultsSource[]>('read_request_sources', { path, draftLocation }),
  defaults: (folder: string, inspectOnly = false) => invoke<DefaultsView>('read_defaults', { folder, inspectOnly }),
  createFolderDefaults: (folder: string, edits: FieldEdit[]) => invoke<RequestInfo>('create_folder_defaults', { folder, edits }),
  environment: (name: string) => invoke<RequestInfo>('read_environment', { name }),
  inspectEnvironment: (name: string) => invoke<RequestInfo>('read_environment', { name, inspectOnly: true }),
  variables: (path: string | null, environment: string | null, dotenvId: number | null, draftLocation?: DraftLocation) => invoke<VariablePreview[]>('read_variable_context', { path, environment, dotenvId, draftLocation }),
  releaseEditorRevision: (revision: number) => invoke<void>('release_editor_revision', { revision }),
  createEnvironment: (name: string, inspectOnly: boolean, copyRevision?: number) => invoke<RequestInfo>('create_environment', { name, inspectOnly, copyRevision }),
  deleteEnvironment: (revision: number) => invoke<void>('delete_environment', { revision }),
  resolveRequest: (input: SendInput) => invoke<RequestResolution>('resolve_request', { input }),
  importEnvironment: () => invoke<RequestInfo | null>('import_environment'),
  chooseDotenv: () => invoke<DotenvFile | null>('choose_dotenv'),
  importEnvironmentKeys: (name: string, keys: string[]) => invoke<RequestInfo>('import_environment_keys', { name, keys }),
  exportEnvironment: (name: string) => invoke<boolean>('export_environment', { name }),
  history: () => invoke<HistoryView>('read_history'),
  setHistoryLimit: (limit: number) => invoke<HistoryView>('set_history_limit', { limit }),
  clearHistory: () => invoke<void>('clear_history'),
};

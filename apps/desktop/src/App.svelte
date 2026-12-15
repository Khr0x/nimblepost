<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { version as appVersion } from '../package.json';
  import { isTauri } from '@tauri-apps/api/core';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { listen } from '@tauri-apps/api/event';
  import { applyAppearance, resolveScheme, saveAppearance, type Appearance } from '$lib/layout/theme';
  import { SIDEBAR_MIN_WIDTH, sidebarMaxWidth, clampSidebarWidth, readSidebarWidth, saveSidebarWidth } from '$lib/layout/sidebar';
  import { RESPONSE_DEFAULT_HEIGHT, responseMinHeight, responseMaxHeight, clampResponseHeight, readResponseHeight, saveResponseHeight } from '$lib/features/responses/response-layout';
  import { api, type AgentProposal, type Collection, type CollectionChange, type CurlImport, type WorkspaceView, type ResponseMeta, type HistoryView, type RequestInfo, type RequestSummary, type SendInput, type VariablePreview } from '$lib/desktop/api';
  import { fileTree, folderLabel, requestFolderLabels, type TreeNode, type TreeKind } from '$lib/features/collections/tree';
  import { environmentColor } from '$lib/features/environments/appearance';
  import { readPreviewPreferences, savePreviewPreferences } from '$lib/features/environments/preview-preferences';
  import { environmentSecrets } from '$lib/features/environments/secrets';
  import { defaultsFilePath, refreshDefaultsTabs, refreshDescendantDefaults } from '$lib/features/collections/defaults';
  import CollectionImport from '$lib/features/collections/CollectionImport.svelte';
  import CollectionTree from '$lib/features/collections/CollectionTree.svelte';
  import { recordStage } from '$lib/desktop/native-profile';
  import { draftFrom, editDraft, editLimitIssue, type Draft, type Config } from '$lib/features/requests/draft';
  import { invalidateGitIndex } from '$lib/features/collections/git-index';
  import { gitDraftMatcher, gitFilePath, isGitPathWithin } from '$lib/features/collections/git-drafts';
  import { proposalLocation, comparableRequestDocument, untitledDraft, discardUntitledTab, followRequestMove, refreshTabDraft, refreshExternalTab, type RequestTab } from '$lib/features/requests/request-tabs';
  import { captureRecovery, restoreRecovery, recoverAsUntitled, detachMissingCollectionRequests, type RecoverySnapshot, type RecoveryView } from '$lib/features/requests/recovery';
  import UrlInput from '$lib/features/requests/UrlInput.svelte';
  import { editRequestUrl, requestUrlWithParams } from '$lib/features/requests/request-url';
  import RequestEditor from '$lib/features/requests/RequestEditor.svelte';
  import { httpOptionPath, invalidHttpOptions } from '$lib/features/requests/http-options';
  import RequestTabs from '$lib/features/requests/RequestTabs.svelte';
  let validationHideResponseView = $state(false);
  import ResponseText from '$lib/features/responses/ResponseText.svelte';
  import AgentSetup from '$lib/features/workspaces/AgentSetup.svelte';
  import Settings from '$lib/features/settings/Settings.svelte';
  import codexLogo from './assets/agents/codex.svg';
  import claudeCodeLogo from './assets/agents/claude-code.svg';
  import openCodeLogo from './assets/agents/opencode.svg';
  import brandLight from './assets/nimblepost-glyph-light.svg';
  import brandDark from './assets/nimblepost-glyph-dark.svg';
  import { Button, buttonVariants } from '$lib/components/ui/button';
  import { Input } from '$lib/components/ui/input';
  import * as Breadcrumb from '$lib/components/ui/breadcrumb';
  import * as Dialog from '$lib/components/ui/dialog';
  import { Separator } from '$lib/components/ui/separator';
  import * as Select from '$lib/components/ui/select';
  import * as ContextMenu from '$lib/components/ui/context-menu';
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu';
  import { Check, ChevronDown, ClipboardPaste, Copy, Ellipsis, FileInput, Folder, FolderOpen, FolderPlus, GitCompareArrows, History, House, Inbox, LoaderCircle, LockKeyhole, Monitor, Moon, Palette, Pencil, Play, Plug, Plus, RotateCcw, Save, Send, Settings2, Shield, Sun, Trash2, X } from '@lucide/svelte';

  let { initialAppearance, systemTheme }: { initialAppearance: Appearance; systemTheme: MediaQueryList } = $props();
  let appearance = $state(untrack(() => initialAppearance));
  let systemDark = $state(untrack(() => systemTheme.matches));
  const scheme = $derived(resolveScheme(appearance.mode, systemDark));
  const modeOptions = [
    { value: 'light', label: 'Light', icon: Sun },
    { value: 'dark', label: 'Dark', icon: Moon },
    { value: 'system', label: 'System', icon: Monitor },
  ] as const;
  const paletteOptions = [
    { value: 'nimble', label: 'Nimble' },
    { value: 'ocean', label: 'Ocean' },
    { value: 'violet', label: 'Violet' },
  ] as const;
  let sidebarWidth = $state(readSidebarWidth());
  let viewportWidth = $state(window.innerWidth);
  const visibleSidebarWidth = $derived(clampSidebarWidth(sidebarWidth, viewportWidth));
  let resizingSidebar = $state(false);
  let sidebarDrag: { pointerId: number; x: number; width: number } | null = null;
  function startSidebarResize(event: PointerEvent) {
    if (event.button !== 0 || sidebarDrag) return;
    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    sidebarDrag = { pointerId: event.pointerId, x: event.clientX, width: visibleSidebarWidth };
    resizingSidebar = true;
  }
  function resizeSidebar(event: PointerEvent) {
    if (sidebarDrag?.pointerId !== event.pointerId) return;
    sidebarWidth = clampSidebarWidth(sidebarDrag.width + event.clientX - sidebarDrag.x, viewportWidth);
  }
  function finishSidebarResize(event: PointerEvent) {
    if (sidebarDrag?.pointerId !== event.pointerId) return;
    sidebarDrag = null; resizingSidebar = false;
    saveSidebarWidth(sidebarWidth);
  }
  function sidebarResizeKey(event: KeyboardEvent) {
    const widths: Record<string, number> = { ArrowLeft: visibleSidebarWidth - 16, ArrowRight: visibleSidebarWidth + 16, Home: SIDEBAR_MIN_WIDTH, End: sidebarMaxWidth(viewportWidth) };
    if (!(event.key in widths)) return;
    event.preventDefault();
    sidebarWidth = clampSidebarWidth(widths[event.key], viewportWidth);
    saveSidebarWidth(sidebarWidth);
  }
  function resetSidebarWidth() { sidebarWidth = SIDEBAR_MIN_WIDTH; saveSidebarWidth(sidebarWidth); }
  let responseHeight = $state(readResponseHeight());
  let responseAreaHeight = $state(0);
  const visibleResponseHeight = $derived(clampResponseHeight(responseHeight, responseAreaHeight));
  let resizingResponse = $state(false);
  let responseDrag: { pointerId: number; y: number; height: number } | null = null;
  function startResponseResize(event: PointerEvent) {
    if (event.button !== 0 || responseDrag) return;
    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    responseDrag = { pointerId: event.pointerId, y: event.clientY, height: visibleResponseHeight };
    resizingResponse = true;
  }
  function resizeResponse(event: PointerEvent) {
    if (responseDrag?.pointerId !== event.pointerId) return;
    responseHeight = clampResponseHeight(responseDrag.height + responseDrag.y - event.clientY, responseAreaHeight);
  }
  function finishResponseResize(event: PointerEvent) {
    if (responseDrag?.pointerId !== event.pointerId) return;
    responseDrag = null; resizingResponse = false;
    saveResponseHeight(responseHeight);
  }
  function responseResizeKey(event: KeyboardEvent) {
    const heights: Record<string, number> = { ArrowUp: visibleResponseHeight + 16, ArrowDown: visibleResponseHeight - 16, Home: responseMinHeight(responseAreaHeight), End: responseMaxHeight(responseAreaHeight) };
    if (!(event.key in heights)) return;
    event.preventDefault();
    responseHeight = clampResponseHeight(heights[event.key], responseAreaHeight);
    saveResponseHeight(responseHeight);
  }
  function resetResponseHeight() { responseHeight = RESPONSE_DEFAULT_HEIGHT; saveResponseHeight(responseHeight); }
  $effect(() => applyAppearance(scheme, appearance.palette));
  $effect(() => saveAppearance(appearance));
  $effect(() => {
    if (appearance.mode !== 'system') return;
    const syncSystem = () => { systemDark = systemTheme.matches; };
    syncSystem();
    systemTheme.addEventListener('change', syncSystem);
    return () => systemTheme.removeEventListener('change', syncSystem);
  });
  $effect(() => {
    if (!isTauri()) return;
    const nativeTheme = appearance.mode === 'system' ? null : appearance.mode;
    void getCurrentWindow().setTheme(nativeTheme).catch(error => console.warn('Window theme could not be updated.', error));
  });

  let workspace = $state<WorkspaceView | null>(null);
  let requestSummaries = $state<Record<string, Record<string, RequestSummary>>>({});
  let summariesPending = $state(false);
  let visibleSummaryRequests: { root: string; paths: string[] }[] = [];
  const summaryAttempts = new Map<string, Set<string>>();
  function pruneSummaries(root: string, attempts: Set<string>) {
    const visible = new Set(visibleSummaryRequests.find(item => item.root === root)?.paths ?? []);
    // Keep the current viewport and a bounded recent set, including failed reads.
    const limit = Math.max(512, visible.size);
    for (const path of attempts) {
      if (attempts.size <= limit) break;
      if (visible.has(path)) continue;
      attempts.delete(path);
      if (requestSummaries[root]) delete requestSummaries[root][path];
    }
  }
  let summariesRunning = false, summariesDisposed = false;
  onMount(() => () => { summariesDisposed = true; });
  function visibleRequests(owners: typeof visibleSummaryRequests) {
    visibleSummaryRequests = owners;
    void loadVisibleSummaries();
  }
  async function loadVisibleSummaries() {
    if (summariesRunning || summariesDisposed) return;
    summariesRunning = true; summariesPending = true;
    const started = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
    let completed = 0;
    try {
      // One IPC at a time; scrolling replaces the next window instead of queuing it.
      while (!summariesDisposed) {
        const needsSummary = (root: string, path: string) => !summaryAttempts.get(root)?.has(path);
        const owner = visibleSummaryRequests.find(owner => owner.paths.some(path => needsSummary(owner.root, path)));
        if (!owner) break;
        const paths = owner.paths.filter(path => needsSummary(owner.root, path)).slice(0, 128);
        const attempts = summaryAttempts.get(owner.root) ?? new Set<string>();
        summaryAttempts.set(owner.root, attempts);
        const previous = new Map(paths.map(path => [path, requestSummaries[owner.root]?.[path]]));
        // Missing/invalid YAML also counts as attempted, so it cannot cause a retry loop.
        for (const path of paths) attempts.add(path);
        try {
          const readStarted = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
          const summaries = await api.requestSummaries(owner.root, paths);
          if (import.meta.env.VITE_NATIVE_VALIDATION === '1') recordStage('summaries-ipc', readStarted, paths.length);
          completed += paths.length;
          // A refresh, workspace switch or removed path invalidates the pending read.
          if (summariesDisposed || summaryAttempts.get(owner.root) !== attempts) continue;
          const renderStarted = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
          requestSummaries[owner.root] ??= {};
          const cache = requestSummaries[owner.root];
          for (const path of paths) {
            const current = cache[path];
            // Opening or saving a request can supply a newer label during the read.
            if (current !== previous.get(path)) continue;
            const summary = summaries[path];
            if (!summary) delete cache[path];
            else if (current?.name !== summary.name || current.method !== summary.method) cache[path] = summary;
          }
          if (import.meta.env.VITE_NATIVE_VALIDATION === '1') {
            recordStage('summaries-assign', renderStarted, Object.keys(summaries).length);
            void tick().then(() => recordStage('summaries-dom-flush', renderStarted, Object.keys(summaries).length));
          }
        } catch (error) {
          if (!summariesDisposed && summaryAttempts.get(owner.root) === attempts) console.warn('Request labels could not be loaded.', error);
        } finally {
          if (!summariesDisposed && summaryAttempts.get(owner.root) === attempts) pruneSummaries(owner.root, attempts);
        }
      }
    } finally {
      summariesRunning = false;
      if (!summariesDisposed) summariesPending = false;
      if (import.meta.env.VITE_NATIVE_VALIDATION === '1') recordStage('summaries-load', started, completed);
    }
  }
  const treeCache = new Map<string, { requests: string[]; folders: string[]; folderNames: Record<string, string>; bundled: boolean; nodes: TreeNode[] }>();
  const samePaths = (next: string[], previous: string[]) => next.length === previous.length && next.every((path, index) => path === previous[index]);
  let treeView = $state<CollectionTree | null>(null);
  const collectionTrees = $derived((workspace?.collections ?? []).map(owner => ({ owner, nodes: collectionTree(owner) })));
  function collectionTree(owner: Collection) {
    const cached = treeCache.get(owner.root);
    const folderNames = owner.folderNames ?? {};
    const labels = Object.entries(folderNames);
    if (cached && cached.bundled === !!owner.bundled && samePaths(owner.requests, cached.requests) && samePaths(owner.folders, cached.folders)
      && labels.length === Object.keys(cached.folderNames).length && labels.every(([path, name]) => cached.folderNames[path] === name)) return cached.nodes;
    const started = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
    const nodes = fileTree(owner.requests, owner.folders, folderNames, owner.bundled);
    treeCache.set(owner.root, { requests: [...owner.requests], folders: [...owner.folders], folderNames: { ...folderNames }, bundled: !!owner.bundled, nodes });
    if (import.meta.env.VITE_NATIVE_VALIDATION === '1') recordStage('tree-build', started, owner.requests.length + owner.folders.length);
    return nodes;
  }
  $effect(() => {
    const roots = new Set((workspace?.collections ?? []).map(owner => owner.root));
    for (const root of treeCache.keys()) if (!roots.has(root)) treeCache.delete(root);
    untrack(() => {
      for (const root of summaryAttempts.keys()) if (!roots.has(root)) summaryAttempts.delete(root);
      for (const root of Object.keys(requestSummaries)) if (!roots.has(root)) delete requestSummaries[root];
    });
  });
  let workspaceValue = $state('1');
  const workspaceOptions = $derived((workspace?.workspaces ?? [{ id: 1, name: 'My Workspace' }]).map(item => ({ value: String(item.id), label: item.name })));
  $effect(() => { workspaceValue = String(workspace?.activeWorkspaceId ?? 1); });
  let collection = $state<Collection | null>(null);
  let home = $state(false);
  const welcomeCollection = $derived(home ? null : collection);
  let selected = $state('');
  let requestName = $state('');
  let requestNameEdit = $state<string | null>(null);
  const requestNameChanged = $derived(!!requestNameEdit?.trim() && requestNameEdit.trim() !== requestName);
  let method = $state('GET');
  const methodOptions = $derived(Array.from(new Set([method, 'GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'])).map(value => ({ value, label: value })));
  let url = $state('');
  let urlTyping = $state<string | null>(null);
  let urlEditIssue = $state('');
  function restoreUrlInput() { urlTyping = null; urlEditIssue = ''; }
  $effect(() => { activeRequestTab; restoreUrlInput(); });
  let environment = $state('');
  let dotenvId = $state<number | null>(null);
  const environmentOptions = $derived([{ value: '0', label: 'No environment' }, ...(collection?.environments ?? []).map((name, index) => ({ value: String(index + 1), label: name }))]);
  let baseUrl = $state('');
  let busy = $state(false);
  let loading = $state(true);
  let updatingWorkspace = $state(false);
  let error = $state('');
  let response = $state<ResponseMeta | null>(null);
  let body = $state('');
  let offset = $state(0);
  let chunkLoading = $state(false);
  let decoder = new TextDecoder();
  let selectionVersion = 0;
  let draft = $state<Draft | null>(null);
  const queryRows = $derived(Array.isArray(draft?.value.http?.params) ? draft.value.http.params as Config[] : []);
  const displayedUrl = $derived(urlTyping ?? requestUrlWithParams(url, queryRows));
  const hasSensitiveParams = $derived(queryRows.some(row => !row.disabled && row.type === 'query' && row.sensitive === true));
  let bodyEditorReset = $state(0);
  // Native inputs can show rejected text even when the draft itself did not change.
  let rejectedRequestEdit = $state(0);
  let requestTabs = $state<RequestTab[]>([]);
  let activeRequestTab = $state(0);
  let requestSection = $state('Params');
  const pendingResponseBodies = new Set<number>();
  async function releaseResponseBody(id: number) {
    if (!pendingResponseBodies.delete(id)) return;
    try { await api.releaseResponse(id); }
    catch (e) { console.warn('Response body could not be released.', e); }
  }
  $effect(() => {
    // A refresh or a bulk tab removal can discard a response without closing it individually.
    const visibleIds = new Set(requestTabs.map(tab => (tab.id === activeRequestTab ? response : tab.response)?.id));
    for (const id of pendingResponseBodies) if (!visibleIds.has(id)) void releaseResponseBody(id);
  });
  let nextRequestTab = 0;
  let closingRequestTab = $state<number | null>(null);
  let closeTabError = $state('');
  let closeAfterSave: number | null = null;
  const closingTab = $derived(requestTabs.find(item => item.id === closingRequestTab));
  const closingTabReadOnly = $derived(workspace?.collections.some(item => item.root === closingTab?.root && (item.readOnly || !!item.warning)) ?? false);
  const untitled = $derived(!!draft && !selected);
  const workbenchOpen = $derived(!home && (!!selected || !!draft || requestTabs.length > 0));
  $effect(() => { if (!workbenchOpen || !draft) requestSection = 'Params'; });
  const unsavedTabs = $derived(requestTabs.some(item => item.id === activeRequestTab ? !!draft?.edits.length : !!item.draft.edits.length));
  const isEdited = $derived(!!draft?.edits.length);
  const invalidRequestOptions = $derived(invalidHttpOptions(draft?.value.settings, draft?.edits ?? [], httpOptionPath));
  const requestOptionsIssue = $derived(invalidRequestOptions[0]?.error ?? '');
  let activeToolId = $state<string | null>(null);
  let envDraft = $state<Draft | null>(null);
  $effect(() => {
    const revision = envDraft?.revision;
    if (revision) return () => {
      void api.releaseEditorRevision(revision).catch(e => console.warn('Environment revision could not be released.', e));
    };
  });
  let environmentTab = $state(false);
  const environmentOpen = $derived(activeToolId === 'environments');
  let managedEnvironment = $state('');
  let environmentError = $state('');
  let variableContextVersion = $state(0);
  let DefaultsEditor = $state<typeof import('$lib/features/collections/DefaultsEditor.svelte').default | null>(null);
  type DefaultsTab = { id: string; folder: string; pending: boolean; dirty: boolean; editor?: { save: () => Promise<boolean>; refreshFromDisk: () => Promise<void>; refreshSources: () => Promise<void> } };
  let defaultsTabs = $state<DefaultsTab[]>([]);
  let nextDefaultsTab = 0;
  let closingTool = $state<{ id: string; title: string } | null>(null);
  const collectionEditorsDirty = $derived(!!envDraft?.edits.length || defaultsTabs.some(tab => tab.dirty));
  const workspaceEditorsDirty = $derived(unsavedTabs || isEdited || collectionEditorsDirty);
  let GitChanges = $state<typeof import('$lib/features/collections/GitChanges.svelte').default | null>(null);
  type GitTab = { id: string; collection: Collection; repoRoot: string | null; filesVersion: number; operating: boolean; panel?: { cancel: () => Promise<void> } };
  let gitTabs = $state<GitTab[]>([]);
  const gitOperating = $derived(gitTabs.some(tab => tab.operating));
  let runnerRunning = $state(false);
  let runnerTarget = $state<{ owner: Collection; folder: string | null; folderLabel: string | null } | null>(null);
  let RunCollection = $state<typeof import('$lib/features/runner/RunCollection.svelte').default | null>(null);
  let runReturnFocus: HTMLElement | null = null;
  const approvedRunOrigins = new Map<string, Set<string>>();
  const workspaceBusy = $derived(busy || loading || gitOperating || runnerRunning || defaultsTabs.some(tab => tab.pending));
  let nextGitTab = 0;
  let gitOpening = false;
  const draftLocation = $derived(untitled ? proposalLocation(requestTabs.find(item => item.id === activeRequestTab)) : undefined);
  const variableContextKey = $derived(JSON.stringify([collection?.root, selected, draftLocation, environment, dotenvId, draft?.revision, variableContextVersion]));
  let inherited = $state<VariablePreview[]>([]), loadedContext = $state(''), variableIssue = $state('');
  $effect(() => {
    const key = variableContextKey;
    if (!workbenchOpen) return;
    const path = selected || null, env = environment || null, file = dotenvId;
    let current = true;
    inherited = []; loadedContext = ''; variableIssue = '';
    void untrack(() => api.variables(path, env, file, draftLocation)).then(rows => {
      if (current) { inherited = rows; loadedContext = key; }
    }).catch(() => { if (current) variableIssue = 'Inherited variables could not be loaded. Change environment or reopen the request to retry.'; });
    return () => { current = false; };
  });
  const variables = $derived.by(() => {
    const rows = new Map<string, VariablePreview>((loadedContext === variableContextKey ? inherited : []).map(row => [row.name, row]));
    for (const row of Array.isArray(draft?.value.runtime?.variables) ? draft?.value.runtime.variables : []) {
      if (row.disabled || typeof row.name !== 'string' || !/^[\w.-]+$/.test(row.name)) continue;
      const text = typeof row.value === 'string' ? row.value : row.value?.data;
      rows.set(row.name, { name: row.name, value: row.secret || row.sensitive ? null : typeof text === 'string' ? text : null,
        scope: 'request', path: '', secret: row.secret === true, sensitive: row.sensitive === true });
    }
    if (baseUrl) {
      const previous = rows.get('baseUrl');
      rows.set('baseUrl', { name: 'baseUrl', value: previous?.secret || previous?.sensitive ? null : baseUrl,
        scope: 'runtime', path: '', secret: previous?.secret ?? false, sensitive: previous?.sensitive });
    }
    return [...rows.values()].sort((a, b) => a.name.localeCompare(b.name));
  });

  let EnvironmentManager = $state<typeof import('$lib/features/environments/EnvironmentManager.svelte').default | null>(null);
  let addingEnvironment = $state(false);
  type AttachedEnvFile = NonNullable<Awaited<ReturnType<typeof api.chooseDotenv>>>;
  const envFilesByCollection = new SvelteMap<string, AttachedEnvFile[]>();
  const attachedEnvFiles = $derived(envFilesByCollection.get(collection?.root ?? '') ?? []);
  const activeEnvFile = $derived(attachedEnvFiles.find(file => file.id === dotenvId));
  let selectedEnvFile = $state<AttachedEnvFile | null>(null);
  let envFileImport = $state<AttachedEnvFile | null>(null);
  let copyEnvironmentRevision = $state<number | undefined>(undefined);
  let deletingEnvironment = $state(false);
  const requestPreviewTitle = 'Request preview';
  let resolutionOpen = $state(false);
  const previewPreferences = $state(readPreviewPreferences());
  $effect(() => {
    savePreviewPreferences({
      compare: previewPreferences.compare,
      preferWide: previewPreferences.preferWide,
      preferredWidth: previewPreferences.preferredWidth,
    });
  });
  let previousPreviewEnvironment: string | null = null;
  $effect.pre(() => {
    if (loading || !draft) return;
    const next = dotenvId === null ? environment : null;
    untrack(() => {
      // Keep the same pair when the comparison environment becomes active.
      if (next !== null && previousPreviewEnvironment !== null && previousPreviewEnvironment !== next && next === previewPreferences.compare) {
        previewPreferences.compare = previousPreviewEnvironment;
      }
    });
    previousPreviewEnvironment = next;
  });
  let requestLayoutWidth = $state(0);
  const previewStacked = $derived(requestLayoutWidth < 720);
  let sendMenuTrigger = $state<HTMLButtonElement | null>(null);
  async function closeRequestResolution() {
    resolutionOpen = false;
    await tick();
    sendMenuTrigger?.focus();
  }
  let protectedSend = $state.raw<{ key: string; input: SendInput } | null>(null);
  const approvedOrigins = new Map<string, string>();
  const protections = new SvelteMap<string, boolean>();
  const protectionKey = (root: string, name: string) => 'nimblepost.protectedEnvironment.' + JSON.stringify([root, name]);
  function environmentProtected(name: string, owner = collection) {
    if (!name || !owner) return false;
    const key = protectionKey(owner.root, name);
    try { return protections.get(key) ?? localStorage.getItem(key) === 'true'; }
    catch { return protections.get(key) ?? false; }
  }
  function setEnvironmentProtection(root: string, name: string, enabled: boolean) {
    const key = protectionKey(root, name);
    protections.set(key, enabled);
    approvedOrigins.delete(key);
    approvedRunOrigins.delete(key);
    try {
      if (enabled) localStorage.setItem(key, 'true');
      else localStorage.removeItem(key);
    } catch {
      environmentError = 'Protection could not be saved to this profile. The setting applies to this session.';
    }
  }
  const activeEnvironmentColor = $derived(environmentColor(collection?.environmentColors?.[environment]));
  const activeEnvironmentProtected = $derived(environmentProtected(environment, collection));
  let environmentMenuTrigger = $state<HTMLButtonElement | null>(null);
  let newEnvironment = $state('');
  let managedSecretNames = $state<string[]>([]);
  const secretsByEnvironment = new SvelteMap<string, Record<string, string>>();
  let requestSecrets = $state<Record<string, string>>({});
  const secrets = $derived({ ...secretsByEnvironment.get(environment), ...requestSecrets });
  const providedRequestSecrets = $derived([
    ...Object.keys(secrets),
    ...(loadedContext === variableContextKey ? inherited.filter(row => row.scope === 'dotenv').map(row => row.name) : []),
  ]);
  let history = $state<HistoryView>({ entries: [], warning: null, retention: null });
  const historyCollections = $derived(new Map(workspace?.collections.map(owner => [owner.historyKey, owner])));
  const historyDate = new Intl.DateTimeFormat('en', { dateStyle: 'medium', timeStyle: 'medium' });
  function formatHistoryDate(timestamp: number) {
    const date = new Date(timestamp * 1000);
    return Number.isNaN(date.getTime()) ? 'Unknown date' : historyDate.format(date);
  }
  let historyOpen = $state(false);
  let settingsOpen = $state(false);
  let clearingHistory = $state(false);
  const toolTabs = $derived([
    ...gitTabs.map(tab => ({ id: tab.id, kind: 'git' as const,
      label: gitTabs.length > 1 ? 'Git Changes · ' + tab.collection.name : 'Git Changes',
      title: 'Git Changes for ' + tab.collection.name })),
    ...(historyOpen ? [{ id: 'history', kind: 'history' as const, label: 'History', title: 'History' }] : []),
    ...(environmentTab && collection ? [{ id: 'environments', kind: 'environments' as const, label: 'Environments',
      title: 'Environments for ' + collection.name, dirty: !!envDraft?.edits.length }] : []),
    ...defaultsTabs.map(tab => {
      const label = tab.folder ? folderLabel(tab.folder, collection?.folderNames) : 'Collection';
      const title = tab.folder ? 'Folder settings · ' + tab.folder : 'Collection settings';
      return { id: tab.id, kind: 'defaults' as const, label, title, dirty: tab.dirty };
    }),
  ]);
  let notice = $state('');
  let recoveryReady = $state(false);
  let recoveryBlocked = $state(false);
  let recoveryWarning = $state('');
  let watchWarning = $state('');
  let lastWatchWarning = '';
  const activeExternalChange = $derived(requestTabs.find(item => item.id === activeRequestTab)?.externalChange ?? '');
  const pendingExternalRoots = new Set<string>();
  let pendingWorkspaceSelection = $state(false);
  let pendingRegistryRefresh = $state(false);
  let selectionWaiting = $state(false);
  let registryWaiting = $state(false);
  const workspaceChangeWaiting = $derived(selectionWaiting || registryWaiting);
  let profileTimer: ReturnType<typeof setTimeout> | undefined;
  let historyChanged = false;
  let agentDraftsChanged = false;
  let externalTimer: ReturnType<typeof setTimeout> | undefined;
  let externalDisposed = false;
  let closingWindow = $state(false);
  let recoveryWrite: Promise<boolean> | null = null;
  let recoveryPending: RecoverySnapshot | null = null;
  const requestSaved = $derived(notice === 'Request saved.' || notice === 'Request created and saved.');
  const requestReloaded = $derived(notice === 'Reloaded from disk.');
  const environmentSaved = $derived(notice === 'Environment saved.');
  const iconNotice = $derived(requestSaved || requestReloaded || environmentSaved);
  $effect(() => {
    if (!iconNotice) return;
    const currentNotice = notice;
    const timer = setTimeout(() => { if (notice === currentNotice) notice = ''; }, 2000);
    return () => clearTimeout(timer);
  });
  type Creation = 'rename-workspace' | 'rename-folder' | 'workspace' | 'collection' | 'folder' | 'request' | 'untitled-request' | 'rename' | 'duplicate' | 'save-request';
  let creation = $state<Creation | null>(null);
  let creationCollectionBase = $state<string | null | undefined>(undefined);
  $effect(() => {
    if (creation !== 'collection') return;
    let current = true;
    creationCollectionBase = undefined;
    api.collectionBase().then(folder => {
      if (current) creationCollectionBase = folder;
    }).catch(() => {
      if (current) creationCollectionBase = null;
    });
    return () => { current = false; };
  });
  const requestCreation = $derived(creation === 'request' || creation === 'untitled-request');
  const workspaceCreation = $derived(creation === 'workspace' || creation === 'rename-workspace');
  let workspaceActionId = 1;
  let workspaceMenuTrigger = $state<HTMLButtonElement | null>(null);
  let manageWorkspacesOpen = $state(false);
  let WorkspaceManager = $state<typeof import('$lib/features/workspaces/WorkspaceManager.svelte').default | null>(null);
  let deletingWorkspace = $state<{ id: number; name: string } | null>(null);
  let deletingRequest = $state<{ root: string; path: string; name: string; revision: number } | null>(null);
  const deletingRequestEdited = $derived(requestTabs.some(item => item.root === deletingRequest?.root && item.path === deletingRequest?.path && (item.id === activeRequestTab ? !!draft?.edits.length : !!item.draft.edits.length)));
  let deletionError = $state('');
  const titles = { 'rename-workspace': 'Rename workspace', 'rename-folder': 'Rename folder', workspace: 'New workspace', collection: 'New collection', folder: 'New folder', request: 'New request', 'untitled-request': 'New request', rename: 'Rename request', duplicate: 'Duplicate request', 'save-request': 'Save request' };
  let saveRoot = $state('');
  let creatingSaveCollection = false;
  let savingExternalCopy = false;
  let pendingSaveName = '';
  const saveCollections = $derived((workspace?.collections ?? []).filter(item => !item.readOnly && !item.bundled && !item.warning));
  const saveCollection = $derived(saveCollections.find(item => item.root === saveRoot));
  let creationFolder = $state('');
  let creationSource = $state('');
  let creationRevision = $state(0);
  let menuRoot = $state('');
  let menuPath = $state('');
  let menuFolder = $state(false);
  let menuCollection = $state(false);
  const menuMissing = $derived(menuCollection && workspace?.collections.some(owner => owner.root === menuRoot && owner.missing));
  const menuIsBundled = $derived(workspace?.collections.some(owner => owner.root === menuRoot && owner.bundled) ?? false);
  const menuCannotCreate = $derived(workspace?.collections.some(owner => owner.root === menuRoot && (owner.readOnly || !!owner.warning)) ?? true);
  let menuInvoker: HTMLElement | null = null;
  let creationReturnFocus: HTMLElement | null = null;
  const treeFocusTargets = new WeakMap<HTMLElement, { root: string; path: string; kind: TreeKind; button: string }>();
  function rememberTreeFocus(target: HTMLElement | null) {
    const row = target?.closest<HTMLElement>('[data-tree-root]');
    if (target && row?.dataset.treeRoot) treeFocusTargets.set(target, {
      root: row.dataset.treeRoot, path: row.dataset.treePath ?? '',
      kind: row.dataset.treeCollection === 'true' ? 'collection' : row.dataset.treeFolder === 'true' ? 'folder' : target.classList.contains('tree-create') ? 'empty' : 'request',
      button: target.classList.contains('tree-action') ? '.tree-action' : target.classList.contains('tree-toggle') ? '.tree-toggle' : 'button:not(.tree-toggle)',
    });
    return target;
  }
  let creationName = $state('');
  let creationFile = $state('');
  let creationMethod = $state('GET');
  const creationMethods = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'].map(value => ({ value, label: value }));
  let creationUrl = $state('');
  let creationError = $state('');
  let curlImportOpen = $state<false | 'request' | 'menu'>(false);
  let creationDialog = $state<HTMLDivElement | null>(null);
  $effect(() => {
    if (!recoveryReady || recoveryBlocked || !workspace || loading || closingWindow) return;
    const began = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
    const snapshot = captureRecovery(workspace.activeWorkspaceId, requestTabs, activeRequestTab, draft, environment, home, dotenvId);
    if (import.meta.env.VITE_NATIVE_VALIDATION === '1') recordStage('recovery-capture', began, requestTabs.length);
    const timer = setTimeout(() => { void persistRecovery(snapshot); }, 400);
    return () => clearTimeout(timer);
  });
  onMount(() => { void refreshHistory(); if (!isTauri()) void restoreWorkspace(); });
  onMount(() => {
    if (!isTauri()) return;
    void refreshAgentDrafts();
    window.addEventListener('focus', refreshWorkspaceFromDisk);
    const listener = listen<CollectionChange>('collection-changed', ({ payload }) => {
      lastWatchWarning = payload.warning ? `File notifications failed: ${payload.warning}. Use Refresh collections to retry.` : '';
      watchWarning = lastWatchWarning;
      invalidateGitTabs(payload.roots);
      if (payload.workspaceSelection) pendingWorkspaceSelection = true;
      if (payload.registry) pendingRegistryRefresh = true;
      queueProfileUpdates(payload.history, payload.agentDrafts);
      queueExternalRefresh(payload.roots);
    }).catch(e => { if (!externalDisposed) { lastWatchWarning = `File notifications are unavailable: ${String(e)}. Use Refresh collections.`; watchWarning = lastWatchWarning; } });
    void listener.then(() => { if (!externalDisposed) void restoreWorkspace(); });
    return () => { externalDisposed = true; clearTimeout(externalTimer); clearTimeout(profileTimer); window.removeEventListener('focus', refreshWorkspaceFromDisk); void listener.then(unlisten => unlisten?.()); };
  });
  $effect(() => {
    if (workspace && workspaceChangeWaiting && !workspaceEditorsDirty) queueExternalRefresh([]);
  });
  onMount(() => {
    if (!isTauri()) return;
    const listener = getCurrentWindow().onCloseRequested(async event => {
      const runningGitTab = gitTabs.find(tab => tab.operating);
      if (runningGitTab) { event.preventDefault(); void runningGitTab.panel?.cancel(); return; }
      if (workspaceBusy || chunkLoading) { event.preventDefault(); error = 'Wait for the current operation before closing this window.'; return; }
      const unsavedTool = toolTabs.find(tab => 'dirty' in tab && tab.dirty);
      if (unsavedTool) { event.preventDefault(); await requestCloseTool(unsavedTool.id); return; }
      finishRequestName();
      closingWindow = true; loading = true;
      const saved = !!workspace && await persistRecovery(captureRecovery(workspace.activeWorkspaceId, requestTabs, activeRequestTab, draft, environment, home, dotenvId));
      if (!saved && (unsavedTabs || isEdited)) { event.preventDefault(); closingWindow = false; loading = false; }
    });
    return () => { void listener.then(unlisten => unlisten()); };
  });
  async function refreshHistory() { try { history = await api.history(); } catch (e) { history.warning = String(e); } }
  function queueProfileUpdates(history: boolean, drafts: boolean) {
    historyChanged ||= history;
    agentDraftsChanged ||= drafts;
    if (!historyChanged && !agentDraftsChanged) return;
    clearTimeout(profileTimer);
    profileTimer = setTimeout(() => {
      if (historyChanged) { historyChanged = false; void refreshHistory(); }
      if (agentDraftsChanged) { agentDraftsChanged = false; void refreshAgentDrafts(); }
    }, 150);
  }
  function refreshWorkspaceFromDisk() {
    if (isTauri()) {
      pendingWorkspaceSelection = true;
      pendingRegistryRefresh = true;
      queueProfileUpdates(true, true);
    }
    queueExternalRefresh();
  }
  function queueExternalRefresh(roots = workspace?.collections.map(owner => owner.root) ?? []) {
    if (externalDisposed || closingWindow) return;
    for (const root of roots) pendingExternalRoots.add(root);
    if (!pendingExternalRoots.size && !pendingWorkspaceSelection && !pendingRegistryRefresh && (!workspaceChangeWaiting || workspaceEditorsDirty)) return;
    clearTimeout(externalTimer);
    externalTimer = setTimeout(() => { void refreshExternalCollections(); }, 300);
  }
  async function refreshExternalCollections() {
    if (externalDisposed || closingWindow) return;
    if (reviewingAgent || workspaceBusy || chunkLoading || creation || collectionImportFormat || runnerTarget || deletingRequest || deletingWorkspace || closingRequestTab !== null || addingEnvironment || deletingEnvironment || protectedSend || closingTool || clearingHistory || requestNameEdit !== null) { externalTimer = setTimeout(() => { void refreshExternalCollections(); }, 500); return; }
    if (!workspace) return;
    const roots = new Set(pendingExternalRoots); pendingExternalRoots.clear();
    const canSwitch = !workspaceEditorsDirty;
    const selectWorkspace = pendingWorkspaceSelection || (selectionWaiting && canSwitch);
    const refreshRegistry = pendingRegistryRefresh || (registryWaiting && canSwitch);
    if (!roots.size && !selectWorkspace && !refreshRegistry) return;
    if (selectWorkspace) pendingWorkspaceSelection = false;
    if (refreshRegistry) pendingRegistryRefresh = false;
    const workspaceId = workspace.activeWorkspaceId;
    loading = true; updatingWorkspace = true; stashRequestTab();
    try {
      let fresh: WorkspaceView | null = null;
      if (selectWorkspace) {
        const next = await api.applyWorkspaceSelection(canSwitch);
        if (externalDisposed) return;
        selectionWaiting = next.pending;
        if (next.workspace) {
          if (next.workspace.activeWorkspaceId !== workspaceId || next.workspace.activeCollection !== (collection?.root ?? null)) {
            error = '';
            await applyWorkspace(next.workspace);
            manageWorkspacesOpen = false;
          } else workspace = next.workspace;
          if (next.environment !== null && collection && (!next.environment || collection.environments.includes(next.environment))) {
            await environmentChanged(next.environment);
          }
          if (workspace.activeWorkspaceId !== workspaceId) return;
        }
      }
      if (refreshRegistry) {
        const update = await api.refreshWorkspaceRegistry(canSwitch);
        if (externalDisposed) return;
        registryWaiting = update.pending;
        fresh = update.workspace;
        if (fresh && (fresh.activeWorkspaceId !== workspaceId || fresh.activeCollection !== (collection?.root ?? null))) {
          await applyWorkspace(fresh);
          return;
        }
        if (fresh) for (const owner of workspace.collections) roots.add(owner.root);
      }
      if (!roots.size && !fresh) return;
      const result = fresh ?? await api.refreshCollections();
      if (externalDisposed || workspace.activeWorkspaceId !== workspaceId || result.activeWorkspaceId !== workspaceId) return;
      watchWarning = result.watchWarning || lastWatchWarning;
      for (const root of roots) {
        const visible = new Set(visibleSummaryRequests.find(item => item.root === root)?.paths);
        const cache = requestSummaries[root];
        // Keep the viewport painted while its labels are read again.
        for (const path of Object.keys(cache ?? {})) if (!visible.has(path)) delete cache[path];
        summaryAttempts.delete(root);
      }
      workspace.collections = result.collections;
      workspace.workspaces = result.workspaces;
      void tick().then(loadVisibleSummaries);
      for (const tab of gitTabs) {
        const owner = result.collections.find(item => item.root === tab.collection.root);
        if (owner) tab.collection = owner;
      }
      if (collection) collection = result.collections.find(owner => owner.root === collection?.root) ?? collection;
      for (const item of requestTabs) {
        if (!item.root || !item.path || !roots.has(item.root)) continue;
        const owner = result.collections.find(owner => owner.root === item.root);
        let updated = false;
        let moved = false;
        if (!owner || (!owner.warning && !owner.requests.includes(item.path))) {
          if (owner && item.draft.sourceDocument) {
            const next = await api.followRequestMove(item.root, item.path, item.draft.sourceDocument, item.id === activeRequestTab).catch(() => null);
            if (next && owner.requests.includes(next.path) && !requestTabs.some(tab => tab.root === item.root && tab.path === next.path)) {
              moved = followRequestMove(item, next.path, next.request);
            }
          }
          if (!moved) recoverAsUntitled(item, 'The original file was removed or renamed outside NimblePost.');
          updated = true;
        } else if (owner.warning) {
          item.externalChange = 'The collection is unavailable. Your request is preserved; Save copy to choose another location.';
        } else {
          try { updated = refreshExternalTab(item, await api.inspectRequest(item.root, item.path, item.draft.revision), { bundled: owner.bundled }); }
          catch { item.externalChange = 'The original file could not be read. Your request is preserved. Reload from disk after fixing it, or Save copy.'; }
        }
        if (externalDisposed) return;
        if (item.id === activeRequestTab && updated) {
          selected = item.path; draft = item.draft;
          requestName = draft.value.info?.name ?? 'Untitled'; method = draft.value.http?.method ?? 'GET'; url = draft.value.http?.url ?? '';
          response = item.path ? item.response : null; body = item.path ? item.body : '';
          offset = item.path ? item.offset : 0; decoder = (item.path ? item.decoder : undefined) ?? new TextDecoder();
          if (moved) { restoreUrlInput(); notice = 'Request path updated.'; }
          else if (item.path) {
            try { accept(await api.request(item.path)); notice = 'Reloaded from disk.'; }
            catch { item.externalChange = 'The file changed again before it could be reopened. Your request is preserved; Refresh collections to retry.'; }
          } else notice = item.recoveryNotice ?? '';
        }
      }
      if (collection && roots.has(collection.root) && !collection.warning) {
        for (const name of secretsByEnvironment.keys()) {
          if (!collection.environments.includes(name)) secretsByEnvironment.delete(name);
        }
        if (environment && !collection.environments.includes(environment)) applyRequestEnvironment('', null);
        let activeEnvironment: RequestInfo | undefined;
        if (managedEnvironment && !envDraft?.edits.length) {
          if (!collection.environments.includes(managedEnvironment)) {
            managedEnvironment = ''; envDraft = null; managedSecretNames = []; environmentError = '';
          } else {
            try {
              const view = await api.environment(managedEnvironment);
              acceptManagedEnvironment(view); environmentError = '';
              if (managedEnvironment === environment) activeEnvironment = view;
            } catch {
              envDraft = null;
              environmentError = 'The environment could not be reloaded. Refresh collections to retry.';
            }
          }
        }
        const reloadError = 'The request environment could not be reloaded. Refresh collections to retry.';
        if (error === reloadError) error = '';
        if (environment) {
          try { applyRequestEnvironment(environment, activeEnvironment ?? await api.inspectEnvironment(environment), requestSecrets); }
          catch { error = reloadError; }
        }
        await refreshDefaultsTabs(defaultsTabs);
        variableContextVersion++;
      }
    } catch (e) {
      watchWarning = `External changes could not be loaded: ${String(e)}. Use Refresh collections to retry.`;
    } finally {
      loading = false; updatingWorkspace = false;
      queueExternalRefresh([...pendingExternalRoots]);
    }
  }
  function saveExternalCopy() {
    if (workspaceBusy || !draft || !activeExternalChange || urlEditIssue) return;
    finishRequestName();
    beginSaveLocation(true);
  }
  async function persistRecovery(snapshot: RecoverySnapshot) {
    if (recoveryBlocked) return false;
    // Retain only the in-flight backup and the latest queued snapshot.
    recoveryPending = snapshot;
    recoveryWrite ??= Promise.resolve().then(async () => {
      let saved = false;
      while (recoveryPending) {
        const next = recoveryPending; recoveryPending = null;
        try { await api.saveRecovery(next); recoveryWarning = ''; saved = true; }
        catch (e) { recoveryWarning = `Tabs and drafts could not be backed up: ${String(e)}. Keep this window open; editing a request or closing the window will retry.`; saved = false; }
      }
      recoveryWrite = null;
      return saved;
    });
    return recoveryWrite;
  }
  function canLeave() { if (workspaceEditorsDirty) { error = 'Save or close your unsaved editors before switching workspaces or collections.'; return false; } return true; }
  function stashRequestTab() {
    const item = requestTabs.find(item => item.id === activeRequestTab);
    if (item && draft) Object.assign(item, { draft, environment, dotenvId, baseUrl, response, body, offset, decoder: response?.text ? decoder : undefined });
  }
  async function closeCurlImport() {
    if (curlImportOpen === 'menu') { cancelCreation(); return; }
    curlImportOpen = false;
    await tick();
    creationDialog?.querySelector<HTMLElement>('[data-curl-import]')?.focus();
  }
  async function newUntitled(imported?: CurlImport['document']) {
    if (workspaceBusy || chunkLoading) return;
    creationReturnFocus = null;
    cancelCreation();
    activeToolId = null;
    stashRequestTab();
    if (imported) {
      draft = draftFrom({ name: imported.info.name, method: imported.http.method, url: imported.http.url,
        revision: 0, diagnostics: [], document: imported });
      editDraft(draft, ['info', 'name'], imported.info.name);
      environment = ''; dotenvId = null; baseUrl = ''; requestSecrets = {};
    } else {
      draft = untitledDraft();
      if (creationName.trim()) editDraft(draft, ['info', 'name'], creationName.trim());
      if (creationMethod !== 'GET') editDraft(draft, ['http', 'method'], creationMethod);
      if (creationUrl.trim()) editDraft(draft, ['http', 'url'], creationUrl.trim());
    }
    selected = ''; requestName = draft.value.info.name; method = draft.value.http.method; url = draft.value.http.url;
    response = null; body = ''; offset = 0; decoder = new TextDecoder(); error = ''; notice = ''; home = false; manageWorkspacesOpen = false;
    activeRequestTab = ++nextRequestTab;
    requestTabs.push({ id: activeRequestTab, root: collection?.root ?? null, path: '', source: null, draft, environment, dotenvId, baseUrl, response: null, body: '', offset: 0 });
    await tick(); document.querySelector<HTMLInputElement>('input[aria-label="Request URL"]')?.focus();
  }
  async function activateRequestTab(id: number, internal = false) {
    if (busy || (loading && !internal) || chunkLoading || id === activeRequestTab) return;
    stashRequestTab();
    const item = requestTabs.find(item => item.id === id);
    if (!item) return;
    loading = true; error = '';
    const previousRoot = collection?.root;
    try {
      if (item.root && item.root !== previousRoot) {
        if (collectionEditorsDirty || (!internal && requestTabs.some(tab => tab.path && tab.draft.edits.length))) throw new Error('Save or discard collection edits before switching collections.');
        updateCollection(await api.selectCollection(item.root));
      }
      // Read metadata before replacing the view, avoiding an intermediate render and variable-context request.
      const nextEnvironment = collection?.environments.includes(item.environment) ? item.environment : '';
      let environmentView: RequestInfo | null = null;
      try { environmentView = nextEnvironment ? await api.inspectEnvironment(nextEnvironment) : null; }
      catch (e) { error = String(e); }
      if (item.root && item.path && (item.restored || !item.externalChange)) {
        try {
          const restoringDraft = item.restored && item.draft.edits.length > 0;
          const snapshot = restoringDraft || !item.draft.edits.length;
          const inspection = await api.inspectRequest(item.root, item.path, item.draft.revision, snapshot);
          if (restoringDraft) {
            try {
              refreshTabDraft(item, inspection.request);
            } catch {
              recoverAsUntitled(item, 'The original file changed while NimblePost was closed.');
            }
          } else {
            refreshExternalTab(item, inspection, { bundled: collection?.bundled, reopen: true });
          }
        } catch (e) { if (item.restored) recoverAsUntitled(item, 'The original file could not be opened.'); else throw e; }
      }
      activeRequestTab = id; selected = item.path; draft = item.draft;
      requestName = draft.value.info?.name ?? 'Untitled'; method = draft.value.http?.method ?? 'GET'; url = draft.value.http?.url ?? '';
      applyRequestEnvironment(nextEnvironment, environmentView);
      dotenvId = attachedEnvFiles.some(file => file.id === item.dotenvId) ? item.dotenvId! : null;
      baseUrl = item.baseUrl;
      response = item.response; body = item.body; offset = item.offset; decoder = item.decoder ?? new TextDecoder(); notice = item.recoveryNotice ?? ''; home = false;
    } catch (e) {
      error = String(e);
      if (previousRoot && previousRoot !== collection?.root) updateCollection(await api.selectCollection(previousRoot));
    } finally { loading = false; }
  }
  async function activateEditorTab(id: number) {
    if (workspaceBusy || chunkLoading) return;
    if (id === activeRequestTab && activeToolId) error = '';
    await activateRequestTab(id);
    if (activeRequestTab === id) {
      activeToolId = null;
      home = false;
    }
  }
  async function closeRequestTab(id: number) {
    if (workspaceBusy || chunkLoading) return;
    stashRequestTab();
    const item = requestTabs.find(item => item.id === id);
    if (!item) return;
    if (item.draft.edits.length) {
      creationReturnFocus = rememberTreeFocus(document.activeElement instanceof HTMLElement ? document.activeElement : null);
      closeTabError = ''; closingRequestTab = id; return;
    }
    await removeRequestTab(id, true);
  }
  async function removeRequestTab(id: number, restoreFocus = false) {
    const responseId = id === activeRequestTab ? response?.id : requestTabs.find(item => item.id === id)?.response?.id;
    requestTabs = requestTabs.filter(item => item.id !== id);
    const released = responseId === undefined ? Promise.resolve() : releaseResponseBody(responseId);
    if (id === activeRequestTab) {
      draft = null; selected = ''; response = null; body = ''; offset = 0; decoder = new TextDecoder(); error = ''; notice = ''; activeRequestTab = 0;
      const next = requestTabs.at(-1);
      if (next) await activateRequestTab(next.id);
    }
    await released;
    if (restoreFocus) {
      await tick();
      if (document.activeElement === document.body) await focusWorkspaceTab();
    }
  }
  async function saveClosingTab() {
    const id = closingRequestTab;
    if (id === null || busy || loading || chunkLoading) return;
    closeTabError = '';
    if (id !== activeRequestTab) {
      await activateRequestTab(id);
      if (activeRequestTab !== id || error) { closeTabError = error || 'This request could not be opened for saving.'; return; }
    }
    if (untitled) {
      closingRequestTab = null; closeAfterSave = id;
      await saveRequest();
    } else if (await saveRequest()) {
      closingRequestTab = null; await removeRequestTab(id, true);
    } else closeTabError = error;
  }
  async function discardClosingTab() {
    const id = closingRequestTab;
    if (id === null || busy || loading) return;
    closingRequestTab = null; await removeRequestTab(id, true);
  }
  function cancelCreation() { curlImportOpen = false; creation = null; closeAfterSave = null; creatingSaveCollection = false; savingExternalCopy = false; }
  function accept(view: RequestInfo, nextDraft = draftFrom(view)) {
    restoreUrlInput();
    draft = nextDraft; requestName = view.name; method = view.method; url = view.url;
    const existing = requestTabs.find(item => item.id === activeRequestTab);
    if (existing) Object.assign(existing, { root: collection?.root ?? null, path: selected, suggestedFolder: undefined, source: view, draft, restored: false, recoveryNotice: '', externalChange: '' });
    else if (selected) {
      activeRequestTab = ++nextRequestTab;
      requestTabs.push({ id: activeRequestTab, root: collection?.root ?? null, path: selected, source: view, draft, environment, dotenvId, baseUrl, response: null, body: '', offset: 0 });
    }
    if (collection && selected) {
      requestSummaries[collection.root] ??= {};
      requestSummaries[collection.root][selected] = { name: view.name, method: view.method.toUpperCase() };
      const attempts = summaryAttempts.get(collection.root) ?? new Set<string>();
      summaryAttempts.set(collection.root, attempts);
      attempts.add(selected);
      pruneSummaries(collection.root, attempts);
    }
  }
  function editVariable(name: string, text: string) {
    if (!draft || busy || loading) return;
    const variable = variables.find(row => row.name === name);
    if (variable?.scope === 'dotenv') return;
    if (variable?.scope === 'runtime') { baseUrl = text; return; }
    if (variable?.secret) {
      if (variable.scope === 'environment' && environment) setEnvironmentSecret(environment, name, text);
      else requestSecrets = { ...requestSecrets, [name]: text };
      return;
    }
    const rows = Array.isArray(draft.value.runtime?.variables) ? draft.value.runtime.variables : [];
    const index = rows.findIndex((row: Config) => row.name === name && !row.disabled);
    if (index < 0) change(['runtime', 'variables'], [...rows, { name, value: text, ...(variable?.sensitive ? { sensitive: true } : {}) }]);
    else change(['runtime', 'variables', String(index), 'value', ...(typeof rows[index].value?.data === 'string' ? ['data'] : [])], text);
  }
  function change(path: string[], value: unknown) {
    if (!draft || updatingWorkspace) return;
    if (error && error === requestOptionsIssue) error = '';
    if (path[0] === 'http' && ['url', 'params'].includes(path[1])) restoreUrlInput();
    const issue = editDraft(draft, path, value);
    if (issue) { rejectedRequestEdit++; error = issue; return; }
    if (error === editLimitIssue) error = '';
    requestName = draft.value.info?.name ?? requestName; method = draft.value.http?.method ?? method; url = draft.value.http?.url ?? url; notice = '';
  }
  function changeRequestUrl(text: string) {
    if (!draft || busy || loading) return;
    const issue = editRequestUrl(draft, text);
    if (issue === editLimitIssue) { rejectedRequestEdit++; restoreUrlInput(); error = issue; return; }
    if (error === editLimitIssue) error = '';
    urlEditIssue = issue ?? '';
    url = draft.value.http?.url ?? '';
    urlTyping = text;
    notice = '';
  }
  async function editRequestName() {
    if (!draft || busy || loading || (!untitled && collection?.readOnly)) return;
    requestNameEdit = requestName;
    await tick();
    const input = document.querySelector<HTMLInputElement>('.request-name-input');
    input?.focus(); input?.select();
  }
  function finishRequestName() {
    const name = requestNameEdit?.trim();
    requestNameEdit = null;
    if (name && name !== requestName) change(['info', 'name'], name);
  }
  function requestNameKey(event: KeyboardEvent) {
    if (event.key !== 'Enter' && event.key !== 'Escape') return;
    event.preventDefault(); event.stopPropagation();
    if (event.key === 'Enter') finishRequestName(); else requestNameEdit = null;
    void tick().then(() => document.querySelector<HTMLButtonElement>('.request-name-trigger')?.focus());
  }
  function beginSaveLocation(copy: boolean) {
    creatingSaveCollection = false; savingExternalCopy = copy;
    stashRequestTab(); creationReturnFocus = rememberTreeFocus(document.activeElement instanceof HTMLElement ? document.activeElement : null);
    creationName = requestName === 'Untitled' ? '' : requestName; creationError = '';
    saveRoot = saveCollections.find(item => item.root === collection?.root)?.root ?? saveCollections[0]?.root ?? '';
    const suggested = requestTabs.find(tab => tab.id === activeRequestTab && tab.root === saveRoot)?.suggestedFolder;
    creationFolder = suggested && collection?.folders.includes(suggested) ? suggested : ''; creation = 'save-request';
  }
  async function saveRequest() {
    if (!draft || busy || loading || urlEditIssue) return false;
    if (requestOptionsIssue) { error = requestOptionsIssue; return false; }
    if (activeExternalChange) { error = activeExternalChange; return false; }
    finishRequestName();
    if (untitled) {
      beginSaveLocation(false);
      return false;
    }
    const root = collection?.root;
    loading = true; updatingWorkspace = true; error = ''; notice = '';
    try {
      accept(await api.save(draft.revision, draft.edits));
      if (root) invalidateGitTabs([root]);
      notice = 'Request saved.';
      return true;
    }
    catch (e) { error = String(e); return false; }
    finally { loading = false; updatingWorkspace = false; }
  }
  async function discard() {
    if (busy || loading) return;
    const item = requestTabs.find(tab => tab.id === activeRequestTab);
    if (untitled && item) {
      discardUntitledTab(item);
      draft = item.draft; requestName = 'Untitled'; method = 'GET'; url = '';
      response = item.response; body = item.body; offset = item.offset; decoder = new TextDecoder();
      restoreUrlInput(); bodyEditorReset++; error = ''; notice = ''; stashRequestTab(); return;
    }
    if (!item?.root || !selected || !draft) return;
    stashRequestTab();
    loading = true;
    try {
      const inspection = await api.inspectRequest(item.root, selected, draft.revision, true);
      refreshExternalTab(item, inspection, { bundled: collection?.bundled, discardEdits: true });
      accept(inspection.request, item.draft);
      response = item.response; body = item.body; offset = item.offset; decoder = item.decoder ?? new TextDecoder();
      urlTyping = null; bodyEditorReset++; error = ''; notice = 'Reloaded from disk.';
    } catch (e) { error = String(e); }
    finally { loading = false; }
  }
  function syncEnvironmentSecrets(name: string, view: RequestInfo | null) {
    const { names, values } = environmentSecrets(view?.document.variables ?? [], secretsByEnvironment.get(name));
    if (Object.keys(values).length) secretsByEnvironment.set(name, values);
    else secretsByEnvironment.delete(name);
    if (managedEnvironment === name) managedSecretNames = names;
  }
  function setEnvironmentSecret(env: string, name: string, value: string) {
    const values = { ...secretsByEnvironment.get(env) };
    if (value) secretsByEnvironment.set(env, { ...values, [name]: value });
    else {
      delete values[name];
      if (Object.keys(values).length) secretsByEnvironment.set(env, values);
      else secretsByEnvironment.delete(env);
    }
  }
  function acceptManagedEnvironment(view: RequestInfo) {
    managedEnvironment = view.name;
    envDraft = draftFrom(view);
    syncEnvironmentSecrets(view.name, view);
  }
  function applyRequestEnvironment(name: string, view: RequestInfo | null, supplied?: Record<string, string>) {
    if (name) syncEnvironmentSecrets(name, view);
    environment = name;
    requestSecrets = environmentSecrets(view?.document.variables ?? [], supplied).values;
  }
  async function environmentChanged(next = environment) {
    const wasLoading = loading; loading = true;
    try {
      applyRequestEnvironment(next, next ? await api.inspectEnvironment(next) : null);
      dotenvId = null;
    }
    catch (e) { error = String(e); }
    finally { loading = wasLoading; }
  }
  async function manageEnvironment(create = false) {
    if (workspaceBusy || !collection) return;
    if (create) {
      if (environmentOpen && envDraft?.edits.length) {
        environmentError = 'Save or discard these changes before creating another environment.';
        return;
      }
      error = ''; copyEnvironmentRevision = undefined; envFileImport = null; newEnvironment = ''; addingEnvironment = true;
      return;
    }
    if (!environmentTab) {
      loading = true; environmentError = '';
      try {
        EnvironmentManager ??= (await import('$lib/features/environments/EnvironmentManager.svelte')).default;
        managedEnvironment = environment || collection.environments[0] || '';
        if (managedEnvironment) acceptManagedEnvironment(await api.environment(managedEnvironment));
      } catch (e) { environmentError = String(e); }
      finally { loading = false; }
      if (!EnvironmentManager) { error = 'Environments could not be opened. Please retry.'; return; }
      environmentTab = true;
    }
    await activateToolTab('environments');
  }
  async function chooseEnvironment(name: string) {
    if (workspaceBusy || (name === environment && dotenvId === null) || (name && !collection?.environments.includes(name))) return;
    error = '';
    await environmentChanged(name);
  }
  function activateDotenv(id: number) {
    if (!attachedEnvFiles.some(file => file.id === id)) return;
    applyRequestEnvironment('', null);
    dotenvId = id;
    error = '';
  }
  function chooseRequestEnvironment(value: string) {
    if (workspaceBusy) return;
    if (value.startsWith('dotenv:')) activateDotenv(Number(value.slice(7)));
    else void chooseEnvironment(collection?.environments[Number(value) - 1] ?? '');
  }
  async function selectManagedEnvironment(name: string) {
    if (workspaceBusy || !collection?.environments.includes(name)) return;
    if (managedEnvironment === name && envDraft) { selectedEnvFile = null; return; }
    if (envDraft?.edits.length) { environmentError = 'Save or discard these changes before choosing another environment.'; return; }
    if (environmentSaved) notice = '';
    loading = true; environmentError = '';
    try {
      acceptManagedEnvironment(await api.environment(name));
      selectedEnvFile = null;
    } catch (e) { environmentError = String(e); }
    finally { loading = false; }
  }
  function canAddManagedEnvironment() {
    if (workspaceBusy || !collection || collection.readOnly || collection.warning) return false;
    if (!envDraft?.edits.length) return true;
    environmentError = 'Save or discard these changes before adding another environment.';
    return false;
  }
  function registerEnvironment(view: RequestInfo) {
    if (!collection) return;
    collection.environments = [...collection.environments, view.name].sort();
    updateEnvironmentColor(view);
    if (collection.bundled) queueExternalRefresh([collection.root]);
    if (environmentOpen) {
      if (environmentSaved) notice = '';
      acceptManagedEnvironment(view); environmentError = ''; selectedEnvFile = null;
    } else { applyRequestEnvironment(view.name, view); dotenvId = null; }
  }
  async function importManagedEnvironment(trigger: HTMLElement) {
    if (!canAddManagedEnvironment()) return;
    loading = true; environmentError = '';
    try {
      const view = await api.importEnvironment();
      if (view) registerEnvironment(view);
    } catch (e) { environmentError = String(e); }
    finally {
      loading = false;
      await tick();
      if (environmentOpen) trigger.focus();
    }
  }
  async function addManagedEnvFile(trigger: HTMLElement | null, activate = false) {
    if (workspaceBusy || !collection) return;
    const root = collection.root;
    loading = true; environmentError = '';
    if (activate) error = '';
    try {
      const file = await api.chooseDotenv();
      if (file && collection?.root === root) {
        envFilesByCollection.set(root, [...attachedEnvFiles.filter(item => item.id !== file.id), file]);
        if (activate) activateDotenv(file.id);
        else selectedEnvFile = file;
        variableContextVersion++;
      }
    } catch (e) {
      if (activate) error = String(e);
      else environmentError = String(e);
    } finally {
      loading = false;
      await tick();
      trigger?.focus();
    }
  }
  function beginEnvFileImport(file: AttachedEnvFile) {
    if (!file.keys.length || !canAddManagedEnvironment()) return;
    error = ''; copyEnvironmentRevision = undefined; envFileImport = file;
    newEnvironment = file.name.replace(/^\.env\.?|\.env$/g, '').slice(0, 128) || 'Imported environment';
    addingEnvironment = true;
  }
  async function createEnvironment() {
    if (workspaceBusy || !newEnvironment.trim() || !collection || collection.readOnly || collection.warning) return;
    loading = true; error = '';
    try {
      const name = newEnvironment.trim();
      const view = envFileImport
        ? await api.importEnvironmentKeys(name, envFileImport.keys)
        : await api.createEnvironment(name, !environmentOpen, copyEnvironmentRevision);
      registerEnvironment(view);
      newEnvironment = ''; addingEnvironment = false; copyEnvironmentRevision = undefined; envFileImport = null;
    } catch (e) { error = String(e); }
    finally { loading = false; }
  }
  function updateEnvironmentColor(view: RequestInfo, previousName = view.name) {
    if (!collection) return;
    const colors = { ...collection.environmentColors };
    delete colors[previousName];
    const color = environmentColor(view.document.color);
    if (color) Object.defineProperty(colors, view.name, { value: color, enumerable: true, configurable: true });
    collection.environmentColors = colors;
  }
  async function startEnvironmentAction(name: string, action: 'duplicate' | 'delete') {
    if (!collection || collection.readOnly || collection.warning || workspaceBusy || envDraft?.edits.length) return;
    if (managedEnvironment !== name || !envDraft) await selectManagedEnvironment(name);
    if (managedEnvironment !== name || !envDraft || workspaceBusy) return;
    selectedEnvFile = null;
    if (action === 'duplicate') startEnvironmentCopy();
    else { environmentError = ''; deletingEnvironment = true; }
  }
  async function exportEnvironment(name: string, trigger: HTMLElement) {
    if (workspaceBusy || !collection?.environments.includes(name)) return;
    loading = true; environmentError = ''; notice = '';
    try {
      if (await api.exportEnvironment(name)) notice = 'Environment exported.';
    } catch (e) { environmentError = String(e); }
    finally {
      loading = false;
      await tick();
      if (environmentOpen) trigger.focus();
    }
  }
  function startEnvironmentCopy() {
    if (!envDraft || envDraft.edits.length || !collection || workspaceBusy) return;
    const name = managedEnvironment;
    let suffix = ' copy';
    let copyName = name.slice(0, 128 - suffix.length) + suffix;
    let number = 2;
    while (collection.environments.includes(copyName)) {
      suffix = ` copy ${number++}`;
      copyName = name.slice(0, 128 - suffix.length) + suffix;
    }
    error = ''; copyEnvironmentRevision = envDraft.revision; newEnvironment = copyName; addingEnvironment = true;
  }
  async function deleteManagedEnvironment() {
    if (!envDraft || !collection || workspaceBusy || envDraft.edits.length) return;
    const name = managedEnvironment;
    loading = true; environmentError = '';
    try {
      await api.deleteEnvironment(envDraft.revision);
      deletingEnvironment = false;
      collection.environments = collection.environments.filter(value => value !== name);
      const colors = { ...collection.environmentColors };
      delete colors[name];
      collection.environmentColors = colors;
      setEnvironmentProtection(collection.root, name, false);
      secretsByEnvironment.delete(name);
      for (const tab of requestTabs) {
        if (tab.root === collection.root && tab.environment === name) tab.environment = '';
      }
      if (environment === name) applyRequestEnvironment('', null);
      managedEnvironment = ''; managedSecretNames = []; envDraft = null;
      variableContextVersion++;
      notice = 'Environment deleted.';
      if (collection.bundled) queueExternalRefresh([collection.root]);
    } catch (e) { environmentError = String(e); }
    finally { loading = false; }
  }

  async function saveEnvironment(): Promise<boolean> {
    if (!envDraft?.edits.length || !collection || collection.readOnly || collection.warning || workspaceBusy) return false;
    loading = true; environmentError = '';
    try {
      const old = managedEnvironment; const view = await api.save(envDraft.revision, envDraft.edits);
      if (old !== view.name) {
        secretsByEnvironment.delete(old);
        if (environmentProtected(old, collection)) {
          setEnvironmentProtection(collection.root, view.name, true);
          setEnvironmentProtection(collection.root, old, false);
        }
      }
      updateEnvironmentColor(view, old);
      acceptManagedEnvironment(view);
      collection.environments = collection.environments.map(name => name === old ? view.name : name).sort();
      for (const tab of requestTabs) {
        if (tab.root === collection.root && tab.environment === old) tab.environment = view.name;
      }
      if (environment === old) applyRequestEnvironment(view.name, view);
      variableContextVersion++;
      if (collection.bundled) queueExternalRefresh([collection.root]);
      notice = 'Environment saved.';
      return true;
    } catch (e) { environmentError = String(e); return false; }
    finally { loading = false; }
  }
  function resetEnvironmentTab() {
    environmentTab = false; managedEnvironment = ''; managedSecretNames = []; envDraft = null; environmentError = '';
    selectedEnvFile = null; envFileImport = null;
  }
  function resetCollectionEditors() {
    if (environmentOpen || defaultsTabs.some(tab => tab.id === activeToolId)) activeToolId = null;
    resetEnvironmentTab();
    defaultsTabs = [];
  }
  function closeEnvironmentCreation() { if (!loading) { addingEnvironment = false; copyEnvironmentRevision = undefined; envFileImport = null; error = ''; } }
  async function discardEnvironment() {
    if (workspaceBusy) return;
    loading = true; environmentError = '';
    try { if (managedEnvironment) acceptManagedEnvironment(await api.environment(managedEnvironment)); }
    catch (e) { environmentError = String(e); }
    finally { loading = false; }
  }
  async function openHistory() {
    if (workspaceBusy || chunkLoading) return;
    historyOpen = true;
    await activateToolTab('history');
    await refreshHistory();
  }
  async function openHistoryRequest(root: string, path: string) {
    if (workspaceBusy || chunkLoading) return;
    const opened = await chooseCollection(root, path);
    if (!opened || !draft || selected !== path || collection?.root !== root) {
      activeToolId = 'history';
      error ||= 'This request could not be opened.';
    }
    await focusWorkspaceTab();
  }
  async function clearHistory() {
    if (workspaceBusy) return;
    loading = true;
    try { await api.clearHistory(); await refreshHistory(); clearingHistory = false; }
    catch (e) { history.warning = String(e); }
    finally { loading = false; }
  }

  async function openDefaults(root: string, folder: string) {
    if (workspaceBusy || chunkLoading) return;
    if (root !== collection?.root && !await chooseCollection(root)) return;
    if (!collection) return;
    let tab = defaultsTabs.find(tab => tab.folder === folder);
    if (!tab) {
      loading = true; error = '';
      try { DefaultsEditor ??= (await import('$lib/features/collections/DefaultsEditor.svelte')).default; }
      catch { error = 'Settings could not be opened. Please retry.'; return; }
      finally { loading = false; }
      tab = { id: 'defaults-' + ++nextDefaultsTab, folder, pending: true, dirty: false };
      defaultsTabs.push(tab);
      // The new panel starts loading when mounted. Switch before waiting for it.
      activeToolId = tab.id;
      manageWorkspacesOpen = false;
      await focusWorkspaceTab();
    } else await activateToolTab(tab.id);
  }

  function getApprovedRunOrigins(root: string, name: string): string[] {
    return [...(approvedRunOrigins.get(protectionKey(root, name)) ?? [])];
  }
  function approveRunOrigins(root: string, name: string, origins: string[]) {
    const key = protectionKey(root, name);
    const approved = approvedRunOrigins.get(key) ?? new Set<string>();
    for (const origin of origins) if (origin) approved.add(origin);
    approvedRunOrigins.set(key, approved);
  }
  async function openRunCollection(owner: Collection, folder: string | null = null, trigger?: HTMLElement | null) {
    if (workspaceBusy || chunkLoading || runnerTarget) return;
    if (owner.warning || owner.missing) { error = 'This collection is unavailable.'; return; }
    runReturnFocus = rememberTreeFocus(trigger ?? menuInvoker);
    runnerTarget = { owner, folder, folderLabel: folder ? folderLabel(folder, owner.folderNames) : null };
    try {
      RunCollection ??= (await import('$lib/features/runner/RunCollection.svelte')).default;
    } catch (issue) {
      runnerTarget = null;
      runReturnFocus = null;
      error = 'Collection runner could not be opened. Please retry.';
      console.warn('Collection runner could not be loaded.', issue);
      return;
    }
    await tick();
  }
  async function closeRunCollection() {
    if (runnerRunning) return;
    runnerTarget = null;
    await tick();
    if (pendingExternalRoots.size || pendingWorkspaceSelection || pendingRegistryRefresh) queueExternalRefresh();
    const target = runReturnFocus;
    runReturnFocus = null;
    if (!await restoreTreeFocus(target)) (collectionActionsTrigger ?? workspaceMenuTrigger)?.focus();
  }

  async function openGit(root: string) {
    const owner = workspace?.collections.find(item => item.root === root);
    if (!owner || owner.readOnly || owner.warning || workspaceBusy || chunkLoading) return;
    gitOpening = true;
    try {
      if (!gitTabs.some(tab => tab.collection.root === root)) {
        loading = true;
        try {
          GitChanges ??= (await import('$lib/features/collections/GitChanges.svelte')).default;
          gitTabs.push({ id: 'git-changes-' + ++nextGitTab, collection: owner, repoRoot: null, filesVersion: 0, operating: false });
        } finally { loading = false; }
      }
      const tab = gitTabs.find(item => item.collection.root === root);
      if (tab) await activateToolTab(tab.id);
    } catch {
      error = 'Git changes could not be opened. Please retry.';
      await restoreTreeFocus(menuInvoker);
    } finally { gitOpening = false; }
  }

  async function activateToolTab(id: string) {
    if (workspaceBusy || chunkLoading || !toolTabs.some(tab => tab.id === id)) return;
    finishRequestName();
    error = '';
    manageWorkspacesOpen = false;
    activeToolId = id;
    await focusWorkspaceTab();
  }
  async function focusWorkspaceTab() {
    await tick();
    const trigger = activeToolId ? document.getElementById(activeToolId + '-tab')
      : document.querySelector<HTMLElement>('[data-tab-id="' + activeRequestTab + '"] .request-tab-trigger');
    const fallback = activeToolId ? document.getElementById(activeToolId)?.querySelector<HTMLElement>('h2')
      : document.querySelector<HTMLElement>('.request-tabs [aria-label="New request"]') ?? document.querySelector<HTMLElement>('[aria-label="Home"]');
    (trigger && !trigger.matches(':disabled') ? trigger : fallback)?.focus();
  }

  const gitDraftFiles = $derived.by(() => {
    const files = new Set<string>();
    for (const item of requestTabs) {
      if (!item.root || !item.path) continue;
      const current = item.id === activeRequestTab;
      const editor = current ? draft : item.draft;
      if (!editor?.edits.length && !(current && requestNameChanged)) continue;
      if (editor?.filePath) { files.add(editor.filePath); continue; }
      // Restored tabs acquire a physical path when first opened.
      const bundled = workspace?.collections.find(collection => collection.root === item.root)?.bundled;
      files.add(gitFilePath(item.root, bundled ? 'opencollection.yml' : item.path));
    }
    if (envDraft?.edits.length && envDraft.filePath) files.add(envDraft.filePath);
    if (collection) for (const tab of defaultsTabs) {
      if (tab.dirty) files.add(defaultsFilePath(collection.root, tab.folder));
    }
    return [...files];
  });

  function invalidateGitTabs(roots: string[], source?: GitTab) {
    for (const tab of gitTabs) if (tab !== source && roots.includes(tab.collection.root)) tab.filesVersion++;
  }

  function gitCheckoutChanged(repo: string, source: GitTab, reloadCollections: boolean) {
    const roots = (workspace?.collections ?? []).filter(owner =>
      isGitPathWithin(repo, owner.root) || isGitPathWithin(owner.root, repo)).map(owner => owner.root);
    invalidateGitTabs(roots, source);
    if (reloadCollections) queueExternalRefresh(roots);
  }

  async function requestCloseTool(id: string) {
    if (workspaceBusy || chunkLoading) return;
    const tab = toolTabs.find(item => item.id === id);
    if (!tab) return;
    if ('dirty' in tab && tab.dirty) {
      await activateToolTab(id);
      closingTool = { id, title: tab.title };
    } else await closeTool(id);
  }
  async function closeTool(id: string) {
    if (id === 'history') historyOpen = false;
    else if (id === 'environments') resetEnvironmentTab();
    else if (defaultsTabs.some(tab => tab.id === id)) defaultsTabs = defaultsTabs.filter(tab => tab.id !== id);
    else gitTabs = gitTabs.filter(tab => tab.id !== id);
    if (activeToolId === id) activeToolId = null;
    closingTool = null;
    await focusWorkspaceTab();
  }
  async function saveTool(id: string): Promise<boolean> {
    if (id === 'environments') return saveEnvironment();
    return await defaultsTabs.find(tab => tab.id === id)?.editor?.save() ?? false;
  }
  async function saveAndCloseTool() {
    if (!closingTool || workspaceBusy) return;
    const { id } = closingTool;
    if (await saveTool(id)) await closeTool(id);
    else { closingTool = null; await focusWorkspaceTab(); }
  }

  function beginCreate(kind: 'workspace' | 'collection' | 'folder' | 'request' | 'untitled-request', folder = '', trigger?: HTMLElement) {
    if (workspaceBusy || chunkLoading) return;
    if (kind !== 'untitled-request' && (!canLeave() || ((kind === 'folder' || kind === 'request') && (!collection || collection.readOnly)))) return;
    creationReturnFocus = trigger ?? (kind === 'workspace' ? workspaceMenuTrigger : document.activeElement instanceof HTMLElement ? (document.activeElement.closest('[role="menu"]') ? menuInvoker : rememberTreeFocus(document.activeElement)) : null);
    creatingSaveCollection = false;
    creationName = ''; creationFile = ''; creationMethod = 'GET'; creationUrl = ''; creationError = ''; creationFolder = folder; creationSource = ''; creation = kind;
  }
  async function createSaveCollection() {
    pendingSaveName = creationName; creatingSaveCollection = true;
    creationName = ''; creationFile = ''; creationError = ''; creation = 'collection';
    await tick(); document.querySelector<HTMLInputElement>('dialog input[aria-label="Collection name"]')?.focus();
  }
  async function beginRequestAction(kind: 'rename' | 'duplicate', path: string, root = collection?.root) {
    if (root !== collection?.root && !await chooseCollection(root!)) return;
    if (busy || loading || !canLeave() || !collection || collection.readOnly) return;
    creationReturnFocus = menuInvoker;
    loading = true; error = '';
    try {
      const view = path === selected && draft ? { revision: draft.revision, name: requestName } : await api.request(path);
      creationSource = path; creationRevision = view.revision; creationFolder = path.split('/').slice(0, -1).join('/');
      creationName = kind === 'duplicate' ? `${view.name.slice(0, 123)} copy` : view.name;
      const stem = path.split('/').pop()!.replace(/\.ya?ml$/, '');
      creationFile = kind === 'duplicate' ? `${stem.slice(0, 59)}-copy` : stem;
      creationError = ''; creation = kind;
    } catch (e) { error = String(e); }
    finally { loading = false; }
  }
  async function beginFolderRename(root: string, folder: string) {
    if (root !== collection?.root && !await chooseCollection(root)) return;
    if (busy || loading || !canLeave() || !collection || collection.readOnly) return;
    creationReturnFocus = menuInvoker;
    creationSource = folder; creationName = folder.split('/').pop()!;
    creationError = ''; creation = 'rename-folder';
  }
  async function beginRequestDelete(path: string, root: string) {
    if (busy || loading || chunkLoading) return;
    if (root !== collection?.root && !await chooseCollection(root)) return;
    if (!collection || collection.readOnly || collection.warning) return;
    creationReturnFocus = menuInvoker;
    loading = true; error = ''; deletionError = '';
    try {
      stashRequestTab();
      const tab = requestTabs.find(item => item.root === root && item.path === path);
      const edited = !!tab?.draft.edits.length;
      const restoringDraft = !!tab?.restored && edited;
      const view = await api.prepareRequestDelete(path, tab?.draft.revision ?? 0, restoringDraft, !edited);
      if (tab && restoringDraft && tab.draft.sourceDocument !== view.sourceDocument) {
        recoverAsUntitled(tab, 'The original file changed since the draft was backed up.');
        if (tab.id === activeRequestTab) {
          selected = tab.path; draft = tab.draft; notice = tab.recoveryNotice ?? '';
        }
      }
      const name = tab?.path && edited ? (tab.draft.value.info?.name ?? view.name) : view.name;
      deletingRequest = { root, path, name, revision: view.revision };
    } catch (e) { error = String(e); }
    finally { loading = false; }
  }
  function cancelRequestDelete() {
    const target = deletingRequest;
    if (!target || loading) return;
    deletingRequest = null;
    void api.cancelRequestDelete(target.revision).catch(() => {});
  }
  async function deleteRequest() {
    const target = deletingRequest;
    if (!target || busy || loading || chunkLoading || target.root !== collection?.root) return;
    loading = true; deletionError = '';
    try {
      updateCollection(await api.deleteRequest(target.revision));
      deletingRequest = null;
    } catch (e) { deletionError = String(e); }
    finally { loading = false; }
    if (!deletingRequest) {
      const tab = requestTabs.find(item => item.root === target.root && item.path === target.path);
      if (tab) await removeRequestTab(tab.id);
      notice = 'Request deleted.';
    }
  }
  function treeMenuTarget(event: MouseEvent | PointerEvent) {
    if (workspaceBusy) { event.preventDefault(); return; }
    const row = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-tree-path]') : null;
    if (!row) { event.preventDefault(); return; }
    menuInvoker = rememberTreeFocus(event.target instanceof Element ? event.target.closest<HTMLElement>('button') ?? row.querySelector('button') : null);
    const owner = workspace?.collections.find(collection => collection.root === row.dataset.treeRoot);
    if (!owner) { event.preventDefault(); return; }
    const collectionRow = row.dataset.treeCollection === 'true' || !!owner.missing;
    const folderRow = row.dataset.treeFolder === 'true';
    if ((owner.readOnly || owner.warning) && !collectionRow && !folderRow) { event.preventDefault(); return; }
    menuRoot = owner.root; menuPath = row.dataset.treePath!; menuFolder = folderRow; menuCollection = collectionRow;
  }
  async function restoreTreeFocus(target: HTMLElement | null) {
    const previous = target && treeFocusTargets.get(target);
    if (!previous) { target?.focus(); return !!target?.isConnected; }
    const row = await treeView?.reveal(previous.root, previous.path, previous.kind);
    const button = row?.querySelector<HTMLElement>(previous.button);
    button?.focus();
    return !!button;
  }
  function showTreeMenu(event: MouseEvent) {
    event.preventDefault(); event.stopPropagation();
    if (workspaceBusy) return;
    const button = event.currentTarget as HTMLElement;
    const rect = button.getBoundingClientRect();
    button.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: rect.right, clientY: rect.bottom }));
  }
  function creationNameChanged(name: string) {
    creationName = name;
    if (creation === 'collection' || creation === 'folder') creationFile = name.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 64);
  }
  function updateCollection(result: Collection, activate = true) {
    if (activate && collection && collection.root !== result.root) {
      resetCollectionEditors();
      dotenvId = null;
      secretsByEnvironment.clear(); requestSecrets = {};
    }
    const previous = workspace?.collections.find(owner => owner.root === result.root);
    if (previous && !samePaths(result.requests, previous.requests)) {
      summaryAttempts.delete(result.root);
      const retained = new Set(result.requests);
      for (const path of Object.keys(requestSummaries[result.root] ?? {})) if (!retained.has(path)) delete requestSummaries[result.root][path];
    }
    if (activate) collection = result;
    if (workspace) {
      workspace.collections = workspace.collections.some(item => item.root === result.root) ? workspace.collections.map(item => item.root === result.root ? result : item) : [...workspace.collections, result];
      if (activate) workspace.activeCollection = result.root;
    }
  }
  function goHome() {
    if (workspaceBusy || !canLeave()) return;
    activeToolId = null;
    manageWorkspacesOpen = false; home = true; error = ''; notice = '';
  }
  async function applyWorkspace(result: WorkspaceView, recovery?: RecoveryView) {
    const renderStarted = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
    gitTabs = workspace?.activeWorkspaceId === result.activeWorkspaceId
      ? gitTabs.filter(tab => result.collections.some(owner => owner.root === tab.collection.root && !owner.readOnly))
      : [];
    if (activeToolId !== 'history' && !gitTabs.some(tab => tab.id === activeToolId)) activeToolId = null;
    resetCollectionEditors();
    requestSummaries = {};
    summaryAttempts.clear(); visibleSummaryRequests = [];
    requestTabs = []; activeRequestTab = 0; dotenvId = null;
    envFilesByCollection.clear();
    secretsByEnvironment.clear(); requestSecrets = {};
    workspace = result; collection = null; selected = ''; draft = null; addingEnvironment = false; environment = ''; response = null; body = ''; offset = 0; decoder = new TextDecoder(); baseUrl = ''; notice = '';
    if (import.meta.env.VITE_NATIVE_VALIDATION === '1') void tick().then(() => recordStage('workspace-dom-flush', renderStarted, result.collections.reduce((count, owner) => count + owner.requests.length, 0)));
    watchWarning = result.watchWarning || lastWatchWarning;
    const active = result.collections.find(item => item.root === result.activeCollection && !item.warning);
    const recovered = recovery?.snapshot;
    if (recovered?.workspaceId === result.activeWorkspaceId) {
      for (const owner of result.collections) {
        const files = recovery?.dotenvFiles?.[owner.root];
        if (!owner.warning && files) envFilesByCollection.set(owner.root, files);
      }
      if (active) updateCollection(active);
      requestTabs = restoreRecovery(recovered, result.collections);
      nextRequestTab = Math.max(nextRequestTab, ...requestTabs.map(item => item.id));
      const target = requestTabs.find(item => item.id === recovered.activeTab) ?? requestTabs.at(-1);
      if (target) await activateRequestTab(target.id, true);
      home = recovered.home;
    } else if (active) await useCollection(active);
  }
  async function restoreWorkspace() {
    loading = true;
    try {
      const readStarted = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
      const [result, recovered] = await Promise.all([api.workspace(), api.recovery().catch(() => ({ snapshot: null, warning: 'Recovery could not be read' }))]);
      if (import.meta.env.VITE_NATIVE_VALIDATION === '1') recordStage('workspace-ipc', readStarted);
      recoveryBlocked = !!recovered.warning;
      recoveryWarning = recovered.warning ? 'The recovery file could not be loaded and has been preserved. Repair the file and restart NimblePost to back up tabs and drafts again.' : '';
      const applyStarted = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
      await applyWorkspace(result, recovered);
      if (import.meta.env.VITE_NATIVE_VALIDATION === '1') recordStage('restore-apply', applyStarted);
      recoveryReady = true;
      if (isTauri()) refreshWorkspaceFromDisk();
    }
    catch (e) { error = String(e); }
    finally {
      const renderStarted = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
      loading = false;
      if (isTauri() && import.meta.env.VITE_NATIVE_VALIDATION === '1') {
        void import('$lib/desktop/native-validation').then(({ validateNative }) => validateNative({
          error: error || recoveryWarning || watchWarning || workspace?.warning || '',
          requests: workspace?.collections.reduce((count, item) => count + item.requests.length, 0) ?? 0,
          tabs: requestTabs.length,
          untitled,
        }, renderStarted, workspace?.validationPlan ? {
          url: workspace.validationPlan.url,
          responses: workspace.validationPlan.responses,
          responseDiagnostics: workspace.validationPlan.responseDiagnostics,
          fineProfile: workspace.validationPlan.fineProfile,
          heapProfile: workspace.validationPlan.heapProfile,
          treeOnly: workspace.validationPlan.treeOnly,
          responseOnly: workspace.validationPlan.responseOnly,
          heapInspector: workspace.validationPlan.heapInspector,
          hideResponseView: (hidden: boolean) => { validationHideResponseView = hidden; },
          hiddenResponseView: workspace.validationPlan.hideResponseView,
          open: async (path: string) => {
            if (!collection) throw new Error('Validation requires an active collection');
            if (!await chooseCollection(collection.root, path)) throw new Error('Validation could not open the request workbench');
          },
          activate: activateRequestTab,
          close: async (id: number) => { await closeRequestTab(id); if (closingRequestTab === id) await discardClosingTab(); },
          send: async (address: string) => { change(['http', 'url'], address); await send(); if (error || !response) throw new Error(error || 'No response'); },
          sendRaw: async (address: string) => { change(['http', 'url'], address); await send(); },
          provideSecret: (name: string, value: string) => { requestSecrets = { ...requestSecrets, [name]: value }; },
          useEnvironment: () => chooseEnvironment('validation'),
          body: () => body,
          more: loadMore,
          reset: (id = 2) => changeWorkspace(id),
          inspect: () => ({
            tabs: requestTabs.map(item => item.id),
            activeTab: activeRequestTab, busy, loading, chunkLoading,
            activeBodyChars: body.length, activeOffset: offset, bodyBytes: response?.bodyBytes ?? 0,
            cachedBodyChars: requestTabs.reduce((sum, item) => sum + item.body.length, 0),
            activeCachedBodyChars: requestTabs.find(item => item.id === activeRequestTab)?.body.length ?? 0,
            labels: Object.values(requestSummaries).reduce((sum, summaries) => sum + Object.keys(summaries).length, 0),
            attempts: [...summaryAttempts.values()].reduce((sum, paths) => sum + paths.size, 0),
            treeCaches: treeCache.size, error, recoveryWarning,
          }),
        } : undefined));
      }
    }
  }
  async function changeWorkspace(id: number) {
    if (id === workspace?.activeWorkspaceId || workspaceBusy || !canLeave()) return;
    loading = true; error = '';
    try { await applyWorkspace(await api.selectWorkspace(id)); manageWorkspacesOpen = false; }
    catch (e) { error = String(e); }
    finally { loading = false; }
  }
  async function openWorkspaceManager() {
    if (workspaceBusy) return;
    error = '';
    if (!unsavedTabs && !isEdited && !collectionEditorsDirty) {
      loading = true;
      try {
        const fresh = await api.workspace();
        if (fresh.activeWorkspaceId !== workspace?.activeWorkspaceId || fresh.activeCollection !== (collection?.root ?? null)) await applyWorkspace(fresh);
        else workspace = fresh;
      } catch (issue) { error = String(issue); return; }
      finally { loading = false; }
    }
    if (!WorkspaceManager) {
      loading = true;
      try { WorkspaceManager = (await import('$lib/features/workspaces/WorkspaceManager.svelte')).default; }
      catch (e) { error = 'Workspace management could not be opened.'; console.warn('Workspace manager could not be loaded.', e); }
      finally { loading = false; }
      if (!WorkspaceManager) { await tick(); workspaceMenuTrigger?.focus(); return; }
    }
    manageWorkspacesOpen = true;
    await tick(); document.querySelector<HTMLElement>('#workspace-manager-heading')?.focus();
  }
  async function closeWorkspaceManager() {
    manageWorkspacesOpen = false; error = '';
    await tick();
    if (activeToolId) await focusWorkspaceTab();
    else (workbenchOpen ? document.querySelector<HTMLElement>('[aria-label="Request URL"]') : workspaceMenuTrigger)?.focus();
  }
  function restoreWorkspaceManagerFocus() {
    (creationReturnFocus?.isConnected ? creationReturnFocus : document.querySelector<HTMLElement>('#workspace-manager-heading'))?.focus();
  }
  function beginWorkspaceAction(kind: 'rename' | 'delete', id: number) {
    if (busy || loading || !canLeave()) return;
    const target = workspace?.workspaces.find(item => item.id === id);
    if (!target) return;
    workspaceActionId = target.id;
    creationReturnFocus = document.querySelector<HTMLElement>(`[data-workspace-id="${id}"] [data-workspace-action="${kind}"]`) ?? workspaceMenuTrigger;
    if (kind === 'rename') {
      creationName = target.name; creationFile = ''; creationError = ''; creation = 'rename-workspace';
    } else { deletionError = ''; deletingWorkspace = target; }
  }
  async function deleteWorkspace() {
    if (!deletingWorkspace || busy || loading || !canLeave()) return;
    loading = true; deletionError = '';
    try {
      const id = deletingWorkspace.id;
      const result = await api.removeWorkspace(id);
      if (workspace?.activeWorkspaceId === id) await applyWorkspace(result); else workspace = result;
      deletingWorkspace = null;
    } catch (e) { deletionError = String(e); }
    finally { loading = false; }
  }
  async function chooseCollection(root: string, path?: string) {
    if (workspaceBusy) return false;
    if (collection?.root === root) { activeToolId = null; home = false; manageWorkspacesOpen = false; error = ''; if (path) await select(path); return true; }
    if (!canLeave()) return false;
    loading = true; error = '';
    try { await useCollection(await api.selectCollection(root), false, path); manageWorkspacesOpen = false; return true; }
    catch (e) { error = String(e); return false; }
    finally { loading = false; }
  }
  async function createIn(root: string, kind: 'request' | 'folder', folder = '') {
    if (root !== collection?.root && !await chooseCollection(root)) return;
    beginCreate(kind, folder);
  }
  async function removeCollection(root: string) {
    if (workspaceBusy || chunkLoading) return;
    const missing = workspace?.collections.find(owner => owner.root === root)?.missing === true;
    if (!missing && !canLeave()) return;
    if (missing && collection?.root === root && collectionEditorsDirty) {
      error = 'Keep your changes open until you finish editing the collection defaults or environments, then remove the collection.';
      return;
    }
    loading = true; error = '';
    try {
      const result = await api.removeCollection(root, missing);
      if (!missing) {
        await applyWorkspace(result);
        return;
      }
      const active = requestTabs.find(tab => tab.id === activeRequestTab && tab.root === root);
      if (active) stashRequestTab();
      detachMissingCollectionRequests(requestTabs, root);
      if (active) {
        selected = active.path;
        notice = active.recoveryNotice ?? '';
      }
      if (collection?.root === root) {
        resetCollectionEditors();
        collection = null;
        applyRequestEnvironment('', null);
        dotenvId = null;
        secretsByEnvironment.clear();
      }
      if (gitTabs.some(tab => tab.collection.root === root && tab.id === activeToolId)) activeToolId = null;
      gitTabs = gitTabs.filter(tab => tab.collection.root !== root);
      envFilesByCollection.delete(root);
      pendingExternalRoots.delete(root);
      workspace = result;
      watchWarning = result.watchWarning || lastWatchWarning;
    }
    catch (e) { error = String(e); }
    finally {
      loading = false;
      await tick();
      if (!await restoreTreeFocus(menuInvoker)) collectionActionsTrigger?.focus();
    }
  }
  async function useCollection(result: Collection, example = false, path?: string, preferredEnvironment?: string) {
    activeToolId = null;
    requestTabs = []; activeRequestTab = 0;
    home = false; updateCollection(result); selected = ''; response = null; body = ''; baseUrl = ''; draft = null; requestSecrets = {}; notice = '';
    environment = preferredEnvironment ?? (result.environments.includes('local') ? 'local' : '');
    dotenvId = null;
    await environmentChanged();
    if (result.requests.length) await select(path ?? (example ? (result.requests.find(path => path.endsWith('/list.yml')) ?? result.requests[0]) : result.requests[0]), true);
  }
  let collectionImportFormat = $state<'Postman' | 'OpenAPI' | null>(null);
  let collectionActionsTrigger = $state<HTMLButtonElement | null>(null);
  function beginCollectionImport(format: 'Postman' | 'OpenAPI') {
    if (workspaceBusy || !canLeave()) return;
    collectionImportFormat = format;
  }
  function beginCurlImport() {
    if (workspaceBusy || chunkLoading) return;
    beginCreate('untitled-request', '', collectionActionsTrigger ?? undefined);
    curlImportOpen = 'menu';
  }
  async function closeCollectionImport() {
    collectionImportFormat = null;
    await tick(); collectionActionsTrigger?.focus();
  }
  async function useCollectionImport(result: Collection) {
    collectionImportFormat = null;
    try { await useCollection(result, false, undefined, result.environments[0]); manageWorkspacesOpen = false; notice = 'Collection imported.'; }
    catch (issue) { error = String(issue); }
    await tick(); collectionActionsTrigger?.focus();
  }

  async function create(chooseCollectionLocation = false) {
    if (creation === 'untitled-request') { await newUntitled(); return; }
    if (!creation || busy || loading || (creation !== 'save-request' && !creatingSaveCollection && !canLeave())) return;
    loading = true; creationError = ''; error = '';
    try {
      if (creation === 'save-request') {
        if (!draft || !saveCollection) throw new Error('Choose a writable collection to save this request.');
        if (requestOptionsIssue) throw new Error(requestOptionsIssue);
        const switching = saveRoot !== collection?.root;
        if (switching && (collectionEditorsDirty || requestTabs.some(item => item.path && item.draft.edits.length
          && !(savingExternalCopy && item.id === activeRequestTab)))) {
          throw new Error('Save or discard collection edits before choosing another collection.');
        }
        const result = await api.createRequest({ name: creationName.trim(), folder: creationFolder,
          document: draft.sourceDocument ?? draft.value, edits: draft.sourceDocument ? draft.edits : undefined, collectionRoot: saveRoot });
        updateCollection(result.collection, !result.activationWarning);
        if (result.activationWarning) {
          closeAfterSave = null;
          error = `Request saved as ${result.path} in ${result.collection.name}, but the collection could not be opened. ${result.activationWarning}`;
        } else {
          if (switching) applyRequestEnvironment('', null);
          if (switching || savingExternalCopy) {
            response = null; body = ''; offset = 0; decoder = new TextDecoder();
            const item = requestTabs.find(tab => tab.id === activeRequestTab);
            if (item) item.responseDraft = undefined;
          }
          selected = result.path; accept(result.request); stashRequestTab(); notice = 'Request saved.';
        }
      } else if (creation === 'rename-workspace') {
        workspace = await api.renameWorkspace(workspaceActionId, creationName.trim());
        notice = 'Workspace renamed.';
      } else if (creation === 'workspace') {
        await applyWorkspace(await api.createWorkspace(creationName.trim()));
      } else if (creation === 'collection') {
        const expectedBase = chooseCollectionLocation ? undefined : creationCollectionBase ?? undefined;
        const result = await api.createCollection(creationName.trim(), creationFile, !creatingSaveCollection, expectedBase);
        if (!result) return;
        if (creatingSaveCollection) {
          updateCollection(result, false); saveRoot = result.root; creationFolder = ''; creationName = pendingSaveName;
          creatingSaveCollection = false; creation = 'save-request'; return;
        }
        await useCollection(result); manageWorkspacesOpen = false;
      } else if (creation === 'folder') {
        updateCollection(await api.createFolder(creationFolder, creationName.trim(), creationFile));
        notice = 'Folder created.';
      } else if (creation === 'rename-folder') {
        const destination = [...creationSource.split('/').slice(0, -1), creationName.trim()].join('/');
        const movedSelection = selected.startsWith(`${creationSource}/`) ? destination + selected.slice(creationSource.length) : null;
        updateCollection(await api.renameFolder(creationSource, creationName.trim()));
        for (const tab of defaultsTabs) {
          if (tab.folder === creationSource || tab.folder.startsWith(creationSource + '/')) {
            if (tab.id === activeToolId) activeToolId = null;
          }
        }
        defaultsTabs = defaultsTabs.filter(tab => tab.folder !== creationSource && !tab.folder.startsWith(creationSource + '/'));
        requestTabs = requestTabs.filter(item => item.root !== collection?.root || !item.path.startsWith(`${creationSource}/`));
        if (movedSelection) { activeRequestTab = 0; await select(movedSelection, true); }
        notice = 'Folder renamed.';
        await tick();
        creationReturnFocus = rememberTreeFocus((await treeView?.reveal(collection!.root, destination, 'folder'))?.querySelector('button') ?? null);
      } else {
        const input = { revision: creationRevision, name: creationName.trim(), fileName: creationFile };
        const result = creation === 'rename' ? await api.renameRequest(input) : creation === 'duplicate' ? await api.duplicateRequest(input) : await api.createRequest({ name: input.name, folder: creationFolder, method: creationMethod, url: creationUrl.trim() });
        stashRequestTab();
        activeToolId = null;
        activeRequestTab = creation === 'rename' ? requestTabs.find(item => item.root === collection?.root && item.path === creationSource)?.id ?? 0 : 0;
        home = false; manageWorkspacesOpen = false; updateCollection(result.collection); selected = result.path; response = null; body = ''; offset = 0;
        accept(result.request); notice = creation === 'rename' ? 'Request renamed.' : creation === 'duplicate' ? 'Request duplicated.' : 'Request created and saved.';
      }
      creation = null; savingExternalCopy = false;
    } catch (e) { creationError = String(e); }
    finally { loading = false; }
    if (!creation && closeAfterSave !== null) {
      const id = closeAfterSave; closeAfterSave = null;
      await removeRequestTab(id, true);
    }
  }

  async function open(example = false) {
    if (workspaceBusy) return;
    if (!canLeave()) return;
    loading = true; error = '';
    try {
      const result = example ? await api.example() : await api.open();
      if (result) { await useCollection(result, example); manageWorkspacesOpen = false; }
    } catch (e) { error = String(e); }
    finally { loading = false; }
  }

  async function openCollectionFrom(trigger: HTMLElement | null) {
    await open();
    await tick();
    trigger?.focus();
  }

  async function select(path: string, internal = false) {
    if (busy || (loading && !internal) || chunkLoading) return;
    const existing = requestTabs.find(item => item.root === collection?.root && item.path === path);
    if (existing) { await activateRequestTab(existing.id); return; }
    stashRequestTab();
    const version = ++selectionVersion;
    activeRequestTab = 0;
    selected = path; requestName = ''; response = null; body = ''; offset = 0; decoder = new TextDecoder(); error = ''; loading = true;
    try {
      const result = await api.request(path);
      if (version !== selectionVersion) return;
      accept(result);
    } catch (e) { if (version === selectionVersion) { error = String(e); selected = ''; draft = null; activeRequestTab = 0; } }
    finally { if (version === selectionVersion) loading = false; }
  }

  function reportInvalidField(event: Event, report: (message: string) => void) {
    const field = event.target;
    if (!(field instanceof HTMLInputElement)) return;
    event.preventDefault();
    report(field.validity.patternMismatch
      ? 'Use 1–64 ASCII letters, digits, underscores, or hyphens.'
      : (field.getAttribute('aria-label') || 'This field') + ' is required.');
    field.focus();
  }

  function requestInput(comparison?: string): SendInput {
    if (!draft) throw new Error('Open a request first.');
    const nextEnvironment = comparison ?? environment;
    // A comparison only receives its own environment's session values.
    const supplied = comparison === undefined ? secrets : { ...secretsByEnvironment.get(nextEnvironment) };
    return { tabId: activeRequestTab, path: selected || 'Untitled', environment: nextEnvironment || null,
      dotenvId: comparison === undefined ? dotenvId : null, method, url, baseUrl,
      revision: untitled ? undefined : draft.revision, edits: untitled && !draft.sourceDocument ? [] : draft.edits,
      secrets: supplied,
      ...(untitled ? { document: draft.sourceDocument ?? draft.value, draftLocation } : {}) };
  }

  async function send() {
    if (!draft || urlEditIssue || activeToolId || workspaceBusy || chunkLoading || addingEnvironment || creation
      || deletingWorkspace || deletingRequest || protectedSend) return;
    if (activeExternalChange) { error = activeExternalChange; return; }
    if (requestOptionsIssue) { error = requestOptionsIssue; return; }
    const input = requestInput();
    if (collection && activeEnvironmentProtected) {
      const key = protectionKey(collection.root, environment);
      loading = true; error = '';
      try {
        const preview = await api.resolveRequest(input);
        if (!preview.origin) { error = preview.destinationIssue ?? 'The protected destination could not be resolved.'; return; }
        input.approvedOrigin = preview.origin;
        if (approvedOrigins.get(key) !== preview.origin) {
          protectedSend = { key, input };
          return;
        }
      } catch (e) { error = String(e); return; }
      finally { loading = false; }
    }
    await executeSend(input);
  }
  async function confirmProtectedSend() {
    const pending = protectedSend;
    if (!pending || workspaceBusy || !pending.input.approvedOrigin) return;
    protectedSend = null;
    approvedOrigins.set(pending.key, pending.input.approvedOrigin);
    await executeSend(pending.input);
  }
  async function executeSend(input: SendInput) {
    if (!draft) return;
    busy = true; error = ''; response = null; body = ''; offset = 0; decoder = new TextDecoder();
    stashRequestTab();
    const tab = requestTabs.find(item => item.id === activeRequestTab);
    if (tab) tab.responseDraft = draft.edits.length ? comparableRequestDocument(draft.value) : undefined;
    try {
      response = await api.send(input);
      pendingResponseBodies.add(response.id);
      await loadMore();
    } catch (e) { error = String(e); }
    finally {
      busy = false;
      if (input.dotenvId != null) variableContextVersion++;
      await refreshHistory();
    }
  }

  async function loadMore() {
    if (!response || chunkLoading) return;
    const current = response;
    chunkLoading = true;
    try {
      const encoded = await api.chunk(current.id, offset);
      if (response?.id !== current.id) return;
      const bytes = Uint8Array.from(atob(encoded), character => character.charCodeAt(0));
      offset += bytes.length;
      if (current.text) body += decoder.decode(bytes, { stream: offset < current.bodyBytes });
      else body += Array.from(bytes).map(byte => byte.toString(16).padStart(2, '0')).join(' ') + '\n';
      if (offset === current.bodyBytes) await releaseResponseBody(current.id);
    } catch (e) { if (response?.id === current.id) error = String(e); }
    finally { chunkLoading = false; }
  }

  async function cancel() { try { await api.cancel(); } catch (e) { error = String(e); } }
  let reviewDraftsOpen = $state(false);
  let inboxError = $state('');
  let proposals = $state<AgentProposal[]>([]);
  let agentError = $state('');
  let reviewingAgent = $state(false);
  const agentClients = [
    { name: 'Codex', logo: codexLogo },
    { name: 'Claude Code', logo: claudeCodeLogo },
    { name: 'OpenCode', logo: openCodeLogo },
  ] as const;
  let setup = $state<(typeof agentClients)[number] | null>(null);
  async function refreshAgentDrafts() {
    try { proposals = await api.agentDrafts(); inboxError = ''; }
    catch (e) { inboxError = String(e); }
  }
  function showAgentDrafts() {
    agentError = '';
    reviewDraftsOpen = true;
    void refreshAgentDrafts();
  }
  async function reviewAgentDraft(item: AgentProposal) {
    if (workspaceBusy || chunkLoading || reviewingAgent) return;
    reviewingAgent = true;
    agentError = '';
    try {
      if (!workspace?.workspaces.some(w => w.id === item.workspace)
        || (item.workspace === workspace.activeWorkspaceId && !workspace.collections.some(c => c.root === item.root))) {
        if (!canLeave()) throw new Error(error);
        await applyWorkspace(await api.workspace());
      }
      if (item.workspace !== workspace?.activeWorkspaceId) await changeWorkspace(item.workspace);
      if (item.workspace !== workspace?.activeWorkspaceId) throw new Error(error || 'Select the proposal workspace first.');
      if (collection?.root !== item.root && !await chooseCollection(item.root)) throw new Error(error || 'Select the proposal collection first.');
      const existing = item.request ? requestTabs.find(tab => tab.root === item.root && tab.path === item.request) : undefined;
      if (existing?.draft.edits.length || existing?.externalChange) throw new Error('Save or discard the open request edits before reviewing this proposal.');
      if (existing) await activateRequestTab(existing.id);
      if (existing && activeRequestTab !== existing.id) throw new Error(error || 'Could not activate request.');
      const { original, edits } = await api.openAgentDraft(item.id);
      if (!item.request) {
        await newUntitled();
        baseUrl = ''; requestSecrets = {};
      } else {
        stashRequestTab();
        activeRequestTab = existing?.id ?? 0;
      }
      if (!item.request && selected) throw new Error('Could not open the draft.');
      activeToolId = null; home = false; manageWorkspacesOpen = false;
      selected = item.request ?? '';
      accept(original);
      for (const edit of edits) change(edit.path, edit.value);
      if (!item.request && !edits.length) change(['info', 'name'], original.name);
      response = null; body = ''; offset = 0;
      stashRequestTab();
      const tab = requestTabs.find(tab => tab.id === activeRequestTab);
      if (tab && !item.request) tab.suggestedFolder = item.folder;
      reviewDraftsOpen = false;
      await api.dismissAgentDraft(item.id);
    } catch (e) { agentError = String(e); if (!reviewDraftsOpen) error = agentError; }
    finally { reviewingAgent = false; }
  }

  function shortcut(e: KeyboardEvent) {
    if (setup || reviewDraftsOpen || gitOperating || creation || collectionImportFormat || runnerTarget || addingEnvironment || deletingWorkspace || deletingRequest || manageWorkspacesOpen
      || closingRequestTab !== null || deletingEnvironment || protectedSend || closingTool || clearingHistory || settingsOpen) return;
    if (!(e.metaKey || e.ctrlKey)) return;
    if (e.key === 'Enter' && !activeToolId) { e.preventDefault(); void send(); }
    if (e.key === 's') {
      e.preventDefault();
      if (activeToolId) { if (!workspaceBusy) void saveTool(activeToolId); }
      else void saveRequest();
    }
  }
  const size = (bytes: number) => bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
</script>

<svelte:window onkeydown={shortcut} bind:innerWidth={viewportWidth} />

<div class="app-shell" class:has-banner={!!recoveryWarning || !!watchWarning || workspaceChangeWaiting} class:workspace-updating={updatingWorkspace || (gitOperating && !busy && !loading)}>
  <header class="topbar" data-tauri-drag-region>
    <div class="workspace-picker"><Button variant="ghost" size="icon-sm" aria-label="Home" aria-current={home ? 'page' : undefined} title="Home" onclick={goHome} disabled={workspaceBusy}><House aria-hidden="true" /></Button><DropdownMenu.Root onOpenChange={(open) => { if (open) void refreshAgentDrafts(); }}>
        <DropdownMenu.Trigger bind:ref={workspaceMenuTrigger} class="workspace-select" aria-label="Workspace" title="Switch workspace" disabled={workspaceBusy}><span class="workspace-name">{workspaceOptions.find(item => item.value === String(workspace?.activeWorkspaceId ?? 1))?.label ?? 'My Workspace'}</span>{#if proposals.length}<span class="section-count shrink-0" title={proposals.length + ' pending agent drafts'}>{proposals.length}</span>{/if}<ChevronDown size={12} aria-hidden="true" /></DropdownMenu.Trigger>
        <DropdownMenu.Content class="tree-menu workspace-selector-menu motion-reduce:animate-none" align="start" sideOffset={6} onCloseAutoFocus={(event) => { if (creation || manageWorkspacesOpen || reviewDraftsOpen || setup) event.preventDefault(); }}>
          <div class="workspace-options"><DropdownMenu.RadioGroup bind:value={workspaceValue} onValueChange={async (value) => { await changeWorkspace(Number(value)); workspaceValue = String(workspace?.activeWorkspaceId ?? 1); }}>
            {#each workspaceOptions as item (item.value)}<DropdownMenu.RadioItem class="workspace-option" value={item.value} closeOnSelect={true} title={item.label}>{#snippet children()}<span class="workspace-option-name">{item.label}</span>{/snippet}</DropdownMenu.RadioItem>{/each}
          </DropdownMenu.RadioGroup></div>
          <DropdownMenu.Label class="workspace-menu-label">Workspaces</DropdownMenu.Label>
          <DropdownMenu.Item class="tree-menu-item" onSelect={() => beginCreate('workspace')}><Plus size={14} aria-hidden="true" />Create workspace</DropdownMenu.Item>
          <DropdownMenu.Item class="tree-menu-item" onSelect={openWorkspaceManager}><Settings2 size={14} aria-hidden="true" />Manage workspaces</DropdownMenu.Item>
          <DropdownMenu.Sub>
            <DropdownMenu.SubTrigger class="tree-menu-item"><Plug size={14} aria-hidden="true" />Connect agent</DropdownMenu.SubTrigger>
            <DropdownMenu.SubContent class="tree-menu motion-reduce:animate-none" sideOffset={6}>
              {#each agentClients as client (client.name)}
                <DropdownMenu.Item class="tree-menu-item" onSelect={() => { setup = client; }}>
                  <img src={client.logo} alt="" width="16" height="16" class={['size-[16px] shrink-0', client.logo === openCodeLogo && 'dark:invert']} />
                  {client.name}
                </DropdownMenu.Item>
              {/each}
            </DropdownMenu.SubContent>
          </DropdownMenu.Sub>
          {#if proposals.length || inboxError}
            <DropdownMenu.Item class="tree-menu-item" onSelect={showAgentDrafts}><Inbox size={14} aria-hidden="true" />Review agent drafts{proposals.length ? ' (' + proposals.length + ')' : ''}</DropdownMenu.Item>
          {/if}
        </DropdownMenu.Content>
      </DropdownMenu.Root></div>
    <div class="brand"><img class="brand-mark" src={scheme === 'dark' ? brandDark : brandLight} width="18" height="18" alt="" /><span class="brand-wordmark">Nimble<span class="brand-post">Post</span></span><span class="alpha">ALPHA</span></div>
  </header>
  {#if recoveryWarning || watchWarning || workspaceChangeWaiting}<div>
    {#if recoveryWarning}<div class="error recovery-warning" role="alert">{recoveryWarning}</div>{/if}{#if watchWarning}<div class="error recovery-warning" role="alert">{watchWarning}</div>{/if}
    {#if workspaceChangeWaiting}<div class="recovery-warning" role="status">A workspace change is waiting for you to save or close your unsaved editors.</div>{/if}</div>{/if}
  <div class="workspace" class:resizing-sidebar={resizingSidebar} style:--sidebar-width={`${visibleSidebarWidth}px`}>
    <aside id="collection-sidebar">
      <div class="aside-heading">
        <span class="aside-title"><Folder size={14} aria-hidden="true" />Collections</span>
        <div class="collection-actions">
          <Button variant="ghost" size="icon-sm" aria-label="New collection" title="New collection" disabled={workspaceBusy || chunkLoading}
            onclick={(event) => beginCreate('collection', '', event.currentTarget)}><FolderPlus aria-hidden="true" /></Button>
          <Button variant="ghost" size="icon-sm" aria-label="Open collection" title="Open collection" disabled={workspaceBusy || chunkLoading}
            onclick={(event) => openCollectionFrom(event.currentTarget)}><FolderOpen aria-hidden="true" /></Button>
          <DropdownMenu.Root>
            <DropdownMenu.Trigger bind:ref={collectionActionsTrigger} class={buttonVariants({ variant: 'ghost', size: 'icon-sm' })} aria-label="Collection actions" title="Collection actions" disabled={workspaceBusy || chunkLoading}>
              <Ellipsis aria-hidden="true" />
            </DropdownMenu.Trigger>
            <DropdownMenu.Content class="tree-menu motion-reduce:animate-none" align="end" sideOffset={6}
              onCloseAutoFocus={(event) => { if (creation || collectionImportFormat || loading) event.preventDefault(); }}>
              <DropdownMenu.Item class="tree-menu-item" onSelect={() => beginCreate('collection', '', collectionActionsTrigger ?? undefined)}><FolderPlus size={14} aria-hidden="true" />New collection</DropdownMenu.Item>
              <DropdownMenu.Item class="tree-menu-item" onSelect={() => openCollectionFrom(collectionActionsTrigger)}><FolderOpen size={14} aria-hidden="true" />Open collection</DropdownMenu.Item>
              {#if collection}
                <DropdownMenu.Item class="tree-menu-item" disabled={workspaceBusy || !!collection.warning || collection.missing}
                  onSelect={() => { if (collection) void openRunCollection(collection, null, collectionActionsTrigger); }}><Play size={14} aria-hidden="true" />Run collection</DropdownMenu.Item>
              {/if}
              <DropdownMenu.Sub>
                <DropdownMenu.SubTrigger class="tree-menu-item"><FileInput size={14} aria-hidden="true" />Import</DropdownMenu.SubTrigger>
                <DropdownMenu.SubContent class="tree-menu motion-reduce:animate-none" sideOffset={6}>
                  <DropdownMenu.Item class="tree-menu-item" onSelect={() => beginCollectionImport('Postman')}><FolderOpen size={14} aria-hidden="true" />Postman</DropdownMenu.Item>
                  <DropdownMenu.Item class="tree-menu-item" onSelect={() => beginCollectionImport('OpenAPI')}><FileInput size={14} aria-hidden="true" />OpenAPI</DropdownMenu.Item>
                  <DropdownMenu.Item class="tree-menu-item" onSelect={beginCurlImport}><ClipboardPaste size={14} aria-hidden="true" />cURL</DropdownMenu.Item>
                </DropdownMenu.SubContent>
              </DropdownMenu.Sub>
              <DropdownMenu.Separator class="tree-menu-separator" />
              <DropdownMenu.Item class="tree-menu-item" onSelect={refreshWorkspaceFromDisk}><RotateCcw size={14} aria-hidden="true" />Refresh collections</DropdownMenu.Item>
            </DropdownMenu.Content>
          </DropdownMenu.Root>
        </div>
      </div>
      <span class="sr-only" role="status">{busy ? 'Request in progress. Collections are temporarily unavailable.' : loading ? 'Loading. Collections are temporarily unavailable.' : ''}</span>
      {#if workspace?.warning}<p class="workspace-warning" role="alert">{workspace.warning}</p>{/if}
      {#if workspace?.collections.length}
        <ContextMenu.Root>
          <CollectionTree bind:this={treeView} collections={collectionTrees} summaries={requestSummaries} {summariesPending} onvisible={visibleRequests} selectedRoot={!home ? collection?.root ?? '' : ''} selectedPath={!home ? selected : ''} activeSummary={draft ? { name: requestName, method: method.toUpperCase() } : null} locked={workspaceBusy} onchoose={chooseCollection} onsettings={openDefaults} oncreate={createIn} oncontextmenu={treeMenuTarget} onactions={showTreeMenu} />
          <ContextMenu.Content class="tree-menu" onCloseAutoFocus={(event) => { event.preventDefault(); if (!activeToolId && !gitOpening && !creation && !deletingRequest) void restoreTreeFocus(menuInvoker); }}>
            {#if menuMissing}
              <ContextMenu.Item class="tree-menu-item" onSelect={() => removeCollection(menuRoot)}><X size={14} aria-hidden="true" />Remove from workspace</ContextMenu.Item>
            {:else if menuCollection || menuFolder}
              {@const runOwner = workspace?.collections.find(owner => owner.root === menuRoot)}
              {#if runOwner}
                <ContextMenu.Item class="tree-menu-item" disabled={workspaceBusy || !!runOwner.warning || runOwner.missing}
                  onSelect={() => { void openRunCollection(runOwner, menuFolder ? menuPath : null, menuInvoker); }}>
                  <Play size={14} aria-hidden="true" />{menuFolder ? 'Run folder' : 'Run collection'}
                </ContextMenu.Item>
              {/if}
              <ContextMenu.Item class="tree-menu-item" disabled={menuIsBundled || (menuFolder && menuCannotCreate)} onSelect={() => openDefaults(menuRoot, menuPath)}><Settings2 size={14} aria-hidden="true" />Settings</ContextMenu.Item>
              <ContextMenu.Item class="tree-menu-item" disabled={menuCannotCreate || menuIsBundled} onSelect={() => createIn(menuRoot, 'request', menuPath)}><Plus size={14} aria-hidden="true" />New request</ContextMenu.Item>
              <ContextMenu.Item class="tree-menu-item" disabled={menuCannotCreate || menuIsBundled} onSelect={() => createIn(menuRoot, 'folder', menuPath)}><FolderPlus size={14} aria-hidden="true" />New folder</ContextMenu.Item>
              {#if menuFolder}<ContextMenu.Item class="tree-menu-item" disabled={menuCannotCreate || menuIsBundled} onSelect={() => beginFolderRename(menuRoot, menuPath)}><Pencil size={14} aria-hidden="true" />Rename</ContextMenu.Item>{/if}
              {#if menuCollection}
                <ContextMenu.Separator class="tree-menu-separator" />
                <ContextMenu.Item class="tree-menu-item" disabled={menuCannotCreate} onSelect={() => openGit(menuRoot)}><GitCompareArrows size={14} aria-hidden="true" />Git Changes</ContextMenu.Item>
                <ContextMenu.Item class="tree-menu-item" onSelect={() => treeView?.collapse(menuRoot)}><Folder size={14} aria-hidden="true" />Collapse</ContextMenu.Item>
                <ContextMenu.Separator class="tree-menu-separator" />
                <ContextMenu.Item class="tree-menu-item" title="Remove from workspace · files are kept" onSelect={() => removeCollection(menuRoot)}><X size={14} aria-hidden="true" />Remove from workspace</ContextMenu.Item>
              {/if}
            {:else}
              <ContextMenu.Item class="tree-menu-item" disabled={menuIsBundled} onSelect={() => beginRequestAction('rename', menuPath, menuRoot)}><Pencil size={14} aria-hidden="true" />Rename</ContextMenu.Item>
              <ContextMenu.Item class="tree-menu-item" disabled={menuIsBundled} onSelect={() => beginRequestAction('duplicate', menuPath, menuRoot)}><Copy size={14} aria-hidden="true" />Duplicate</ContextMenu.Item>
              <ContextMenu.Separator class="tree-menu-separator" />
              <ContextMenu.Item class="tree-menu-item" variant="destructive" disabled={menuIsBundled} onSelect={() => beginRequestDelete(menuPath, menuRoot)}><Trash2 size={14} aria-hidden="true" />Delete</ContextMenu.Item>
            {/if}
          </ContextMenu.Content>
        </ContextMenu.Root>
      {:else}
        <div class="sidebar-empty"><p>No collections found.</p><div class="sidebar-empty-actions"><Button variant="link" size="xs" class="h-auto rounded-sm p-0 text-[12px] font-normal text-[var(--brand-text)] underline underline-offset-2" aria-label="Create collection" onclick={() => beginCreate('collection')} disabled={workspaceBusy}>Create</Button><span>or</span><Button variant="link" size="xs" class="h-auto rounded-sm p-0 text-[12px] font-normal text-[var(--brand-text)] underline underline-offset-2" aria-label="Open collection" onclick={() => open()} disabled={workspaceBusy}>Open</Button><span>Collection.</span></div></div>
      {/if}
      <!-- ARIA window splitters use focusable separators; Svelte classifies the role as static. -->
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <div class="sidebar-resizer" role="separator" tabindex="0" aria-label="Resize collection sidebar" aria-orientation="vertical" aria-controls="collection-sidebar" aria-valuemin={SIDEBAR_MIN_WIDTH} aria-valuemax={sidebarMaxWidth(viewportWidth)} aria-valuenow={visibleSidebarWidth} aria-valuetext={`${visibleSidebarWidth} pixels`} title="Drag to resize · Double-click to reset" onpointerdown={startSidebarResize} onpointermove={resizeSidebar} onpointerup={finishSidebarResize} onpointercancel={finishSidebarResize} onlostpointercapture={finishSidebarResize} onkeydown={sidebarResizeKey} ondblclick={resetSidebarWidth}></div>
    </aside>
    <main class:request-workbench={(!home || !!activeToolId) && !manageWorkspacesOpen}>
      {#if manageWorkspacesOpen && WorkspaceManager}
        <WorkspaceManager {workspace} {error} disabled={busy || loading} onback={closeWorkspaceManager} onrename={(id) => beginWorkspaceAction('rename', id)} ondelete={(id) => beginWorkspaceAction('delete', id)} />
      {/if}
      <div class="request-view" hidden={manageWorkspacesOpen}>
      {#if !home || activeToolId}
        <div class="request-toolbar">
          <RequestTabs tabs={requestTabs} activeId={activeRequestTab} {draft} {toolTabs} {activeToolId}
            disabled={workspaceBusy || chunkLoading} visible={!manageWorkspacesOpen}
            onactivate={activateEditorTab} onclose={closeRequestTab} onnew={(event) => beginCreate('untitled-request', '', event.currentTarget as HTMLElement)}
            onactivatetool={activateToolTab} onclosetool={requestCloseTool} />
          {#if collection && !activeToolId}<div class="request-environment"><DropdownMenu.Root>
            <DropdownMenu.Trigger bind:ref={environmentMenuTrigger} class="workspace-select environment-select"
              aria-label="Environment" aria-describedby={activeEnvironmentProtected ? 'active-environment-protection' : undefined}
              title={activeEnvFile?.name || environment || 'No environment'} disabled={busy || loading}>
              <span class="environment-select-label">
                {#if activeEnvFile}<FileInput size={13} aria-hidden="true" />
                {:else}<span class="environment-color-dot" style:background-color={activeEnvironmentColor} aria-hidden="true"></span>{/if}
                <span class="workspace-name">{activeEnvFile?.name || environment || 'No environment'}</span>
                {#if activeEnvironmentProtected}<Shield size={13} id="active-environment-protection" role="img" aria-label="Protected environment" />{/if}
              </span>
              <ChevronDown size={12} aria-hidden="true" />
            </DropdownMenu.Trigger>
            <DropdownMenu.Content class="tree-menu workspace-selector-menu motion-reduce:animate-none" align="end" sideOffset={6} onCloseAutoFocus={(event) => { if (environmentOpen || addingEnvironment) event.preventDefault(); }}>
              <div class="workspace-options"><DropdownMenu.RadioGroup value={activeEnvFile ? 'dotenv:' + activeEnvFile.id : String((collection?.environments ?? []).indexOf(environment) + 1)} onValueChange={chooseRequestEnvironment}>
                {#each environmentOptions as item (item.value)}
                  <DropdownMenu.RadioItem class="workspace-option" value={item.value} closeOnSelect={true} title={item.label}>
                    {#snippet children()}
                      <span class="environment-select-label">
                        <span class="environment-color-dot" style:background-color={item.value === '0' ? undefined : environmentColor(collection?.environmentColors?.[item.label])} aria-hidden="true"></span>
                        <span class="workspace-option-name">{item.label}</span>
                      </span>
                    {/snippet}
                  </DropdownMenu.RadioItem>
                {/each}
                {#if attachedEnvFiles.length}
                  <DropdownMenu.Label class="workspace-menu-label">.env Files</DropdownMenu.Label>
                  {#each attachedEnvFiles as file (file.id)}
                    <DropdownMenu.RadioItem class="workspace-option" value={'dotenv:' + file.id} title={file.path} closeOnSelect={true}>
                      {#snippet children()}
                        <span class="environment-select-label"><FileInput size={13} aria-hidden="true" /><span class="workspace-option-name">{file.name}</span></span>
                      {/snippet}
                    </DropdownMenu.RadioItem>
                  {/each}
                {/if}
              </DropdownMenu.RadioGroup></div>
              <DropdownMenu.Label class="workspace-menu-label">Environments</DropdownMenu.Label>
              <DropdownMenu.Item class="tree-menu-item" onSelect={() => addManagedEnvFile(environmentMenuTrigger, true)}><FileInput size={14} aria-hidden="true" />Choose .env file…</DropdownMenu.Item>
              <DropdownMenu.Item class="tree-menu-item" disabled={collection.readOnly || !!collection.warning} onSelect={() => manageEnvironment(true)}><Plus size={14} aria-hidden="true" />New environment</DropdownMenu.Item>
              <DropdownMenu.Item class="tree-menu-item" onSelect={() => manageEnvironment()}><Settings2 size={14} aria-hidden="true" />Manage environments</DropdownMenu.Item>
            </DropdownMenu.Content>
          </DropdownMenu.Root></div>{/if}
        </div>
      {/if}
      {#if workbenchOpen}
        <div class="request-layout" hidden={!!activeToolId} class:preview-stacked={previewStacked} bind:clientWidth={requestLayoutWidth}>
        <div class="request-content" bind:clientHeight={responseAreaHeight} class:resizing-response={resizingResponse}>
        <div class="request-inputs">
        <div class="request-heading">
          <Breadcrumb.Root class="request-breadcrumb" aria-label="Request path"><Breadcrumb.List class="flex-nowrap">{#if !untitled && collection}<Breadcrumb.Item><span title={collection.name}>{collection.name}</span></Breadcrumb.Item>{#each requestFolderLabels(selected, collection.folderNames) as folder}<Breadcrumb.Separator /><Breadcrumb.Item><span title={folder}>{folder}</span></Breadcrumb.Item>{/each}{:else}<Breadcrumb.Item><span>Draft</span></Breadcrumb.Item>{/if}<Breadcrumb.Separator /><Breadcrumb.Item aria-current="page">{#if requestNameEdit !== null}<Input class="request-name-input" aria-label="Edit request name" value={requestNameEdit} maxlength={128} oninput={(event) => requestNameEdit = event.currentTarget.value} onblur={finishRequestName} onkeydown={requestNameKey} />{:else}<h1 aria-label={requestName || 'Untitled'}><Button variant="ghost" class="request-name-trigger" title={`${requestName || 'Untitled'} · Double-click to rename`} aria-label="Edit request name" disabled={busy || loading || (!untitled && collection?.readOnly)} ondblclick={editRequestName} onkeydown={(event) => { if (event.key === 'Enter' || event.key === 'F2') { event.preventDefault(); void editRequestName(); } }}>{requestName || 'Untitled'}</Button></h1>{/if}</Breadcrumb.Item></Breadcrumb.List></Breadcrumb.Root>
          <div class="save-actions">{#if notice && !environmentSaved}<span class="request-save-notice" class:sr-only={iconNotice} role="status" title={notice}>{notice}</span>{/if}{#if !untitled && collection?.readOnly}<span class="request-readonly">Read-only</span>{/if}<Button variant="ghost" size="sm" class="text-[12px] font-normal" title="Save request (⌘ / Ctrl + S)" disabled={busy || loading || !!urlEditIssue || !!requestOptionsIssue || !!activeExternalChange || !draft || (!untitled && ((!isEdited && !requestNameChanged) || collection?.readOnly))} onclick={saveRequest}>{#if requestSaved}<Check class="action-confirmation" aria-hidden="true" />{:else}<Save aria-hidden="true" />{/if}Save</Button>{#if isEdited || requestNameChanged || requestReloaded}<Button variant="ghost" size="icon-sm" class="size-[28px]" aria-label="Discard changes" title="Discard changes" disabled={busy || loading || requestReloaded} onclick={discard}>{#if requestReloaded}<Check class="action-confirmation" aria-hidden="true" />{:else}<RotateCcw aria-hidden="true" />{/if}</Button>{/if}</div>
        </div>
        {#if activeExternalChange}<div class="error external-change" role="alert"><span>{activeExternalChange}</span><div class="save-actions"><Button variant="outline" size="sm" onclick={discard} disabled={busy || loading}>Reload from disk</Button><Button variant="outline" size="sm" onclick={saveExternalCopy} disabled={busy || loading || !!urlEditIssue}>Save copy</Button></div></div>{/if}
        <form class="request-bar" oninvalidcapture={(event) => reportInvalidField(event, (message) => error = message)} onsubmit={(e) => { e.preventDefault(); void send(); }}>
          {#key rejectedRequestEdit}
          <div class="request-target">
          <Select.Root type="single" value={method} items={methodOptions} allowDeselect={false} disabled={busy || loading} onValueChange={(value) => change(['http', 'method'], value)}><Select.Trigger class="request-method-select" aria-label="HTTP method" data-method={method.toUpperCase()}><Select.Value class="http-method" data-method={method.toUpperCase()} /></Select.Trigger><Select.Content align="start">{#each methodOptions as option}<Select.Item value={option.value} label={option.label}><span class="http-method" data-method={option.value.toUpperCase()}>{option.label}</span></Select.Item>{/each}</Select.Content></Select.Root>
          <UrlInput value={displayedUrl} {variables} onvariableedit={editVariable} disabled={busy || loading} onchange={changeRequestUrl} onblur={() => { if (!urlEditIssue) urlTyping = null; }} />
          {#if hasSensitiveParams}
            <Button type="button" variant="ghost" size="icon-sm" class="mr-1 size-7 shrink-0 text-muted-foreground"
              aria-label="View sensitive parameters" title="Sensitive parameters · View in Params" onclick={() => requestSection = 'Params'}>
              <LockKeyhole aria-hidden="true" />
            </Button>
          {/if}
          </div>
          {/key}
          {#if busy}
            <Button type="button" variant="secondary" size="lg" onclick={cancel}><LoaderCircle class="animate-spin" aria-hidden="true" />Cancel</Button>
          {:else}
            <div class="request-send-actions">
              <Button type="submit" size="lg" class={updatingWorkspace && !chunkLoading && !activeExternalChange ? 'request-send-updating' : undefined}
                disabled={loading || chunkLoading || !!urlEditIssue || !!requestOptionsIssue || !!activeExternalChange}><Send aria-hidden="true" />Send</Button>
              <DropdownMenu.Root>
                <DropdownMenu.Trigger type="button" bind:ref={sendMenuTrigger} class={buttonVariants({ size: 'lg', class: 'request-send-menu' })}
                  aria-label="Send options" title="Send options" disabled={!draft || workspaceBusy || !!urlEditIssue || !!activeExternalChange}>
                  <ChevronDown class="size-3" aria-hidden="true" />
                </DropdownMenu.Trigger>
                <DropdownMenu.Content class="tree-menu request-send-options motion-reduce:animate-none" align="end" sideOffset={6}>
                  <DropdownMenu.Item class="tree-menu-item" onSelect={() => resolutionOpen = !resolutionOpen}>{requestPreviewTitle}</DropdownMenu.Item>
                </DropdownMenu.Content>
              </DropdownMenu.Root>
            </div>
          {/if}
        </form>
        {#if urlEditIssue}<div class="error external-change" role="alert"><span>{urlEditIssue}</span><Button variant="outline" size="sm" onclick={restoreUrlInput}>Restore URL</Button></div>{/if}
        {#if error}<div class="error" role="alert">{error}</div>{/if}
        {#if draft?.diagnostics.length}<div class="error">{draft.diagnostics.join('\n')} · Incompatible fields are retained; execution may be blocked.</div>{/if}
        {#if requestOptionsIssue && error !== requestOptionsIssue}<p class="error" role="alert">{requestOptionsIssue}</p>{/if}
        {#key rejectedRequestEdit}
        {#if draft}<RequestEditor value={draft.value} requestId={activeRequestTab} bind:tab={requestSection} {bodyEditorReset} disabled={workspaceBusy && !updatingWorkspace} inert={updatingWorkspace} onedit={change}
          {variables} {variableIssue} variablesLoading={!variableIssue && loadedContext !== variableContextKey} providedSecrets={providedRequestSecrets}
          sourceRoot={collection?.root ?? null} requestPath={selected} {draftLocation}
          sourceVersion={variableContextVersion} visible={!activeToolId} invalidOptions={invalidRequestOptions}
          onvariableedit={editVariable} />{/if}
        {/key}
        {#if response?.historyWarning}<div class="error">HTTP completed; history could not be saved: {response.historyWarning}</div>{/if}
        </div>
        {#snippet responseHistory()}
          <Button variant="ghost" size="xs" class="text-muted-foreground" disabled={workspaceBusy || chunkLoading} onclick={openHistory}>
            <History aria-hidden="true" />History
          </Button>
        {/snippet}
        {#if response && !(import.meta.env.VITE_NATIVE_VALIDATION === '1' && validationHideResponseView)}
          <div id="response-pane" class="response-pane" style:height={`${visibleResponseHeight}px`}>
            <Separator class="response-resizer" decorative={false} orientation="horizontal" tabindex={0} aria-label="Resize response panel" aria-orientation="horizontal" aria-controls="response-pane" aria-valuemin={responseMinHeight(responseAreaHeight)} aria-valuemax={responseMaxHeight(responseAreaHeight)} aria-valuenow={visibleResponseHeight} aria-valuetext={`${visibleResponseHeight} pixels`} title="Drag to resize · Double-click to reset" onpointerdown={startResponseResize} onpointermove={resizeResponse} onpointerup={finishResponseResize} onpointercancel={finishResponseResize} onlostpointercapture={finishResponseResize} onkeydown={responseResizeKey} ondblclick={resetResponseHeight} />
            {#key response.id}
              {#await import('$lib/features/responses/ResponsePanel.svelte')}
                <p class="response-body-note" role="status">Loading response view…</p>
              {:then panel}
                <panel.default {response} {body} {offset} {chunkLoading} onloadMore={loadMore} headingAction={responseHistory} showTests={requestSection === 'Tests'} />
              {:catch}
                <section class="response-panel" aria-label="Response">
                  <div class="response-heading"><div class="response-heading-actions"><h2>Response</h2>{@render responseHistory()}</div><div class="response-stats"><span class="status" class:bad={response.status >= 400}>{response.status}</span><span>{response.elapsedMs} ms</span><span>{size(response.bodyBytes)}</span></div></div>
                  <div class="response-content response-body-content response-fallback">
                    <p class="response-body-note" role="alert">The response view could not be loaded. Showing the original body and headers.</p>
                    <ResponseText text={body || (response.bodyBytes === 0 ? '(empty body)' : 'Loading body…')} />
                    {#if offset < response.bodyBytes}<Button variant="outline" size="sm" onclick={loadMore} disabled={chunkLoading}>{chunkLoading ? 'Loading…' : 'Load next 64 KB'}</Button>{/if}
                    <pre aria-label="Response headers">{response.headers.map(header => `${header.name}: ${header.value}`).join('\n') || 'No response headers.'}</pre>
                  </div>
                </section>
              {/await}
            {/key}
          </div>
        {:else if draft && !response}
          <section class="response-empty" aria-label="Response">
            <div class="response-heading"><div class="response-heading-actions"><h2>Response</h2>{@render responseHistory()}</div></div>
          </section>
        {/if}
        </div>
        {#if resolutionOpen && draft}
          {#await import('$lib/features/environments/RequestResolution.svelte')}
            <span class="sr-only" role="status">Loading request preview…</span>
          {:then { default: RequestResolution }}
            <RequestResolution heading={requestPreviewTitle} active={environment} activeFile={activeEnvFile?.name} environments={collection?.environments ?? []}
              requestKey={JSON.stringify([collection?.root, selected, activeRequestTab, dotenvId])} contextVersion={variableContextVersion} input={requestInput}
              availableWidth={requestLayoutWidth} stacked={previewStacked} suspended={loading || gitOperating || !!activeToolId || manageWorkspacesOpen}
              issue={urlEditIssue || activeExternalChange} onclose={closeRequestResolution}
              bind:compare={previewPreferences.compare} bind:preferWide={previewPreferences.preferWide} bind:preferredWidth={previewPreferences.preferredWidth} />
          {:catch e}
            <aside class="request-preview-fallback" aria-label={requestPreviewTitle}>
              <p class="error" role="alert">{String(e)}</p>
              <Button size="sm" variant="ghost" onclick={closeRequestResolution}>Close request preview</Button>
            </aside>
          {/await}
        {/if}
        </div>
      {:else if !activeToolId}
        <div class="welcome">
          <span class="eyebrow">{welcomeCollection ? welcomeCollection.name : 'API DEVELOPMENT, LOCALLY'}</span>
          <h1>{#if welcomeCollection}Your collection is ready.{:else if workspace?.collections.length}Choose a collection.{:else}A small client.<br />Your whole workflow.{/if}</h1>
          <p>{#if welcomeCollection}Create your first request to get started.{:else if workspace?.collections.length}Select a collection in the sidebar or open another folder.{:else}Create a collection or open one from your repository.{/if}</p>
          <div>
            {#if !welcomeCollection}
              <Button size="lg" onclick={() => beginCreate('collection')} disabled={loading}><FolderPlus aria-hidden="true" />New collection</Button>
              <Button variant="outline" size="lg" onclick={() => open()} disabled={loading}><FolderOpen aria-hidden="true" />Open collection</Button>
              <Button variant="ghost" size="lg" onclick={() => open(true)} disabled={loading}>Try example</Button>
            {/if}
            <Button variant={welcomeCollection ? 'default' : 'outline'} size="lg"
              onclick={(event) => beginCreate(welcomeCollection && !welcomeCollection.readOnly && !welcomeCollection.bundled ? 'request' : 'untitled-request', '', event.currentTarget)}
              disabled={workspaceBusy || chunkLoading}><Plus aria-hidden="true" />New request</Button>
          </div>
          {#if error}<div class="error" role="alert">{error}</div>{/if}
        </div>
      {/if}
      {#if GitChanges}
        {#each gitTabs as tab (tab.id)}
          <GitChanges id={tab.id} collection={tab.collection} filesVersion={tab.filesVersion}
            hasDraft={(paths) => gitDraftFiles.some(gitDraftMatcher(tab.collection.root, paths))} hidden={tab.id !== activeToolId}
            {gitDraftFiles} oncheckout={(repo, reloadCollections) => gitCheckoutChanged(repo, tab, reloadCollections)}
            blocked={busy || loading || chunkLoading || defaultsTabs.some(item => item.pending) || (gitOperating && !tab.operating)}
            onindexchange={(repo) => invalidateGitIndex(gitTabs, repo, tab.id)}
            bind:repoRoot={tab.repoRoot} bind:operating={tab.operating} bind:this={tab.panel} />
        {/each}
      {/if}
      {#if activeToolId && error}<div class="workspace-tool-alert error" role="alert">{error}</div>{/if}
      {#if environmentTab && EnvironmentManager && collection}
        <section id="environments" class="workspace-tool-panel" aria-labelledby="environments-tab" hidden={!environmentOpen}>
          <EnvironmentManager {collection} editingEnvironment={managedEnvironment} requestEnvironment={environment} draft={envDraft} error={environmentError}
            active={environmentOpen} saved={environmentSaved} exported={notice === 'Environment exported.'} disabled={workspaceBusy || chunkLoading}
            editableSecrets={managedSecretNames} providedSecrets={Object.keys(secretsByEnvironment.get(managedEnvironment) ?? {})}
            onsecretedit={(name, value) => { if (managedSecretNames.includes(name)) setEnvironmentSecret(managedEnvironment, name, value); }}
            protectedEnvironment={environmentProtected(managedEnvironment, collection)}
            onprotect={(enabled) => { if (collection) { environmentError = ''; setEnvironmentProtection(collection.root, managedEnvironment, enabled); } }}
            onduplicate={(name) => startEnvironmentAction(name, 'duplicate')} ondelete={(name) => startEnvironmentAction(name, 'delete')}
            onexport={exportEnvironment} onimport={importManagedEnvironment}
            {attachedEnvFiles} {selectedEnvFile} activeDotenvId={dotenvId} canActivateRequest={!!draft} onactivate={chooseEnvironment} onusefile={activateDotenv}
            onselectfile={(file) => { selectedEnvFile = file; environmentError = ''; }}
            onaddfile={addManagedEnvFile} onimportfile={beginEnvFileImport}
            onselect={selectManagedEnvironment} oncreate={() => { void manageEnvironment(true); }} onsave={() => { void saveEnvironment(); }}
            ondiscard={() => { void discardEnvironment(); }} onedit={(path, value, ...related) => {
              if (!envDraft) return;
              const issue = editDraft(envDraft, path, value, ...related);
              if (issue || environmentError === editLimitIssue) environmentError = issue ?? '';
              notice = '';
              return issue;
            }} />
        </section>
      {/if}
      {#if DefaultsEditor && collection}
        {#each defaultsTabs as tab (tab.id)}
          <section id={tab.id} class="workspace-tool-panel" aria-labelledby={tab.id + '-tab'} hidden={activeToolId !== tab.id}>
            <DefaultsEditor bind:this={tab.editor} bind:pending={tab.pending} bind:dirty={tab.dirty}
              id={tab.id} {collection} folder={tab.folder} disabled={busy || loading || gitOperating || chunkLoading}
              onenvironments={() => { void manageEnvironment(); }}
              onsaved={async () => {
                await refreshDescendantDefaults(tab.folder, defaultsTabs);
                variableContextVersion++;
              }} />
          </section>
        {/each}
      {/if}
      {#if historyOpen}
        <section id="history" class="workspace-tool-panel" aria-labelledby="history-tab" hidden={activeToolId !== 'history'}>
          <header class="workspace-tool-heading">
            <h2 tabindex="-1"><History size={14} aria-hidden="true" />History</h2>
            {#if history.retention}<span>Up to {history.retention.limit.toLocaleString('en')} executions</span>{/if}
            <Button variant="outline" size="sm" onclick={() => clearingHistory = true} disabled={workspaceBusy || !history.entries.length}>Clear history</Button>
          </header>
          <div class="workspace-tool-content">
            {#if history.warning}<div class="error" role="alert">{history.warning}</div>{/if}
            {#if history.entries.length}
              <table class="history-table" aria-label="Execution history">
                <thead><tr><th>Request</th><th>Method</th><th>Result</th><th>Duration</th><th>Size</th></tr></thead>
                <tbody>
                  {#each history.entries as entry}
                    {@const owner = entry.collectionKey ? historyCollections.get(entry.collectionKey) : undefined}
                    {@const requestFile = owner ? `${owner.name} / ${entry.requestPath}` : entry.requestPath}
                    {@const label = entry.requestUrl ?? requestFile}
                    {@const available = owner?.requests.includes(entry.requestPath)}
                    <tr>
                      <td>
                        {#if owner && available}
                          <Button variant="link" class="history-request focus-visible:ring-2 focus-visible:ring-ring" disabled={workspaceBusy || chunkLoading}
                            title={`Open ${requestFile} in the editor`}
                            onclick={() => openHistoryRequest(owner.root, entry.requestPath)}>{label}</Button>
                        {:else}
                          <span class="history-request">{label}</span>
                        {/if}
                        <div class="history-entry-date">
                          {formatHistoryDate(entry.timestamp)}{#if entry.collectionKey && !available} · Request unavailable{/if}
                        </div>
                      </td>
                      <td><span class="http-method" data-method={entry.method.toUpperCase()}>{entry.method}</span></td>
                      <td>{entry.status ?? entry.outcome}</td>
                      <td>{entry.elapsedMs} ms</td>
                      <td>{size(entry.bodyBytes)}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            {:else}<p>No executions recorded yet.</p>{/if}
          </div>
        </section>
      {/if}
      </div>
    </main>
  </div>
  <footer>
    <span><span class="footer-dot"></span>Local-first · OpenCollection 1.0.0</span>
    <div class="footer-actions">
      <DropdownMenu.Root>
        <DropdownMenu.Trigger class="appearance-trigger" aria-label="Appearance" title="Appearance">
          <Palette size={14} aria-hidden="true" />
        </DropdownMenu.Trigger>
        <DropdownMenu.Content side="top" align="end" class="w-[168px] motion-reduce:animate-none" aria-label="Appearance">
          <DropdownMenu.Label id="appearance-mode">Mode</DropdownMenu.Label>
          <DropdownMenu.RadioGroup aria-labelledby="appearance-mode" value={appearance.mode}
            onValueChange={(value) => {
              const option = modeOptions.find((item) => item.value === value);
              if (option) appearance.mode = option.value;
            }}>
            {#each modeOptions as option (option.value)}
              <DropdownMenu.RadioItem value={option.value} textValue={option.label} class="text-xs">
                <option.icon aria-hidden="true" />{option.label}
              </DropdownMenu.RadioItem>
            {/each}
          </DropdownMenu.RadioGroup>
          <DropdownMenu.Separator />
          <DropdownMenu.Label id="appearance-theme">Theme</DropdownMenu.Label>
          <DropdownMenu.RadioGroup aria-labelledby="appearance-theme" value={appearance.palette}
            onValueChange={(value) => {
              const option = paletteOptions.find((item) => item.value === value);
              if (option) appearance.palette = option.value;
            }}>
            {#each paletteOptions as option (option.value)}
              <DropdownMenu.RadioItem value={option.value} textValue={option.label} class="text-xs">
                <span class="palette-swatch" data-swatch={option.value} aria-hidden="true"></span>{option.label}
              </DropdownMenu.RadioItem>
            {/each}
          </DropdownMenu.RadioGroup>
        </DropdownMenu.Content>
      </DropdownMenu.Root>
      <Button variant="ghost" size="xs" class="text-[10px] text-muted-foreground" disabled={workspaceBusy || chunkLoading} onclick={openHistory}><History aria-hidden="true" />History</Button>
      <Settings bind:open={settingsOpen} disabled={workspaceBusy || chunkLoading} onhistory={(view) => history = view} />
      <span aria-label="App version">v{appVersion}</span>
    </div>
  </footer>
</div>

{#if creation}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open && !loading) cancelCreation(); }}>
    <Dialog.Content bind:ref={creationDialog}
      class={['modal shadcn-modal motion-reduce:animate-none', !curlImportOpen && 'creation-modal', !curlImportOpen && requestCreation && 'request-creation-modal']}
      showCloseButton={false} aria-label={curlImportOpen ? 'Import cURL' : titles[creation]}
      onInteractOutside={(event) => event.preventDefault()}
      onEscapeKeydown={(event) => {
        if (loading || curlImportOpen) event.preventDefault();
        if (curlImportOpen) void closeCurlImport();
      }}
      onOpenAutoFocus={(event) => { event.preventDefault(); creationDialog?.querySelector<HTMLElement>('[autofocus]')?.focus(); }}
      onCloseAutoFocus={(event) => { event.preventDefault(); if (manageWorkspacesOpen) restoreWorkspaceManagerFocus(); else void restoreTreeFocus(creationReturnFocus); }}>
    {#if curlImportOpen}
      {#await import('$lib/features/requests/CurlImportForm.svelte')}
        <Dialog.Header heading="Import cURL" onclose={cancelCreation}>
          <Dialog.Description>Loading editor…</Dialog.Description>
        </Dialog.Header>
      {:then importer}
        <importer.default onback={closeCurlImport} onclose={cancelCreation} onaccept={newUntitled} />
      {:catch}
        <Dialog.Header heading="Import cURL" onclose={cancelCreation}>
          <Dialog.Description>The cURL editor could not be loaded.</Dialog.Description>
        </Dialog.Header>
        <Button variant="outline" onclick={closeCurlImport}>Back</Button>
      {/await}
    {:else}
    <Dialog.Header heading={titles[creation]} onclose={cancelCreation} closeDisabled={loading}>
      {#snippet actions()}
        {#if requestCreation}
          <Button variant="outline" size="sm" data-curl-import onclick={() => curlImportOpen = 'request'} disabled={loading}>
            <ClipboardPaste aria-hidden="true" />Import cURL
          </Button>
        {/if}
      {/snippet}
      <Dialog.Description class={creation === 'untitled-request' ? 'sr-only' : undefined}>{creation === 'rename-workspace' ? 'Change the workspace name. Collection folders stay in place.' : creation === 'workspace' ? 'Group local collections in a workspace.' : creation === 'collection' ? 'Create a folder for the collection.' : creation === 'folder' ? `Organize requests in ${collection?.name}.` : creation === 'rename-folder' ? `Rename ${creationSource}. Files and subfolders stay together.` : creation === 'rename' || creation === 'duplicate' ? creationSource : creation === 'save-request' ? 'Choose a name and a location for this temporary request.' : creation === 'untitled-request' ? 'Open an editable request draft.' : `Add a request to ${collection?.name}${creationFolder ? ` / ${creationFolder}` : ''}.`}</Dialog.Description>
    </Dialog.Header>
    <form oninvalidcapture={(event) => reportInvalidField(event, (message) => creationError = message)} onsubmit={(event) => { event.preventDefault(); void create(); }}>
      <label>{creation === 'untitled-request' ? 'Name (optional)' : 'Name'}<Input autofocus aria-label={workspaceCreation ? 'Workspace name' : creation === 'collection' ? 'Collection name' : creation === 'folder' || creation === 'rename-folder' ? 'Folder name' : 'Request name'} value={creationName} oninput={(event) => creationNameChanged(event.currentTarget.value)} placeholder={workspaceCreation ? 'My workspace' : creation === 'collection' ? 'My API' : creation === 'folder' || creation === 'rename-folder' ? 'Users' : creation === 'untitled-request' ? 'Untitled' : 'List users'} pattern={creation === 'rename-folder' ? '(?:[A-Za-z0-9_]|-){1,64}' : undefined} maxlength={creation === 'rename-folder' ? 64 : 128} required={creation !== 'untitled-request'} disabled={loading} /></label>
      {#if !workspaceCreation && creation !== 'rename-folder' && !requestCreation && creation !== 'save-request'}
      <label>{creation === 'collection' || creation === 'folder' ? 'Folder name' : 'File name'}<div class="creation-file"><Input aria-label={creation === 'collection' ? 'Collection folder' : creation === 'folder' ? 'Folder directory' : 'Request file'} bind:value={creationFile} placeholder={creation === 'collection' ? 'my-api' : creation === 'folder' ? 'users' : 'list-users'} pattern={'(?:[A-Za-z0-9_]|-){1,64}'} maxlength={64} required disabled={loading} />{#if creation !== 'collection' && creation !== 'folder'}<span>.{creationSource.endsWith('.yaml') ? 'yaml' : 'yml'}</span>{/if}</div></label>
      {/if}
      {#if creation === 'collection' && creationCollectionBase}
        <p class="break-all text-xs text-muted-foreground">Location: {creationCollectionBase}</p>
      {/if}
      {#if creation === 'save-request'}
        <div class="save-request-destination">
          <div><label for="save-request-collection">Collection</label><Select.Root type="single" value={saveRoot} items={saveCollections.map(item => ({value:item.root,label:item.name}))} allowDeselect={false} disabled={loading} onValueChange={(value) => { saveRoot = value; creationFolder = ''; }}><Select.Trigger id="save-request-collection" class="w-full" aria-label="Save request collection"><Select.Value placeholder="Choose a collection" /></Select.Trigger><Select.Content portalProps={{disabled:true}}>{#each saveCollections as item}<Select.Item value={item.root} label={item.name}>{item.name}</Select.Item>{/each}</Select.Content></Select.Root></div>
          <div><label for="save-request-folder">Folder</label><Select.Root type="single" value={creationFolder || '/'} items={[{value:'/',label:'Collection root'},...(saveCollection?.folders ?? []).map(folder=>({value:folder,label:folder}))]} allowDeselect={false} disabled={loading || !saveCollection} onValueChange={(value) => creationFolder = value === '/' ? '' : value}><Select.Trigger id="save-request-folder" class="w-full" aria-label="Save request folder"><Select.Value /></Select.Trigger><Select.Content portalProps={{disabled:true}}><Select.Item value="/" label="Collection root">Collection root</Select.Item>{#each saveCollection?.folders ?? [] as folder}<Select.Item value={folder} label={folder}>{folder}</Select.Item>{/each}</Select.Content></Select.Root></div>
        </div>
        {#if saveCollection}<p class="save-request-path">{saveCollection.root}{creationFolder ? `/${creationFolder}` : ''}/</p>{:else}<p>Create a writable collection to save this request.</p>{/if}
        <Button variant="link" size="sm" class="px-0 text-[12px] font-normal" disabled={loading} onclick={createSaveCollection}><FolderPlus aria-hidden="true" />New collection</Button>
      {/if}
      {#if creation === 'folder'}<div><label for="destination-folder">Inside</label><Select.Root type="single" value={creationFolder || '/'} items={[{value:'/',label:`${collection?.name} /`},...(collection?.folders ?? []).map(folder=>({value:folder,label:folder}))]} allowDeselect={false} disabled={loading} onValueChange={(value) => creationFolder = value === '/' ? '' : value}><Select.Trigger id="destination-folder" class="w-full" aria-label="Destination folder"><Select.Value /></Select.Trigger><Select.Content portalProps={{disabled:true}}><Select.Item value="/" label={`${collection?.name} /`}>{collection?.name} /</Select.Item>{#each collection?.folders ?? [] as folder}<Select.Item value={folder} label={folder}>{folder}</Select.Item>{/each}</Select.Content></Select.Root></div>{/if}
      {#if requestCreation}<div class="creation-http"><div class="creation-method"><label for="new-request-method">Method</label><Select.Root type="single" bind:value={creationMethod} items={creationMethods} allowDeselect={false} disabled={loading}>
          <Select.Trigger id="new-request-method" class="w-full px-2 text-xs" aria-label="New request method"><Select.Value class="http-method" data-method={creationMethod} /></Select.Trigger>
          <Select.Content align="start" class="compact-select-options p-1 motion-reduce:animate-none" portalProps={{ disabled: true }} collisionBoundary={creationDialog ?? undefined}>{#each creationMethods as verb (verb.value)}<Select.Item value={verb.value} label={verb.label}><span class="http-method text-xs" data-method={verb.value}>{verb.label}</span></Select.Item>{/each}</Select.Content>
        </Select.Root></div><label>URL (optional)<Input aria-label="New request URL" bind:value={creationUrl} placeholder="https://api.example.com/users" maxlength={8192} disabled={loading} /></label></div>{/if}
      {#if creationError}<div class="error" role="alert">{creationError}</div>{/if}
      <div class="creation-actions">
        <Button variant="ghost" onclick={cancelCreation} disabled={loading}>Cancel</Button>
        {#if creation === 'collection' && creationCollectionBase}
          <Button type="button" variant="outline" disabled={loading || !creationName.trim() || !creationFile}
            onclick={(event) => { if (event.currentTarget.closest('form')?.reportValidity()) void create(true); }}>Choose another folder…</Button>
        {/if}
        <Button type="submit" disabled={loading || (creation === 'collection' && creationCollectionBase === undefined) || (creation !== 'untitled-request' && !creationName.trim()) || (creation === 'save-request' && !saveCollection) || (!workspaceCreation && creation !== 'rename-folder' && !requestCreation && creation !== 'save-request' && !creationFile)}>{#if loading}<LoaderCircle class="animate-spin" aria-hidden="true" />{/if}{creation === 'save-request' ? 'Save request' : creation === 'rename-workspace' ? 'Save name' : creation === 'rename-folder' ? 'Rename folder' : creation === 'workspace' ? 'Create workspace' : creation === 'collection' ? (creationCollectionBase ? 'Create collection' : 'Choose location & create') : creation === 'folder' ? 'Create folder' : creation === 'rename' ? 'Rename request' : creation === 'duplicate' ? 'Duplicate request' : creation === 'untitled-request' ? 'Open draft' : 'Create request'}</Button></div>
    </form>
    {/if}
  </Dialog.Content></Dialog.Root>
{/if}

{#if closingTab}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open && !loading) closingRequestTab = null; }}><Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false} aria-label="Save changes before closing?" onInteractOutside={(event) => event.preventDefault()} onEscapeKeydown={(event) => { if (loading) event.preventDefault(); }} onOpenAutoFocus={(event) => { event.preventDefault(); document.querySelector<HTMLElement>('.shadcn-modal [autofocus]')?.focus(); }} onCloseAutoFocus={(event) => { event.preventDefault(); if (manageWorkspacesOpen) restoreWorkspaceManagerFocus(); else void restoreTreeFocus(creationReturnFocus); }}>
    <Dialog.Header heading="Save changes before closing?" onclose={() => closingRequestTab = null} closeDisabled={loading}>
      <Dialog.Description>Save “{closingTab.draft.value.info?.name ?? 'Untitled'}” before closing its tab?{!closingTab.path ? ' Choose a name and location in the next step.' : ' Your changes will be saved to its current file.'}</Dialog.Description>
    </Dialog.Header>
    {#if closeTabError}<div class="error" role="alert">{closeTabError}</div>{/if}
    <div class="creation-actions"><Button autofocus variant="ghost" onclick={() => closingRequestTab = null} disabled={loading}>Cancel</Button><Button variant="outline" onclick={discardClosingTab} disabled={loading}>Close without saving</Button><Button onclick={saveClosingTab} disabled={loading || closingTabReadOnly || !!closingTab?.externalChange}>{#if loading}<LoaderCircle class="animate-spin" aria-hidden="true" />{/if}Save</Button></div>
  </Dialog.Content></Dialog.Root>
{/if}


{#if deletingWorkspace}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open && !loading) deletingWorkspace = null; }}><Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false} aria-label="Delete workspace" onInteractOutside={(event) => event.preventDefault()} onEscapeKeydown={(event) => { if (loading) event.preventDefault(); }} onOpenAutoFocus={(event) => { event.preventDefault(); document.querySelector<HTMLElement>('.shadcn-modal [autofocus]')?.focus(); }} onCloseAutoFocus={(event) => { event.preventDefault(); if (manageWorkspacesOpen) restoreWorkspaceManagerFocus(); else workspaceMenuTrigger?.focus(); }}>
    <Dialog.Header heading="Delete workspace" onclose={() => deletingWorkspace = null} closeDisabled={loading}>
      <Dialog.Description>Remove “{deletingWorkspace.name}” and its collection references from NimblePost? Collection folders and files will remain on your machine.{deletingWorkspace.id === workspace?.activeWorkspaceId ? ' You will return to the default workspace.' : ''}</Dialog.Description>
    </Dialog.Header>
    {#if deletionError}<div class="error" role="alert">{deletionError}</div>{/if}
    <div class="creation-actions"><Button autofocus variant="ghost" onclick={() => deletingWorkspace = null} disabled={loading}>Cancel</Button><Button variant="destructive" onclick={deleteWorkspace} disabled={loading}>{#if loading}<LoaderCircle class="animate-spin" aria-hidden="true" />{:else}<Trash2 aria-hidden="true" />{/if}Delete workspace</Button></div>
  </Dialog.Content></Dialog.Root>
{/if}

{#if deletingRequest}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open) cancelRequestDelete(); }}><Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false} aria-label="Delete request" onInteractOutside={(event) => event.preventDefault()} onEscapeKeydown={(event) => { if (loading) event.preventDefault(); }} onOpenAutoFocus={(event) => { event.preventDefault(); document.querySelector<HTMLElement>('.shadcn-modal [autofocus]')?.focus(); }} onCloseAutoFocus={async (event) => { event.preventDefault(); await tick(); if (!await restoreTreeFocus(creationReturnFocus)) (document.querySelector<HTMLElement>('.file.active') ?? collectionActionsTrigger)?.focus(); }}>
    <Dialog.Header heading="Delete request" onclose={cancelRequestDelete} closeDisabled={loading}>
      <Dialog.Description>Delete “{deletingRequest.name}” from {collection?.name}{deletingRequest.path.includes('/') ? ` / ${deletingRequest.path.split('/').slice(0, -1).join('/')}` : ''}? The file {deletingRequest.path} will be permanently deleted.{deletingRequestEdited ? ' Its unsaved changes will also be discarded.' : ''}</Dialog.Description>
    </Dialog.Header>
    {#if deletionError}<div class="error" role="alert">{deletionError}</div>{/if}
    <div class="creation-actions"><Button autofocus variant="ghost" onclick={cancelRequestDelete} disabled={loading}>Cancel</Button><Button variant="destructive" onclick={deleteRequest} disabled={loading}>{#if loading}<LoaderCircle class="animate-spin" aria-hidden="true" />{:else}<Trash2 aria-hidden="true" />{/if}Delete request</Button></div>
  </Dialog.Content></Dialog.Root>
{/if}

{#if addingEnvironment}
  {@const action = envFileImport ? 'Import environment' : copyEnvironmentRevision ? 'Duplicate environment' : 'Create environment'}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open) closeEnvironmentCreation(); }}>
    <Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false}
      onInteractOutside={(event) => event.preventDefault()} onOpenAutoFocus={(event) => {
        event.preventDefault();
        const input = document.querySelector<HTMLInputElement>('.shadcn-modal input[aria-label="New environment name"]');
        input?.focus(); input?.select();
      }} onCloseAutoFocus={(event) => {
        event.preventDefault();
        (environmentOpen ? document.querySelector<HTMLElement>('#create-managed-environment') : environmentMenuTrigger)?.focus();
      }}>
      <Dialog.Header heading={copyEnvironmentRevision || envFileImport ? action : 'New environment'} onclose={closeEnvironmentCreation} closeDisabled={loading}>
        {#if envFileImport}<Dialog.Description>Import the keys from {envFileImport.name} as secret declarations.</Dialog.Description>{/if}
      </Dialog.Header>
      <form onsubmit={(event) => { event.preventDefault(); void createEnvironment(); }}>
        <label>Name<Input aria-label="New environment name" bind:value={newEnvironment} placeholder="Staging" maxlength={128} required disabled={loading || collection?.readOnly} /></label>
        {#if error}<div class="error" role="alert">{error}</div>{/if}
        <div class="creation-actions"><Button variant="ghost" onclick={closeEnvironmentCreation} disabled={loading}>Cancel</Button><Button type="submit" disabled={loading || !newEnvironment.trim() || collection?.readOnly}>{#if loading}<LoaderCircle class="animate-spin" aria-hidden="true" />{/if}{action}</Button></div>
      </form>
    </Dialog.Content>
  </Dialog.Root>
{/if}

{#if deletingEnvironment}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open && !loading) deletingEnvironment = false; }}>
    <Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false} onInteractOutside={(event) => event.preventDefault()}>
      <Dialog.Header heading="Delete environment" onclose={() => { if (!loading) deletingEnvironment = false; }} closeDisabled={loading} />
      <p>Delete <strong>{managedEnvironment}</strong> and its variables?
        {#if collection && requestTabs.some(tab => tab.root === collection?.root && tab.environment === managedEnvironment)}
          Requests using it will switch to No environment.
        {/if}
      </p>
      {#if environmentError}<div class="error" role="alert">{environmentError}</div>{/if}
      <div class="creation-actions"><Button variant="ghost" onclick={() => deletingEnvironment = false} disabled={loading}>Cancel</Button><Button variant="destructive" onclick={deleteManagedEnvironment} disabled={loading}>Delete environment</Button></div>
    </Dialog.Content>
  </Dialog.Root>
{/if}

{#if protectedSend}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open) protectedSend = null; }}>
    <Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false}>
      <Dialog.Header heading="Confirm protected destination" onclose={() => protectedSend = null} />
      <p><strong>{protectedSend.input.environment}</strong> will send this request to <code>{protectedSend.input.approvedOrigin}</code>.</p>
      <div class="creation-actions"><Button variant="ghost" onclick={() => protectedSend = null}>Cancel</Button><Button onclick={confirmProtectedSend}>Send request</Button></div>
    </Dialog.Content>
  </Dialog.Root>
{/if}

{#if closingTool || clearingHistory}
  {@const title = closingTool ? 'Save changes before closing?' : 'Clear history?'}
  {@const dismiss = () => { if (!workspaceBusy) { closingTool = null; clearingHistory = false; } }}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open) dismiss(); }}>
    <Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false}
      aria-label={title} onInteractOutside={(event) => event.preventDefault()}
      onEscapeKeydown={(event) => { if (workspaceBusy) event.preventDefault(); }}
      onOpenAutoFocus={(event) => { event.preventDefault(); document.querySelector<HTMLButtonElement>('#tool-dialog-cancel')?.focus(); }}
      onCloseAutoFocus={(event) => { event.preventDefault(); void focusWorkspaceTab(); }}>
      <Dialog.Header heading={title} onclose={dismiss} closeDisabled={workspaceBusy}>
        <Dialog.Description>{closingTool ? `Save changes to ${closingTool.title} before closing the tab?` : 'This removes all retained execution records.'}</Dialog.Description>
      </Dialog.Header>
      <div class="creation-actions">
        <Button id="tool-dialog-cancel" variant="ghost" onclick={dismiss} disabled={workspaceBusy}>Cancel</Button>
        {#if closingTool}
          {@const id = closingTool.id}
          <Button variant="outline" onclick={() => closeTool(id)} disabled={workspaceBusy}>Close without saving</Button>
          <Button onclick={saveAndCloseTool} disabled={workspaceBusy || collection?.readOnly || !!collection?.warning}>Save</Button>
        {:else}
          {#if history.warning}<div class="error" role="alert">{history.warning}</div>{/if}
          <Button variant="destructive" onclick={clearHistory} disabled={workspaceBusy}>Clear history</Button>
        {/if}
      </div>
    </Dialog.Content>
  </Dialog.Root>
{/if}

{#if collectionImportFormat}<CollectionImport format={collectionImportFormat} onclose={closeCollectionImport} onimport={useCollectionImport} />{/if}

{#if runnerTarget && RunCollection}
  <RunCollection target={runnerTarget}
    getSecrets={(name) => runnerTarget?.owner.root === collection?.root ? { ...(secretsByEnvironment.get(name) ?? {}) } : {}}
    isProtected={(name) => !!runnerTarget && environmentProtected(name, runnerTarget.owner)}
    getApprovedOrigins={(name) => runnerTarget ? getApprovedRunOrigins(runnerTarget.owner.root, name) : []}
    approveOrigins={(name, origins) => { if (runnerTarget) approveRunOrigins(runnerTarget.owner.root, name, origins); }}
    onrunningchange={(value) => { runnerRunning = value; }}
    onclose={closeRunCollection} />
{/if}

{#if setup}<AgentSetup client={setup} trigger={workspaceMenuTrigger} onclose={() => { setup = null; }} />{/if}

{#if reviewDraftsOpen}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open && !reviewingAgent) reviewDraftsOpen = false; }}>
    <Dialog.Content class="modal creation-modal shadcn-modal" showCloseButton={false} onCloseAutoFocus={(e) => { e.preventDefault(); workspaceMenuTrigger?.focus(); }}>
      <Dialog.Header closeDisabled={reviewingAgent} heading="Review agent drafts" onclose={() => { reviewDraftsOpen = false; }} />
      <Dialog.Description>Open a proposed request in the editor to review its changes before saving.</Dialog.Description>
      {#each proposals as item (item.id)}
        <div><Button variant="outline" disabled={reviewingAgent} onclick={() => reviewAgentDraft(item)}>{item.name}</Button>
          <Button variant="ghost" disabled={reviewingAgent} aria-label={'Dismiss ' + item.name} onclick={async () => { try { await api.dismissAgentDraft(item.id); agentError = ''; await refreshAgentDrafts(); } catch (e) { agentError = String(e); } }}>Dismiss</Button>
        </div>
      {:else}
        {#if !inboxError}<p>No pending drafts.</p>{/if}
      {/each}
      {#if inboxError}<p role="alert">Could not load agent drafts. {inboxError}</p>{/if}
      {#if agentError}<p role="alert">{agentError}</p>{/if}
    </Dialog.Content>
  </Dialog.Root>
{/if}

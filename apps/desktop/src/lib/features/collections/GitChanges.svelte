<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { isTauri } from '@tauri-apps/api/core';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { Popover, Tooltip } from 'bits-ui';
  import { ArrowDown, ArrowUp, Check, ChevronDown, Cloud, CloudDownload, Ellipsis, FileText, GitBranch, GitCompareArrows, Minus, Pencil, Plus, RefreshCw, Square, Trash2, TriangleAlert } from '@lucide/svelte';
  import { api, nextGitOperationId, type Collection, type GitAction, type GitEntry, type GitLocalBranch, type GitReply, type GitSide, type GitStatus } from '$lib/desktop/api';
  import { Button } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import * as Dialog from '$lib/components/ui/dialog';
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu';
  import { Input } from '$lib/components/ui/input';
  import { Separator } from '$lib/components/ui/separator';
  import { Textarea } from '$lib/components/ui/textarea';
  import GitDiff from './GitDiff.svelte';
  import { indexGitDiff } from './git-diff';
  import { TREE_ROW_HEIGHT } from './tree';

  let { id, collection, filesVersion, hasDraft, gitDraftFiles, oncheckout, onindexchange, hidden, blocked, repoRoot = $bindable(null), operating = $bindable(false) }: {
    id: string;
    collection: Collection;
    filesVersion: number;
    hasDraft: (paths: string[]) => boolean;
    gitDraftFiles: string[];
    oncheckout: (repo: string, reloadCollections: boolean) => void;
    onindexchange: (repo: string) => void;
    repoRoot: string | null;
    hidden: boolean;
    blocked: boolean;
    operating?: boolean;
  } = $props();
  const listId = $props.id();
  const gitTooltip = Tooltip.createTether<string>();

  type Pane = 'filesWidth' | 'filesHeight' | 'commitHeight';
  type PaneSize = { min: number; max: number; value: number };
  type DiffAction = Extract<GitAction, { kind: 'diff' }>;
  type StagingAction = Extract<GitAction, { kind: 'stagePaths' | 'unstage' }>;
  type PushAction = Extract<GitAction, { kind: 'push' }>;
  type DeleteBranchAction = Extract<GitAction, { kind: 'deleteBranch' }>;
  type SyncAction = Extract<GitAction, { kind: 'switchBranch' | 'deleteBranch' | 'fetch' | 'pull' | 'push' }>;
  const resizeHandleSize = 8;
  const commitMinimum = 74;
  let bodyWidth = $state(0);
  let bodyHeight = $state(0);
  let confirmationHeight = $state(0);
  let preferred = $state<Partial<Record<Pane, number>>>({});
  let drag: { pane: Pane; handle: HTMLElement; pointerId: number; start: number; size: number } | null = null;
  let status = $state<GitStatus | null>(null);
  let preview = $state<{ path: string; side: GitSide; result?: Extract<GitReply, { kind: 'diff' }> } | null>(null);
  let pending = $state<{ paths: Set<string>; staged: boolean } | null>(null);
  let message = $state('');
  let error = $state('');
  let notice = $state('');
  let operation = $state<number | null>(null);
  let readingDiff = $state<DiffAction | null>(null);
  let queuedDiff = $state<DiffAction | null>(null);
  let queuedStaging = $state<StagingAction | null>(null);
  let refreshOnFocus = $state(false);
  let refreshing = $state(false);
  let cancelling = $state(false);
  let observedVersion = $state(-1);
  let observedDrafts = $state('');
  const draftKey = $derived(JSON.stringify(gitDraftFiles));
  let confirmation = $state<{ action: GitAction; text: string } | null>(null);
  let pushConfirmation = $state<{ branch: string; action: PushAction } | null>(null);
  let deleteConfirmation = $state<{ base: string; action: DeleteBranchAction } | null>(null);
  let runningSync = $state<SyncAction['kind'] | null>(null);
  let creatingBranch = $state(false);
  let branchName = $state('');
  let branchInput = $state<HTMLInputElement | null>(null);
  let branchTrigger = $state<HTMLButtonElement | null>(null);
  let disposed = false;

  const compact = $derived(bodyWidth > 0 && bodyWidth <= 630);
  const filesPane = $derived(compact ? 'filesHeight' : 'filesWidth');
  const commitDefault = $derived(commitMinimum + (confirmation ? confirmationHeight + 10 : 0));
  const commitSize = $derived(paneSize(bodyHeight, preferred.commitHeight ?? commitDefault,
    commitDefault, compact ? 128 : 104));
  const showCommit = $derived(!!status?.entries.length || !!message.length);
  const reviewHeight = $derived(showCommit ? bodyHeight - commitSize.value - resizeHandleSize : bodyHeight);
  const filesSize = $derived(compact
    ? paneSize(reviewHeight, preferred.filesHeight ?? reviewHeight * .42, 54, 54)
    : paneSize(bodyWidth, preferred.filesWidth ?? Math.max(210, bodyWidth * .30), 160, 240));

  const stale = $derived(!!status && filesVersion !== observedVersion);
  const refreshingMessage = 'Refreshing Git status…';
  const stagingBlock = $derived(stale ? refreshingMessage : status?.mutationBlock?.message ?? null);
  const entries = $derived(status?.entries.slice().sort((a, b) => a.path === b.path ? 0 : a.path < b.path ? -1 : 1) ?? []);
  const selectable = $derived(entries.filter(entry => !entry.blockedReason && !entry.conflict));
  const allBlocked = $derived(stagingBlock ?? (selectable.length ? null : 'There are no eligible changes to stage.'));
  const checkedCount = $derived(selectable.filter(isChecked).length);
  const allChecked = $derived(checkedCount > 0 && checkedCount === selectable.length);
  const staged = $derived(entries.filter(entry => entry.index !== '.' && !entry.conflict));
  const unsupportedStaged = $derived(staged.some(entry => !!entry.blockedReason));
  const current = $derived(status?.entries.find(entry => entry.path === preview?.path));
  const patch = $derived(preview?.result?.text);
  const diff = $derived(patch ? indexGitDiff(patch) : null);
  const available = $derived(!!status && !stale && !blocked && !confirmation);
  const canReview = $derived(available && (operation === null || (!!readingDiff && !cancelling)));
  const canChange = $derived(available && operation === null && !stagingBlock);
  const canToggleStaging = $derived(canChange || (canReview && !!readingDiff && !stagingBlock && !queuedStaging));
  const staging = $derived(pending?.staged ?? (queuedStaging && queuedStaging.kind === 'stagePaths'));
  const eligibleToCommit = $derived(available && !stagingBlock && !status?.commitBlock && status?.outsideStagedCount === 0
    && staged.length > 0 && !unsupportedStaged);
  const hasCommitMessage = $derived(!!message.trim());
  const commitReady = $derived(eligibleToCommit && hasCommitMessage);
  const canCommit = $derived(commitReady && operation === null);
  const gitBusy = $derived(!available || operation !== null);
  const branchBlock = $derived(status?.sync?.worktreeBlock?.message ?? status?.mutationBlock?.message ?? null);
  const draftBlock = $derived(observedDrafts !== draftKey ? 'Checking drafts in this repository…'
    : status?.hasCheckoutDrafts ? 'Save your drafts in this repository before switching branches or pulling.' : null);
  const switchBlock = $derived(branchBlock ?? draftBlock);
  const remoteBlock = $derived(status?.sync?.remoteBlock?.message ?? (status?.sync ? null : 'Refresh Git status to load remotes.'));
  const upstream = $derived(status?.sync?.upstream);
  const upstreamGone = $derived(status?.sync?.branches.find(branch => branch.name === status?.branch)?.upstreamGone ?? false);
  const upstreamBlock = $derived(status?.sync?.upstreamBlock?.message);
  const pullBlock = $derived(switchBlock ?? (entries.length ? 'Commit or move your local changes before pulling.' : null) ?? remoteBlock ?? upstreamBlock
    ?? (upstreamGone ? 'The upstream branch was deleted.' : !upstream ? 'Set an upstream branch before pulling.' : null));
  const pushBlock = $derived(remoteBlock ?? upstreamBlock ?? status?.mutationBlock?.message
    ?? (!status?.branch || !status.headOid ? 'Check out a branch with at least one commit before pushing.' : null));
  const remotes = $derived(status?.sync?.remotes ?? []);
  const pushRemotes = $derived(upstream ? [upstream.remote] : remotes);
  const pushReviewStale = $derived(!!pushConfirmation && (stale || pushConfirmation.action.revision !== status?.syncRevision));
  const deleteReviewStale = $derived(!!deleteConfirmation && (stale || deleteConfirmation.action.revision !== status?.syncRevision));
  const syncProgress = {
    switchBranch: 'Switching branch…', deleteBranch: 'Deleting local branch…', fetch: 'Fetching…', pull: 'Pulling…', push: 'Pushing…',
  } satisfies Record<SyncAction['kind'], string>;
  const warnings = $derived([
    status?.mutationBlock?.message ?? status?.commitBlock?.message,
    status?.outsideStagedCount ? `${status.outsideStagedCount} staged ${status.outsideStagedCount === 1 ? 'file is' : 'files are'} outside this collection. Resolve them in Git before committing here.` : null,
    unsupportedStaged ? 'Some staged files are unsupported here. Review them in Git before committing.' : null,
  ].filter((value): value is string => !!value));
  const branchFormIssue = $derived(stale && creatingBranch ? refreshingMessage : error || branchBlock);
  const feedback = $derived((creatingBranch ? '' : error) || (stale && refreshingMessage)
    || (runningSync && syncProgress[runningSync]) || notice || warnings[0]
    || (!status && operation !== null ? 'Reading Git status…' : ''));
  const feedbackDetail = $derived([feedback, ...warnings.filter(warning => warning !== feedback)].filter(Boolean).join('\n'));

  function showBranchForm() {
    if (gitBusy || branchBlock) return;
    error = '';
    branchName = '';
    creatingBranch = true;
  }

  type SyncInput =
    | { kind: 'switchBranch'; branch: string; create: boolean }
    | { kind: 'fetch'; remote: string; prune?: boolean }
    | { kind: 'push'; remote: string }
    | { kind: 'pull' };

  function synchronize(input: SyncInput) {
    if (!status || gitBusy || pushConfirmation || deleteConfirmation) return;
    const reason = input.kind === 'switchBranch' ? (input.create ? branchBlock : switchBlock)
      : input.kind === 'pull' ? pullBlock : input.kind === 'push' ? pushBlock : remoteBlock;
    if (reason) return;
    const revision = status.syncRevision;
    if (input.kind === 'push') {
      const branch = status.branch;
      if (!branch || !pushRemotes.includes(input.remote)) return;
      pushConfirmation = { branch, action: { ...input, destination: upstream?.branch ?? branch, revision } };
      return;
    }
    void perform({ ...input, revision });
  }

  function confirmPush() {
    if (!pushConfirmation || pushReviewStale || gitBusy || pushBlock) return;
    const action = pushConfirmation.action;
    pushConfirmation = null;
    void perform(action);
  }

  function deleteBranchBlock(branch: GitLocalBranch) {
    return status?.sync?.worktreeBlock?.message ?? status?.mutationBlock?.message
      ?? (branch.checkedOut ? 'Switch away from this branch before deleting it.' : null)
      ?? (!status?.branch ? 'Switch to the branch that contains these commits first.' : null)
      ?? (!branch.merged ? 'Git could not verify that this branch is merged into the active branch.' : null);
  }

  function reviewBranchDeletion(branch: GitLocalBranch) {
    if (!status?.branch || gitBusy || deleteBranchBlock(branch)) return;
    deleteConfirmation = {
      base: status.branch,
      action: { kind: 'deleteBranch', branch: branch.name, oid: branch.oid, revision: status.syncRevision },
    };
  }

  function confirmBranchDeletion() {
    if (!deleteConfirmation || deleteReviewStale || gitBusy) return;
    const action = deleteConfirmation.action;
    deleteConfirmation = null;
    void perform(action);
  }

  function paneSize(available: number, requested: number, minimum: number, reserve: number): PaneSize {
    const space = Math.max(0, available - resizeHandleSize);
    const max = space - Math.min(reserve, Math.floor(space / 2));
    const min = Math.min(minimum, max);
    return { min, max, value: Math.min(max, Math.max(min, Math.round(requested))) };
  }

  function pointerPosition(event: PointerEvent, pane: Pane) {
    return pane === 'filesWidth' ? event.clientX : event.clientY;
  }

  function resizePane(pane: Pane, value: number) {
    const { min, max } = pane === 'commitHeight' ? commitSize : filesSize;
    preferred[pane] = Math.min(max, Math.max(min, Math.round(value)));
  }

  function startResize(event: PointerEvent, pane: Pane, size: PaneSize) {
    if (event.button !== 0 || drag?.handle.hasPointerCapture(drag.pointerId)) return;
    event.preventDefault();
    const handle = event.currentTarget as HTMLElement;
    handle.setPointerCapture(event.pointerId);
    drag = { pane, handle, pointerId: event.pointerId, start: pointerPosition(event, pane), size: size.value };
  }

  function moveResize(event: PointerEvent) {
    if (drag?.pointerId !== event.pointerId) return;
    const { pane, start, size } = drag;
    const position = pointerPosition(event, pane);
    resizePane(pane, size + (pane === 'commitHeight' ? start - position : position - start));
  }

  function finishResize(event: PointerEvent) {
    if (drag?.pointerId === event.pointerId) drag = null;
  }

  function resizeKey(event: KeyboardEvent, pane: Pane, size: PaneSize) {
    const grow = pane === 'filesWidth' ? 'ArrowRight' : pane === 'filesHeight' ? 'ArrowDown' : 'ArrowUp';
    const shrink = pane === 'filesWidth' ? 'ArrowLeft' : pane === 'filesHeight' ? 'ArrowUp' : 'ArrowDown';
    const sizes: Record<string, number> = {
      [grow]: size.value + 16, [shrink]: size.value - 16, Home: size.min, End: size.max,
    };
    if (!(event.key in sizes)) return;
    event.preventDefault();
    resizePane(pane, sizes[event.key]);
  }

  function isChecked(entry: GitEntry) {
    if (pending?.paths.has(entry.path)) return pending.staged;
    return entry.index !== '.' && !entry.conflict;
  }

  const fileStates = {
    untracked: { kind: 'new', label: 'New file · Untracked', icon: null },
    added: { kind: 'new', label: 'New file · Staged', icon: Plus },
    modified: { kind: 'modified', label: 'Modified file', icon: Pencil },
    deleted: { kind: 'deleted', label: 'Deleted file', icon: Minus },
    conflict: { kind: 'conflict', label: 'Conflict', icon: TriangleAlert },
  } as const;

  function fileState(entry: GitEntry) {
    if (entry.conflict) return fileStates.conflict;
    if (entry.worktree === '?') return fileStates.untracked;
    if (entry.index === 'D' || entry.worktree === 'D') return fileStates.deleted;
    if (entry.index === 'A' || entry.worktree === 'A') return fileStates.added;
    return fileStates.modified;
  }

  onMount(() => {
    const focus = () => { refreshOnFocus = true; };
    const focusListener = isTauri()
      ? getCurrentWindow().onFocusChanged(({ payload }) => { if (payload) focus(); }).catch(() => {
        if (!disposed) window.addEventListener('focus', focus);
      })
      : null;
    if (!focusListener) window.addEventListener('focus', focus);
    return () => {
      disposed = true;
      window.removeEventListener('focus', focus);
      void focusListener?.then(unlisten => unlisten?.());
      if (operation !== null) void api.cancelGit(operation).catch(() => {});
    };
  });

  $effect(() => {
    const filesChanged = filesVersion !== observedVersion;
    if ((!refreshOnFocus && !filesChanged && observedDrafts === draftKey) || hidden || operation !== null || blocked || confirmation || pushConfirmation || deleteConfirmation) return;
    const timer = setTimeout(() => {
      refreshOnFocus = false;
      void perform({ kind: 'status' }, { automatic: true });
    }, filesChanged && observedVersion !== -1 ? 120 : 0);
    return () => clearTimeout(timer);
  });

  function updateStatus(next: GitStatus | null, version: number, checkedDrafts: string) {
    if (next) repoRoot = next.repoRoot;
    status = next ? { ...next, sync: next.sync ?? status?.sync ?? null } : null;
    observedVersion = version;
    observedDrafts = checkedDrafts;
  }

  function refreshPreview(next: GitStatus): DiffAction | undefined {
    const review = preview;
    const entry = next.entries.find(item => item.path === review?.path);
    if (!review || !entry || entry.blockedReason || entry.conflict) {
      preview = null;
      return;
    }
    const side = review.side === 'index' && entry.index === '.' ? 'worktree' :
      review.side === 'worktree' && entry.worktree === '.' ? 'index' : review.side;
    preview = { ...review, side };
    return { kind: 'diff', path: entry.path, side, revision: next.revision };
  }

  async function perform(action: GitAction, { keepDiff = false, automatic = false } = {}) {
    if (operation !== null || blocked) return;
    const version = filesVersion;
    const checkedDrafts = draftKey;
    const id = nextGitOperationId();
    operation = id;
    const syncAction = action.kind === 'switchBranch' || action.kind === 'deleteBranch' || action.kind === 'fetch'
      || action.kind === 'pull' || action.kind === 'push' ? action : null;
    const repo = status?.repoRoot;
    const previousHead = status?.headOid;
    runningSync = syncAction?.kind ?? null;
    refreshing = automatic;
    readingDiff = action.kind === 'diff' ? action : null;
    operating = true;
    if (action.kind === 'stagePaths' || action.kind === 'unstage') {
      pending = { paths: new Set(action.paths), staged: action.kind === 'stagePaths' };
    }
    confirmation = null;
    if (!automatic || !creatingBranch) error = '';
    if (action.kind !== 'diff' && !automatic) notice = '';
    if (action.kind === 'diff' && !keepDiff) preview = { path: action.path, side: action.side };
    let reloadDiff: DiffAction | undefined;
    try {
      const result = await api.git(collection.root, id, action, action.kind === 'diff' ? [] : gitDraftFiles);
      if (disposed || (action.kind === 'status' && version !== filesVersion)) return;
      if (result.kind === 'status') {
        updateStatus(result.status, version, checkedDrafts);
        reloadDiff = refreshPreview(result.status);
      }
      if (result.kind === 'diff' && action.kind === 'diff' && version === filesVersion && !queuedDiff) {
        preview = { path: action.path, side: action.side, result };
      }
      if (result.kind === 'mutation') {
        if (repo && result.effect !== 'notApplied') onindexchange(repo);
        const unchanged = result.effect === 'notApplied' && result.status?.revision === status?.revision;
        const keepReview = version === filesVersion && (result.selectionStable || unchanged);
        updateStatus(result.effect === 'unknown' ? null : result.status, version, checkedDrafts);
        const review = preview;
        const reviewed = status?.entries.find(entry => entry.path === review?.path);
        if (!keepReview || result.issue?.code === 'stale-state' || !status || !review?.result || !reviewed || reviewed.blockedReason || reviewed.conflict) {
          preview = null;
        } else {
          const affected = action.kind === 'stagePaths' || action.kind === 'unstage'
            ? action.paths.includes(review.path) : action.kind === 'stage' && action.path === review.path;
          if (affected && result.effect === 'applied') reloadDiff = refreshPreview(status);
        }
        if (result.effect === 'applied') {
          if (result.oid) {
            message = '';
            notice = `Committed ${result.oid.slice(0, 12)} on ${result.branch}.`;
          }
          if (!result.status) notice = (notice ? notice + ' ' : '') + 'Refresh to see the current status.';
        } else {
          error = result.issue?.message ?? 'Could not complete the Git operation.';
          if (result.effect === 'unknown') error += ' The result is uncertain. Refresh before trying again.';
        }
      }
      if (result.kind === 'sync') {
        updateStatus(result.status, version, checkedDrafts);
        if (result.worktreeChanged && repo) {
          oncheckout(repo, !result.status || result.status.headOid !== previousHead);
          reloadDiff = result.status ? refreshPreview(result.status) : undefined;
        }
        if (!result.status) preview = null;
        if (result.issue) error = result.issue.message;
        else if (syncAction) {
          if (syncAction.kind === 'switchBranch') {
            creatingBranch = false;
            const branch = result.status?.branch ?? syncAction.branch;
            notice = syncAction.create ? `Created and switched to ${branch}.` : `Switched to ${branch}.`;
          }
          if (syncAction.kind === 'deleteBranch') notice = `Deleted local branch ${syncAction.branch}.`;
          if (syncAction.kind === 'fetch') notice = syncAction.prune ? `Fetched and pruned ${syncAction.remote}.` : `Fetched ${syncAction.remote}.`;
          if (syncAction.kind === 'pull') notice = result.worktreeChanged ? 'Fast-forward complete.' : 'Already up to date.';
          if (syncAction.kind === 'push') notice = `Pushed to ${syncAction.remote}.`;
        }
      }
    } catch (issue) {
      if (disposed || (version !== filesVersion && (action.kind === 'status' || action.kind === 'diff'))) return;
      const revisionChanged = typeof issue === 'object' && issue && 'code' in issue && issue.code === 'stale-state';
      if (revisionChanged && action.kind === 'switchBranch' && action.create) {
        observedVersion = -1;
        return;
      }
      if (action.kind === 'status' || revisionChanged) {
        updateStatus(null, version, checkedDrafts);
        preview = null;
      }
      if (keepDiff) preview = null;
      error = issue && typeof issue === 'object' && 'message' in issue && typeof issue.message === 'string'
        ? issue.message : 'Git changes could not be loaded. Try again.';
    } finally {
      const next = queuedDiff?.revision === status?.revision ? queuedDiff : reloadDiff;
      queuedDiff = null;
      readingDiff = null;
      operation = null;
      refreshing = false;
      runningSync = null;
      operating = false;
      cancelling = false;
      pending = null;
      if (!disposed && creatingBranch && action.kind === 'switchBranch' && action.create && error) {
        branchInput?.focus();
      }
      if (next && !disposed && !stale) {
        const keepReview = next === reloadDiff;
        void perform(next, { keepDiff: keepReview, automatic: automatic && keepReview });
      } else if (queuedStaging) {
        const selection = queuedStaging;
        queuedStaging = null;
        if (!disposed && canChange && !error && selection.revision === status?.revision) applyStaging(selection);
      }
    }
  }

  export async function cancel() {
    if (operation === null || cancelling) return;
    queuedDiff = null;
    queuedStaging = null;
    cancelling = true;
    try { await api.cancelGit(operation); }
    catch { cancelling = false; error = 'Cancellation could not be requested. Try again.'; }
  }

  function read(entry: GitEntry, side: GitSide) {
    if (!status || !canReview || entry.blockedReason || entry.conflict) return;
    const action: DiffAction = { kind: 'diff', path: entry.path, side, revision: status.revision };
    if (readingDiff) {
      queuedDiff = readingDiff.path === entry.path && readingDiff.side === side ? null : action;
    } else if (preview?.path !== entry.path || preview.side !== side || !preview.result) {
      void perform(action);
    }
  }

  function setStaged(files: GitEntry[], checked: boolean) {
    if (!status || !canToggleStaging) return;
    const paths = files.filter(entry => !entry.blockedReason && !entry.conflict && isChecked(entry) !== checked)
      .map(entry => entry.path);
    if (!paths.length) return;
    const action: StagingAction = { kind: checked ? 'stagePaths' : 'unstage', paths, revision: status.revision };
    if (readingDiff) queuedStaging = action;
    else applyStaging(action);
  }

  function applyStaging(action: StagingAction) {
    if (action.kind === 'stagePaths' && hasDraft(action.paths)) {
      confirmation = { action, text: 'Some files to stage have unsaved drafts. Switch to the editor to save them, or stage the saved versions and keep your drafts.' };
    } else void perform(action);
  }

  function stage(entry: GitEntry) {
    if (!status || !canChange || preview?.path !== entry.path || preview.side !== 'worktree' || !preview.result?.fileRevision) return;
    const action: GitAction = {
      kind: 'stage', path: entry.path, revision: status.revision,
      fileRevision: preview.result.fileRevision, replacePartial: entry.index !== '.',
    };
    const draft = hasDraft([entry.path]);
    const partial = entry.index !== '.';
    if (draft || partial) {
      confirmation = { action, text: [
        draft ? 'This file has an unsaved draft. Switch to the editor to save it, or stage the version on disk and keep your draft.' : '',
        partial ? 'This will replace the staged version with the full version on disk.' : '',
      ].filter(Boolean).join(' ') };
    } else void perform(action);
  }

  function commit() {
    if (!status || !canCommit) return;
    const paths = staged.map(entry => entry.path);
    const action: GitAction = { kind: 'commit', paths, message, revision: status.revision };
    if (hasDraft(paths)) {
      confirmation = { action, text: 'Some staged files have unsaved drafts. Switch to the editor to save them, or commit the versions in the index and keep your drafts.' };
    } else void perform(action);
  }
</script>

{#snippet paneHandle(pane: Pane, label: string, controls: string, size: PaneSize)}
  <Separator class="git-pane-handle" decorative={false}
    orientation={pane === 'filesWidth' ? 'vertical' : 'horizontal'}
    tabindex={0} aria-label={label} aria-controls={controls}
    aria-valuemin={size.min} aria-valuemax={size.max} aria-valuenow={size.value} aria-valuetext={size.value + ' pixels'}
    title="Drag to resize · Double-click to reset"
    onpointerdown={(event) => startResize(event, pane, size)}
    onpointermove={moveResize}
    onpointerup={finishResize}
    onpointercancel={finishResize}
    onlostpointercapture={finishResize}
    onkeydown={(event) => resizeKey(event, pane, size)}
    ondblclick={() => preferred[pane] = undefined} />
{/snippet}

{#snippet stageCheckbox(id: string, label: string, title: string, reason: string | null,
  checked: () => boolean, toggle: (value: boolean) => void, mixed: () => boolean)}
  <Tooltip.Trigger tether={gitTooltip} payload={reason ?? ''} disabled={!reason}>
    {#snippet child({ props })}
      <Checkbox {...props} disabled={false} class="git-stage-check after:-inset-x-1"
        aria-label={label}
        aria-disabled={reason || !canToggleStaging ? true : undefined}
        data-blocked={reason ? '' : undefined}
        aria-describedby={reason ? id : undefined}
        title={reason ? undefined : title}
        bind:checked={checked, toggle}
        bind:indeterminate={mixed, () => {}}
        readonly={!canToggleStaging || !!reason} />
    {/snippet}
  </Tooltip.Trigger>
  {#if reason}<span {id} hidden>{reason}</span>{/if}
{/snippet}

{#snippet branchMenuAction(label: string, Icon: typeof Plus, reason: string | null, select: () => void, variant: 'default' | 'destructive' = 'default')}
  <!-- A disabled tooltip must never dim or block its menu action. -->
  <Tooltip.Trigger tether={gitTooltip} payload={reason ?? ''} disabled={!reason}>
    {#snippet child({ props: { disabled: _tooltipDisabled, 'data-disabled': _tooltipDataDisabled, ...tooltipProps } })}
      <DropdownMenu.Item {...tooltipProps} {variant} class="aria-disabled:opacity-50 aria-disabled:cursor-not-allowed"
        onSelect={(event) => { if (reason) event.preventDefault(); else select(); }}>
        {#snippet child({ props })}
          <div {...props} aria-disabled={reason ? true : undefined}>
            <Icon size={14} aria-hidden="true" />{label}
          </div>
        {/snippet}
      </DropdownMenu.Item>
    {/snippet}
  </Tooltip.Trigger>
{/snippet}

{#snippet remoteAction(kind: 'fetch' | 'push', destinations: string[], reason: string | null)}
  {@const label = kind === 'fetch' ? 'Fetch' : 'Push'}
  {@const Icon = kind === 'fetch' ? CloudDownload : ArrowUp}
  {#if destinations.length > 1 && !reason}
    <DropdownMenu.Root>
      <DropdownMenu.Trigger id={listId + '-' + kind} class="git-icon-trigger" aria-label={label} title={label} disabled={gitBusy}><Icon size={15} aria-hidden="true" /></DropdownMenu.Trigger>
      <DropdownMenu.Content class="w-[min(240px,80vw)]" align="end"
        onCloseAutoFocus={(event) => { if (kind === 'push' && pushConfirmation) event.preventDefault(); }}>
        <DropdownMenu.Label>{label} {kind === 'fetch' ? 'from' : 'to'}</DropdownMenu.Label>
        {#each destinations as remote (remote)}
          <DropdownMenu.Item onSelect={() => synchronize({ kind, remote })}>{remote}</DropdownMenu.Item>
        {/each}
      </DropdownMenu.Content>
    </DropdownMenu.Root>
  {:else}
    {@const destination = destinations[0]}
    <Button id={listId + '-' + kind} variant="ghost" size="icon-sm" aria-label={label} aria-disabled={!!reason || gitBusy || undefined}
      title={reason ?? (destination ? label + (kind === 'fetch' ? ' from ' : ' to ') + destination : label)}
      onclick={() => destination && synchronize({ kind, remote: destination })}><Icon aria-hidden="true" /></Button>
  {/if}
{/snippet}

<section {id} {hidden} class="git-changes" aria-labelledby={listId + '-title'}
  style:--git-resize-size={resizeHandleSize + 'px'}>
  <Tooltip.Provider delayDuration={350}>
  <header class="git-header">
    <div class="git-title">
      <GitCompareArrows size={14} aria-hidden="true" />
      <div class="git-heading">
        <div class="git-heading-line">
          <h2 id={listId + '-title'} tabindex="-1">Git Changes</h2>
          <span class="git-collection" title={status ? collection.name + '\n' + status.repoRoot : collection.name}>{collection.name}</span>
        </div>
        <div class="git-secondary">
          {#if feedback}
            <span class="git-feedback" class:git-feedback-error={!!error && !creatingBranch} title={feedbackDetail} aria-hidden="true">{feedback}</span>
          {:else if status}
            <code class="git-location" title={status.repoRoot}>{status.repoRoot}</code>
          {/if}
        </div>
        <span class="sr-only" role="status">{error && !creatingBranch ? warnings.join(' ') : feedbackDetail}</span>
        <span class="sr-only" role="alert">{creatingBranch ? '' : error}</span>
      </div>
    </div>
    <div class="git-tools">
      {#if status}
        <span class="git-branch-wrap" title={branchBlock ?? undefined}>
          <DropdownMenu.Root>
            <DropdownMenu.Trigger bind:ref={branchTrigger} class="git-branch" aria-label={'Branch: ' + (status.branch ?? 'Detached HEAD')}
              disabled={gitBusy || creatingBranch || !!status.sync?.worktreeBlock}>
              <GitBranch size={13} aria-hidden="true" /><strong>{status.branch ?? 'Detached HEAD'}</strong><ChevronDown size={12} aria-hidden="true" />
            </DropdownMenu.Trigger>
            <DropdownMenu.Content class="w-[min(265px,80vw)]" align="end" onCloseAutoFocus={(event) => { if (creatingBranch || deleteConfirmation) event.preventDefault(); }}>
              <DropdownMenu.Label>Branches</DropdownMenu.Label>
              {#each status.sync?.branches ?? [] as branch (branch.name)}
                {@const deleteBlock = deleteBranchBlock(branch)}
                {@const unavailable = switchBlock ?? (branch.checkedOut && branch.name !== status.branch ? 'This branch is already checked out in another worktree.' : null)}
                <div class="git-branch-row" role="presentation">
                  <DropdownMenu.Item class="min-w-0 flex-1 data-disabled:pointer-events-auto" disabled={!!unavailable || branch.name === status.branch}
                    title={unavailable ?? branch.name} textValue={branch.name}
                    onSelect={() => synchronize({ kind: 'switchBranch', branch: branch.name, create: false })}>
                    <span class="git-branch-label">
                      <span class="git-menu-name">{branch.name}</span>
                      {#if branch.upstreamGone}<span class="git-branch-note">Upstream deleted{branch.merged ? '' : ' · Needs review'}</span>{/if}
                    </span>
                    {#if branch.name === status.branch}<Check size={13} aria-label="Current branch" />{/if}
                  </DropdownMenu.Item>
                  <DropdownMenu.Sub>
                    <DropdownMenu.SubTrigger class="git-branch-actions [&>svg:last-child]:hidden"
                      aria-label={'Actions for ' + branch.name} title={'Actions for ' + branch.name}>
                      <Ellipsis size={14} aria-hidden="true" />
                    </DropdownMenu.SubTrigger>
                    <DropdownMenu.SubContent class="w-[min(215px,80vw)]">
                      {@render branchMenuAction('Delete branch', Trash2, deleteBlock ?? (gitBusy ? 'Wait for Git to finish.' : null),
                        () => reviewBranchDeletion(branch), 'destructive')}
                    </DropdownMenu.SubContent>
                  </DropdownMenu.Sub>
                </div>
              {/each}
              <DropdownMenu.Separator />
              {@render branchMenuAction('New branch', Plus, branchBlock, showBranchForm)}
              {#if status.sync?.remoteBranches?.length}
                <DropdownMenu.Separator />
                <DropdownMenu.Label>Remote branches</DropdownMenu.Label>
                {#each status.sync.remoteBranches as { remote, branches } (remote)}
                  <DropdownMenu.Group>
                    <DropdownMenu.GroupHeading class="flex items-center gap-1.5" title={remote}>
                      <Cloud size={13} aria-hidden="true" class="shrink-0" /><span class="git-menu-name">{remote}</span>
                    </DropdownMenu.GroupHeading>
                    {#each branches as branch (branch)}
                      <DropdownMenu.Item class="pl-5 text-xs text-muted-foreground" textValue={branch}
                        title={remote + '/' + branch} onSelect={(event) => event.preventDefault()}>
                        {#snippet child({ props })}
                          <div {...props} aria-disabled="true" aria-label={remote + '/' + branch}>
                            <GitBranch aria-hidden="true" /><span class="git-menu-name">{branch}</span>
                          </div>
                        {/snippet}
                      </DropdownMenu.Item>
                    {/each}
                  </DropdownMenu.Group>
                {/each}
              {:else if status.sync?.remoteBranches === null && remotes.length}
                <DropdownMenu.Separator />
                <DropdownMenu.Label>Remote branches unavailable</DropdownMenu.Label>
              {/if}
            </DropdownMenu.Content>
          </DropdownMenu.Root>
        </span>
        {#if upstreamGone}
          <span class="git-tracking" title={status.upstream ?? 'Upstream deleted'}>Upstream deleted</span>
        {:else if upstream}
          {@const tracking = 'Tracks ' + upstream.remote + '/' + upstream.branch}
          <span class="git-tracking" title={tracking + ' · ' + status.ahead + ' ahead · ' + status.behind + ' behind'}
            aria-label={tracking + ', ' + status.ahead + ' commits ahead, ' + status.behind + ' commits behind'}>
            <span><ArrowUp size={11} aria-hidden="true" />{status.ahead}</span><span><ArrowDown size={11} aria-hidden="true" />{status.behind}</span>
          </span>
        {/if}
        <span class="git-fetch-split">
          {@render remoteAction('fetch', remotes, remoteBlock)}
          <DropdownMenu.Root>
            <DropdownMenu.Trigger class="git-icon-trigger git-fetch-options" aria-label="Fetch options"
              title={remoteBlock ?? 'Fetch options'} disabled={gitBusy || !!remoteBlock || !remotes.length}>
              <ChevronDown size={12} aria-hidden="true" />
            </DropdownMenu.Trigger>
            <DropdownMenu.Content class="w-max min-w-0 max-w-[min(210px,80vw)]" align="end">
              {#if remotes.length > 1}<DropdownMenu.Label>Fetch &amp; prune from</DropdownMenu.Label>{/if}
              {#each remotes as remote (remote)}
                <DropdownMenu.Item title={remotes.length > 1 ? remote : undefined}
                  onSelect={() => synchronize({ kind: 'fetch', remote, prune: true })}>
                  <span class="truncate">{remotes.length > 1 ? remote : 'Fetch & prune'}</span>
                </DropdownMenu.Item>
              {/each}
            </DropdownMenu.Content>
          </DropdownMenu.Root>
        </span>
        <Button variant="ghost" size="icon-sm" aria-label="Pull fast-forward only" aria-disabled={!!pullBlock || gitBusy || undefined}
          title={pullBlock ?? 'Pull (fast-forward only)'} onclick={() => synchronize({ kind: 'pull' })}><ArrowDown aria-hidden="true" /></Button>
        {@render remoteAction('push', pushRemotes, pushBlock)}
      {/if}
      {#if operation !== null && !readingDiff && !refreshing}
        <Button variant="ghost" size="icon-sm" aria-label={cancelling ? 'Cancelling Git operation' : 'Cancel Git operation'} title="Cancel Git operation" onclick={cancel} disabled={cancelling}>
          <Square aria-hidden="true" />
        </Button>
      {:else}
        <Button variant="ghost" size="icon-sm" aria-label={refreshing ? 'Refreshing Git status' : 'Refresh Git status'} title="Refresh Git status" onclick={() => perform({ kind: 'status' })} disabled={blocked} aria-disabled={!!readingDiff || refreshing || undefined}>
          <RefreshCw class={refreshing ? 'animate-spin motion-reduce:animate-none' : undefined} aria-hidden="true" />
        </Button>
      {/if}
    </div>
  </header>
  {#if status}
    <div class="git-body" bind:clientWidth={bodyWidth} bind:clientHeight={bodyHeight}>
    <div class="git-workbench" class:compact style:--git-file-size={bodyWidth ? filesSize.value + 'px' : '30%'}>
      <section id={listId + '-files'} class="git-files" aria-labelledby={listId + '-files-title'} style:--git-row-height={TREE_ROW_HEIGHT + 'px'}>
        <div class="git-pane-heading git-files-heading">
          {@render stageCheckbox(listId + '-all-blocked', 'Stage or unstage all eligible changes',
            allChecked ? 'Unstage all eligible changes' : 'Stage all eligible changes', allBlocked,
            () => allChecked, checked => setStaged(selectable, checked), () => !allChecked && checkedCount > 0)}
          <h3 id={listId + '-files-title'}>Changed files</h3>
          {#if status.entries.length}<span class="section-count git-count">{status.entries.length}</span>{/if}
        </div>
        {#if status.entries.length}
          <ul class="git-files-scroll" role="list">
            {#each entries as entry, index (entry.path)}
              {@const change = fileState(entry)}
              {@const stateId = listId + '-state-' + index}
              {@const checked = isChecked(entry)}
              {@const partiallyStaged = checked && entry.index !== '.' && entry.worktree !== '.'}
              {@const operationLabel = checked ? 'Unstage' : 'Stage'}
              {@const blocked = entry.conflict ? 'Resolve this file’s Git conflict before staging it.' : entry.blockedReason ?? stagingBlock}
              {@const reviewed = entry.path === (queuedDiff?.path ?? preview?.path)}
              <li class="git-file-row" class:reviewed>
                {@render stageCheckbox(stateId + '-blocked', operationLabel + ' ' + entry.path, operationLabel + ' file',
                  blocked, () => isChecked(entry), checked => setStaged([entry], checked), () => false)}
                <button type="button" class="git-file-name" title={partiallyStaged ? entry.path + ' · Partially staged' : entry.path}
                  aria-label={'Review ' + entry.path}
                  aria-describedby={stateId}
                  aria-current={reviewed ? 'true' : undefined}
                  disabled={!!entry.blockedReason || entry.conflict}
                  aria-disabled={!canReview || undefined}
                  onclick={() => read(entry, entry.index === '.' ? 'worktree' : 'index')}>
                  <span class="git-file-status" data-kind={change.kind} title={change.label} aria-hidden="true">
                    {#if change.icon}<change.icon size={11} strokeWidth={2.5} />
                    {:else}?{/if}
                  </span>
                  <span class="git-file-path">{entry.path}</span>
                  {#if partiallyStaged}<span class="git-partial-state" aria-hidden="true" title="Partially staged"></span>{/if}
                </button>
                <span id={stateId} hidden>{change.label}{partiallyStaged ? ' · Partially staged' : ''}{entry.blockedReason ? ' · ' + entry.blockedReason : ''}</span>
              </li>
            {/each}
          </ul>
        {:else}<p class="git-pane-message">No changes in this collection.</p>{/if}
      </section>
      {@render paneHandle(filesPane, 'Resize files and diff', listId + '-files', filesSize)}
      <section class="git-preview" aria-label="File diff">
        <div class="git-pane-heading git-diff-heading">
          {#if preview && current}
            <div class="git-diff-name"><FileText size={14} aria-hidden="true" /><h3 title={preview.path}>{preview.path}</h3></div>
            {#if current.index !== '.' && current.worktree !== '.'}
              <div class="git-diff-source" role="group" aria-label="Diff source">
                <button type="button" aria-pressed={preview.side === 'index'} aria-disabled={!canReview}
                  onclick={() => current && read(current, 'index')}>Staged</button>
                <button type="button" aria-pressed={preview.side === 'worktree'} aria-disabled={!canReview}
                  onclick={() => current && read(current, 'worktree')}>Working tree</button>
              </div>
            {:else}<span class="git-side">{preview.side === 'index' ? 'Staged diff' : 'Working tree diff'}</span>{/if}
            {#if readingDiff && !refreshing}
              <Button variant="ghost" size="icon-sm" aria-label={cancelling ? 'Cancelling Git operation' : 'Cancel Git operation'} title="Cancel reading diff" onclick={cancel} disabled={cancelling}>
                <Square aria-hidden="true" />
              </Button>
            {:else if preview.side === 'index'}
              <Button variant="ghost" size="icon-sm" aria-label="Unstage file" title="Unstage file" disabled={!canChange || !preview.result} onclick={() => current && setStaged([current], false)}>
                <Minus aria-hidden="true" />
              </Button>
            {:else}
              <Button variant="ghost" size="icon-sm" aria-label="Stage file" title="Stage file" disabled={!canChange || !preview.result} onclick={() => current && stage(current)}>
                <Plus aria-hidden="true" />
              </Button>
            {/if}
          {:else}<h3>Diff</h3>{/if}
        </div>
        {#if preview && current}
          {#if preview.result?.binary}<p class="git-pane-message">Binary file. Text diff unavailable.</p>
          {:else if diff?.lines.length}<GitDiff {diff} />
          {:else if preview.result}<p class="git-pane-message">No textual changes.</p>
          {:else if operation !== null}<p role="status" class="git-pane-message">Reading diff…</p>{/if}
        {:else if status.entries.length}
          <p class="git-pane-message">Select a changed file to review its diff.</p>
        {/if}
      </section>
    </div>
    {#if showCommit}
      {@render paneHandle('commitHeight', 'Resize commit panel', listId + '-commit', commitSize)}
      <footer id={listId + '-commit'} class="git-footer" style:height={(bodyHeight ? commitSize.value : commitDefault) + 'px'}>
        {#if confirmation}
          <div class="git-confirmation" bind:offsetHeight={confirmationHeight}>
            <p role="alert">{stale ? 'Files changed on disk. Go back to review the changes.' : confirmation.text}</p>
            <div class="save-actions">
              <Button size="sm" onclick={() => confirmation && perform(confirmation.action)} disabled={stale || blocked}>{confirmation.action.kind === 'commit' ? 'Commit staged versions' : 'Stage disk version'}</Button>
              <Button size="sm" variant="outline" onclick={() => confirmation = null}>Go back</Button>
            </div>
          </div>
        {/if}
        <form class="git-commit" onsubmit={(event) => { event.preventDefault(); commit(); }}>
          <label class="sr-only" for={listId + '-commit-message'}>Commit message</label>
          <Textarea id={listId + '-commit-message'} class="git-message" rows={2} placeholder="Commit message" bind:value={message} disabled={(operation !== null && !readingDiff && !refreshing) || !!confirmation} />
          <div class="git-commit-actions">
            <Button type="submit" disabled={!commitReady || (operation !== null && !readingDiff)} aria-disabled={!canCommit || undefined}>{status.branch ? 'Commit to ' + status.branch : 'Commit'}</Button>
            <span role="status">
              {#if staging !== null}{staging ? 'Staging files…' : 'Unstaging files…'}
              {:else if eligibleToCommit && !hasCommitMessage && operation === null}Enter a commit message
              {:else if staged.length}{staged.length} {staged.length === 1 ? 'file staged' : 'files staged'}
              {/if}
            </span>
          </div>
        </form>
      </footer>
    {/if}
    </div>
  {/if}
  <Tooltip.Root tether={gitTooltip} disableCloseOnTriggerClick>
    {#snippet children({ payload })}
      <Tooltip.Content class="git-tooltip" side="right" sideOffset={8} collisionPadding={8} hideWhenDetached>
        {payload}
      </Tooltip.Content>
    {/snippet}
  </Tooltip.Root>
  </Tooltip.Provider>
</section>

<Popover.Root open={creatingBranch && !hidden} onOpenChange={(open) => { if (!open && operation === null) creatingBranch = false; }}>
  <Popover.Portal>
    <Popover.Content customAnchor={branchTrigger} align="end" sideOffset={6} collisionPadding={8}
      class="tree-menu git-branch-popover" role="dialog" aria-labelledby={listId + '-new-branch-title'}
      onOpenAutoFocus={(event) => { event.preventDefault(); branchInput?.focus(); }}
      onCloseAutoFocus={async (event) => {
        event.preventDefault();
        await tick();
        if (!hidden) (branchTrigger?.disabled === false ? branchTrigger : document.getElementById(listId + '-title'))?.focus();
      }}
      onEscapeKeydown={(event) => { if (operation !== null) event.preventDefault(); }}
      onInteractOutside={(event) => { if (operation !== null) event.preventDefault(); }}>
      <form class="git-branch-form" onsubmit={(event) => { event.preventDefault(); if (branchName.trim()) synchronize({ kind: 'switchBranch', branch: branchName.trim(), create: true }); }}>
        <h3 id={listId + '-new-branch-title'}>New branch</h3>
        <Input bind:ref={branchInput} bind:value={branchName} aria-label="New branch name" placeholder="Branch name"
          maxlength={250} readonly={operation !== null && !refreshing} oninput={() => error = ''}
          aria-invalid={!!error || undefined} aria-describedby={branchFormIssue ? listId + '-branch-issue' : undefined} />
        {#if branchFormIssue}<p id={listId + '-branch-issue'} role="alert">{branchFormIssue}</p>{/if}
        <div class="creation-actions">
          <Button size="sm" type="button" variant="ghost" disabled={operation !== null} onclick={() => creatingBranch = false}>Cancel</Button>
          <Button size="sm" type="submit" disabled={gitBusy || !!branchBlock || !branchName.trim()}>Create branch</Button>
        </div>
      </form>
    </Popover.Content>
  </Popover.Portal>
</Popover.Root>

{#if pushConfirmation}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open) pushConfirmation = null; }}>
    <Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false}
      onInteractOutside={(event) => event.preventDefault()}
      onOpenAutoFocus={(event) => { event.preventDefault(); document.getElementById(listId + '-cancel-push')?.focus(); }}
      onCloseAutoFocus={async (event) => {
        event.preventDefault();
        await tick();
        const trigger = document.getElementById(listId + '-push');
        (trigger?.matches(':enabled') ? trigger : document.getElementById(listId + '-title'))?.focus();
      }}>
      <Dialog.Header heading="Push branch" onclose={() => pushConfirmation = null}>
        <Dialog.Description>
          Push <code class="break-all text-foreground">{pushConfirmation.branch}</code> to
          <code class="break-all text-foreground">{pushConfirmation.action.remote}/{pushConfirmation.action.destination}</code>.
        </Dialog.Description>
      </Dialog.Header>
      {#if pushReviewStale}<p class="error" role="alert">Git changed. Close this confirmation and review the destination again.</p>{/if}
      <div class="creation-actions">
        <Button id={listId + '-cancel-push'} variant="ghost" onclick={() => pushConfirmation = null}>Cancel</Button>
        <Button onclick={confirmPush} disabled={pushReviewStale || gitBusy || !!pushBlock}><ArrowUp aria-hidden="true" />Push</Button>
      </div>
    </Dialog.Content>
  </Dialog.Root>
{/if}

{#if deleteConfirmation}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open) deleteConfirmation = null; }}>
    <Dialog.Content class="modal creation-modal shadcn-modal motion-reduce:animate-none" showCloseButton={false}
      onInteractOutside={(event) => event.preventDefault()}
      onOpenAutoFocus={(event) => { event.preventDefault(); document.getElementById(listId + '-cancel-delete-branch')?.focus(); }}
      onCloseAutoFocus={async (event) => {
        event.preventDefault();
        await tick();
        (branchTrigger?.disabled === false ? branchTrigger : document.getElementById(listId + '-title'))?.focus();
      }}>
      <Dialog.Header heading="Delete local branch?" onclose={() => deleteConfirmation = null}>
        <Dialog.Description>
          <code class="break-all text-foreground">{deleteConfirmation.action.branch}</code> is merged into
          <code class="break-all text-foreground">{deleteConfirmation.base}</code>.
        </Dialog.Description>
      </Dialog.Header>
      {#if deleteReviewStale}<p class="error" role="alert">Git changed. Close this confirmation and review the branch again.</p>{/if}
      <div class="creation-actions">
        <Button id={listId + '-cancel-delete-branch'} variant="ghost" onclick={() => deleteConfirmation = null}>Cancel</Button>
        <Button variant="destructive" onclick={confirmBranchDeletion} disabled={deleteReviewStale || gitBusy}>
          <Trash2 aria-hidden="true" />Delete branch
        </Button>
      </div>
    </Dialog.Content>
  </Dialog.Root>
{/if}

<style>
  .git-changes {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
    padding: 0;
  }
  .git-changes[hidden] { display: none; }
  .git-header, .git-title, .git-heading-line, .git-tools, .git-pane-heading, .git-diff-name {
    display: flex;
    align-items: center;
  }
  .git-header {
    justify-content: space-between;
    gap: 12px;
    min-height: 44px;
    padding: 5px 12px;
    border-bottom: 1px solid var(--border);
  }
  .git-title { flex: 1; min-width: 0; gap: 9px; }
  .git-title :global(svg) { flex: none; }
  .git-heading { flex: 1; min-width: 0; }
  .git-heading-line { gap: 8px; }
  .git-title h2 { flex: none; margin: 0; font-size: 13px; font-weight: 500; line-height: 1.4; }
  .git-title h2:focus { outline: none; }
  .git-collection, .git-location, .git-feedback, .git-branch-wrap strong, .git-diff-name h3, .git-file-path, .git-menu-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .git-collection { padding-inline-start: 8px; border-inline-start: 1px solid var(--border); }
  .git-secondary { height: 16px; font-size: 11px; line-height: 16px; }
  .git-location, .git-feedback { display: block; }
  .git-collection, .git-location, .git-feedback, .git-side, .git-commit-actions span {
    color: var(--text-secondary);
  }
  .git-feedback.git-feedback-error { color: var(--danger); }
  .git-collection, .git-side { font-size: 12px; }
  .git-tools { gap: 2px; flex: 0 0 auto; max-width: 68%; }
  .git-branch-wrap { display: flex; min-width: 0; }
  .git-branch-wrap :global(.git-branch) {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    max-width: 160px;
    padding: 3px 7px;
    border: 1px solid var(--border);
    border-radius: 5px;
    background: var(--workbench);
    color: var(--text-secondary);
    font-size: 11px;
  }
  .git-branch-wrap strong { font-weight: 600; }
  .git-branch-wrap :global(svg), .git-diff-name :global(svg) { flex: none; }
  .git-branch-wrap :global(.git-branch:not(:disabled):hover),
  .git-tools :global(.git-icon-trigger:not(:disabled):hover) { background: var(--hover); color: var(--text); }
  .git-branch-wrap :global(.git-branch:focus-visible),
  .git-tools :global(.git-icon-trigger:focus-visible) { outline: 1px solid var(--text-muted); outline-offset: 1px; }
  .git-tools :global(.git-icon-trigger) {
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    border-radius: 5px;
  }
  .git-fetch-split { display: inline-flex; align-items: center; }
  .git-tools :global(.git-fetch-options) { width: 17px; }
  .git-branch-row { display: flex; align-items: center; gap: 2px; }
  .git-branch-row :global(.git-branch-actions) { flex: none; box-sizing: border-box; width: 24px; justify-content: center; }
  .git-branch-label { display: grid; min-width: 0; }
  .git-branch-note { color: var(--text-secondary); font-size: 11px; }
  .git-tools :global(button[aria-disabled="true"]) { opacity: .5; cursor: not-allowed; }
  .git-tracking, .git-tracking span { display: flex; align-items: center; gap: 2px; }
  .git-tracking { padding-inline: 3px; gap: 5px; color: var(--text-secondary); font-size: 11px; }
  :global(.tree-menu.git-branch-popover) { width: min(300px, calc(100vw - 24px)); padding: 12px; }
  .git-branch-form { display: grid; gap: 8px; }
  .git-branch-form h3 { margin: 0; color: var(--text); font-size: 13px; font-weight: 600; }
  .git-branch-form p { margin: 0; color: var(--danger); font-size: 12px; line-height: 1.4; }
  .git-branch-form .creation-actions { margin: 0; }
  .git-changes p { margin: 4px 0; color: var(--text-secondary); font-size: 11px; line-height: 1.6; }
  .git-body { display: flex; flex-direction: column; flex: 1; min-width: 0; min-height: 0; }
  .git-workbench {
    display: grid;
    grid-template-columns: var(--git-file-size) var(--git-resize-size) minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
    flex: 1;
    min-height: 0;
  }
  .git-workbench.compact {
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: var(--git-file-size) var(--git-resize-size) minmax(0, 1fr);
  }
  .git-body :global(.git-pane-handle) {
    display: grid;
    place-items: center;
    background: var(--surface);
    touch-action: none;
  }
  .git-body :global(.git-pane-handle[data-orientation="vertical"]) {
    width: var(--git-resize-size);
    cursor: col-resize;
  }
  .git-body :global(.git-pane-handle[data-orientation="horizontal"]) {
    height: var(--git-resize-size);
    cursor: row-resize;
  }
  .git-body :global(.git-pane-handle)::after {
    content: '';
    width: 24px;
    height: 2px;
    border-radius: 2px;
    background: var(--text-muted);
    opacity: .6;
    pointer-events: none;
  }
  .git-body :global(.git-pane-handle[data-orientation="vertical"])::after { width: 2px; height: 24px; }
  .git-body :global(.git-pane-handle:hover),
  .git-body :global(.git-pane-handle:active) { background: var(--hover); }
  .git-body :global(.git-pane-handle:focus-visible) { outline: 1px solid var(--text-muted); outline-offset: -1px; }
  .git-files, .git-preview { display: flex; flex-direction: column; min-width: 0; min-height: 0; }
  .git-files { background: var(--sidebar); }
  .git-preview { background: var(--workbench); }
  .git-pane-heading {
    flex: none;
    gap: 8px;
    min-height: 36px;
    padding: 0 10px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .git-pane-heading h3 { margin: 0; font-size: 12px; font-weight: 600; }
  .git-files-heading { gap: 7px; padding-inline-start: 12px; }
  .git-count { margin-inline-start: auto; }
  .git-diff-name { flex: 1; min-width: 0; gap: 7px; }
  .git-diff-name :global(svg) { color: var(--text-muted); }
  .git-side { flex: none; white-space: nowrap; }
  .git-diff-source {
    display: flex;
    align-self: stretch;
    gap: 8px;
    flex: none;
  }
  .git-diff-source button {
    padding: 0 2px;
    border-bottom: 2px solid transparent;
    color: var(--text-secondary);
    font-size: 12px;
  }
  .git-diff-source button[aria-pressed="true"] {
    border-color: var(--brand);
    color: var(--text);
  }
  .git-diff-source button[aria-disabled="true"] { cursor: default; }
  .git-files-scroll { flex: 1; min-height: 0; margin: 0; padding: 4px 6px; overflow: auto; list-style: none; }
  .git-file-row {
    display: flex;
    align-items: center;
    min-height: var(--git-row-height);
    padding-inline: 6px;
    gap: 7px;
    border-radius: 5px;
  }
  .git-file-row:hover, .git-file-row.reviewed { background: var(--hover); }
  .git-files :global(.git-stage-check) {
    width: 16px;
    height: 16px;
    border-color: color-mix(in srgb, var(--text-muted) 65%, var(--border));
    background: var(--workbench);
  }
  .git-files :global(.git-stage-check[aria-checked="true"]) {
    border-color: var(--success-fill);
    background: var(--success-fill);
    color: var(--on-success);
  }
  .git-files :global(.git-stage-check[aria-checked="mixed"]) { color: var(--text); }
  .git-files :global(.git-stage-check[aria-disabled="true"]) { cursor: default; }
  .git-files :global(.git-stage-check[data-blocked]) { opacity: .5; cursor: not-allowed; }
  .git-files :global(.git-stage-check:focus-visible) {
    box-shadow: none;
    outline: 1px solid var(--text-muted);
    outline-offset: 2px;
  }
  .git-file-name {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 7px;
    min-width: 0;
    min-height: var(--git-row-height);
    text-align: left;
    font-size: 12px;
  }
  .git-changes :global(.git-tooltip) {
    z-index: 60;
    max-width: min(260px, calc(100vw - 40px));
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 4px 16px #0003;
    font-size: 12px;
    line-height: 1.4;
  }
  .git-file-name:disabled { color: var(--text-muted); }
  .git-partial-state {
    flex: none;
    width: 12px;
    height: 12px;
    margin-inline-start: auto;
    margin-inline-end: 6px;
    border: 1px solid currentColor;
    border-radius: 50%;
    background: linear-gradient(to right, currentColor 50%, transparent 50%);
    color: var(--text-secondary);
  }
  .git-file-name:focus-visible, .git-diff-source button:focus-visible {
    outline: 1px solid var(--text-muted);
    outline-offset: -1px;
    border-radius: 4px;
  }
  .git-file-status {
    display: inline-grid;
    flex: none;
    place-items: center;
    width: 15px;
    height: 15px;
    border-radius: 4px;
    color: var(--background);
    font-size: 11px;
    font-weight: 700;
    line-height: 1;
  }
  .git-file-status[data-kind="new"] { background: var(--method-patch); }
  .git-file-status[data-kind="modified"] { background: var(--method-put); }
  .git-file-status[data-kind="deleted"], .git-file-status[data-kind="conflict"] { background: var(--danger); }
  .git-changes .git-pane-message { width: auto; margin: 0; padding: 14px 12px; }
  .git-footer {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    flex: none;
    padding: 10px 12px;
    border: 0;
    overflow: auto;
    background: var(--surface);
    color: var(--text);
  }
  .git-confirmation { display: grid; flex: none; gap: 4px; }
  .git-confirmation + .git-commit { margin-top: 10px; }
  .git-commit { display: flex; flex: 1; min-height: 52px; gap: 12px; }
  .git-commit :global(.git-message) {
    flex: 1;
    min-width: 0;
    min-height: 52px;
    padding: 6px 9px;
    field-sizing: fixed;
    resize: none;
    background: var(--workbench);
    color: inherit;
    font-size: 12px;
  }
  .git-commit-actions { display: grid; align-self: end; justify-items: end; gap: 4px; flex: 0 0 auto; min-width: 132px; }
  .git-commit-actions span { min-height: 16px; font-size: 11px; }
</style>

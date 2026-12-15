<script lang="ts">
  import { onDestroy, tick, untrack } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import { CircleAlert, FileText, LoaderCircle, Play, Shield, X } from '@lucide/svelte';
  import { Button } from '$lib/components/ui/button';
  import { Input } from '$lib/components/ui/input';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import * as Dialog from '$lib/components/ui/dialog';
  import {
    api, type Collection, type RunCollectionInput, type RunPlanPreview, type RunProgress,
    type RunProgressEvent, type RunSummary,
  } from '$lib/desktop/api';
  import {
    activeTasks, addEnvironment, missingProtectedOrigins, moveEnvironment, newRunId,
    progressPercent, removeEnvironment, requestCountLabel, validateRunnerForm, type OriginApproval,
  } from './runner';

  let { target, getSecrets, isProtected, getApprovedOrigins, approveOrigins, onrunningchange, onclose }: {
    target: { owner: Collection; folder: string | null; folderLabel: string | null };
    getSecrets: (environment: string) => Record<string, string>;
    isProtected: (environment: string) => boolean;
    getApprovedOrigins: (environment: string) => string[];
    approveOrigins: (environment: string, origins: string[]) => void;
    onrunningchange?: (running: boolean) => void;
    onclose: () => void;
  } = $props();

  let iterations = $state('1');
  let delayMs = $state('0');
  let concurrency = $state('1');
  let retries = $state('0');
  let retryDelayMs = $state('0');
  let failFast = $state(false);
  let retryMutations = $state(false);
  let allowScripts = $state(false);
  let selectedEnvironments = $state<string[]>([]);
  let datasetId = $state<number | null>(null);
  let datasetName = $state('');
  let choosingDataset = $state(false);
  let datasetError = $state('');
  let preview = $state<RunPlanPreview | null>(null);
  let preparing = $state(false);
  let previewError = $state('');
  let selectionError = $state('');
  let environmentError = $state('');
  let phase = $state<'config' | 'running' | 'done'>('config');
  let running = $state(false);
  let cancelling = $state(false);
  let runError = $state('');
  let summary = $state<RunSummary | null>(null);
  let progress = $state<RunProgress>({ planned: 0, started: 0, executed: 0, passed: 0, failed: 0, errors: 0, cancelled: 0 });
  let activeRunId = $state('');
  let submittedPlanId: number | null = null;
  let pendingApproval = $state<OriginApproval[] | null>(null);
  let prepareGeneration = 0;
  let prepareTimer: ReturnType<typeof setTimeout> | undefined;
  let destroyed = false;

  const title = $derived(target.folder ? 'Run folder' : 'Run collection');
  const scopeLabel = $derived(target.folder ? `${target.owner.name} / ${target.folderLabel ?? target.folder}` : target.owner.name);
  const validation = $derived(validateRunnerForm({ iterations, delayMs, concurrency, retries, retryDelayMs }, datasetId !== null));
  const validationIssue = $derived(Object.keys(validation.errors).length > 0);
  const hasRetries = $derived((validation.numbers?.retries ?? 0) > 0);
  const protectedSelected = $derived(selectedEnvironments.filter(name => isProtected(name)));
  const protectedUnresolved = $derived(protectedSelected.some(name => (preview?.origins[name]?.length ?? 0) === 0));
  const percent = $derived(progressPercent(progress));
  const active = $derived(activeTasks(progress));
  const canStart = $derived(!!preview && !preparing && !validationIssue && !previewError && !protectedUnresolved && !running);

  onDestroy(() => {
    destroyed = true;
    prepareGeneration++;
    clearTimeout(prepareTimer);
  });

  function buildInput(numbers: NonNullable<typeof validation.numbers>): RunCollectionInput {
    const secrets: Record<string, Record<string, string>> = {};
    for (const name of selectedEnvironments) secrets[name] = { ...getSecrets(name) };
    const approvedOriginsByEnvironment: Record<string, string[]> = {};
    for (const name of protectedSelected) approvedOriginsByEnvironment[name] = [...getApprovedOrigins(name)];
    return {
      root: target.owner.root,
      folder: target.folder,
      iterations: numbers.iterations,
      datasetId,
      environments: [...selectedEnvironments],
      secrets,
      delayMs: numbers.delayMs,
      failFast,
      concurrency: numbers.concurrency,
      retries: numbers.retries,
      retryDelayMs: numbers.retryDelayMs,
      retryMutations: retryMutations && numbers.retries > 0,
      allowScripts,
      protectedEnvironments: [...protectedSelected],
      approvedOrigins: approvedOriginsByEnvironment,
    };
  }

  $effect(() => {
    const numbers = validation.numbers;
    const configKey = [
      iterations, delayMs, concurrency, retries, retryDelayMs, failFast, retryMutations, allowScripts,
      datasetId, selectedEnvironments.length, ...selectedEnvironments, phase,
    ];
    void configKey;
    const generation = ++prepareGeneration;
    clearTimeout(prepareTimer);
    selectionError = '';
    environmentError = '';
    previewError = '';
    if (phase !== 'config') {
      preparing = false;
      return;
    }
    if (!numbers) {
      preview = null;
      preparing = false;
      return;
    }
    preview = null;
    preparing = true;
    const payload = untrack(() => buildInput(numbers));
    prepareTimer = setTimeout(async () => {
      try {
        const result = await api.prepareCollectionRun(payload);
        if (destroyed || generation !== prepareGeneration) return;
        preview = result;
        datasetError = '';
        selectionError = '';
        environmentError = '';
        previewError = '';
      } catch (error) {
        if (destroyed || generation !== prepareGeneration) return;
        preview = null;
        const message = String(error);
        if (/· data:|dataset/i.test(message)) datasetError = message;
        else if (/environment|protected/i.test(message)) environmentError = message;
        else if (/folder|selection|requests|workspace|Collection/i.test(message)) selectionError = message;
        else previewError = message;
      } finally {
        if (!destroyed && generation === prepareGeneration) preparing = false;
      }
    }, 140);
    return () => clearTimeout(prepareTimer);
  });

  async function chooseDataset() {
    if (running || choosingDataset) return;
    choosingDataset = true;
    datasetError = '';
    try {
      const chosen = await api.chooseRunDataset();
      // Cancelling the native dialog returns null and preserves the prior selection.
      if (chosen) {
        datasetId = chosen.id;
        datasetName = chosen.name;
      }
    } catch (error) {
      datasetError = String(error);
    } finally {
      choosingDataset = false;
    }
  }

  function removeDataset() {
    if (running) return;
    datasetId = null;
    datasetName = '';
    datasetError = '';
  }

  function toggleEnvironment(name: string, checked: boolean) {
    if (running) return;
    selectedEnvironments = checked ? addEnvironment(selectedEnvironments, name) : removeEnvironment(selectedEnvironments, name);
  }

  function move(name: string, direction: -1 | 1) {
    if (running) return;
    selectedEnvironments = moveEnvironment(selectedEnvironments, name, direction);
  }

  function approvalMap(): Record<string, string[]> {
    const result: Record<string, string[]> = {};
    for (const name of protectedSelected) result[name] = getApprovedOrigins(name);
    return result;
  }

  async function startRun() {
    if (!canStart || !preview || !validation.numbers) return;
    const missing = missingProtectedOrigins(preview.origins, protectedSelected, approvalMap());
    if (missing.length) {
      pendingApproval = missing.map(item => ({
        environment: item.environment,
        origins: [...(preview?.origins[item.environment] ?? [])],
      }));
      return;
    }
    await launchRun();
  }

  async function confirmApprovals() {
    const pending = pendingApproval;
    if (!pending) return;
    for (const item of pending) approveOrigins(item.environment, item.origins);
    pendingApproval = null;
    await launchRun();
  }

  async function launchRun() {
    const numbers = validation.numbers;
    if (!numbers || !preview || running) return;
    const planId = preview.planId;
    const payload = buildInput(numbers);
    const runId = newRunId();
    activeRunId = runId;
    running = true;
    onrunningchange?.(true);
    cancelling = false;
    runError = '';
    summary = null;
    progress = { planned: preview.planned, started: 0, executed: 0, passed: 0, failed: 0, errors: 0, cancelled: 0 };
    phase = 'running';
    allowScripts = false;
    let unlisten: (() => void) | undefined;
    try {
      try {
        unlisten = await listen<RunProgressEvent>('collection-run-progress', ({ payload: event }) => {
          if (event.runId === activeRunId) progress = event.progress;
        });
      } catch {
        // Progress events are optional for the run itself; the final summary still arrives.
      }
      // Cancel can arrive while Tauri is still registering the progress listener.
      if (cancelling) {
        runError = 'Run cancelled before sending any requests.';
        phase = 'config';
        return;
      }
      submittedPlanId = planId;
      const result = await api.runCollection(runId, planId, payload);
      if (result.runId !== activeRunId) return;
      summary = result;
      progress = {
        planned: result.planned, started: result.executed, executed: result.executed,
        passed: result.passed, failed: result.failed, errors: result.errors, cancelled: result.cancelled,
      };
      phase = 'done';
    } catch (error) {
      if (activeRunId === runId) {
        runError = String(error);
        phase = 'config';
      }
    } finally {
      unlisten?.();
      if (activeRunId === runId) {
        submittedPlanId = null;
        activeRunId = '';
        running = false;
        cancelling = false;
        onrunningchange?.(false);
      }
    }
  }

  async function cancelRun() {
    if (!running || cancelling) return;
    cancelling = true;
    if (submittedPlanId === null) return;
    const runId = activeRunId;
    try {
      const accepted = await api.cancelCollectionRun(runId, submittedPlanId);
      if (!accepted && activeRunId === runId) cancelling = false;
    } catch (error) {
      if (activeRunId !== runId) return;
      cancelling = false;
      runError = String(error);
    }
  }

  function runAgain() {
    if (running) return;
    summary = null;
    runError = '';
    phase = 'config';
    progress = { planned: 0, started: 0, executed: 0, passed: 0, failed: 0, errors: 0, cancelled: 0 };
    allowScripts = false;
  }

  function close() {
    if (running) return;
    onclose();
  }

  function statusLabel(status: RunSummary['status']): string {
    return status === 'passed' ? 'Passed' : status === 'failed' ? 'Failed' : 'Cancelled';
  }
</script>

<Dialog.Root open={true} onOpenChange={(open) => { if (!open) close(); }}>
  <Dialog.Content class="shadcn-modal runner-modal motion-reduce:animate-none" showCloseButton={false}
    aria-label={title} onInteractOutside={(event) => event.preventDefault()}
    onEscapeKeydown={(event) => { if (running) event.preventDefault(); }}
    onOpenAutoFocus={(event) => {
      event.preventDefault();
      void tick().then(() => {
        document.querySelector<HTMLElement>('.runner-modal [data-runner-first]:not(:disabled)')?.focus();
      });
    }}>
    <Dialog.Header heading={title} onclose={close} closeDisabled={running}>
      <Dialog.Description>Runs saved files only. Open tabs, drafts, and YAML are left unchanged.</Dialog.Description>
    </Dialog.Header>

    {#if phase === 'config'}
      <div class="runner-body">
        <section class="runner-scope" aria-labelledby="runner-scope-heading">
          <div class="runner-scope-heading">
            <h3 id="runner-scope-heading" tabindex="-1">{scopeLabel}</h3>
            {#if target.owner.bundled}<span class="runner-badge">Bundled</span>{/if}
            {#if target.owner.readOnly}<span class="runner-badge">Read-only</span>{/if}
          </div>
          <p class="runner-scope-note">Uses saved files. Unsaved drafts and open tabs stay untouched. Opening this dialog sends no requests and runs no scripts.</p>
          {#if preparing}
            <p class="runner-plan-status" role="status"><LoaderCircle class="animate-spin" size={14} aria-hidden="true" />Checking the plan…</p>
          {:else if preview}
            <p class="runner-plan-status" role="status">
              {requestCountLabel(preview.requests.length)} · {preview.iterations} {preview.iterations === 1 ? 'iteration' : 'iterations'} ·
              {#if preview.environments.length}{preview.environments.length} {preview.environments.length === 1 ? 'environment' : 'environments'}{:else}no environment{/if}
              · <strong>{preview.planned} planned {preview.planned === 1 ? 'task' : 'tasks'}</strong>
            </p>
            <details class="runner-plan">
              <summary>Included requests ({preview.requests.length})</summary>
              <ul>
                {#each preview.requests as path (path)}<li><code>{path}</code></li>{/each}
              </ul>
            </details>
          {/if}
          {#if runError}<p class="runner-field-error" role="alert">{runError}</p>{/if}
          {#if selectionError}<p class="runner-field-error" role="alert">{selectionError}</p>{/if}
          {#if previewError}<p class="runner-field-error" role="alert">{previewError}</p>{/if}
        </section>

        <form class="runner-form" onsubmit={(event) => { event.preventDefault(); void startRun(); }}>
          <fieldset class="runner-section" disabled={running}>
            <legend>Scope and data</legend>
            <div class="runner-grid">
              <div class="runner-field">
                <label for="runner-dataset">Dataset (optional)</label>
                <div class="runner-dataset-row">
                  {#if datasetId !== null}
                    <span class="runner-dataset-name"><FileText size={14} aria-hidden="true" /><span>{datasetName}</span></span>
                    <Button type="button" variant="ghost" size="sm" onclick={removeDataset} aria-label={`Remove dataset ${datasetName}`}><X aria-hidden="true" />Remove</Button>
                    <Button type="button" variant="outline" size="sm" onclick={chooseDataset} disabled={choosingDataset}>{choosingDataset ? 'Choosing…' : 'Replace…'}</Button>
                  {:else}
                    <Button type="button" variant="outline" size="sm" onclick={chooseDataset} disabled={choosingDataset}>
                      {#if choosingDataset}<LoaderCircle class="animate-spin" aria-hidden="true" />{/if}{choosingDataset ? 'Choosing…' : 'Choose dataset…'}
                    </Button>
                    <span class="runner-hint">CSV or JSON, up to 8 MiB, 10,000 rows, 256 columns.</span>
                  {/if}
                </div>
                {#if datasetId !== null}<p class="runner-hint">Each dataset row replaces iterations for this run.</p>{/if}
                {#if datasetError}<p class="runner-field-error" role="alert">{datasetError}</p>{/if}
              </div>
              <div class="runner-field">
                <label for="runner-iterations">Iterations</label>
                <Input id="runner-iterations" type="text" inputmode="numeric" pattern="[0-9]*" autocomplete="off" bind:value={iterations}
                  disabled={running || datasetId !== null} aria-invalid={!!validation.errors.iterations}
                  aria-describedby={validation.errors.iterations ? 'runner-iterations-error' : undefined}
                  data-runner-first />
                {#if validation.errors.iterations}<p id="runner-iterations-error" class="runner-field-error" role="alert">{validation.errors.iterations}</p>{/if}
              </div>
              <div class="runner-field">
                <label for="runner-delay">Delay between tasks (ms)</label>
                <Input id="runner-delay" type="text" inputmode="numeric" pattern="[0-9]*" autocomplete="off" bind:value={delayMs}
                  aria-invalid={!!validation.errors.delayMs} />
                {#if validation.errors.delayMs}<p class="runner-field-error" role="alert">{validation.errors.delayMs}</p>{/if}
              </div>
              <div class="runner-field">
                <label for="runner-concurrency">Concurrency</label>
                <Input id="runner-concurrency" type="text" inputmode="numeric" pattern="[0-9]*" autocomplete="off" bind:value={concurrency}
                  aria-invalid={!!validation.errors.concurrency} />
                {#if validation.errors.concurrency}<p class="runner-field-error" role="alert">{validation.errors.concurrency}</p>{/if}
              </div>
              <div class="runner-field">
                <label for="runner-retries">Retries</label>
                <Input id="runner-retries" type="text" inputmode="numeric" pattern="[0-9]*" autocomplete="off" bind:value={retries}
                  aria-invalid={!!validation.errors.retries} />
                {#if validation.errors.retries}<p class="runner-field-error" role="alert">{validation.errors.retries}</p>{/if}
              </div>
              <div class="runner-field">
                <label for="runner-retry-delay">Retry delay (ms)</label>
                <Input id="runner-retry-delay" type="text" inputmode="numeric" pattern="[0-9]*" autocomplete="off" bind:value={retryDelayMs}
                  aria-invalid={!!validation.errors.retryDelayMs} />
                {#if validation.errors.retryDelayMs}<p class="runner-field-error" role="alert">{validation.errors.retryDelayMs}</p>{/if}
              </div>
            </div>
            <div class="runner-checks">
              <label class="runner-check"><Checkbox checked={failFast} onCheckedChange={(checked) => failFast = checked === true} /><span>Stop dispatching after the first failed check or request error</span></label>
              <label class="runner-check"><Checkbox checked={retryMutations && hasRetries} disabled={!hasRetries}
                onCheckedChange={(checked) => retryMutations = checked === true} /><span>Allow retries for non-safe methods (POST, PUT, PATCH, DELETE)</span></label>
              <label class="runner-check"><Checkbox checked={allowScripts} onCheckedChange={(checked) => allowScripts = checked === true} /><span>Run inline scripts and tests for this run</span></label>
              <p class="runner-hint">Scripts are off by default for collection runs and must be authorized for each run. Send keeps its existing behavior. Retries may add attempts beyond the planned task count.</p>
            </div>
          </fieldset>

          <fieldset class="runner-section" disabled={running}>
            <legend>Environments</legend>
            <p class="runner-hint">Run without an environment or select up to 32 in order. The order below is used for every iteration.</p>
            {#if target.owner.environments.length}
              <ul class="runner-environments">
                {#each target.owner.environments as name (name)}
                  {@const selected = selectedEnvironments.includes(name)}
                  <li>
                    <label class="runner-check">
                      <Checkbox checked={selected} disabled={!selected && selectedEnvironments.length >= 32}
                        onCheckedChange={(checked) => toggleEnvironment(name, checked === true)} />
                      <span>{name}</span>
                      {#if isProtected(name)}<Shield size={13} aria-label="Protected environment" />{/if}
                      {#if selected}<span class="runner-order">{selectedEnvironments.indexOf(name) + 1}</span>{/if}
                    </label>
                  </li>
                {/each}
              </ul>
            {:else}<p class="runner-hint">This collection has no environments. It will run without one.</p>{/if}
            {#if selectedEnvironments.length > 1}
              <div class="runner-order-list" aria-label="Environment run order">
                <strong>Run order</strong>
                <ol>
                  {#each selectedEnvironments as name, index (name)}
                    <li>
                      <span>{name}</span>
                      <Button type="button" variant="ghost" size="sm" disabled={index === 0} aria-label={`Move ${name} earlier`} onclick={() => move(name, -1)}>Up</Button>
                      <Button type="button" variant="ghost" size="sm" disabled={index === selectedEnvironments.length - 1} aria-label={`Move ${name} later`} onclick={() => move(name, 1)}>Down</Button>
                    </li>
                  {/each}
                </ol>
              </div>
            {/if}
            {#if selectedEnvironments.length === 0}<p class="runner-hint">No environment selected: requests run without environment variables.</p>{/if}
            {#if environmentError}<p class="runner-field-error" role="alert">{environmentError}</p>{/if}
          </fieldset>

          {#if protectedSelected.length}
            <section class="runner-section runner-protected" aria-labelledby="runner-protected-heading">
              <h3 id="runner-protected-heading"><Shield size={14} aria-hidden="true" />Protected destinations</h3>
              {#if preparing || !preview}
                <p class="runner-hint">Resolving destinations…</p>
              {:else}
                {#each protectedSelected as name (name)}
                  <div class="runner-origins">
                    <strong>{name}</strong>
                    {#if preview.origins[name]?.length}
                      <ul>{#each preview.origins[name] as origin (origin)}<li><code>{origin}</code></li>{/each}</ul>
                    {:else}<p class="runner-field-error" role="alert">This protected destination could not be resolved before approval.</p>{/if}
                  </div>
                {/each}
                <p class="runner-hint">Every origin must be approved before starting. Scripts that change a protected request to another origin are blocked before sending traffic.</p>
              {/if}
            </section>
          {/if}

          {#if validationIssue}<p class="runner-hint" role="status">Fix the highlighted fields to continue.</p>{/if}
          <div class="runner-actions">
            <Button type="button" variant="ghost" onclick={close} disabled={running}>Cancel</Button>
            <Button type="submit" disabled={!canStart}>
              {#if preparing}<LoaderCircle class="animate-spin" aria-hidden="true" />{/if}
              {#if preparing}Checking…{:else}<Play aria-hidden="true" />{target.folder ? 'Run folder' : 'Run collection'}{/if}
            </Button>
          </div>
        </form>
      </div>
    {:else if phase === 'running'}
      <div class="runner-body" aria-live="polite">
        <section class="runner-progress">
          <h3>{scopeLabel}</h3>
          <p class="runner-progress-count">
            {progress.executed} of {progress.planned} {progress.planned === 1 ? 'task' : 'tasks'} completed
            {#if active > 0} · {active} active{/if}
          </p>
          <div class="runner-progress-track" role="progressbar" aria-label="Collection run progress"
            aria-valuemin="0" aria-valuemax={progress.planned} aria-valuenow={progress.executed}
            aria-valuetext={`${progress.executed} of ${progress.planned} tasks completed`}>
            <span style:width={`${percent}%`}></span>
          </div>
          <dl class="runner-totals">
            <div><dt>Planned</dt><dd>{progress.planned}</dd></div>
            <div><dt>Started</dt><dd>{progress.started}</dd></div>
            <div><dt>Completed</dt><dd>{progress.executed}</dd></div>
            <div><dt>Passed</dt><dd>{progress.passed}</dd></div>
            <div><dt>Failed</dt><dd>{progress.failed}</dd></div>
            <div><dt>Errors</dt><dd>{progress.errors}</dd></div>
            <div><dt>Cancelled</dt><dd>{progress.cancelled}</dd></div>
          </dl>
          <p class="runner-hint">Retries may add attempts beyond the planned task count. Progress counters never include secret or dataset values.</p>
          {#if runError}<p class="runner-field-error" role="alert">{runError}</p>{/if}
          <div class="runner-actions">
            <Button type="button" variant="destructive" onclick={cancelRun} disabled={cancelling}>
              {#if cancelling}<LoaderCircle class="animate-spin" aria-hidden="true" />{/if}{cancelling ? 'Cancelling…' : 'Cancel run'}
            </Button>
          </div>
        </section>
      </div>
    {:else if summary}
      <div class="runner-body">
        <section class="runner-summary" aria-live="polite">
          <h3>{scopeLabel}</h3>
          <p><span class={`runner-status runner-status-${summary.status}`}>{statusLabel(summary.status)}</span></p>
          <dl class="runner-totals">
            <div><dt>Planned</dt><dd>{summary.planned}</dd></div>
            <div><dt>Executed</dt><dd>{summary.executed}</dd></div>
            <div><dt>Passed</dt><dd>{summary.passed}</dd></div>
            <div><dt>Failed</dt><dd>{summary.failed}</dd></div>
            <div><dt>Errors</dt><dd>{summary.errors}</dd></div>
            <div><dt>Cancelled</dt><dd>{summary.cancelled}</dd></div>
          </dl>
          {#if summary.status === 'failed'}
            <p class="runner-hint">{summary.errors > 0 ? 'One or more tasks failed to execute.' : 'One or more checks failed.'}</p>
          {:else if summary.status === 'cancelled'}
            <p class="runner-hint">Cancellation kept completed tasks and omitted tasks that had not started.</p>
          {/if}
          {#if summary.environments.length}<p class="runner-hint">Environments: {summary.environments.join(' → ')}</p>{/if}
          <p class="runner-hint">Run ID: <code>{summary.runId}</code>. The complete result stays in memory for inspection and export.</p>
          <div class="runner-actions">
            <Button type="button" variant="ghost" onclick={close}>Close</Button>
            <Button type="button" onclick={runAgain}><Play aria-hidden="true" />Run again</Button>
          </div>
        </section>
      </div>
    {/if}
  </Dialog.Content>
</Dialog.Root>

{#if pendingApproval}
  <Dialog.Root open={true} onOpenChange={(open) => { if (!open) pendingApproval = null; }}>
    <Dialog.Content class="shadcn-modal runner-approval-modal motion-reduce:animate-none" showCloseButton={false}
      aria-label="Approve protected destinations" onInteractOutside={(event) => event.preventDefault()}>
      <Dialog.Header heading="Approve protected destinations" onclose={() => { pendingApproval = null; }} />
      <p>Approve sending this run to these protected origins for the session:</p>
      {#each pendingApproval as item (item.environment)}
        <div class="runner-origins">
          <strong>{item.environment}</strong>
          <ul>{#each item.origins as origin (origin)}<li><code>{origin}</code></li>{/each}</ul>
        </div>
      {/each}
      <p class="runner-hint">Unapproved origins are blocked before any request is sent. Turning off Protected clears this approval.</p>
      <div class="runner-actions">
        <Button type="button" variant="ghost" onclick={() => { pendingApproval = null; }}>Cancel</Button>
        <Button type="button" onclick={confirmApprovals}>Approve and run</Button>
      </div>
    </Dialog.Content>
  </Dialog.Root>
{/if}

<style>
  :global(.shadcn-modal.runner-modal) {
    width: min(760px, 94vw);
    max-height: min(92dvh, calc(100% - 24px));
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  :global(.shadcn-modal.runner-approval-modal) { width: min(520px, 92vw); }
  .runner-body { display: flex; flex-direction: column; gap: 14px; overflow: auto; overscroll-behavior: contain; padding: 1px 2px; min-height: 0; }
  .runner-scope { display: grid; gap: 6px; border: 1px solid var(--border); border-radius: 6px; padding: 10px 12px; background: var(--subtle); }
  .runner-scope-heading { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .runner-scope h3, .runner-progress h3, .runner-summary h3 { margin: 0; font-size: 13px; overflow-wrap: anywhere; }
  .runner-scope-heading h3 { outline: none; }
  .runner-badge { border: 1px solid var(--border); border-radius: 4px; padding: 1px 5px; font-size: 10px; color: var(--text-secondary); }
  .runner-scope-note, .runner-hint, .runner-plan-status { margin: 0; color: var(--text-secondary); font-size: 11px; }
  .runner-plan-status { display: flex; gap: 6px; align-items: flex-start; overflow-wrap: anywhere; }
  .runner-plan summary { cursor: pointer; font-size: 11px; color: var(--text-secondary); }
  .runner-plan ul, .runner-origins ul { margin: 4px 0 0; padding-left: 18px; font-size: 11px; overflow-wrap: anywhere; }
  .runner-form { display: grid; gap: 12px; min-height: 0; }
  .runner-section { border: 1px solid var(--border); border-radius: 6px; padding: 10px 12px; margin: 0; display: grid; gap: 10px; min-width: 0; }
  .runner-section legend { padding: 0 4px; font-size: 11px; font-weight: 600; color: var(--text-secondary); }
  .runner-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
  .runner-field { display: grid; gap: 4px; min-width: 0; }
  .runner-field label { font-size: 11px; color: var(--text-secondary); }
  .runner-dataset-row { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; min-width: 0; }
  .runner-dataset-name { display: inline-flex; align-items: center; gap: 5px; min-width: 0; overflow-wrap: anywhere; }
  .runner-checks { display: grid; gap: 6px; }
  .runner-check { display: flex; align-items: flex-start; gap: 7px; font-size: 12px; color: var(--text); cursor: pointer; }
  .runner-check > span { min-width: 0; overflow-wrap: anywhere; }
  .runner-environments { list-style: none; padding: 0; margin: 0; display: grid; grid-template-columns: repeat(auto-fit, minmax(190px, 1fr)); gap: 4px 12px; }
  .runner-order { margin-left: auto; font-size: 10px; color: var(--text-secondary); }
  .runner-order-list { border: 1px solid var(--border); border-radius: 5px; padding: 6px 8px; }
  .runner-order-list > strong { font-size: 11px; color: var(--text-secondary); }
  .runner-order-list ol { list-style: none; padding: 0; margin: 4px 0 0; display: grid; gap: 4px; }
  .runner-order-list li { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .runner-order-list li > span { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  .runner-protected { border-color: var(--border); }
  .runner-protected h3 { display: flex; align-items: center; gap: 6px; margin: 0; font-size: 12px; }
  .runner-origins { display: grid; gap: 2px; min-width: 0; }
  .runner-origins ul { margin: 0; }
  .runner-field-error { margin: 0; color: var(--danger); font-size: 11px; overflow-wrap: anywhere; }
  .runner-actions { display: flex; justify-content: flex-end; gap: 8px; flex-wrap: wrap; margin-top: 2px; }
  .runner-progress, .runner-summary { display: grid; gap: 10px; }
  .runner-progress-count { margin: 0; color: var(--text-secondary); }
  .runner-progress-track { height: 7px; border-radius: 999px; background: var(--subtle); overflow: hidden; border: 1px solid var(--border); }
  .runner-progress-track > span { display: block; height: 100%; background: var(--brand); transition: width 120ms ease; }
  .runner-totals { display: grid; grid-template-columns: repeat(auto-fit, minmax(88px, 1fr)); gap: 6px; margin: 0; }
  .runner-totals div { border: 1px solid var(--border); border-radius: 5px; padding: 6px 8px; min-width: 0; }
  .runner-totals dt { font-size: 10px; color: var(--text-secondary); }
  .runner-totals dd { margin: 2px 0 0; font-size: 15px; font-weight: 600; }
  .runner-status { display: inline-block; border-radius: 4px; border: 1px solid currentColor; padding: 2px 7px; font-weight: 600; }
  .runner-status-passed { color: var(--success); }
  .runner-status-failed { color: var(--danger); }
  .runner-status-cancelled { color: var(--method-put); }
  code { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 11px; overflow-wrap: anywhere; }
  @media (max-width: 560px) {
    .runner-grid { grid-template-columns: 1fr; }
    .runner-modal { width: calc(100vw - 16px); max-height: calc(100dvh - 16px); }
  }
  @media (prefers-reduced-motion: reduce) {
    .runner-progress-track > span { transition: none; }
  }
</style>

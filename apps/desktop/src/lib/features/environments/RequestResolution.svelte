<script lang="ts">
  import { Button } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import * as Select from '$lib/components/ui/select';
  import { Separator } from '$lib/components/ui/separator';
  import * as Table from '$lib/components/ui/table';
  import { X } from '@lucide/svelte';
  import { api, type RequestResolution, type ResolvedVariable, type SendInput } from '$lib/desktop/api';
  import { variableDifference } from './preview-differences';
  import { PREVIEW_MIN_WIDTH as minWidth, PREVIEW_MAX_WIDTH } from './preview-preferences';
  import { schedulePreview } from './preview-refresh';

  let { heading, active, activeFile, environments, requestKey, contextVersion, input, availableWidth, stacked,
    suspended, issue, onclose, compare = $bindable(), preferWide = $bindable(), preferredWidth = $bindable() }: {
    heading: string;
    active: string;
    activeFile?: string;
    environments: string[];
    requestKey: string;
    contextVersion: number;
    input: (environment?: string) => SendInput;
    availableWidth: number;
    stacked: boolean;
    suspended: boolean;
    issue: string;
    onclose: () => void;
    compare: string | null;
    preferWide: boolean;
    preferredWidth: number | null;
  } = $props();

  let changesOnly = $state(true);
  const compareEnvironment = $derived(compare !== null && (activeFile || compare !== active) && (!compare || environments.includes(compare)) ? compare : null);
  const formatEnvironment = (env: string) => env || 'No environment';
  const comparisonOptions = $derived([
    { value: 'off', label: 'No comparison' },
    ...[...(active || activeFile ? [''] : []), ...environments.filter(name => name !== active)]
      .map(name => ({ value: JSON.stringify(name), label: formatEnvironment(name) })),
  ]);

  const compactWidth = 340;
  const comparisonWidth = 620;
  let drag = $state.raw<{ pointerId: number; x: number; startWidth: number; width: number } | null>(null);
  const maxWidth = $derived(Math.max(minWidth, Math.min(PREVIEW_MAX_WIDTH, availableWidth - 360)));
  const width = $derived(Math.min(maxWidth, drag?.width ?? preferredWidth ?? (preferWide ? comparisonWidth : compactWidth)));

  function startResize(event: PointerEvent) {
    if (event.button !== 0 || drag) return;
    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    drag = { pointerId: event.pointerId, x: event.clientX, startWidth: width, width };
  }
  function resize(event: PointerEvent) {
    if (drag?.pointerId === event.pointerId) {
      drag = { ...drag, width: clampWidth(drag.startWidth + drag.x - event.clientX) };
    }
  }
  function finishResize(event: PointerEvent) {
    if (drag?.pointerId !== event.pointerId) return;
    if (drag.width !== drag.startWidth) preferredWidth = drag.width;
    drag = null;
  }
  function clampWidth(next: number) {
    return Math.max(minWidth, Math.min(maxWidth, next));
  }
  function resizeByKey(event: KeyboardEvent) {
    const widths: Record<string, number> = { ArrowLeft: width + 16, ArrowRight: width - 16, Home: minWidth, End: maxWidth };
    if (!(event.key in widths)) return;
    event.preventDefault();
    preferredWidth = clampWidth(widths[event.key]);
  }
  function toggleExpanded() {
    preferWide = !preferWide;
    preferredWidth = null;
  }

  function selectComparison(value: string) {
    compare = value === 'off' ? null : JSON.parse(value);
    preferWide = compare !== null;
    preferredWidth = null;
  }
  const key = $derived(JSON.stringify([requestKey, active, activeFile, compareEnvironment]));
  type Column = { data: RequestResolution; error?: never } | { data?: never; error: string };
  let result = $state.raw<{ key: string; left: Column; right: Column | null } | null>(null);
  let pending = $state(false);
  const visible = $derived(!suspended && result?.key === key ? result : null);

  async function resolve(input: SendInput): Promise<Column> {
    try { return { data: await api.resolveRequest(input) }; }
    catch (error) { return { error: String(error) }; }
  }

  $effect(() => {
    if (suspended || issue) {
      result = null;
      return;
    }
    contextVersion; // Defaults and environment changes can alter the same draft's resolution.
    const keyAtStart = key;
    // Read the reactive draft and secrets now, including nested edits, and give IPC
    // a stable copy even if the editor changes while the debounce timer is running.
    const snapshot = (name?: string): SendInput => JSON.parse(JSON.stringify(input(name)));
    const current = snapshot();
    const alternate = compareEnvironment === null ? null : snapshot(compareEnvironment);
    pending = true;
    return schedulePreview(async () => {
      const [left, right] = await Promise.all([resolve(current), alternate ? resolve(alternate) : null]);
      return { key: keyAtStart, left, right };
    }, next => {
      result = next;
      pending = false;
    });
  });

  function variableRows(left: RequestResolution | undefined, right: RequestResolution | undefined) {
    const first = new Map(left?.variables.map(row => [row.name, row]));
    const second = new Map(right?.variables.map(row => [row.name, row]));
    return [...new Set([...first.keys(), ...second.keys()])].sort().map(name => {
      const active = first.get(name);
      const compared = second.get(name);
      return { name, active, compared, difference: left && right ? variableDifference(active, compared) : null };
    });
  }
  const comparisonReady = $derived(!!(visible?.left.data && visible.right?.data));
  const destinationChanged = $derived(!!(visible?.left.data?.origin && visible.right?.data?.origin
    && visible.left.data.origin !== visible.right.data.origin));
  const entries = $derived(variableRows(visible?.left.data, visible?.right?.data));
  const differences = $derived(entries.filter(row => row.difference));
  const showDifferences = $derived(comparisonReady && changesOnly);
  const comparesSecrets = $derived(comparisonReady && entries.some(row => row.active?.secret || row.compared?.secret));
  const sourceLabels: Record<string, string> = {
    request: 'Request',
    runtime: 'Runtime override',
    environment: 'Environment',
    dotenv: '.env file',
    folder: 'Folder defaults',
    collection: 'Collection defaults',
  };

  function displayVariableValue(row: ResolvedVariable | undefined) {
    if (!row) return comparisonReady ? 'Not referenced' : 'Unavailable';
    if (row.missing) return row.secret ? 'Secret not set' : row.scope ? 'Missing' : 'Not defined';
    if (row.secret) return 'Configured secret';
    if (row.sensitive) return 'Sensitive value';
    return row.value === '' ? 'Empty' : row.value;
  }
</script>

{#snippet overview(column: Column, env: string, side: 'active' | 'compared' | undefined)}
  {@const highlightDestination = side === 'compared' && destinationChanged}
  <section class="overview" aria-label={formatEnvironment(env)}>
    <h3>{formatEnvironment(env)}{#if side === 'active'}{' '}<small class="active-marker">Active</small>{/if}</h3>
    <dl>
      <dt>Destination</dt>
      <dd>
        {#if column.data?.origin}
          {#if highlightDestination}<span class="sr-only">Changed destination.</span>{/if}
          <code data-change={highlightDestination ? 'destination' : undefined}>{column.data.origin}</code>
        {:else}<p class="unresolved">{column.error ?? column.data?.destinationIssue ?? 'Unavailable'}</p>{/if}
      </dd>
      {#if column.data}
        {@const missing = column.data.variables.filter(row => row.missing)}
        {#if missing.length}
          <dt class="missing-summary">{missing.length} missing</dt>
          <dd>
            <ul class="missing-variables">
              {#each missing as row (row.name)}<li><code>{row.name}</code></li>{/each}
            </ul>
          </dd>
        {:else}
          <dt>Missing variables</dt>
          <dd><span class="resolution-note">None</span></dd>
        {/if}
      {/if}
    </dl>
  </section>
{/snippet}

{#snippet variable(row: ResolvedVariable | undefined, difference: ReturnType<typeof variableDifference> = null)}
  {#if difference?.valueChanged}<span class="sr-only">Changed value.</span>{/if}
  <div class="resolved-value">
    <span class:status-text={!row || row.missing || row.secret || row.sensitive || row.value === ''} class:status-alert={row?.missing}
      data-change={difference?.valueChanged ? 'value' : undefined}>{displayVariableValue(row)}</span>
  </div>
  {#if row?.scope}
    {#if difference?.sourceChanged}<span class="sr-only">Changed source.</span>{/if}
    <small title={row.path ?? undefined} data-change={difference?.sourceChanged ? 'source' : undefined}>
      {sourceLabels[row.scope] ?? row.scope}
    </small>
  {/if}
{/snippet}

<aside id="request-preview" class="request-preview" class:stacked class:resizing-preview={!!drag} aria-labelledby="request-preview-heading"
  style:width={stacked ? undefined : width + 'px'}>
  {#if !stacked}
    <Separator decorative={false} orientation="vertical" tabindex={0} class="request-preview-resizer"
      aria-label="Resize request preview" aria-controls="request-preview" aria-valuemin={minWidth}
      aria-valuemax={maxWidth} aria-valuenow={width} aria-valuetext={width + ' pixels'}
      title="Drag to resize · Double-click to reset" onpointerdown={startResize} onpointermove={resize}
      onpointerup={finishResize} onpointercancel={finishResize} onlostpointercapture={finishResize}
      onkeydown={resizeByKey} ondblclick={() => preferredWidth = null} />
  {/if}
  <header class="preview-heading">
    <h2 id="request-preview-heading">{heading}</h2>
    <Button size="icon-sm" variant="ghost" class="size-7" aria-label="Close request preview" title="Close request preview" onclick={onclose}><X aria-hidden="true" /></Button>
  </header>
  <div class="preview-scroll" aria-busy={!issue && (pending || suspended)}>
    {#if issue}
      <p class="error" role="alert">{issue}</p>
    {:else if visible}
      <div class="overview-grid" class:comparison={visible.right !== null}>
        {@render overview(visible.left, activeFile ?? active, visible.right ? 'active' : undefined)}
        {#if visible.right && compareEnvironment !== null}{@render overview(visible.right, compareEnvironment, 'compared')}{/if}
      </div>
      <p class="resolution-note">Preview before request scripts run.</p>
    {/if}
    <div class="resolution-controls">
      <div class="comparison-select">
        <span id="preview-compare-label">Compare with</span>
        <Select.Root type="single" items={comparisonOptions} value={compareEnvironment === null ? 'off' : JSON.stringify(compareEnvironment)}
          allowDeselect={false} onValueChange={selectComparison}>
          <Select.Trigger size="sm" class="w-full min-w-0 text-[12px]" aria-labelledby="preview-compare-label">
            <Select.Value class="min-w-0" />
          </Select.Trigger>
          <Select.Content align="start" preventScroll={false}
            class="compact-select-options w-(--bits-select-anchor-width) min-w-0 max-w-(--bits-select-content-available-width) p-1 [&_[data-select-viewport]]:min-w-0 motion-reduce:animate-none">
            {#each comparisonOptions as option (option.value)}
              <Select.Item value={option.value} label={option.label} class="text-[12px]">
                <span class="min-w-0 whitespace-normal [overflow-wrap:anywhere]">{option.label}</span>
              </Select.Item>
            {/each}
          </Select.Content>
        </Select.Root>
      </div>
      {#if compareEnvironment !== null}
        <div class="comparison-actions">
          <label class="changes-only">
            <Checkbox bind:checked={changesOnly} disabled={!comparisonReady} />
            <span>Only differences{#if comparisonReady}{' '}<span class="difference-count">({differences.length})</span>{/if}</span>
          </label>
          {#if !stacked}
            <Button size="sm" variant="outline" class="text-[12px] font-normal" onclick={toggleExpanded}>
              {preferWide ? 'Compact view' : 'Expand comparison'}
            </Button>
          {/if}
        </div>
      {/if}
    </div>
    {#if !issue && (pending || suspended)}
      <p class="resolution-note" role="status">{visible ? 'Updating preview…' : 'Resolving request…'}</p>
    {/if}
    {#if visible && !issue}
      {#if comparesSecrets}
        <p class="resolution-note secret-comparison-note">Secret comparison checks setup, availability and source.</p>
      {/if}
      <div class="resolution-details">
        <Table.Root class="resolution-table table-fixed text-[12px]" aria-label="Resolved variables">
          <Table.Header><Table.Row>
            <Table.Head scope="col">Variable</Table.Head>
            <Table.Head scope="col">{formatEnvironment(activeFile ?? active)}</Table.Head>
            {#if visible.right && compareEnvironment !== null}<Table.Head scope="col">{formatEnvironment(compareEnvironment)}</Table.Head>{/if}
          </Table.Row></Table.Header>
          <Table.Body>
            {#each showDifferences ? differences : entries as row (row.name)}
              <Table.Row>
                <Table.Head scope="row" class="font-normal">
                  <code>{row.name}</code>
                  {#if row.difference}<small class="difference-label">{row.difference.label}</small>{/if}
                </Table.Head>
                <Table.Cell>{@render variable(row.active)}</Table.Cell>
                {#if visible.right && compareEnvironment !== null}<Table.Cell>{@render variable(row.compared, row.difference)}</Table.Cell>{/if}
              </Table.Row>
            {:else}
              <Table.Row><Table.Cell colspan={visible.right ? 3 : 2}>
                <span class="unresolved">
                  {#if showDifferences && entries.length}
                    No differences in referenced variables.
                  {:else if comparisonReady || (!visible.right && visible.left.data)}
                    No variables referenced.
                  {:else}
                    Variable details unavailable.
                  {/if}
                </span>
              </Table.Cell></Table.Row>
            {/each}
          </Table.Body>
        </Table.Root>
      </div>
    {/if}
  </div>
</aside>

<style>
  .request-preview { position: relative; display: flex; flex: none; flex-direction: column; min-width: 0; min-height: 0; border-inline-start: 1px solid var(--border); background: var(--workbench); }
  .request-preview.stacked { flex: 0 1 auto; max-height: 48%; border-inline-start: 0; border-top: 1px solid var(--border); }
  .preview-heading { display: flex; flex: none; justify-content: space-between; align-items: center; min-height: 40px; padding: 0 12px 0 16px; border-bottom: 1px solid var(--border); }
  .preview-heading h2 { margin: 0; font-size: 13px; font-weight: 600; }
  .preview-scroll { isolation: isolate; min-height: 0; overflow: auto; padding: 12px 16px 16px; font-size: 12px; }
  .preview-scroll > .error { margin: 0 0 12px; overflow-wrap: anywhere; }
  .overview-grid { display: grid; grid-template-columns: minmax(0, 1fr); gap: 12px; }
  .overview-grid.comparison { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .overview { overflow-wrap: anywhere; }
  .overview + .overview { border-inline-start: 1px solid var(--border); padding-inline-start: 12px; }
  .overview h3 { margin: 0 0 8px; font-size: 12px; font-weight: 600; }
  .active-marker { margin-inline-start: 4px; font-weight: 400; }
  .overview dl, .overview dd, .overview p { margin: 0; }
  .overview dt { color: var(--text-secondary); }
  .overview dd + dt { margin-top: 8px; }
  .overview .missing-summary { color: var(--text); font-variant-numeric: tabular-nums; }
  .missing-summary::before, .status-alert::before, [data-change]:not(.status-text)::before {
    content: ''; display: inline-block; width: 5px; height: 5px; margin-inline-end: 5px;
    border-radius: 50%; background: currentColor; vertical-align: .13em;
  }
  .missing-summary::before { background: var(--danger); }
  .missing-variables {
    display: grid; gap: 1px; list-style: none; padding: 0; padding-inline-start: 10px; margin: 2px 0 0;
    color: var(--text-secondary); font-size: 11px;
  }
  .resolution-controls { display: grid; gap: 8px; padding: 12px 0; border-top: 1px solid var(--border); }
  .comparison-select { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 8px; align-items: center; }
  .comparison-select > span, .changes-only { color: var(--text-secondary); }
  .comparison-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; }
  .changes-only { display: inline-flex; align-items: center; gap: 6px; }
  .difference-count { font-variant-numeric: tabular-nums; }
  .difference-label { display: block; }
  .resolution-note, small { color: var(--text-secondary); font-size: 11px; }
  p.resolution-note { margin: 8px 0 12px; }
  p.secret-comparison-note { margin: 0 0 8px; }
  .resolution-details { border: 1px solid var(--border); border-radius: var(--radius); }
  .resolution-details :global([data-slot=table-container]) { overflow: visible; }
  .resolution-details :global(.resolution-table :is(th, td)) { height: auto; padding: 6px 8px; text-align: start; vertical-align: top; white-space: normal; overflow-wrap: anywhere; }
  .resolution-details :global(.resolution-table thead th) { position: sticky; top: 0; background: var(--workbench); color: var(--text-secondary); }
  .resolution-details :global(.resolution-table thead th:first-child) { width: 32%; }
  .resolution-details :global(.resolution-table tbody th) { background: transparent; }
  .resolution-details :global(.resolution-table tbody tr:last-child > *) { border-bottom: 0; }
  .resolved-value { color: var(--text); white-space: pre-wrap; }
  .unresolved { color: var(--text-secondary); }
  .status-text { color: var(--text-secondary); font-size: 11px; }
  .status-alert { color: var(--danger); }
  [data-change]:not(.status-text) { color: var(--success); }
</style>

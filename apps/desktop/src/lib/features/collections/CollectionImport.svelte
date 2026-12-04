<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import { CircleAlert, Folder } from '@lucide/svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import * as Dialog from '$lib/components/ui/dialog';
  import { Button } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import * as Select from '$lib/components/ui/select';
  import { Input } from '$lib/components/ui/input';
  import { api, nextCollectionImportId, type Collection, type CollectionImportPreview, type OpenApiCatalog } from '$lib/desktop/api';

  const ITEMS_PER_PAGE = 12;

  let { format, onclose, onimport }: { format: 'Postman' | 'OpenAPI'; onclose: () => void; onimport: (result: Collection) => Promise<void> } = $props();
  const title = $derived(`Import ${format}`);
  let chosenApi = $state<OpenApiCatalog | null>(null);
  let server = $state('');
  let origin = $state('');
  let picker = $state<HTMLElement | null>(null);
  const chosenServer = $derived(server === '' ? undefined : chosenApi?.servers[Number(server)]);
  const serverOptions = $derived(chosenApi?.servers.map((option, index) => ({ value: String(index), label: option.url })) ?? []);
  let collection = $state<FileList>();
  let environment = $state<FileList>();
  const canReview = $derived(format === 'Postman' ? !!collection?.length : !!chosenServer && (!chosenServer.relative || !!origin.trim()));
  let collectionInput = $state<HTMLInputElement | null>(null);
  let heading = $state<HTMLHeadingElement | null>(null);
  let preview = $state<CollectionImportPreview | null>(null);
  let folder = $state('');
  let page = $state(0);
  const itemCount = $derived(preview?.items.length ?? 0);
  const firstItem = $derived(page * ITEMS_PER_PAGE);
  const lastItem = $derived(Math.min(itemCount, firstItem + ITEMS_PER_PAGE));
  const selected = new SvelteSet<number>();
  let reviewed = $state(false);
  let acceptOmissions = $state(false);
  let reading = $state(false);
  let publishing = $state(false);
  let stopping = $state(false);
  let error = $state('');
  let operation = 0;
  let closed = false;
  const eligible = $derived(preview?.items.filter(item => item.kind === 'request' && !item.blocked) ?? []);
  const variables = $derived.by(() => {
    if (!preview) return [];
    if (format === 'Postman') return preview.variables;
    return preview.items.flatMap(item => item.secretNames && selected.has(item.id)
      ? item.secretNames.map(name => ({ name, location: 'Environment', secret: true, disabled: false }))
      : []);
  });
  const previewEnvironment = $derived(format === 'OpenAPI' && !variables.length ? null : preview?.environment);
  const ready = $derived(!!preview && /^[a-zA-Z0-9_-]{1,64}$/.test(folder.trim())
    && (preview.requestCount === 0 || selected.size > 0) && reviewed && (!preview.diagnostics.length || acceptOmissions));

  function release() {
    if (operation) void api.cancelCollectionImport(operation).catch(() => {});
    operation = 0;
  }
  onDestroy(() => { closed = true; release(); });

  function close() {
    if (publishing) {
      stopping = true;
      release();
    } else onclose();
  }

  function describe(issue: unknown) {
    if (typeof issue === 'string') return issue;
    if (issue && typeof issue === 'object' && 'message' in issue && typeof issue.message === 'string') {
      return 'location' in issue && typeof issue.location === 'string' ? `${issue.location}. ${issue.message}` : issue.message;
    }
    return 'The import could not be completed.';
  }

  async function readFile(file: File) {
    if (file.size > 8 * 1024 * 1024) throw new Error('Choose JSON files up to 8 MiB each.');
    const data = await file.arrayBuffer();
    try { return new TextDecoder('utf-8', { fatal: true }).decode(data); }
    catch { throw new Error('Choose a UTF-8 JSON export.'); }
  }

  async function chooseOpenApi() {
    if (reading) return;
    release();
    const id = nextCollectionImportId();
    operation = id; chosenApi = null; server = ''; origin = ''; error = ''; reading = true;
    try {
      const result = await api.chooseOpenApi(id);
      if (operation !== id || closed) { void api.cancelCollectionImport(id).catch(() => {}); return; }
      chosenApi = result;
    } catch (issue) { if (operation === id && !closed) error = describe(issue); }
    finally {
      if (operation === id && !closed) {
        reading = false;
        await tick();
        const field = picker?.closest('form')?.querySelector<HTMLElement>('[aria-label="OpenAPI server"]');
        (field ?? picker)?.focus();
      }
    }
  }

  async function review(event: SubmitEvent) {
    event.preventDefault();
    if (!canReview || reading) return;
    if (format === 'Postman') { release(); operation = nextCollectionImportId(); }
    const id = operation;
    error = ''; reading = true;
    try {
      let result: CollectionImportPreview;
      if (format === 'OpenAPI') result = await api.previewOpenApi(id, Number(server), origin.trim() || null);
      else {
        const [source, env] = await Promise.all([readFile(collection![0]), environment?.[0] ? readFile(environment[0]) : null]);
        if (operation !== id || closed) return;
        result = await api.previewPostman(id, source, env);
      }
      if (operation !== id || closed) { void api.cancelCollectionImport(id).catch(() => {}); return; }
      preview = result; folder = result.folder; reviewed = false; acceptOmissions = false; page = 0;
      selected.clear();
      for (const item of result.items) if (item.kind === 'request' && !item.blocked) selected.add(item.id);
      await tick(); heading?.focus();
    } catch (issue) { if (operation === id && !closed) error = describe(issue); }
    finally { if (operation === id && !closed) reading = false; }
  }

  async function back() {
    if (format === 'Postman' || !operation) { release(); chosenApi = null; server = ''; }
    preview = null; error = '';
    await tick(); (collectionInput ?? picker)?.focus();
  }

  async function changePage(next: number) {
    page = next;
    await tick(); heading?.focus();
  }

  async function publish(event: SubmitEvent) {
    event.preventDefault();
    if (!ready || publishing || !operation) return;
    error = ''; publishing = true;
    try {
      const collection = await api.importCollection(operation, {
        folder: folder.trim(), requestIds: [...selected], reviewed, acceptOmissions,
      });
      if (collection) await onimport(collection);
      else if (stopping) onclose();
    } catch (issue) {
      if (stopping && issue === 'The import was cancelled.') onclose();
      else error = describe(issue);
    } finally {
      publishing = false;
      if (stopping && !closed) { stopping = false; await back(); }
    }
  }
</script>

<Dialog.Root open={true} onOpenChange={(open) => { if (!open) close(); }}>
  <Dialog.Content class="shadcn-modal collection-import-modal motion-reduce:animate-none" showCloseButton={false}
    aria-label={title} onInteractOutside={(event) => event.preventDefault()}
    onEscapeKeydown={(event) => { event.preventDefault(); close(); }}
    onOpenAutoFocus={(event) => { event.preventDefault(); (collectionInput ?? picker)?.focus(); }}>
    <Dialog.Header heading={title} onclose={close}>
      <Dialog.Description>{preview ? preview.name : format === 'Postman' ? 'Choose a Postman Collection v2.1 export and an optional environment.' : 'Choose an OpenAPI document. Local references are read from its folder.'}</Dialog.Description>
    </Dialog.Header>
    {#if !preview}
      <form class="import-form" onsubmit={review}>
        {#if format === 'Postman'}
          <label>Collection JSON<input type="file" accept=".json,application/json" bind:this={collectionInput} bind:files={collection} disabled={reading} required /></label>
          <label>Environment JSON (optional)<input type="file" accept=".json,application/json" bind:files={environment} disabled={reading} /></label>
        {:else}
          <div class="openapi-file">
            <Button type="button" variant="outline" size="sm" bind:ref={picker} onclick={chooseOpenApi} disabled={reading}>Choose OpenAPI file</Button>
            {#if chosenApi}<span>{chosenApi.fileName}</span>{/if}
          </div>
          {#if chosenApi}
            <div class="server-field">
              <label for="openapi-server">Server</label>
              <Select.Root type="single" bind:value={server} items={serverOptions} disabled={reading} allowDeselect={false}>
                <Select.Trigger id="openapi-server" aria-label="OpenAPI server" class="w-full"><Select.Value placeholder="Choose a server" /></Select.Trigger>
                <Select.Content class="z-[60] max-h-[min(40dvh,var(--bits-select-content-available-height))]">
                  {#each serverOptions as option (option.value)}
                    <Select.Item value={option.value} label={option.label} title={option.label}>{option.label}</Select.Item>
                  {/each}
                </Select.Content>
              </Select.Root>
            </div>
            {#if chosenServer?.relative}<label>Server origin<Input bind:value={origin} disabled={reading} placeholder="https://api.example.com" /></label>{/if}
          {/if}
        {/if}
        {#if error}<p class="error" role="alert">{error}</p>{/if}
        <div class="import-actions">
          <Button variant="outline" size="sm" onclick={close}>Cancel</Button>
          <Button type="submit" size="sm" disabled={reading || !canReview}>{reading ? 'Preparing…' : 'Review import'}</Button>
        </div>
      </form>
    {:else}
      <form class="import-form" onsubmit={publish}>
        <!-- svelte-ignore a11y_no_noninteractive_tabindex (this region supports keyboard scrolling) -->
        <div class="preview-body" role="region" aria-label="Import preview" tabindex="0">
          <div class="preview-heading">
            <h3 bind:this={heading} tabindex="-1">Import preview</h3>
            <span>{preview.requestCount} {preview.requestCount === 1 ? 'request' : 'requests'} · {preview.folderCount} {preview.folderCount === 1 ? 'folder' : 'folders'}</span>
          </div>
          {#if format === 'OpenAPI' && chosenServer}<p class="preview-server">{chosenServer.relative ? origin.trim().replace(/\/$/, '') + chosenServer.url : chosenServer.url}</p>{/if}
          {#if preview.items.length}
            <div class="preview-list" role="region" aria-label="Collection items">
              {#if eligible.length}
                <label class="preview-row select-all">
                  <Checkbox aria-label="Select all compatible requests" checked={selected.size === eligible.length}
                    indeterminate={selected.size > 0 && selected.size < eligible.length} disabled={publishing}
                    onCheckedChange={(checked) => { selected.clear(); if (checked) for (const item of eligible) selected.add(item.id); }} />
                  <span>Select all compatible requests</span>
                </label>
              {/if}
              {#each preview.items.slice(firstItem, lastItem) as item (item.id)}
                <div class="preview-row" style:--depth={Math.min(6, item.path.split('/').length - 1)}>
                  {#if item.kind === 'folder'}<Folder size={14} aria-hidden="true" />
                  {:else if !item.blocked}
                    <Checkbox aria-label={`Import ${item.name} (${item.path})`} checked={selected.has(item.id)} disabled={publishing}
                      onCheckedChange={(checked) => { if (checked) selected.add(item.id); else selected.delete(item.id); }} />
                  {:else}<CircleAlert class="blocked-icon" size={14} aria-hidden="true" />{/if}
                  <div class="item-name"><span>{item.name}</span><code>{item.path}</code>{#if item.blocked}<small>{item.blocked}</small>{/if}</div>
                  {#if item.method}<span class="method">{item.method}</span>{/if}
                </div>
              {/each}
            </div>
            {#if itemCount > ITEMS_PER_PAGE}
              <nav class="preview-pages" aria-label="Collection items pages">
                <span role="status">{firstItem + 1}–{lastItem} of {itemCount}</span>
                <Button variant="outline" size="sm" disabled={page === 0} onclick={() => changePage(page - 1)}>Previous</Button>
                <Button variant="outline" size="sm" disabled={lastItem === itemCount} onclick={() => changePage(page + 1)}>Next</Button>
              </nav>
            {/if}
          {/if}
          {#if previewEnvironment || variables.length}
            <details>
              <summary>{previewEnvironment ? `Environment · ${previewEnvironment}` : 'Variables'} ({variables.length})</summary>
              <ul class="detail-list">
                {#each variables as variable}
                  <li><code>{variable.name}</code> <span>{variable.location}{variable.secret ? ' · Secret' : ''}{variable.disabled ? ' · Disabled' : ''}</span></li>
                {/each}
              </ul>
            </details>
          {/if}
          {#if preview.diagnostics.length}
            <details open>
              <summary>Import issues ({preview.diagnostics.length})</summary>
              <ul class="detail-list">
                {#each preview.diagnostics as issue}
                  <li><span>{issue.location} · {issue.severity === 'blocked' ? 'Blocked' : 'Review'}</span> {issue.message}</li>
                {/each}
              </ul>
            </details>
            <label class="confirm"><Checkbox bind:checked={acceptOmissions} aria-label="Accept the reported omissions and secret placeholders" disabled={publishing} /><span>Accept the reported omissions and secret placeholders.</span></label>
          {/if}
          <label>New folder name<Input bind:value={folder} maxlength={64} disabled={publishing} /></label>
          <label class="confirm"><Checkbox bind:checked={reviewed} aria-label="I reviewed the source files for sensitive data" disabled={publishing} /><span>I reviewed the source files for sensitive data.</span></label>
        </div>
        {#if error}<p class="error" role="alert">{error}</p>{/if}
        <div class="import-actions">
          <Button variant="outline" size="sm" onclick={back} disabled={publishing}>Back</Button>
          <Button variant="outline" size="sm" onclick={close} disabled={stopping}>{stopping ? 'Cancelling…' : 'Cancel'}</Button>
          <Button type="submit" size="sm" disabled={!ready || publishing}>{publishing ? 'Importing…' : 'Choose location and import'}</Button>
        </div>
      </form>
    {/if}
  </Dialog.Content>
</Dialog.Root>

<style>
  :global(.shadcn-modal.collection-import-modal) {
    width: min(680px, 90vw);
    max-height: min(90dvh, calc(100% - 32px));
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .import-form { display: flex; flex-direction: column; gap: 12px; min-height: 0; margin-top: 16px; font-size: 12px; }
  .preview-body { display: grid; align-content: start; gap: 12px; overflow: auto; overscroll-behavior: contain; padding: 1px 2px; }
  .preview-body:focus-visible { outline: 1px solid var(--text-muted); outline-offset: -1px; }
  .openapi-file { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .openapi-file span { overflow-wrap: anywhere; color: var(--text-secondary); }
  .server-field { display: grid; gap: 6px; }
  .preview-server { margin: 0; overflow-wrap: anywhere; color: var(--text-secondary); }
  .preview-pages { display: flex; align-items: center; gap: 6px; color: var(--text-secondary); }
  .preview-pages span { margin-inline-end: auto; }
  label { display: grid; gap: 6px; color: var(--text-secondary); }
  input[type=file] { min-width: 0; color: var(--text); padding: 6px; border: 1px solid var(--border); border-radius: 4px; }
  input[type=file]::file-selector-button { margin-inline-end: 8px; color: var(--text); background: var(--hover); border: 0; border-radius: 4px; padding: 4px 8px; }
  .preview-heading, .import-actions { display: flex; align-items: center; gap: 8px; justify-content: space-between; }
  .preview-heading h3 { font-size: 13px; margin: 0; outline: none; }
  .preview-heading span, code, small, .detail-list span { color: var(--text-secondary); }
  .preview-list, .detail-list { border: 1px solid var(--border); border-radius: 5px; }
  .preview-row { display: grid; grid-template-columns: 16px minmax(0, 1fr) auto; align-items: start; gap: 8px; border-bottom: 1px solid var(--border); padding: 6px 8px 6px calc(8px + var(--depth, 0) * 12px); }
  .preview-row:last-child { border-bottom: 0; }
  .select-all { background: var(--hover); color: var(--text); }
  .item-name { display: grid; overflow-wrap: anywhere; }
  .item-name small { font-size: 11px; }
  .preview-row :global(.blocked-icon) { color: var(--danger); }
  .method { font-size: 10px; font-weight: 600; }
  details summary { cursor: pointer; }
  .detail-list { margin: 6px 0 0; padding: 6px 10px 6px 24px; overflow-wrap: anywhere; }
  .confirm { display: flex; align-items: flex-start; gap: 8px; color: var(--text); }
  .import-actions { flex-shrink: 0; justify-content: flex-end; flex-wrap: wrap; }
</style>

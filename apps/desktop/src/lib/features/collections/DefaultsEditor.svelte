<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type Collection, type DefaultsView } from '$lib/desktop/api';
  import { draftFrom, editDraft, type Draft } from '../requests/draft';
  import { defaultsProvenance, editableDefaults } from './defaults';
  import Rows from '$lib/components/Rows.svelte';
  import AuthFields from '$lib/components/AuthFields.svelte';
  import { Button } from '$lib/components/ui/button';
  import { Check, Save, Settings2 } from '@lucide/svelte';
  import * as Tabs from '$lib/components/ui/tabs';
  let { id, collection, folder, disabled = false, pending = $bindable(true), dirty = $bindable(false), onsaved }: {
    id: string; collection: Collection; folder: string; disabled?: boolean;
    pending?: boolean; dirty?: boolean; onsaved: () => Promise<void>;
  } = $props();
  let view = $state<DefaultsView | null>(null), draft = $state<Draft | null>(null);
  let error = $state(''), sourcesError = $state(''), notice = $state(''), tab = $state('Headers');
  const readOnly = $derived(disabled || pending || collection.readOnly || !!collection.warning || (!!draft && !editableDefaults(draft.value)));
  const heading = $derived(folder ? 'Folder defaults' : 'Collection defaults');
  const headers = $derived(draft?.value.request?.headers);
  const variables = $derived(draft?.value.request?.variables);
  const rowsEditable = (rows: unknown) => rows === undefined || (Array.isArray(rows) && rows.every(row => row && !Array.isArray(row) && typeof row === 'object' && (row.name === undefined || typeof row.name === 'string') && (row.value === undefined || typeof row.value === 'string')));
  const variablesEditable = (rows: unknown) => rows === undefined || (Array.isArray(rows) && rows.every(row => row && typeof row === 'object' && !Array.isArray(row) && (row.name === undefined || typeof row.name === 'string') && (row.value?.type !== 'string' || typeof row.value.data === 'string')));
  const provenance = $derived(view && draft ? defaultsProvenance(view.ancestors, view.path, draft.value) : []);
  $effect(() => {
    if (!notice) return;
    const timeout = setTimeout(() => { notice = ''; }, 2000);
    return () => clearTimeout(timeout);
  });
  let closed = false;
  function release(revision: number | undefined) {
    if (revision) void api.releaseEditorRevision(revision).catch(e => console.warn('Defaults revision could not be released.', e));
  }
  onMount(() => {
    void reload();
    return () => { closed = true; release(draft?.revision); };
  });
  function accept(next: DefaultsView) {
    if (closed) { release(next.document.revision); return false; }
    release(draft?.revision);
    draft = draftFrom(next.document);
    view = next;
    dirty = false;
    return true;
  }
  async function reload(keepNotice = false) {
    pending = true; error = '';
    if (!keepNotice) notice = '';
    try { if (accept(await api.defaults(folder))) sourcesError = ''; }
    catch (e) { error = String(e); }
    finally { pending = false; }
  }
  export async function refreshFromDisk() {
    if (!dirty && !pending) await reload(true);
  }
  export async function refreshSources() {
    if (closed || !view) return;
    try {
      const next = await api.defaults(folder, true);
      if (!closed && view) { view.ancestors = next.ancestors; sourcesError = ''; }
    } catch {
      if (!closed) sourcesError = 'Inherited defaults could not be refreshed. Reload from disk to retry.';
    }
  }
  function edit(path: string[], value: unknown) {
    if (draft && !readOnly) {
      editDraft(draft, path, value);
      dirty = true;
      notice = '';
    }
  }
  export async function save(): Promise<boolean> {
    if (!view || !draft || readOnly || !dirty) return false;
    pending = true; error = ''; notice = '';
    try {
      const saved = view.missing ? await api.createFolderDefaults(folder, draft.edits) : await api.save(draft.revision, draft.edits);
      if (!accept({ ...view, document: saved, missing: false })) return false;
      notice = 'Defaults saved.'; await onsaved();
      return true;
    } catch (e) {
      error = `${String(e).replace(/\.$/, '')}. Your changes are preserved. Reload from disk to discard them and read the current file.`;
      return false;
    } finally { pending = false; }
  }
</script>

<div class="defaults-editor">
  <header class="workspace-tool-heading">
    <h2 tabindex="-1"><Settings2 size={14} aria-hidden="true" />{heading}</h2>
    <span title={collection.root + '/' + (folder ? folder + '/folder.yml' : 'opencollection.yml')}>{collection.name} / {folder ? `${folder}/folder.yml` : 'opencollection.yml'}</span>
  </header>
  <div class="workspace-tool-content">
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if pending && !draft}<p role="status">Loading…</p>{/if}
  {#if draft && view}
    {#if view.missing}<p>Save to create folder.yml.</p>{/if}
    {#if collection.readOnly}<p role="status">This collection is read-only.</p>{/if}
    {#if !editableDefaults(draft.value)}<p role="alert">The defaults structure is retained but cannot be edited here. Correct it in YAML and reload.</p>{/if}
    {#if draft.diagnostics.length}<p role="alert">{draft.diagnostics.join(' · ')}</p>{/if}
    <div class="config-editor"><Tabs.Root bind:value={tab} class="gap-0">
      <Tabs.List variant="line" aria-label="Defaults sections" class="config-tabs w-full justify-start border-b border-border">
        <Tabs.Trigger class="config-tab flex-none" value="Headers">Headers{#if Array.isArray(headers) && headers.length}<span class="section-count">{headers.length}</span>{/if}</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Auth">Auth</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Variables">Variables{#if Array.isArray(variables) && variables.length}<span class="section-count">{variables.length}</span>{/if}</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Sources">Sources</Tabs.Trigger>
      </Tabs.List>
      <Tabs.Content value="Headers">{#if rowsEditable(headers)}<Rows rows={headers ?? []} path={['request', 'headers']} mode="headers" disabled={readOnly} onedit={edit} />{:else}<p>These headers are retained but cannot be edited here. Correct their structure in YAML and reload.</p>{/if}</Tabs.Content>
      <Tabs.Content value="Auth"><AuthFields auth={draft.value.request?.auth} path={['request', 'auth']} idPrefix={id + '-auth'} disabled={readOnly} onedit={edit} /></Tabs.Content>
      <Tabs.Content value="Variables">{#if variablesEditable(variables)}<Rows rows={variables ?? []} path={['request', 'variables']} mode="variables" disabled={readOnly} onedit={edit} />{:else}<p>These variables are retained but cannot be edited here. Correct their structure in YAML and reload.</p>{/if}</Tabs.Content>
      <Tabs.Content value="Sources"><p>Sources run from collection to nearest folder. Local fields override inherited ones. Values are not resolved here; environment and request scopes can override these defaults.</p>
        {#if sourcesError}<p class="error" role="alert">{sourcesError}</p>{/if}
        <ul class="defaults-source-files">{#each [...view.ancestors.map(source => source.path), view.path] as path}<li>{path}{path === view.path ? ' (editing)' : ''}</li>{/each}</ul>
        {#if provenance.length}<table class="defaults-sources"><thead><tr><th>Section</th><th>Name</th><th>File</th><th>State</th></tr></thead><tbody>{#each provenance as row}<tr><td>{row.section}</td><td>{row.name}</td><td>{row.path}</td><td>{row.state}</td></tr>{/each}</tbody></table>{:else}<p>No headers, authentication or variables are configured in these scopes.</p>{/if}
        <p>A disabled local header group suppresses inheritance. A disabled variable allows the inherited variable to remain active.</p>
      </Tabs.Content>
    </Tabs.Root></div>
    <span class="sr-only" role="status">{pending ? 'Loading…' : notice}</span>
    <div class="save-actions">
      <Button variant="ghost" size="sm" onclick={() => reload()} disabled={disabled || pending}>{dirty ? 'Discard and reload' : 'Reload from disk'}</Button>
      <Button size="sm" aria-label="Save defaults" onclick={save} disabled={readOnly || !dirty}>
        {#if notice}<Check aria-hidden="true" />{:else}<Save aria-hidden="true" />{/if}Save
      </Button>
    </div>
  {:else if !pending}<Button variant="outline" onclick={() => reload()} {disabled}>Retry</Button>{/if}
  </div>
</div>

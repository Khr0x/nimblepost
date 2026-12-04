<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type Collection, type DefaultsView } from '$lib/desktop/api';
  import { draftFrom, editDraft, type Draft } from '../requests/draft';
  import { defaultsProvenance, editableDefaults } from './defaults';
  import { folderLabel } from './tree';
  import Rows from '$lib/components/Rows.svelte';
  import AuthFields from '$lib/components/AuthFields.svelte';
  import ScopedScripts from './ScopedScripts.svelte';
  import ScopedTests from './ScopedTests.svelte';
  import { Button } from '$lib/components/ui/button';
  import { Input } from '$lib/components/ui/input';
  import * as Select from '$lib/components/ui/select';
  import { Textarea } from '$lib/components/ui/textarea';
  import { Check, Database, Save, Settings2 } from '@lucide/svelte';
  import * as Tabs from '$lib/components/ui/tabs';
  let { id, collection, folder, disabled = false, pending = $bindable(true), dirty = $bindable(false), onenvironments, onsaved }: {
    id: string; collection: Collection; folder: string; disabled?: boolean;
    pending?: boolean; dirty?: boolean; onenvironments: () => void; onsaved: () => Promise<void>;
  } = $props();
  let view = $state<DefaultsView | null>(null), draft = $state<Draft | null>(null);
  let error = $state(''), sourcesError = $state(''), notice = $state(''), tab = $state('Overview');
  const readOnly = $derived(disabled || pending || collection.readOnly || !!collection.warning || (!!draft && !editableDefaults(draft.value)));
  const heading = $derived(folder ? folderLabel(folder, collection.folderNames) : collection.name);
  const headers = $derived(draft?.value.request?.headers);
  const variables = $derived(draft?.value.request?.variables);
  const requestSettings = $derived(draft?.value.request?.settings);
  const requestOptions = $derived(requestSettings?.http);
  const optionalMapping = (value: unknown) => value === undefined || (!!value && typeof value === 'object' && !Array.isArray(value));
  const optionsEditable = $derived(optionalMapping(requestSettings) && optionalMapping(requestOptions));
  const extensions = $derived(draft?.value.extensions);
  const testsEditable = $derived(optionalMapping(extensions) && optionalMapping(extensions?.nimblepost));
  const descriptionPath = $derived(['info', folder ? 'description' : 'summary']);
  const description = $derived(draft?.value.info?.[descriptionPath[1]]);
  const documentation = $derived(draft?.value.docs);
  const overviewInfoEditable = $derived(optionalMapping(draft?.value.info));
  const textContent = (value: unknown) => typeof value === 'string' ? value : '';
  function multipartText(value: unknown) {
    return value && typeof value === 'object' && 'content' in value ? value.content : value;
  }
  function editText(path: string[], original: unknown, next: string) {
    edit(typeof original === 'object' && original !== null ? [...path, 'content'] : path, next);
  }
  const numericOptions = [
    { name: 'timeout', minimum: 1, maximum: Number.MAX_SAFE_INTEGER,
      error: 'Timeout must be a positive integer in milliseconds.' },
    { name: 'maxRedirects', minimum: 0, maximum: 20,
      error: 'Maximum redirects must be an integer from 0 to 20.' },
  ] as const;
  const invalidOptions = $derived(numericOptions.filter(option => {
    const value = requestOptions?.[option.name];
    return draft?.edits.some(edit => edit.path[3] === option.name)
      && value !== 'inherit'
      && (!Number.isSafeInteger(value) || value < option.minimum || value > option.maximum);
  }));
  const redirectPolicies = [
    { value: 'inherit', label: 'Inherit' },
    { value: 'follow', label: 'Follow' },
    { value: 'stop', label: 'Do not follow' },
  ];
  const redirectPolicy = $derived(requestOptions?.followRedirects === true ? 'follow'
    : requestOptions?.followRedirects === false ? 'stop' : 'inherit');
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
  function setOption(name: 'timeout' | 'maxRedirects' | 'followRedirects', value: number | boolean | string) {
    const previous = requestOptions?.[name];
    if (!optionsEditable || previous === value || (previous === undefined && value === 'inherit')) return;
    edit(['request', 'settings', 'http', name], value);
  }
  function setNumericOption(name: 'timeout' | 'maxRedirects', text: string) {
    const value = text.trim();
    const number = Number(value);
    setOption(name, value === '' ? 'inherit' : /^\d+$/.test(value) && Number.isSafeInteger(number) ? number : value);
  }
  function numericOptionValue(name: 'timeout' | 'maxRedirects', value: unknown) {
    if (value === undefined || value === 'inherit' || (name === 'timeout' && value === 0)) return '';
    return typeof value === 'number' || typeof value === 'string' ? String(value) : '';
  }
  export async function save(): Promise<boolean> {
    if (!view || !draft || readOnly || !dirty || invalidOptions.length) return false;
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
    <h2 tabindex="-1"><Settings2 size={14} aria-hidden="true" /><span title={heading}>{heading}</span></h2>
  </header>
  <div class="workspace-tool-content">
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#each invalidOptions as option (option.name)}<p class="error" role="alert">{option.error}</p>{/each}
  {#if pending && !draft}<p role="status">Loading…</p>{/if}
  {#if draft && view}
    {#if view.missing}<p>Save to create this folder's settings file.</p>{/if}
    {#if collection.readOnly}<p role="status">This collection is read-only.</p>{/if}
    {#if !editableDefaults(draft.value)}<p role="alert">The defaults structure is retained but cannot be edited here. Correct it in YAML and reload.</p>{/if}
    {#if draft.diagnostics.length}<p role="alert">{draft.diagnostics.join(' · ')}</p>{/if}
    <div class="config-editor"><Tabs.Root bind:value={tab} class="gap-0">
      <div class="settings-tabs-scroll">
      <Tabs.List variant="line" aria-label="Settings sections" class="config-tabs min-w-max w-full justify-start border-b border-border">
        <Tabs.Trigger class="config-tab flex-none" value="Overview">Overview</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Headers">Headers{#if Array.isArray(headers) && headers.length}<span class="section-count">{headers.length}</span>{/if}</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Auth">Authorization</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Variables">Variables{#if Array.isArray(variables) && variables.length}<span class="section-count">{variables.length}</span>{/if}</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Request options">Request options</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Scripts">Scripts</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Tests">Tests</Tabs.Trigger>
        <Tabs.Trigger class="config-tab flex-none" value="Sources">Sources</Tabs.Trigger>
      </Tabs.List>
      </div>
      <Tabs.Content value="Overview">
        <div class="overview-fields">
          {#if !folder}
            <div class="overview-collection">
              <label for={id + '-version'}>Version</label>
              <Input id={id + '-version'} value={textContent(draft.value.info?.version)}
                disabled={readOnly || !overviewInfoEditable}
                oninput={(event) => edit(['info', 'version'], event.currentTarget.value)} />
              <Button variant="outline" size="sm" {disabled} onclick={onenvironments}>
                <Database aria-hidden="true" />Environments
              </Button>
            </div>
          {/if}
          <label for={id + '-description'}>Description</label>
          <Textarea id={id + '-description'} value={textContent(multipartText(description))} class="resize-y"
            disabled={readOnly || !overviewInfoEditable}
            oninput={(event) => editText(descriptionPath, description, event.currentTarget.value)} />
          <label for={id + '-docs'}>Documentation</label>
          <Textarea id={id + '-docs'} class="min-h-32 resize-y font-mono" spellcheck={false}
            value={textContent(multipartText(documentation))} disabled={readOnly}
            oninput={(event) => editText(['docs'], documentation, event.currentTarget.value)} />
        </div>
      </Tabs.Content>
      <Tabs.Content value="Headers">{#if rowsEditable(headers)}<Rows rows={headers ?? []} path={['request', 'headers']} mode="headers" disabled={readOnly} onedit={edit} />{:else}<p>These headers are retained but cannot be edited here. Correct their structure in YAML and reload.</p>{/if}</Tabs.Content>
      <Tabs.Content value="Auth"><AuthFields auth={draft.value.request?.auth} path={['request', 'auth']} idPrefix={id + '-auth'} disabled={readOnly} onedit={edit} /></Tabs.Content>
      <Tabs.Content value="Variables">{#if variablesEditable(variables)}<Rows rows={variables ?? []} path={['request', 'variables']} mode="variables" disabled={readOnly} onedit={edit} />{:else}<p>These variables are retained but cannot be edited here. Correct their structure in YAML and reload.</p>{/if}</Tabs.Content>
      <Tabs.Content value="Request options">
        {#if optionsEditable}
          <div class="request-options">
            <label for={id + '-timeout'}>Timeout (ms)</label>
            <Input id={id + '-timeout'} inputmode="numeric" placeholder="Inherit" disabled={readOnly}
              aria-invalid={invalidOptions.some(option => option.name === 'timeout')}
              value={numericOptionValue('timeout', requestOptions?.timeout)} oninput={(event) => setNumericOption('timeout', event.currentTarget.value)} />
            <label for={id + '-redirect-policy'}>Follow redirects</label>
            <Select.Root type="single" value={redirectPolicy} items={redirectPolicies} allowDeselect={false} disabled={readOnly}
              onValueChange={(value) => setOption('followRedirects', value === 'inherit' ? 'inherit' : value === 'follow')}>
              <Select.Trigger id={id + '-redirect-policy'} class="w-full"><Select.Value /></Select.Trigger>
              <Select.Content>
                {#each redirectPolicies as option}<Select.Item value={option.value} label={option.label}>{option.label}</Select.Item>{/each}
              </Select.Content>
            </Select.Root>
            <label for={id + '-max-redirects'}>Maximum redirects</label>
            <Input id={id + '-max-redirects'} inputmode="numeric" placeholder="Inherit" disabled={readOnly}
              aria-invalid={invalidOptions.some(option => option.name === 'maxRedirects')}
              value={numericOptionValue('maxRedirects', requestOptions?.maxRedirects)} oninput={(event) => setNumericOption('maxRedirects', event.currentTarget.value)} />
          </div>
          <p>Redirects stay on the original origin.</p>
        {:else}
          <p role="alert">These request options are retained but cannot be edited here. Correct their structure in YAML and reload.</p>
        {/if}
      </Tabs.Content>
      <Tabs.Content value="Scripts">
        <ScopedScripts {id} scripts={draft.value.request?.scripts} disabled={readOnly} onedit={edit} />
      </Tabs.Content>
      <Tabs.Content value="Tests">
        {#if testsEditable}
          <ScopedTests assertions={extensions?.nimblepost?.assertions} disabled={readOnly} onedit={edit} />
        {:else}
          <p role="alert">This assertion structure must be edited in YAML.</p>
        {/if}
      </Tabs.Content>
      <Tabs.Content value="Sources"><p>Sources run from collection to nearest folder. Local fields override inherited ones. Values are not resolved here; environment and request scopes can override these defaults.</p>
        {#if sourcesError}<p class="error" role="alert">{sourcesError}</p>{/if}
        <ul class="defaults-source-files" aria-label="Source files">
          {#each view.ancestors as source}<li>{source.path}</li>{/each}
          <li title={view.document.filePath}><strong>{view.path}</strong> {view.missing ? '(created on save)' : '(editing)'}</li>
        </ul>
        {#if provenance.length}<table class="defaults-sources"><thead><tr><th>Section</th><th>Name</th><th>File</th><th>State</th></tr></thead><tbody>{#each provenance as row}<tr><td>{row.section}</td><td>{row.name}</td><td>{row.path}</td><td>{row.state}</td></tr>{/each}</tbody></table>{:else}<p>No request defaults are configured in these scopes.</p>{/if}
        <p>A disabled local header group suppresses inheritance. A disabled variable allows the inherited variable to remain active.</p>
      </Tabs.Content>
    </Tabs.Root></div>
    <span class="sr-only" role="status">{pending ? 'Loading…' : notice}</span>
    <div class="save-actions">
      <Button variant="ghost" size="sm" onclick={() => reload()} disabled={disabled || pending}>{dirty ? 'Discard and reload' : 'Reload from disk'}</Button>
      <Button size="sm" aria-label="Save defaults" onclick={save} disabled={readOnly || !dirty || !!invalidOptions.length}>
        {#if notice}<Check aria-hidden="true" />{:else}<Save aria-hidden="true" />{/if}Save
      </Button>
    </div>
  {:else if !pending}<Button variant="outline" onclick={() => reload()} {disabled}>Retry</Button>{/if}
  </div>
</div>

<style>
  .workspace-tool-heading h2 { min-width: 0; flex-shrink: 1; }
  h2 > :global(svg) { flex: none; }
  h2 > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .settings-tabs-scroll { overflow-x: auto; }
  .overview-fields { display: grid; gap: 8px; max-width: 720px; padding-block: 14px; }
  .overview-collection { display: grid; grid-template-columns: auto minmax(0, 160px) max-content; align-items: center; gap: 10px; padding-bottom: 6px; }
  .overview-fields label { color: var(--text-secondary); font-size: 12px; }
  .request-options { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 144px); align-items: center; gap: 10px 16px; max-width: 340px; padding-block: 14px 4px; }
  .request-options label { color: var(--text-secondary); font-size: 12px; }
</style>

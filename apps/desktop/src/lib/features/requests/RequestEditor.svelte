<script lang="ts">
  import type { DraftLocation } from '$lib/desktop/api';
  import { tick, untrack } from 'svelte';
  import { Ellipsis, FileUp } from '@lucide/svelte';
  import ScopedScripts from '../collections/ScopedScripts.svelte';
  import ScopedTests from '../collections/ScopedTests.svelte';
  import HttpOptions from './HttpOptions.svelte';
  import { httpOptionPath, numericOptions, optionalMapping } from './http-options';
  import { buttonVariants } from '$lib/components/ui/button';
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu';
  import Rows from '$lib/components/Rows.svelte';
  import { api, type DefaultsSource, type VariablePreview } from '$lib/desktop/api';
  import type { Config } from './draft';
  import AuthFields from '$lib/components/AuthFields.svelte';
  import { Textarea } from '$lib/components/ui/textarea';
  import { Button } from '$lib/components/ui/button';
  import * as Select from '$lib/components/ui/select';
  import * as Tabs from '$lib/components/ui/tabs';
  let { value, requestId, bodyEditorReset = 0, disabled = false, inert = false, onedit, variables = [], variableIssue = '', variablesLoading = false,
    providedSecrets = [], tab = $bindable('Params'), sourceRoot, requestPath, draftLocation, sourceVersion, visible, invalidOptions, onvariableedit }: {
    value: Config; requestId: number; bodyEditorReset?: number; disabled?: boolean; inert?: boolean;
    onedit: (path: string[], value: unknown) => void; variables?: VariablePreview[]; variableIssue?: string; variablesLoading?: boolean; providedSecrets?: string[];
    tab?: string; sourceRoot: string | null; requestPath: string; draftLocation?: DraftLocation; sourceVersion: number; visible: boolean;
    invalidOptions: readonly (typeof numericOptions)[number][];
    onvariableedit: (name: string, value: string) => void;
  } = $props();
  let editorAttempt = $state(0), width = $state(0);
  let bodyFile: HTMLInputElement;
  let fileNotice = $state<{ request: number; reset: number; message: string; error: boolean } | null>(null);
  let importGeneration = 0;
  const sourceKey = $derived(JSON.stringify([sourceRoot, requestPath, draftLocation, sourceVersion]));
  let loadedSources = $state<{ key: string; rows: DefaultsSource[] | null } | null>(null);
  let sourceAttempt = $state(0);
  const sources = $derived(!sourceRoot ? [] : loadedSources?.key === sourceKey ? loadedSources.rows : undefined);
  const inheritedTestCount = $derived(sources?.reduce((count, scope) => count + scope.tests.length, 0) ?? 0);
  const scriptPath = ['runtime', 'scripts'];
  const assertionPath = ['runtime', 'assertions'];

  $effect(() => {
    if (!visible || !sourceRoot || !['Scripts', 'Tests', 'Settings'].includes(tab) || disabled || inert) return;
    const key = sourceKey;
    sourceAttempt;
    if (untrack(() => loadedSources?.key === key)) return;
    const path = requestPath || null;
    let current = true;
    void api.requestSources(path, draftLocation).then(rows => {
      if (current) loadedSources = { key, rows };
    }).catch(() => { if (current) loadedSources = { key, rows: null }; });
    return () => { current = false; };
  });
  function retrySources() {
    loadedSources = null;
    sourceAttempt++;
  }
  async function addVariable(name: string) {
    if (disabled || inert) return;
    const rows = Array.isArray(value.runtime?.variables) ? value.runtime.variables : [];
    if (name) onedit(['runtime', 'variables'], [...rows, { name, value: '' }]);
    tab = 'Variables';
    await tick();
    document.querySelector<HTMLInputElement>(`input[aria-label="variables ${name ? 'value' : 'name'} ${rows.length + 1}"]`)?.focus();
  }
  const bodyType = $derived(value.http?.body?.type ?? 'none');
  const bodyData = $derived(typeof value.http?.body?.data === 'string' ? value.http.body.data : '');
  const bodyTypes = ['none', 'json', 'text', 'xml'];
  const bodyOptions = $derived([...(!bodyTypes.includes(bodyType) ? [{ value: bodyType, label: `${bodyType} (retained)` }] : []), ...bodyTypes.map(value => ({ value, label: value }))]);
  const sections = $derived([
    { name: 'Params', count: value.http?.params?.length ?? 0 },
    { name: 'Auth', label: 'Authorization', count: 0 },
    { name: 'Headers', count: value.http?.headers?.length ?? 0 },
    { name: 'Body', count: 0 },
    { name: 'Variables', count: value.runtime?.variables?.length ?? 0 },
    { name: 'Scripts', count: 0 },
    { name: 'Tests', count: 0 },
    { name: 'Settings', count: 0 },
  ]);
  const tabLimit = $derived(width === 0 || width >= 620 ? sections.length
    : width >= 520 ? 6 : width >= 445 ? 5 : width >= 365 ? 4 : width >= 255 ? 2 : 1);
  const overflow = $derived(sections.slice(tabLimit));
  const visibleSections = $derived(sections.filter((section, index) => index < tabLimit || section.name === tab));
  function setBody(type: string) {
    fileNotice = null;
    if (type === 'none') onedit(['http', 'body'], null);
    else if (['json', 'text', 'xml'].includes(bodyType)) onedit(['http', 'body', 'type'], type);
    else onedit(['http', 'body'], { type, data: '' });
  }

  async function loadBodyFile(event: Event) {
    const field = event.currentTarget as HTMLInputElement;
    const file = field.files?.[0];
    field.value = '';
    if (!file || disabled || inert || !bodyTypes.includes(bodyType)) return;
    const generation = ++importGeneration, request = requestId, reset = bodyEditorReset;
    const originalBody = value.http?.body, originalType = bodyType, originalData = bodyData;
    const isCurrent = () => generation === importGeneration && request === requestId && reset === bodyEditorReset
      && visible && !disabled && !inert && tab === 'Body' && originalBody === value.http?.body
      && originalType === bodyType && originalData === bodyData;
    fileNotice = null;
    if (file.size > 1024 * 1024) {
      fileNotice = { request, reset, message: 'Choose a UTF-8 text file up to 1 MiB.', error: true };
      return;
    }
    try {
      const data = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
      if (data.includes('\0')) throw new Error('Expected UTF-8 text');
      if (!isCurrent()) return;
      const suffix = file.name.split('.').at(-1)?.toLowerCase() ?? '';
      const type = originalType !== 'none' ? originalType : ['json', 'xml'].includes(suffix) ? suffix : 'text';
      onedit(['http', 'body'], { ...(optionalMapping(originalBody) ? originalBody : {}), type, data });
      fileNotice = { request, reset, message: 'File loaded into the body.', error: false };
    } catch {
      if (isCurrent()) fileNotice = { request, reset, message: 'Could not read this file as UTF-8 text.', error: true };
    }
  }
</script>

<section class="config-editor" aria-label="Request configuration" {inert} bind:clientWidth={width}>
  <Tabs.Root bind:value={tab} class="gap-0">
  <div class="request-section-bar">
    <Tabs.List variant="line" aria-label="Request sections" class="config-tabs min-w-0 justify-start overflow-x-auto">
      {#each visibleSections as section (section.name)}
        <Tabs.Trigger class="config-tab flex-none" value={section.name}>{section.label ?? section.name}{#if section.count}<span class="section-count">{section.count > 99 ? '99+' : section.count}</span>{/if}</Tabs.Trigger>
      {/each}
    </Tabs.List>
    {#if overflow.length}
      <DropdownMenu.Root>
        <DropdownMenu.Trigger class={buttonVariants({ variant: 'ghost', size: 'icon-sm', class: 'shrink-0' })}
          aria-label="More request tabs" title="More request tabs"><Ellipsis aria-hidden="true" /></DropdownMenu.Trigger>
        <DropdownMenu.Content class="tree-menu" align="end">
          <DropdownMenu.RadioGroup value={tab} onValueChange={(value) => tab = value}>
            {#each overflow as section (section.name)}
              <DropdownMenu.RadioItem closeOnSelect class="tree-menu-item" value={section.name}>{section.label ?? section.name}</DropdownMenu.RadioItem>
            {/each}
          </DropdownMenu.RadioGroup>
        </DropdownMenu.Content>
      </DropdownMenu.Root>
    {/if}
  </div>
  {#if sources === null && ['Scripts', 'Tests', 'Settings'].includes(tab)}
    <div class="source-issue"><p>Inherited configuration could not be loaded.</p><Button variant="ghost" size="sm" {disabled} onclick={retrySources}>Retry</Button></div>
  {/if}
  <Tabs.Content value="Params">
    <h3 class="query-heading">Query params</h3>
    <Rows {variables} {onvariableedit} rows={value.http?.params ?? []} path={['http', 'params']} mode="params" rowOptions {disabled} {onedit} />
  </Tabs.Content>
  <Tabs.Content value="Headers"><Rows {variables} {onvariableedit} rows={value.http?.headers ?? []} path={['http', 'headers']} mode="headers" rowOptions {disabled} {onedit} /></Tabs.Content>
  <Tabs.Content value="Variables"><Rows {variables} {onvariableedit} rows={value.runtime?.variables ?? []} path={['runtime', 'variables']} mode="variables" rowOptions {disabled} {onedit} /></Tabs.Content>
  <Tabs.Content value="Body">
    <div class="editor-fields"><div class="editor-select"><label for="request-body-type">Body type</label><Select.Root type="single" value={bodyType} items={bodyOptions} allowDeselect={false} {disabled} onValueChange={setBody}><Select.Trigger id="request-body-type" aria-label="Body type"><Select.Value /></Select.Trigger><Select.Content>{#each bodyOptions as option}<Select.Item value={option.value} label={option.label}>{option.label}</Select.Item>{/each}</Select.Content></Select.Root></div>
    <input type="file" hidden bind:this={bodyFile} onchange={loadBodyFile} />
    <Button variant="ghost" size="sm" disabled={disabled || !bodyTypes.includes(bodyType)}
      onclick={() => bodyFile.click()}><FileUp aria-hidden="true" />{bodyData ? 'Replace from file' : 'Load from file'}</Button>
    {#if fileNotice?.request === requestId && fileNotice.reset === bodyEditorReset}
      <p role={fileNotice.error ? 'alert' : 'status'}>{fileNotice.message}</p>
    {/if}
    {#if tab === 'Body' && ['json', 'text', 'xml'].includes(bodyType)}
      {#key `${requestId}:${bodyEditorReset}:${editorAttempt}`}
        {#await import('./BodyEditor.svelte')}
          <Textarea class="min-h-32 font-mono" aria-label="Request body" value={bodyData} {disabled} spellcheck="false" oninput={(e) => onedit(['http', 'body', 'data'], e.currentTarget.value)} />
        {:then editor}
          <editor.default value={bodyData} {bodyType} {disabled} {variables} {providedSecrets} {variableIssue} {variablesLoading}
            {onvariableedit} onaddvariable={addVariable} onchange={(text) => onedit(['http', 'body', 'data'], text)} />
        {:catch}
          <p role="alert">Could not load the body editor. <Button variant="outline" size="sm" onclick={() => editorAttempt++}>Retry editor</Button></p>
          <Textarea class="min-h-32 font-mono" aria-label="Request body" value={bodyData} {disabled} spellcheck="false" oninput={(e) => onedit(['http', 'body', 'data'], e.currentTarget.value)} />
        {/await}
      {/key}
      {#if variableIssue}<p role="status">{variableIssue}</p>{/if}
    {:else if bodyType !== 'none' && !['json', 'text', 'xml'].includes(bodyType)}<p>This body is retained. Select a supported type to replace it.</p>{/if}</div>
</Tabs.Content>
  <Tabs.Content value="Auth">
    <AuthFields auth={value.http?.auth} path={['http', 'auth']} {disabled} {variables} {onvariableedit} {onedit} />
  </Tabs.Content>
  <Tabs.Content value="Scripts" class="request-scope">
    {#if optionalMapping(value.runtime)}
      <ScopedScripts id={'request-' + requestId} scripts={value.runtime?.scripts}
        path={scriptPath} {sources} {disabled} {onedit} />
    {:else}
      <p role="alert">This script structure must be edited in YAML.</p>
    {/if}
  </Tabs.Content>
  <Tabs.Content value="Tests" class="request-scope">
    {@const inheritedAssertions = sources?.filter(source => source.tests.some(test => !test.disabled)) ?? []}
    {#if inheritedAssertions.length}
      <p class="inherited-sources">Inherited assertions from {inheritedAssertions.map(source => source.path).join(', ')}</p>
    {/if}
    {#if optionalMapping(value.runtime)}
      <ScopedTests assertions={value.runtime?.assertions} path={assertionPath}
        inheritedCount={inheritedTestCount} {disabled} {onedit} />
      <div class="test-script-editor">
        <ScopedScripts id={'request-' + requestId} scripts={value.runtime?.scripts}
          path={scriptPath} testHook {sources} {disabled} {onedit} />
      </div>
    {:else}
      <p role="alert">This test structure must be edited in YAML.</p>
    {/if}
  </Tabs.Content>
  <Tabs.Content value="Settings">
    {#if optionalMapping(value.settings)}
      <HttpOptions id={'request-' + requestId} settings={value.settings} path={httpOptionPath}
        invalid={invalidOptions} sources={sources ?? undefined} {disabled} {onedit} />
    {:else}
      <p role="alert">These request options must be edited in YAML.</p>
    {/if}
  </Tabs.Content>
  </Tabs.Root>
</section>

<style>
  .request-section-bar { display: flex; align-items: center; border-bottom: 1px solid var(--border); }
  .query-heading { margin-top: 12px; font-size: 12px; font-weight: 500; }
  .config-editor :global(.request-scope) { padding-block: 12px; }
  .config-editor :global(.request-scope p), .source-issue p { color: var(--text-secondary); font-size: 11px; }
  .inherited-sources { padding-bottom: 8px; overflow-wrap: anywhere; }
  .test-script-editor { border-top: 1px solid var(--border); margin-top: 10px; }
  .source-issue { display: flex; align-items: center; gap: 4px; }
</style>

<script lang="ts">
  import { Popover, Tooltip } from 'bits-ui';
  import { tick } from 'svelte';
  import { Ban, Check, ChevronRight, Copy, Database, Download, FileInput, FileText, Palette, Pencil, Plus, Save, Search, Shield, Trash2 } from '@lucide/svelte';
  import * as Collapsible from '$lib/components/ui/collapsible';
  import * as ContextMenu from '$lib/components/ui/context-menu';
  import Rows from '$lib/components/Rows.svelte';
  import SecretValue from './SecretValue.svelte';
  import { Button } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import { environmentColor, palette } from './appearance';
  import { Input } from '$lib/components/ui/input';
  import type { Collection, DotenvFile, FieldEdit } from '$lib/desktop/api';
  import type { Draft } from '$lib/features/requests/draft';

  let { collection, editingEnvironment, requestEnvironment, draft, active, editableSecrets, providedSecrets, onsecretedit, protectedEnvironment, onprotect, onduplicate, ondelete, onexport, onimport,
    attachedEnvFiles, selectedEnvFile, activeDotenvId, canActivateRequest, onactivate, onusefile, onselectfile, onaddfile, onimportfile,
    disabled = false, saved = false, exported = false, error = '', onselect, oncreate, onsave, ondiscard, onedit }: {
    collection: Collection; editingEnvironment: string; requestEnvironment: string; draft: Draft | null;
    active: boolean; editableSecrets: string[]; providedSecrets: string[]; onsecretedit: (name: string, value: string) => void;
    protectedEnvironment: boolean; onprotect: (enabled: boolean) => void;
    onduplicate: (name: string) => void; ondelete: (name: string) => void;
    onexport: (name: string, trigger: HTMLElement) => void; onimport: (trigger: HTMLElement) => void;
    attachedEnvFiles: DotenvFile[]; selectedEnvFile: DotenvFile | null; activeDotenvId: number | null;
    canActivateRequest: boolean; onactivate: (name: string) => Promise<void>; onusefile: (id: number) => void;
    onselectfile: (file: DotenvFile) => void; onaddfile: (trigger: HTMLElement) => void; onimportfile: (file: DotenvFile) => void;
    disabled?: boolean; saved?: boolean; exported?: boolean; error?: string;
    onselect: (name: string) => Promise<void>; oncreate: () => void;
    onsave: () => void; ondiscard: () => void; onedit: (path: string[], value: unknown, ...related: FieldEdit[]) => string | undefined;
  } = $props();
  const listId = $props.id();
  let query = $state('');
  let environmentsOpen = $state(true);
  let envFilesOpen = $state(true);
  let variableQuery = $state('');
  let filter = $state<'All' | 'Variables' | 'Secrets' | 'External'>('All');
  let colorPickerOpen = $state(false);
  let colorPicker = $state<HTMLDivElement | null>(null);
  let colorTrigger = $state<HTMLButtonElement | null>(null);
  const matches = (name: string) => name.toLocaleLowerCase().includes(variableQuery.trim().toLocaleLowerCase());
  const rowFilter = $derived(filter === 'All' && !variableQuery.trim() ? undefined :
    (row: Record<string, any>) => matches(row.name ?? '')
      && (filter === 'All' || (filter === 'Secrets' ? !!row.secret : !row.secret)));
  const external = $derived(draft?.value.externalSecrets);
  const externalRows = $derived((external?.variables ?? []).filter((row: { name: string; disabled?: boolean }) =>
    matches(row.name)));
  $effect(() => { editingEnvironment; variableQuery = ''; filter = 'All'; colorPickerOpen = false; });
  let rejectedEdit = $state(0);
  function edit(path: string[], value: unknown, ...related: FieldEdit[]) {
    if (onedit(path, value, ...related)) rejectedEdit++;
  }
  let nameInput = $state<HTMLInputElement | null>(null);
  const environments = $derived(collection.environments.filter(name => name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())));
  const readOnly = $derived(disabled || collection.readOnly || !!collection.warning);
  const actionsDisabled = $derived(readOnly || !!draft?.edits.length);
  const color = $derived(environmentColor(draft?.value.color));
  const paletteColor = $derived(palette.find(([, value]) => value === color?.toLowerCase()));
  const colorName = $derived(paletteColor?.[0] ?? (color ? 'Custom color' : 'No color'));

  $effect(() => { if (!active || readOnly) colorPickerOpen = false; });

  function openEnvironmentMenu(event: KeyboardEvent) {
    if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
    event.preventDefault();
    const trigger = event.currentTarget as HTMLElement;
    const rect = trigger.getBoundingClientRect();
    trigger.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: rect.left, clientY: rect.bottom }));
  }

  function chooseColor(value: string | null) {
    if (value?.toLowerCase() !== color?.toLowerCase()) onedit(['color'], value);
    colorPickerOpen = false;
  }
</script>

{#snippet swatch(label: string, value: string | null)}
  <Button variant="ghost" size="icon-sm" aria-label={label} title={label} disabled={readOnly}
    aria-pressed={value?.toLowerCase() === color?.toLowerCase()} onclick={() => chooseColor(value)}>
    {#if value}<span class="environment-swatch" style:background-color={value}></span>
    {:else}<Ban aria-hidden="true" />{/if}
  </Button>
{/snippet}

<section class="environment-manager" aria-labelledby="environment-manager-heading">
  <header class="workspace-tool-heading">
    <h2 id="environment-manager-heading" tabindex="-1"><Database size={14} aria-hidden="true" />Environments</h2>
    <span title={collection.root}>{collection.name}</span>
    {#if collection.readOnly}<span class="environment-read-only">Read-only</span>{/if}
  </header>
  <nav class="environment-sidebar" aria-label={`Environments in ${collection.name}`}>
    <Collapsible.Root bind:open={environmentsOpen} class="environment-sidebar-section">
      <div class="environment-section-heading">
        <Collapsible.Trigger class="environment-section-toggle">
          <ChevronRight size={13} aria-hidden="true" />Environments
        </Collapsible.Trigger>
        <div class="environment-section-actions">
          <Button id="create-managed-environment" variant="ghost" size="icon-sm" aria-label="New environment" title="New environment"
            disabled={actionsDisabled} onclick={() => { environmentsOpen = true; oncreate(); }}><Plus aria-hidden="true" /></Button>
          <Button variant="ghost" size="icon-sm" aria-label="Import environment" title="Import environment from YAML"
            disabled={actionsDisabled} onclick={(event) => { environmentsOpen = true; onimport(event.currentTarget); }}><FileInput aria-hidden="true" /></Button>
          <Button variant="ghost" size="icon-sm" aria-label="Export selected environment" title="Export selected environment"
            disabled={disabled || !editingEnvironment || !!selectedEnvFile} onclick={(event) => onexport(editingEnvironment, event.currentTarget)}><Download aria-hidden="true" /></Button>
        </div>
      </div>
      <Collapsible.Content>
        <div class="environment-search"><Search size={14} aria-hidden="true" /><Input type="search" aria-label="Search environments" placeholder="Search environments…" bind:value={query} /></div>
        <ul class="environment-list">
          {#each environments as name (name)}
            {@const isCurrent = canActivateRequest && name === requestEnvironment}
            {@const rowId = listId + '-' + encodeURIComponent(name)}
            <li class="environment-list-row" class:has-activation={canActivateRequest}>
              <ContextMenu.Root>
                <ContextMenu.Trigger id={rowId} {disabled} onkeydown={openEnvironmentMenu}>
                  {#snippet child({ props })}
                    <Button {...props} tabindex={0} variant="ghost" class="environment-list-item" aria-current={!selectedEnvFile && name === editingEnvironment ? 'page' : undefined}
                      title={isCurrent ? name + ' · Active for current request' : name} {disabled} onclick={() => onselect(name)}>
                      {#if environmentColor(collection.environmentColors?.[name])}<span class="environment-color-dot" style:background-color={environmentColor(collection.environmentColors?.[name])}></span>{/if}
                      <span class="environment-list-name">{name}</span>
                    </Button>
                  {/snippet}
                </ContextMenu.Trigger>
                <ContextMenu.Content class="tree-menu" aria-label={name + ' actions'}>
                  <ContextMenu.Item class="tree-menu-item" onSelect={() => onselect(name)}><Pencil aria-hidden="true" />Edit</ContextMenu.Item>
                  <ContextMenu.Item class="tree-menu-item" disabled={actionsDisabled} onSelect={() => onduplicate(name)}><Copy aria-hidden="true" />Duplicate…</ContextMenu.Item>
                  <ContextMenu.Item class="tree-menu-item" onSelect={() => {
                    const row = document.getElementById(rowId);
                    if (row) onexport(name, row);
                  }}><Download aria-hidden="true" />Export…</ContextMenu.Item>
                  <ContextMenu.Separator class="tree-menu-separator" />
                  <ContextMenu.Item class="tree-menu-item" variant="destructive" disabled={actionsDisabled} onSelect={() => ondelete(name)}><Trash2 aria-hidden="true" />Delete…</ContextMenu.Item>
                </ContextMenu.Content>
              </ContextMenu.Root>
              {#if canActivateRequest}
                <Button variant="ghost" size="icon-xs" class="environment-list-activate"
                  aria-label={isCurrent ? `${name} is active for the current request` : `Use ${name} for current request`}
                  title={isCurrent ? 'Active for current request' : 'Use for current request'}
                  aria-current={isCurrent ? 'true' : undefined}
                  aria-disabled={isCurrent || disabled || !!collection.warning}
                  onclick={() => { if (!isCurrent && !disabled && !collection.warning) void onactivate(name); }}>
                  <Check aria-hidden="true" />
                </Button>
              {/if}
            </li>
          {/each}
        </ul>
        {#if collection.environments.length && !environments.length}<p class="environment-list-empty">No environments match your search.</p>{/if}
      </Collapsible.Content>
    </Collapsible.Root>
    <Collapsible.Root bind:open={envFilesOpen} class="environment-sidebar-section">
      <div class="environment-section-heading">
        <Collapsible.Trigger class="environment-section-toggle">
          <ChevronRight size={13} aria-hidden="true" />.env Files <span class="section-count">{attachedEnvFiles.length}</span>
        </Collapsible.Trigger>
        <Button variant="ghost" size="icon-sm" aria-label="Add .env file" title="Add .env file" {disabled}
          onclick={(event) => { envFilesOpen = true; onaddfile(event.currentTarget); }}><Plus aria-hidden="true" /></Button>
      </div>
      <Collapsible.Content>
        {#if attachedEnvFiles.length}
          <ul class="environment-list">
            {#each attachedEnvFiles as file (file.path)}
              <li>
                <Button variant="ghost" class="environment-list-item" title={file.path} aria-current={selectedEnvFile?.path === file.path ? 'page' : undefined}
                  {disabled} onclick={() => onselectfile(file)}>
                  <FileText size={13} aria-hidden="true" /><span class="environment-list-name">{file.name}</span>
                  {#if activeDotenvId === file.id}<Check size={14} aria-label="Active for current request" />{/if}
                </Button>
              </li>
            {/each}
          </ul>
        {:else}
          <p class="environment-list-empty">No .env files</p>
        {/if}
      </Collapsible.Content>
    </Collapsible.Root>
  </nav>
  <div class="environment-details">
    {#if error}<div class="error" role="alert">{error}</div>{/if}
    {#if selectedEnvFile}
      <div class="environment-editor-heading environment-toolbar">
        <FileText size={14} aria-hidden="true" />
        <h3 class="env-file-name" title={selectedEnvFile.path}>{selectedEnvFile.name}</h3>
        <div class="env-file-actions">
          <Button variant="ghost" size="sm" disabled={actionsDisabled || !selectedEnvFile.keys.length}
            onclick={() => { if (selectedEnvFile) onimportfile(selectedEnvFile); }}><FileInput aria-hidden="true" />Import declarations</Button>
          <Button variant="outline" size="sm" disabled={disabled || !canActivateRequest || activeDotenvId === selectedEnvFile.id}
            onclick={() => { if (selectedEnvFile) onusefile(selectedEnvFile.id); }}>
            {activeDotenvId === selectedEnvFile.id ? 'Active for current request' : 'Use for current request'}
          </Button>
        </div>
      </div>
      {#if selectedEnvFile.keys.length}
        <ul class="env-file-keys" aria-label=".env variable names">
          {#each selectedEnvFile.keys as key (key)}<li><code>{key}</code></li>{/each}
        </ul>
      {:else}<p class="secret-state">No variables in this file.</p>{/if}
    {:else if draft}
      <Tooltip.Provider delayDuration={350}>
        <div class="environment-editor-heading environment-toolbar">
          <Database size={14} aria-hidden="true" />
          <div class="environment-name-field" data-name={draft.value.name}>
            {#key rejectedEdit}
            <Input bind:ref={nameInput} class="environment-name" aria-label="Environment name" value={draft.value.name}
              disabled={readOnly} oninput={(event) => edit(['name'], event.currentTarget.value)} />
            {/key}
          </div>
          <Tooltip.Root>
            <Tooltip.Trigger disabled={readOnly}>
              {#snippet child({ props })}
                <Button {...props} variant="ghost" size="icon-xs" aria-label="Rename environment" disabled={readOnly} onclick={() => nameInput?.focus()}>
                  <Pencil aria-hidden="true" />
                </Button>
              {/snippet}
            </Tooltip.Trigger>
            <Tooltip.Portal>
              <Tooltip.Content class="environment-tooltip" side="top" sideOffset={4}>Rename environment</Tooltip.Content>
            </Tooltip.Portal>
          </Tooltip.Root>
          <div class="environment-heading-controls">
            <div class="environment-actions" role="group" aria-label="Environment actions">
              <Button variant="ghost" size="icon-sm" aria-label="Duplicate environment" title="Duplicate environment"
                disabled={actionsDisabled} onclick={() => onduplicate(editingEnvironment)}><Copy aria-hidden="true" /></Button>
              <Popover.Root bind:open={colorPickerOpen}>
                <Popover.Trigger bind:ref={colorTrigger} disabled={readOnly}>
                  {#snippet child({ props })}
                    <Button {...props} variant="ghost" size="icon-sm" aria-label="Environment color" title={`Environment color · ${colorName}`} disabled={readOnly}>
                      <Palette color={paletteColor?.[1]} aria-hidden="true" />
                    </Button>
                  {/snippet}
                </Popover.Trigger>
                <Popover.Portal>
                  <Popover.Content bind:ref={colorPicker} align="start" sideOffset={6} collisionPadding={8} hideWhenDetached
                    class="tree-menu" role="dialog" aria-label="Environment colors"
                    onOpenAutoFocus={async (event) => {
                      event.preventDefault();
                      await tick();
                      requestAnimationFrame(() => {
                        if (colorPickerOpen) colorPicker?.querySelector<HTMLButtonElement>('button[aria-pressed="true"]')?.focus({ preventScroll: true });
                      });
                    }}
                    onCloseAutoFocus={async (event) => {
                      event.preventDefault();
                      await tick();
                      if (active && !readOnly) colorTrigger?.focus({ preventScroll: true });
                    }}>
                    <div class="environment-swatches">
                      {@render swatch('No color', null)}
                      {#each palette as [label, value] (value)}{@render swatch(label, value)}{/each}
                      {#if color && !paletteColor}{@render swatch('Custom color', color)}{/if}
                    </div>
                  </Popover.Content>
                </Popover.Portal>
              </Popover.Root>
              <Button variant="ghost" size="icon-sm" aria-label="Delete environment" title="Delete environment"
                disabled={actionsDisabled} onclick={() => ondelete(editingEnvironment)}><Trash2 aria-hidden="true" /></Button>
            </div>
            <label class="environment-protection" title="Confirm the destination before sending from this desktop">
              <Checkbox checked={protectedEnvironment} {disabled} onCheckedChange={(checked) => onprotect(checked)} />
              <Shield size={14} aria-hidden="true" />Protected
            </label>
          </div>
        </div>
        <section class="config-editor" aria-label="Environment variables">
          <div class="environment-toolbar">
            <div class="environment-variable-types" role="group" aria-label="Variable type">
              {#each ['All', 'Variables', 'Secrets', 'External'] as option}
                <Button type="button" size="sm" class="px-1.5" variant={filter === option ? 'secondary' : 'ghost'} aria-pressed={filter === option}
                  onclick={() => filter = option as typeof filter}>{option}</Button>
              {/each}
            </div>
            <div class="environment-variable-search">
              <Search size={14} aria-hidden="true" />
              <Input type="search" aria-label="Search variables" placeholder="Search variables…" bind:value={variableQuery} />
            </div>
          </div>
          {#if filter === 'External'}
            {#if external}<p class="secret-state">{external.type} · Provider unavailable</p>{/if}
            {#if externalRows.length}
              <ul class="environment-externals">{#each externalRows as row}
                <li>{row.name}{row.disabled ? ' · Disabled' : ' · Unresolved'}</li>
              {/each}</ul>
            {:else}<p class="secret-state">{external ? 'No external references match.' : 'No external sources configured.'}</p>{/if}
          {:else}
            {#if rowFilter && !(draft.value.variables ?? []).some(rowFilter)}<p class="secret-state">No variables match.</p>{/if}
          {#key rejectedEdit}
          <Rows rows={draft.value.variables ?? []} path={['variables']} mode="variables" environment disabled={readOnly} {rowFilter} onedit={edit}>
            {#snippet secretValue(name, rowDisabled)}
              {#if rowDisabled}<span class="secret-state">Disabled</span>
              {:else if !editableSecrets.includes(name)}<span class="secret-state">Save environment to set</span>
              {:else if active}
                {#key `${editingEnvironment}:${name}`}
                  <SecretValue {name} configured={providedSecrets.includes(name)} disabled={disabled || !!collection.warning}
                    onsave={(value) => onsecretedit(name, value)} />
                {/key}
              {/if}
            {/snippet}
          </Rows>
          {/key}
          {/if}
        </section>
      </Tooltip.Provider>
      <span class="sr-only" role="status">{saved ? 'Environment saved.' : exported ? 'Environment exported.' : ''}</span>
      <div class="save-actions">
        <Button size="sm" aria-label="Save environment" onclick={onsave} disabled={readOnly || !draft.edits.length}>
          {#if saved}<Check aria-hidden="true" />{:else}<Save aria-hidden="true" />{/if}Save
        </Button>
        <Button variant="ghost" size="sm" aria-label="Discard environment changes" onclick={ondiscard} disabled={disabled || !draft.edits.length}>Discard changes</Button>
      </div>
    {:else}
      <div class="environment-editor-empty"><Database size={24} aria-hidden="true" /><h3>{collection.environments.length ? 'Choose an environment' : 'No environments yet'}</h3>{#if !collection.environments.length}<Button variant="outline" size="sm" disabled={readOnly} onclick={oncreate}><Plus aria-hidden="true" />New environment</Button>{/if}</div>
    {/if}
  </div>
</section>

<style>
  .environment-list-row { position: relative; }
  .environment-list-row.has-activation :global(.environment-list-item) { padding-inline-end: 32px; }
  .environment-list-row > :global(.environment-list-activate) {
    position: absolute; inset-inline-end: 4px; top: 50%; transform: translateY(-50%); color: var(--text-secondary);
  }
  .environment-list-row > :global(.environment-list-activate[aria-current=true]) { color: var(--brand-text); }
  @media (hover: hover) {
    .environment-list-row > :global(.environment-list-activate:not([aria-current=true])) { opacity: 0; pointer-events: none; }
    .environment-list-row:is(:hover, :focus-within) > :global(.environment-list-activate) { opacity: 1; pointer-events: auto; }
  }
  .environment-section-heading { display: flex; align-items: center; justify-content: space-between; gap: 2px; margin-bottom: 4px; }
  .environment-section-actions { display: flex; flex: none; }
  .environment-section-heading :global(.environment-section-toggle) {
    display: flex; align-items: center; min-width: 0; min-height: 28px; gap: 4px; padding-inline: 2px;
    color: var(--text-secondary); font-size: 10px; font-weight: 700; text-transform: uppercase; white-space: nowrap;
  }
  .environment-section-heading :global(.environment-section-toggle svg) { flex: none; }
  .environment-section-heading :global(.environment-section-toggle[aria-expanded=true] svg) { transform: rotate(90deg); }
  .env-file-name { min-width: 0; margin: 0; overflow-wrap: anywhere; font-size: 13px; font-weight: 600; color: var(--text); }
  .env-file-actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 4px; margin-inline-start: auto; }
  .environment-details > .env-file-keys { flex: 0 1 auto; overflow: auto; list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius); }
  .env-file-keys li { padding: 6px 8px; overflow-wrap: anywhere; }
  .env-file-keys li + li { border-top: 1px solid var(--border); }

  .environment-toolbar { display: flex; align-items: center; flex-wrap: wrap; gap: 4px 8px; margin-bottom: 8px; }
  .environment-actions, .environment-protection, .environment-variable-types, .environment-swatches { display: flex; align-items: center; gap: 4px; }
  .environment-heading-controls { display: flex; align-items: center; justify-content: flex-end; flex-wrap: wrap; gap: 6px 12px; }
  .environment-heading-controls, .environment-variable-search { margin-inline-start: auto; }
  .environment-protection { gap: 6px; white-space: nowrap; }
  .environment-variable-types, .environment-swatches { flex-wrap: wrap; }
  .environment-variable-search { position: relative; flex: 1 0 min(112px, 100%); max-width: 210px; min-width: 0; }
  .environment-variable-search > :global(svg) { position: absolute; inset-inline-start: 8px; top: 50%; transform: translateY(-50%); color: var(--text-muted); pointer-events: none; }
  .environment-variable-search :global(input) { height: 28px; padding-inline-start: 27px; font-size: 12px; }
  .environment-swatches { width: max-content; max-width: calc(100vw - 26px); gap: 2px; }
  .environment-swatches :global([aria-pressed=true]) { border-color: var(--text-muted); background: var(--hover); }
  .environment-swatch { width: 15px; height: 15px; border: 1px solid color-mix(in srgb, var(--text) 22%, transparent); border-radius: 50%; }
  .environment-externals { overflow: auto; list-style: none; padding: 0; }
  .environment-externals li { padding: 4px 6px; }
  .secret-state { padding-inline: 6px; color: var(--text-secondary); font-size: 12px; }
</style>

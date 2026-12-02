<script lang="ts">
  import { Tooltip } from 'bits-ui';
  import { Check, Database, Pencil, Plus, Save, Search } from '@lucide/svelte';
  import Rows from '$lib/components/Rows.svelte';
  import { Button } from '$lib/components/ui/button';
  import { Input } from '$lib/components/ui/input';
  import type { Collection } from '$lib/desktop/api';
  import type { Draft } from '$lib/features/requests/draft';

  let { collection, editingEnvironment, requestEnvironment, draft, disabled = false, saved = false, error = '', onselect, oncreate, onsave, ondiscard, onedit }: {
    collection: Collection; editingEnvironment: string; requestEnvironment: string; draft: Draft | null;
    disabled?: boolean; saved?: boolean; error?: string;
    onselect: (name: string) => Promise<void>; oncreate: () => void;
    onsave: () => void; ondiscard: () => void; onedit: (path: string[], value: unknown) => void;
  } = $props();
  let query = $state('');
  let nameInput = $state<HTMLInputElement | null>(null);
  const environments = $derived(collection.environments.filter(name => name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())));
  const readOnly = $derived(disabled || collection.readOnly || !!collection.warning);
</script>

<section class="environment-manager" aria-labelledby="environment-manager-heading">
  <header class="workspace-tool-heading">
    <h2 id="environment-manager-heading" tabindex="-1"><Database size={14} aria-hidden="true" />Environments</h2>
    <span title={collection.root}>{collection.name}</span>
    {#if collection.readOnly}<span class="environment-read-only">Read-only</span>{/if}
  </header>
  <nav class="environment-sidebar" aria-label={`Environments in ${collection.name}`}>
    <div class="environment-list-tools">
      <div class="environment-search"><Search size={14} aria-hidden="true" /><Input type="search" aria-label="Search environments" placeholder="Search…" bind:value={query} /></div>
      <Button id="create-managed-environment" variant="ghost" size="icon-sm" aria-label="New environment" title="New environment" disabled={readOnly || collection.bundled} onclick={oncreate}><Plus aria-hidden="true" /></Button>
    </div>
    <ul class="environment-list">
      {#each environments as name (name)}
        {@const active = name === requestEnvironment}
        <li>
          <Button variant="ghost" class="environment-list-item" aria-current={name === editingEnvironment ? 'page' : undefined}
            title={active ? name + ' · Active for current request' : name} {disabled} onclick={() => onselect(name)}>
            <span>{name}</span>{#if active}<Check size={14} aria-label="Active for current request" />{/if}
          </Button>
        </li>
      {/each}
    </ul>
    {#if collection.environments.length && !environments.length}<p class="environment-list-empty">No environments match your search.</p>{/if}
  </nav>
  <div class="environment-details">
    {#if error}<div class="error" role="alert">{error}</div>{/if}
    {#if draft}
      <Tooltip.Provider delayDuration={350}>
        <div class="environment-editor-heading">
          <Database size={14} aria-hidden="true" />
          <div class="environment-name-field" data-name={draft.value.name}>
            <Input bind:ref={nameInput} class="environment-name" aria-label="Environment name" value={draft.value.name}
              disabled={readOnly} oninput={(event) => onedit(['name'], event.currentTarget.value)} />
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
        </div>
        <section class="config-editor" aria-label="Environment variables">
          <h3 class="environment-variables-heading">Variables{#if draft.value.variables?.length}<span class="section-count">{draft.value.variables.length}</span>{/if}</h3>
          <Rows rows={draft.value.variables ?? []} path={['variables']} mode="variables" environment disabled={readOnly} {onedit} />
        </section>
      </Tooltip.Provider>
      <span class="sr-only" role="status">{saved ? 'Environment saved.' : ''}</span>
      <div class="save-actions">
        <Button size="sm" aria-label="Save environment" onclick={onsave} disabled={readOnly || !draft.edits.length}>
          {#if saved}<Check aria-hidden="true" />{:else}<Save aria-hidden="true" />{/if}Save
        </Button>
        <Button variant="ghost" size="sm" aria-label="Discard environment changes" onclick={ondiscard} disabled={disabled || !draft.edits.length}>Discard changes</Button>
      </div>
    {:else}
      <div class="environment-editor-empty"><Database size={24} aria-hidden="true" /><h3>{collection.environments.length ? 'Choose an environment' : 'No environments yet'}</h3>{#if !collection.environments.length}<Button variant="outline" size="sm" disabled={readOnly || collection.bundled} onclick={oncreate}><Plus aria-hidden="true" />New environment</Button>{/if}</div>
    {/if}
  </div>
</section>

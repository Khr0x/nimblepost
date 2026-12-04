<script lang="ts">
  import { Popover } from 'bits-ui';
  import { Pencil } from '@lucide/svelte';
  import { Button } from '$lib/components/ui/button';
  import { Input } from '$lib/components/ui/input';

  let { name, configured, disabled, onsave }: {
    name: string; configured: boolean; disabled: boolean; onsave: (value: string) => void;
  } = $props();
  let open = $state(false);
  let value = $state('');
  const id = $props.id();

  function save(next: string) {
    if (disabled) return;
    onsave(next);
    open = false;
  }

  $effect(() => { if (!open) value = ''; });
</script>

<Popover.Root bind:open>
  <Popover.Trigger {disabled} aria-label={`Edit secret ${name}`} title={`Edit ${name}`} class="secret-value-trigger">
    <span>{configured ? 'Configured' : 'Not set'}</span>
    <span class="secret-edit"><Pencil size={12} aria-hidden="true" />Edit</span>
  </Popover.Trigger>
  <Popover.Portal>
    <Popover.Content align="start" sideOffset={6} collisionPadding={8} hideWhenDetached
      class="tree-menu secret-value-popover" role="dialog" aria-labelledby={`${id}-title`}>
      <form onsubmit={(event) => { event.preventDefault(); if (value) save(value); }}>
        <label class="secret-label" id={`${id}-title`} for={`${id}-value`}>{name}</label>
        <span class="secret-mode">Memory only</span>
        <Input id={`${id}-value`} bind:value type="password" autocomplete="off" spellcheck="false"
          placeholder={configured ? 'Enter a new value' : 'Enter a value'} {disabled} />
        <div class="secret-actions">
          {#if configured}<Button variant="ghost" size="sm" type="button" {disabled} onclick={() => save('')}>Clear</Button>{/if}
          <Button size="sm" type="submit" disabled={disabled || !value}>Set secret</Button>
        </div>
      </form>
    </Popover.Content>
  </Popover.Portal>
</Popover.Root>

<style>
  :global(.secret-value-trigger) { display: flex; align-items: center; justify-content: space-between; gap: 8px; width: 100%; min-height: 28px; padding: 4px 6px; border-radius: 4px; color: var(--text-secondary); font-size: 12px; }
  :global(.secret-value-trigger:hover), :global(.secret-value-trigger:focus-visible) { background: var(--subtle); color: var(--text); }
  .secret-edit { display: flex; gap: 4px; align-items: center; opacity: 0; }
  :global(.secret-value-trigger:hover) .secret-edit, :global(.secret-value-trigger:focus-visible) .secret-edit,
  :global(.secret-value-trigger[aria-expanded='true']) .secret-edit { opacity: 1; }
  :global(.secret-value-popover) { width: min(320px, calc(100vw - 16px)); }
  form { display: grid; gap: 8px; padding: 7px; }
  .secret-label { font-size: 13px; font-weight: 500; overflow-wrap: anywhere; }
  .secret-mode { color: var(--text-secondary); font-size: 11px; }
  .secret-actions { display: flex; justify-content: flex-end; gap: 6px; }
</style>

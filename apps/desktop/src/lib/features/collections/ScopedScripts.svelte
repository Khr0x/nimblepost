<script lang="ts">
  import { Plus, Trash2 } from '@lucide/svelte';
  import { Button } from '$lib/components/ui/button';
  import { Textarea } from '$lib/components/ui/textarea';

  type Script = { type?: string; code?: unknown };
  let { id, scripts, disabled, onedit }: {
    id: string; scripts: unknown; disabled: boolean; onedit: (path: string[], value: unknown) => void;
  } = $props();
  const phases = [
    { type: 'before-request', label: 'Before request' },
    { type: 'after-response', label: 'After response' },
  ];
  const path = ['request', 'scripts'];
  const rows = $derived<Script[]>(Array.isArray(scripts) ? scripts : []);
</script>

{#if scripts !== undefined && !Array.isArray(scripts)}
  <p role="alert">This script structure must be edited in YAML.</p>
{:else}
  <p>Enable <strong>Run scripts on next send</strong> in Send options to run these hooks.</p>
  <div class="script-phases">
    {#each phases as phase (phase.type)}
      <section aria-labelledby={id + '-' + phase.type}>
        <div class="phase-heading">
          <h3 id={id + '-' + phase.type}>{phase.label}</h3>
          <Button variant="outline" size="sm" disabled={disabled || rows.length >= 8} aria-label={'Add ' + phase.label.toLowerCase() + ' script'}
            onclick={() => onedit([...path, String(rows.length)], { type: phase.type, code: '' })}>
            <Plus aria-hidden="true" />Add script
          </Button>
        </div>
        {#each rows as row, index}
          {#if row?.type === phase.type}
            <div class="script-row">
              <Textarea class="min-h-24 resize-y font-mono" aria-label={phase.label + ' script ' + (index + 1)} spellcheck={false}
                {disabled} value={typeof row.code === 'string' ? row.code : ''}
                oninput={(event) => onedit([...path, String(index), 'code'], event.currentTarget.value)} />
              <Button variant="ghost" size="icon-sm" {disabled} aria-label={'Remove ' + phase.label.toLowerCase() + ' script ' + (index + 1)}
                onclick={() => onedit([...path, String(index)], null)}><Trash2 aria-hidden="true" /></Button>
            </div>
          {/if}
        {/each}
      </section>
    {/each}
  </div>
  {#if rows.some(row => !phases.some(phase => phase.type === row?.type))}
    <p>Other script hooks are available in the YAML.</p>
  {/if}
{/if}

<style>
  .script-phases { display: grid; gap: 12px; max-width: 720px; padding-block: 10px; }
  section { display: grid; gap: 8px; }
  .phase-heading, .script-row { display: flex; justify-content: space-between; align-items: flex-start; gap: 8px; }
  .phase-heading { align-items: center; }
  h3 { font-size: 12px; font-weight: 500; }
</style>

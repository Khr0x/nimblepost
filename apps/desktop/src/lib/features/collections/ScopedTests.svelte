<script lang="ts">
  import { Plus, Trash2 } from '@lucide/svelte';
  import { Button } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import { Input } from '$lib/components/ui/input';
  import * as Select from '$lib/components/ui/select';

  type Assertion = { expression?: unknown; operator?: unknown; value?: unknown; disabled?: boolean };
  let { assertions, disabled, path = ['extensions', 'nimblepost', 'assertions'], inheritedCount = 0, onedit }: {
    assertions: unknown; disabled: boolean; path?: string[]; inheritedCount?: number; onedit: (path: string[], value: unknown) => void;
  } = $props();
  const rows = $derived<Assertion[]>(Array.isArray(assertions) ? assertions : []);
  const operators = [
    { value: 'eq', label: 'Equals' },
    { value: 'ne', label: 'Does not equal' },
    { value: 'lt', label: 'Less than' },
    { value: 'lte', label: 'At most' },
    { value: 'gt', label: 'Greater than' },
    { value: 'gte', label: 'At least' },
    { value: 'contains', label: 'Contains' },
    { value: 'exists', label: 'Exists' },
  ];
  const text = (value: unknown) => typeof value === 'string' ? value : '';
</script>

{#if (assertions !== undefined && !Array.isArray(assertions)) || rows.some(row => !row || typeof row !== 'object' || Array.isArray(row))}
  <p role="alert">This assertion structure must be edited in YAML.</p>
{:else}
  <div class="assertion-heading">
    <h3>Assertions</h3>
    <Button variant="outline" size="sm" disabled={disabled || rows.length + inheritedCount >= 64}
      onclick={() => onedit([...path, String(rows.length)], { expression: 'response.status', operator: 'eq', value: '200' })}>
      <Plus aria-hidden="true" />Add assertion
    </Button>
  </div>
  {#if rows.length}
    <div class="assertions" role="group" aria-label="Assertions">
      <span>#</span><span>Expression</span><span>Operator</span><span>Expected value</span><span></span>
      {#each rows as row, index}
        {@const rowPath = [...path, String(index)]}
        {@const number = inheritedCount + index + 1}
        <div class="assertion-identity">
          <span class="assertion-number" aria-hidden="true">{number}</span>
          <Checkbox aria-label={'Enable assertion ' + number} {disabled} checked={row.disabled !== true}
            onCheckedChange={(checked) => onedit([...rowPath, 'disabled'], !checked)} />
        </div>
        <Input class="min-w-0 font-mono" aria-label={'Expression ' + number} placeholder="response.headers.content-type"
          {disabled} value={text(row.expression)} oninput={(event) => onedit([...rowPath, 'expression'], event.currentTarget.value)} />
        <Select.Root type="single" {disabled} items={operators} value={text(row.operator)} allowDeselect={false}
          onValueChange={(value) => onedit([...rowPath, 'operator'], value)}>
          <Select.Trigger class="w-full" aria-label={'Operator ' + number}><Select.Value placeholder="Operator" /></Select.Trigger>
          <Select.Content>
            {#each operators as option (option.value)}
              <Select.Item value={option.value} label={option.label}>{option.label}</Select.Item>
            {/each}
          </Select.Content>
        </Select.Root>
        <Input class="min-w-0" aria-label={'Expected value ' + number} disabled={disabled || row.operator === 'exists'}
          value={text(row.value)} oninput={(event) => onedit([...rowPath, 'value'], event.currentTarget.value)} />
        <Button variant="ghost" size="icon-sm" {disabled} aria-label={'Remove assertion ' + number}
          onclick={() => onedit(rowPath, null)}><Trash2 aria-hidden="true" /></Button>
      {/each}
    </div>
  {:else}
    <p class="assertions-empty">No local assertions.</p>
  {/if}
{/if}

<style>
  .assertion-heading { display: flex; align-items: center; justify-content: space-between; gap: 8px; max-width: 800px; }
  .assertion-heading h3 { font-size: 12px; font-weight: 600; }
  .assertions { display: grid; grid-template-columns: max-content minmax(112px, 2fr) minmax(94px, 1fr) minmax(56px, 1fr) max-content; gap: 6px 8px; align-items: center; max-width: 800px; overflow-x: auto; padding-block: 10px 4px; }
  .assertions > span { color: var(--text-secondary); font-size: 12px; }
  .assertion-identity { display: flex; gap: 8px; align-items: center; }
  .assertion-number { min-width: 2ch; color: var(--text-muted); font-size: 11px; font-variant-numeric: tabular-nums; }
  .assertions-empty { padding-block: 6px; }
</style>

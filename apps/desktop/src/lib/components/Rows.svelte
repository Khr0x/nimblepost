<script lang="ts">
  import { tick } from 'svelte';
  import type { Snippet } from 'svelte';
  import { Tooltip } from 'bits-ui';
  import type { VariablePreview, FieldEdit } from '$lib/desktop/api';
  type Row = Record<string, any>;
  import * as Table from '$lib/components/ui/table';
  import { Button } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import { Input } from '$lib/components/ui/input';
  import VariableInput from './VariableInput.svelte';
  import RowOptions from './RowOptions.svelte';
  import { GripVertical, Trash2 } from '@lucide/svelte';
  import { reorderRows } from './reorder-rows';
  let { rows = [], path, mode, disabled = false, environment = false, rowOptions = false, secretValue, rowFilter, variables = [], onvariableedit, onedit }: {
    rows?: Row[]; path: string[]; mode: 'headers' | 'params' | 'variables'; disabled?: boolean;
    secretValue?: Snippet<[name: string, disabled: boolean]>;
    rowFilter?: (row: Row, index: number) => boolean;
    environment?: boolean; rowOptions?: boolean; variables?: VariablePreview[]; onvariableedit?: (name: string, value: string) => void; onedit: (path: string[], value: unknown, ...related: FieldEdit[]) => void;
  } = $props();
  const emptyRow = $derived<Row>(mode === 'params' ? { name: '', value: '', type: 'query' } : { name: '', value: '' });
  const items = { headers: 'header', params: 'parameter', variables: 'variable' } as const;
  const visibleRows = $derived([...rows, emptyRow].map((row, index) => ({row, index})).filter(({ row, index }) => !rowFilter || rowFilter(row, index)));
  const fieldTooltip = Tooltip.createTether<string>();
  let textMetrics: CanvasRenderingContext2D | null = null;
  let host: HTMLDivElement;
  let dragging = $state<number | null>(null), dropTarget = $state<number | null>(null), reorderNotice = $state('');
  let dragPointer: number | null = null;
  function finishDrag() { dragPointer = null; dragging = null; dropTarget = null; }
  function startDrag(event: PointerEvent, index: number) {
    if (event.button !== 0 || disabled || rows.length < 2 || dragPointer !== null) return;
    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    dragPointer = event.pointerId; dragging = index; dropTarget = index;
  }
  function targetRow(event: PointerEvent) {
    const elements = Array.from(host.querySelectorAll<HTMLTableRowElement>('tbody > tr'));
    const index = elements.findIndex(row => {
      const rect = row.getBoundingClientRect();
      return event.clientX >= rect.left && event.clientX <= rect.right && event.clientY >= rect.top && event.clientY <= rect.bottom;
    });
    return index < 0 ? null : Math.min(index, rows.length - 1);
  }
  function dragMove(event: PointerEvent) {
    if (dragPointer !== event.pointerId) return;
    dropTarget = disabled ? null : targetRow(event);
  }
  function endDrag(event: PointerEvent) {
    if (dragPointer !== event.pointerId || dragging === null) return;
    const from = dragging, to = targetRow(event);
    finishDrag();
    const handle = event.currentTarget as HTMLElement;
    if (handle.hasPointerCapture(event.pointerId)) handle.releasePointerCapture(event.pointerId);
    if (to !== null) void move(from, to);
  }
  async function move(from: number, to: number) {
    if (disabled) return;
    const next = reorderRows(rows, from, to);
    if (next === rows) return;
    const name = rows[from].name || 'Row';
    onedit(path, next);
    reorderNotice = `${name} moved to position ${to + 1}`;
    await tick();
    host.querySelector<HTMLButtonElement>(`[data-row-handle="${to}"]`)?.focus();
  }
  function reorderKey(event: KeyboardEvent, index: number) {
    const positions: Record<string, number> = { ArrowUp: index - 1, ArrowDown: index + 1, Home: 0, End: rows.length - 1 };
    if (!(event.key in positions)) return;
    event.preventDefault(); event.stopPropagation();
    void move(index, positions[event.key]);
  }
  function set(index: number, key: string, value: unknown) {
    if (index === rows.length) {
      if (value === '') return;
      const row = { ...emptyRow, [key]: value };
      onedit(index ? [...path, String(index)] : path, index ? row : [row]);
    } else onedit([...path, String(index), key], value);
  }
  function secret(index: number, active: boolean) {
    const row = [...path, String(index)];
    if (active) onedit([...row, 'value'], null,
      { path: [...row, 'secret'], value: true }, { path: [...row, 'type'], value: 'string' });
    else onedit([...row, 'secret'], null,
      { path: [...row, 'type'], value: null }, { path: [...row, 'value'], value: '' });
  }
  const text = (row: Row) => typeof row.value === 'string' ? row.value : row.value?.type === 'string' ? row.value.data : JSON.stringify(row.value ?? '');
  const requestTypes = ['string', 'number', 'boolean', 'object', 'null'];
  function isTypedRequestValue(row: Row) {
    return rowOptions && mode === 'variables' && requestTypes.includes(row.value?.type) && typeof row.value?.data === 'string';
  }
  function setText(index: number, row: Row, value: string) {
    if (row.value?.type === 'string' || isTypedRequestValue(row)) onedit([...path, String(index), 'value', 'data'], value);
    else set(index, 'value', value);
  }

  function isClipped(triggerId: string, value: string) {
    const document = host.ownerDocument;
    const input = document.getElementById(triggerId)?.querySelector('input');
    if (!input) return false;
    const style = getComputedStyle(input);
    textMetrics ??= document.createElement('canvas').getContext('2d');
    if (!textMetrics) return false;
    textMetrics.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
    const availableWidth = input.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    return textMetrics.measureText(value).width > availableWidth;
  }
</script>

{#snippet preview(value: string, field: Snippet)}
  {#if environment}
    <Tooltip.Trigger tether={fieldTooltip} payload={value} disabled={!value}>
      {#snippet child({ props: { type, disabled, tabindex, onfocus, onblur, ...props } })}
        <div {...props}
          onfocusin={(event) => { if (typeof onfocus === 'function') onfocus(event); }}
          onfocusout={(event) => { if (typeof onblur === 'function') onblur(event); }}>
          {@render field()}
        </div>
      {/snippet}
    </Tooltip.Trigger>
  {:else}
    {@render field()}
  {/if}
{/snippet}

<div class="rows-editor" class:rows-with-settings={rowOptions} bind:this={host}>
  <span class="sr-only" role="status">{reorderNotice}</span>
  <div class="rows-table">
  <Table.Root><Table.Header><Table.Row><Table.Head><span class="sr-only">Enabled</span></Table.Head><Table.Head>Name</Table.Head><Table.Head>Value</Table.Head>{#if environment}<Table.Head>Description</Table.Head><Table.Head>Secret</Table.Head>{/if}<Table.Head><span class="sr-only">Row actions</span></Table.Head></Table.Row></Table.Header>
    <Table.Body>{#each visibleRows as {row, index} (index)}
      {@const typed = isTypedRequestValue(row)}
      {@const value = row.secret || (rowOptions && row.value === undefined) ? '' : typed ? row.value.data : text(row)}
      {@const description = typeof row.description === 'string' ? row.description : row.description?.content ?? ''}
      {@const valueDisabled = disabled || !!row.secret || (typeof row.value !== 'string' && row.value !== undefined && row.value?.type !== 'string' && !typed)}
      {#snippet valueField()}
        {#if rowOptions && row.sensitive}
          <Input type="password" class="h-[28px]" aria-label={`${mode} value ${index + 1}`} {value} disabled={valueDisabled}
            placeholder="Value" autocomplete="off" spellcheck={false} oninput={(e) => setText(index, row, e.currentTarget.value)} />
        {:else}
          <VariableInput {variables} {onvariableedit} class="h-[28px]" aria-label={`${mode} value ${index + 1}`} {value}
            disabled={valueDisabled} placeholder={row.secret ? undefined : 'Value or {{variable}}'}
            oninput={(e) => setText(index, row, e.currentTarget.value)} />
        {/if}
      {/snippet}
      {#snippet descriptionField()}
        <Input class="h-[28px]" aria-label={`variables description ${index + 1}`} value={description} {disabled} placeholder="Description"
          oninput={(e) => row.description && typeof row.description === 'object' ? onedit([...path, String(index), 'description', 'content'], e.currentTarget.value) : set(index, 'description', e.currentTarget.value)} />
      {/snippet}
      <Table.Row
      class={dragging === index ? 'row-dragging' : dropTarget === index && dragging !== null ? dragging > index ? 'row-drop-before' : dragging < index ? 'row-drop-after' : '' : ''}>
      <Table.Cell>{#if index < rows.length}<div class="row-controls"><Button type="button" variant="ghost" size="icon-xs" class="row-drag-handle" data-row-handle={index}
        aria-label={`Reorder ${mode} row ${index + 1}`} title="Drag to reorder · ↑/↓ to move" disabled={disabled || rows.length < 2 || !!rowFilter}
        onkeydown={(event) => reorderKey(event, index)}
        onpointerdown={(event) => startDrag(event, index)} onpointermove={dragMove} onpointerup={endDrag}
        onpointercancel={finishDrag} onlostpointercapture={finishDrag}><GripVertical size={14} aria-hidden="true" /></Button><Checkbox aria-label={`Enable ${mode} row ${index + 1}`} checked={!row.disabled} {disabled} onCheckedChange={(checked) => set(index, 'disabled', !checked)} /></div>{/if}</Table.Cell>
      <Table.Cell><VariableInput {variables} {onvariableedit} class="h-[28px]" aria-label={`${mode} name ${index + 1}`} value={row.name ?? ''} {disabled} oninput={(e) => set(index, 'name', e.currentTarget.value)} placeholder={mode === 'headers' ? 'Header name' : 'Name'} /></Table.Cell>
      <Table.Cell>
        {#if secretValue && row.secret && typeof row.name === 'string' && row.name}
          {@render secretValue(row.name, !!row.disabled)}
        {:else}
          {@render preview(value, valueField)}
        {/if}
      </Table.Cell>
      {#if environment}
        <Table.Cell>{@render preview(description, descriptionField)}</Table.Cell>
        <Table.Cell>{#if index < rows.length}<Checkbox aria-label={`Secret variable ${index + 1}`} checked={!!row.secret} {disabled} onCheckedChange={(checked) => secret(index, checked)} />{/if}</Table.Cell>
      {/if}
      <Table.Cell><div class="row-controls">
        {#if rowOptions && index < rows.length}
          <RowOptions item={items[mode]} name={row.name || `#${index + 1}`}
            type={mode === 'variables' ? (typed ? row.value.type : 'string') : undefined}
            required={row.required === true} sensitive={row.sensitive === true} {description} {disabled}
            onchange={(key, next) => {
              if (key === 'type') {
                if (!valueDisabled) set(index, 'value', next === 'string' ? value : { type: next, data: value });
              } else if (key === 'description' && row.description && typeof row.description === 'object') {
                onedit([...path, String(index), 'description', 'content'], next);
              } else set(index, key, next || null);
            }} />
        {/if}
        {#if index < rows.length}<Button variant="ghost" size="icon-sm" class="size-[28px]" aria-label={`Remove ${mode} row ${index + 1}`} {disabled}
        onclick={() => onedit(mode === 'params' && rows.length === 1 ? path : [...path, String(index)], null)}><Trash2 aria-hidden="true" /></Button>{/if}</div></Table.Cell>
    </Table.Row>{/each}</Table.Body>
  </Table.Root>
  </div>
  {#if environment}
    <Tooltip.Root tether={fieldTooltip} disableCloseOnTriggerClick>
      {#snippet children({ open, triggerId, payload })}
        {#if open && triggerId && payload && isClipped(triggerId, payload)}
          <Tooltip.Portal>
            <Tooltip.Content class="environment-tooltip" side="bottom" sideOffset={4} collisionPadding={8} hideWhenDetached>{payload}</Tooltip.Content>
          </Tooltip.Portal>
        {/if}
      {/snippet}
    </Tooltip.Root>
  {/if}
</div>

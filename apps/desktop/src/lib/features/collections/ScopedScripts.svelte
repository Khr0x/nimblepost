<script lang="ts">
  import { CodeXml, Plus, Trash2 } from '@lucide/svelte';
  import { Button } from '$lib/components/ui/button';
  import { Separator } from '$lib/components/ui/separator';
  import { Textarea } from '$lib/components/ui/textarea';
  import type { DefaultsSource } from '$lib/desktop/api';

  type Script = { type?: string; code?: unknown };
  let { id, scripts, disabled, sources, path = ['request', 'scripts'], testHook = false, onedit }: {
    id: string; scripts: unknown; disabled: boolean; sources: DefaultsSource[] | null | undefined;
    path?: string[]; testHook?: boolean; onedit: (path: string[], value: unknown) => void;
  } = $props();

  const phases = $derived(testHook ? [{ type: 'tests', label: 'JavaScript tests', hook: 'Test script' }] : [
    { type: 'before-request', label: 'Before request', hook: 'Before request script' },
    { type: 'after-response', label: 'After response', hook: 'After response script' },
  ]);
  const rows = $derived<Script[]>(Array.isArray(scripts) ? scripts : []);
  const total = $derived(rows.length + (sources?.reduce((count, source) => count + source.scripts.length, 0) ?? 0));
  const groups = $derived(phases.map(phase => ({
    ...phase,
    inherited: sources?.flatMap(source => source.scripts.filter(type => type === phase.type).map(() => source.path)) ?? [],
    indices: rows.flatMap((row, index) => row?.type === phase.type ? [index] : []),
  })));
  const compact = $derived(testHook && groups.every(group => !group.indices.length && !group.inherited.length));
  let selection = $state<{ id: string; index: number } | null>(null);
  const activeIndex = $derived.by(() => {
    const selected = selection?.id === id ? selection.index : -1;
    return groups.some(group => group.indices.includes(selected)) ? selected
      : groups.find(group => group.indices.length)?.indices[0] ?? -1;
  });
  const active = $derived(groups.find(group => group.indices.includes(activeIndex)));
  const activeRow = $derived(rows[activeIndex]);
  const number = $derived(active ? active.inherited.length + active.indices.indexOf(activeIndex) + 1 : 0);

  const stackedWidth = 495, gripSize = 12;
  const defaultListWidth = 33, defaultListHeight = 190;
  let width = $state(0), listWidth = $state(defaultListWidth), listHeight = $state(defaultListHeight);
  let requestedHeight = $state<number | null>(null), editorAttempt = $state(0);
  const stacked = $derived(width > 0 && width <= stackedWidth);
  const defaultHeight = $derived(stacked ? 495 : 335);
  const minHeight = $derived(stacked ? 320 : 210);
  const height = $derived(clamp(requestedHeight ?? defaultHeight, minHeight, 800));
  const listMinHeight = 96;
  const listMaxHeight = $derived(height - gripSize - 180);
  const visibleListHeight = $derived(clamp(listHeight, listMinHeight, listMaxHeight));

  type Grip = {
    label: string; controls: string; across: boolean; value: number; min: number; max: number;
    set: (value: number | null) => void;
  };
  const listGrip = $derived<Grip>(stacked
    ? { label: 'Resize script list height', controls: id + '-script-list', across: false, value: visibleListHeight,
        min: listMinHeight, max: listMaxHeight, set: value => listHeight = value ?? defaultListHeight }
    : { label: 'Resize script list width', controls: id + '-script-list', across: true, value: listWidth,
        min: 24, max: 58, set: value => listWidth = value ?? defaultListWidth });
  const panelGrip = $derived<Grip>({
    label: 'Resize scripts panel height', controls: id + '-script-split', across: false,
    value: height, min: minHeight, max: 800, set: value => requestedHeight = value,
  });
  let drag: { pointerId: number; position: number; size: number } | null = null;

  function addScript(type: string) {
    if (disabled || !sources || total >= 8) return;
    const index = rows.length;
    onedit([...path, String(index)], { type, code: '' });
    selection = { id, index };
  }

  function removeScript() {
    onedit([...path, String(activeIndex)], null);
    selection = null;
  }

  function clamp(value: number, min: number, max: number) {
    return Math.max(min, Math.min(max, value));
  }

  function startDrag(event: PointerEvent, grip: Grip) {
    if (event.button !== 0 || drag) return;
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    drag = { pointerId: event.pointerId, position: grip.across ? event.clientX : event.clientY, size: grip.value };
  }

  function moveDrag(event: PointerEvent, grip: Grip) {
    if (drag?.pointerId !== event.pointerId) return;
    const position = grip.across ? event.clientX : event.clientY;
    const delta = (position - drag.position) * (grip.across ? 100 / width : 1);
    grip.set(clamp(Math.round(drag.size + delta), grip.min, grip.max));
  }

  function resizeWithKeyboard(event: KeyboardEvent, grip: Grip) {
    const step = grip.across ? 3 : 24;
    if (event.key === (grip.across ? 'ArrowLeft' : 'ArrowUp')) grip.set(clamp(grip.value - step, grip.min, grip.max));
    else if (event.key === (grip.across ? 'ArrowRight' : 'ArrowDown')) grip.set(clamp(grip.value + step, grip.min, grip.max));
    else if (event.key === 'Home') grip.set(grip.min);
    else if (event.key === 'End') grip.set(grip.max);
    else return;
    event.preventDefault();
  }
</script>

{#snippet resizeHandle(grip: Grip, edge = false)}
  <Separator class={edge ? 'script-grip script-grip-edge' : 'script-grip'} decorative={false}
    orientation={grip.across ? 'vertical' : 'horizontal'} tabindex={0}
    aria-label={grip.label} aria-controls={grip.controls}
    aria-valuemin={grip.min} aria-valuemax={grip.max} aria-valuenow={grip.value}
    aria-valuetext={grip.value + (grip.across ? '%' : ' pixels')}
    title={grip.label + ' · Drag to resize · Double-click to reset'}
    onpointerdown={(event) => startDrag(event, grip)} onpointermove={(event) => moveDrag(event, grip)}
    onlostpointercapture={() => { drag = null; }} onkeydown={(event) => resizeWithKeyboard(event, grip)}
    ondblclick={() => grip.set(null)} />
{/snippet}

{#if scripts !== undefined && !Array.isArray(scripts)}
  <p role="alert">This script structure must be edited in YAML.</p>
{:else}
  <div class="script-workspace" bind:clientWidth={width} style:--script-grip-size={gripSize + 'px'}>
    <div class="script-split" id={id + '-script-split'} class:stacked class:compact
      style:height={compact ? undefined : height + 'px'} style:--script-list-width={listWidth + '%'} style:--script-list-height={visibleListHeight + 'px'}>
      <div class="script-list" id={id + '-script-list'}>
        {#each groups as group (group.type)}
          <section aria-labelledby={id + '-' + group.type}>
            <div class="phase-heading">
              <h3 id={id + '-' + group.type}>{group.label}</h3>
              <Button variant="ghost" size="icon-sm" disabled={disabled || !sources || total >= 8}
                aria-label={'Add ' + group.hook.toLowerCase()} title={'Add ' + group.hook.toLowerCase()}
                onclick={() => addScript(group.type)}><Plus aria-hidden="true" /></Button>
            </div>
            <ol class="phase-list">
              {#each group.inherited as source, index}
                <li class="inherited-script" title={'Inherited from ' + source}>
                  <CodeXml aria-hidden="true" />
                  <div><span>Script {index + 1}</span><small>{source}</small></div>
                </li>
              {/each}
              {#each group.indices as index, position (index)}
                <li>
                  <Button variant="ghost" size="sm" class="script-choice" aria-pressed={activeIndex === index}
                    aria-label={group.hook + ' ' + (group.inherited.length + position + 1)}
                    onclick={() => selection = { id, index }}>
                    <CodeXml aria-hidden="true" />Script {group.inherited.length + position + 1}
                  </Button>
                </li>
              {/each}
              {#if !group.inherited.length && !group.indices.length}<li class="empty-phase">No scripts</li>{/if}
            </ol>
          </section>
        {/each}
      </div>

      {#if !compact}
        {@render resizeHandle(listGrip)}

        <div class="script-detail">
          {#if active && activeRow}
            {@const label = active.hook + ' ' + number}
            {@const value = typeof activeRow.code === 'string' ? activeRow.code : ''}
            {@const changeCode = (text: string) => onedit([...path, String(activeIndex), 'code'], text)}
            <div class="script-editor-heading">
              <h3>{label}</h3>
              <span class="script-language">JavaScript</span>
              <Button variant="ghost" size="icon-sm" {disabled} aria-label={'Remove ' + label.toLowerCase()}
                title={'Remove ' + label.toLowerCase()} onclick={removeScript}><Trash2 aria-hidden="true" /></Button>
            </div>
            <div class="script-editor-body">
              {#key activeRow}
                {#key editorAttempt}
                  {#await import('./ScriptCodeEditor.svelte')}
                    <p class="script-note" role="status">Loading editor…</p>
                  {:then { default: Editor }}
                    <Editor {label} {value} {disabled} onchange={changeCode} />
                  {:catch}
                    <p class="script-note" role="alert">Could not load the JavaScript editor.
                      <Button variant="ghost" size="sm" onclick={() => editorAttempt++}>Retry editor</Button>
                    </p>
                    <Textarea class="min-h-36 resize-y font-mono" aria-label={label} {value} {disabled} spellcheck={false}
                      oninput={(event) => changeCode(event.currentTarget.value)} />
                  {/await}
                {/key}
              {/key}
            </div>
          {:else}
            <p class="empty-editor">{disabled ? 'There are no local scripts.' : 'Add a script to start editing.'}</p>
          {/if}
        </div>
      {/if}
    </div>
    {#if !compact}{@render resizeHandle(panelGrip, true)}{/if}
  </div>
  {#if total >= 8}<p class="script-note">Limit of 8 scripts per request, including inherited and test scripts.</p>{/if}
  {#if !testHook && rows.some(row => !phases.some(phase => phase.type === row?.type)
    && (path[0] !== 'runtime' || row?.type !== 'tests'))}
    <p class="script-note">Other script hooks are available in the YAML.</p>
  {/if}
{/if}

<style>
  .script-workspace { padding-block: 8px 4px; }
  .script-split { display: grid; grid-template-columns: var(--script-list-width) var(--script-grip-size) minmax(0, 1fr); grid-template-rows: minmax(0, 1fr); }
  .script-split.stacked { grid-template-columns: minmax(0, 1fr); grid-template-rows: var(--script-list-height) var(--script-grip-size) minmax(0, 1fr); }
  .script-list { display: grid; align-content: start; gap: 8px; padding: 4px 6px 4px 0; min-width: 0; overflow: auto; }
  .phase-heading, .script-editor-heading { display: flex; align-items: center; gap: 6px; min-height: 34px; }
  .phase-heading { padding-left: 6px; justify-content: space-between; }
  h3 { font-size: 12px; font-weight: 500; }
  .phase-list { display: grid; gap: 2px; }
  .script-list :global(.script-choice) { justify-content: flex-start; width: 100%; color: var(--text-secondary); }
  .script-list :global(.script-choice[aria-pressed='true']) { background: var(--hover); color: var(--text); }
  .inherited-script { display: flex; align-items: center; gap: 6px; padding: 4px 8px; color: var(--text-secondary); font-size: 12px; }
  .inherited-script :global(svg) { width: 14px; height: 14px; flex: none; }
  .inherited-script div { min-width: 0; }
  .inherited-script small { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .inherited-script small, .empty-phase { color: var(--text-muted); font-size: 11px; }
  .empty-phase { padding: 3px 8px; }
  .script-workspace :global(.script-grip) { position: relative; background: transparent; touch-action: none; }
  .script-workspace :global(.script-grip[data-orientation='vertical']) { width: var(--script-grip-size); cursor: col-resize; }
  .script-workspace :global(.script-grip[data-orientation='horizontal']) { height: var(--script-grip-size); cursor: row-resize; }
  .script-workspace :global(.script-grip)::before, .script-workspace :global(.script-grip)::after {
    content: ''; position: absolute; inset: 50% auto auto 50%; transform: translate(-50%, -50%); background: var(--border);
  }
  .script-workspace :global(.script-grip[data-orientation='vertical'])::before { width: 1px; height: 100%; }
  .script-workspace :global(.script-grip[data-orientation='horizontal'])::before { width: 100%; height: 1px; }
  .script-workspace :global(.script-grip[data-orientation='vertical'])::after { width: 3px; height: 22px; border-radius: 2px; background: var(--text-muted); }
  .script-workspace :global(.script-grip[data-orientation='horizontal'])::after { width: 22px; height: 3px; border-radius: 2px; background: var(--text-muted); }
  .script-workspace :global(.script-grip-edge)::before { display: none; }
  .script-workspace :global(.script-grip:hover)::after, .script-workspace :global(.script-grip:focus-visible)::after { background: var(--text); }
  .script-detail { display: flex; flex-direction: column; min-width: 0; min-height: 0; border: 1px solid var(--border); border-radius: 6px; overflow: hidden; }
  .script-editor-body { flex: 1; min-height: 0; overflow: auto; }
  .script-editor-heading { flex: none; padding: 2px 5px 2px 10px; border-bottom: 1px solid var(--border); }
  .script-language { margin-left: auto; font-size: 11px; color: var(--text-muted); }
  .script-note, .empty-editor { color: var(--text-secondary); font-size: 11px; }
  .empty-editor { display: grid; place-items: center; flex: 1; padding: 12px; }
  .script-detail .script-note { padding: 10px; }
  .script-split.compact { display: block; max-width: 800px; }
  .stacked .script-list, .compact .script-list { padding-right: 0; }
</style>

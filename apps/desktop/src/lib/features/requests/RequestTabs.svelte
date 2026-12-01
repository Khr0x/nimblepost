<script lang="ts">
  import { tick } from 'svelte';
  import { recordStage } from '../../desktop/native-profile';
  import { Button } from '$lib/components/ui/button';
  import { ChevronLeft, ChevronRight, Database, GitCompareArrows, History, Plus, Settings2, X } from '@lucide/svelte';
  import type { Draft } from './draft';
  import type { RequestTab } from './request-tabs';

  const toolIcons = { git: GitCompareArrows, history: History, environments: Database, defaults: Settings2 };
  let { tabs, activeId, draft, toolTabs, activeToolId, disabled = false, visible = true,
    onactivate, onclose, onnew, onactivatetool, onclosetool }: {
    tabs: RequestTab[]; activeId: number; draft: Draft | null; disabled?: boolean; visible?: boolean;
    toolTabs: { id: string; kind: keyof typeof toolIcons; label: string; title: string; dirty?: boolean }[]; activeToolId: string | null;
    onactivate: (id: number) => Promise<void>; onclose: (id: number) => Promise<void>; onnew: (event: MouseEvent) => void;
    onactivatetool: (id: string) => Promise<void>; onclosetool: (id: string) => Promise<void>;
  } = $props();
  const isEdited = $derived(!!draft?.edits.length);
  let requestTabsList = $state<HTMLDivElement | null>(null);
  let tabsOverflow = $state(false);
  let tabsCanScrollLeft = $state(false);
  let tabsCanScrollRight = $state(false);
  function updateTabNavigation() {
    if (!requestTabsList) return;
    const began = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
    const { scrollLeft, scrollWidth, clientWidth } = requestTabsList;
    tabsOverflow = scrollWidth > clientWidth + 1;
    tabsCanScrollLeft = scrollLeft > 1;
    tabsCanScrollRight = scrollLeft + clientWidth < scrollWidth - 1;
    if (import.meta.env.VITE_NATIVE_VALIDATION === '1') recordStage('tabs-navigation-layout', began, tabs.length);
  }
  function observeRequestTabs(node: HTMLDivElement) {
    const observer = new ResizeObserver(updateTabNavigation);
    observer.observe(node);
    observer.observe(node.firstElementChild!);
    return { destroy: () => observer.disconnect() };
  }
  function scrollRequestTabs(direction: number) {
    requestTabsList?.scrollBy({ left: direction * requestTabsList.clientWidth * 0.8, behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'instant' : 'smooth' });
  }
  $effect(() => {
    const list = requestTabsList;
    const id = activeToolId ?? activeId;
    if (!list || !visible) return;
    void (async () => {
      await tick();
      updateTabNavigation();
      await tick(); // Account for the width occupied by newly visible chevrons.
      const tab = list.querySelector<HTMLElement>(`[data-tab-id="${id}"]`);
      if (!tab) return;
      const began = import.meta.env.VITE_NATIVE_VALIDATION === '1' ? performance.now() : 0;
      const viewport = list.getBoundingClientRect();
      const rect = tab.getBoundingClientRect();
      if (rect.left < viewport.left) list.scrollLeft += rect.left - viewport.left;
      else if (rect.right > viewport.right) list.scrollLeft += rect.right - viewport.right;
      updateTabNavigation();
      if (import.meta.env.VITE_NATIVE_VALIDATION === '1') recordStage('tabs-scroll-layout', began, tabs.length);
    })();
  });
</script>

<nav class="request-tabs" aria-label="Workspace tabs">
  <div class="request-tabs-list" bind:this={requestTabsList} use:observeRequestTabs onscroll={updateTabNavigation}>
    <fieldset class="request-tabs-track" {disabled}>
      <legend class="sr-only">Open workspace tabs</legend>
      {#each tabs as item (item.id)}
        {@const current = item.id === activeId}
        {@const active = current && activeToolId === null}
        {@const value = current ? draft?.value : item.draft.value}
        {@const name = value?.info?.name ?? 'Untitled'}
        {@const dirty = current ? isEdited : !!item.draft.edits.length}
        {@const status = dirty ? ' · Unsaved changes' : ''}
        <div class="request-document" class:active data-tab-id={item.id}>
          <Button variant="ghost" class="request-tab-trigger" title={name + status}
            aria-label={`Open request tab ${item.id}: ${name}${status}`}
            aria-pressed={active} onclick={() => onactivate(item.id)}>
            <span class="http-method" data-method={value?.http?.method ?? 'GET'}>{value?.http?.method ?? 'GET'}</span>
            <span class="request-tab-name">{name}</span>
          </Button>
          <Button variant="ghost" class="request-tab-close" data-dirty={dirty || undefined}
            aria-label={`Close request tab ${item.id}: ${name}`} title={dirty ? 'Close tab · Unsaved changes' : 'Close tab'}
            onclick={() => onclose(item.id)}><X size={12} aria-hidden="true" /></Button>
        </div>
      {/each}
      {#each toolTabs as item (item.id)}
        {@const active = item.id === activeToolId}
        {@const Icon = toolIcons[item.kind]}
        {@const status = item.dirty ? ' · Unsaved changes' : ''}
        <div class="request-document" class:active data-tab-id={item.id}>
          <Button variant="ghost" class="request-tab-trigger" id={item.id + '-tab'} aria-controls={item.id}
            title={item.title + status} aria-label={'Open ' + item.title + status}
            aria-pressed={active} onclick={() => onactivatetool(item.id)}>
            <Icon size={14} aria-hidden="true" />
            <span class="request-tab-name">{item.label}</span>
          </Button>
          <Button variant="ghost" class="request-tab-close" data-dirty={item.dirty || undefined}
            aria-label={'Close ' + item.title} title={item.dirty ? 'Close tab · Unsaved changes' : 'Close tab'}
            onclick={() => onclosetool(item.id)}><X size={12} aria-hidden="true" /></Button>
        </div>
      {/each}
    </fieldset>
  </div>
  {#if tabsOverflow}
    <div class="request-tabs-navigation">
      <Button variant="ghost" size="icon-sm" class="size-[28px] text-muted-foreground" aria-label="Scroll tabs left" title="Previous tabs" disabled={!tabsCanScrollLeft} onclick={() => scrollRequestTabs(-1)}><ChevronLeft aria-hidden="true" /></Button>
      <Button variant="ghost" size="icon-sm" class="size-[28px] text-muted-foreground" aria-label="Scroll tabs right" title="Next tabs" disabled={!tabsCanScrollRight} onclick={() => scrollRequestTabs(1)}><ChevronRight aria-hidden="true" /></Button>
    </div>
  {/if}
  <Button variant="ghost" size="icon-sm" class="size-[28px] shrink-0 text-muted-foreground" aria-label="New request" title="New request" {disabled} onclick={onnew}><Plus aria-hidden="true" /></Button>
</nav>

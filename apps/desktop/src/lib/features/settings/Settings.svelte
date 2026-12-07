<script lang="ts">
  import { Settings2 } from '@lucide/svelte';
  import { Button } from '$lib/components/ui/button';
  import * as Dialog from '$lib/components/ui/dialog';
  import { Input } from '$lib/components/ui/input';
  import { Label } from '$lib/components/ui/label';
  import { api, type HistoryView } from '$lib/desktop/api';

  let { open = $bindable(false), disabled, onhistory }: {
    open?: boolean;
    disabled: boolean;
    onhistory: (view: HistoryView) => void;
  } = $props();

  let trigger = $state<HTMLButtonElement | null>(null);
  let input = $state<HTMLInputElement | null>(null);
  let opening = $state(false);
  let saving = $state(false);
  let retention = $state<HistoryView['retention']>(null);
  let value = $state('');
  let issue = $state('');
  const limit = $derived(Number(value));
  const valid = $derived(!!retention && Number.isInteger(limit) && limit >= 1 && limit <= retention.maxLimit);

  async function showSettings() {
    opening = true;
    retention = null;
    issue = '';
    try {
      const view = await api.history();
      onhistory(view);
      retention = view.retention;
      if (retention) value = String(retention.limit);
      else issue = view.warning || 'Execution history is unavailable.';
    } catch (error) {
      issue = String(error);
    } finally {
      opening = false;
      open = true;
    }
  }

  function close() {
    if (!saving) open = false;
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (saving || !valid || limit === retention?.limit) return;
    saving = true;
    issue = '';
    try {
      onhistory(await api.setHistoryLimit(limit));
      open = false;
    } catch (error) {
      issue = String(error);
    } finally {
      saving = false;
    }
  }
</script>

<Button bind:ref={trigger} variant="ghost" size="xs" class="text-[10px] text-muted-foreground"
  disabled={disabled || opening} onclick={showSettings}><Settings2 aria-hidden="true" />Settings</Button>

{#if open}
  <Dialog.Root open={true} onOpenChange={(next) => { if (!next) close(); }}>
    <Dialog.Content class="motion-reduce:animate-none" showCloseButton={false}
      onOpenAutoFocus={(event) => { if (input) { event.preventDefault(); input.focus(); } }}
      onCloseAutoFocus={(event) => { event.preventDefault(); trigger?.focus(); }}
      onEscapeKeydown={(event) => { if (saving) event.preventDefault(); }}
      onInteractOutside={(event) => { if (saving) event.preventDefault(); }}>
      <Dialog.Header heading="Settings" onclose={close} closeDisabled={saving}>
        <Dialog.Description>Preferences for the local profile.</Dialog.Description>
      </Dialog.Header>
      <form class="grid gap-4" onsubmit={save}>
        {#if retention}
          <section class="grid gap-2" aria-labelledby="history-settings-title">
            <h3 id="history-settings-title" class="text-sm font-medium">History</h3>
            <Label for="history-limit">Maximum executions</Label>
            <Input bind:ref={input} id="history-limit" type="number" min={1} max={retention.maxLimit} step={1}
              {value} oninput={(event) => value = event.currentTarget.value} required disabled={saving}
              class="w-32 focus-visible:ring-2 focus-visible:ring-ring"
              aria-invalid={value !== '' && !valid} aria-describedby="history-limit-hint" />
            <p id="history-limit-hint" class="text-xs text-muted-foreground">
              Enter a whole number from 1 to {retention.maxLimit.toLocaleString('en')}. The default is {retention.defaultLimit}.
            </p>
            {#if valid && limit < retention.limit}
              <p role="status" class="text-xs text-muted-foreground">Saving keeps the newest {limit} executions and removes any older entries beyond that limit.</p>
            {/if}
          </section>
        {/if}
        {#if issue}<p role="alert" class="text-sm text-destructive">{issue}</p>{/if}
        <div class="flex justify-end gap-2">
          <Button variant="ghost" onclick={close} disabled={saving}>Cancel</Button>
          <Button type="submit" disabled={saving || !valid || limit === retention?.limit}>Save</Button>
        </div>
      </form>
    </Dialog.Content>
  </Dialog.Root>
{/if}

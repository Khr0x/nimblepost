<script lang="ts">
  import { tick } from 'svelte';
  import * as Dialog from '$lib/components/ui/dialog';
  import { Button } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import { Textarea } from '$lib/components/ui/textarea';
  import { api, type CurlImport } from '$lib/desktop/api';

  let { returnFocus, onclose, onaccept }: {
    returnFocus: HTMLElement | null;
    onclose: () => void;
    onaccept: (document: CurlImport['document']) => void;
  } = $props();
  let source = $state('');
  let preview = $state<CurlImport | null>(null);
  let reviewed = $state(false);
  let waiting = $state(false);
  let error = $state('');
  let accepted = false;
  let input = $state<HTMLTextAreaElement | null>(null);
  let heading = $state<HTMLHeadingElement | null>(null);

  function formatError(issue: unknown) {
    if (typeof issue === 'object' && issue && 'message' in issue && typeof issue.message === 'string') {
      const categories: Record<string, string> = {
        'invalid-source': 'Invalid input.',
        'unsupported-feature': 'Unsupported input.',
        'secret-decision': 'Credentials need review.',
        limit: 'Import limit reached.',
      };
      const category = 'code' in issue && typeof issue.code === 'string' ? categories[issue.code] : '';
      const argument = 'argument' in issue && typeof issue.argument === 'number' ? `Argument ${issue.argument}. ` : '';
      return (category ? category + ' ' : '') + argument + issue.message;
    }
    return 'The cURL command could not be reviewed.';
  }

  async function review(event: SubmitEvent) {
    event.preventDefault();
    if (waiting || !source.trim()) return;
    if (source.length > 8 * 1024 * 1024) {
      error = 'The cURL command exceeds 8 MiB.';
      return;
    }
    waiting = true; error = '';
    try {
      preview = await api.previewCurlImport(source);
      reviewed = false;
      await tick();
      heading?.focus();
    } catch (issue) {
      error = formatError(issue);
    } finally {
      waiting = false;
    }
  }

  async function edit() {
    preview = null; reviewed = false;
    await tick();
    input?.focus();
  }

  function openDraft() {
    if (!preview || !reviewed) return;
    accepted = true;
    onaccept(preview.document);
  }
</script>

<Dialog.Root open={true} onOpenChange={(open) => { if (!open) onclose(); }}>
  <Dialog.Content class="modal shadcn-modal curl-import-modal motion-reduce:animate-none"
    showCloseButton={false}
    onInteractOutside={(event) => event.preventDefault()}
    onCloseAutoFocus={(event) => { event.preventDefault(); if (!accepted) returnFocus?.focus(); }}>
    <Dialog.Title>Import cURL</Dialog.Title>
    <Dialog.Description>Paste one cURL command to review it before opening a request draft.</Dialog.Description>
    {#if preview}
      {@const request = preview.document.http}
      <h3 bind:this={heading} tabindex="-1">Request preview</h3>
      <dl class="curl-fields">
        <dt>Method</dt><dd>{request.method}</dd>
        <dt>URL</dt><dd><code>{request.url}</code></dd>
        {#if request.headers?.length}
          <dt>Headers</dt><dd><pre>{request.headers.map(({ name, value }) => name + ': ' + value).join('\n')}</pre></dd>
        {/if}
        {#if request.body}
          <dt>Body ({request.body.type})</dt><dd><pre>{request.body.data}</pre></dd>
        {/if}
      </dl>
      {#if preview.omittedCredentials.length}
        <p class="curl-loss" role="status">Credentials in arguments {preview.omittedCredentials.join(', ')} will be left out. Add credentials separately if the request needs them.</p>
      {/if}
      <p class="curl-help">Collection defaults can apply when you send the request.</p>
      <label class="curl-confirm">
        <Checkbox bind:checked={reviewed} aria-label="I checked the preview for sensitive data" />
        <span>I checked the URL, headers and body for sensitive data.</span>
      </label>
      <div class="curl-actions">
        <Button variant="outline" size="sm" onclick={onclose}>Cancel</Button>
        <Button variant="outline" size="sm" onclick={edit}>Edit command</Button>
        <Button size="sm" disabled={!reviewed} onclick={openDraft}>
          {preview.omittedCredentials.length ? 'Open without imported credentials' : 'Open draft'}
        </Button>
      </div>
    {:else}
      <form onsubmit={review}>
        <label for="curl-command">cURL command</label>
        <Textarea id="curl-command" bind:ref={input} bind:value={source} rows={7} spellcheck={false}
          autocomplete="off" autocapitalize="off" readonly={waiting} oninput={() => error = ''}
          placeholder="curl 'https://api.example.com/items'" />
        {#if error}<p class="error" role="alert">{error}</p>{/if}
        <div class="curl-actions">
          <Button variant="outline" size="sm" onclick={onclose}>Cancel</Button>
          <Button type="submit" size="sm" disabled={waiting || !source.trim()}>{waiting ? 'Preparing…' : 'Review request'}</Button>
        </div>
      </form>
    {/if}
  </Dialog.Content>
</Dialog.Root>

<style>
  form { display: grid; gap: 10px; margin-top: 15px; }
  form label, .curl-confirm { font-size: 12px; }
  form :global(textarea), pre, code { font-family: ui-monospace, SFMono-Regular, Consolas, monospace; }
  form :global(textarea) { field-sizing: fixed; min-height: 120px; max-height: 45vh; resize: vertical; }
  h3 { font-size: 13px; margin: 15px 0 8px; }
  .curl-fields { display: grid; grid-template-columns: max-content minmax(0, 1fr); align-items: baseline; gap: 7px 12px; margin: 0; font-size: 12px; }
  dt { color: var(--text-secondary); }
  dd { min-width: 0; margin: 0; overflow-wrap: anywhere; }
  pre { max-height: 135px; margin: 0; padding: 8px; overflow: auto; white-space: pre-wrap; border: 1px solid var(--border); border-radius: 4px; }
  .curl-loss, .curl-help { margin: 12px 0; font-size: 12px; }
  .curl-loss { color: var(--text); background: var(--hover); padding: 8px; border-radius: 4px; }
  .curl-help { color: var(--text-secondary); }
  .curl-confirm { display: flex; gap: 8px; align-items: flex-start; }
  .curl-actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 6px; margin-top: 12px; }
</style>

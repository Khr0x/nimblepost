<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { Compartment, EditorState } from '@codemirror/state';
  import { EditorView, placeholder } from '@codemirror/view';
  import * as Dialog from '$lib/components/ui/dialog';
  import { Button } from '$lib/components/ui/button';
  import { Checkbox } from '$lib/components/ui/checkbox';
  import { api, type CurlImport } from '$lib/desktop/api';
  import { CURL_BODY_PAGE_SIZE, createCurlSource, curlBodyPage, pasteCurlSource } from './curl-source';

  let { onback, onclose, onaccept }: {
    onback: () => void;
    onclose: () => void;
    onaccept: (document: CurlImport['document']) => void;
  } = $props();
  let source = $state('');
  let preview = $state<CurlImport | null>(null);
  let reviewed = $state(false);
  let bodyPage = $state(0);
  const bodyPageCount = $derived(Math.ceil((preview?.document.http.body?.data.length ?? 0) / CURL_BODY_PAGE_SIZE));
  let waiting = $state(false);
  let error = $state('');
  let host: HTMLDivElement;
  let input = $state.raw<EditorView | null>(null);
  let heading = $state<HTMLHeadingElement | null>(null);
  const access = new Compartment();
  const editing = (locked: boolean) => [
    EditorState.readOnly.of(locked),
    EditorView.editable.of(!locked),
    EditorView.contentAttributes.of({
      id: 'curl-command', 'aria-labelledby': 'curl-command-label', 'aria-readonly': String(locked),
      spellcheck: 'false', autocapitalize: 'off', autocorrect: 'off'
    })
  ];

  onMount(() => {
    const view = new EditorView({ parent: host, state: createCurlSource([
      access.of(editing(false)),
      EditorView.lineWrapping,
      placeholder("curl 'https://api.example.com/items'"),
      EditorView.domEventHandlers({
        paste(event, editor) {
          const data = event.clipboardData;
          if (!data) return false;
          const text = data.getData('text/plain');
          if (text && !editor.state.readOnly) {
            editor.dispatch(pasteCurlSource(editor.state, text));
          }
          return true;
        },
        drop(event) { return !!event.dataTransfer?.files.length; }
      }),
      EditorView.updateListener.of(update => {
        if (update.docChanged) {
          source = update.state.sliceDoc();
          error = '';
        }
      })
    ]) });
    input = view;
    view.focus();
    return () => { input = null; view.destroy(); };
  });

  $effect(() => {
    if (input) input.dispatch({ effects: access.reconfigure(editing(waiting || preview !== null)) });
  });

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
      bodyPage = 0;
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
    onaccept(preview.document);
  }
</script>

<Dialog.Header heading="Import cURL" {onclose}>
  <Dialog.Description>Paste one cURL command to review it before opening a request draft.</Dialog.Description>
</Dialog.Header>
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
      <dt>Body ({request.body.type})</dt>
      <dd>
        <pre aria-label="Body preview">{curlBodyPage(request.body.data, bodyPage)}</pre>
        {#if bodyPageCount > 1}
          <select aria-label="Body preview page" bind:value={bodyPage}>
            {#each Array(bodyPageCount) as _, page (page)}
              <option value={page}>Page {page + 1} of {bodyPageCount}</option>
            {/each}
          </select>
        {/if}
      </dd>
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
    <Button variant="outline" size="sm" onclick={onback}>Back</Button>
    <Button variant="outline" size="sm" onclick={edit}>Edit command</Button>
    <Button size="sm" disabled={!reviewed} onclick={openDraft}>
      {preview.omittedCredentials.length ? 'Open without imported credentials' : 'Open draft'}
    </Button>
  </div>
{/if}
  <form onsubmit={review} hidden={!!preview}>
    <span id="curl-command-label">cURL command</span>
    <div class="curl-command" bind:this={host}></div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="curl-actions">
      <Button variant="outline" size="sm" onclick={onback}>Back</Button>
      <Button type="submit" size="sm" disabled={waiting || !source.trim()}>{waiting ? 'Preparing…' : 'Review request'}</Button>
    </div>
  </form>

<style>
  form { display: grid; gap: 10px; margin-top: 15px; }
  form[hidden] { display: none; }
  #curl-command-label, .curl-confirm { font-size: 12px; }
  .curl-command { min-width: 0; min-height: 120px; max-height: 45vh; resize: vertical; overflow: hidden; border: 1px solid var(--border); border-radius: 4px; }
  .curl-command :global(.cm-editor) { height: 100%; min-height: 120px; max-height: 45vh; }
  .curl-command :global(.cm-editor.cm-focused) { outline: none; }
  .curl-command:focus-within { outline: 1px solid var(--text-muted); }
  .curl-command :global(.cm-scroller), pre, code { font-family: ui-monospace, SFMono-Regular, Consolas, monospace; }
  .curl-command :global(.cm-content) { padding: 8px; }
  h3 { font-size: 13px; margin: 15px 0 8px; }
  .curl-fields { display: grid; grid-template-columns: max-content minmax(0, 1fr); align-items: baseline; gap: 7px 12px; margin: 0; font-size: 12px; }
  dt { color: var(--text-secondary); }
  dd { min-width: 0; margin: 0; overflow-wrap: anywhere; }
  pre { max-height: 135px; margin: 0; padding: 8px; overflow: auto; white-space: pre-wrap; border: 1px solid var(--border); border-radius: 4px; }
  select { margin-top: 6px; max-width: 100%; font-size: 12px; }
  .curl-loss, .curl-help { margin: 12px 0; font-size: 12px; }
  .curl-loss { color: var(--text); background: var(--hover); padding: 8px; border-radius: 4px; }
  .curl-help { color: var(--text-secondary); }
  .curl-confirm { display: flex; gap: 8px; align-items: flex-start; }
  .curl-actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 6px; margin-top: 12px; }
</style>

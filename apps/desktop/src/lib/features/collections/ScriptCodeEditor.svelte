<script lang="ts">
  import { onMount } from 'svelte';
  import { Compartment, EditorState } from '@codemirror/state';
  import { EditorView, drawSelection, keymap, lineNumbers } from '@codemirror/view';
  import { closeBrackets, closeBracketsKeymap } from '@codemirror/autocomplete';
  import { defaultKeymap, history, historyKeymap } from '@codemirror/commands';
  import { HighlightStyle, bracketMatching, indentOnInput, indentUnit, syntaxHighlighting } from '@codemirror/language';
  import { javascriptLanguage } from '@codemirror/lang-javascript';
  import { tags } from '@lezer/highlight';
  import { codeLineSeparator, codeTheme } from '$lib/components/code-editor';

  let { value, label, disabled, onchange }: {
    value: string; label: string; disabled: boolean; onchange: (value: string) => void;
  } = $props();
  let host: HTMLDivElement;
  let editor = $state.raw<EditorView | null>(null);
  const access = new Compartment();
  const colors = HighlightStyle.define([
    { tag: [tags.keyword, tags.bool, tags.null], color: 'var(--json-boolean)', '--cm-selection-text': 'var(--json-boolean)' },
    { tag: [tags.string, tags.regexp], color: 'var(--json-string)', '--cm-selection-text': 'var(--json-string)' },
    { tag: tags.number, color: 'var(--json-number)', '--cm-selection-text': 'var(--json-number)' },
    { tag: [tags.function(tags.variableName), tags.function(tags.propertyName), tags.propertyName], color: 'var(--json-key)', '--cm-selection-text': 'var(--json-key)' },
    { tag: tags.comment, color: 'var(--text-muted)', '--cm-selection-text': 'var(--text-muted)' },
  ]);

  function editing(readOnly: boolean) {
    return [EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly),
      EditorView.contentAttributes.of({ 'aria-label': label, role: 'textbox', 'aria-multiline': 'true',
        'aria-readonly': String(readOnly), autocapitalize: 'off', autocorrect: 'off', spellcheck: 'false' })];
  }

  function createState(text: string) {
    return EditorState.create({ doc: text, extensions: [
      javascriptLanguage, codeTheme, syntaxHighlighting(colors),
      EditorState.lineSeparator.of(codeLineSeparator(text)),
      EditorView.clipboardInputFilter.of((input, state) => input.replace(/\r\n?|\n/g, state.lineBreak)),
      lineNumbers(), drawSelection(), bracketMatching(), closeBrackets(), indentOnInput(), indentUnit.of('  '),
      history(), keymap.of([...closeBracketsKeymap, ...historyKeymap, ...defaultKeymap]),
      access.of(editing(disabled)),
      EditorView.updateListener.of(update => {
        if (update.docChanged && !disabled) onchange(update.state.sliceDoc());
      }),
    ] });
  }

  onMount(() => {
    const view = new EditorView({ state: createState(value), parent: host });
    editor = view;
    return () => { view.destroy(); };
  });

  $effect(() => {
    if (editor && value !== editor.state.sliceDoc()) editor.setState(createState(value));
  });
  $effect(() => { if (editor) editor.dispatch({ effects: access.reconfigure(editing(disabled)) }); });
</script>

<div class="script-code" bind:this={host}></div>

<style>
  .script-code, .script-code :global(.cm-editor) { height: 100%; }
  .script-code:focus-within { outline: 1px solid var(--text-muted); outline-offset: -1px; }
</style>

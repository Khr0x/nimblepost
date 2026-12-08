<script lang="ts">
  import { defaultKeymap } from '@codemirror/commands';
  import { json } from '@codemirror/lang-json';
  import { foldGutter, foldKeymap } from '@codemirror/language';
  import { Compartment, EditorState } from '@codemirror/state';
  import { EditorView, keymap } from '@codemirror/view';
  import { codeHighlights, codeTheme } from '$lib/components/code-editor';

  let { text, wrap }: { text: string; wrap: boolean } = $props();

  const theme = EditorView.theme({
    '&': { height: '100%', backgroundColor: 'var(--workbench-response)' },
    '.cm-gutters': { backgroundColor: 'var(--workbench-response)' },
    '.cm-foldGutter .cm-gutterElement': { minWidth: '20px', textAlign: 'center' },
    '.cm-foldPlaceholder': {
      backgroundColor: 'var(--workbench)',
      borderColor: 'var(--border)',
      color: 'var(--text-secondary)',
    },
  });

  function renderJson(parent: HTMLDivElement, options: { text: string; wrap: boolean }) {
    const wrapping = new Compartment();
    const lineWrap = (enabled: boolean) => enabled ? EditorView.lineWrapping : [];
    const createState = ({ text, wrap }: typeof options) => EditorState.create({
      doc: text,
      extensions: [
        EditorState.readOnly.of(true),
        EditorView.editable.of(false),
        EditorView.contentAttributes.of({
          tabindex: '0', role: 'textbox', 'aria-label': 'Formatted JSON',
          'aria-multiline': 'true', 'aria-readonly': 'true',
        }),
        json(), foldGutter(), keymap.of([...foldKeymap, ...defaultKeymap]),
        theme, codeTheme, codeHighlights, wrapping.of(lineWrap(wrap)),
      ],
    });
    const view = new EditorView({ parent, state: createState(options) });

    return {
      update(next: typeof options) {
        if (next.text !== options.text) view.setState(createState(next));
        else if (next.wrap !== options.wrap) view.dispatch({ effects: wrapping.reconfigure(lineWrap(next.wrap)) });
        options = next;
      },
      destroy: () => view.destroy(),
    };
  }
</script>

<div class="response-json" role="region" aria-label="Response body" use:renderJson={{ text, wrap }}></div>

<style>
  .response-json { flex: 1; min-height: 0; min-width: 0; overflow: hidden; }
  .response-json :global(.cm-editor:focus-within) { outline: 1px solid var(--text-muted); outline-offset: -1px; }
</style>

import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
import { EditorView } from '@codemirror/view';
import { tags } from '@lezer/highlight';

export const codeTheme = EditorView.theme({
  '&': { color: 'var(--text)', backgroundColor: 'var(--workbench)', fontSize: '12px' },
  '&.cm-focused': { outline: 'none' },
  '.cm-scroller': { fontFamily: 'ui-monospace, SFMono-Regular, Consolas, monospace', lineHeight: '1.6', overflow: 'auto' },
  '.cm-content': { padding: '8px 0', caretColor: 'var(--text)', '--cm-selection-text': 'var(--text)' },
  '.cm-line': { padding: '0 12px' },
  '.cm-gutters': { backgroundColor: 'var(--workbench)', color: 'var(--text-muted)', borderColor: 'var(--border)' },
  '.cm-cursor': { borderLeftColor: 'var(--text)' },
  // Match CodeMirror's focused selection specificity, including its layer.
  '&.cm-editor .cm-selectionLayer .cm-selectionBackground, &.cm-editor.cm-focused > .cm-scroller > .cm-layer.cm-selectionLayer .cm-selectionBackground': { backgroundColor: 'color-mix(in srgb, var(--brand) 25%, var(--workbench))' },
  '.cm-line::selection, .cm-line ::selection': { color: 'var(--cm-selection-text)' },
});

export const codeHighlights = syntaxHighlighting(HighlightStyle.define([
  { tag: [tags.propertyName, tags.tagName, tags.attributeName], color: 'var(--json-key)', '--cm-selection-text': 'var(--json-key)' },
  { tag: [tags.string, tags.attributeValue], color: 'var(--json-string)', '--cm-selection-text': 'var(--json-string)' },
  { tag: tags.number, color: 'var(--json-number)', '--cm-selection-text': 'var(--json-number)' },
  { tag: tags.bool, color: 'var(--json-boolean)', '--cm-selection-text': 'var(--json-boolean)' },
  { tag: tags.null, color: 'var(--json-null)', '--cm-selection-text': 'var(--json-null)' },
  { tag: [tags.comment, tags.meta], color: 'var(--text-muted)', '--cm-selection-text': 'var(--text-muted)' },
]));

export function codeLineSeparator(text: string) {
  return text.includes('\r\n') && !/\r(?!\n)|(^|[^\r])\n/.test(text) ? '\r\n' : text.includes('\n') || !text.includes('\r') ? '\n' : '\r';
}

import { defaultKeymap, history, historyKeymap, isolateHistory } from '@codemirror/commands';
import { EditorState, type Extension, type Transaction } from '@codemirror/state';
import { keymap } from '@codemirror/view';

export function createCurlSource(extensions: Extension[] = []): EditorState {
  return EditorState.create({ extensions: [
    // Keep CR in the document and in the history transactions.
    EditorState.lineSeparator.of('\n'),
    history(),
    keymap.of([...historyKeymap, ...defaultKeymap]),
    ...extensions
  ] });
}

export function pasteCurlSource(state: EditorState, text: string): Transaction {
  return state.update(state.replaceSelection(text), {
    userEvent: 'input.paste',
    annotations: isolateHistory.of('full'),
    scrollIntoView: true
  });
}

export const CURL_BODY_PAGE_SIZE = 64 * 1024;

export function curlBodyPage(body: string, page: number): string {
  const start = page * CURL_BODY_PAGE_SIZE;
  const end = start + CURL_BODY_PAGE_SIZE;
  // Move a boundary before the pair if it falls between two UTF-16 surrogates.
  const boundary = (offset: number) => /[\uDC00-\uDFFF]/.test(body.charAt(offset)) ? offset - 1 : offset;
  return body.slice(boundary(start), boundary(end));
}

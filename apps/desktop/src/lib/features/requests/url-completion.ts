export const variablePlaceholderPattern = /(\{\{\p{White_Space}*[\w.-]+\p{White_Space}*\}\})/gu;

export function placeholderName(placeholder: string) {
  return placeholder.slice(2, -2).replace(/^\p{White_Space}+|\p{White_Space}+$/gu, '');
}

export function isVariablePlaceholder(value: string) {
  return value.match(variablePlaceholderPattern)?.[0] === value;
}

export function urlHighlightParts(value: string, selectionStart: number, selectionEnd: number) {
  let offset = 0;
  return value.split(variablePlaceholderPattern).flatMap((text, index) => {
    const name = index % 2 === 1 ? placeholderName(text) : undefined;
    const start = Math.max(0, Math.min(text.length, selectionStart - offset));
    const end = Math.max(start, Math.min(text.length, selectionEnd - offset));
    offset += text.length;
    return [
      { text: text.slice(0, start), name, variable: index % 2 === 1, selected: false },
      { text: text.slice(start, end), name, variable: index % 2 === 1, selected: true },
      { text: text.slice(end), name, variable: index % 2 === 1, selected: false },
    ].filter(part => part.text);
  });
}

export function urlVariableMatch(value: string, cursor: number) {
  const match = value.slice(0, cursor).match(/\{\{\p{White_Space}*([\w.-]*)$/u);
  return match ? { from: cursor - match[1].length, prefix: match[1] } : null;
}

export function completeUrlVariable(value: string, cursor: number, name: string) {
  const match = urlVariableMatch(value, cursor);
  if (!match) return null;
  const suffix = value.slice(cursor).match(/^[\w.-]*\p{White_Space}*\}{0,2}/u)?.[0] ?? '';
  const insert = `${name}}}`;
  return { value: value.slice(0, match.from) + insert + value.slice(cursor + suffix.length), cursor: match.from + insert.length };
}

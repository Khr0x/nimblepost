// Bound formatting work; large responses remain available as their original text.
const MAX_PRETTY_LENGTH = 2 * 1024 * 1024;
export function formatJSON(body: string): { pretty: string | null; issue: 'invalid' | 'large' | null } {
  const source = body.replace(/^\uFEFF/, '').trim();
  if (source.length > MAX_PRETTY_LENGTH) return { pretty: null, issue: 'large' };
  try { JSON.parse(source); } catch { return { pretty: null, issue: 'invalid' }; }
  // Format tokens rather than stringify parsed values: preserve large integers,
  // number precision, duplicate keys and the server's original string escapes.
  let pretty = '', depth = 0, quoted = false, escaped = false, previous = '';
  const newline = () => '\n' + '  '.repeat(depth);
  for (let index = 0; index < source.length; index++) {
    const character = source[index];
    if (quoted) {
      pretty += character;
      if (escaped) escaped = false;
      else if (character === '\\') escaped = true;
      else if (character === '"') quoted = false;
    } else if (!/\s/.test(character)) {
      if (character === '"') { quoted = true; pretty += character; }
      else if (character === '{' || character === '[') {
        pretty += character; depth++;
        let next = index + 1;
        while (/\s/.test(source[next] ?? '') && next < source.length) next++;
        if (source[next] !== '}' && source[next] !== ']') pretty += newline();
      } else if (character === '}' || character === ']') {
        depth--;
        if (previous !== '{' && previous !== '[') pretty += newline();
        pretty += character;
      } else if (character === ',') pretty += ',' + newline();
      else if (character === ':') pretty += ': ';
      else pretty += character;
    }
    if (!/\s/.test(character) || quoted) previous = character;
    if (pretty.length > MAX_PRETTY_LENGTH) return { pretty: null, issue: 'large' };
  }
  return { pretty, issue: null };
}

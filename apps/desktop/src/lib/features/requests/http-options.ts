import type { FieldEdit } from '$lib/desktop/api';

export const httpOptionPath = ['settings'];
export const defaultsHttpOptionPath = ['request', 'settings', 'http'];
export const numericOptions = [
  { name: 'timeout', label: 'Timeout (ms)', defaultLabel: '30,000', minimum: 1, maximum: Number.MAX_SAFE_INTEGER,
    error: 'Timeout must be a positive integer in milliseconds.' },
  { name: 'maxRedirects', label: 'Redirect limit', defaultLabel: '5', minimum: 0, maximum: 20,
    error: 'Redirect limit must be an integer from 0 to 20.' },
] as const;

export function optionalMapping(value: unknown) {
  return value === undefined || (!!value && typeof value === 'object' && !Array.isArray(value));
}

export function invalidHttpOptions(settings: Record<string, unknown> | undefined, edits: FieldEdit[], path: string[]) {
  return numericOptions.filter(({ name, minimum, maximum }) => {
    const value = settings?.[name];
    return edits.some(edit => path.every((key, index) => edit.path[index] === key) && edit.path[path.length] === name)
      && value !== 'inherit'
      && (typeof value !== 'number' || !Number.isSafeInteger(value) || value < minimum || value > maximum);
  });
}

export function inheritsOption(name: string, value: unknown) {
  return value === undefined || value === 'inherit' || (name === 'timeout' && value === 0);
}

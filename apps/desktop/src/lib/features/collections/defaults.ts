import type { DefaultsSource } from '../../desktop/api';
import type { Config } from '../requests/draft';
import { gitFilePath } from './git-drafts.ts';

export function editableDefaults(value: Config) {
  return value.request === undefined || (!!value.request && typeof value.request === 'object' && !Array.isArray(value.request));
}

export function defaultsProvenance(ancestors: DefaultsSource[], path: string, value: Config) {
  const defaults = value.request;
  const optionNames: Record<string, string> = {
    timeout: 'Timeout', followRedirects: 'Follow redirects', maxRedirects: 'Maximum redirects',
  };
  const http = defaults?.settings?.http;
  const scripts = defaults?.scripts;
  const tests = value.extensions?.nimblepost?.assertions;
  const names = (key: string): DefaultsSource['headers'] => (Array.isArray(defaults?.[key]) ? defaults[key] : []).map((row: Config | null) => ({ name: typeof row?.name === 'string' ? row.name : '[invalid name]', disabled: !!row?.disabled }));
  const sources: DefaultsSource[] = [...ancestors, {
    path, headers: names('headers'), variables: names('variables'),
    auth: typeof defaults?.auth === 'string' ? defaults.auth : defaults?.auth?.type ?? null,
    options: Object.keys(optionNames).filter(key => http?.[key] != null && http[key] !== 'inherit' && (key !== 'timeout' || http[key] !== 0)),
    scripts: Array.isArray(scripts) ? scripts.flatMap(row => typeof row?.type === 'string' ? [row.type] : []) : [],
    tests: Array.isArray(tests) ? tests.map(row => ({ name: typeof row?.expression === 'string' ? row.expression : '[invalid expression]', disabled: row?.disabled === true })) : [],
  }];
  return sources.flatMap((source, index) => {
    const later = sources.slice(index + 1);
    const current = index === sources.length - 1 ? 'local' : 'inherited';
    return [
      ...source.headers.map(row => ({ section: 'Headers', name: row.name, path: source.path,
        state: later.some(scope => scope.headers.some(next => next.name.toLowerCase() === row.name.toLowerCase())) ? 'overridden'
          : source.headers.filter(next => next.name.toLowerCase() === row.name.toLowerCase()).every(next => next.disabled) ? 'suppressed' : row.disabled ? 'disabled' : current })),
      ...source.variables.map(row => ({ section: 'Variables', name: row.name, path: source.path,
        state: row.disabled ? 'disabled' : later.some(scope => scope.variables.some(next => !next.disabled && next.name === row.name)) ? 'overridden' : current })),
      ...(source.auth && source.auth !== 'inherit' ? [{ section: 'Auth', name: source.auth, path: source.path,
        state: later.some(scope => scope.auth && scope.auth !== 'inherit') ? 'overridden' : current }] : []),
      ...source.options.map(key => ({ section: 'Request options', name: optionNames[key] ?? key, path: source.path,
        state: later.some(scope => scope.options.includes(key)) ? 'overridden' : current })),
      ...source.scripts.map(name => ({ section: 'Scripts', name, path: source.path, state: current })),
      ...source.tests.map(row => ({ section: 'Tests', name: row.name, path: source.path, state: row.disabled ? 'disabled' : current })),
    ];
  });
}

export function defaultsFilePath(root: string, folder: string) {
  return gitFilePath(root, folder ? folder + '/folder.yml' : 'opencollection.yml');
}

export async function refreshDefaultsTabs(tabs: {
  folder: string; dirty: boolean; editor?: { refreshFromDisk(): Promise<void>; refreshSources(): Promise<void> }
}[]) {
  // Each read needs the same collection operation lock.
  for (const tab of tabs) {
    if (!tab.dirty) await tab.editor?.refreshFromDisk();
    else if (tab.folder) await tab.editor?.refreshSources();
  }
}

export async function refreshDescendantDefaults(folder: string, tabs: { folder: string; editor?: { refreshSources(): Promise<void> } }[]) {
  for (const tab of tabs) {
    if (folder ? tab.folder.startsWith(folder + '/') : tab.folder) await tab.editor?.refreshSources();
  }
}

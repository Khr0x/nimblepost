import type { RunProgress } from '../../desktop/api';

export const RUN_LIMITS = {
  iterations: { min: 1, max: 10_000 },
  delayMs: { min: 0, max: 3_600_000 },
  concurrency: { min: 1, max: 32 },
  retries: { min: 0, max: 10 },
  retryDelayMs: { min: 0, max: 3_600_000 },
  environments: 32,
  tasks: 100_000,
} as const;

export interface RunnerFields {
  iterations: string;
  delayMs: string;
  concurrency: string;
  retries: string;
  retryDelayMs: string;
}

export interface RunnerNumbers {
  iterations: number;
  delayMs: number;
  concurrency: number;
  retries: number;
  retryDelayMs: number;
}

export type RunnerField = keyof RunnerNumbers;

export function defaultRunnerFields(): RunnerFields {
  return { iterations: '1', delayMs: '0', concurrency: '1', retries: '0', retryDelayMs: '0' };
}

function parseWhole(text: string, min: number, max: number, message: string): { value: number | null; error?: string } {
  const trimmed = text.trim();
  if (!/^\d+$/.test(trimmed)) return { value: null, error: message };
  const value = Number(trimmed);
  if (!Number.isSafeInteger(value) || value < min || value > max) return { value: null, error: message };
  return { value };
}

export function validateRunnerForm(fields: RunnerFields, hasDataset = false): { numbers: RunnerNumbers | null; errors: Partial<Record<RunnerField, string>> } {
  const errors: Partial<Record<RunnerField, string>> = {};
  let iterations = 1;
  if (!hasDataset) {
    const parsed = parseWhole(fields.iterations, RUN_LIMITS.iterations.min, RUN_LIMITS.iterations.max, 'Use a whole number from 1 to 10000.');
    if (parsed.error) errors.iterations = parsed.error;
    else iterations = parsed.value!;
  }
  const delay = parseWhole(fields.delayMs, RUN_LIMITS.delayMs.min, RUN_LIMITS.delayMs.max, 'Use a whole number from 0 to 3600000.');
  if (delay.error) errors.delayMs = delay.error;
  const concurrency = parseWhole(fields.concurrency, RUN_LIMITS.concurrency.min, RUN_LIMITS.concurrency.max, 'Use a whole number from 1 to 32.');
  if (concurrency.error) errors.concurrency = concurrency.error;
  const retries = parseWhole(fields.retries, RUN_LIMITS.retries.min, RUN_LIMITS.retries.max, 'Use a whole number from 0 to 10.');
  if (retries.error) errors.retries = retries.error;
  const retryDelay = parseWhole(fields.retryDelayMs, RUN_LIMITS.retryDelayMs.min, RUN_LIMITS.retryDelayMs.max, 'Use a whole number from 0 to 3600000.');
  if (retryDelay.error) errors.retryDelayMs = retryDelay.error;
  if (Object.keys(errors).length) return { numbers: null, errors };
  return {
    numbers: {
      iterations,
      delayMs: delay.value!,
      concurrency: concurrency.value!,
      retries: retries.value!,
      retryDelayMs: retryDelay.value!,
    },
    errors,
  };
}

export function addEnvironment(selected: readonly string[], name: string): string[] {
  if (!name || selected.includes(name) || selected.length >= RUN_LIMITS.environments) return [...selected];
  return [...selected, name];
}

export function removeEnvironment(selected: readonly string[], name: string): string[] {
  return selected.filter(item => item !== name);
}

export function moveEnvironment(selected: readonly string[], name: string, direction: -1 | 1): string[] {
  const index = selected.indexOf(name);
  const target = index + direction;
  if (index < 0 || target < 0 || target >= selected.length) return [...selected];
  const next = [...selected];
  [next[index], next[target]] = [next[target], next[index]];
  return next;
}

export interface OriginApproval {
  environment: string;
  origins: string[];
}

export function missingProtectedOrigins(
  previewOrigins: Record<string, string[]>,
  protectedEnvironments: readonly string[],
  approvedByEnvironment: Record<string, string[]>,
): OriginApproval[] {
  const missing: OriginApproval[] = [];
  for (const environment of protectedEnvironments) {
    const origins = previewOrigins[environment] ?? [];
    const approved = new Set(approvedByEnvironment[environment] ?? []);
    if (!origins.length) {
      missing.push({ environment, origins: [] });
      continue;
    }
    const absent = origins.filter(origin => !approved.has(origin));
    if (absent.length) missing.push({ environment, origins: absent });
  }
  return missing;
}

export function activeTasks(progress: RunProgress): number {
  return Math.max(0, progress.started - progress.executed);
}

export function progressPercent(progress: RunProgress): number {
  if (progress.planned <= 0) return progress.executed > 0 ? 100 : 0;
  return Math.min(100, Math.max(0, Math.round((progress.executed / progress.planned) * 100)));
}

export function newRunId(): string {
  const uuid = globalThis.crypto?.randomUUID?.();
  if (uuid) return uuid;
  return `run-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

export function requestCountLabel(count: number): string {
  return `${count} ${count === 1 ? 'request' : 'requests'}`;
}
